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
