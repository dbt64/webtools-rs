import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { mkdtemp, readdir, readFile, rm, symlink, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { PluginManager } from './plugin-manager.ts'
import { runtimeV3Manifest, runtimeV3Package } from './fixtures.mjs'
import { WebHostCapabilities } from './web-host-capabilities.ts'
import { saveControlledTextFile } from './safe-text-export.ts'
import { createFeatureRedirectHandler } from '../services/feature-redirect.ts'
import { FeatureActivationService, FeaturePresentationRouter } from '../services/feature-activation.ts'

async function createManagerEnv(t, manifestOverrides = {}) {
  const root = await mkdtemp(join(tmpdir(), 'webtools-d1-d2-'))
  t.after(() => rm(root, { recursive: true, force: true }))
  const manager = new PluginManager({
    userData: root,
    hostVersion: '0.1.0',
    confirm: async () => true,
    externalOpen: async () => {},
    clipboardWrite: () => {},
    ai: {
      complete: async () => ({ text: 'ok', providerName: 'Mock', providerId: 'mock', model: 'mock' }),
      getDefaultProviderInfo: async () => ({ providerName: 'Mock', model: 'mock' }),
    },
  })
  await manager.initialize()
  t.after(() => manager.close())

  const manifest = runtimeV3Manifest({
    id: 'dev.example.ocr-like',
    requestedCapabilities: ['clipboard.write', 'plugin.navigation', 'system.file.save'],
    features: [
      {
        id: 'main',
        title: 'Main Window',
        entry: { kind: 'web-bundle', document: 'web/index.html' },
        requiredCapabilities: ['clipboard.write'],
        optionalCapabilities: ['plugin.navigation', 'system.file.save'],
        acceptedContexts: [{ type: 'none', sources: [] }],
      },
      {
        id: 'legacy-cmd',
        title: 'Legacy Window',
        entry: { kind: 'web-bundle', document: 'web/index.html' },
        requiredCapabilities: ['clipboard.write'],
        acceptedContexts: [{ type: 'none', sources: [] }],
      },
    ],
    ...manifestOverrides,
  })
  await manager.install(runtimeV3Package(manifest), manager.session)
  await manager.setEnabled(manifest.id, true, manager.session)
  return { root, manager, manifest }
}

test('D1 Host: 可选能力缺失不阻止启动，调用仍严格校验声明/授权/撤权，旧功能零权限扩张', async t => {
  const { manager, manifest } = await createManagerEnv(t)

  // 仅授予必需权限 clipboard.write，撤销两个可选权限
  await manager.setGrants(manifest.id, ['clipboard.write'], manager.session)

  const summary = (await manager.list()).find(p => p.id === manifest.id)
  assert.ok(summary)
  const mainFeature = summary.webFeatures.find(f => f.id === 'main')
  assert.equal(mainFeature?.available, true, '缺可选能力不得阻止主功能启动与可见')

  const candidates = await manager.listRuntimeFeatureCandidates()
  assert.ok(candidates.some(c => c.feature.ref.pluginId === manifest.id && c.feature.ref.featureId === 'main'))

  // 未授 plugin.navigation / system.file.save 时可签发 authority，但单次调用拒绝
  let auth
  const ticket = await manager.authorizeWebFeature({ pluginId: manifest.id, featureId: 'main' }, manager.session, async authority => {
    auth = authority
  })
  await ticket.completion
  assert.equal(auth.isCurrent(), true)
  assert.equal(auth.isCurrent('clipboard.write'), true)
  assert.equal(auth.isCurrent('plugin.navigation'), false)
  assert.equal(auth.isCurrent('system.file.save'), false)

  const caps = new WebHostCapabilities({
    authority: auth,
    store: manager.store,
    isRuntimeCurrent: () => true,
    effects: {
      confirm: async () => true,
      hasForegroundGesture: () => true,
      isAIConfigured: async () => false,
      completeAI: async () => ({ text: '' }),
      clipboardWrite: () => {},
      redirectFeature: async () => {},
      saveText: async () => ({ status: 'saved', bytesWritten: 1 }),
    },
  })

  const info = await caps.dispatch({ method: 'host.capabilities', payload: null }, new AbortController().signal)
  assert.deepEqual(info.required, ['clipboard.write'])
  assert.deepEqual(info.optional, ['plugin.navigation', 'system.file.save'])
  assert.deepEqual(info.granted, ['clipboard.write'])
  assert.ok(info.supportedMethods.includes('files.saveText'))
  assert.ok(info.supportedMethods.includes('host.redirect.userGesture'))

  await assert.rejects(
    () => caps.dispatch({ method: 'host.redirect', payload: { pluginId: 'webtools.translation', featureId: 'translate-text', context: { type: 'text', text: 'hello' } } }, new AbortController().signal),
    err => err.code === 'PERMISSION_DENIED',
  )
  await assert.rejects(
    () => caps.dispatch({ method: 'files.saveText', payload: { text: 'hello', suggestedName: 'a.txt' } }, new AbortController().signal),
    err => err.code === 'PERMISSION_DENIED',
  )
  auth.revoke()

  // 全部授权后：main 可调用可选能力；未声明可选能力的 legacy-cmd 仍严禁调用（零权限扩张）
  await manager.setGrants(manifest.id, ['clipboard.write', 'plugin.navigation', 'system.file.save'], manager.session)
  let mainAuth
  let legacyAuth
  await (await manager.authorizeWebFeature({ pluginId: manifest.id, featureId: 'main' }, manager.session, async a => { mainAuth = a })).completion
  await (await manager.authorizeWebFeature({ pluginId: manifest.id, featureId: 'legacy-cmd' }, manager.session, async a => { legacyAuth = a })).completion

  assert.equal(mainAuth.isCurrent('plugin.navigation'), true)
  assert.equal(mainAuth.isCurrent('system.file.save'), true)
  assert.equal(legacyAuth.isCurrent('plugin.navigation'), false, '未在 Feature 声明的旧功能不得因顶层授权而扩权')
  assert.equal(legacyAuth.isCurrent('system.file.save'), false)

  // 撤权后原 authority 立即失效
  await manager.setGrants(manifest.id, ['clipboard.write'], manager.session)
  assert.equal(mainAuth.isCurrent('plugin.navigation'), false)
  assert.equal(mainAuth.isCurrent(), false)
  legacyAuth.revoke()
})

test('D1 Host: 跳板重定向传播 depth=1，自动二次跳转受阻，真实前台新手势仅允许一次独立跳转且逐码元送达', async t => {
  const { manager, manifest } = await createManagerEnv(t)
  await manager.setGrants(manifest.id, ['clipboard.write', 'plugin.navigation'], manager.session)

  const openedDepths = []
  const router = new FeaturePresentationRouter(
    {
      open: async (_authority, _ctx, _activeWindow, options) => {
        openedDepths.push(options?.redirectDepth ?? 0)
        return 'opened'
      },
    },
    undefined,
  )
  const activation = new FeatureActivationService(
    (ref, dispatch) => manager.authorizeWebFeature(ref, manager.session, dispatch),
    router,
  )
  await activation.activate({ ref: { pluginId: manifest.id, featureId: 'main' }, surface: 'manager', redirectDepth: 1 })
  assert.deepEqual(openedDepths, [1], 'FeaturePresentationRouter 必须将 redirectDepth 传播给 PluginWindowManager.open')

  // 验证 WebHostCapabilities 的新手势跳转语义与翻译目标逐码元一致
  const deliveredTexts = []
  const redirectHandler = createFeatureRedirectHandler({
    resolveFeature: ref => (ref.pluginId === 'webtools.translation' && ref.featureId === 'translate-text'
      ? {
          pluginName: '翻译',
          feature: {
            ref,
            sourceKind: 'built-in',
            title: '翻译',
            commands: ['translate'],
            requiredCapabilities: [],
            acceptedContexts: [{ type: 'text', sources: ['selected-text'] }],
            resolvedEntry: { kind: 'built-in', key: 'translation' },
          },
        }
      : null),
    isTranslationEnabled: () => true,
    isTranslationWindowReady: () => true,
    openTranslation: async (_reqId, text) => { deliveredTexts.push(text) },
  })

  let auth
  await (await manager.authorizeWebFeature({ pluginId: manifest.id, featureId: 'main' }, manager.session, async a => { auth = a })).completion

  let freshGestureAvailable = false
  let gestureUsedForRedirect = false
  const caps = new WebHostCapabilities({
    authority: auth,
    store: manager.store,
    redirectDepth: 1,
    isRuntimeCurrent: () => true,
    effects: {
      confirm: async () => true,
      hasForegroundGesture: () => false,
      consumeRedirectGesture: () => {
        if (!freshGestureAvailable) return { granted: false, freshUserGesture: false }
        if (gestureUsedForRedirect) return { granted: false, freshUserGesture: false, alreadyUsedForRedirect: true }
        gestureUsedForRedirect = true
        return { granted: true, freshUserGesture: true }
      },
      isAIConfigured: async () => false,
      completeAI: async () => ({ text: '' }),
      clipboardWrite: () => {},
      redirectFeature: redirectHandler,
    },
  })

  const exactText = '\uFEFF  Hello 😀\r\n第二行\n末尾  '
  // 1. 跳板打开后无新手势自动二次跳转 -> 受阻 REDIRECT_DEPTH_EXCEEDED
  await assert.rejects(
    () => caps.dispatch({ method: 'host.redirect', payload: { pluginId: 'webtools.translation', featureId: 'translate-text', context: { type: 'text', text: exactText } } }, new AbortController().signal),
    err => err.code === 'REDIRECT_DEPTH_EXCEEDED',
  )
  assert.equal(deliveredTexts.length, 0)

  // 2. 真实前台用户重新点击产生新手势 -> 允许 1 次独立跳转且文本逐码元一致
  freshGestureAvailable = true
  await caps.dispatch({ method: 'host.redirect', payload: { pluginId: 'webtools.translation', featureId: 'translate-text', context: { type: 'text', text: exactText } } }, new AbortController().signal)
  assert.deepEqual(deliveredTexts, [exactText])

  // 3. 同一手势连续再次发起跳转 -> 立即拦截，不能复用旧手势二次跳转
  await assert.rejects(
    () => caps.dispatch({ method: 'host.redirect', payload: { pluginId: 'webtools.translation', featureId: 'translate-text', context: { type: 'text', text: exactText } } }, new AbortController().signal),
    err => err.code === 'REDIRECT_DEPTH_EXCEEDED',
  )
  assert.equal(deliveredTexts.length, 1)
  auth.revoke()
})

test('D2 Host: saveControlledTextFile 完整验证原样 UTF-8、超长、取消、拒覆盖、写/替换失败保原文件零残留与撤权中断', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'webtools-d2-export-'))
  t.after(() => rm(dir, { recursive: true, force: true }))

  // 1. 正常保存超 64 KiB 长文 + U+FEFF + CRLF + emoji + 尾空格，回读逐字节一致
  const longText = '\uFEFF  标题 😀\r\n' + '中英混合行\r\n'.repeat(8000) + '末尾空格  '
  assert.ok(Buffer.byteLength(longText, 'utf8') > 65536)
  const target1 = join(dir, 'exported.txt')
  const r1 = await saveControlledTextFile({
    text: longText,
    suggestedName: 'exported.txt',
    chooseTarget: async () => ({ status: 'selected', filePath: target1, overwriteConfirmed: true }),
    mayCommit: () => true,
  })
  assert.deepEqual(r1, { status: 'saved', bytesWritten: Buffer.byteLength(longText, 'utf8') })
  const rawBytes = await readFile(target1)
  assert.equal(
    createHash('sha256').update(rawBytes).digest('hex'),
    createHash('sha256').update(Buffer.from(longText, 'utf8')).digest('hex'),
  )
  assert.deepEqual(await readdir(dir), ['exported.txt'], '成功后不得残留临时文件')

  // 2. 用户取消保存对话框
  const rCancel = await saveControlledTextFile({
    text: 'cancel me',
    suggestedName: 'cancel.txt',
    chooseTarget: async () => ({ status: 'cancelled' }),
    mayCommit: () => true,
  })
  assert.deepEqual(rCancel, { status: 'cancelled' })

  // 3. 拒绝覆盖已有文件 -> cancelled 且原文件逐字节完好
  const existingPath = join(dir, 'existing.txt')
  await writeFile(existingPath, 'ORIGINAL-BYTES\r\n', 'utf8')
  const rDenyOverwrite = await saveControlledTextFile({
    text: 'NEW-DATA',
    suggestedName: 'existing.txt',
    chooseTarget: async () => ({ status: 'selected', filePath: existingPath, overwriteConfirmed: false }),
    confirmOverwrite: async () => false,
    mayCommit: () => true,
  })
  assert.deepEqual(rDenyOverwrite, { status: 'cancelled' })
  assert.equal(await readFile(existingPath, 'utf8'), 'ORIGINAL-BYTES\r\n')

  // 4. 替换阶段故障注入 -> failed(REPLACE_FAILED)，原文件保持完好，临时文件自动清理
  const rReplaceFail = await saveControlledTextFile({
    text: 'WILL-FAIL-RENAME',
    suggestedName: 'existing.txt',
    chooseTarget: async () => ({ status: 'selected', filePath: existingPath, overwriteConfirmed: true }),
    mayCommit: () => true,
    fsOps: {
      rename: async () => { throw Object.assign(new Error('simulated rename failure'), { code: 'EBUSY' }) },
    },
  })
  assert.deepEqual(rReplaceFail, { status: 'failed', code: 'REPLACE_FAILED' })
  assert.equal(await readFile(existingPath, 'utf8'), 'ORIGINAL-BYTES\r\n', '替换失败不得破坏原文件')
  assert.deepEqual((await readdir(dir)).sort(), ['existing.txt', 'exported.txt'], '替换失败不得留下临时文件')

  // 5. 写入阶段磁盘满故障注入 -> failed(DISK_FULL)，无残留
  const failTarget = join(dir, 'disk-full.txt')
  const rDiskFull = await saveControlledTextFile({
    text: 'NO-SPACE',
    suggestedName: 'disk-full.txt',
    chooseTarget: async () => ({ status: 'selected', filePath: failTarget, overwriteConfirmed: true }),
    mayCommit: () => true,
    fsOps: {
      writeFile: async () => { throw Object.assign(new Error('no space'), { code: 'ENOSPC' }) },
    },
  })
  assert.deepEqual(rDiskFull, { status: 'failed', code: 'DISK_FULL' })
  assert.deepEqual((await readdir(dir)).sort(), ['existing.txt', 'exported.txt'])

  // 6. 提交前撤权 (mayCommit 在替换前变 false) -> ABORTED，不覆盖原文件且清理临时文件
  let checks = 0
  const rRevoked = await saveControlledTextFile({
    text: 'REVOKED-MIDWAY',
    suggestedName: 'existing.txt',
    chooseTarget: async () => ({ status: 'selected', filePath: existingPath, overwriteConfirmed: true }),
    mayCommit: () => ++checks <= 1,
  })
  assert.deepEqual(rRevoked, { status: 'failed', code: 'ABORTED' })
  assert.equal(await readFile(existingPath, 'utf8'), 'ORIGINAL-BYTES\r\n')
  assert.deepEqual((await readdir(dir)).sort(), ['existing.txt', 'exported.txt'])

  // 7. 拒绝非 .txt 目标扩展名
  const badExt = join(dir, 'evil.exe')
  const rBadExt = await saveControlledTextFile({
    text: 'nope',
    suggestedName: 'ok.txt',
    chooseTarget: async () => ({ status: 'selected', filePath: badExt, overwriteConfirmed: true }),
    mayCommit: () => true,
  })
  assert.deepEqual(rBadExt, { status: 'failed', code: 'INVALID_TARGET' })

  // 8. 若环境支持创建符号链接，拒绝覆盖符号链接目标
  const linkPath = join(dir, 'link.txt')
  let symlinkCreated = false
  try {
    await symlink(existingPath, linkPath)
    symlinkCreated = true
  } catch {
    // 非管理员 Windows 可能不支持符号链接，记录并跳过该子断言
  }
  if (symlinkCreated) {
    const rLink = await saveControlledTextFile({
      text: 'via-link',
      suggestedName: 'link.txt',
      chooseTarget: async () => ({ status: 'selected', filePath: linkPath, overwriteConfirmed: true }),
      mayCommit: () => true,
    })
    assert.deepEqual(rLink, { status: 'failed', code: 'INVALID_TARGET' })
    assert.equal(await readFile(existingPath, 'utf8'), 'ORIGINAL-BYTES\r\n')
  }
})

test('D2 Host Bridge & Capabilities: 手势、并发防重入、真实落盘与 WebPluginBridge 免除 30s 盲超时', async t => {
  const { manager, manifest } = await createManagerEnv(t)
  const dir = await mkdtemp(join(tmpdir(), 'webtools-d2-bridge-'))
  t.after(() => rm(dir, { recursive: true, force: true }))
  await manager.setGrants(manifest.id, ['clipboard.write', 'system.file.save'], manager.session)

  let auth
  await (await manager.authorizeWebFeature({ pluginId: manifest.id, featureId: 'main' }, manager.session, async a => { auth = a })).completion
  t.after(() => auth.revoke())

  let hasGesture = false
  let releaseFirstDialog
  const firstDialogGate = new Promise(resolve => { releaseFirstDialog = resolve })
  const outPath = join(dir, 'bridge-out.txt')
  const caps = new WebHostCapabilities({
    authority: auth,
    store: manager.store,
    isRuntimeCurrent: () => true,
    effects: {
      confirm: async () => true,
      hasForegroundGesture: () => hasGesture,
      isAIConfigured: async () => false,
      completeAI: async () => ({ text: '' }),
      clipboardWrite: () => {},
      saveText: async (input, mayCommit, signal) => saveControlledTextFile({
        text: input.text,
        suggestedName: input.suggestedName,
        mayCommit,
        signal,
        chooseTarget: async () => {
          await firstDialogGate
          return { status: 'selected', filePath: outPath, overwriteConfirmed: true }
        },
      }),
    },
  })

  // 无手势 -> USER_CANCELLED
  await assert.rejects(
    () => caps.dispatch({ method: 'files.saveText', payload: { text: 'hello', suggestedName: 'a.txt' } }, new AbortController().signal),
    err => err.code === 'USER_CANCELLED',
  )

  // 有手势并发发起两次 -> 第 2 次被拒 LIMIT_EXCEEDED，第 1 次真实落盘
  hasGesture = true
  const p1 = caps.dispatch({ method: 'files.saveText', payload: { text: '\uFEFF😀\r\n', suggestedName: 'bridge-out.txt' } }, new AbortController().signal)
  await assert.rejects(
    () => caps.dispatch({ method: 'files.saveText', payload: { text: 'second', suggestedName: 'b.txt' } }, new AbortController().signal),
    err => err.code === 'LIMIT_EXCEEDED',
  )
  releaseFirstDialog()
  const res1 = await p1
  assert.deepEqual(res1, { status: 'saved', bytesWritten: 9 })
  assert.equal(await readFile(outPath, 'utf8'), '\uFEFF😀\r\n')

  // 验证 WebPluginBridge 对 files.saveText 免除 30s 盲超时（推进虚拟时钟 45s 仍不超时）
  const { WebPluginBridge } = await import('./web-plugin-bridge.ts')
  const { encodeMessage, BRIDGE_MAJOR } = await import('webtools-plugin-sdk/internal/web/protocol.mjs')
  let nowMs = 1000
  const sent = []
  let resolveDispatch
  const bridge = new WebPluginBridge({
    authenticate: () => 'current',
    send: raw => sent.push(JSON.parse(raw)),
    onReady: () => {},
    onFatal: reason => { throw new Error(`unexpected fatal: ${reason}`) },
    now: () => nowMs,
    dispatchCapability: () => new Promise(resolve => { resolveDispatch = resolve }),
  })
  bridge.documentLoaded()
  bridge.receive({}, encodeMessage({ type: 'hello', protocolMajor: BRIDGE_MAJOR }, 'client'))
  bridge.receive({}, encodeMessage({
    type: 'request',
    protocolMajor: BRIDGE_MAJOR,
    requestId: '1',
    method: 'files.saveText',
    payload: { text: 'dialog open > 30s', suggestedName: 'long-wait.txt' },
  }, 'client'))
  await new Promise(resolve => setImmediate(resolve))
  nowMs += 45_000
  resolveDispatch({ status: 'saved', bytesWritten: 17 })
  await new Promise(resolve => setImmediate(resolve))
  const reply = sent.find(m => m.type === 'response' && m.requestId === '1')
  assert.equal(reply?.ok, true)
  assert.deepEqual(reply?.result, { status: 'saved', bytesWritten: 17 })
  await bridge.revoke()
})
