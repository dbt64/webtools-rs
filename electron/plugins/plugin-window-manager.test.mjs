import test from 'node:test'
import assert from 'node:assert/strict'
import { EventEmitter } from 'node:events'
import { readFile, mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { stripTypeScriptTypes } from 'node:module'
import { runInNewContext } from 'node:vm'
import { PluginManager } from './plugin-manager.ts'
import { isWebFeatureAuthority } from './web-feature-authority.ts'
import { runtimeV3Manifest, runtimeV3Package } from './fixtures.mjs'
import { PluginThemeController } from './plugin-theme-controller.ts'
import { DEFAULT_HOST_HEIGHT, DEFAULT_HOST_WIDTH } from '../services/host-window-geometry.ts'

const source = stripTypeScriptTypes((await readFile(new URL('./plugin-window-manager.ts', import.meta.url), 'utf8'))
  .replace(/^import .*\r?\n/gm, '').replace('export class PluginWindowManager', 'class PluginWindowManager'), { mode: 'transform' })

function focusHarness({ deferRuntimeOpen = false, shellSetsOpacity = false, warmPoolTtlMs = 0, presentWindow, onPrepareShow } = {}) {
  const windows = []
  const runtimes = []
  const handoffOrder = []
  const stages = []
  const poolTimers = new Map()
  let nextPoolTimerId = 1
  let surfacesChangedCalls = 0
  let returned = 0
  let returnApproval = Promise.resolve(true)
  let pendingDialogs = false
  let failNextOpen = false
  let finishRuntimeOpen
  let runtimeOpenStarted = false
  const lifecycle = []
  const runtimeOpenOptions = []
  const runtimeBounds = []
  const runtimeVisibility = []
  class Window extends EventEmitter {
    constructor(options) { super(); this.options = options; this.visible = false; this.focused = false; this.minimized = false; this.destroyed = false; this.opacity = 1; this.showInactiveCalls = 0; this.showCalls = 0; this.focusCalls = 0;
      this.webContents = Object.assign(new EventEmitter(), { setWindowOpenHandler() {}, isDestroyed() { return false }, send() {}, focus() {} }); windows.push(this) }
    isDestroyed() { return this.destroyed }
    isMinimized() { return this.minimized }
    isMaximized() { return false }
    isFocused() { return this.focused }
    isVisible() { return this.visible }
    isFocusable() { return this.options.focusable !== false }
    isEnabled() { return this.enabled !== false }
    restore() { this.minimized = false }
    moveTop() {}
    show() { this.showCalls++; const changed = !this.visible; this.visible = true; if (changed) this.emit('show') }
    showInactive() { this.showInactiveCalls++; const changed = !this.visible; this.visible = true; if (changed) this.emit('show') }
    hide() { const changed = this.visible; this.visible = false; this.focused = false; if (changed) this.emit('hide') }
    focus() { this.focusCalls++; if (this.refuseFocus) return; for (const w of windows) if (w !== this && w.focused) w.blur(); this.focused = true; this.emit('focus') }
    blur() { this.focused = false; this.emit('blur') }
    minimize() { this.blur(); this.minimized = true; this.emit('minimize') }
    getTitle() { return this.title } setTitle(value) { this.title = value } setIcon() {} setBackgroundColor() {} setMenu() {}
    setSkipTaskbar(value) { this.skipTaskbar = value } setAlwaysOnTop(value, level) { this.alwaysOnTop = value; this.alwaysOnTopLevel = level }
    setOpacity(value) { this.opacity = value }
    getBounds() { return this.bounds ?? { x: 20, y: 20, width: this.options.width ?? 960, height: this.options.height ?? 680 } }
    setBounds(value) { this.bounds = value }
    getContentSize() { return [960, 680] }
    destroy() { handoffOrder.push('plugin-destroy'); this.destroyed = true; this.visible = false; this.emit('closed') }
  }
  const Windows = runInNewContext(`${source}\nPluginWindowManager`, { BrowserWindow: Window, DEFAULT_HOST_HEIGHT, DEFAULT_HOST_WIDTH,
    randomUUID: () => 'business-window-1', BridgeWireError: class extends Error {},
    nativeImage: { createFromPath: () => ({ isEmpty: () => true }), createFromBuffer: bytes => ({ isEmpty: () => !bytes.length, toDataURL: () => 'data:image/png;base64,' + bytes.toString('base64') }) },
    PLUGIN_WINDOW_CHROME_CHANNELS: { state: 'state' },
    isWebFeatureAuthority: () => true,
    screen: { getCursorScreenPoint: () => ({}), getDisplayNearestPoint: () => ({ workArea: { x: 0, y: 0, width: 1440, height: 900 } }) }, Date, console, process, setImmediate, setTimeout, clearTimeout })
  const owner = new Windows({ theme: { current: { backgroundColor: '#fff' }, subscribe: () => () => {} }, defaultIcon: 'app.ico',
    onSurfacesChanged() { surfacesChangedCalls++ },
    warmPoolTtlMs,
    ...(presentWindow ? { presentWindow } : {}),
    setPoolTimer(fn) { const id = nextPoolTimerId++; poolTimers.set(id, fn); return id },
    clearPoolTimer(id) { poolTimers.delete(id) },
    startupStage(stage) { stages.push(stage) },
    loadChrome: async window => { if (shellSetsOpacity) window.setOpacity(0) },
    hasPendingHostDialogs: () => pendingDialogs, returnToLauncher: () => { returned++; handoffOrder.push('launcher-shown'); return returnApproval },
    prepareLauncherFocus: async () => { handoffOrder.push('foreground-permission-granted') },
    focusLauncher: async () => { handoffOrder.push('launcher-focused') }, createRuntime: () => {
      const listeners = new Set()
      const failOpen = failNextOpen; failNextOpen = false
      const rt = { status: { state: 'ABSENT' }, closes: 0, suspendCalls: 0, resumeCalls: 0, lastAuthority: null, lastPackageHash: null, lastFeatureId: null,
        subscribe(fn) { listeners.add(fn); return () => listeners.delete(fn) },
        async openAuthority(authority, _context, options) {
          runtimeOpenOptions.push(options)
          if (failOpen) throw new Error('Activation failed')
          runtimeOpenStarted = true
          this.lastAuthority = authority
          this.lastPackageHash = authority.snapshot.packageHash
          this.lastFeatureId = authority.featureId
          if (deferRuntimeOpen) {
            this.status = { state: 'LOADING' }; for (const fn of listeners) fn(this.status)
            await new Promise(resolve => { finishRuntimeOpen = resolve })
          }
          this.status = { state: 'READY' }; for (const fn of listeners) fn(this.status)
          return this.status
        },
        suspendToPool() {
          if (this.status.state !== 'READY') return false
          this.suspendCalls++
          this.status = { state: 'POOLED' }
          this.lastAuthority?.revoke?.()
          this.lastAuthority = null
          for (const fn of listeners) fn(this.status)
          return true
        },
        canResumeFromPool(authority) {
          return this.status.state === 'POOLED'
            && authority.isCurrent()
            && this.lastPackageHash === authority.snapshot.packageHash
            && this.lastFeatureId === authority.featureId
        },
        resumeFromPool(authority, context, activeWindow) {
          this.resumeCalls++
          this.lastAuthority = authority
          this.status = { state: 'READY' }
          for (const fn of listeners) fn(this.status)
          lifecycle.push(['resume', context, activeWindow])
        },
        async close() { this.closes++; await Promise.resolve(); this.lastAuthority?.revoke?.(); this.lastAuthority = null; this.status = { state: 'CLOSED' }; for (const fn of listeners) fn(this.status) },
        async prepareForShow(timeoutMs, opts) {
          if (typeof onPrepareShow === 'function') return onPrepareShow(this, timeoutMs, opts)
          return 'skipped'
        },
        setBounds(bounds) { runtimeBounds.push(bounds) }, setVisible(visible) { runtimeVisibility.push(visible) },
        focus() {}, authorityForWindow() { return { isCurrent: () => true, snapshot: { inventory: [{ canonicalPath: 'web/child.html', mimeType: 'text/html' }] } } }, publishWindowClosed() {}, publishWindowMessage() {}, updateContext(value, activeWindow) { lifecycle.push(['context', value, activeWindow]) }, notifyEnter() { lifecycle.push(['enter']) }, notifyVisibility(value) { lifecycle.push([value ? 'show' : 'hide']) } }
      runtimes.push(rt)
      return rt
    } })
  const makeAuthority = ({ blurBehavior = 'temporary-hide', sessionId, featureId = 'home', pluginId = 'org.example.focus', packageHash = 'hash' } = {}) => {
    let revoked = false
    return {
      snapshot: { packageHash, manifest: { manifestVersion: 3, id: pluginId, name: 'Focus', features: [{ id: featureId, title: featureId, presentation: { type: 'window', blurBehavior } }] } },
      featureId, ...(sessionId ? { development: { sessionId } } : {}),
      isCurrent: () => !revoked,
      revoke() { revoked = true },
    }
  }
  const open = (blurBehavior = 'temporary-hide', sessionId, featureId = 'home', context) => owner.open(makeAuthority({ blurBehavior, sessionId, featureId }), context)
  const createManager = () => { const window = new Window({}); owner.registerManagerWindow(window, async () => window.destroy()); window.show(); window.focus(); return window }
  return { owner, windows, runtimes, open, makeAuthority, createManager, lifecycle, runtimeOpenOptions, finishRuntimeOpen() { finishRuntimeOpen?.() }, runtimeBounds, runtimeVisibility, handoffOrder, stages,
    get surfacesChangedCalls() { return surfacesChangedCalls },
    get activePoolTimerCount() { return poolTimers.size },
    triggerPoolExpiry() { for (const [id, fn] of [...poolTimers.entries()]) { poolTimers.delete(id); fn() } },
    get runtimeOpenStarted() { return runtimeOpenStarted }, failNextOpen() { failNextOpen = true },
    setReturn(value) { returnApproval = value }, setDialogs(value) { pendingDialogs = value }, get returned() { return returned } }
}
const settleBlur = () => new Promise(resolve => setImmediate(resolve))

test('ordinary plugin uses the shared default host size', async () => {
  const h = focusHarness()
  await h.open()
  assert.equal(h.windows[0].options.width, DEFAULT_HOST_WIDTH)
  assert.equal(h.windows[0].options.height, DEFAULT_HOST_HEIGHT)
  await h.owner.closeAll()
})

test('plugin business windows share the feature runtime, can be managed, and close with their owner', async () => {
  const h = focusHarness()
  await h.open()
  const parent = h.windows[0]
  const created = await h.owner.dispatchPluginWindow(parent, 'main', { method: 'window.create', payload: { title: 'Preview', width: 640, height: 420 } })
  assert.equal(typeof created.id, 'string')
  const child = h.windows[1]
  assert.equal(child.options.parent, parent)
  assert.equal(child.options.title, 'Preview')
  assert.equal(child.options.width, 640)
  assert.equal(child.options.height, 420)
  assert.equal(child.options.skipTaskbar, true)
  assert.equal(child.options.frame, false)
  assert.equal(h.owner.getChromeState(child).customWindow, true)
  assert.equal(child.visible, true)

  await h.owner.dispatchPluginWindow(parent, 'main', { method: 'window.setBounds', payload: { id: created.id, x: 90, y: 70, width: 700, height: 460 } })
  assert.deepEqual({ ...child.bounds }, { x: 90, y: 70, width: 700, height: 460 })
  await h.owner.dispatchPluginWindow(parent, 'main', { method: 'window.setAlwaysOnTop', payload: { id: created.id, enabled: true } })
  assert.equal(child.alwaysOnTop, true)
  await h.owner.dispatchPluginWindow(parent, 'main', { method: 'window.hide', payload: { id: created.id } })
  assert.equal(child.visible, false)
  await h.owner.dispatchPluginWindow(parent, 'main', { method: 'window.show', payload: { id: created.id } })
  assert.equal(child.visible, true)

  await h.owner.closePlugin('org.example.focus')
  assert.equal(child.destroyed, true)
  assert.equal(parent.destroyed, true)
  assert.equal(h.owner.hasSurfaces, false)
})

test('detached unfocusable floating windows use showInactive, pop-up-menu top level, and right-dock geometry', async () => {
  const h = focusHarness()
  await h.open()
  const parent = h.windows[0]
  const created = await h.owner.dispatchPluginWindow(parent, 'main', {
    method: 'window.create',
    payload: {
      chrome: 'frameless',
      width: 360,
      minWidth: 320,
      maxWidth: 600,
      focusable: false,
      alwaysOnTop: true,
      detached: true,
      dock: 'right',
    },
  })
  const floating = h.windows[1]
  assert.equal(floating.options.parent, undefined)
  assert.equal(floating.options.focusable, false)
  assert.equal(floating.options.minWidth, 320)
  assert.equal(floating.options.maxWidth, 600)
  assert.equal(floating.options.width, 360)
  assert.equal(floating.options.height, 585)
  assert.equal(floating.options.x, 1060)
  assert.equal(floating.options.y, 295)
  assert.equal(floating.alwaysOnTop, true)
  assert.equal(floating.alwaysOnTopLevel, 'pop-up-menu')
  assert.equal(floating.showInactiveCalls, 1)
  assert.equal(floating.showCalls, 0)

  await h.owner.dispatchPluginWindow(parent, 'main', { method: 'window.hide', payload: { id: created.id } })
  assert.equal(floating.visible, false)
  await h.owner.dispatchPluginWindow(parent, 'main', { method: 'window.show', payload: { id: created.id } })
  assert.equal(floating.visible, true)
  assert.equal(floating.showInactiveCalls, 2)
  assert.equal(floating.focusCalls, 0)
  await h.owner.closeAll()
})

test('business windows can load a packaged child page and select frameless or native chrome', async () => {
  for (const [chrome, expectedFrame] of [['frameless', false], ['native', true]]) {
    const h = focusHarness()
    await h.open()
    const parent = h.windows[0]
    await h.owner.dispatchPluginWindow(parent, 'main', { method: 'window.create', payload: { document: 'web/child.html', chrome } })
    assert.equal(h.windows[1].options.frame, expectedFrame)
    assert.equal(h.runtimeOpenOptions[1].document, 'web/child.html')
    assert.equal(h.owner.getChromeState(h.windows[1]), null)
    await h.owner.closeAll()
  }
  const h = focusHarness()
  await h.open()
  await assert.rejects(() => h.owner.dispatchPluginWindow(h.windows[0], 'main', { method: 'window.create', payload: { document: 'web/missing.html' } }))
  assert.equal(h.windows.length, 1)
  await h.owner.closeAll()
})

test('host title bar controls only the custom window and keeps the plugin main window alive', async () => {
  const h = focusHarness()
  await h.open()
  const parent = h.windows[0]
  await h.owner.dispatchPluginWindow(parent, 'main', { method: 'window.create', payload: { title: 'Details' } })
  const child = h.windows[1]
  assert.equal(await h.owner.performChromeAction(child, 'pin'), true)
  assert.equal(child.alwaysOnTop, true)
  assert.equal(h.owner.getChromeState(child).alwaysOnTop, true)
  assert.equal(await h.owner.performChromeAction(child, 'close'), true)
  assert.equal(child.destroyed, true)
  assert.equal(parent.destroyed, false)
  await h.owner.closeAll()
})

test('business window becomes visible after shell loading sets opacity to zero', async () => {
  const h = focusHarness({ shellSetsOpacity: true })
  await h.open()
  await h.owner.dispatchPluginWindow(h.windows[0], 'main', { method: 'window.create', payload: { title: 'Preview' } })
  assert.equal(h.windows[1].visible, true)
  assert.equal(h.windows[1].opacity, 1)
  await h.owner.closeAll()
})

test('plugin activation presents the loading shell as soon as chrome is ready and reveals content once runtime is ready', async () => {
  const h = focusHarness({ deferRuntimeOpen: true })
  const opening = h.open()
  await settleBlur()
  const window = h.windows[0]
  assert.equal(h.runtimeOpenStarted, true)
  assert.equal(window.visible, true, 'chrome shell should present while runtime is still loading')
  assert.equal(h.owner.getChromeState(window).loading, true)
  assert.equal(h.runtimeVisibility.at(-1), false)
  assert.equal(h.owner.focusCurrentTemporaryWindow(), true)
  h.finishRuntimeOpen()
  await opening
  assert.equal(h.owner.getChromeState(window).loading, false)
  assert.equal(window.visible, true)
  assert.equal(h.runtimeVisibility.at(-1), true)
})

test('Esc waits for WPF acknowledgement, closes a temporary runtime, and retains a background window', async () => {
  const h = focusHarness()
  await h.open(); const temporary = h.windows[0]
  h.setDialogs(true)
  assert.equal(h.owner.handleEscape(temporary), false)
  assert.equal(h.returned, 0)
  h.setDialogs(false)
  let acknowledge
  h.setReturn(new Promise(resolve => { acknowledge = resolve }))
  assert.equal(h.owner.handleEscape(temporary), true)
  assert.equal(temporary.destroyed, false, 'WPF must acknowledge before teardown')
  acknowledge(true); await settleBlur()
  assert.equal(temporary.destroyed, true)
  assert.equal(h.owner.hasSurfaces, false, 'Esc teardown must release the idle-quit surface lease')
  assert.equal(h.owner.focusCurrentTemporaryWindow(), false)
  await h.open('background', undefined, 'background')
  assert.equal(h.owner.handleEscape(h.windows[1]), true)
  await settleBlur()
  assert.equal(h.windows[1].visible, true)
  assert.equal(h.returned, 2)
  await h.owner.closeAll()
})

test('Esc returns foreground permission before destroying the temporary plugin window', async () => {
  const h = focusHarness()
  await h.open()
  const plugin = h.windows[0]
  h.handoffOrder.length = 0

  assert.equal(h.owner.handleEscape(plugin), true)
  await new Promise(resolve => setTimeout(resolve, 10))

  assert.deepEqual(h.handoffOrder, [
    'launcher-shown',
    'foreground-permission-granted',
    'plugin-destroy',
    'launcher-focused',
  ])
  await h.owner.closeAll()
})

test('manual minimize and modal blur preserve the window until final owner focus settles', async () => {
  const h = focusHarness()
  await h.open(); const window = h.windows[0]
  window.minimize(); await settleBlur()
  assert.equal(window.visible, true)
  assert.equal(h.owner.focusCurrentTemporaryWindow(), true)
  assert.equal(window.minimized, false)
  h.setDialogs(true); window.blur(); await settleBlur()
  assert.equal(window.visible, true)
  h.setDialogs(false); window.focus(); h.owner.hostDialogsClosed(window); await settleBlur()
  assert.equal(window.visible, true)
  window.blur(); h.owner.hostDialogsClosed(window); await settleBlur()
  assert.equal(window.visible, false)
  assert.equal(h.owner.focusCurrentTemporaryWindow(), true)
  await h.owner.closeAll()
})

test('native file chooser disables its parent without hiding the plugin; ordinary blur still hides', async () => {
  const h = focusHarness(); await h.open(); const window = h.windows[0]
  window.enabled = false; window.blur(); await settleBlur()
  assert.equal(window.visible, true)
  window.enabled = true; window.focus()
  window.blur(); await settleBlur()
  assert.equal(window.visible, false)
  await h.owner.closeAll()
})

test('a ready runtime can create a child during initial preparation', async () => {
  const h = focusHarness({ onPrepareShow: async () => {
    await h.owner.dispatchPluginWindow(h.windows[0], 'main', { method: 'window.create', payload: {} })
    return 'completed'
  } })
  assert.equal(await h.open(), 'opened')
  assert.equal(h.windows.length, 2)
  await h.owner.closeAll()
})

test('aborting cold preparation does not expose the plugin or report success', async () => {
  const h = focusHarness({ onPrepareShow: async () => 'aborted' })
  assert.equal(await h.open(), 'cancelled')
  assert.ok(h.stages.includes('plugin-window-cancelled'))
  assert.equal(h.runtimeVisibility.includes(true), false)
  assert.equal(h.owner.hasSurfaces, false)
})

test('development reload retires detached child windows before serving replacement content', async () => {
  const h = focusHarness()
  await h.open('background', 'dev')
  const parent = h.windows[0]
  const create = () => h.owner.dispatchPluginWindow(parent, 'main', { method: 'window.create', payload: { detached: true } })
  await create()
  const reload = h.owner.beginDevelopmentReload('dev')
  await assert.rejects(create())
  await reload.ready
  assert.equal(h.windows[1].isDestroyed(), true)
  assert.equal(parent.isDestroyed(), false)
  await reload.finish()
  assert.equal(h.owner.hasSurfaces, false)
})

test('development reload clears only that session target before closing its old runtime', async () => {
  const h = focusHarness()
  await h.open('background', 'dev'); const dev = h.windows[0]
  await h.open(); const installed = h.windows[1]
  const reload = h.owner.beginDevelopmentReload('dev')
  assert.equal(h.owner.focusCurrentTemporaryWindow(), true)
  assert.equal(installed.focused, true)
  await reload.ready
  await h.open('background', 'dev')
  await reload.finish()
  assert.equal(h.windows.length, 2)
  dev.blur(); await settleBlur()
  await h.open('temporary-hide', 'dev', 'temporary')
  const second = h.owner.beginDevelopmentReload('dev')
  assert.equal(h.owner.focusCurrentTemporaryWindow(), false)
  await second.ready; await second.finish()
  assert.equal(dev.destroyed, true)
  assert.equal(installed.destroyed, true, 'successful background activation explicitly ends the previous temporary interface')
  await h.owner.closeAll()
})

test('temporary blur retains the exact installed/development window and restores it on summon', async () => {
  const { owner, windows, open } = focusHarness()
  await open(); const original = windows[0]
  original.blur(); await settleBlur()
  assert.equal(original.visible, false)
  assert.equal(owner.hasSurfaces, true)
  assert.equal(owner.focusCurrentTemporaryWindow(), true)
  assert.equal(original.visible, true)
  await open('background', undefined, 'background'); const installed = windows[1]
  await open('temporary-hide', 'development-1'); const development = windows[2]
  await settleBlur()
  await owner.closePlugin('org.example.focus')
  assert.equal(installed.destroyed, true)
  development.blur(); await settleBlur()
  assert.equal(owner.focusCurrentTemporaryWindow(), true)
  assert.equal(development.focused, true)
  await owner.closeAll()
  assert.equal(owner.focusCurrentTemporaryWindow(), false)
})

test('background activation clears the temporary target and does not hide on blur', async () => {
  const { owner, windows, open } = focusHarness()
  await open(); await open('background', undefined, 'background')
  windows[1].blur(); await settleBlur()
  assert.equal(windows[0].destroyed, true)
  assert.equal(windows[1].visible, true)
  assert.equal(owner.focusCurrentTemporaryWindow(), false)
  await owner.closeAll()
})

test('summon reports a failed foreground activation so WPF can show search', async () => {
  const h = focusHarness()
  await h.open()
  h.windows[0].blur(); await settleBlur()
  h.windows[0].refuseFocus = true
  assert.equal(h.owner.focusCurrentTemporaryWindow(), false)
  h.windows[0].refuseFocus = false
  assert.equal(h.owner.focusCurrentTemporaryWindow(), true)
  await h.owner.closeAll()
})

test('explicit switching ends the previous temporary interface and Esc leaves no hidden runtime history', async () => {
  const h = focusHarness()
  await h.open('temporary-hide', undefined, 'a')
  await h.open('temporary-hide', undefined, 'b')
  await settleBlur()
  assert.equal(h.windows[0].destroyed, true)
  h.owner.handleEscape(h.windows[1])
  await settleBlur()
  assert.equal(h.owner.focusCurrentTemporaryWindow(), false)
  await h.open('temporary-hide', undefined, 'b')
  assert.equal(h.windows.length, 3)
  assert.equal(h.owner.focusCurrentTemporaryWindow(), true)
  h.windows[2].emit('close', { preventDefault() {} })
  assert.equal(h.owner.focusCurrentTemporaryWindow(), false)
  await settleBlur()
  await h.open('temporary-hide', undefined, 'b')
  assert.equal(h.windows.length, 4)
  assert.equal(h.windows[1].destroyed, true)
  await h.owner.closeAll()
})

test('Manager shares the temporary target, modal blur, summon, and acknowledged Esc teardown', async () => {
  const h = focusHarness()
  const manager = h.createManager()
  manager.blur(); await settleBlur()
  assert.equal(manager.visible, false)
  assert.equal(h.owner.focusCurrentTemporaryWindow(), true)
  manager.minimize(); await settleBlur()
  assert.equal(manager.visible, true)
  assert.equal(h.owner.focusCurrentTemporaryWindow(), true)
  assert.equal(manager.minimized, false)
  h.setDialogs(true); manager.blur(); await settleBlur()
  assert.equal(manager.visible, true)
  h.setDialogs(false); manager.focus()
  let hostIntercepted = false
  manager.webContents.emit('before-input-event', { preventDefault() { hostIntercepted = true } }, { type: 'keyDown', key: 'Escape' })
  assert.equal(hostIntercepted, false, 'Manager menus and dialogs get the Escape key before host teardown')
  h.owner.handleEscape(manager); await settleBlur()
  assert.equal(manager.destroyed, true)
  assert.equal(h.owner.hasSurfaces, false)
  assert.equal(h.owner.focusCurrentTemporaryWindow(), false)
  await h.owner.closeAll()
})

test('failed replacement activation retains the previous temporary interface', async () => {
  const h = focusHarness()
  await h.open()
  h.failNextOpen()
  await assert.rejects(h.open('temporary-hide', undefined, 'failed'), /Activation failed/)
  assert.equal(h.windows[0].destroyed, false)
  assert.equal(h.windows[1].destroyed, true)
  assert.equal(h.owner.focusCurrentTemporaryWindow(), true)
  await h.owner.closeAll()
})

test('failed development restoration closes only that session and preserves an installed temporary target', async () => {
  const h = focusHarness()
  await h.open('background', 'dev')
  await h.open()
  const reload = h.owner.beginDevelopmentReload('dev')
  await reload.ready; await reload.finish()
  assert.equal(h.windows[0].destroyed, true)
  assert.equal(h.windows[1].destroyed, false)
  assert.equal(h.owner.focusCurrentTemporaryWindow(), true)
  await h.owner.closeAll()
})

test('switching Manager, ordinary plugin, and Translation-style background tears down only the previous temporary target', async () => {
  const h = focusHarness()
  const manager = h.createManager()
  await h.open(); await settleBlur()
  assert.equal(manager.destroyed, true)
  assert.equal(h.windows[1].options.frame, false)
  const nextManager = h.createManager(); await settleBlur()
  assert.equal(h.windows[1].destroyed, true)
  h.owner.activateBackgroundWindow(); await settleBlur()
  assert.equal(nextManager.destroyed, true)
  assert.equal(h.owner.focusCurrentTemporaryWindow(), false)
  await h.owner.closeAll()
})

test('failed WPF return retains the current temporary interface', async () => {
  const h = focusHarness()
  await h.open(); h.setReturn(Promise.resolve(false))
  h.owner.handleEscape(h.windows[0]); await settleBlur()
  assert.equal(h.windows[0].destroyed, false)
  assert.equal(h.owner.focusCurrentTemporaryWindow(), true)
  await h.owner.closeAll()
})

test('Plugin Window follows theme without replacing the window, altering geometry or retaining observers after closeAll', async t => {
  const root = await mkdtemp(join(tmpdir(), 'webtools-themed-window-'))
  const manager = new PluginManager({ userData: root, hostVersion: '0.1.0', confirm: async () => true,
    externalOpen: async () => {}, clipboardWrite() {}, ai: { complete: async () => ({ text: 'unused' }), getDefaultProviderInfo: async () => ({ providerName: 'test', model: 'test' }) } })
  await manager.initialize()
  t.after(async () => { manager.close(); await rm(root, { recursive: true, force: true }) })
  await manager.install(runtimeV3Package(), manager.session)
  await manager.setEnabled(runtimeV3Manifest().id, true, manager.session)
  let preference = 'light'
  const theme = new PluginThemeController(() => preference, Object.assign(new EventEmitter(), { shouldUseDarkColors: false }))
  t.after(() => theme.dispose())
  const windows = []
  class Window extends EventEmitter {
    constructor(options) { super(); this.options = options; this.background = options.backgroundColor; this.destroyed = false; this.visible = false;
      this.webContents = { setWindowOpenHandler() {}, on() {}, isDestroyed() { return false }, send() {} }; windows.push(this) }
    isDestroyed() { return this.destroyed }
    isMinimized() { return false }
    isMaximized() { return false }
    isFocused() { return this.visible }
    moveTop() {}
    show() { this.visible = true }
    focus() {}
    setTitle() {} setMenu() {}
    setIcon() {}
    setBackgroundColor(value) { this.background = value }
    getContentSize() { return [this.options.width, this.options.height] }
    destroy() { this.destroyed = true; this.emit('closed') }
  }
  const Windows = runInNewContext(`${source}\nPluginWindowManager`, {
    BrowserWindow: Window, DEFAULT_HOST_HEIGHT, DEFAULT_HOST_WIDTH, nativeImage: { createFromPath: () => ({ isEmpty: () => true }), createFromBuffer: () => ({ isEmpty: () => true }) },
    PLUGIN_WINDOW_CHROME_CHANNELS: { state: 'state' }, isWebFeatureAuthority,
    screen: { getCursorScreenPoint: () => ({ x: 0, y: 0 }), getDisplayNearestPoint: () => ({ workArea: { x: 0, y: 0, width: 1440, height: 900 } }) },
    Date, console,
  })
  const owner = new Windows({ theme, defaultIcon: 'app.ico', onSurfacesChanged() {}, createRuntime: () => {
    const listeners = new Set()
    return { status: { state: 'ABSENT' }, authority: undefined,
      subscribe(listener) { listeners.add(listener); return () => listeners.delete(listener) },
      async openAuthority(authority) { this.authority = authority; this.status = { state: 'READY' }; for (const listener of listeners) listener(this.status) },
      async close() { this.authority?.revoke(); await Promise.resolve(); this.status = { state: 'CLOSED' }; for (const listener of listeners) listener(this.status) },
      setBounds() {}, setVisible() {}, focus() {}, updateContext() {}, notifyEnter() {}, notifyVisibility() {}, async prepareForShow() { return 'skipped' },
    }
  } })
  const open = async () => { const dispatch = await manager.authorizeWebFeature({ pluginId: runtimeV3Manifest().id, featureId: 'hello' }, manager.session, authority => owner.open(authority)); await dispatch.completion }
  await open()
  assert.equal(windows[0].options.backgroundColor, '#ffffff')
  assert.equal(windows[0].options.width, DEFAULT_HOST_WIDTH)
  assert.equal(windows[0].options.height, DEFAULT_HOST_HEIGHT)
  assert.equal(windows[0].visible, true)
  preference = 'dark'; theme.refresh()
  assert.equal(windows[0].background, '#171717')
  await open()
  assert.equal(windows.length, 1)
  assert.equal(owner.hasSurfaces, true)
  await owner.closeAll()
  assert.equal(owner.hasSurfaces, false)
  preference = 'light'; theme.refresh()
  assert.equal(windows[0].background, '#171717')
})


test('retained window receives refreshed context before enter, while summon only changes visibility', async () => {
  const h = focusHarness()
  await h.open()
  assert.deepEqual(h.lifecycle, [['enter'], ['show']])
  const window = h.windows[0]
  window.blur(); await settleBlur()
  assert.equal(h.lifecycle.at(-1)[0], 'hide')
  await h.owner.focusCurrentTemporaryWindowAndWait()
  assert.equal(h.lifecycle.at(-1)[0], 'show')
  assert.equal(h.lifecycle.filter(item => item[0] === 'enter').length, 1)
  window.blur(); await settleBlur()
  h.lifecycle.length = 0
  await h.open('temporary-hide', undefined, 'home', { type: 'text', source: 'selected-text', text: 'new selection', ageMs: 0 })
  assert.equal(h.lifecycle[0][0], 'context')
  assert.equal(h.lifecycle[0][1].text, 'new selection')
  assert.deepEqual(h.lifecycle.slice(1), [['enter'], ['show']])
  assert.equal(h.windows.length, 1)
  await h.owner.closeAll()
})

test('frameless chrome stays centered and focusable without triggering floating mode', async () => {
  const h = focusHarness()
  await h.owner.open({
    snapshot: {
      packageHash: 'hash',
      manifest: {
        manifestVersion: 3,
        id: 'org.example.custom',
        name: 'Custom',
        features: [{ id: 'pad', title: 'Pad', presentation: { type: 'window', chrome: 'frameless', defaultWidth: 640, defaultHeight: 480 } }],
      },
    },
    featureId: 'pad',
    isCurrent: () => true,
    revoke() {},
  })
  const win = h.windows[0]
  assert.equal(win.options.focusable, true)
  assert.equal(win.options.alwaysOnTop, false)
  // 居中位置：(1440 - 640)/2 = 400, (900 - 480)/2 = 210
  assert.equal(win.options.x, 400)
  assert.equal(win.options.y, 210)
  assert.equal(h.runtimeBounds.at(-1).y, 0, 'frameless window content starts at y=0 without host titlebar')
  await h.owner.closeAll()
})

test('plugins without windowStyle use standard windows and declarative windowStyle floating is id-agnostic', async () => {
  const h = focusHarness()
  // 未声明 windowStyle 的插件即使 featureId === pinscreen + blurBehavior === background，也走标准窗口
  await h.owner.open({
    snapshot: {
      packageHash: 'hash-standard',
      manifest: {
        manifestVersion: 3,
        id: 'org.example.standard-pin',
        name: 'Standard Pin',
        features: [{ id: 'pinscreen', title: 'Standard Pin', presentation: { type: 'window', blurBehavior: 'background' } }],
      },
    },
    featureId: 'pinscreen',
    isCurrent: () => true,
    revoke() {},
  })
  const standardWin = h.windows[0]
  assert.equal(standardWin.options.focusable, true)
  assert.equal(standardWin.options.alwaysOnTop, false)
  assert.equal(standardWin.options.x, Math.round((1440 - standardWin.options.width) / 2))
  assert.notEqual(standardWin.options.x, 1440 - standardWin.options.width - 20)
  assert.equal(h.runtimeBounds.at(-1).y, 42, 'standard window keeps host titlebar')

  // 声明 windowStyle: 'floating' 的两个不同插件 ID 产生完全一致的悬浮窗口行为
  for (const [idx, id] of ['org.example.float-alpha', 'org.example.float-beta'].entries()) {
    await h.owner.open({
      snapshot: {
        packageHash: `hash-float-${idx}`,
        manifest: {
          manifestVersion: 3,
          id,
          name: `Float ${idx}`,
          features: [{ id: 'hud', title: 'HUD', presentation: { type: 'window', windowStyle: 'floating', defaultWidth: 360, defaultHeight: 300 } }],
        },
      },
      featureId: 'hud',
      isCurrent: () => true,
      revoke() {},
    })
    const floatWin = h.windows[idx + 1]
    assert.equal(floatWin.options.focusable, false)
    assert.equal(floatWin.options.alwaysOnTop, true)
    assert.equal(floatWin.options.x, Math.round((1440 - 360) / 2))
    assert.equal(h.runtimeBounds.at(-1).y, 0, 'floating window renders frameless without host titlebar')
    // 未显式写 blurBehavior 的 windowStyle: 'floating' 默认应为 background，失焦不隐藏
    floatWin.blur()
    await settleBlur()
    assert.equal(floatWin.isVisible(), true)
  }

  // 仅当显式声明 dock: 'right' 时才靠右停靠
  await h.owner.open({
    snapshot: {
      packageHash: 'hash-float-right',
      manifest: {
        manifestVersion: 3,
        id: 'org.example.float-docked',
        name: 'Float Docked',
        features: [{ id: 'hud', title: 'HUD', presentation: { type: 'window', windowStyle: 'floating', dock: 'right', defaultWidth: 360, defaultHeight: 300 } }],
      },
    },
    featureId: 'hud',
    isCurrent: () => true,
    revoke() {},
  })
  const dockedWin = h.windows[3]
  assert.equal(dockedWin.options.focusable, false)
  assert.equal(dockedWin.options.alwaysOnTop, true)
  assert.equal(dockedWin.options.x, 1440 - 360 - 20)
  await h.owner.closeAll()
})

test('re-opening an existing feature window without activeWindow preserves previous activeWindow snapshot', async () => {
  const h = focusHarness()
  const activeWin = { processName: 'Code', className: 'Chrome_WidgetWin_1', title: 'main.ts', pid: 4242, rect: { x: 0, y: 0, width: 1200, height: 800 } }
  const auth = () => ({
    snapshot: {
      packageHash: 'hash-aw',
      manifest: {
        manifestVersion: 3,
        id: 'org.example.aw',
        name: 'AW',
        features: [{ id: 'home', title: 'Home', presentation: { type: 'window', blurBehavior: 'background' } }],
      },
    },
    featureId: 'home',
    isCurrent: () => true,
    revoke() {},
  })
  await h.owner.open(auth(), undefined, activeWin)
  h.lifecycle.length = 0
  // 从 Manager 再次点击（activeWindow === undefined）不应清空已有快照
  await h.owner.open(auth(), undefined, undefined)
  const ctxEvent = h.lifecycle.find(item => item[0] === 'context')
  assert.ok(ctxEvent)
  assert.deepEqual(ctxEvent[2], activeWin)
  await h.owner.closeAll()
})

test('re-activating main feature shows main window instead of detached child when main window is hidden (C3)', async () => {
  const h = focusHarness()
  const auth = () => ({
    snapshot: {
      packageHash: 'hash-c3',
      manifest: {
        manifestVersion: 3,
        id: 'org.example.c3',
        name: 'C3 Plugin',
        features: [{ id: 'home', title: 'Home', presentation: { type: 'window', blurBehavior: 'background' } }],
      },
    },
    featureId: 'home',
    isCurrent: () => true,
    revoke() {},
  })
  await h.owner.open(auth())
  const mainWin = h.windows[0]
  assert.equal(mainWin.isVisible(), true)

  // 创建独立 detached 子窗，然后隐藏主窗
  const created = await h.owner.dispatchPluginWindow(mainWin, 'main', {
    method: 'window.create',
    payload: { title: 'Floating Child', width: 320, height: 240, detached: true, focusable: false, alwaysOnTop: true },
  })
  const childWin = h.windows[1]
  assert.ok(childWin)
  mainWin.hide()
  childWin.hide()
  assert.equal(mainWin.isVisible(), false)
  assert.equal(childWin.isVisible(), false)

  // 从搜索框重新激活主 feature（未指定 targetWindowId）必须先显示并聚焦主窗，而非弹出子窗
  await h.owner.open(auth())
  assert.equal(mainWin.isVisible(), true)
  assert.equal(childWin.isVisible(), false)

  // 仅当明确指定 targetWindowId 为该子窗且主窗隐藏时，才优先显示该子窗
  mainWin.hide()
  await h.owner.open(auth(), undefined, undefined, { targetWindowId: created.id })
  assert.equal(mainWin.isVisible(), false)
  assert.equal(childWin.isVisible(), true)
  await h.owner.closeAll()
})

test('returnWindowToLauncher routes through PluginWindowManager exitToBackground path (B2)', async () => {
  const h = focusHarness()
  await h.owner.open({
    snapshot: {
      packageHash: 'hash-b2',
      manifest: {
        manifestVersion: 3,
        id: 'org.example.b2',
        name: 'B2 Plugin',
        features: [{ id: 'home', title: 'Home', presentation: { type: 'window', blurBehavior: 'background' } }],
      },
    },
    featureId: 'home',
    isCurrent: () => true,
    revoke() {},
  })
  const mainWin = h.windows[0]
  assert.equal(mainWin.isVisible(), true)
  const returned = await h.owner.returnWindowToLauncher(mainWin)
  assert.equal(returned, true)
  assert.equal(mainWin.isVisible(), false)
  assert.ok(h.handoffOrder.includes('launcher-shown'))
  await h.owner.closeAll()
})

test('warm pool keeps single hidden zero-authority window across Esc, counts toward hasSurfaces, and resumes without rebuilding', async () => {
  const h = focusHarness({ warmPoolTtlMs: 45_000 })
  const auth1 = h.makeAuthority({ pluginId: 'org.example.clipboard', packageHash: 'v1-hash' })
  await h.owner.open(auth1, { kind: 'text', text: 'first' })
  const win1 = h.windows[0]
  assert.equal(h.stages.filter(s => s === 'browser-window-created').length, 1)
  assert.ok(h.stages.indexOf('browser-window-create-start') >= 0)
  assert.ok(h.stages.indexOf('browser-window-create-start') < h.stages.indexOf('browser-window-created'))
  assert.ok(h.stages.includes('plugin-prepare-show-skipped'))
  assert.ok(h.stages.includes('plugin-window-opened'))
  assert.equal(h.stages.filter(s => s === 'plugin-chrome-ready').length, 1)

  // Esc 返回 Launcher：进入暖池，隐藏不销毁，吊销旧 authority，仍计入 hasSurfaces
  assert.equal(h.owner.handleEscape(win1), true)
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(win1.isDestroyed(), false)
  assert.equal(win1.isVisible(), false)
  assert.equal(auth1.isCurrent(), false)
  assert.equal(h.runtimes[0].suspendCalls, 1)
  assert.equal(h.runtimes[0].status.state, 'POOLED')
  assert.equal(h.owner.hasSurfaces, true)
  assert.equal(h.activePoolTimerCount, 1)
  assert.ok(h.handoffOrder.includes('launcher-focused'))

  // 再次打开同一插件与同哈希版本：命中暖池秒恢复，不新建 BrowserWindow 或重调 openAuthority
  const auth2 = h.makeAuthority({ pluginId: 'org.example.clipboard', packageHash: 'v1-hash' })
  h.stages.length = 0
  await h.owner.open(auth2, { kind: 'text', text: 'second' })
  assert.equal(h.windows.length, 1)
  assert.equal(h.runtimeOpenOptions.length, 1)
  assert.equal(h.stages.filter(s => s === 'browser-window-created').length, 0)
  assert.ok(h.stages.includes('plugin-warm-pool-resumed'))
  assert.ok(h.stages.includes('plugin-window-opened'))
  assert.equal(h.stages.filter(s => s === 'plugin-chrome-ready').length, 0)
  assert.equal(h.runtimes[0].resumeCalls, 1)
  assert.equal(h.runtimes[0].status.state, 'READY')
  assert.equal(auth2.isCurrent(), true)
  assert.equal(h.activePoolTimerCount, 0)
  assert.equal(win1.isVisible(), true)

  // 再次 Esc 入池后等到 TTL 到期：销毁窗口并释放 hasSurfaces
  assert.equal(h.owner.handleEscape(win1), true)
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(h.activePoolTimerCount, 1)
  h.triggerPoolExpiry()
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(win1.isDestroyed(), true)
  assert.equal(h.runtimes[0].closes, 1)
  assert.equal(h.owner.hasSurfaces, false)
})

test('warm handoff returns shell focus to the plugin before presentation completes', async t => {
  let during = false
  const h = focusHarness({ warmPoolTtlMs: 20_000, presentWindow: async (win, afterSwap) => {
    win.show()
    if (!during) return
    win.focus()
    const focus = t.mock.method(h.runtimes[0], 'focus')
    win.webContents.emit('focus')
    assert.equal(focus.mock.callCount(), 0, 'do not reenter Chromium focus dispatch')
    if (during === 'event') await settleBlur()
    afterSwap?.()
    assert.equal(focus.mock.callCount(), 1)
    await settleBlur()
    assert.equal(focus.mock.callCount(), 1, 'the event and handoff must not both refocus')
    focus.mock.restore()
  } })
  t.after(() => h.owner.closeAll())
  await h.open()
  const win = h.windows[0]
  const listeners = win.webContents.listenerCount('focus')
  for (during of ['event', 'ack']) {
    assert.equal(h.owner.handleEscape(win), true)
    await settleBlur()
    await h.open()
    assert.equal(win.webContents.listenerCount('focus'), listeners)
  }
})

test('warm handoff does not redirect focus after revocation or on a non-focusable window', async t => {
  for (const focusable of [false, true]) {
    let resume
    const h = focusHarness({ warmPoolTtlMs: 20_000, presentWindow: async (win, afterSwap) => {
      if (!resume) { win.show(); return }
      if (!focusable) assert.equal(afterSwap, undefined)
      const focus = t.mock.method(h.runtimes[0], 'focus')
      win.webContents.emit('focus')
      resume.revoke()
      afterSwap?.()
      await settleBlur()
      assert.equal(focus.mock.callCount(), 0)
    } })
    t.after(() => h.owner.closeAll())
    const make = () => {
      const auth = h.makeAuthority()
      auth.snapshot.manifest.features[0].presentation.focusable = focusable
      return auth
    }
    await h.owner.open(make())
    const win = h.windows[0]
    assert.equal(h.owner.handleEscape(win), true)
    await settleBlur()
    resume = make()
    assert.equal(await h.owner.open(resume), 'cancelled')
    assert.equal(win.webContents.listenerCount('focus'), 0)
  }
})

test('warm handoff retries content focus on afterSwap when window.isFocused() was false during setImmediate', async t => {
  let resuming = false
  let checked = false
  const h = focusHarness({ warmPoolTtlMs: 20_000, presentWindow: async (win, afterSwap) => {
    win.show()
    if (!resuming) return
    const focus = t.mock.method(h.runtimes[0], 'focus')
    // 窗口此时尚未被标记为 focused，但外壳已经收到 focus 事件
    assert.equal(win.isFocused(), false)
    win.webContents.emit('focus')
    await settleBlur()
    assert.equal(focus.mock.callCount(), 0, 'unfocused setImmediate attempt must not call runtime.focus()')
    // 窗口随后真正获得焦点，原生交接回执到达，应允许重试一次
    win.focus()
    assert.equal(win.isFocused(), true)
    afterSwap?.()
    assert.equal(focus.mock.callCount(), 1, 'afterSwap must retry and restore plugin content focus once')
    // 再次触发恢复机会，不得重复调用
    afterSwap?.()
    await settleBlur()
    assert.equal(focus.mock.callCount(), 1, 'subsequent restore attempts must not refocus twice')
    checked = true
    focus.mock.restore()
  } })
  t.after(() => h.owner.closeAll())
  await h.open()
  const win = h.windows[0]
  assert.equal(h.owner.handleEscape(win), true)
  await settleBlur()
  resuming = true
  assert.equal(await h.open(), 'opened')
  assert.equal(checked, true)
  assert.equal(win.webContents.listenerCount('focus'), 0)
})

test('warm handoff revocation blocks focus restore even when the window is focused', async t => {
  let resume
  let checked = false
  const h = focusHarness({ warmPoolTtlMs: 20_000, presentWindow: async (win, afterSwap) => {
    win.show()
    if (!resume) return
    // 确保窗口处于真实聚焦、未关闭、未销毁且搜索栏不可见，使测试真正依赖 authority.isCurrent()
    win.focus()
    assert.equal(win.isFocused(), true)
    assert.equal(win.isDestroyed(), false)
    assert.equal(h.owner.getChromeState(win)?.search.visible, false)
    const focus = t.mock.method(h.runtimes[0], 'focus')
    win.webContents.emit('focus')
    resume.revoke()
    assert.equal(resume.isCurrent(), false)
    afterSwap?.()
    await settleBlur()
    assert.equal(focus.mock.callCount(), 0, 'revoked authority must block focus restore even when focused')
    checked = true
    focus.mock.restore()
  } })
  t.after(() => h.owner.closeAll())
  await h.owner.open(h.makeAuthority())
  const win = h.windows[0]
  assert.equal(h.owner.handleEscape(win), true)
  await settleBlur()
  resume = h.makeAuthority()
  assert.equal(await h.owner.open(resume), 'cancelled')
  assert.equal(checked, true)
  assert.equal(win.webContents.listenerCount('focus'), 0)
})

test('warm handoff does not refocus or leak listeners when the window closes or is destroyed before restore', async t => {
  for (const mode of ['close', 'destroy']) {
    let resuming = false
    let checked = false
    const h = focusHarness({ warmPoolTtlMs: 20_000, presentWindow: async (win, afterSwap) => {
      win.show()
      if (!resuming) return
      win.focus()
      const focus = t.mock.method(h.runtimes[0], 'focus')
      win.webContents.emit('focus')
      if (mode === 'close') await h.owner.closePlugin('org.example.focus')
      else win.destroy()
      afterSwap?.()
      await settleBlur()
      assert.equal(focus.mock.callCount(), 0, `${mode} before restore must not refocus`)
      checked = true
      focus.mock.restore()
    } })
    t.after(() => h.owner.closeAll())
    await h.open()
    const win = h.windows[0]
    assert.equal(h.owner.handleEscape(win), true)
    await settleBlur()
    resuming = true
    assert.equal(await h.open(), 'cancelled')
    assert.equal(checked, true)
    assert.equal(win.webContents.listenerCount('focus'), 0)
  }
})

test('warm handoff does not steal focus from the host search bar when search becomes visible before restore', async t => {
  let resuming = false
  let checked = false
  const h = focusHarness({ warmPoolTtlMs: 20_000, presentWindow: async (win, afterSwap) => {
    win.show()
    if (!resuming) return
    win.focus()
    assert.equal(win.isFocused(), true)
    const focus = t.mock.method(h.runtimes[0], 'focus')
    win.webContents.emit('focus')
    assert.equal(h.owner.applySearchUi(win, { type: 'show', placeholder: 'Search' }), null)
    assert.equal(h.owner.getChromeState(win)?.search.visible, true)
    afterSwap?.()
    await settleBlur()
    assert.equal(focus.mock.callCount(), 0, 'visible host search bar must block plugin content refocus')
    checked = true
    focus.mock.restore()
  } })
  t.after(() => h.owner.closeAll())
  await h.open()
  const win = h.windows[0]
  assert.equal(h.owner.handleEscape(win), true)
  await settleBlur()
  resuming = true
  assert.equal(await h.open(), 'opened')
  assert.equal(checked, true)
  assert.equal(win.webContents.listenerCount('focus'), 0)
})

test('warm handoff deduplicates focus restore across event-first, ack-first, and delayed-focus orders and bypasses floatingDirect', async t => {
  for (const order of ['event-first', 'ack-first', 'ack-before-focus']) {
    let resuming = false
    let checked = false
    const h = focusHarness({ warmPoolTtlMs: 20_000, presentWindow: async (win, afterSwap) => {
      win.show()
      if (!resuming) return
      const focus = t.mock.method(h.runtimes[0], 'focus')
      if (order === 'event-first') {
        win.focus()
        win.webContents.emit('focus')
        await settleBlur()
        assert.equal(focus.mock.callCount(), 1)
        afterSwap?.()
        await settleBlur()
        assert.equal(focus.mock.callCount(), 1)
      } else if (order === 'ack-first') {
        win.focus()
        win.webContents.emit('focus')
        afterSwap?.()
        assert.equal(focus.mock.callCount(), 1)
        await settleBlur()
        assert.equal(focus.mock.callCount(), 1)
      } else {
        assert.equal(win.isFocused(), false)
        win.webContents.emit('focus')
        afterSwap?.()
        assert.equal(focus.mock.callCount(), 0)
        win.focus()
        await settleBlur()
        assert.equal(focus.mock.callCount(), 1)
        afterSwap?.()
        assert.equal(focus.mock.callCount(), 1)
      }
      checked = true
      focus.mock.restore()
    } })
    t.after(() => h.owner.closeAll())
    await h.open()
    const win = h.windows[0]
    assert.equal(h.owner.handleEscape(win), true)
    await settleBlur()
    resuming = true
    assert.equal(await h.open(), 'opened')
    assert.equal(checked, true)
    assert.equal(win.webContents.listenerCount('focus'), 0)
  }

  // floatingDirect 保持静默绕过，不绑定 afterSwap 与外壳焦点恢复监听
  let floatingResuming = false
  let floatingChecked = false
  const hf = focusHarness({ warmPoolTtlMs: 20_000, presentWindow: async (win, afterSwap) => {
    win.showInactive()
    if (!floatingResuming) return
    assert.equal(afterSwap, undefined)
    assert.equal(win.webContents.listenerCount('focus'), 0)
    floatingChecked = true
  } })
  t.after(() => hf.owner.closeAll())
  const makeFloating = () => {
    const auth = hf.makeAuthority({ blurBehavior: 'background' })
    auth.snapshot.manifest.features[0].presentation = { type: 'window', windowStyle: 'floating', blurBehavior: 'background' }
    return auth
  }
  await hf.owner.open(makeFloating())
  const fwin = hf.windows[0]
  assert.equal(hf.owner.handleEscape(fwin), true)
  await settleBlur()
  floatingResuming = true
  assert.equal(await hf.owner.open(makeFloating()), 'opened')
  assert.equal(floatingChecked, true)
})

test('warm resume reuses the verified feature icon and restores a changed native title only', async t => {
  const h = focusHarness({ warmPoolTtlMs: 20_000 })
  t.after(() => h.owner.closeAll())
  let iconReads = 0
  const open = () => {
    const auth = h.makeAuthority()
    auth.snapshot.manifest.features[0].icon = { kind: 'asset', path: 'icon.png' }
    auth.snapshot.getResource = () => { iconReads++; return { bytes: Buffer.from('icon') } }
    return h.owner.open(auth)
  }
  await open()
  const win = h.windows[0]
  const reads = iconReads
  assert.ok(reads > 0)
  const setIcon = t.mock.method(win, 'setIcon')
  const setTitle = t.mock.method(win, 'setTitle')
  for (const changed of [false, true]) {
    assert.equal(h.owner.handleEscape(win), true)
    await new Promise(resolve => setImmediate(resolve))
    if (changed) win.title = 'temporary'
    assert.equal(await open(), 'opened')
    assert.equal(win.getTitle(), 'home')
    assert.equal(setTitle.mock.callCount(), Number(changed))
    assert.equal(setIcon.mock.callCount(), 0)
    assert.equal(iconReads, reads)
  }
  assert.equal(h.runtimes[0].resumeCalls, 2)
})

test('warm pool enforces single-slot eviction, packageHash upgrade eviction, closePlugin preemption, and grace=0 bypass', async () => {
  // 1) grace=0（warmPoolTtlMs=0）下关窗即毁不入池
  const zero = focusHarness({ warmPoolTtlMs: 0 })
  await zero.owner.open(zero.makeAuthority({ pluginId: 'org.example.zero' }))
  assert.equal(zero.owner.handleEscape(zero.windows[0]), true)
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(zero.windows[0].isDestroyed(), true)
  assert.equal(zero.owner.hasSurfaces, false)

  // 2) 单槽容量驱逐 + 升级淘汰 + closePlugin 抢占
  const h = focusHarness({ warmPoolTtlMs: 45_000 })
  await h.owner.open(h.makeAuthority({ pluginId: 'org.example.a', packageHash: 'a-v1' }))
  assert.equal(h.owner.handleEscape(h.windows[0]), true)
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(h.windows[0].isDestroyed(), false)

  // 打开 B 并关闭入池：先驱逐销毁 A，池内仅留 B
  await h.owner.open(h.makeAuthority({ pluginId: 'org.example.b', packageHash: 'b-v1' }))
  assert.equal(h.owner.handleEscape(h.windows[1]), true)
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(h.windows[0].isDestroyed(), true)
  assert.equal(h.windows[1].isDestroyed(), false)
  assert.equal(h.activePoolTimerCount, 1)

  // B 若版本哈希变更后再打开：先销毁旧暖池窗口再冷建
  await h.owner.open(h.makeAuthority({ pluginId: 'org.example.b', packageHash: 'b-v2' }))
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(h.windows[1].isDestroyed(), true)
  assert.equal(h.windows.length, 3)

  // 重新入池后由 closePlugin（禁用/卸载）抢占清空
  assert.equal(h.owner.handleEscape(h.windows[2]), true)
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(h.owner.hasSurfaces, true)
  await h.owner.closePlugin('org.example.b')
  assert.equal(h.windows[2].isDestroyed(), true)
  assert.equal(h.activePoolTimerCount, 0)
  assert.equal(h.owner.hasSurfaces, false)
})

test('PluginWindowManager awaits prepareForShow before presenting warm-pooled, temporary-hidden, and cold-started windows, and aborts presentation if preempted', async () => {
  const order = []
  const prepareCalls = []
  let gate = null
  const h = focusHarness({
    warmPoolTtlMs: 20_000,
    presentWindow: async win => { order.push(['present', win.id]); win.show() },
    onPrepareShow: async (_runtime, timeoutMs, opts) => {
      prepareCalls.push({ timeoutMs, opts })
      order.push(['prepare-start'])
      if (gate) await gate
      order.push(['prepare-done'])
      return 'completed'
    },
  })

  // 1) 冷启动：prepareForShow 必须在 setVisible(true) 之前完成，且传入冷启专用预算与订阅等待窗口
  const auth1 = h.makeAuthority({ pluginId: 'org.example.clip', packageHash: 'h1', blurBehavior: 'temporary-hide' })
  let releaseCold
  gate = new Promise(resolve => { releaseCold = resolve })
  const coldOpen = h.owner.open(auth1)
  await new Promise(resolve => setTimeout(resolve, 10))
  assert.ok(order.some(item => item[0] === 'prepare-start'))
  assert.equal(prepareCalls[0]?.timeoutMs, 260)
  assert.equal(prepareCalls[0]?.opts?.waitForSubscribeMs, 120)
  assert.equal(h.runtimeVisibility.includes(true), false, 'cold start must not reveal child view before prepareForShow settles')
  releaseCold()
  await coldOpen
  assert.equal(h.runtimeVisibility.includes(true), true)
  gate = null

  // 2) temporary-hide 隐藏后再次唤起：prepareForShow 必须在 presentWindow 之前完成
  const win = h.windows[0]
  win.hide()
  order.length = 0
  let releaseTemp
  gate = new Promise(resolve => { releaseTemp = resolve })
  const tempReopen = h.owner.open(h.makeAuthority({ pluginId: 'org.example.clip', packageHash: 'h1' }))
  await new Promise(resolve => setTimeout(resolve, 10))
  assert.deepEqual(order, [['prepare-start']])
  releaseTemp()
  await tempReopen
  assert.deepEqual(order.slice(0, 3), [['prepare-start'], ['prepare-done'], ['present', win.id]])
  gate = null

  // 3) 暖池唤醒：prepareForShow 必须在 presentWindow 之前完成并记录诊断 stage
  assert.equal(h.owner.handleEscape(win), true)
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(win.isVisible(), false)
  order.length = 0
  h.stages.length = 0
  h.runtimes[0].focus = () => order.push(['content-focus'])
  let releaseWarm
  gate = new Promise(resolve => { releaseWarm = resolve })
  const warmReopen = h.owner.open(h.makeAuthority({ pluginId: 'org.example.clip', packageHash: 'h1' }))
  await new Promise(resolve => setTimeout(resolve, 10))
  assert.deepEqual(order, [['prepare-start']])
  assert.equal(win.isVisible(), false)
  releaseWarm()
  await warmReopen
  assert.deepEqual(order, [['prepare-start'], ['prepare-done'], ['content-focus'], ['present', win.id], ['content-focus']])
  assert.ok(h.stages.includes('plugin-prepare-show-start'))
  assert.ok(h.stages.includes('plugin-prepare-show-done'))
  gate = null

  // 4) 等待暖池 prepareForShow 期间被 closePlugin 抢占：绝不再调用 presentWindow
  assert.equal(h.owner.handleEscape(win), true)
  await new Promise(resolve => setImmediate(resolve))
  order.length = 0
  let releasePreempt
  gate = new Promise(resolve => { releasePreempt = resolve })
  const preemptedOpen = h.owner.open(h.makeAuthority({ pluginId: 'org.example.clip', packageHash: 'h1' }))
  await new Promise(resolve => setTimeout(resolve, 10))
  await h.owner.closePlugin('org.example.clip')
  releasePreempt()
  assert.equal(await preemptedOpen, 'cancelled')
  assert.equal(order.some(item => item[0] === 'content-focus'), false)
  assert.equal(order.some(item => item[0] === 'present'), false, 'preempted window must not be presented after closePlugin')
  assert.equal(win.isDestroyed(), true)
})

test('first frame focuses feature content even when window.isFocused() is still false', async t => {
  const h = focusHarness()
  t.after(() => h.owner.closeAll())
  await h.open()
  const win = h.windows[0]
  win.hide()
  win.refuseFocus = true
  win.isFocused = () => false
  const focus = t.mock.method(h.runtimes[0], 'focus')
  const pending = h.owner.focusCurrentTemporaryWindowAndWait()
  await new Promise(resolve => setImmediate(resolve))
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(focus.mock.callCount(), 2, 'retry content focus without waiting for native focus')
  assert.equal(await pending, false)
})

test('focus is not applied twice on the focus-event path', async t => {
  const h = focusHarness()
  t.after(() => h.owner.closeAll())
  await h.open()
  const win = h.windows[0]
  win.hide()
  win.refuseFocus = true
  const focus = t.mock.method(h.runtimes[0], 'focus')
  const pending = h.owner.focusCurrentTemporaryWindowAndWait()
  await new Promise(resolve => setImmediate(resolve))
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(win.isFocused(), false)
  win.refuseFocus = false
  win.focus()
  assert.equal(await pending, true)
  assert.equal(focus.mock.callCount(), 2, 'only the initial attempt and one retry')
})

test('focusCurrentTemporaryWindowAndWait awaits prepareForShow before revealing a temporary-hidden feature window', async () => {
  const order = []
  let gate = null
  const h = focusHarness({
    onPrepareShow: async () => {
      order.push('prepare-start')
      if (gate) await gate
      order.push('prepare-done')
      return 'completed'
    },
  })
  await h.open('temporary-hide')
  const win = h.windows[0]
  win.blur(); await settleBlur()
  assert.equal(win.isVisible(), false)

  order.length = 0
  const origShow = win.show.bind(win)
  win.show = () => { order.push('win-show'); origShow() }

  let release
  gate = new Promise(resolve => { release = resolve })
  const summoning = h.owner.focusCurrentTemporaryWindowAndWait()
  await new Promise(resolve => setTimeout(resolve, 10))
  assert.deepEqual(order, ['prepare-start'])
  assert.equal(win.isVisible(), false)
  release()
  const ok = await summoning
  assert.equal(ok, true)
  assert.deepEqual(order, ['prepare-start', 'prepare-done', 'win-show'])
  await h.owner.closeAll()
})

test('F01 handleInput routes Escape and Ctrl+D across attached/detached, warm-pool, modal dialog, repeat, and IME composing states', async t => {
  const h = focusHarness({
    warmPoolTtlMs: 20_000,
  })
  t.after(() => h.owner.closeAll())
  await h.open('temporary-hide')
  const win = h.windows[0]

  // 1) IME 组合态下 Escape 与 Ctrl+D 均不得被宿主拦截
  let prevented = 0
  const emitShell = input => win.webContents.emit('before-input-event', { preventDefault() { prevented++ } }, { type: 'keyDown', ...input })

  emitShell({ key: 'Escape', isComposing: true })
  assert.equal(prevented, 0, 'IME composing Escape must pass through to renderer')
  assert.equal(win.isVisible(), true)

  emitShell({ key: 'd', control: true, isComposing: true })
  assert.equal(prevented, 0, 'IME composing Ctrl+D must pass through without toggling detached mode')
  assert.equal(h.owner.getChromeState(win)?.mode, 'attached')

  // 2) 自动重复按键（长按 Escape / Ctrl+D）均不得被宿主消费
  emitShell({ key: 'Escape', isAutoRepeat: true })
  emitShell({ key: 'd', control: true, isAutoRepeat: true })
  assert.equal(prevented, 0)
  assert.equal(h.owner.getChromeState(win)?.mode, 'attached')

  // 3) 原生宿主模态框期间 Escape 不得关闭或隐藏窗口
  h.setDialogs(true)
  emitShell({ key: 'Escape' })
  assert.equal(prevented, 0, 'Escape while host modal dialog is open must not hide/close window')
  assert.equal(win.isVisible(), true)
  h.setDialogs(false)

  // 4) 普通 attached 窗口按 Escape（暖池开启）：宿主在 before-input-event 消费并隐藏入暖池，不销毁窗口
  emitShell({ key: 'Escape' })
  assert.equal(prevented, 1)
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(win.isVisible(), false)
  assert.equal(win.isDestroyed(), false)

  // 5) 暖池重新唤起后按 Ctrl+D 切换为 detached 独立窗口，再按 Escape 宿主直接结束插件运行并销毁窗口
  await h.open('temporary-hide')
  assert.equal(win.isVisible(), true)
  emitShell({ key: 'd', control: true })
  assert.equal(prevented, 2)
  assert.equal(h.owner.getChromeState(win)?.mode, 'detached')
  assert.equal(win.isDestroyed(), false)

  emitShell({ key: 'Escape' })
  assert.equal(prevented, 3)
  await new Promise(resolve => setImmediate(resolve))
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(win.isDestroyed(), true)
})

test('R1-04 warm pool lifecycle matrix: immediate resume, single-slot eviction, TTL expiry, pool disabled, detached Escape, and modal Ctrl+D vs Escape', async t => {
  const settle = async () => {
    for (let i = 0; i < 4; i += 1) await new Promise(resolve => setImmediate(resolve))
  }

  // 1) 合格 attached 窗口按 Escape 入暖池，立即重入复用同一窗口与同一运行时实例
  {
    const h = focusHarness({ warmPoolTtlMs: 20_000 })
    t.after(() => h.owner.closeAll())
    await h.open('temporary-hide', undefined, 'ocr')
    const w0 = h.windows[0]
    const rt0 = h.runtimes[0]
    let prevented = 0
    w0.webContents.emit('before-input-event', { preventDefault() { prevented++ } }, { type: 'keyDown', key: 'Escape' })
    await settle()
    assert.equal(prevented, 1)
    assert.equal(w0.isVisible(), false)
    assert.equal(w0.isDestroyed(), false)
    assert.equal(rt0.suspendCalls, 1)
    assert.equal(rt0.closes, 0)
    assert.equal(h.activePoolTimerCount, 1)

    await h.open('temporary-hide', undefined, 'ocr')
    await settle()
    assert.equal(h.windows.length, 1, '立即重入必须复用原窗口对象')
    assert.equal(h.windows[0], w0)
    assert.equal(h.runtimes[0], rt0)
    assert.equal(rt0.resumeCalls, 1)
    assert.equal(w0.isVisible(), true)
    assert.equal(w0.isDestroyed(), false)
  }

  // 2) 单槽淘汰：OCR 入池后，另一 Feature 在 TTL 前入池 -> 原 OCR 窗口立即被销毁，再开 OCR 建新实例（推翻“仅 TTL 到期才销毁”）
  {
    const h = focusHarness({ warmPoolTtlMs: 20_000 })
    t.after(() => h.owner.closeAll())
    await h.open('temporary-hide', undefined, 'ocr')
    const wOcr1 = h.windows[0]
    const rtOcr1 = h.runtimes[0]
    wOcr1.webContents.emit('before-input-event', { preventDefault() {} }, { type: 'keyDown', key: 'Escape' })
    await settle()
    assert.equal(wOcr1.isDestroyed(), false)
    assert.equal(rtOcr1.suspendCalls, 1)

    await h.open('temporary-hide', undefined, 'other-feature')
    const wOther = h.windows[1]
    wOther.webContents.emit('before-input-event', { preventDefault() {} }, { type: 'keyDown', key: 'Escape' })
    await settle()
    assert.equal(wOcr1.isDestroyed(), true, '另一 Feature 入池必须立即淘汰并销毁旧暖池窗口')
    assert.equal(rtOcr1.closes, 1)
    assert.equal(wOther.isDestroyed(), false)
    assert.equal(h.activePoolTimerCount, 1)

    await h.open('temporary-hide', undefined, 'ocr')
    await settle()
    const wOcr2 = h.windows[2]
    const rtOcr2 = h.runtimes[2]
    assert.notEqual(wOcr2, wOcr1)
    assert.notEqual(rtOcr2, rtOcr1)
    assert.equal(wOcr2.isDestroyed(), false)
  }

  // 3) TTL 到期（可控时钟触发）：到期即销毁旧窗口与运行时，再开重建新实例
  {
    const h = focusHarness({ warmPoolTtlMs: 20_000 })
    t.after(() => h.owner.closeAll())
    await h.open('temporary-hide', undefined, 'ocr')
    const w1 = h.windows[0]
    const rt1 = h.runtimes[0]
    w1.webContents.emit('before-input-event', { preventDefault() {} }, { type: 'keyDown', key: 'Escape' })
    await settle()
    assert.equal(w1.isDestroyed(), false)
    assert.equal(h.activePoolTimerCount, 1)

    h.triggerPoolExpiry()
    await settle()
    assert.equal(w1.isDestroyed(), true)
    assert.equal(rt1.closes, 1)
    assert.equal(h.activePoolTimerCount, 0)

    await h.open('temporary-hide', undefined, 'ocr')
    await settle()
    assert.equal(h.windows.length, 2)
    assert.notEqual(h.windows[1], w1)
  }

  // 4) 暖池关闭（warmPoolTtlMs=0）：按 Escape 直接销毁不入池
  {
    const h = focusHarness({ warmPoolTtlMs: 0 })
    t.after(() => h.owner.closeAll())
    await h.open('temporary-hide', undefined, 'ocr')
    const w1 = h.windows[0]
    const rt1 = h.runtimes[0]
    w1.webContents.emit('before-input-event', { preventDefault() {} }, { type: 'keyDown', key: 'Escape' })
    await settle()
    assert.equal(rt1.suspendCalls, 0)
    assert.equal(w1.isDestroyed(), true)
    assert.equal(rt1.closes, 1)
  }

  // 5) 分离窗（Ctrl+D 往返后切 detached）按 Escape：直接 endPluginRun 销毁
  {
    const h = focusHarness({ warmPoolTtlMs: 20_000 })
    t.after(() => h.owner.closeAll())
    await h.open('temporary-hide', undefined, 'ocr')
    const w = h.windows[0]
    const rt = h.runtimes[0]
    let prevented = 0
    const send = input => w.webContents.emit('before-input-event', { preventDefault() { prevented++ } }, { type: 'keyDown', ...input })

    // Ctrl+D 往返 attached -> detached -> attached 均不销毁原窗口
    send({ key: 'd', control: true })
    assert.equal(h.owner.getChromeState(w)?.mode, 'detached')
    assert.equal(w.isDestroyed(), false)
    send({ key: 'd', control: true })
    assert.equal(h.owner.getChromeState(w)?.mode, 'attached')
    assert.equal(w.isDestroyed(), false)

    // 再切 detached 后按 Escape 销毁
    send({ key: 'd', control: true })
    assert.equal(h.owner.getChromeState(w)?.mode, 'detached')
    send({ key: 'Escape' })
    await settle()
    assert.equal(prevented, 4)
    assert.equal(rt.suspendCalls, 0)
    assert.equal(w.isDestroyed(), true)
    assert.equal(rt.closes, 1)
  }

  // 6) pendingDialogs=true 分别测 Escape 与 Ctrl+D：Escape 放行，主动送入 Ctrl+D 仍会切换 detached（如实锁定边界，不混为一谈）
  {
    const h = focusHarness({ warmPoolTtlMs: 20_000 })
    t.after(() => h.owner.closeAll())
    await h.open('temporary-hide', undefined, 'ocr')
    const w = h.windows[0]
    let escPrevented = 0
    let ctrlDPrevented = 0
    h.setDialogs(true)
    w.webContents.emit('before-input-event', { preventDefault() { escPrevented++ } }, { type: 'keyDown', key: 'Escape' })
    await settle()
    assert.equal(escPrevented, 0, 'pendingDialogs=true 时 Escape 放行')
    assert.equal(w.isVisible(), true)
    assert.equal(w.isDestroyed(), false)

    w.webContents.emit('before-input-event', { preventDefault() { ctrlDPrevented++ } }, { type: 'keyDown', key: 'd', control: true })
    await settle()
    assert.equal(ctrlDPrevented, 1, 'pendingDialogs=true 时若事件送达 handleInput，当前实现仍消费 Ctrl+D 并切换 detached')
    assert.equal(h.owner.getChromeState(w)?.mode, 'detached')
    assert.equal(w.isDestroyed(), false)
    h.setDialogs(false)
  }
})

test('RC-R2: transient blur while cold-start runtime is still loading does not prematurely hide temporary-hide window, and normal blur after ready still hides', async t => {
  const h = focusHarness({ deferRuntimeOpen: true })
  t.after(() => h.owner.closeAll())

  const opening = h.open('temporary-hide', undefined, 'ocr')
  await settleBlur()
  const win = h.windows[0]
  assert.equal(win.visible, true, 'chrome shell presented while runtime is loading')
  assert.equal(h.owner.getChromeState(win)?.loading, true)

  // Simulate transient focus competition (e.g. Super Panel WS_EX_NOACTIVATE / Snipaste topmost pin) during cold start
  win.blur()
  await settleBlur()
  assert.equal(win.visible, true, 'transient blur during cold-start loading must NOT hide the opening plugin window')

  // READY can reveal content, but must never reclaim foreground from another app.
  const calls = win.focusCalls
  h.finishRuntimeOpen()
  const status = await opening
  assert.equal(status, 'opened')
  assert.equal(win.visible, true, 'window remains visible when runtime reaches READY')
  assert.equal(win.focused, false)
  assert.equal(win.focusCalls, calls)
  win.focus()
  assert.equal(h.owner.getChromeState(win)?.loading, false)

  // Once fully opened and ready, normal user blur outside the window still triggers temporary-hide as designed
  win.blur()
  await settleBlur()
  assert.equal(win.visible, false, 'normal blur after READY still hides temporary-hide window')
})

test('READY leaves an explicitly minimized or hidden shell alone', async t => {
  for (const action of ['minimize', 'hide']) {
    const h = focusHarness({ deferRuntimeOpen: true })
    t.after(() => h.owner.closeAll())
    const opening = h.open()
    await settleBlur()
    const win = h.windows[0]
    win[action]()
    const calls = [win.focusCalls, win.showCalls]
    const focus = t.mock.method(h.runtimes[0], 'focus')
    h.finishRuntimeOpen()
    assert.equal(await opening, 'opened')
    assert.deepEqual([win.focusCalls, win.showCalls], calls)
    assert.equal(focus.mock.callCount(), 0)
    assert.equal(win.isMinimized(), action === 'minimize')
    assert.equal(win.isVisible(), action !== 'hide')
    assert.equal(win.isFocused(), false)
    assert.ok(!win.alwaysOnTop)
  }
})

test('active Windows plugin outranks pins only while active and keeps explicit pin state separate', { skip: process.platform !== 'win32' }, async t => {
  const h = focusHarness({ warmPoolTtlMs: 20_000 })
  t.after(() => h.owner.closeAll())
  await h.open()
  const win = h.windows[0]
  for (const action of ['blur', 'hide', 'minimize']) {
    assert.equal(win.alwaysOnTop, true)
    assert.equal(win.alwaysOnTopLevel, 'pop-up-menu')
    assert.equal(h.owner.getChromeState(win).alwaysOnTop, false)
    win[action]()
    await settleBlur()
    assert.equal(win.alwaysOnTop, false)
    assert.equal(await h.open(), 'opened')
  }
  assert.equal(h.owner.handleEscape(win), true)
  await settleBlur()
  assert.equal(win.alwaysOnTop, false)
  await h.open()
  assert.equal(win.alwaysOnTop, true)
  await h.owner.performChromeAction(win, 'pin')
  win.blur()
  await settleBlur()
  assert.equal(h.owner.getChromeState(win).alwaysOnTop, true)
  assert.equal(win.alwaysOnTop, true)
})

test('late native acknowledgements cannot undo a user switch on first or repeat activation', async t => {
  let interrupt = false
  const h = focusHarness({ presentWindow: async (win, _, canActivate) => {
    win.show()
    win.focus()
    if (interrupt) win.minimize()
    else win.blur()
    assert.equal(canActivate(), false)
  } })
  t.after(() => h.owner.closeAll())
  assert.equal(await h.open(), 'opened')
  const win = h.windows[0]
  assert.equal(win.focused, false)
  interrupt = true
  assert.equal(await h.open(), 'opened')
  assert.equal(win.minimized, true)
  assert.equal(win.focused, false)
})
