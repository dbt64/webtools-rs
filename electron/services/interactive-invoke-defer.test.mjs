/**
 * R1-01 可控单调时钟测试：
 * 覆盖早发起（165s 框选 + 25s 后置 + 6s 清理 = 196s > 180s 合法）、延迟发起、210s 硬截止、
 * 清理预留、协商失败 5 种情形（不支持/返回 false/超时/断连/拒绝）绝不吞错、普通命令维持 30s 超时。
 */

import assert from 'node:assert/strict'
import test from 'node:test'
import { EventEmitter } from 'node:events'
import { randomUUID } from 'node:crypto'
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { createInteractiveInvokeDeferHandler } from './interactive-invoke-defer.ts'
import { ExecutionBudget } from '../plugins/execution-budget.ts'
import { WebHostCapabilities } from '../plugins/web-host-capabilities.ts'
import { CaptureFollowUpGrantSlot } from '../plugins/capture-follow-up-grant.ts'
import { CaptureResourceRegistry } from '../plugins/capture-resource-registry.ts'
import { runtimeV3Manifest, runtimeV3Package } from '../plugins/fixtures.mjs'
import { validatePackageV3ForRuntime } from '../plugins/package-validator.ts'
import { createWebFeatureAuthority } from '../plugins/web-feature-authority.ts'

async function createTestAuthority() {
  const capabilities = ['system.screen.capture', 'clipboard.write']
  const manifest = runtimeV3Manifest({
    id: 'dev.webtools.ocr.defer',
    runtime: { kind: 'node' },
    requestedCapabilities: capabilities,
    features: [{
      id: 'ocr-screenshot-copy',
      title: 'OCR',
      entry: { kind: 'node-command', module: 'command.cjs' },
      presentation: { type: 'command' },
      requiredCapabilities: capabilities,
    }],
    runtimeFiles: [{ path: 'command.cjs', role: 'node-command', mediaType: 'text/javascript' }],
  })
  const pkg = await validatePackageV3ForRuntime(runtimeV3Package(manifest, [{ name: 'command.cjs', data: 'module.exports=()=>{}' }]), '0.1.0')
  return createWebFeatureAuthority(pkg.snapshot, 'ocr-screenshot-copy', cap => cap === undefined || capabilities.includes(cap), () => () => {})
}

test('R1-01 协商失败处理: 能力不支持、返回 false、超时、断连、拒绝与剩余期限不足均显式失败绝不吞错', async () => {
  // 1. 未连接 / 断连
  const hDisconnected = createInteractiveInvokeDeferHandler(() => ({
    isConnected: false,
    supportsInteractiveInvokeDefer: true,
    deferInteractiveFeatureInvoke: async () => ({ ok: true, grantedRemainingMs: 200_000, protocol: 'v2' }),
  }))
  await assert.rejects(
    hDisconnected('req-1', { interactionBudgetMs: 165_000, remainingHardWallMs: 208_000 }),
    err => err.code === 'NOT_AVAILABLE',
  )

  // 2. 能力未协商
  const hUnsupported = createInteractiveInvokeDeferHandler(() => ({
    isConnected: true,
    supportsInteractiveInvokeDefer: false,
    deferInteractiveFeatureInvoke: async () => ({ ok: false, reason: 'CAPABILITY_NOT_SUPPORTED' }),
  }))
  await assert.rejects(
    hUnsupported('req-2', { interactionBudgetMs: 165_000, remainingHardWallMs: 208_000 }),
    err => err.code === 'NOT_AVAILABLE',
  )

  // 3. 对端返回 deferred: false
  const hFalse = createInteractiveInvokeDeferHandler(() => ({
    isConnected: true,
    supportsInteractiveInvokeDefer: true,
    deferInteractiveFeatureInvoke: async () => ({ ok: false, reason: 'DEFER_REJECTED' }),
  }))
  await assert.rejects(
    hFalse('req-3', { interactionBudgetMs: 165_000, remainingHardWallMs: 208_000 }),
    err => err.code === 'NOT_AVAILABLE',
  )

  // 4. 协商超时
  const hTimeout = createInteractiveInvokeDeferHandler(() => ({
    isConnected: true,
    supportsInteractiveInvokeDefer: true,
    deferInteractiveFeatureInvoke: async () => ({ ok: false, reason: 'TIMEOUT' }),
  }))
  await assert.rejects(
    hTimeout('req-4', { interactionBudgetMs: 165_000, remainingHardWallMs: 208_000 }),
    err => err.code === 'TIMEOUT',
  )

  // 5. 重复或错配拒绝（LIMIT_EXCEEDED / STALE_REQUEST）
  const hStale = createInteractiveInvokeDeferHandler(() => ({
    isConnected: true,
    supportsInteractiveInvokeDefer: true,
    deferInteractiveFeatureInvoke: async () => ({ ok: false, reason: 'STALE_REQUEST' }),
  }))
  await assert.rejects(
    hStale('req-5', { interactionBudgetMs: 165_000, remainingHardWallMs: 208_000 }),
    err => err.code === 'TIMEOUT',
  )

  // 6. 核准剩余期限不足（小于后置预留 35s + 1s）-> 拒绝进入长交互
  const hTooShort = createInteractiveInvokeDeferHandler(() => ({
    isConnected: true,
    supportsInteractiveInvokeDefer: true,
    deferInteractiveFeatureInvoke: async () => ({ ok: true, grantedRemainingMs: 20_000, protocol: 'v2' }),
  }))
  await assert.rejects(
    hTooShort('req-6', { interactionBudgetMs: 165_000, remainingHardWallMs: 208_000 }),
    err => err.code === 'TIMEOUT',
  )
})

test('R2 延期回复耗时计入预算，返回时已无交互余量则不启动截图', async t => {
  for (const grantedRemainingMs of [195_000, 36_000]) {
    let clock = 0
    const now = () => clock
    const budget = new ExecutionBudget({ now, onTimeout: () => {} })
    t.after(() => budget.dispose())
    const defer = createInteractiveInvokeDeferHandler(() => ({
      isConnected: true,
      supportsInteractiveInvokeDefer: true,
      deferInteractiveFeatureInvoke: async () => {
        clock += 1_200 // Rust 已核准，模拟返回途中及事件循环排队耗时
        return { ok: true, grantedRemainingMs, protocol: 'v2' }
      },
    }))
    const starts = []
    const caps = new WebHostCapabilities({
      authority: await createTestAuthority(), store: {}, isRuntimeCurrent: () => true,
      now, executionBudget: budget, onInteractiveCaptureStart: req => defer('delayed-reply', req),
      effects: {
        hasForegroundGesture: () => true,
        captureRegion: async options => {
          starts.push(options.interactionBudgetMs)
          options.onInteractionStarted()
          options.onCancelled()
          return { status: 'cancelled' }
        },
      },
    })
    t.after(() => caps.dispose())
    clock = 3_000
    const pending = caps.dispatch({ method: 'system.captureRegion', payload: {} }, new AbortController().signal)
    if (grantedRemainingMs === 195_000) {
      assert.deepEqual(await pending, { status: 'cancelled' })
      assert.equal(budget.hardWallDeadline, 198_000)
      assert.deepEqual(starts, [158_800])
    } else {
      await assert.rejects(pending, { code: 'TIMEOUT' })
      assert.deepEqual(starts, [])
    }
  }
})

test('R1-01 可控时钟边界: 早发起 165s 框选 + 25s 后置 + 6s 清理 = 196s > 180s 合法，延迟发起扣减已耗，210s 硬截止与普通 30s 均生效', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'wt-r101-clock-'))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const pngPath = join(dir, `region-${randomUUID()}.png`)
  await writeFile(pngPath, Buffer.from('89504e470d0a1a0a0000000d49484452', 'hex'))

  // 场景 A（早发起，可控单调时钟）：t=0 启动 -> t=1s 协商延期 -> 框选 165s（t=166s 确认）-> 后置 25s（t=191s）+ 6s 清理（t=197s <= 210s）全部合法！
  {
    let clock = 0
    const rustHardCap = 210_000 // 模拟 Rust 侧 t=0 锚定的 210s 硬截止
    let requestedToRust = 0
    let grantedFromRust = 0
    let copied = false
    const auth = await createTestAuthority()
    const budget = new ExecutionBudget({ now: () => clock, onTimeout: () => {} })
    const grantSlot = new CaptureFollowUpGrantSlot()
    const resources = new CaptureResourceRegistry()
    t.after(() => budget.dispose())

    const deferHandler = createInteractiveInvokeDeferHandler(() => ({
      isConnected: true,
      supportsInteractiveInvokeDefer: true,
      deferInteractiveFeatureInvoke: async (_id, remainingBudgetMs) => {
        requestedToRust = remainingBudgetMs
        // 模拟 Rust 侧锚定 started_at + 210s 扣除已耗时间
        const rustRemaining = Math.max(0, rustHardCap - clock)
        grantedFromRust = Math.min(remainingBudgetMs, rustRemaining)
        return { ok: true, grantedRemainingMs: grantedFromRust, protocol: 'v2' }
      },
    }))

    let gesture = true
    const caps = new WebHostCapabilities({
      authority: auth,
      store: {},
      isRuntimeCurrent: () => true,
      now: () => clock,
      executionBudget: budget,
      followUpGrantSlot: grantSlot,
      captureResources: resources,
      allowCaptureFollowUp: true,
      onInteractiveCaptureStart: req => deferHandler('req-early', req),
      effects: {
        confirm: async () => true,
        hasForegroundGesture: () => { const ok = gesture; gesture = false; return ok },
        isAIConfigured: async () => false,
        completeAI: async () => ({ text: '', outputTokens: 0 }),
        clipboardWrite: () => { copied = true },
        captureRegion: async (options) => {
          // 协商耗时 200ms -> t=1_200 原生遮罩启动
          clock += 200
          options.onInteractionStarted?.()
          // 真实模拟用户接近上限框选 164_800ms -> t=166_000 确认（远超旧 180s 链路下后置总和）
          clock += 164_800
          options.onSelectionConfirmed?.()
          return {
            status: 'captured',
            captureId: randomUUID(),
            filePath: pngPath,
            width: 100,
            height: 100,
            release: async () => {},
          }
        },
      },
    })
    t.after(() => caps.dispose())

    clock = 1_000 // t=1s 发起截图
    const signal = new AbortController().signal
    const cap = await caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal)
    assert.equal(cap.status, 'captured')
    assert.equal(requestedToRust, 209_000, '不再被旧 180s 截断，完整请求剩余 209s')
    assert.equal(grantedFromRust, 209_000)
    assert.equal(budget.interactiveMs, 164_800)
    assert.equal(budget.postCaptureDeadline, 166_000 + 25_000) // 191_000ms > 180_000ms!

    // t=190_500ms（总耗时 190.5s > 180s，仍在 191s 后置截止与 204s 清理预留前）写入剪贴板仍然合法成功！
    clock = 190_500
    await caps.dispatch({ method: 'clipboard.write', payload: { text: 'OVER_180S_VALID' } }, signal)
    assert.equal(copied, true)
    assert.ok(budget.hardWallDeadline - clock >= 6_000, '须为清理保留 >= 6s 余量')
  }

  // 场景 B（延迟发起扣减多跳耗时）：Rust 在 t=0 发出，Electron 因启动/授权耗时在 t=12s 才创建 ExecutionBudget，t=15s 请求延期
  {
    let rustClock = 12_000
    let jsClock = 0 // 独立本地单调时钟起点，不与 Rust 时钟直接比较
    const auth = await createTestAuthority()
    const budget = new ExecutionBudget({ now: () => jsClock, onTimeout: () => {} })
    t.after(() => budget.dispose())
    const deferHandler = createInteractiveInvokeDeferHandler(() => ({
      isConnected: true,
      supportsInteractiveInvokeDefer: true,
      deferInteractiveFeatureInvoke: async (_id, remainingBudgetMs) => {
        // Rust 侧 t=15_000 -> 距 started_at + 210_000 仅剩 195_000ms（绝不重新给 210s）
        const rustRemaining = Math.max(0, 210_000 - rustClock)
        return { ok: true, grantedRemainingMs: Math.min(remainingBudgetMs, rustRemaining), protocol: 'v2' }
      },
    }))
    let observedInteractionBudget = 0
    const caps = new WebHostCapabilities({
      authority: auth,
      store: {},
      isRuntimeCurrent: () => true,
      now: () => jsClock,
      executionBudget: budget,
      onInteractiveCaptureStart: req => deferHandler('req-delayed', req),
      effects: {
        confirm: async () => true,
        hasForegroundGesture: () => true,
        isAIConfigured: async () => false,
        completeAI: async () => ({ text: '', outputTokens: 0 }),
        clipboardWrite: () => {},
        captureRegion: async (options) => {
          observedInteractionBudget = options.interactionBudgetMs ?? 0
          options.onInteractionStarted?.()
          options.onCancelled?.()
          return { status: 'cancelled' }
        },
      },
    })
    t.after(() => caps.dispose())

    // 推进 3s（Rust 侧到达 15s，JS 侧到达 3s）
    rustClock += 3_000
    jsClock += 3_000
    const res = await caps.dispatch({ method: 'system.captureRegion', payload: {} }, new AbortController().signal)
    assert.deepEqual(res, { status: 'cancelled' })
    // Electron 本端原本 hardWallDeadline = 210_000（剩 207s），被 Rust 的 195s 反钳制后 hardWallDeadline = 3_000 + 195_000 = 198_000
    // 因此 interactionBudget = min(165_000, 198_000 - 3_000 - 35_000) = 160_000ms！
    assert.equal(budget.hardWallDeadline, 198_000)
    assert.equal(observedInteractionBudget, 160_000)
  }

  // 场景 C（普通命令严格维持 30s 超时）
  {
    let clock = 0
    const fired = []
    const budget = new ExecutionBudget({ now: () => clock, onTimeout: r => fired.push(r) })
    t.after(() => budget.dispose())
    clock = 30_000
    assert.equal(budget.checkExpired(), true)
    assert.deepEqual(fired, ['normal-compute'])
  }
})
