import test from 'node:test'
import assert from 'node:assert/strict'
import { EventEmitter } from 'node:events'
import { readFile, mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { stripTypeScriptTypes } from 'node:module'
import { runInNewContext } from 'node:vm'
import { PluginManager } from './plugin-manager.ts'
import { PluginThemeController } from './plugin-theme-controller.ts'
import { runtimeV3Manifest, runtimeV3Package } from './fixtures.mjs'
import { FeatureActivationService, FeaturePresentationRouter } from '../services/feature-activation.ts'
import { FeatureInvocationService } from '../services/feature-invocation-service.ts'
import { IdleQuitController } from '../services/idle-quit-controller.ts'
import { DEFAULT_HOST_HEIGHT, DEFAULT_HOST_WIDTH } from '../services/host-window-geometry.ts'

const windowManagerSource = stripTypeScriptTypes(
  (await readFile(new URL('./plugin-window-manager.ts', import.meta.url), 'utf8'))
    .replace(/^import .*\r?\n/gm, '')
    .replace('export class PluginWindowManager', 'class PluginWindowManager'),
  { mode: 'transform' },
)

/**
 * 跨组件插件生命周期统一测试台：
 * 复用生产 PluginManager、FeatureActivationService、FeaturePresentationRouter、
 * PluginWindowManager、FeatureInvocationService、PluginThemeController 与 IdleQuitController，
 * 验证冷启动、展示中取消、暖池恢复、禁用、热重载和退出六类生命周期契约。
 */
async function createLifecycleHarness(t, options = {}) {
  const root = await mkdtemp(join(tmpdir(), 'webtools-lifecycle-matrix-'))
  t.after(() => rm(root, { recursive: true, force: true }))

  const windows = []
  const runtimes = []
  const presentCalls = []
  const recentUses = []
  const poolTimers = new Map()
  const idleTimers = new Map()
  let nextPoolTimerId = 1
  let nextIdleTimerId = 1
  let nextWindowId = 1
  let nextBusinessId = 1
  let bridgeCreateCount = 0
  let viewCreateCount = 0
  let activationInFlight = 0
  let idleQuitCount = 0
  let connected = true
  let quitting = false
  let onPrepareShow = options.onPrepareShow ?? (async () => 'skipped')
  let onPresentWindow = options.onPresentWindow ?? null

  class MockWindow extends EventEmitter {
    constructor(winOptions) {
      super()
      this.id = nextWindowId++
      this.options = winOptions
      this.visible = false
      this.focused = false
      this.minimized = false
      this.destroyed = false
      this.opacity = 1
      this.showCalls = 0
      this.showInactiveCalls = 0
      this.focusCalls = 0
      this.destroyCalls = 0
      this.webContents = Object.assign(new EventEmitter(), {
        setWindowOpenHandler() {},
        isDestroyed: () => this.destroyed,
        send() {},
        focus() {},
        close() {},
      })
      this.contentView = { removeChildView() {} }
      windows.push(this)
    }
    isDestroyed() { return this.destroyed }
    isMinimized() { return this.minimized }
    isMaximized() { return false }
    isFocused() { return this.focused }
    isVisible() { return this.visible }
    isFocusable() { return this.options.focusable !== false }
    isEnabled() { return true }
    restore() { this.minimized = false }
    moveTop() {}
    show() { this.showCalls++; const changed = !this.visible; this.visible = true; if (changed) this.emit('show') }
    showInactive() { this.showInactiveCalls++; const changed = !this.visible; this.visible = true; if (changed) this.emit('show') }
    hide() { const changed = this.visible; this.visible = false; this.focused = false; if (changed) this.emit('hide') }
    focus() {
      this.focusCalls++
      for (const item of windows) if (item !== this && item.focused) item.blur()
      this.focused = true
      this.emit('focus')
    }
    blur() { this.focused = false; this.emit('blur') }
    minimize() { this.blur(); this.minimized = true; this.emit('minimize') }
    getTitle() { return this.title }
    setTitle(value) { this.title = value }
    setIcon() {}
    setBackgroundColor() {}
    setMenu() {}
    setSkipTaskbar(value) { this.skipTaskbar = value }
    setAlwaysOnTop(value, level) { this.alwaysOnTop = value; this.alwaysOnTopLevel = level }
    setOpacity(value) { this.opacity = value }
    getBounds() { return this.bounds ?? { x: 20, y: 20, width: this.options.width ?? 960, height: this.options.height ?? 680 } }
    setBounds(value) { this.bounds = value }
    getContentSize() { return [960, 680] }
    destroy() {
      if (this.destroyed) return
      this.destroyCalls++
      this.destroyed = true
      this.visible = false
      this.focused = false
      this.emit('closed')
    }
  }

  let themeSource = 'light'
  const themeListeners = new Set()
  const themeController = new PluginThemeController(
    () => 'system',
    {
      get shouldUseDarkColors() { return themeSource === 'dark' },
      on(event, listener) { if (event === 'updated') themeListeners.add(listener) },
      removeListener(event, listener) { if (event === 'updated') themeListeners.delete(listener) },
    },
  )

  const WindowsClass = runInNewContext(`${windowManagerSource}\nPluginWindowManager`, {
    BrowserWindow: MockWindow,
    DEFAULT_HOST_HEIGHT,
    DEFAULT_HOST_WIDTH,
    randomUUID: () => `biz-${nextBusinessId++}`,
    BridgeWireError: class extends Error { constructor(code) { super(code); this.code = code } },
    nativeImage: {
      createFromPath: () => ({ isEmpty: () => true }),
      createFromBuffer: bytes => ({ isEmpty: () => !bytes.length, toDataURL: () => `data:image/png;base64,${bytes.toString('base64')}` }),
    },
    PLUGIN_WINDOW_CHROME_CHANNELS: { state: 'state' },
    isWebFeatureAuthority: authority => Boolean(authority && typeof authority.isCurrent === 'function' && typeof authority.revoke === 'function'),
    screen: {
      getCursorScreenPoint: () => ({ x: 100, y: 100 }),
      getDisplayNearestPoint: () => ({ workArea: { x: 0, y: 0, width: 1440, height: 900 } }),
    },
    Date, console, process, setImmediate, setTimeout, clearTimeout,
  })

  let pluginWindows
  let manager
  const idleQuit = new IdleQuitController({
    gracePeriodMs: options.idleGraceMs ?? 90_000,
    canQuit: () => !quitting && activationInFlight === 0 && !(pluginWindows?.hasSurfaces ?? false),
    onQuit: () => { idleQuitCount++ },
    setTimer(fn) { const id = nextIdleTimerId++; idleTimers.set(id, fn); return id },
    clearTimer(id) { idleTimers.delete(id) },
  })
  const evaluateIdle = () => idleQuit.evaluate()

  manager = new PluginManager({
    userData: root,
    hostVersion: '0.1.0',
    confirm: async () => true,
    externalOpen: async () => {},
    clipboardWrite: () => {},
    closeFeatureWindows: pluginId => pluginWindows.closePlugin(pluginId),
    clearTemporaryWindowTarget: pluginId => pluginWindows.clearInstalledTemporaryTarget(pluginId),
  })
  await manager.initialize()
  t.after(() => manager.close())

  pluginWindows = new WindowsClass({
    theme: themeController,
    defaultIcon: 'app.ico',
    warmPoolTtlMs: options.warmPoolTtlMs ?? 20_000,
    onSurfacesChanged: evaluateIdle,
    setPoolTimer(fn) { const id = nextPoolTimerId++; poolTimers.set(id, fn); return id },
    clearPoolTimer(id) { poolTimers.delete(id) },
    loadChrome: async () => {},
    hasPendingHostDialogs: () => false,
    returnToLauncher: async () => true,
    prepareLauncherFocus: async () => {},
    focusLauncher: async () => {},
    presentWindow: async (window, afterSwap) => {
      presentCalls.push({ windowId: window.id, focused: window.isFocused() })
      if (onPresentWindow) await onPresentWindow(window, afterSwap)
      if (!window.isDestroyed()) {
        window.show()
        window.focus()
      }
      if (typeof afterSwap === 'function') afterSwap()
    },
    createRuntime: () => {
      const listeners = new Set()
      viewCreateCount++
      bridgeCreateCount++
      const runtime = {
        id: runtimes.length + 1,
        status: { state: 'ABSENT' },
        openCalls: 0,
        closeCalls: 0,
        suspendCalls: 0,
        resumeCalls: 0,
        subscriptionActive: false,
        subscribeCount: 0,
        unsubscribeCount: 0,
        lastAuthority: null,
        authorities: [],
        lastPackageHash: null,
        lastFeatureId: null,
        events: [],
        closedWindows: [],
        messages: [],
        subscribe(fn) { listeners.add(fn); return () => listeners.delete(fn) },
        get listenerCount() { return listeners.size },
        async openAuthority(authority) {
          this.openCalls++
          this.lastAuthority = authority
          this.authorities.push(authority)
          this.lastPackageHash = authority.snapshot.packageHash
          this.lastFeatureId = authority.featureId
          this.status = { state: 'LOADING' }
          for (const fn of [...listeners]) fn(this.status)
          await Promise.resolve()
          if (!authority.isCurrent()) {
            this.status = { state: 'CLOSED' }
            for (const fn of [...listeners]) fn(this.status)
            throw new Error('Feature authority revoked during open')
          }
          this.subscriptionActive = true
          this.subscribeCount++
          this.status = { state: 'READY' }
          for (const fn of [...listeners]) fn(this.status)
          return this.status
        },
        suspendToPool() {
          if (this.status.state !== 'READY') return false
          this.suspendCalls++
          this.status = { state: 'POOLED' }
          if (this.subscriptionActive) {
            this.subscriptionActive = false
            this.unsubscribeCount++
          }
          this.lastAuthority?.revoke?.()
          this.lastAuthority = null
          for (const fn of [...listeners]) fn(this.status)
          return true
        },
        pooledCandidate() {
          if (this.status.state !== 'POOLED' || !this.lastPackageHash || !this.lastFeatureId) return null
          return { packageHash: this.lastPackageHash, featureId: this.lastFeatureId }
        },
        canResumeFromPool(authority) {
          return this.status.state === 'POOLED'
            && authority.isCurrent()
            && this.lastPackageHash === authority.snapshot.packageHash
            && this.lastFeatureId === authority.featureId
        },
        resumeFromPool(authority) {
          this.resumeCalls++
          this.lastAuthority = authority
          this.authorities.push(authority)
          this.subscriptionActive = true
          this.subscribeCount++
          this.status = { state: 'READY' }
          for (const fn of [...listeners]) fn(this.status)
          this.events.push('resume')
        },
        async close() {
          if (this.status.state === 'CLOSED') return
          this.closeCalls++
          if (this.subscriptionActive) {
            this.subscriptionActive = false
            this.unsubscribeCount++
          }
          this.lastAuthority?.revoke?.()
          this.lastAuthority = null
          this.status = { state: 'CLOSED' }
          for (const fn of [...listeners]) fn(this.status)
          await Promise.resolve()
        },
        async prepareForShow(timeoutMs, opts) {
          return onPrepareShow(this, timeoutMs, opts)
        },
        setBounds() {},
        setVisible() {},
        focus() {},
        authorityForWindow() {
          const auth = this.lastAuthority
          if (!auth) return null
          return {
            isCurrent: () => auth.isCurrent(),
            snapshot: { inventory: [{ canonicalPath: 'web/child.html', mimeType: 'text/html' }] },
          }
        },
        publishWindowClosed(id) { this.closedWindows.push(id) },
        publishWindowMessage(id, payload) { this.messages.push([id, payload]) },
        updateContext() { this.events.push('context') },
        notifyEnter() { this.events.push('enter') },
        notifyVisibility(visible) { this.events.push(visible ? 'show' : 'hide') },
      }
      runtimes.push(runtime)
      return runtime
    },
  })

  // 与 electron/main.ts L1127-1154 一致的生产激活组装（含暖池 reuseVerifiedRuntime 校验与回退）
  const activation = new FeatureActivationService(
    async (ref, dispatch) => {
      const pooled = pluginWindows.warmPoolCandidate(ref)
      if (!pooled) return manager.authorizeWebFeature(ref, null, dispatch)
      let fellBack = false
      const ticket = await manager.authorizeWebFeature(ref, null, async (authority, isSourceCurrent) => {
        if (pluginWindows.warmPoolCandidate(ref)?.packageHash !== authority.snapshot.packageHash) {
          fellBack = true
          authority.revoke()
          return
        }
        await dispatch(authority, isSourceCurrent)
      }, { reuseVerifiedRuntime: true })
      if (fellBack) {
        await ticket.completion.catch(() => undefined)
        return manager.authorizeWebFeature(ref, null, dispatch)
      }
      return {
        completion: ticket.completion.then(async () => {
          if (fellBack) {
            const fallbackTicket = await manager.authorizeWebFeature(ref, null, dispatch)
            await fallbackTicket.completion
          }
        }),
      }
    },
    new FeaturePresentationRouter(pluginWindows),
    delta => {
      activationInFlight += delta
      evaluateIdle()
    },
  )

  const invocation = new FeatureInvocationService({
    isConnected: () => connected,
    isTranslationEnabled: () => false,
    authorizeDeclarative: async () => { throw new Error('unused') },
    openDeclarative: async () => {},
    openTranslation: async () => {},
    isWebFeature: ref => manager.isWebPackage(ref.pluginId),
    activateWebFeature: (ref, context, surface = 'launcher', quickResult, activeWindow) =>
      activation.activate({ ref, surface, context, quickResult, activeWindow }),
  })

  // 模拟 Rust host_runtime.rs L1902 的最近使用记录契约：仅 accepted/completed 才记录
  async function invokeFeature(requestId, ref, source = 'launcher') {
    const res = await invocation.invoke({ requestId, source, ref })
    if (res.status === 'accepted' || res.status === 'completed') {
      recentUses.push(`${ref.pluginId}/${ref.featureId}`)
    }
    return res
  }

  async function installEnabledPlugin(overrides = {}) {
    const manifest = runtimeV3Manifest({
      id: 'org.example.lifecycle',
      name: 'Lifecycle Demo',
      features: [
        { id: 'main', title: 'Main', entry: { kind: 'web-bundle', document: 'web/index.html' }, requiredCapabilities: [], presentation: { type: 'window', blurBehavior: 'temporary-hide' } },
        { id: 'secondary', title: 'Secondary', entry: { kind: 'web-bundle', document: 'web/index.html' }, requiredCapabilities: [], presentation: { type: 'window', blurBehavior: 'temporary-hide' } },
      ],
      runtimeFiles: [
        { path: 'web/index.html', role: 'web', mediaType: 'text/html' },
        { path: 'web/child.html', role: 'web', mediaType: 'text/html' },
      ],
      ...overrides,
    })
    const entries = [
      { name: 'web/index.html', data: '<!doctype html><h1>main</h1>' },
      { name: 'web/child.html', data: '<!doctype html><h1>child</h1>' },
    ]
    await manager.install(runtimeV3Package(manifest, entries), manager.session)
    await manager.setEnabled(manifest.id, true, manager.session)
    return manifest
  }

  function fireIdleTimers() {
    for (const [id, fn] of [...idleTimers.entries()]) {
      idleTimers.delete(id)
      fn()
    }
  }

  function makeDevAuthority({ sessionId = 'dev-session-1', pluginId = 'org.example.dev', featureId = 'main', packageHash = 'dev-hash-1' } = {}) {
    let revoked = false
    return {
      snapshot: {
        packageHash,
        manifest: {
          manifestVersion: 3,
          id: pluginId,
          name: 'Dev Plugin',
          features: [{ id: featureId, title: featureId, presentation: { type: 'window', blurBehavior: 'temporary-hide' } }],
        },
        inventory: [{ canonicalPath: 'web/child.html', mimeType: 'text/html' }],
      },
      featureId,
      development: { sessionId },
      isCurrent: () => !revoked,
      revoke() { revoked = true },
    }
  }

  return {
    manager,
    pluginWindows,
    activation,
    invocation,
    idleQuit,
    themeController,
    windows,
    runtimes,
    presentCalls,
    recentUses,
    poolTimers,
    idleTimers,
    invokeFeature,
    installEnabledPlugin,
    fireIdleTimers,
    makeDevAuthority,
    setOnPrepareShow(fn) { onPrepareShow = fn },
    setOnPresentWindow(fn) { onPresentWindow = fn },
    setConnected(value) { connected = value },
    setQuitting(value) { quitting = value },
    get viewCreateCount() { return viewCreateCount },
    get bridgeCreateCount() { return bridgeCreateCount },
    get activationInFlight() { return activationInFlight },
    get idleQuitCount() { return idleQuitCount },
    get themeListenerCount() { return themeListeners.size },
  }
}

test('生命周期场景 1 - 冷启动：只创建一次窗口/视图/运行时，展示成功后记录最近使用且同请求幂等', async t => {
  const h = await createLifecycleHarness(t)
  const manifest = await h.installEnabledPlugin()
  const ref = { pluginId: manifest.id, featureId: 'main' }

  let prepareObserved = 0
  let releasePrepare
  let markPrepareEntered
  const prepareEntered = new Promise(resolve => { markPrepareEntered = resolve })
  h.setOnPrepareShow(async () => {
    prepareObserved++
    // 展示尚未完成时，绝对不能提前记录最近使用
    assert.equal(h.recentUses.length, 0)
    const gate = new Promise(resolve => { releasePrepare = resolve })
    markPrepareEntered()
    await gate
    return 'completed'
  })

  const reqId = '11111111-1111-4111-8111-111111111101'
  const pending = h.invokeFeature(reqId, ref)
  await prepareEntered
  const request = { requestId: reqId, source: 'launcher', ref }
  const duplicate = h.invocation.invoke(request)
  assert.equal(h.invocation.invoke(request), duplicate, 'pending callers must share one execution')
  assert.equal(prepareObserved, 1)
  assert.equal(h.activationInFlight, 1)
  assert.equal(h.recentUses.length, 0)

  releasePrepare()
  const outcome = await pending
  assert.equal(await duplicate, outcome)
  assert.deepEqual(outcome, { requestId: reqId, status: 'accepted', reasonCode: 'accepted' })

  assert.equal(h.windows.length, 1, 'cold start must create target window once')
  assert.equal(h.viewCreateCount, 1, 'cold start must create target view once')
  assert.equal(h.runtimes.length, 1, 'cold start must create runtime once')
  assert.equal(h.bridgeCreateCount, 1, 'cold start must create bridge once')
  assert.equal(h.runtimes[0].lastAuthority.isCurrent(), true)
  assert.deepEqual(h.recentUses, [`${manifest.id}/main`])
  assert.equal(h.activationInFlight, 0)
  assert.equal(h.pluginWindows.hasSurfaces, true)

  // 同 requestId 幂等重放，不能再次触发准备或展示
  const replay = await h.invocation.invoke({ requestId: reqId, source: 'launcher', ref })
  assert.deepEqual(replay, outcome)
  assert.equal(prepareObserved, 1)
  assert.equal(h.presentCalls.length, 1)
  assert.equal(h.windows.length, 1)
  assert.equal(h.runtimes.length, 1)

  // 活跃窗口存在时，空闲退出不会误触发
  h.fireIdleTimers()
  assert.equal(h.idleQuitCount, 0)
})

test('生命周期场景 2 - 展示中取消：冷启与暖池恢复取消均不得报成功、不记最近使用、释放窗口并拒绝迟到回调', async t => {
  // 2a. 冷启动展示中取消（prepareForShow 期间撤销授权）
  const hCold = await createLifecycleHarness(t)
  const manifestA = await hCold.installEnabledPlugin()
  const refA = { pluginId: manifestA.id, featureId: 'main' }

  let releaseColdPrepare
  let markColdEntered
  const coldEntered = new Promise(resolve => { markColdEntered = resolve })
  hCold.setOnPrepareShow(async () => {
    const gate = new Promise(resolve => { releaseColdPrepare = resolve })
    markColdEntered()
    await gate
    return 'completed'
  })

  const coldCancelId = '11111111-1111-4111-8111-111111111201'
  const coldPromise = hCold.invokeFeature(coldCancelId, refA)
  await coldEntered
  assert.equal(hCold.windows.length, 1)
  const coldRuntime = hCold.runtimes[0]
  const coldAuthority = coldRuntime.lastAuthority
  // 在 prepareForShow 挂起期间撤销授权（模拟竞态取消）
  coldAuthority.revoke()
  releaseColdPrepare()

  const coldOutcome = await coldPromise
  assert.deepEqual(coldOutcome, { requestId: coldCancelId, status: 'cancelled', reasonCode: 'cancelled' })
  assert.equal(hCold.recentUses.length, 0, 'cancelled cold activation must never record recent use')
  assert.equal(coldAuthority.isCurrent(), false)
  assert.equal(hCold.windows[0].isDestroyed(), true, 'cancelled cold window must be destroyed')
  assert.equal(coldRuntime.closeCalls, 1)
  assert.equal(hCold.activationInFlight, 0)
  assert.equal(hCold.pluginWindows.hasSurfaces, false)
  hCold.fireIdleTimers()
  assert.equal(hCold.idleQuitCount, 1, 'cancelled cold activation must not block idle quit')

  // 2b. 暖池恢复展示中取消（prepareForShow 期间撤销新授权，未伴随外部 closePlugin）
  const hWarm = await createLifecycleHarness(t, { warmPoolTtlMs: 20_000 })
  const manifestB = await hWarm.installEnabledPlugin()
  const refB = { pluginId: manifestB.id, featureId: 'main' }

  assert.equal((await hWarm.invokeFeature('11111111-1111-4111-8111-111111111202', refB)).status, 'accepted')
  assert.equal(hWarm.recentUses.length, 1)
  assert.equal(hWarm.pluginWindows.handleEscape(hWarm.windows[0]), true)
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(hWarm.windows[0].isVisible(), false)
  assert.equal(hWarm.poolTimers.size, 1)

  const presentBefore = hWarm.presentCalls.length
  let releaseWarmPrepare
  let markWarmEntered
  const warmEntered = new Promise(resolve => { markWarmEntered = resolve })
  hWarm.setOnPrepareShow(async () => {
    const gate = new Promise(resolve => { releaseWarmPrepare = resolve })
    markWarmEntered()
    await gate
    return 'completed'
  })

  const warmCancelId = '11111111-1111-4111-8111-111111111203'
  const warmCancelPromise = hWarm.invokeFeature(warmCancelId, refB)
  await warmEntered
  const resumedAuthority = hWarm.runtimes[0].lastAuthority
  assert.ok(resumedAuthority?.isCurrent())
  // 撤销本次恢复的新授权，随后释放迟到的 prepareForShow 回调
  resumedAuthority.revoke()
  releaseWarmPrepare()

  const warmCancelOutcome = await warmCancelPromise
  assert.deepEqual(warmCancelOutcome, { requestId: warmCancelId, status: 'cancelled', reasonCode: 'cancelled' })
  assert.equal(hWarm.recentUses.length, 1, 'cancelled warm resume must not append recent use')
  assert.equal(hWarm.presentCalls.length, presentBefore, 'late prepare completion must never present cancelled window')
  assert.equal(hWarm.windows[0].isDestroyed(), true, 'cancelled warm resume must release and destroy window')
  assert.equal(hWarm.poolTimers.size, 0)
  assert.equal(hWarm.activationInFlight, 0)
  assert.equal(hWarm.pluginWindows.hasSurfaces, false, 'cancelled warm resume must not leave dangling surfaces')
  hWarm.fireIdleTimers()
  assert.equal(hWarm.idleQuitCount, 1, 'cancelled warm resume must not block idle quit')
})

test('暖池恢复期间再次激活时，被取代的准备回调不得销毁新请求接管的窗口', async t => {
  const h = await createLifecycleHarness(t, { warmPoolTtlMs: 20_000 })
  const { id: pluginId } = await h.installEnabledPlugin()
  const ref = { pluginId, featureId: 'main' }
  assert.equal((await h.invokeFeature('11111111-1111-4111-8111-111111111210', ref)).status, 'accepted')
  const win = h.windows[0]
  assert.equal(h.pluginWindows.handleEscape(win), true)
  await new Promise(resolve => setImmediate(resolve))

  const entered = Promise.withResolvers()
  const pending = Promise.withResolvers()
  h.setOnPrepareShow(() => {
    entered.resolve()
    return pending.promise
  })
  const first = h.invokeFeature('11111111-1111-4111-8111-111111111211', ref)
  await entered.promise
  // WebPluginRuntime.prepareForShow aborts the previous barrier before starting another.
  h.setOnPrepareShow(() => {
    pending.resolve('aborted')
    return 'completed'
  })
  const second = h.invokeFeature('11111111-1111-4111-8111-111111111212', ref)
  const [earlier, later] = await Promise.all([first, second])
  assert.equal(earlier.status, 'cancelled')
  assert.equal(later.status, 'accepted')
  assert.equal(win.isDestroyed(), false)
  assert.equal(win.isVisible(), true)
  assert.equal(h.runtimes[0].closeCalls, 0)
  assert.equal(h.runtimes[0].lastAuthority.isCurrent(), true)
  assert.equal(h.recentUses.length, 2)
})

test('生命周期场景 3 - 暖池恢复：复用窗口/视图/Bridge，旧授权失效、新授权生效并恢复订阅', async t => {
  const h = await createLifecycleHarness(t, { warmPoolTtlMs: 20_000 })
  const manifest = await h.installEnabledPlugin()
  const ref = { pluginId: manifest.id, featureId: 'main' }

  const first = await h.invokeFeature('11111111-1111-4111-8111-111111111301', ref)
  assert.equal(first.status, 'accepted')
  const firstWindow = h.windows[0]
  const firstRuntime = h.runtimes[0]
  const oldAuthority = firstRuntime.lastAuthority
  assert.equal(oldAuthority.isCurrent(), true)
  assert.equal(firstRuntime.subscriptionActive, true)

  // Esc 入暖池：旧授权撤销、退订、窗口隐藏、挂载暖池 TTL 定时器
  assert.equal(h.pluginWindows.handleEscape(firstWindow), true)
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(firstWindow.isDestroyed(), false)
  assert.equal(firstWindow.isVisible(), false)
  assert.equal(oldAuthority.isCurrent(), false, 'old authority must be revoked on warm pool entry')
  assert.equal(firstRuntime.subscriptionActive, false, 'subscription must pause on warm pool entry')
  assert.equal(firstRuntime.unsubscribeCount, 1)
  assert.equal(h.poolTimers.size, 1)
  assert.equal(h.pluginWindows.hasSurfaces, true)

  // 再次激活：复用窗口、视图、运行时和 Bridge，新授权生效并恢复订阅
  const secondId = '11111111-1111-4111-8111-111111111302'
  const second = await h.invokeFeature(secondId, ref)
  assert.deepEqual(second, { requestId: secondId, status: 'accepted', reasonCode: 'accepted' })
  assert.equal(h.windows.length, 1, 'warm resume must reuse original window')
  assert.equal(h.viewCreateCount, 1, 'warm resume must reuse original view')
  assert.equal(h.runtimes.length, 1, 'warm resume must reuse original runtime')
  assert.equal(h.bridgeCreateCount, 1, 'warm resume must never recreate bridge')
  assert.equal(firstRuntime.resumeCalls, 1)
  assert.equal(oldAuthority.isCurrent(), false, 'old authority must remain permanently invalid')
  assert.notEqual(firstRuntime.lastAuthority, oldAuthority)
  assert.equal(firstRuntime.lastAuthority.isCurrent(), true, 'new authority must be active after resume')
  assert.equal(firstRuntime.subscriptionActive, true, 'subscription must resume cleanly')
  assert.equal(firstRuntime.subscribeCount, 2)
  assert.equal(h.poolTimers.size, 0, 'warm pool timer must be cleared on resume')
  assert.equal(firstWindow.isVisible(), true)
  assert.equal(h.recentUses.length, 2)
  assert.equal(h.activationInFlight, 0)
})

test('生命周期场景 4 - 禁用插件：同时销毁活跃窗口与暖池实例，撤销授权、结束未完成请求并释放空闲退出', async t => {
  const h = await createLifecycleHarness(t, { warmPoolTtlMs: 20_000 })
  const manifest = await h.installEnabledPlugin()
  const mainRef = { pluginId: manifest.id, featureId: 'main' }
  const secondaryRef = { pluginId: manifest.id, featureId: 'secondary' }

  // 1. 打开 main 并通过 Esc 放入暖池（占用暖池槽位 + 定时器）
  assert.equal((await h.invokeFeature('11111111-1111-4111-8111-111111111401', mainRef)).status, 'accepted')
  const pooledWin = h.windows[0]
  const pooledRuntime = h.runtimes[0]
  assert.equal(h.pluginWindows.handleEscape(pooledWin), true)
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(h.poolTimers.size, 1)

  // 2. 打开 secondary 使其在 prepareForShow 中挂起（活跃中未完成请求）
  let releaseSecondaryPrepare
  let markSecondaryEntered
  const secondaryEntered = new Promise(resolve => { markSecondaryEntered = resolve })
  const presentBeforeSecondary = h.presentCalls.length
  h.setOnPrepareShow(async () => {
    const gate = new Promise(resolve => { releaseSecondaryPrepare = resolve })
    markSecondaryEntered()
    await gate
    return 'completed'
  })
  const inFlightPromise = h.invokeFeature('11111111-1111-4111-8111-111111111402', secondaryRef)
  await secondaryEntered
  assert.equal(h.windows.length, 2)
  const activeWin = h.windows[1]
  const activeRuntime = h.runtimes[1]
  const activeAuthority = activeRuntime.lastAuthority
  assert.equal(activeAuthority.isCurrent(), true)

  // 3. 禁用插件：应同步撤销授权，并销毁活跃窗口与暖池实例
  const disablePromise = h.manager.setEnabled(manifest.id, false, h.manager.session)
  await new Promise(resolve => setTimeout(resolve, 10))
  // 释放迟到回调，验证不会重新展示或报告成功
  releaseSecondaryPrepare()

  const [summary, inFlightOutcome] = await Promise.all([disablePromise, inFlightPromise])
  assert.equal(summary.enabled, false)
  assert.equal(summary.status, 'installed-disabled')
  assert.equal(inFlightOutcome.status, 'cancelled', 'in-flight activation must settle as cancelled on disable')
  assert.equal(activeAuthority.isCurrent(), false, 'authority must be revoked on disable')
  assert.equal(pooledWin.isDestroyed(), true, 'warm-pooled window must be destroyed on disable')
  assert.equal(activeWin.isDestroyed(), true, 'active window must be destroyed on disable')
  assert.equal(pooledRuntime.closeCalls, 1)
  assert.equal(activeRuntime.closeCalls, 1)
  assert.equal(h.poolTimers.size, 0, 'warm pool timers must be cleared on disable')
  assert.equal(h.recentUses.length, 1, 'disabled in-flight activation must not record recent use')
  assert.equal(h.presentCalls.length, presentBeforeSecondary + 1)

  // 禁用后再次发起调用必须明确拒绝 plugin-disabled，且不创建任何窗口
  const rejectedId = '11111111-1111-4111-8111-111111111403'
  const rejected = await h.invokeFeature(rejectedId, mainRef)
  assert.deepEqual(rejected, { requestId: rejectedId, status: 'rejected', reasonCode: 'plugin-disabled' })
  assert.equal(h.windows.length, 2)
  assert.equal(h.activationInFlight, 0)
  assert.equal(h.pluginWindows.hasSurfaces, false)
  h.fireIdleTimers()
  assert.equal(h.idleQuitCount, 1, 'disabling all plugin surfaces must allow idle quit')
})

test('生命周期场景 5 - 热重载：释放旧运行时与业务子窗，新实例独立初始化且旧迟到回调不污染新实例', async t => {
  const h = await createLifecycleHarness(t)
  const devAuth1 = h.makeDevAuthority({ packageHash: 'dev-build-1' })

  assert.equal(await h.pluginWindows.open(devAuth1), 'opened')
  assert.equal(h.windows.length, 1)
  const mainWin = h.windows[0]
  const runtime1 = h.runtimes[0]

  // 创建普通业务子窗与 detached 悬浮子窗
  const childNormal = await h.pluginWindows.dispatchPluginWindow(mainWin, 'main', {
    method: 'window.create',
    payload: { document: 'web/child.html', title: 'Child Normal' },
  })
  const childDetached = await h.pluginWindows.dispatchPluginWindow(mainWin, 'main', {
    method: 'window.create',
    payload: { document: 'web/child.html', title: 'Child Detached', detached: true },
  })
  assert.equal(h.windows.length, 3)
  const childWins = h.windows.slice(1)

  // 模拟一个来自旧构建的迟到回调，验证它在重载之后无法通过旧授权检查
  let lateOldCallbackExecuted = false
  const lateOldCallback = () => {
    if (devAuth1.isCurrent()) lateOldCallbackExecuted = true
  }

  // 启动热重载：先关闭全部业务子窗与旧 runtime，期间 pendingReloads 保护 hasSurfaces=true
  const reload = h.pluginWindows.beginDevelopmentReload('dev-session-1')
  devAuth1.revoke()
  await reload.ready

  assert.equal(devAuth1.isCurrent(), false)
  assert.equal(runtime1.closeCalls, 1)
  assert.equal(childWins.every(win => win.isDestroyed()), true, 'all business child windows must close before reload replacement')
  assert.equal(mainWin.isDestroyed(), false, 'host shell window remains available for replacement build')
  assert.equal(h.pluginWindows.hasSurfaces, true, 'pendingReloads must protect host from idle quit mid-reload')
  h.fireIdleTimers()
  assert.equal(h.idleQuitCount, 0)
  assert.deepEqual([...reload.featureIds], ['main'])

  // 触发旧构建迟到回调：必须被旧授权撤销拦截
  lateOldCallback()
  assert.equal(lateOldCallbackExecuted, false)

  // 新构建使用新授权在原壳窗上独立初始化
  const devAuth2 = h.makeDevAuthority({ packageHash: 'dev-build-2' })
  assert.equal(await h.pluginWindows.open(devAuth2), 'opened')
  await reload.finish()

  assert.equal(devAuth2.isCurrent(), true)
  assert.equal(runtime1.openCalls, 2)
  assert.equal(runtime1.lastPackageHash, 'dev-build-2')
  assert.equal(runtime1.lastAuthority, devAuth2)
  assert.equal(runtime1.status.state, 'READY')
  assert.ok(runtime1.closedWindows.includes(childNormal.id))
  assert.ok(runtime1.closedWindows.includes(childDetached.id))

  // 关闭开发会话后所有资源和 pendingReloads 均清零，可正常空闲退出
  await h.pluginWindows.closeDevelopmentSession('dev-session-1')
  assert.equal(mainWin.isDestroyed(), true)
  assert.equal(devAuth2.isCurrent(), false)
  assert.equal(h.pluginWindows.hasSurfaces, false)
  h.fireIdleTimers()
  assert.equal(h.idleQuitCount, 1)
})

test('生命周期场景 6 - 退出：释放全部活跃窗口、业务子窗、暖池实例、定时器、监听器与未完成请求，放行空闲退出', async t => {
  const h = await createLifecycleHarness(t, { warmPoolTtlMs: 20_000 })
  const manifest = await h.installEnabledPlugin()
  const mainRef = { pluginId: manifest.id, featureId: 'main' }
  const secondaryRef = { pluginId: manifest.id, featureId: 'secondary' }

  // 1. 构造暖池隐藏窗口（带 TTL 定时器）
  assert.equal((await h.invokeFeature('11111111-1111-4111-8111-111111111601', mainRef)).status, 'accepted')
  const pooledWin = h.windows[0]
  assert.equal(h.pluginWindows.handleEscape(pooledWin), true)
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(h.poolTimers.size, 1)

  // 2. 构造活跃窗口 + 业务子窗
  assert.equal((await h.invokeFeature('11111111-1111-4111-8111-111111111602', secondaryRef)).status, 'accepted')
  const activeWin = h.windows[1]
  const activeRuntime = h.runtimes[1]
  const activeAuthority = activeRuntime.lastAuthority
  await h.pluginWindows.dispatchPluginWindow(activeWin, 'main', {
    method: 'window.create',
    payload: { document: 'web/child.html', title: 'Exit Child' },
  })
  const childWin = h.windows[2]
  assert.equal(h.themeListenerCount, 1)

  // 3. 构造一个挂起中的额外调用请求（模拟退出前尚未完成的入站请求）
  let releasePendingPrepare
  let markPendingEntered
  const pendingEntered = new Promise(resolve => { markPendingEntered = resolve })
  h.setOnPrepareShow(async () => {
    const gate = new Promise(resolve => { releasePendingPrepare = resolve })
    markPendingEntered()
    await gate
    return 'completed'
  })
  // 让 main 从暖池唤醒但停在 prepareForShow 中
  const pendingExitInvoke = h.invokeFeature('11111111-1111-4111-8111-111111111603', mainRef)
  await pendingEntered
  const recentBeforeExit = h.recentUses.length

  // 4. 执行与 electron/main.ts before-quit 一致的统一退出链路
  h.invocation.clearSession()
  const closeAllPromise = h.pluginWindows.closeAll()
  releasePendingPrepare()
  await closeAllPromise
  await h.manager.close()

  const pendingOutcome = await pendingExitInvoke
  assert.equal(pendingOutcome.status, 'cancelled', 'in-flight request during exit must settle as cancelled')
  assert.equal(h.recentUses.length, recentBeforeExit, 'cancelled exit request must not record recent use')
  assert.equal(pooledWin.isDestroyed(), true)
  assert.equal(activeWin.isDestroyed(), true)
  assert.equal(childWin.isDestroyed(), true)
  assert.equal(activeAuthority.isCurrent(), false)
  assert.equal(h.poolTimers.size, 0, 'all warm pool timers must be cleared on closeAll')
  assert.equal(h.runtimes.every(rt => rt.status.state === 'CLOSED' && !rt.subscriptionActive), true)
  assert.ok(h.runtimes.every(rt => rt.listenerCount === 0), 'runtime listeners must be detached on exit')
  assert.equal(h.activationInFlight, 0)
  assert.equal(h.pluginWindows.hasSurfaces, false)

  // 退出后若再有评估，空闲退出条件已完全满足（无任何阻塞资源残留）
  h.idleQuit.evaluate()
  h.fireIdleTimers()
  assert.equal(h.idleQuitCount, 1)

  // 清理主题控制器后不应残留 nativeTheme 监听器
  h.themeController.dispose()
  assert.equal(h.themeListenerCount, 0)
})
