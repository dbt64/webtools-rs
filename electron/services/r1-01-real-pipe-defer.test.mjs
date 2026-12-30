/**
 * R1-01 真实跨进程 Windows Named Pipe 端到端集成测试：
 * - 真实 Rust PipeServer + 真实 Rust HostSession（通过编译后的 `interactive_defer_peer.exe` 运行）；
 * - 真实 Windows 命名管道 `\\.\pipe\WebTools.r101.<uuid>`；
 * - 实际生产 `NativeManagerClient` + 生产 `createInteractiveInvokeDeferHandler` + 生产 `FeatureInvocationService` + 生产 `NodeCommandExecutionAdapter`；
 * - 真实墙钟等待 35.5 秒（跨越原 30s 限制）后再确认选区，验证最终 ACK；
 * - 在 35.5s 等待期间真实验证：① 独立入站请求（Electron -> Rust）在原调用完成前立即获答；
 *   ② Launcher 侧排队操作（Rust -> Electron `open-page`）在原调用完成前立即处理；
 * - 验证同一连接上完成后续新请求、取消挂起调用（只结算一次，迟到 ACK 不命中新请求）以及优雅关闭。
 */

import assert from 'node:assert/strict'
import test from 'node:test'
import { spawn, spawnSync } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { EventEmitter } from 'node:events'
import { existsSync } from 'node:fs'
import { mkdtemp, rm, stat, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { createInterface } from 'node:readline'
import { NativeManagerClient, nativeManagerReply } from './native-manager-client.ts'
import { FeatureInvocationService } from './feature-invocation-service.ts'
import { createInteractiveInvokeDeferHandler } from './interactive-invoke-defer.ts'
import { NodeCommandExecutionAdapter } from '../plugins/node-command-execution.ts'
import { CaptureResourceRegistry } from '../plugins/capture-resource-registry.ts'
import { PluginRuntimeDiagnostics } from '../plugins/plugin-runtime-diagnostics.ts'
import { runtimeV3Manifest, runtimeV3Package } from '../plugins/fixtures.mjs'
import { validatePackageV3ForRuntime } from '../plugins/package-validator.ts'
import { createWebFeatureAuthority } from '../plugins/web-feature-authority.ts'

const REPO_ROOT = resolve('.')
const PEER_BIN = join(REPO_ROOT, 'target', 'debug', 'examples', 'interactive_defer_peer.exe')

function ensurePeerBuilt() {
  if (existsSync(PEER_BIN)) return
  const build = spawnSync('cargo', ['build', '--locked', '-p', 'webtools-ipc', '--example', 'interactive_defer_peer'], {
    cwd: REPO_ROOT,
    stdio: 'pipe',
    encoding: 'utf8',
  })
  if (build.status !== 0) {
    throw new Error(`Failed to build interactive_defer_peer: ${build.stderr || build.stdout}`)
  }
}

async function createOcrAuthority(capabilities = ['system.screen.capture', 'clipboard.write']) {
  const manifest = runtimeV3Manifest({
    id: 'dev.webtools.ocr',
    runtime: { kind: 'node' },
    requestedCapabilities: capabilities,
    features: [{
      id: 'ocr-screenshot-copy',
      title: 'OCR Screenshot',
      entry: { kind: 'node-command', module: 'command.cjs' },
      presentation: { type: 'command' },
      requiredCapabilities: capabilities,
    }],
    runtimeFiles: [{ path: 'command.cjs', role: 'node-command', mediaType: 'text/javascript' }],
  })
  const pkg = await validatePackageV3ForRuntime(runtimeV3Package(manifest, [{ name: 'command.cjs', data: 'module.exports=()=>{}' }]), '0.1.0')
  const authority = createWebFeatureAuthority(pkg.snapshot, 'ocr-screenshot-copy', cap => cap === undefined || capabilities.includes(cap), () => () => {})
  return { authority, pkg, manifest }
}

test('R1-01 真实跨进程 Named Pipe: 真实等待 >35s(35.5s) 选区不断管、等待期独立入站与 Launcher 排队操作均提前完成、后续请求/取消/关闭全通过', { timeout: 90_000 }, async t => {
  ensurePeerBuilt()
  const dir = await mkdtemp(join(tmpdir(), 'wt-r101-pipe-'))
  t.after(() => rm(dir, { recursive: true, force: true }))

  const pipeName = `WebTools.r101.real.${randomUUID().replace(/-/g, '')}`
  const timeline = []
  const t0 = performance.now()
  const mark = (label, extra = {}) => {
    const entry = { label, atMs: Math.round(performance.now() - t0), ...extra }
    timeline.push(entry)
    return entry
  }

  // 1. 启动真实 Rust HostSession 进程并等待其监听 Windows Named Pipe
  const peer = spawn(PEER_BIN, [pipeName], { cwd: REPO_ROOT, stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true })
  const events = []
  const peerStderr = []
  const waiters = []
  peer.stderr.setEncoding('utf8')
  peer.stderr.on('data', chunk => peerStderr.push(chunk))
  const rl = createInterface({ input: peer.stdout })
  rl.on('line', line => {
    try {
      const parsed = JSON.parse(line)
      events.push(parsed)
      for (let i = waiters.length - 1; i >= 0; i--) {
        if (waiters[i].pred(parsed)) {
          const w = waiters.splice(i, 1)[0]
          w.resolve(parsed)
        }
      }
    } catch {}
  })
  const waitForEvent = (label, pred, timeoutMs = 15_000) => {
    const existing = events.find(pred)
    if (existing) return Promise.resolve(existing)
    return new Promise((resolveEvent, rejectEvent) => {
      const timer = setTimeout(() => rejectEvent(new Error(
        `Timed out waiting for Rust peer event [${label}] (${timeoutMs}ms). events=${JSON.stringify(events)} stderr=${peerStderr.join('')}`,
      )), timeoutMs)
      waiters.push({
        pred,
        resolve: evt => { clearTimeout(timer); resolveEvent(evt) },
      })
    })
  }
  const sendPeerCmd = obj => { peer.stdin.write(`${JSON.stringify(obj)}\n`) }
  t.after(() => {
    try { peer.kill() } catch {}
    rl.close()
  })

  await waitForEvent('listening', e => e.event === 'listening')
  mark('rust-listening', { pipeName })

  // 2. 使用真实 NativeManagerClient 连接 Windows 命名管道并完成 hello + v2 能力协商
  const client = new NativeManagerClient(pipeName)
  t.after(() => client.close())

  const openPageRequests = []
  const copiedTexts = []
  const resources = new CaptureResourceRegistry()
  let captureMode = 'wait-35.5s'
  let captureStartCount = 0
  let deferGrantedMs = 0

  const baseDefer = createInteractiveInvokeDeferHandler(() => client)
  const wrappedDefer = async (requestId, req) => {
    const granted = await baseDefer(requestId, req)
    deferGrantedMs = granted
    mark('defer-granted', { requestId, requestedRemainingMs: req.remainingHardWallMs, grantedRemainingMs: granted })
    return granted
  }

  const commandAdapter = new NodeCommandExecutionAdapter({
    fork: () => {
      const child = new EventEmitter()
      child.postMessage = message => {
        if (message.type === 'start') {
          queueMicrotask(() => child.emit('message', { type: 'capability', id: 1, method: 'system.captureRegion', payload: {} }))
        } else if (message.type === 'capability-result' && message.id === 1) {
          if (message.ok && message.value?.status === 'captured') {
            queueMicrotask(() => child.emit('message', { type: 'capability', id: 2, method: 'clipboard.write', payload: { text: `R101_OK_${captureStartCount}` } }))
          } else {
            queueMicrotask(() => child.emit('message', { type: 'completed' }))
          }
        } else if (message.type === 'capability-result' && message.id === 2) {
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
      packageHash: 'a'.repeat(64),
      preloadPath: 'D:/isolated/command.cjs',
      preloadHash: 'b'.repeat(64),
      localDataPath: 'D:/isolated/data',
    }),
    capabilities: () => ({
      store: {},
      effects: {
        confirm: async () => true,
        isAIConfigured: async () => false,
        completeAI: async () => ({ text: '', outputTokens: 0 }),
        clipboardWrite: text => {
          copiedTexts.push(text)
          mark('clipboard-written', { chars: text.length })
        },
        captureRegion: async (options, signal) => {
          captureStartCount++
          options.onInteractionStarted?.()
          mark('interaction-started', { mode: captureMode })
          if (captureMode === 'wait-35.5s') {
            await new Promise((resolveWait, rejectWait) => {
              const timer = setTimeout(resolveWait, 35_500)
              signal.addEventListener('abort', () => { clearTimeout(timer); rejectWait(new Error('ABORTED')) }, { once: true })
            })
          } else if (captureMode === 'fast') {
            await new Promise(resolveWait => setTimeout(resolveWait, 60))
          } else if (captureMode === 'hold-until-abort') {
            await new Promise((_resolveWait, rejectWait) => {
              signal.addEventListener('abort', () => rejectWait(new Error('ABORTED')), { once: true })
            })
          }
          options.onSelectionConfirmed?.()
          mark('selection-confirmed', { mode: captureMode })
          const captureId = randomUUID()
          const filePath = join(dir, `region-${captureId}.png`)
          await writeFile(filePath, Buffer.from('89504e470d0a1a0a0000000d49484452', 'hex'))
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

  const invocationService = new FeatureInvocationService({
    isConnected: () => client.isConnected,
    isTranslationEnabled: () => false,
    authorizeDeclarative: async () => { throw new Error('unused') },
    openDeclarative: async () => {},
    openTranslation: async () => {},
    isWebFeature: () => true,
    activateWebFeature: async (_ref, context, _surface, commandOptions) => {
      const { authority } = await createOcrAuthority()
      const outcome = await commandAdapter.execute(authority, context, commandOptions)
      return { status: outcome.status, isSourceCurrent: () => true }
    },
    onInteractiveCaptureStart: wrappedDefer,
  })

  // 接线生产消息处理（host-ownership-sync / feature-invoke / open-page / feature-result-cancel-v1 / shutdown-manager）
  client.onCommand(async message => {
    if (message.type === 'host-ownership-sync') {
      return nativeManagerReply({ exiting: false })
    }
    if (message.type === 'feature-invoke') {
      const res = await invocationService.invoke(message.payload)
      return nativeManagerReply(res)
    }
    if (message.type === 'feature-result-cancel-v1') {
      const p = message.payload
      const ok = invocationService.cancel(p.requestId, p.ref)
      mark('electron-received-cancel', { requestId: p.requestId, ok })
      return nativeManagerReply({ cancelled: ok })
    }
    if (message.type === 'open-page') {
      openPageRequests.push(message.payload)
      mark('electron-handled-open-page', { section: message.payload.section })
      return nativeManagerReply({ opened: true })
    }
    if (message.type === 'shutdown-manager') {
      mark('electron-received-shutdown')
      return nativeManagerReply({ closing: true })
    }
    return undefined
  })

  await client.connect(10_000)
  await waitForEvent('hello', e => e.event === 'hello')
  assert.equal(client.supportsInteractiveInvokeDefer, true)
  assert.equal(client.supportsInteractiveInvokeDeferV2, true)
  mark('connected-and-negotiated-v2')

  // 3. 发起第一笔真实跨进程长截图调用（真实等待 35.5s）
  const req1 = randomUUID()
  sendPeerCmd({ op: 'begin-invoke', requestId: req1, pluginId: 'dev.webtools.ocr', featureId: 'ocr-screenshot-copy', source: 'hotkey' })
  const startedEvt = await waitForEvent('invoke-started-1', e => e.event === 'invoke-started' && e.requestId === req1)
  mark('rust-invoke-started', { requestId: req1, rustElapsedMs: startedEvt.elapsedMs })

  // 等待进入交互并完成 v2 延期
  await new Promise(resolveWait => setTimeout(resolveWait, 1_500))
  assert.ok(deferGrantedMs > 180_000 && deferGrantedMs <= 210_000, `v2 grantedRemainingMs 应 > 180s 且 <= 210s，实测 ${deferGrantedMs}`)

  // 4. 在 35.5s 等待期间验证独立入站请求（Electron -> Rust）提前完成
  const inboundAt = Math.round(performance.now() - t0)
  await client.request('manager-renderer-ready', {}, 5_000)
  const inboundDoneAt = Math.round(performance.now() - t0)
  mark('inbound-request-during-wait-ok', { durationMs: inboundDoneAt - inboundAt })

  // 5. 在 35.5s 等待期间验证 Launcher 侧排队操作（Rust -> Electron open-page）在原调用完成前得到处理
  const openPageReqId = randomUUID()
  sendPeerCmd({ op: 'open-page', requestId: openPageReqId, section: 'settings' })
  const openPageDone = await waitForEvent('open-page-done', e => e.event === 'open-page-done' && e.requestId === openPageReqId, 5_000)
  assert.equal(openPageDone.ok, true)
  assert.equal(openPageRequests.length, 1)
  mark('launcher-queued-open-page-during-wait-ok', { rustElapsedMs: openPageDone.elapsedMs })

  // 确保此时原截图调用尚未结束
  assert.equal(events.some(e => e.event === 'invoke-settled' && e.requestId === req1), false, '排队操作必须在原 35.5s 调用完成之前完成')

  // 6. 等待 35.5s 选区确认并收到 Rust HostSession 最终结算 ACK
  const settled1 = await waitForEvent('invoke-settled-1', e => e.event === 'invoke-settled' && e.requestId === req1, 45_000)
  mark('rust-invoke1-settled', { ok: settled1.ok, status: settled1.result?.status, rustElapsedMs: settled1.elapsedMs })
  assert.equal(settled1.ok, true)
  assert.equal(settled1.result?.status, 'completed')
  assert.ok(settled1.elapsedMs - startedEvt.elapsedMs >= 35_000, `真实跨进程墙钟应 >= 35s，实测 ${settled1.elapsedMs - startedEvt.elapsedMs}ms`)
  assert.deepEqual(copiedTexts, ['R101_OK_1'])
  assert.equal(resources.size, 0)

  // 7. 同一连接上完成后续新请求（间隔 >= 200ms 避开防抖）
  await new Promise(resolveWait => setTimeout(resolveWait, 220))
  captureMode = 'fast'
  const req2 = randomUUID()
  sendPeerCmd({ op: 'begin-invoke', requestId: req2, pluginId: 'dev.webtools.ocr', featureId: 'ocr-screenshot-copy', source: 'hotkey' })
  const settled2 = await waitForEvent('invoke-settled-2', e => e.event === 'invoke-settled' && e.requestId === req2, 10_000)
  mark('rust-invoke2-settled', { ok: settled2.ok, status: settled2.result?.status, rustElapsedMs: settled2.elapsedMs })
  assert.equal(settled2.ok, true)
  assert.equal(settled2.result?.status, 'completed')
  assert.equal(copiedTexts.length, 2)

  // 8. 测试取消正在挂起的调用：仅结算一次，且清理无残留
  await new Promise(resolveWait => setTimeout(resolveWait, 220))
  captureMode = 'hold-until-abort'
  const req3 = randomUUID()
  sendPeerCmd({ op: 'begin-invoke', requestId: req3, pluginId: 'dev.webtools.ocr', featureId: 'ocr-screenshot-copy', source: 'hotkey' })
  await waitForEvent('invoke-started-3', e => e.event === 'invoke-started' && e.requestId === req3, 5_000)
  await new Promise(resolveWait => setTimeout(resolveWait, 300))
  sendPeerCmd({ op: 'cancel-invoke', requestId: req3, pluginId: 'dev.webtools.ocr', featureId: 'ocr-screenshot-copy' })
  const settled3 = await waitForEvent('invoke-settled-3', e => e.event === 'invoke-settled' && e.requestId === req3, 5_000)
  assert.equal(settled3.result?.status, 'cancelled')
  mark('rust-invoke3-cancelled', { rustElapsedMs: settled3.elapsedMs })

  // 9. 优雅关闭
  sendPeerCmd({ op: 'shutdown' })
  const shutdownEvt = await waitForEvent('shutdown-done', e => e.event === 'shutdown-done', 5_000)
  assert.equal(shutdownEvt.ok, true)
  mark('shutdown-done', { rustElapsedMs: shutdownEvt.elapsedMs })

  // 断言每笔调用仅结算一次
  assert.equal(events.filter(e => e.event === 'invoke-settled' && e.requestId === req1).length, 1)
  assert.equal(events.filter(e => e.event === 'invoke-settled' && e.requestId === req2).length, 1)
  assert.equal(events.filter(e => e.event === 'invoke-settled' && e.requestId === req3).length, 1)
  assert.equal(resources.size, 0)

  // 输出不含敏感信息的脱敏时间线供验收记录
  console.log('[R1-01 REAL PIPE TIMELINE]', JSON.stringify({ pipeName, timeline }))
})
