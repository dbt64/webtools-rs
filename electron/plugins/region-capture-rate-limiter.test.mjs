import assert from 'node:assert/strict'
import test from 'node:test'
import { EventEmitter } from 'node:events'
import { randomUUID } from 'node:crypto'
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { NodeCommandExecutionAdapter } from './node-command-execution.ts'
import { CaptureResourceRegistry } from './capture-resource-registry.ts'
import { PluginRuntimeDiagnostics } from './plugin-runtime-diagnostics.ts'
import { runtimeV3Manifest, runtimeV3Package } from './fixtures.mjs'
import { validatePackageV3ForRuntime } from './package-validator.ts'
import { createWebFeatureAuthority } from './web-feature-authority.ts'

async function makeTempPng(dir, name = `region-${randomUUID()}.png`) {
  const filePath = join(dir, name)
  await writeFile(filePath, Buffer.from('89504e470d0a1a0a0000000d49484452', 'hex'))
  return filePath
}

async function createAuthority({ pluginId = 'dev.webtools.ocr.rate', featureId = 'ocr-screenshot-copy', capabilities = ['system.screen.capture', 'clipboard.write'] } = {}) {
  const manifest = runtimeV3Manifest({
    id: pluginId,
    runtime: { kind: 'node' },
    requestedCapabilities: capabilities,
    features: [{
      id: featureId,
      title: 'OCR Capture',
      entry: { kind: 'node-command', module: 'command.cjs' },
      presentation: { type: 'command' },
      requiredCapabilities: capabilities,
    }],
    runtimeFiles: [{ path: 'command.cjs', role: 'node-command', mediaType: 'text/javascript' }],
  })
  const pkg = await validatePackageV3ForRuntime(runtimeV3Package(manifest, [{ name: 'command.cjs', data: 'module.exports=()=>{}' }]), '0.1.0')
  let revoked = false
  const listeners = new Set()
  const grants = new Set(capabilities)
  const authority = createWebFeatureAuthority(
    pkg.snapshot,
    featureId,
    cap => !revoked && (cap === undefined || grants.has(cap)),
    listener => { listeners.add(listener); return () => listeners.delete(listener) },
  )
  return { authority, pkg, manifest }
}

function createScriptedAdapter({ dir, captureHandler, resources, clipboardSpy }) {
  const results = []
  const adapter = new NodeCommandExecutionAdapter({
    fork: () => {
      const child = new EventEmitter()
      child.postMessage = message => {
        if (message.type === 'start') {
          queueMicrotask(() => child.emit('message', { type: 'capability', id: 1, method: 'system.captureRegion', payload: {} }))
        } else if (message.type === 'capability-result' && message.id === 1) {
          results.push(message)
          if (message.ok && message.value?.status === 'captured') {
            queueMicrotask(() => child.emit('message', { type: 'capability', id: 2, method: 'clipboard.write', payload: { text: 'ok' } }))
          } else {
            queueMicrotask(() => child.emit('message', { type: 'completed' }))
          }
        } else if (message.type === 'capability-result' && message.id === 2) {
          results.push(message)
          queueMicrotask(() => child.emit('message', { type: 'completed' }))
        } else if (message.type === 'cancel') {
          queueMicrotask(() => child.emit('exit', 0))
        }
      }
      child.kill = () => { child.emit('exit', 0); return true }
      queueMicrotask(() => child.emit('spawn'))
      return child
    },
    resolve: async authority => ({
      pluginId: authority.snapshot.manifest.id,
      packageHash: 'h'.repeat(64),
      preloadPath: 'D:/isolated/command.cjs',
      preloadHash: 'a'.repeat(64),
      localDataPath: 'D:/isolated/data',
    }),
    capabilities: () => ({
      store: {},
      effects: {
        confirm: async () => true,
        isAIConfigured: async () => false,
        completeAI: async () => ({ text: '', outputTokens: 0 }),
        clipboardWrite: text => { clipboardSpy?.(text) },
        captureRegion: async (options, signal) => captureHandler(options, signal, dir),
      },
    }),
    diagnostics: new PluginRuntimeDiagnostics([]),
    captureResources: resources,
    onOwnershipChanged() {},
    onCleanupFailed() {},
  })
  return { adapter, results }
}

test('R1-05: 同一生产 NodeCommandExecutionAdapter 跨独立 execute 共享防抖与 60s 滚动限流，不同身份与每次调用授权严格隔离', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'wt-r105-'))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const resources = new CaptureResourceRegistry()

  let clock = 10_000
  let captureCalls = 0
  let mode = 'cancel'
  let pendingCapture = null
  let clipboardWrites = 0

  const { adapter, results } = createScriptedAdapter({
    dir,
    resources,
    clipboardSpy: () => { clipboardWrites++ },
    captureHandler: async (options, _signal, baseDir) => {
      captureCalls++
      if (mode === 'hold') {
        options.onInteractionStarted?.()
        return await new Promise(resolve => {
          pendingCapture = () => {
            options.onCancelled?.()
            resolve({ status: 'cancelled' })
          }
        })
      }
      if (mode === 'cancel') {
        options.onInteractionStarted?.()
        options.onCancelled?.()
        return { status: 'cancelled' }
      }
      options.onInteractionStarted?.()
      options.onSelectionConfirmed?.()
      const captureId = randomUUID()
      const filePath = await makeTempPng(baseDir, `region-${captureId}.png`)
      return {
        status: 'captured',
        captureId,
        filePath,
        width: 100,
        height: 80,
        release: async () => { await rm(filePath, { force: true }) },
      }
    },
  })

  // 1. 0ms 启动首个独立命令并立即取消，50ms 启动第二个独立命令（不同 authority / invocationId / generation）-> 必须被 150ms 防抖拦下
  const auth1 = await createAuthority()
  const auth2 = await createAuthority()
  await adapter.execute(auth1.authority, undefined, { budgetOverrides: { now: () => clock } })
  clock += 50
  await adapter.execute(auth2.authority, undefined, { budgetOverrides: { now: () => clock } })
  assert.equal(captureCalls, 1, '第二个独立命令在 50ms 内不得进入底层截图')
  assert.equal(results.at(-1)?.ok, false)
  assert.equal(results.at(-1)?.code, 'LIMIT_EXCEEDED')

  // 2. 149ms 边界仍被防抖拒绝，150ms 边界放行
  clock = 10_000 + 149
  const auth149 = await createAuthority()
  await adapter.execute(auth149.authority, undefined, { budgetOverrides: { now: () => clock } })
  assert.equal(captureCalls, 1)
  assert.equal(results.at(-1)?.code, 'LIMIT_EXCEEDED')

  clock = 10_000 + 150
  const auth150 = await createAuthority()
  await adapter.execute(auth150.authority, undefined, { budgetOverrides: { now: () => clock } })
  assert.equal(captureCalls, 2)
  assert.equal(results.at(-1)?.ok, true)

  // 3. 并发遮罩互斥：第一个正在截图时，第二个独立命令返回 LIMIT_EXCEEDED 且不计入配额
  clock = 11_000
  mode = 'hold'
  const authHold1 = await createAuthority()
  const authHold2 = await createAuthority()
  const pHold = adapter.execute(authHold1.authority, undefined, { budgetOverrides: { now: () => clock } })
  await new Promise(resolve => setImmediate(resolve))
  await new Promise(resolve => setImmediate(resolve))
  clock += 200
  await adapter.execute(authHold2.authority, undefined, { budgetOverrides: { now: () => clock } })
  assert.equal(results.at(-1)?.ok, false)
  assert.equal(results.at(-1)?.code, 'LIMIT_EXCEEDED')
  assert.equal(captureCalls, 3)
  pendingCapture()
  await pHold

  // 4. 不同身份（不同 pluginId 或不同 featureId）彼此隔离，不受刚才防抖影响
  mode = 'capture'
  clock += 20 // 距刚才仅 20ms，但属于不同 pluginId / featureId
  const authOtherPlugin = await createAuthority({ pluginId: 'dev.other.ocr.plugin' })
  const authOtherFeature = await createAuthority({ featureId: 'ocr-table-copy' })
  await adapter.execute(authOtherPlugin.authority, undefined, { budgetOverrides: { now: () => clock } })
  await adapter.execute(authOtherFeature.authority, undefined, { budgetOverrides: { now: () => clock } })
  assert.equal(captureCalls, 5)
  assert.equal(clipboardWrites, 2)

  // 5. 无权限请求与重定向请求被拒绝，绝不消耗合法身份的防抖或配额
  clock = 100_000 // 进入全新 60s 窗口
  const authNoPerm = await createAuthority({ capabilities: ['clipboard.write'] })
  await adapter.execute(authNoPerm.authority, undefined, { budgetOverrides: { now: () => clock } })
  assert.equal(results.at(-1)?.ok, false)
  assert.equal(results.at(-1)?.code, 'PERMISSION_DENIED')

  const authRedirect = await createAuthority()
  await adapter.execute(authRedirect.authority, undefined, { initiatedByRedirect: true, budgetOverrides: { now: () => clock } })
  assert.equal(results.at(-1)?.ok, false)
  assert.equal(results.at(-1)?.code, 'USER_CANCELLED')

  // 立即以合法身份调用（0ms 间隔），不受上述非法调用的防抖影响
  const authLegitAfterInvalid = await createAuthority()
  await adapter.execute(authLegitAfterInvalid.authority, undefined, { budgetOverrides: { now: () => clock } })
  assert.equal(captureCalls, 6)

  // 6. 20 次间隔 2s 正常高频全部放行 + 60s 窗口第 45/46 次边界与滑出恢复
  clock = 300_000
  const callsBeforeBurst = captureCalls
  const writesBeforeBurst = clipboardWrites
  for (let i = 0; i < 20; i++) {
    const a = await createAuthority()
    await adapter.execute(a.authority, undefined, { budgetOverrides: { now: () => clock } })
    clock += 2_000
  }
  assert.equal(captureCalls - callsBeforeBurst, 20)
  assert.equal(clipboardWrites - writesBeforeBurst, 20)

  // 继续在同一 60s 窗口内补齐到第 45 次（每 500ms 一次，共 25 次，耗时 12.5s，仍在 300_000..360_000 内）
  for (let i = 0; i < 25; i++) {
    const a = await createAuthority()
    await adapter.execute(a.authority, undefined, { budgetOverrides: { now: () => clock } })
    clock += 500
  }
  assert.equal(captureCalls - callsBeforeBurst, 45)

  // 第 46 次（仍在 60s 窗口内）必须被限流返回 LIMIT_EXCEEDED
  const auth46 = await createAuthority()
  await adapter.execute(auth46.authority, undefined, { budgetOverrides: { now: () => clock } })
  assert.equal(captureCalls - callsBeforeBurst, 45)
  assert.equal(results.at(-1)?.ok, false)
  assert.equal(results.at(-1)?.code, 'LIMIT_EXCEEDED')

  // 窗口滑出（超过最早一次 300_000 + 60_000）后立即恢复
  clock = 360_001
  const authRecovered = await createAuthority()
  await adapter.execute(authRecovered.authority, undefined, { budgetOverrides: { now: () => clock } })
  assert.equal(captureCalls - callsBeforeBurst, 46)
  assert.equal(resources.size, 0)
})
