import test from 'node:test'
import assert from 'node:assert/strict'
import { IdleQuitController, parseIdleGraceMs } from './idle-quit-controller.ts'

test('parseIdleGraceMs parses non-negative integers and defaults invalid values to 0', () => {
  assert.equal(parseIdleGraceMs(undefined), 0)
  assert.equal(parseIdleGraceMs(''), 0)
  assert.equal(parseIdleGraceMs('0'), 0)
  assert.equal(parseIdleGraceMs('-100'), 0)
  assert.equal(parseIdleGraceMs('abc'), 0)
  assert.equal(parseIdleGraceMs('30000'), 30_000)
  assert.equal(parseIdleGraceMs(' 1500.9 '), 1500)
})

test('IdleQuitController quits immediately when gracePeriodMs is 0', () => {
  let canQuit = false
  let quits = 0
  const controller = new IdleQuitController({
    gracePeriodMs: 0,
    canQuit: () => canQuit,
    onQuit: () => { quits++ },
  })

  assert.equal(controller.shouldQuitImmediately(), false)
  controller.evaluate()
  assert.equal(quits, 0)

  canQuit = true
  assert.equal(controller.shouldQuitImmediately(), true)
  controller.evaluate()
  assert.equal(quits, 1)
})

test('IdleQuitController delays quit during grace period and cancels when activity resumes', () => {
  let canQuit = true
  let quits = 0
  let scheduled = null

  const controller = new IdleQuitController({
    gracePeriodMs: 30_000,
    canQuit: () => canQuit,
    onQuit: () => { quits++ },
    setTimer: (callback, delayMs) => {
      scheduled = { callback, delayMs, cancelled: false }
      return scheduled
    },
    clearTimer: timer => {
      timer.cancelled = true
    },
  })

  assert.equal(controller.shouldQuitImmediately(), false)
  controller.evaluate()
  assert.equal(quits, 0)
  assert.ok(scheduled)
  assert.equal(scheduled.delayMs, 30_000)

  // 新活动到达：取消宽限期退出
  canQuit = false
  controller.evaluate()
  assert.equal(scheduled.cancelled, true)
  assert.equal(quits, 0)

  // 再次进入空闲并到达宽限期终点
  canQuit = true
  controller.evaluate()
  assert.equal(scheduled.cancelled, false)
  scheduled.callback()
  assert.equal(quits, 1)
})

test('IdleQuitController skips quit if state turns busy right before timer callback fires', () => {
  let canQuit = true
  let quits = 0
  let callback = null

  const controller = new IdleQuitController({
    gracePeriodMs: 10_000,
    canQuit: () => canQuit,
    onQuit: () => { quits++ },
    setTimer: cb => {
      callback = cb
      return {}
    },
    clearTimer: () => {},
  })

  controller.evaluate()
  canQuit = false
  callback?.()
  assert.equal(quits, 0)
})

test('IdleQuitController honors Schema A: grace=0 quits immediately on close while grace=180s stays idle during 45s warm pool TTL then waits 180s', () => {
  // 口径 1：grace = 0 时不入池，hasSurfaces 归零后立即退出
  let graceZeroSurfaces = 1
  let graceZeroQuits = 0
  const zeroController = new IdleQuitController({
    gracePeriodMs: parseIdleGraceMs(undefined),
    canQuit: () => graceZeroSurfaces === 0,
    onQuit: () => { graceZeroQuits++ },
  })
  zeroController.evaluate()
  assert.equal(graceZeroQuits, 0)
  graceZeroSurfaces = 0
  zeroController.evaluate()
  assert.equal(graceZeroQuits, 1)

  // 口径 2：grace = 180s 时 45s 暖池期因 hasSurfaces 为 true 不启动倒计时，到期毁窗后才计满 180s
  let hasWarmPoolSurface = true
  let timer = null
  let grace180Quits = 0
  const rustDefaultController = new IdleQuitController({
    gracePeriodMs: parseIdleGraceMs('180000'),
    canQuit: () => !hasWarmPoolSurface,
    onQuit: () => { grace180Quits++ },
    setTimer: (cb, delayMs) => {
      timer = { cb, delayMs, cleared: false }
      return timer
    },
    clearTimer: handle => { if (handle) handle.cleared = true },
  })

  // 45s 暖池内：hasSurfaces 为 true，不调度宽限定时器，不退出
  rustDefaultController.evaluate()
  assert.equal(timer, null)
  assert.equal(grace180Quits, 0)

  // 45s TTL 到期毁窗后：hasSurfaces 释放为 false，此时才进入 180s 倒计时
  hasWarmPoolSurface = false
  rustDefaultController.evaluate()
  assert.equal(timer?.delayMs, 180_000)
  assert.equal(grace180Quits, 0)
  timer.cb()
  assert.equal(grace180Quits, 1)
})
