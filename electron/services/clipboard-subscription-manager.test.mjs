import assert from 'node:assert/strict'
import test from 'node:test'
import { ClipboardSubscriptionManager } from './clipboard-subscription-manager.ts'

function deferred() {
  let resolve
  let reject
  const promise = new Promise((res, rej) => { resolve = res; reject = rej })
  return { promise, resolve, reject }
}

test('concurrent initial subscribers share one native sync and both roll back on failure (I1/I2/I3)', async () => {
  const calls = []
  const gate = deferred()
  let shouldFail = true
  const mgr = new ClipboardSubscriptionManager(async enabled => {
    calls.push(enabled)
    if (enabled && shouldFail) {
      await gate.promise
      throw new Error('pipe unavailable')
    }
  })

  const subA = mgr.subscribe(1, () => {})
  const subB = mgr.subscribe(2, () => {})
  await new Promise(resolve => setImmediate(resolve))
  assert.deepEqual(calls, [true], '并发两次首订只应触发一次原生同步')

  gate.resolve()
  await assert.rejects(subA, /pipe unavailable/)
  await assert.rejects(subB, /pipe unavailable/)

  // I1/I2/I3：失败后 Map 必须清空且原生保持未订阅
  assert.equal(mgr.size, 0)
  assert.equal(mgr.isNativeSubscribed, false)

  // 后续恢复重试应正常成功
  shouldFail = false
  await mgr.subscribe(3, () => {})
  assert.equal(mgr.size, 1)
  assert.equal(mgr.isNativeSubscribed, true)
  assert.deepEqual(calls, [true, true])

  await mgr.unsubscribe(3)
  assert.equal(mgr.size, 0)
  assert.equal(mgr.isNativeSubscribed, false)
  assert.deepEqual(calls, [true, true, false])
})

test('unsubscribe during in-flight initial subscribe compensates with native unsubscribe (I2)', async () => {
  const calls = []
  const gate = deferred()
  const mgr = new ClipboardSubscriptionManager(async enabled => {
    calls.push(enabled)
    if (enabled) await gate.promise
  })

  const subA = mgr.subscribe(10, () => {})
  // 待底层 sync(true) 实际发出并挂起后再发起退订，验证落定后自动补偿退订
  await new Promise(resolve => setImmediate(resolve))
  assert.deepEqual(calls, [true])
  const unsubA = mgr.unsubscribe(10)
  gate.resolve()
  await subA
  await unsubA

  assert.equal(mgr.size, 0)
  assert.equal(mgr.isNativeSubscribed, false)
  assert.deepEqual(calls, [true, false])
})

test('resubscribeAfterReconnect retries and marks degraded on failure until recovered', async () => {
  const calls = []
  let failNext = 0
  const mgr = new ClipboardSubscriptionManager(async enabled => {
    calls.push(enabled)
    if (enabled && failNext > 0) {
      failNext--
      throw new Error('transient reconnect error')
    }
  })

  await mgr.subscribe(1, () => {})
  assert.equal(mgr.isNativeSubscribed, true)

  // 模拟重连两次均失败 -> 标记 degraded
  failNext = 2
  const ok1 = await mgr.resubscribeAfterReconnect(2)
  assert.equal(ok1, false)
  assert.equal(mgr.isDegraded, true)
  assert.equal(mgr.isNativeSubscribed, false)
  assert.equal(mgr.size, 1)

  // 新订阅到达时因处于 degraded，会强制重新向原生发起订阅并清除降级标记
  await mgr.subscribe(2, () => {})
  assert.equal(mgr.isDegraded, false)
  assert.equal(mgr.isNativeSubscribed, true)
  assert.equal(mgr.size, 2)
})
