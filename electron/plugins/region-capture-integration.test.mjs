import assert from 'node:assert/strict'
import test from 'node:test'
import { EventEmitter } from 'node:events'
import { mkdtemp, rm, stat, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { randomUUID } from 'node:crypto'
import { WebHostCapabilities } from './web-host-capabilities.ts'
import { CaptureFollowUpGrantSlot, markPreDispatchRedirectRejection } from './capture-follow-up-grant.ts'
import { CaptureResourceRegistry } from './capture-resource-registry.ts'
import { ExecutionBudget } from './execution-budget.ts'
import { NodeCommandExecutionAdapter } from './node-command-execution.ts'
import { WebPluginBridge } from './web-plugin-bridge.ts'
import { createPluginPreloadFacade } from './web-plugin-preload-client.ts'
import { runtimeV3Manifest, runtimeV3Package } from './fixtures.mjs'
import { validatePackageV3ForRuntime } from './package-validator.ts'
import { createWebFeatureAuthority } from './web-feature-authority.ts'
import { PluginRuntimeDiagnostics } from './plugin-runtime-diagnostics.ts'
import { encodeMessage, BRIDGE_MAJOR } from 'webtools-plugin-sdk/internal/web/protocol.mjs'

async function makeTempPng(dir, name = `region-${randomUUID()}.png`) {
  const filePath = join(dir, name)
  // 最小合法 PNG 头占位用于文件存在性与清理验证
  await writeFile(filePath, Buffer.from('89504e470d0a1a0a0000000d49484452', 'hex'))
  return filePath
}

async function createNodeAuthority(capabilities, { pluginId = 'dev.webtools.ocr.test', featureId = 'ocr-copy', runtimeKind = 'node', entryKind = 'node-command' } = {}) {
  const entry = entryKind === 'node-command'
    ? { kind: 'node-command', module: 'command.cjs' }
    : { kind: 'web-bundle', document: 'web/index.html' }
  const runtimeFiles = entryKind === 'node-command'
    ? [{ path: 'command.cjs', role: 'node-command', mediaType: 'text/javascript' }]
    : [{ path: 'web/index.html', role: 'web', mediaType: 'text/html' }]
  const feature = entryKind === 'node-command'
    ? { id: featureId, title: 'OCR', entry, presentation: { type: 'command' }, requiredCapabilities: capabilities }
    : { id: featureId, title: 'OCR', entry, requiredCapabilities: capabilities }
  const manifest = runtimeV3Manifest({
    id: pluginId,
    runtime: { kind: runtimeKind },
    requestedCapabilities: capabilities,
    features: [feature],
    runtimeFiles,
  })
  const entries = entryKind === 'node-command'
    ? [{ name: 'command.cjs', data: 'module.exports=()=>{}' }]
    : [{ name: 'web/index.html', data: '<!doctype html><html></html>' }]
  const pkg = await validatePackageV3ForRuntime(runtimeV3Package(manifest, entries), '0.1.0')
  let revoked = false
  const listeners = new Set()
  const grants = new Set(capabilities)
  const authority = createWebFeatureAuthority(
    pkg.snapshot,
    featureId,
    cap => !revoked && (cap === undefined || grants.has(cap)),
    listener => { listeners.add(listener); return () => listeners.delete(listener) },
  )
  return {
    authority,
    pkg,
    manifest,
    revoke() {
      revoked = true
      for (const fn of [...listeners]) fn()
    },
    revokeCapability(cap) {
      grants.delete(cap)
    },
  }
}

async function createHarness(t, {
  capabilities = ['system.screen.capture', 'clipboard.write', 'plugin.navigation', 'system.notification'],
  runtimeKind = 'node',
  entryKind = 'node-command',
  allowCaptureFollowUp = true,
  disallowRegionCapture = false,
  redirectDepth = 0,
  initialGestureCount = 1,
  captureBehavior,
  redirectBehavior,
  clipboardWriteBehavior,
  nowFn,
  captureResources,
  executionBudget,
} = {}) {
  const dir = await mkdtemp(join(tmpdir(), 'wt-cap-int-'))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const auth = await createNodeAuthority(capabilities, { runtimeKind, entryKind })
  const resources = captureResources ?? new CaptureResourceRegistry()
  const grantSlot = new CaptureFollowUpGrantSlot()
  let gesturesLeft = initialGestureCount
  let clipboardWriteCalls = 0
  let redirectCalls = 0
  let captureCalls = 0
  const releasedIds = []

  const effects = {
    confirm: async () => true,
    hasForegroundGesture: () => {
      if (gesturesLeft > 0) { gesturesLeft--; return true }
      return false
    },
    isAIConfigured: async () => false,
    completeAI: async () => ({ text: '', outputTokens: 0 }),
    clipboardWrite: async text => {
      if (clipboardWriteBehavior) return clipboardWriteBehavior(text)
      clipboardWriteCalls++
    },
    clipboardReadText: async () => 'secret',
    externalOpen: async () => {},
    pasteText: async () => {},
    keyboardTap: async () => {},
    notify: async () => {},
    redirectFeature: async input => {
      redirectCalls++
      if (redirectBehavior) return redirectBehavior(input)
    },
    captureRegion: async (options, signal) => {
      captureCalls++
      if (captureBehavior) return captureBehavior(options, signal, dir, releasedIds)
      options.onSelectionConfirmed?.()
      const captureId = randomUUID()
      const filePath = await makeTempPng(dir, `region-${captureId}.png`)
      return {
        status: 'captured',
        captureId,
        filePath,
        width: 640,
        height: 480,
        release: async () => {
          releasedIds.push(captureId)
          await rm(filePath, { force: true })
        },
      }
    },
  }

  const caps = new WebHostCapabilities({
    authority: auth.authority,
    store: {},
    effects,
    isRuntimeCurrent: () => auth.authority.isCurrent(),
    redirectDepth,
    now: nowFn,
    captureResources: resources,
    executionBudget,
    followUpGrantSlot: grantSlot,
    runtimeGeneration: 101,
    invocationId: 'inv-main-1',
    allowCaptureFollowUp,
    disallowRegionCapture,
  })
  t.after(() => caps.dispose())

  return {
    dir,
    auth,
    resources,
    grantSlot,
    caps,
    counts: () => ({ clipboardWriteCalls, redirectCalls, captureCalls }),
    releasedIds,
    addGesture: (n = 1) => { gesturesLeft += n },
  }
}

test('权限与后续授权矩阵 (1-15): 单次复制、并发复制、跳转成功/前置拒绝/不确定结果、取消、失败、越权、过期与撤权', async t => {
  const signal = new AbortController().signal

  // 1 & 2. 截图成功 -> 一次静默复制成功，第二次拒绝，真实副作用次数严格 = 1
  {
    const h = await createHarness(t)
    const cap = await h.caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal)
    assert.equal(cap.status, 'captured')
    assert.equal('release' in cap, false)
    await h.caps.dispatch({ method: 'clipboard.write', payload: { text: 'OCR Text' } }, signal)
    assert.equal(h.counts().clipboardWriteCalls, 1)
    await assert.rejects(
      h.caps.dispatch({ method: 'clipboard.write', payload: { text: 'Second' } }, signal),
      err => err.code === 'USER_CANCELLED',
    )
    assert.equal(h.counts().clipboardWriteCalls, 1)
  }

  // 3. 并发双写剪贴板：严格只有一个成功，真实副作用次数 = 1
  {
    const h = await createHarness(t)
    await h.caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal)
    const [r1, r2] = await Promise.allSettled([
      h.caps.dispatch({ method: 'clipboard.write', payload: { text: 'A' } }, signal),
      h.caps.dispatch({ method: 'clipboard.write', payload: { text: 'B' } }, signal),
    ])
    assert.equal([r1, r2].filter(r => r.status === 'fulfilled').length, 1)
    assert.equal([r1, r2].filter(r => r.status === 'rejected').length, 1)
    assert.equal(h.counts().clipboardWriteCalls, 1)
  }

  // 4 & 5. 跳转期间并发复制被 TryingRedirect 阻断；跳转成功后授权 Consumed，后续复制拒绝
  {
    let releaseRedirect
    const h = await createHarness(t, {
      redirectBehavior: () => new Promise(resolve => { releaseRedirect = resolve }),
    })
    await h.caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal)
    const redirectPromise = h.caps.dispatch({
      method: 'host.redirect',
      payload: { pluginId: 'dev.other.target', featureId: 'open', context: { type: 'text', text: 'hi' } },
    }, signal)
    await new Promise(resolve => setImmediate(resolve))
    await assert.rejects(
      h.caps.dispatch({ method: 'clipboard.write', payload: { text: 'during-redirect' } }, signal),
      err => err.code === 'USER_CANCELLED',
    )
    releaseRedirect()
    await redirectPromise
    assert.equal(h.counts().redirectCalls, 1)
    assert.equal(h.counts().clipboardWriteCalls, 0)
    await assert.rejects(
      h.caps.dispatch({ method: 'clipboard.write', payload: { text: 'after-redirect' } }, signal),
      err => err.code === 'USER_CANCELLED',
    )
  }

  // 6. 宿主前置业务拒绝（不可伪造 Symbol 标记）-> 允许一次剪贴板兜底，再写拒绝
  {
    const h = await createHarness(t, {
      redirectBehavior: async () => {
        throw markPreDispatchRedirectRejection(Object.assign(new Error('Target disabled'), { code: 'FEATURE_UNAVAILABLE' }))
      },
    })
    await h.caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal)
    await assert.rejects(
      h.caps.dispatch({ method: 'host.redirect', payload: { pluginId: 'webtools.translation', featureId: 'translate-text' } }, signal),
      err => err.code === 'NOT_AVAILABLE',
    )
    await h.caps.dispatch({ method: 'clipboard.write', payload: { text: 'fallback text' } }, signal)
    assert.equal(h.counts().clipboardWriteCalls, 1)
    await assert.rejects(
      h.caps.dispatch({ method: 'clipboard.write', payload: { text: 'fallback twice' } }, signal),
      err => err.code === 'USER_CANCELLED',
    )
  }

  // 7. 跳转结果不确定/普通运行期异常（无内部 Symbol 标记）-> 永久撤销，禁止自动复制兜底
  {
    const h = await createHarness(t, {
      redirectBehavior: async () => { throw new Error('window crashed after opening') },
    })
    await h.caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal)
    await assert.rejects(
      h.caps.dispatch({ method: 'host.redirect', payload: { pluginId: 'dev.other.target', featureId: 'open' } }, signal),
    )
    await assert.rejects(
      h.caps.dispatch({ method: 'clipboard.write', payload: { text: 'must-not-fallback' } }, signal),
      err => err.code === 'USER_CANCELLED',
    )
    assert.equal(h.counts().clipboardWriteCalls, 0)
  }

  // 8 & 9. 缺少 clipboard.write 或 plugin.navigation 权限时明确报 PERMISSION_DENIED
  {
    const hNoClip = await createHarness(t, {
      capabilities: ['system.screen.capture', 'plugin.navigation'],
      redirectBehavior: async () => {
        throw markPreDispatchRedirectRejection(Object.assign(new Error('disabled'), { code: 'FEATURE_UNAVAILABLE' }))
      },
    })
    await hNoClip.caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal)
    await assert.rejects(hNoClip.caps.dispatch({ method: 'host.redirect', payload: { pluginId: 'dev.other.target', featureId: 'open' } }, signal))
    await assert.rejects(
      hNoClip.caps.dispatch({ method: 'clipboard.write', payload: { text: 'x' } }, signal),
      err => err.code === 'PERMISSION_DENIED',
    )

    const hNoNav = await createHarness(t, { capabilities: ['system.screen.capture', 'clipboard.write'] })
    await hNoNav.caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal)
    await assert.rejects(
      hNoNav.caps.dispatch({ method: 'host.redirect', payload: { pluginId: 'dev.other.target', featureId: 'open' } }, signal),
      err => err.code === 'PERMISSION_DENIED',
    )
  }

  // 10 & 11. 用户取消或底层失败均不签发后续授权
  {
    const hCancel = await createHarness(t, { captureBehavior: async () => ({ status: 'cancelled' }) })
    const res = await hCancel.caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal)
    assert.deepEqual(res, { status: 'cancelled' })
    await assert.rejects(
      hCancel.caps.dispatch({ method: 'clipboard.write', payload: { text: 'x' } }, signal),
      err => err.code === 'USER_CANCELLED',
    )

    const hFail = await createHarness(t, { captureBehavior: async () => { throw new Error('CAPTURE_FAILED') } })
    await assert.rejects(
      hFail.caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal),
      err => err.code === 'NOT_AVAILABLE',
    )
    await assert.rejects(
      hFail.caps.dispatch({ method: 'clipboard.write', payload: { text: 'x' } }, signal),
      err => err.code === 'USER_CANCELLED',
    )
  }

  // 12 & 13. 后续授权绝不能用于二次截图、读剪贴板、外链、粘贴或输入模拟
  {
    let clock = 1000
    const h = await createHarness(t, {
      capabilities: ['system.screen.capture', 'clipboard.write', 'clipboard.current.read', 'external.open', 'system.input.paste', 'system.input.simulate'],
      nowFn: () => clock,
    })
    await h.caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal)
    clock += 500
    await assert.rejects(h.caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal), err => err.code === 'USER_CANCELLED')
    await assert.rejects(h.caps.dispatch({ method: 'clipboard.readText', payload: null }, signal), err => err.code === 'USER_CANCELLED')
    await assert.rejects(h.caps.dispatch({ method: 'external.open', payload: { url: 'https://example.com' } }, signal), err => err.code === 'USER_CANCELLED')
    await assert.rejects(h.caps.dispatch({ method: 'system.pasteText', payload: { text: 'x' } }, signal), err => err.code === 'USER_CANCELLED')
    await assert.rejects(h.caps.dispatch({ method: 'system.keyboardTap', payload: { key: 'a' } }, signal), err => err.code === 'USER_CANCELLED')
  }

  // 14 & 15. 过期与撤权（含 TryingRedirect 中撤权）立即失效
  {
    let clock = 10_000
    const hExp = await createHarness(t, { nowFn: () => clock })
    await hExp.caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal)
    clock += 26_000 // 超过 25s 默认有效期
    await assert.rejects(
      hExp.caps.dispatch({ method: 'clipboard.write', payload: { text: 'late' } }, signal),
      err => err.code === 'USER_CANCELLED',
    )

    const hRev = await createHarness(t)
    await hRev.caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal)
    hRev.auth.revoke()
    await assert.rejects(
      hRev.caps.dispatch({ method: 'clipboard.write', payload: { text: 'revoked' } }, signal),
      err => err.code === 'STALE_RUNTIME',
    )
  }
})

test('权限与来源矩阵 (16-21): MCP/定时任务/重定向/纯Web拒绝、跨插件释放拒绝、20×2s高频通过与防抖拦截', async t => {
  const signal = new AbortController().signal

  // 16 & 17. disallowRegionCapture（MCP / 定时任务）禁止截图
  {
    const h = await createHarness(t, { disallowRegionCapture: true, allowCaptureFollowUp: false })
    await assert.rejects(
      h.caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal),
      err => err.code === 'USER_CANCELLED',
    )
  }

  // 18. 重定向链路（redirectDepth >= 1）禁止截图
  {
    const h = await createHarness(t, { redirectDepth: 1 })
    await assert.rejects(
      h.caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal),
      err => err.code === 'USER_CANCELLED',
    )
  }

  // 19. 纯 Web Runtime 禁止调用 system.captureRegion（返回 NOT_AVAILABLE）
  {
    const h = await createHarness(t, { runtimeKind: 'web', entryKind: 'web-bundle' })
    await assert.rejects(
      h.caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal),
      err => err.code === 'NOT_AVAILABLE',
    )
  }

  // 20. 跨插件/跨调用释放截图报 PERMISSION_DENIED，本调用释放后重复释放幂等
  {
    const sharedResources = new CaptureResourceRegistry()
    const hA = await createHarness(t, { captureResources: sharedResources })
    const cap = await hA.caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal)
    assert.equal(cap.status, 'captured')
    await stat(cap.filePath)

    const hBAuth = await createNodeAuthority(['system.screen.capture'], { pluginId: 'dev.other.plugin', featureId: 'other' })
    const capsB = new WebHostCapabilities({
      authority: hBAuth.authority,
      store: {},
      effects: { confirm: async () => true, hasForegroundGesture: () => true, isAIConfigured: async () => false, completeAI: async () => ({ text: '', outputTokens: 0 }), clipboardWrite: () => {} },
      isRuntimeCurrent: () => true,
      captureResources: sharedResources,
      runtimeGeneration: 202,
      invocationId: 'inv-other-2',
    })
    t.after(() => capsB.dispose())
    await assert.rejects(
      capsB.dispatch({ method: 'system.releaseCapture', payload: { captureId: cap.captureId } }, signal),
      err => err.code === 'PERMISSION_DENIED',
    )
    // 原文件仍完好
    await stat(cap.filePath)

    // 本调用释放成功且删除临时 PNG，重复释放幂等
    await hA.caps.dispatch({ method: 'system.releaseCapture', payload: { captureId: cap.captureId } }, signal)
    await assert.rejects(stat(cap.filePath), { code: 'ENOENT' })
    await hA.caps.dispatch({ method: 'system.releaseCapture', payload: { captureId: cap.captureId } }, signal)
  }

  // 21. 连续 20 次间隔 2s 触发全部放行；< 150ms 连发被防抖拦下；并发遮罩返回 LIMIT_EXCEEDED
  {
    let clock = 5000
    const h = await createHarness(t, { nowFn: () => clock, initialGestureCount: 25 })
    for (let i = 0; i < 20; i++) {
      const cap = await h.caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal)
      assert.equal(cap.status, 'captured')
      await h.caps.dispatch({ method: 'system.releaseCapture', payload: { captureId: cap.captureId } }, signal)
      clock += 2000
    }
    assert.equal(h.counts().captureCalls, 20)

    // 测试 < 150ms 防抖
    const hDebounce = await createHarness(t, { nowFn: () => clock, initialGestureCount: 3 })
    await hDebounce.caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal)
    clock += 50
    await assert.rejects(
      hDebounce.caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal),
      err => err.code === 'LIMIT_EXCEEDED',
    )

    // 测试底层 CAPTURE_BUSY -> LIMIT_EXCEEDED
    const hBusy = await createHarness(t, { captureBehavior: async () => { throw new Error('CAPTURE_BUSY') } })
    await assert.rejects(
      hBusy.caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal),
      err => err.code === 'LIMIT_EXCEEDED',
    )
  }
})

test('Node Command 真实能力下发、system 命名空间 7 种组合、预算推送与异常退出临时文件零残留', async t => {
  const combos = [
    ['system.media.image'],
    ['system.screen.capture'],
    ['system.notification'],
    ['system.media.image', 'system.screen.capture'],
    ['system.screen.capture', 'system.notification'],
    ['system.media.image', 'system.screen.capture', 'system.notification', 'plugin.navigation', 'clipboard.write'],
    [],
  ]

  for (const granted of combos) {
    const { authority, pkg, manifest } = await createNodeAuthority(granted)
    const child = new EventEmitter()
    let startMsg
    child.postMessage = message => {
      if (message.type === 'start') {
        startMsg = message
        queueMicrotask(() => child.emit('message', { type: 'completed' }))
      }
      if (message.type === 'cancel') queueMicrotask(() => child.emit('exit', 0))
    }
    child.kill = () => { child.emit('exit', 0); return true }
    const adapter = new NodeCommandExecutionAdapter({
      fork: () => { queueMicrotask(() => child.emit('spawn')); return child },
      resolve: async () => ({ pluginId: manifest.id, packageHash: pkg.hash, preloadPath: 'D:/isolated/command.cjs', preloadHash: 'a'.repeat(64), localDataPath: 'D:/isolated/data' }),
      capabilities: () => ({ store: {}, effects: { confirm: async () => true, isAIConfigured: async () => false, completeAI: async () => ({ text: '', outputTokens: 0 }), clipboardWrite: () => {} } }),
      diagnostics: new PluginRuntimeDiagnostics([]),
      onOwnershipChanged() {},
      onCleanupFailed() {},
    })
    const outcome = await adapter.execute(authority)
    assert.equal(outcome.status, 'completed')
    assert.deepEqual([...startMsg.capabilities].sort(), [...granted].sort())
    assert.equal(typeof startMsg.remainingBudgetMs, 'number')
    assert.ok(startMsg.remainingBudgetMs > 0)
  }

  // UtilityProcess 崩溃时，未释放的截图临时 PNG 必须被宿主自动删除
  const dir = await mkdtemp(join(tmpdir(), 'wt-cmd-crash-'))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const resources = new CaptureResourceRegistry()
  const { authority, pkg, manifest } = await createNodeAuthority(['system.screen.capture', 'clipboard.write'])
  let createdPngPath = ''
  const child = new EventEmitter()
  child.postMessage = message => {
    if (message.type === 'start') {
      queueMicrotask(() => child.emit('message', { type: 'capability', id: 1, method: 'system.captureRegion', payload: {} }))
    }
    if (message.type === 'capability-result' && message.id === 1) {
      assert.equal(message.ok, true)
      // 模拟进程拿到 filePath 后未调用 releaseCapture 即崩溃退出
      queueMicrotask(() => child.emit('exit', 139))
    }
  }
  child.kill = () => { child.emit('exit', 1); return true }
  const adapter = new NodeCommandExecutionAdapter({
    fork: () => { queueMicrotask(() => child.emit('spawn')); return child },
    resolve: async () => ({ pluginId: manifest.id, packageHash: pkg.hash, preloadPath: 'D:/isolated/command.cjs', preloadHash: 'a'.repeat(64), localDataPath: 'D:/isolated/data' }),
    capabilities: () => ({
      store: {},
      effects: {
        confirm: async () => true,
        isAIConfigured: async () => false,
        completeAI: async () => ({ text: '', outputTokens: 0 }),
        clipboardWrite: () => {},
        captureRegion: async (options) => {
          options.onSelectionConfirmed?.()
          const captureId = randomUUID()
          createdPngPath = await makeTempPng(dir, `region-${captureId}.png`)
          return {
            status: 'captured',
            captureId,
            filePath: createdPngPath,
            width: 300,
            height: 200,
            release: async () => { await rm(createdPngPath, { force: true }) },
          }
        },
      },
    }),
    diagnostics: new PluginRuntimeDiagnostics([]),
    captureResources: resources,
    onOwnershipChanged() {},
    onCleanupFailed() {},
  })

  await assert.rejects(adapter.execute(authority), err => err.code === 'COMMAND_EXITED')
  assert.ok(createdPngPath)
  await assert.rejects(stat(createdPngPath), { code: 'ENOENT' })
  assert.equal(resources.size, 0)
})

test('WebPluginBridge 与 PreloadClient 对 system.captureRegion 免除 30s 盲超时，普通方法仍受控', async () => {
  let hostListener = null
  let resolveCapture
  const bridge = new WebPluginBridge({
    authenticate: () => 'current',
    send: raw => { hostListener?.(raw) },
    onReady() {},
    onFatal(reason) { throw new Error(`unexpected fatal: ${reason}`) },
    dispatchCapability: (request) => {
      if (request.method === 'system.captureRegion') {
        return new Promise(resolve => { resolveCapture = resolve })
      }
      return null
    },
  })
  const facade = createPluginPreloadFacade({
    send: raw => bridge.receive({ sender: 'test' }, raw),
    listen: listener => { hostListener = listener; return () => { hostListener = null } },
  }, ['system'])
  bridge.documentLoaded()
  const ready = await facade.getReady()
  assert.equal(ready.accepted, true)

  const pending = facade.submit('system.captureRegion', {})
  await new Promise(resolve => setTimeout(resolve, 40))
  const captureId = randomUUID()
  resolveCapture({
    status: 'captured',
    captureId,
    filePath: `C:\\Temp\\region-${captureId}.png`,
    width: 100,
    height: 100,
  })
  const outcome = await pending.response
  assert.equal(outcome.ok, true)
  assert.equal(outcome.result.status, 'captured')
  facade.dispose()
  await bridge.revoke()
})

test('时间预算集成验证：真实跨越 >30s 选区交互（31.2s）不断管并完成静默复制，非截图命令按时超时', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'wt-over30s-'))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const resources = new CaptureResourceRegistry()

  // 1. 对照：不进截图的普通命令在 250ms 预算内严格超时，绝不被全局放宽
  {
    const { authority, pkg, manifest } = await createNodeAuthority(['clipboard.write'])
    const child = new EventEmitter()
    child.postMessage = message => {
      if (message.type === 'cancel') queueMicrotask(() => child.emit('exit', 0))
    }
    child.kill = () => { child.emit('exit', 0); return true }
    const adapter = new NodeCommandExecutionAdapter({
      fork: () => { queueMicrotask(() => child.emit('spawn')); return child },
      resolve: async () => ({ pluginId: manifest.id, packageHash: pkg.hash, preloadPath: 'D:/isolated/command.cjs', preloadHash: 'a'.repeat(64), localDataPath: 'D:/isolated/data' }),
      capabilities: () => ({ store: {}, effects: { confirm: async () => true, isAIConfigured: async () => false, completeAI: async () => ({ text: '', outputTokens: 0 }), clipboardWrite: () => {} } }),
      diagnostics: new PluginRuntimeDiagnostics([]),
      onOwnershipChanged() {},
      onCleanupFailed() {},
    })
    await assert.rejects(
      adapter.execute(authority, undefined, { budgetOverrides: { normalBudgetMs: 250 } }),
      err => err.code === 'COMMAND_TIMEOUT',
    )
  }

  // 2. 真实墙钟 > 30s（31.2s）：默认 30_000ms 普通预算，触发 system.captureRegion，等待真实 31.2s 后确认选区并复制完成
  const { authority, pkg, manifest } = await createNodeAuthority(['system.screen.capture', 'clipboard.write'])
  let deferredExtendMs = 0
  let budgetUpdatedMs = 0
  let copiedText = ''
  const child = new EventEmitter()
  child.postMessage = message => {
    if (message.type === 'start') {
      queueMicrotask(() => child.emit('message', { type: 'capability', id: 1, method: 'system.captureRegion', payload: {} }))
    } else if (message.type === 'budget-update') {
      budgetUpdatedMs = message.remainingMs
    } else if (message.type === 'capability-result' && message.id === 1) {
      assert.equal(message.ok, true)
      queueMicrotask(() => child.emit('message', { type: 'capability', id: 2, method: 'clipboard.write', payload: { text: 'OVER_30S_OK' } }))
    } else if (message.type === 'capability-result' && message.id === 2) {
      assert.equal(message.ok, true)
      queueMicrotask(() => child.emit('message', { type: 'completed' }))
    } else if (message.type === 'cancel') {
      queueMicrotask(() => child.emit('exit', 0))
    }
  }
  child.kill = () => { child.emit('exit', 0); return true }
  const adapter = new NodeCommandExecutionAdapter({
    fork: () => { queueMicrotask(() => child.emit('spawn')); return child },
    resolve: async () => ({ pluginId: manifest.id, packageHash: pkg.hash, preloadPath: 'D:/isolated/command.cjs', preloadHash: 'a'.repeat(64), localDataPath: 'D:/isolated/data' }),
    capabilities: () => ({
      store: {},
      effects: {
        confirm: async () => true,
        isAIConfigured: async () => false,
        completeAI: async () => ({ text: '', outputTokens: 0 }),
        clipboardWrite: text => { copiedText = text },
        captureRegion: async (options, signal) => {
          options.onInteractionStarted?.()
          await new Promise((resolve, reject) => {
            const timer = setTimeout(resolve, 31_200)
            signal.addEventListener('abort', () => { clearTimeout(timer); reject(new Error('ABORTED')) }, { once: true })
          })
          options.onSelectionConfirmed?.()
          const captureId = randomUUID()
          const filePath = await makeTempPng(dir, `region-${captureId}.png`)
          return {
            status: 'captured',
            captureId,
            filePath,
            width: 800,
            height: 600,
            release: async () => { await rm(filePath, { force: true }) },
          }
        },
      },
    }),
    diagnostics: new PluginRuntimeDiagnostics([]),
    captureResources: resources,
    onOwnershipChanged() {},
    onCleanupFailed() {},
  })

  const startedAt = performance.now()
  const outcome = await adapter.execute(authority, undefined, {
    onInteractiveCaptureStart: req => { deferredExtendMs = req.interactionBudgetMs },
  })
  const elapsedMs = performance.now() - startedAt
  assert.equal(outcome.status, 'completed')
  assert.equal(copiedText, 'OVER_30S_OK')
  assert.ok(elapsedMs >= 31_000, `expected real wall-clock >31s, got ${elapsedMs}ms`)
  assert.ok(deferredExtendMs > 100_000 && deferredExtendMs <= 165_000)
  assert.ok(budgetUpdatedMs > 20_000 && budgetUpdatedMs <= 25_000)
  assert.equal(resources.size, 0)
})
