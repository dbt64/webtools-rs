import assert from 'node:assert/strict'
import test from 'node:test'
import {
  CaptureFollowUpGrant,
  CaptureFollowUpGrantSlot,
  isPreDispatchRedirectRejection,
  markPreDispatchRedirectRejection,
} from './capture-follow-up-grant.ts'

const BASE_BINDING = {
  pluginId: 'dev.webtools.ocr',
  featureId: 'ocr-screenshot-copy',
  runtimeGeneration: 7,
  captureId: '12345678-1234-4123-8123-123456789abc',
  invocationId: 'inv-001',
}

test('CaptureFollowUpGrant: 剪贴板写入原子消费一次，二次复制与并发复制仅允许一次生效', () => {
  let clock = 1000
  const grant = new CaptureFollowUpGrant(BASE_BINDING, 26_000, () => clock)

  assert.equal(grant.snapshot().state, 'GrantActive')
  const first = grant.tryConsumeClipboard(BASE_BINDING)
  const second = grant.tryConsumeClipboard(BASE_BINDING)
  assert.equal(first, true)
  assert.equal(second, false)
  assert.equal(grant.snapshot().state, 'Consumed')
})

test('CaptureFollowUpGrant: 导航成功后进入 Consumed，禁止再写剪贴板；导航中禁止并发复制', () => {
  const grant = new CaptureFollowUpGrant(BASE_BINDING, 26_000, () => 1000)

  const attempt = grant.tryBeginRedirect(BASE_BINDING)
  assert.ok(attempt)
  assert.equal(grant.snapshot().state, 'TryingRedirect')

  // 导航进行中禁止并发复制或二次导航
  assert.equal(grant.tryConsumeClipboard(BASE_BINDING), false)
  assert.equal(grant.tryBeginRedirect(BASE_BINDING), null)

  attempt.commitSuccess()
  assert.equal(grant.snapshot().state, 'Consumed')
  assert.equal(grant.tryConsumeClipboard(BASE_BINDING), false)
})

test('CaptureFollowUpGrant: 导航明确前置业务拒绝后允许一次剪贴板兜底，不确定结果则永久撤销禁止兜底', () => {
  // 分支 1：宿主确认前置业务拒绝 -> FallbackClipboardOnly -> 允许复制 1 次 -> Consumed
  const grantA = new CaptureFollowUpGrant(BASE_BINDING, 26_000, () => 1000)
  const attemptA = grantA.tryBeginRedirect(BASE_BINDING)
  assert.ok(attemptA)
  attemptA.commitExplicitPreDispatchRejection()
  assert.equal(grantA.snapshot().state, 'FallbackClipboardOnly')
  assert.equal(grantA.tryBeginRedirect(BASE_BINDING), null)
  assert.equal(grantA.tryConsumeClipboard(BASE_BINDING), true)
  assert.equal(grantA.tryConsumeClipboard(BASE_BINDING), false)
  assert.equal(grantA.snapshot().state, 'Consumed')

  // 分支 2：导航结果不确定 -> Revoked -> 禁止自动复制兜底
  const grantB = new CaptureFollowUpGrant(BASE_BINDING, 26_000, () => 1000)
  const attemptB = grantB.tryBeginRedirect(BASE_BINDING)
  assert.ok(attemptB)
  attemptB.commitUncertainOrFailure()
  assert.equal(grantB.snapshot().state, 'Revoked')
  assert.equal(grantB.tryConsumeClipboard(BASE_BINDING), false)
})

test('CaptureFollowUpGrant: 过期、撤权（含 TryingRedirect 中撤权）、跨插件/跨 Feature/跨 Generation/跨调用复用全部拒绝', () => {
  let clock = 1000
  const grant = new CaptureFollowUpGrant(BASE_BINDING, 5000, () => clock)

  // 跨插件 / 跨 Feature / 跨 Generation / 跨 invocationId / 跨 captureId 全部拒绝
  assert.equal(grant.tryConsumeClipboard({ ...BASE_BINDING, pluginId: 'dev.other.plugin' }), false)
  assert.equal(grant.tryConsumeClipboard({ ...BASE_BINDING, featureId: 'other-feature' }), false)
  assert.equal(grant.tryConsumeClipboard({ ...BASE_BINDING, runtimeGeneration: 8 }), false)
  assert.equal(grant.tryConsumeClipboard({ ...BASE_BINDING, invocationId: 'inv-002' }), false)
  assert.equal(grant.tryConsumeClipboard({ ...BASE_BINDING, captureId: 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa' }), false)

  // 过期后立即拒绝
  clock = 5000
  assert.equal(grant.tryConsumeClipboard(BASE_BINDING), false)
  assert.equal(grant.snapshot().state, 'Revoked')

  // TryingRedirect 期间发生撤权，后续即使回调前置拒绝也不可恢复为 FallbackClipboardOnly
  const slot = new CaptureFollowUpGrantSlot()
  const active = slot.issue(BASE_BINDING, 20_000, () => 1000)
  const attempt = slot.tryBeginRedirect(BASE_BINDING)
  assert.ok(attempt)
  slot.revoke()
  attempt.commitExplicitPreDispatchRejection()
  assert.equal(active.snapshot().state, 'Revoked')
  assert.equal(slot.tryConsumeClipboard(BASE_BINDING), false)
})

test('CaptureFollowUpGrant: 宿主前置拒绝标记使用不可伪造内部 Symbol，普通对象/字符串不可冒充', () => {
  const realErr = markPreDispatchRedirectRejection(Object.assign(new Error('disabled'), { code: 'NOT_AVAILABLE' }))
  assert.equal(isPreDispatchRedirectRejection(realErr), true)

  const forged = Object.assign(new Error('disabled'), { code: 'NOT_AVAILABLE', preDispatchRedirectRejection: true })
  assert.equal(isPreDispatchRedirectRejection(forged), false)
  assert.equal(isPreDispatchRedirectRejection('NOT_AVAILABLE'), false)
  assert.equal(isPreDispatchRedirectRejection(null), false)
})
