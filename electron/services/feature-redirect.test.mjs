import assert from 'node:assert/strict'
import test from 'node:test'
import { EventEmitter } from 'node:events'
import fs from 'node:fs'
import { createRequire } from 'node:module'
import path from 'node:path'
import { BridgeWireError } from 'webtools-plugin-sdk/internal/web/protocol.mjs'
import { FeatureRegistry } from '../plugins/feature-registry.ts'
import { BUILTIN_TRANSLATION_FEATURE } from '../plugins/feature-contracts.ts'
import { BuiltinTranslationWindow, TRANSLATION2_OPENED_CHANNEL } from '../plugins/builtin-translation-window.ts'
import { FeatureActivationService, FeaturePresentationRouter, contextForFeature } from './feature-activation.ts'
import { WebHostCapabilities } from '../plugins/web-host-capabilities.ts'
import { CaptureFollowUpGrantSlot, isPreDispatchRedirectRejection } from '../plugins/capture-follow-up-grant.ts'
import { CaptureResourceRegistry } from '../plugins/capture-resource-registry.ts'
import { WebPluginBridge } from '../plugins/web-plugin-bridge.ts'
import { createPluginPreloadFacade } from '../plugins/web-plugin-preload-client.ts'
import { runtimeV3Manifest, runtimeV3Package } from '../plugins/fixtures.mjs'
import { validatePackageV3ForRuntime } from '../plugins/package-validator.ts'
import { createWebFeatureAuthority } from '../plugins/web-feature-authority.ts'
import { createFeatureRedirectHandler } from './feature-redirect.ts'

function createFakeTranslationWindowHandle() {
  const closedListeners = []
  const sent = []
  let destroyed = false
  let minimized = false
  let visible = false
  let focused = 0
  let restored = 0
  const handle = {
    sent,
    webContents: {
      mainFrame: {},
      send(channel, payload) {
        sent.push({ channel, payload: structuredClone(payload) })
      },
      isDestroyed: () => destroyed,
    },
    on(name, listener) {
      if (name === 'closed') closedListeners.push(listener)
    },
    show() { visible = true },
    focus() { focused++ },
    isMinimized: () => minimized,
    restore() { minimized = false; restored++ },
    minimize() { minimized = true },
    isAlwaysOnTop: () => false,
    setAlwaysOnTop() {},
    destroy() {
      if (destroyed) return
      destroyed = true
      for (const fn of [...closedListeners]) fn()
    },
    isDestroyed: () => destroyed,
    setMinimized(val) { minimized = val },
    stats: () => ({ visible, focused, restored, destroyed }),
  }
  return handle
}

async function createAuthorityForCapabilities(capabilities, { pluginId = 'dev.webtools.ocr.sender', featureId = 'ocr-translate', entryKind = 'node-command' } = {}) {
  const manifest = runtimeV3Manifest({
    id: pluginId,
    runtime: entryKind === 'node-command' ? { kind: 'node' } : { kind: 'node', preload: 'preload.cjs' },
    requestedCapabilities: capabilities,
    features: [{
      id: featureId,
      title: 'Sender',
      entry: entryKind === 'node-command'
        ? { kind: 'node-command', module: 'command.cjs' }
        : { kind: 'web-bundle', document: 'web/index.html' },
      ...(entryKind === 'node-command' ? { presentation: { type: 'command' } } : {}),
      requiredCapabilities: capabilities,
    }],
    runtimeFiles: entryKind === 'node-command'
      ? [{ path: 'command.cjs', role: 'node-command', mediaType: 'text/javascript' }]
      : [
          { path: 'web/index.html', role: 'web', mediaType: 'text/html' },
          { path: 'preload.cjs', role: 'node-preload', mediaType: 'text/javascript' },
        ],
  })
  const pkg = await validatePackageV3ForRuntime(
    runtimeV3Package(manifest, entryKind === 'node-command'
      ? [{ name: 'command.cjs', data: 'module.exports=()=>{}' }]
      : [
          { name: 'web/index.html', data: '<!doctype html><html></html>' },
          { name: 'preload.cjs', data: 'module.exports={}' },
        ]),
    '0.1.0',
  )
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
    revoke() {
      revoked = true
      for (const fn of [...listeners]) fn()
    },
    revokeCap(cap) { grants.delete(cap) },
  }
}

test('Phase 0A-3 A: 通用内置翻译分发（冷启动、复用、最小化恢复、替换旧请求、>300 字符与无文本打开）', async () => {
  let translationEnabled = true
  let createdWindows = 0
  let latestHandle = null
  const openedRequestIds = []

  const translationWindow = new BuiltinTranslationWindow({
    createWindow: () => {
      createdWindows++
      latestHandle = createFakeTranslationWindowHandle()
      return latestHandle
    },
    loadWindow: async () => {},
    isEnabled: () => translationEnabled,
    onSurfacesChanged: () => {},
  })

  const registry = new FeatureRegistry({
    listDeclarativeFeatures: async () => [],
    listRuntimeFeatures: async () => [],
    isTranslationEnabled: () => translationEnabled,
  })
  await registry.refresh()

  let seq = 0
  const redirectFeature = createFeatureRedirectHandler({
    resolveFeature: ref => registry.resolve(ref),
    isTranslationEnabled: () => translationEnabled,
    isTranslationWindowReady: () => true,
    openTranslation: async (requestId, text) => {
      openedRequestIds.push({ requestId, text })
      await translationWindow.open(text)
    },
    createRequestId: () => `req-${++seq}`,
  })

  // 1. 冷启动：携带 >300 字符长文本（禁止误走 launcher-input 300 字符限制）
  const longOcrText = '中英混排OCR正文-'.repeat(80) // 800 字符 > 300
  await redirectFeature({
    pluginId: BUILTIN_TRANSLATION_FEATURE.ref.pluginId,
    featureId: BUILTIN_TRANSLATION_FEATURE.ref.featureId,
    context: { type: 'text', text: longOcrText },
    depth: 0,
  })
  assert.equal(createdWindows, 1)
  assert.equal(openedRequestIds.length, 1)
  assert.equal(openedRequestIds[0].requestId, 'req-1')
  assert.equal(openedRequestIds[0].text, longOcrText)
  assert.equal(latestHandle.sent.length, 1)
  assert.equal(latestHandle.sent[0].channel, TRANSLATION2_OPENED_CHANNEL)
  assert.deepEqual(latestHandle.sent[0].payload, { generation: 1, sourceText: longOcrText })

  // 2. 已打开 + 最小化恢复 + 替换旧请求：不重建窗口，恢复最小化，generation 递增
  latestHandle.setMinimized(true)
  await redirectFeature({
    pluginId: 'webtools.translation',
    featureId: 'translate-text',
    context: { type: 'text', text: '第二段待翻译原文' },
    depth: 0,
  })
  assert.equal(createdWindows, 1, '已打开的翻译窗口应被复用')
  assert.equal(latestHandle.stats().restored, 1, '最小化的翻译窗口必须恢复')
  assert.equal(latestHandle.sent.length, 2)
  assert.deepEqual(latestHandle.sent[1].payload, { generation: 2, sourceText: '第二段待翻译原文' })

  // 3. 普通无文本打开语义保持不变（sourceText = null）
  await redirectFeature({
    pluginId: 'webtools.translation',
    featureId: 'translate-text',
    depth: 0,
  })
  assert.equal(latestHandle.sent.length, 3)
  assert.deepEqual(latestHandle.sent[2].payload, { generation: 3, sourceText: null })

  // 4. 翻译不接受 files / directories 上下文，且不打开窗口
  await assert.rejects(
    redirectFeature({
      pluginId: 'webtools.translation',
      featureId: 'translate-text',
      context: { type: 'files', paths: ['C:\\demo.png'] },
      depth: 0,
    }),
    err => err.code === 'CONTEXT_NOT_ACCEPTED' && isPreDispatchRedirectRejection(err),
  )
  assert.equal(latestHandle.sent.length, 3)

  // 5. 空白文本 / 超 20,000 UTF-16 / 超 32,768 UTF-8 均在分发前前置拒绝
  await assert.rejects(
    redirectFeature({
      pluginId: 'webtools.translation',
      featureId: 'translate-text',
      context: { type: 'text', text: '   \n\t  ' },
      depth: 0,
    }),
    err => err.code === 'INVALID_REQUEST' && isPreDispatchRedirectRejection(err),
  )
  await assert.rejects(
    redirectFeature({
      pluginId: 'webtools.translation',
      featureId: 'translate-text',
      context: { type: 'text', text: 'a'.repeat(20_001) },
      depth: 0,
    }),
    err => err.code === 'LIMIT_EXCEEDED' && isPreDispatchRedirectRejection(err),
  )
  await assert.rejects(
    redirectFeature({
      pluginId: 'webtools.translation',
      featureId: 'translate-text',
      context: { type: 'text', text: '中'.repeat(10_923) }, // 32,769 UTF-8 bytes
      depth: 0,
    }),
    err => err.code === 'LIMIT_EXCEEDED' && isPreDispatchRedirectRejection(err),
  )
  assert.equal(latestHandle.sent.length, 3)

  registry.close()
})

test('Phase 0A-3 A: 翻译禁用（含注册表滞后）、未注册内置项与分发后同码失败的后续授权裁决', async t => {
  const signal = new AbortController().signal

  async function buildNodeEnv({ translationEnabled, registryStaleEnabled = translationEnabled, openTranslationImpl, resolveOverride }) {
    const auth = await createAuthorityForCapabilities(['system.screen.capture', 'plugin.navigation', 'clipboard.write'])
    const grantSlot = new CaptureFollowUpGrantSlot()
    const resources = new CaptureResourceRegistry()
    let clipboardWrites = 0
    let gesturesLeft = 1

    const registry = new FeatureRegistry({
      listDeclarativeFeatures: async () => [],
      listRuntimeFeatures: async () => [],
      isTranslationEnabled: () => registryStaleEnabled,
    })
    await registry.refresh()
    t.after(() => registry.close())

    const redirectFeature = createFeatureRedirectHandler({
      resolveFeature: ref => (resolveOverride ? resolveOverride(ref) : registry.resolve(ref)),
      isTranslationEnabled: () => translationEnabled,
      isTranslationWindowReady: () => true,
      openTranslation: openTranslationImpl ?? (async () => {}),
    })

    const caps = new WebHostCapabilities({
      authority: auth.authority,
      store: {},
      redirectDepth: 0,
      captureResources: resources,
      followUpGrantSlot: grantSlot,
      runtimeGeneration: 1,
      invocationId: 'inv-a3-1',
      allowCaptureFollowUp: true,
      isRuntimeCurrent: () => auth.authority.isCurrent(),
      effects: {
        confirm: async () => true,
        hasForegroundGesture: () => {
          if (gesturesLeft > 0) { gesturesLeft--; return true }
          return false
        },
        isAIConfigured: async () => false,
        completeAI: async () => ({ text: '', outputTokens: 0 }),
        clipboardWrite: async () => { clipboardWrites++ },
        redirectFeature,
        captureRegion: async opts => {
          opts.onSelectionConfirmed?.()
          return {
            status: 'captured',
            captureId: '11111111-1111-4111-8111-111111111111',
            filePath: 'C:\\fake\\cap.png',
            width: 100,
            height: 80,
            release: async () => {},
          }
        },
      },
    })
    t.after(() => caps.dispose())
    return { caps, auth, grantSlot, clipboardWrites: () => clipboardWrites }
  }

  // 1. 翻译禁用（注册表已同步为空）-> 返回 NOT_AVAILABLE，允许且仅允许一次剪贴板回退
  {
    const env = await buildNodeEnv({ translationEnabled: false, registryStaleEnabled: false })
    await env.caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal)
    await assert.rejects(
      env.caps.dispatch({ method: 'host.redirect', payload: { pluginId: 'webtools.translation', featureId: 'translate-text', context: { type: 'text', text: 'hello' } } }, signal),
      err => err.code === 'NOT_AVAILABLE',
    )
    assert.equal(env.grantSlot.activeGrant?.snapshot().state, 'FallbackClipboardOnly')
    await env.caps.dispatch({ method: 'clipboard.write', payload: { text: 'hello' } }, signal)
    assert.equal(env.clipboardWrites(), 1)
    assert.equal(env.grantSlot.activeGrant?.snapshot().state, 'Consumed')
    await assert.rejects(
      env.caps.dispatch({ method: 'clipboard.write', payload: { text: 'hello again' } }, signal),
      err => err.code === 'USER_CANCELLED',
    )
    assert.equal(env.clipboardWrites(), 1)
  }

  // 2. 翻译禁用但注册表刷新滞后（resolve 仍命中 built-in）-> 复核 isTranslationEnabled() 前置拒收并允许一次回退
  {
    let openCalled = 0
    const env = await buildNodeEnv({
      translationEnabled: false,
      registryStaleEnabled: true,
      openTranslationImpl: async () => { openCalled++ },
    })
    await env.caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal)
    await assert.rejects(
      env.caps.dispatch({ method: 'host.redirect', payload: { pluginId: 'webtools.translation', featureId: 'translate-text', context: { type: 'text', text: 'stale' } } }, signal),
      err => err.code === 'NOT_AVAILABLE',
    )
    assert.equal(openCalled, 0, '禁用复核必须在 openTranslation 之前拦住')
    assert.equal(env.grantSlot.activeGrant?.snapshot().state, 'FallbackClipboardOnly')
    await env.caps.dispatch({ method: 'clipboard.write', payload: { text: 'stale' } }, signal)
    assert.equal(env.clipboardWrites(), 1)
  }

  // 3. 分发后（openTranslation 内部）抛出同名 code='NOT_AVAILABLE' 错误 -> 不得产生回退，授权立即 Revoked，且对外错误码转为 INTERNAL_ERROR
  {
    const env = await buildNodeEnv({
      translationEnabled: true,
      openTranslationImpl: async () => {
        // 模拟窗口已半开或预填后抛出与前置同名的 NOT_AVAILABLE 错误
        throw Object.assign(new Error('Window crashed after prefill'), { code: 'NOT_AVAILABLE' })
      },
    })
    await env.caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal)
    await assert.rejects(
      env.caps.dispatch({ method: 'host.redirect', payload: { pluginId: 'webtools.translation', featureId: 'translate-text', context: { type: 'text', text: 'uncertain' } } }, signal),
      err => err.code === 'INTERNAL_ERROR',
    )
    assert.equal(env.grantSlot.activeGrant?.snapshot().state, 'Revoked')
    await assert.rejects(
      env.caps.dispatch({ method: 'clipboard.write', payload: { text: 'uncertain' } }, signal),
      err => err.code === 'USER_CANCELLED',
    )
    assert.equal(env.clipboardWrites(), 0)
  }

  // 4. 未知 built-in key 必须明确前置拒绝，不得放行
  {
    const env = await buildNodeEnv({
      translationEnabled: true,
      resolveOverride: () => ({
        pluginName: '未知内置',
        feature: {
          ref: { pluginId: 'webtools.secret', featureId: 'internal' },
          sourceKind: 'built-in',
          title: '未知内置',
          commands: [],
          icon: 'plugin',
          requiredCapabilities: [],
          acceptedContexts: [],
          resolvedEntry: { kind: 'built-in', key: 'unknown-internal' },
        },
      }),
    })
    await env.caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal)
    await assert.rejects(
      env.caps.dispatch({ method: 'host.redirect', payload: { pluginId: 'webtools.secret', featureId: 'internal' } }, signal),
      err => err.code === 'NOT_AVAILABLE',
    )
    assert.equal(env.grantSlot.activeGrant?.snapshot().state, 'FallbackClipboardOnly')
  }

  // 5. 未进入 TryingRedirect 的前置拒绝（权限拒绝 / 深度超限 / 无手势）不产生任何额外授权
  {
    const env = await buildNodeEnv({ translationEnabled: true })
    await env.caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal)
    env.auth.revokeCap('plugin.navigation')
    await assert.rejects(
      env.caps.dispatch({ method: 'host.redirect', payload: { pluginId: 'webtools.translation', featureId: 'translate-text', context: { type: 'text', text: 'denied' } } }, signal),
      err => err.code === 'PERMISSION_DENIED',
    )
    // 权限拒绝未进入 TryingRedirect，原 GrantActive 不应被错误改为 FallbackClipboardOnly
    assert.equal(env.grantSlot.activeGrant?.snapshot().state, 'GrantActive')
  }
})

test('Phase 0A-3 A: 普通 v3 插件跳转严格检验上下文与激活返回值（cancelled / 不匹配上下文不得静默成功）', async t => {
  const targetManifest = runtimeV3Manifest({
    id: 'dev.webtools.ocr.target',
    runtime: { kind: 'node', preload: 'preload.cjs' },
    requestedCapabilities: [],
    features: [{
      id: 'ocr',
      title: 'OCR',
      entry: { kind: 'web-bundle', document: 'web/index.html' },
      acceptedContexts: [
        { type: 'files', sources: ['explorer-selection'], extensions: ['.png'], minItems: 1, maxItems: 5 },
        { type: 'none', sources: [] },
      ],
      requiredCapabilities: [],
    }],
    runtimeFiles: [
      { path: 'web/index.html', role: 'web', mediaType: 'text/html' },
      { path: 'preload.cjs', role: 'node-preload', mediaType: 'text/javascript' },
    ],
  })
  const targetPkg = await validatePackageV3ForRuntime(
    runtimeV3Package(targetManifest, [
      { name: 'web/index.html', data: '<!doctype html><html></html>' },
      { name: 'preload.cjs', data: 'module.exports={}' },
    ]),
    '0.1.0',
  )
  const targetAuthority = createWebFeatureAuthority(targetPkg.snapshot, 'ocr', () => true, () => () => {})

  // 验证原有 hotkey 规则仍允许不匹配文件上下文回退为 undefined
  const featureDef = targetManifest.features[0]
  assert.equal(
    contextForFeature(featureDef, { type: 'files', source: 'explorer-selection', items: [{ kind: 'file', path: 'C:\\a.txt' }], ageMs: 0 }, 'hotkey'),
    undefined,
  )

  let nextWindowOpenOutcome = 'opened'
  let openCalls = 0
  let lastOpenedContext = null
  const router = new FeaturePresentationRouter({
    open: async (_authority, context) => {
      openCalls++
      lastOpenedContext = context ?? null
      if (nextWindowOpenOutcome === 'throw-not-available') {
        throw Object.assign(new Error('half-open crash'), { code: 'NOT_AVAILABLE' })
      }
      return nextWindowOpenOutcome
    },
  })
  const activation = new FeatureActivationService(
    async (_ref, dispatch) => ({ completion: dispatch(targetAuthority, () => true) }),
    router,
  )
  const registry = new FeatureRegistry({
    listDeclarativeFeatures: async () => [],
    listRuntimeFeatures: async () => [{
      pluginName: 'OCR',
      feature: {
        ref: { pluginId: 'dev.webtools.ocr.target', featureId: 'ocr' },
        sourceKind: 'runtime-v3',
        title: 'OCR',
        commands: ['ocr'],
        acceptedContexts: featureDef.acceptedContexts,
        iconToken: 'plugin',
        presentation: 'window',
      },
    }],
    isTranslationEnabled: () => false,
  })
  await registry.refresh()
  t.after(() => registry.close())

  const redirectFeature = createFeatureRedirectHandler({
    resolveFeature: ref => registry.resolve(ref),
    isTranslationEnabled: () => false,
    isTranslationWindowReady: () => false,
    openTranslation: async () => {},
    activateFeature: req => activation.activate(req),
  })

  // 1. 合法 .png 文件上下文成功送达
  await redirectFeature({
    pluginId: 'dev.webtools.ocr.target',
    featureId: 'ocr',
    context: { type: 'files', paths: ['C:\\ok.png'] },
    depth: 0,
  })
  assert.equal(openCalls, 1)
  assert.deepEqual(lastOpenedContext?.items, [{ kind: 'file', path: 'C:\\ok.png' }])

  // 2. 不匹配的 .txt 文件上下文，即使目标声明了 none，跳转也必须前置拒绝 CONTEXT_NOT_ACCEPTED（绝不清空上下文打开空白窗）
  await assert.rejects(
    redirectFeature({
      pluginId: 'dev.webtools.ocr.target',
      featureId: 'ocr',
      context: { type: 'files', paths: ['C:\\wrong.txt'] },
      depth: 0,
    }),
    err => err.code === 'CONTEXT_NOT_ACCEPTED' && isPreDispatchRedirectRejection(err),
  )
  assert.equal(openCalls, 1, '上下文被拒时不得打开目标窗口')

  // 3. 目标窗口返回 cancelled -> 必须抛错且不打前置拒绝标记（防止误回退）
  nextWindowOpenOutcome = 'cancelled'
  await assert.rejects(
    redirectFeature({
      pluginId: 'dev.webtools.ocr.target',
      featureId: 'ocr',
      context: { type: 'files', paths: ['C:\\cancelled.png'] },
      depth: 0,
    }),
    err => err.code === 'CANCELLED' && !isPreDispatchRedirectRejection(err),
  )

  // 4. 窗口打开阶段抛出同名 NOT_AVAILABLE -> 不得打前置拒绝标记
  nextWindowOpenOutcome = 'throw-not-available'
  await assert.rejects(
    redirectFeature({
      pluginId: 'dev.webtools.ocr.target',
      featureId: 'ocr',
      context: { type: 'files', paths: ['C:\\crash.png'] },
      depth: 0,
    }),
    err => err.code === 'NOT_AVAILABLE' && !isPreDispatchRedirectRejection(err),
  )
})

test('Phase 0A-3 A: Web Bridge 链路正确返回前置拒绝与分发后不确定错误码', async t => {
  const auth = await createAuthorityForCapabilities(['plugin.navigation'], { entryKind: 'web-bundle', featureId: 'ocr' })
  let mode = 'pre-disabled'
  const redirectFeature = createFeatureRedirectHandler({
    resolveFeature: () => (mode === 'pre-disabled' ? null : { pluginName: '翻译', feature: structuredClone(BUILTIN_TRANSLATION_FEATURE) }),
    isTranslationEnabled: () => mode !== 'pre-disabled',
    isTranslationWindowReady: () => true,
    openTranslation: async () => {
      if (mode === 'post-crash') throw Object.assign(new Error('crash after open'), { code: 'NOT_AVAILABLE' })
    },
  })
  const caps = new WebHostCapabilities({
    authority: auth.authority,
    store: {},
    isRuntimeCurrent: () => true,
    effects: {
      confirm: async () => true,
      hasForegroundGesture: () => true,
      isAIConfigured: async () => false,
      completeAI: async () => ({ text: '', outputTokens: 0 }),
      clipboardWrite: () => {},
      redirectFeature,
    },
  })
  t.after(() => caps.dispose())

  let hostListener = null
  const bridge = new WebPluginBridge({
    authenticate: () => 'current',
    send: raw => { hostListener?.(raw) },
    onReady: () => {},
    onFatal: reason => assert.fail(`unexpected fatal: ${reason}`),
    dispatchCapability: (req, sig) => caps.dispatch(req, sig),
  })
  const facade = createPluginPreloadFacade({
    send: raw => bridge.receive({ sender: 'test' }, raw),
    listen: listener => { hostListener = listener; return () => { hostListener = null } },
  }, ['host'])
  t.after(async () => {
    facade.dispose()
    await bridge.revoke()
  })
  bridge.documentLoaded()
  const ready = await facade.getReady()
  assert.equal(ready.accepted, true)

  // 前置禁用 -> NOT_AVAILABLE
  mode = 'pre-disabled'
  const r1 = await facade.submit('host.redirect', {
    pluginId: 'webtools.translation',
    featureId: 'translate-text',
    context: { type: 'text', text: 'hello' },
  }).response
  assert.equal(r1.ok, false)
  assert.equal(r1.error.code, 'NOT_AVAILABLE')

  // 分发后同名 NOT_AVAILABLE -> INTERNAL_ERROR（不伪装为安全可回退的 NOT_AVAILABLE）
  mode = 'post-crash'
  const r2 = await facade.submit('host.redirect', {
    pluginId: 'webtools.translation',
    featureId: 'translate-text',
    context: { type: 'text', text: 'hello' },
  }).response
  assert.equal(r2.ok, false)
  assert.equal(r2.error.code, 'INTERNAL_ERROR')
})

test('Phase 0A-3 R1-04: 分发后抛出 SDK BridgeWireError 同名回退码必须统一按不确定结果处理（Node + deliverTranslateResult + Web Bridge）', async t => {
  const signal = new AbortController().signal
  const ocrCorePath = path.resolve(process.cwd(), '..', 'PluginPlacementArea', 'webtools-ocr', 'assets', 'core', 'index.cjs')
  const requireLocal = createRequire(import.meta.url)
  const ocrCore = fs.existsSync(ocrCorePath) ? requireLocal(ocrCorePath) : null

  async function buildNodeCase({ openTranslationImpl, translationEnabled = true, redirectFeatureOverride, redirectDepth = 0, preExhaustRate = false }) {
    const auth = await createAuthorityForCapabilities(['system.screen.capture', 'plugin.navigation', 'clipboard.write'])
    const grantSlot = new CaptureFollowUpGrantSlot()
    const resources = new CaptureResourceRegistry()
    let hostClipboardRequests = 0
    let mockClipboardWrites = 0
    let gesturesLeft = 1

    const registry = new FeatureRegistry({
      listDeclarativeFeatures: async () => [],
      listRuntimeFeatures: async () => [],
      isTranslationEnabled: () => translationEnabled,
    })
    await registry.refresh()
    t.after(() => registry.close())

    const defaultRedirectFeature = createFeatureRedirectHandler({
      resolveFeature: ref => registry.resolve(ref),
      isTranslationEnabled: () => translationEnabled,
      isTranslationWindowReady: () => true,
      openTranslation: openTranslationImpl ?? (async () => {}),
    })

    const caps = new WebHostCapabilities({
      authority: auth.authority,
      store: {},
      redirectDepth,
      captureResources: resources,
      followUpGrantSlot: grantSlot,
      runtimeGeneration: 1,
      invocationId: 'inv-r1-04',
      allowCaptureFollowUp: true,
      isRuntimeCurrent: () => auth.authority.isCurrent(),
      effects: {
        confirm: async () => true,
        hasForegroundGesture: () => {
          if (gesturesLeft > 0) { gesturesLeft--; return true }
          return false
        },
        isAIConfigured: async () => false,
        completeAI: async () => ({ text: '', outputTokens: 0 }),
        clipboardWrite: async () => { mockClipboardWrites++ },
        redirectFeature: redirectFeatureOverride === null ? undefined : (redirectFeatureOverride ?? defaultRedirectFeature),
        captureRegion: async opts => {
          opts.onSelectionConfirmed?.()
          return {
            status: 'captured',
            captureId: '22222222-2222-4222-8222-222222222222',
            filePath: 'C:\\fake\\r1-04.png',
            width: 100,
            height: 80,
            release: async () => {},
          }
        },
      },
    })
    t.after(() => caps.dispose())

    if (preExhaustRate) {
      for (let i = 0; i < 20; i++) {
        gesturesLeft = 1
        await caps.dispatch({ method: 'host.redirect', payload: { pluginId: 'webtools.translation', featureId: 'translate-text' } }, signal)
      }
      gesturesLeft = 1
    }

    const origDispatch = caps.dispatch.bind(caps)
    const dispatchTracked = (req, sig) => {
      if (req.method === 'clipboard.write') hostClipboardRequests++
      return origDispatch(req, sig)
    }

    return {
      caps,
      dispatchTracked,
      auth,
      grantSlot,
      stats: () => ({ hostClipboardRequests, mockClipboardWrites }),
    }
  }

  // 1. 进入 openTranslation 分发后抛出普通 Error 与 SDK BridgeWireError 的 NOT_AVAILABLE / LIMIT_EXCEEDED / CONTEXT_NOT_ACCEPTED
  for (const kind of ['plain-error', 'bridge-wire-error']) {
    for (const code of ['NOT_AVAILABLE', 'LIMIT_EXCEEDED', 'CONTEXT_NOT_ACCEPTED']) {
      let enteredDispatch = 0
      const env = await buildNodeCase({
        openTranslationImpl: async () => {
          enteredDispatch++
          if (kind === 'bridge-wire-error') {
            throw new BridgeWireError(code, `post-dispatch ${code}`)
          }
          throw Object.assign(new Error(`post-dispatch ${code}`), { code })
        },
      })
      await env.dispatchTracked({ method: 'system.captureRegion', payload: {} }, signal)

      let pluginClipboardCalls = 0
      const runDelivery = async () => {
        if (ocrCore?.deliverTranslateResult) {
          return ocrCore.deliverTranslateResult({
            text: 'R1-04 真实交付测试原文',
            redirectToTranslation: text => env.dispatchTracked({
              method: 'host.redirect',
              payload: { pluginId: 'webtools.translation', featureId: 'translate-text', context: { type: 'text', text } },
            }, signal),
            clipboard: {
              writeText: text => {
                pluginClipboardCalls++
                return env.dispatchTracked({ method: 'clipboard.write', payload: { text } }, signal)
              },
            },
            notify: async () => {},
            signal,
          })
        }
        return env.dispatchTracked({
          method: 'host.redirect',
          payload: { pluginId: 'webtools.translation', featureId: 'translate-text', context: { type: 'text', text: 'R1-04' } },
        }, signal)
      }

      await assert.rejects(runDelivery, err => err instanceof Error)
      assert.equal(enteredDispatch, 1)
      assert.equal(env.grantSlot.activeGrant?.snapshot().state, 'Revoked', `${kind}/${code} 分发后异常必须撤销授权`)
      assert.equal(pluginClipboardCalls, 0, `${kind}/${code} 分发后异常绝不得触发插件发起 clipboard.writeText 请求`)
      assert.equal(env.stats().hostClipboardRequests, 0, `${kind}/${code} 分发后异常宿主绝不得收到 clipboard.write 请求`)
      assert.equal(env.stats().mockClipboardWrites, 0, `${kind}/${code} 模拟剪贴板实际写入必须为 0`)
    }
  }

  // 2. 缺失 redirectFeature 服务与 redirect 限流触发时，不得错误返回可回退错误码导致插件发起复制请求
  {
    const envMissing = await buildNodeCase({ redirectFeatureOverride: null })
    await envMissing.dispatchTracked({ method: 'system.captureRegion', payload: {} }, signal)
    let pluginClipboardCalls = 0
    if (ocrCore?.deliverTranslateResult) {
      await assert.rejects(
        ocrCore.deliverTranslateResult({
          text: '无分发服务原文',
          redirectToTranslation: text => envMissing.dispatchTracked({
            method: 'host.redirect',
            payload: { pluginId: 'webtools.translation', featureId: 'translate-text', context: { type: 'text', text } },
          }, signal),
          clipboard: {
            writeText: text => {
              pluginClipboardCalls++
              return envMissing.dispatchTracked({ method: 'clipboard.write', payload: { text } }, signal)
            },
          },
          notify: async () => {},
          signal,
        }),
      )
      assert.equal(pluginClipboardCalls, 0, '缺少 redirectFeature 服务时绝不得误触发插件复制请求')
      assert.equal(envMissing.stats().hostClipboardRequests, 0)
      assert.equal(envMissing.stats().mockClipboardWrites, 0)
    }

    const envRate = await buildNodeCase({ preExhaustRate: true })
    await envRate.dispatchTracked({ method: 'system.captureRegion', payload: {} }, signal)
    let rateClipCalls = 0
    if (ocrCore?.deliverTranslateResult) {
      await assert.rejects(
        ocrCore.deliverTranslateResult({
          text: '限流触发原文',
          redirectToTranslation: text => envRate.dispatchTracked({
            method: 'host.redirect',
            payload: { pluginId: 'webtools.translation', featureId: 'translate-text', context: { type: 'text', text } },
          }, signal),
          clipboard: {
            writeText: text => {
              rateClipCalls++
              return envRate.dispatchTracked({ method: 'clipboard.write', payload: { text } }, signal)
            },
          },
          notify: async () => {},
          signal,
        }),
      )
      assert.equal(rateClipCalls, 0, 'redirect 限流绝不得误触发插件复制请求')
      assert.equal(envRate.stats().hostClipboardRequests, 0)
      assert.equal(envRate.stats().mockClipboardWrites, 0)
      assert.equal(envRate.grantSlot.activeGrant?.snapshot().state, 'Revoked')
    }
  }

  // 3. Web Bridge 路径核对分发后抛出 BridgeWireError(NOT_AVAILABLE / LIMIT_EXCEEDED / CONTEXT_NOT_ACCEPTED) 对调用端可见错误码均为 INTERNAL_ERROR
  {
    const webAuth = await createAuthorityForCapabilities(['plugin.navigation'], {
      pluginId: 'dev.webtools.ocr.web',
      featureId: 'ocr',
      entryKind: 'web-bundle',
    })
    const registry = new FeatureRegistry({
      listDeclarativeFeatures: async () => [],
      listRuntimeFeatures: async () => [],
      isTranslationEnabled: () => true,
    })
    await registry.refresh()
    t.after(() => registry.close())

    let throwCode = 'NOT_AVAILABLE'
    const redirectFeature = createFeatureRedirectHandler({
      resolveFeature: ref => registry.resolve(ref),
      isTranslationEnabled: () => true,
      isTranslationWindowReady: () => true,
      openTranslation: async () => {
        throw new BridgeWireError(throwCode, `web post-dispatch ${throwCode}`)
      },
    })

    const caps = new WebHostCapabilities({
      authority: webAuth.authority,
      store: {},
      redirectDepth: 0,
      isRuntimeCurrent: () => webAuth.authority.isCurrent(),
      effects: {
        confirm: async () => true,
        hasForegroundGesture: () => true,
        isAIConfigured: async () => false,
        completeAI: async () => ({ text: '', outputTokens: 0 }),
        clipboardWrite: () => {},
        redirectFeature,
      },
    })
    t.after(() => caps.dispose())

    let hostListener = null
    const bridge = new WebPluginBridge({
      authenticate: () => 'current',
      send: raw => { hostListener?.(raw) },
      onReady: () => {},
      onFatal: reason => assert.fail(`unexpected fatal: ${reason}`),
      dispatchCapability: (req, sig) => caps.dispatch(req, sig),
    })
    const facade = createPluginPreloadFacade({
      send: raw => bridge.receive({ sender: 'test' }, raw),
      listen: listener => { hostListener = listener; return () => { hostListener = null } },
    }, ['host'])
    t.after(async () => {
      facade.dispose()
      await bridge.revoke()
    })
    bridge.documentLoaded()
    assert.equal((await facade.getReady()).accepted, true)

    for (const code of ['NOT_AVAILABLE', 'LIMIT_EXCEEDED', 'CONTEXT_NOT_ACCEPTED']) {
      throwCode = code
      const res = await facade.submit('host.redirect', {
        pluginId: 'webtools.translation',
        featureId: 'translate-text',
        context: { type: 'text', text: 'web bridge check' },
      }).response
      assert.equal(res.ok, false)
      assert.equal(res.error.code, 'INTERNAL_ERROR', `Web Bridge 分发后 BridgeWireError(${code}) 必须归一化为 INTERNAL_ERROR`)
    }
  }

  // 4. 完整验证 R1-04 矩阵其余四行（成功预填 / 前置禁用 1 次回退 / 取消超时撤权过期 / 权限手势深度提前拒绝）
  if (ocrCore?.deliverTranslateResult) {
    // 4a. 成功打开并预填：复制请求 0、实际写入 0、授权已消费
    {
      const openedTexts = []
      const env = await buildNodeCase({ openTranslationImpl: async (_id, text) => { openedTexts.push(text) } })
      await env.dispatchTracked({ method: 'system.captureRegion', payload: {} }, signal)
      let pluginClipCalls = 0
      await ocrCore.deliverTranslateResult({
        text: '完整原文逐字一致\n第二行',
        redirectToTranslation: text => env.dispatchTracked({
          method: 'host.redirect',
          payload: { pluginId: 'webtools.translation', featureId: 'translate-text', context: { type: 'text', text } },
        }, signal),
        clipboard: {
          writeText: text => {
            pluginClipCalls++
            return env.dispatchTracked({ method: 'clipboard.write', payload: { text } }, signal)
          },
        },
        notify: async () => {},
        signal,
      })
      assert.deepEqual(openedTexts, ['完整原文逐字一致\n第二行'])
      assert.equal(pluginClipCalls, 0)
      assert.equal(env.stats().hostClipboardRequests, 0)
      assert.equal(env.stats().mockClipboardWrites, 0)
      assert.equal(env.grantSlot.activeGrant?.snapshot().state, 'Consumed')
    }

    // 4b. 翻译禁用明确前置拒绝：复制请求 1、实际写入 1，第二次复制被拒
    {
      const env = await buildNodeCase({ translationEnabled: false })
      await env.dispatchTracked({ method: 'system.captureRegion', payload: {} }, signal)
      let pluginClipCalls = 0
      await ocrCore.deliverTranslateResult({
        text: '禁用回退完整原文',
        redirectToTranslation: text => env.dispatchTracked({
          method: 'host.redirect',
          payload: { pluginId: 'webtools.translation', featureId: 'translate-text', context: { type: 'text', text } },
        }, signal),
        clipboard: {
          writeText: text => {
            pluginClipCalls++
            return env.dispatchTracked({ method: 'clipboard.write', payload: { text } }, signal)
          },
        },
        notify: async () => {},
        signal,
      })
      assert.equal(pluginClipCalls, 1)
      assert.equal(env.stats().hostClipboardRequests, 1)
      assert.equal(env.stats().mockClipboardWrites, 1)
      assert.equal(env.grantSlot.activeGrant?.snapshot().state, 'Consumed')
      await assert.rejects(
        env.dispatchTracked({ method: 'clipboard.write', payload: { text: 'second-attempt' } }, signal),
        err => err.code === 'USER_CANCELLED',
      )
      assert.equal(env.stats().mockClipboardWrites, 1)
    }

    // 4c. 取消 / 撤权（进行中撤权后即便底层迟到成功也不恢复权限）-> 复制请求 0、写入 0
    {
      let finishOpen
      const env = await buildNodeCase({
        openTranslationImpl: () => new Promise(resolve => { finishOpen = resolve }),
      })
      await env.dispatchTracked({ method: 'system.captureRegion', payload: {} }, signal)
      const ac = new AbortController()
      let pluginClipCalls = 0
      const pending = ocrCore.deliverTranslateResult({
        text: '取消与迟到成功测试',
        redirectToTranslation: text => env.dispatchTracked({
          method: 'host.redirect',
          payload: { pluginId: 'webtools.translation', featureId: 'translate-text', context: { type: 'text', text } },
        }, ac.signal),
        clipboard: {
          writeText: text => {
            pluginClipCalls++
            return env.dispatchTracked({ method: 'clipboard.write', payload: { text } }, ac.signal)
          },
        },
        notify: async () => {},
        signal: ac.signal,
      })
      await new Promise(resolve => setTimeout(resolve, 15))
      ac.abort()
      await assert.rejects(pending)
      // 模拟底层迟到 resolve，不得恢复已撤销授权
      finishOpen?.()
      await new Promise(resolve => setTimeout(resolve, 15))
      assert.equal(env.grantSlot.activeGrant?.snapshot().state, 'Revoked')
      assert.equal(pluginClipCalls, 0)
      assert.equal(env.stats().hostClipboardRequests, 0)
      assert.equal(env.stats().mockClipboardWrites, 0)
    }

    // 4d. 深度超限提前拒绝 + 权限提前拒绝 -> 复制请求 0、写入 0、未额外签发回退授权
    {
      const envDepth = await buildNodeCase({ redirectDepth: 1 })
      let depthClipCalls = 0
      await assert.rejects(
        ocrCore.deliverTranslateResult({
          text: '深度超限原文',
          redirectToTranslation: text => envDepth.dispatchTracked({
            method: 'host.redirect',
            payload: { pluginId: 'webtools.translation', featureId: 'translate-text', context: { type: 'text', text } },
          }, signal),
          clipboard: {
            writeText: text => {
              depthClipCalls++
              return envDepth.dispatchTracked({ method: 'clipboard.write', payload: { text } }, signal)
            },
          },
          notify: async () => {},
          signal,
        }),
      )
      assert.equal(depthClipCalls, 0)
      assert.equal(envDepth.stats().hostClipboardRequests, 0)
      assert.equal(envDepth.stats().mockClipboardWrites, 0)
      assert.equal(envDepth.grantSlot.activeGrant, null)

      const envPerm = await buildNodeCase({})
      await envPerm.dispatchTracked({ method: 'system.captureRegion', payload: {} }, signal)
      envPerm.auth.revokeCap('plugin.navigation')
      let permClipCalls = 0
      await assert.rejects(
        ocrCore.deliverTranslateResult({
          text: '权限提前拒绝原文',
          redirectToTranslation: text => envPerm.dispatchTracked({
            method: 'host.redirect',
            payload: { pluginId: 'webtools.translation', featureId: 'translate-text', context: { type: 'text', text } },
          }, signal),
          clipboard: {
            writeText: text => {
              permClipCalls++
              return envPerm.dispatchTracked({ method: 'clipboard.write', payload: { text } }, signal)
            },
          },
          notify: async () => {},
          signal,
        }),
      )
      assert.equal(permClipCalls, 0)
      assert.equal(envPerm.stats().hostClipboardRequests, 0)
      assert.equal(envPerm.stats().mockClipboardWrites, 0)
      assert.equal(envPerm.grantSlot.activeGrant?.snapshot().state, 'GrantActive', '权限提前拒绝未进入 TryingRedirect，不得额外签发 FallbackClipboardOnly')
    }
  }
})
