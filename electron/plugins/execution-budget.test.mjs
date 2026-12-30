import assert from 'node:assert/strict'
import test from 'node:test'
import { EXECUTION_BUDGET_LIMITS, ExecutionBudget } from './execution-budget.ts'

test('ExecutionBudget: 普通命令严格受 30s 原始限制，未进截图绝不放宽', () => {
  let clock = 0
  const reasons = []
  const budget = new ExecutionBudget({
    normalBudgetMs: 30_000,
    now: () => clock,
    onTimeout: reason => reasons.push(reason),
  })
  try {
    assert.equal(budget.hardWallDeadline, 210_000)
    assert.equal(budget.getRemainingComputeMs(), 30_000)
    clock = 12_000
    assert.equal(budget.getRemainingComputeMs(), 18_000)
  } finally {
    budget.dispose()
  }
  assert.deepEqual(reasons, [])
})

test('ExecutionBudget: 截图交互超过 30s 后确认选区，获得严格受 210s 硬上限与 6s 清理预留约束的 25s 后置计算预算', () => {
  let clock = 1_000
  const reasons = []
  const budget = new ExecutionBudget({
    now: () => clock,
    onTimeout: reason => reasons.push(reason),
  })
  try {
    // 2s 时进入截图交互 -> interactionBudget = min(165_000, (211_000 - 3_000) - 35_000) = 165_000
    clock = 3_000
    const lease = budget.beginInteractiveCapture()
    assert.ok(lease)
    assert.equal(lease.interactionBudgetMs, 165_000)
    assert.equal(budget.isInteractiveCaptureActive, true)

    // 同一调用禁止重入第二次截图暂停延长预算
    assert.equal(budget.beginInteractiveCapture(), null)

    // 用户框选了 45 秒（远超原有 30s 限制）后松开确认选区
    clock = 48_000
    const confirmed = lease.confirmSelection()
    assert.equal(confirmed.interactiveMs, 45_000)
    assert.equal(confirmed.postCaptureDeadline, 48_000 + 25_000)
    assert.equal(confirmed.remainingComputeMs, 25_000)
    assert.equal(budget.isInteractiveCaptureActive, false)
    assert.equal(budget.postCaptureDeadline, 73_000)
    assert.deepEqual(reasons, [])
  } finally {
    budget.dispose()
  }
})

test('ExecutionBudget: 临近 210s 硬墙钟上限时，合法交互期内确认的后置预算被严格裁剪至 hardWallDeadline - 6_000', () => {
  // 注（R1-03 修正说明）：旧版在 interactionDeadline=175s 后于 192s 确认，实际属于交互过期后的迟到确认；
  // 现将“过期迟到确认必须拒绝”与“合法交互期内临近硬截止触发 hardWall - 6s 裁剪”拆分为独立断言。
  let clock = 0
  const reasons = []
  const budget = new ExecutionBudget({
    hardWallBudgetMs: 210_000,
    maxInteractionBudgetMs: 165_000,
    postCaptureReserveMs: 18_000,
    postCaptureComputeBudgetMs: 25_000,
    finalCleanupReserveMs: 6_000,
    now: () => clock,
    onTimeout: reason => reasons.push(reason),
  })
  try {
    // 27s 进入截图 -> interactionBudget = min(165_000, 210_000 - 27_000 - 18_000) = 165_000，interactionDeadline = 192_000
    clock = 27_000
    const lease = budget.beginInteractiveCapture()
    assert.ok(lease)
    assert.equal(lease.interactionBudgetMs, 165_000)

    // 在合法交互截止前（191s < 192s）确认 -> confirmedAt + 25s = 216s，被裁剪为 hardWall(210s) - cleanup(6s) = 204s（剩余 13s）
    clock = 191_000
    const confirmed = lease.confirmSelection()
    assert.ok(confirmed)
    assert.equal(confirmed.postCaptureDeadline, 204_000)
    assert.equal(confirmed.remainingComputeMs, 13_000)
    assert.deepEqual(reasons, [])
  } finally {
    budget.dispose()
  }
})

test('R1-03 ExecutionBudget: 定时器尚未触发时，普通预算过期+1ms拒绝新交互租约，交互过期+1ms迟到确认拒绝且不分配新后置预算', () => {
  // 1. 普通预算结束后 +1ms（clock = 30_001，定时器尚未回调）-> 主动判定过期，拒绝取得交互租约
  {
    let clock = 0
    const reasons = []
    const budget = new ExecutionBudget({
      normalBudgetMs: 30_000,
      now: () => clock,
      onTimeout: reason => reasons.push(reason),
    })
    try {
      clock = 30_001
      assert.equal(budget.beginInteractiveCapture(), null)
      assert.equal(budget.isTimedOut, true)
      assert.equal(budget.getRemainingComputeMs(), 0)
      assert.deepEqual(reasons, ['normal-compute'])
    } finally {
      budget.dispose()
    }
  }

  // 2. 交互护栏过期后 +1ms（定时器尚未回调）-> 迟到 confirmSelection 必须拒绝，不分配新后置预算
  {
    let clock = 0
    const reasons = []
    const budget = new ExecutionBudget({
      now: () => clock,
      onTimeout: reason => reasons.push(reason),
    })
    try {
      clock = 20_000 // interactionBudget = min(165_000, 210_000 - 20_000 - 35_000) = 155_000, interactionDeadline = 175_000
      const lease = budget.beginInteractiveCapture()
      assert.ok(lease)
      assert.equal(lease.interactionDeadline, 175_000)
      // 推进至交互过期后 +1ms（175_001），定时器尚未回调
      clock = 175_001
      const confirmed = lease.confirmSelection()
      assert.equal(confirmed, null, '交互过期后的迟到确认不得换取新的后置预算')
      assert.equal(budget.isTimedOut, true)
      assert.equal(budget.postCaptureDeadline, null)
      assert.equal(budget.getRemainingComputeMs(), 0)
      assert.deepEqual(reasons, ['interaction'])
    } finally {
      budget.dispose()
    }
  }

  // 3. 交互前准备阶段（prepareInteractiveCapture）不暂停普通计算计时；原生 INTERACTION_STARTED 后才暂停普通计算并起算 interactiveMs
  {
    let clock = 0
    const reasons = []
    const budget = new ExecutionBudget({
      normalBudgetMs: 30_000,
      now: () => clock,
      onTimeout: reason => reasons.push(reason),
    })
    try {
      // 5s 时进入准备/延期协商，普通计时继续推进
      clock = 5_000
      const prepBudget = budget.getPlannedInteractionBudgetMs()
      assert.equal(prepBudget, 165_000)
      // 协商/拉起原生遮罩耗时 3s（到达 8s）
      clock = 8_000
      assert.equal(budget.getRemainingComputeMs(), 22_000)
      // 原生 INTERACTION_STARTED 帧到达 -> 此时才暂停普通计算并起算 interactiveMs
      const lease = budget.beginInteractiveCapture()
      assert.ok(lease)
      assert.equal(lease.interactionBudgetMs, 165_000)
      // 用户框选 10s 后确认（18s）
      clock = 18_000
      const confirmed = lease.confirmSelection()
      assert.ok(confirmed)
      assert.equal(confirmed.interactiveMs, 10_000)
      assert.deepEqual(reasons, [])
    } finally {
      budget.dispose()
    }
  }
})

test('ExecutionBudget: 剩余总预算减去 35s 预留不足时拒绝新截图，取消截图恢复原剩余计算时间绝不延长', () => {
  let clock = 0
  const budget = new ExecutionBudget({
    now: () => clock,
    onTimeout: () => {},
  })
  try {
    clock = 176_000 // hardWall - now - 35_000 = -1_000 <= 0
    assert.equal(budget.beginInteractiveCapture(), null)
  } finally {
    budget.dispose()
  }

  let clock2 = 0
  const budget2 = new ExecutionBudget({
    now: () => clock2,
    onTimeout: () => {},
  })
  try {
    clock2 = 10_000 // 剩余普通预算 20s
    const lease = budget2.beginInteractiveCapture()
    assert.ok(lease)
    clock2 = 55_000 // 用户停留 45s 后按 Esc 取消
    const cancelled = lease.cancelOrFail()
    assert.equal(cancelled.interactiveMs, 45_000)
    assert.equal(cancelled.remainingComputeMs, 20_000)
    assert.equal(EXECUTION_BUDGET_LIMITS.finalCleanupReserveMs, 6_000)
  } finally {
    budget2.dispose()
  }
})

test('R2 交互取消只在截止前恢复原预算，到期或迟到均只触发一次超时', () => {
  for (const [at, reason] of [[164_999, null], [165_000, 'interaction'], [165_001, 'interaction'], [210_000, 'hard-wall']]) {
    let clock = 0
    const reasons = []
    const budget = new ExecutionBudget({ now: () => clock, onTimeout: r => reasons.push(r) })
    try {
      const lease = budget.beginInteractiveCapture()
      assert.ok(lease)
      clock = at
      const result = lease.cancelOrFail()
      assert.equal(result.remainingComputeMs, reason ? 0 : 30_000, `cancel at ${at} ms`)
      assert.equal(result.interactiveMs, at)
      assert.equal(lease.cancelOrFail().remainingComputeMs, result.remainingComputeMs)
      assert.equal(lease.confirmSelection(), null)
      assert.equal(budget.isTimedOut, reason !== null)
      assert.deepEqual(reasons, reason ? [reason] : [])
    } finally {
      budget.dispose()
    }
  }
})

test('ExecutionBudget: 真实定时器触发普通超时与交互超时回调', async () => {
  const fired = []
  const b1 = new ExecutionBudget({
    normalBudgetMs: 30,
    hardWallBudgetMs: 500,
    onTimeout: reason => fired.push(reason),
  })
  await new Promise(r => setTimeout(r, 70))
  b1.dispose()
  assert.deepEqual(fired, ['normal-compute'])

  const fired2 = []
  const b2 = new ExecutionBudget({
    normalBudgetMs: 40,
    hardWallBudgetMs: 500,
    maxInteractionBudgetMs: 60,
    postCaptureReserveMs: 50,
    postCaptureComputeBudgetMs: 50,
    finalCleanupReserveMs: 10,
    onTimeout: reason => fired2.push(reason),
  })
  const lease = b2.beginInteractiveCapture()
  assert.ok(lease)
  // 超过 40ms 普通计算预算但未超 60ms 交互预算时不应触发超时
  await new Promise(r => setTimeout(r, 45))
  assert.deepEqual(fired2, [])
  // 超过 60ms 交互预算后应触发 interaction 超时
  await new Promise(r => setTimeout(r, 40))
  b2.dispose()
  assert.deepEqual(fired2, ['interaction'])
})
