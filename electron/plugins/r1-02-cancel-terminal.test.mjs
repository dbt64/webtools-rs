import assert from 'node:assert/strict'
import test from 'node:test'
import { randomUUID } from 'node:crypto'
import { mkdtemp, rm, stat, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { WebHostCapabilities } from './web-host-capabilities.ts'
import { CaptureFollowUpGrantSlot } from './capture-follow-up-grant.ts'
import { CaptureResourceRegistry } from './capture-resource-registry.ts'
import { ExecutionBudget } from './execution-budget.ts'
import { runtimeV3Manifest, runtimeV3Package } from './fixtures.mjs'
import { validatePackageV3ForRuntime } from './package-validator.ts'
import { createWebFeatureAuthority } from './web-feature-authority.ts'

async function makeTempPng(dir, name = `region-${randomUUID()}.png`) {
  const filePath = join(dir, name)
  await writeFile(filePath, Buffer.from('89504e470d0a1a0a0000000d49484452', 'hex'))
  return filePath
}

async function createNodeAuthority(capabilities, { entryKind = 'node-command' } = {}) {
  const entry = entryKind === 'node-command'
    ? { kind: 'node-command', module: 'command.cjs' }
    : { kind: 'web-bundle', document: 'web/index.html' }
  const runtimeFiles = entryKind === 'node-command'
    ? [{ path: 'command.cjs', role: 'node-command', mediaType: 'text/javascript' }]
    : [
        { path: 'web/index.html', role: 'web', mediaType: 'text/html' },
        { path: 'preload.cjs', role: 'node-preload', mediaType: 'text/javascript' },
      ]
  const runtime = entryKind === 'node-command'
    ? { kind: 'node' }
    : { kind: 'node', preload: 'preload.cjs' }
  const feature = entryKind === 'node-command'
    ? { id: 'ocr-shot', title: 'OCR', entry, presentation: { type: 'command' }, requiredCapabilities: capabilities }
    : { id: 'ocr-main', title: 'OCR', entry, requiredCapabilities: capabilities }
  const manifest = runtimeV3Manifest({
    id: 'dev.webtools.ocr.r102',
    runtime,
    requestedCapabilities: capabilities,
    features: [feature],
    runtimeFiles,
  })
  const entries = entryKind === 'node-command'
    ? [{ name: 'command.cjs', data: 'module.exports=()=>{}' }]
    : [
        { name: 'web/index.html', data: '<!doctype html><html></html>' },
        { name: 'preload.cjs', data: 'module.exports={}' },
      ]
  const pkg = await validatePackageV3ForRuntime(runtimeV3Package(manifest, entries), '0.1.0')
  let revoked = false
  const listeners = new Set()
  const grants = new Set(capabilities)
  const authority = createWebFeatureAuthority(
    pkg.snapshot,
    feature.id,
    cap => !revoked && (cap === undefined || grants.has(cap)),
    listener => { listeners.add(listener); return () => listeners.delete(listener) },
  )
  return {
    authority,
    revoke() {
      revoked = true
      for (const fn of [...listeners]) fn()
    },
  }
}

test('R1-02 宿主能力层: 取消后底层返回 captured 必须拒收、0 签发、0 复制、0 跳转且临时 PNG 物理删除', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'wt-r102-caps-'))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const auth = await createNodeAuthority(['system.screen.capture', 'clipboard.write', 'plugin.navigation'])
  const resources = new CaptureResourceRegistry()
  const grantSlot = new CaptureFollowUpGrantSlot()
  const budget = new ExecutionBudget({ onTimeout: () => {} })
  t.after(() => budget.dispose())

  let gesture = true
  let clipboardCalls = 0
  let redirectCalls = 0
  let createdPath = ''

  const caps = new WebHostCapabilities({
    authority: auth.authority,
    store: {},
    isRuntimeCurrent: () => auth.authority.isCurrent(),
    captureResources: resources,
    executionBudget: budget,
    followUpGrantSlot: grantSlot,
    allowCaptureFollowUp: true,
    effects: {
      confirm: async () => true,
      hasForegroundGesture: () => { const ok = gesture; gesture = false; return ok },
      isAIConfigured: async () => false,
      completeAI: async () => ({ text: '', outputTokens: 0 }),
      clipboardWrite: () => { clipboardCalls++ },
      redirectFeature: async () => { redirectCalls++ },
      captureRegion: async (options) => {
        // 故障注入：先触发取消回调，随后返回 captured
        options.onInteractionStarted?.()
        options.onCancelled?.()
        const captureId = randomUUID()
        createdPath = await makeTempPng(dir, `region-${captureId}.png`)
        return {
          status: 'captured',
          captureId,
          filePath: createdPath,
          width: 320,
          height: 240,
          release: async () => { await rm(createdPath, { force: true }) },
        }
      },
    },
  })
  t.after(() => caps.dispose())

  const signal = new AbortController().signal
  await assert.rejects(
    caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal),
    err => err.code === 'INTERNAL_ERROR' || err.code === 'CANCELLED',
  )
  assert.equal(grantSlot.activeGrant, null, '取消后绝不得签发 CaptureFollowUpGrant')
  await assert.rejects(caps.dispatch({ method: 'clipboard.write', payload: { text: 'should-fail' } }, signal))
  await assert.rejects(caps.dispatch({ method: 'host.redirect', payload: { pluginId: 'dev.other.target', featureId: 'open' } }, signal))
  assert.equal(clipboardCalls, 0)
  assert.equal(redirectCalls, 0)
  await assert.rejects(stat(createdPath), { code: 'ENOENT' })
  assert.equal(resources.size, 0)
})

test('R2 超时取消向宿主报告 TIMEOUT，不能恢复普通预算或签发授权', async t => {
  let clock = 0
  const now = () => clock
  const { authority } = await createNodeAuthority(['system.screen.capture', 'clipboard.write'])
  const reasons = []
  const budget = new ExecutionBudget({ now, onTimeout: reason => reasons.push(reason) })
  t.after(() => budget.dispose())
  const grantSlot = new CaptureFollowUpGrantSlot()
  const caps = new WebHostCapabilities({
    authority, store: {}, isRuntimeCurrent: () => true, now,
    executionBudget: budget, followUpGrantSlot: grantSlot, allowCaptureFollowUp: true,
    effects: {
      hasForegroundGesture: () => true,
      captureRegion: async options => {
        options.onInteractionStarted()
        clock = 165_001
        options.onCancelled()
        return { status: 'cancelled' }
      },
    },
  })
  t.after(() => caps.dispose())
  await assert.rejects(caps.dispatch({ method: 'system.captureRegion', payload: {} }, new AbortController().signal),
    { code: 'TIMEOUT' })
  assert.deepEqual(reasons, ['interaction'])
  assert.equal(budget.getRemainingComputeMs(), 0)
  assert.equal(grantSlot.activeGrant, null)
})

test('R2 截图结果已就绪但尚未交付时取消，临时 PNG 必须且只能释放一次', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'wt-r2-handoff-'))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const { authority } = await createNodeAuthority(['system.screen.capture', 'clipboard.write'])
  const resources = new CaptureResourceRegistry()
  const grantSlot = new CaptureFollowUpGrantSlot()
  const budget = new ExecutionBudget({ onTimeout: () => {} })
  t.after(() => budget.dispose())
  const captureId = randomUUID()
  const filePath = await makeTempPng(dir, `region-${captureId}.png`)
  const ac = new AbortController()
  let releaseCalls = 0
  const caps = new WebHostCapabilities({
    authority, store: {}, isRuntimeCurrent: () => true, captureResources: resources,
    executionBudget: budget, followUpGrantSlot: grantSlot, allowCaptureFollowUp: true,
    effects: {
      hasForegroundGesture: () => true,
      captureRegion: async options => {
        options.onInteractionStarted()
        options.onSelectionConfirmed()
        return {
          status: 'captured', captureId, filePath, width: 1, height: 1,
          release: async () => { releaseCalls++; await rm(filePath) },
        }
      },
    },
  })
  t.after(() => caps.dispose())

  const pending = caps.dispatch({ method: 'system.captureRegion', payload: {} }, ac.signal)
  // 同一轮内取消，先于已兑现 Promise 的交付回调。
  ac.abort()
  await assert.rejects(pending, { code: 'CANCELLED' })
  await resources.releaseAll()
  assert.equal(grantSlot.activeGrant, null)
  assert.equal(releaseCalls, 1)
  await assert.rejects(stat(filePath), { code: 'ENOENT' })
  assert.equal(resources.size, 0)
})

test('R1-02 宿主能力层: abortable 先取消/撤权后底层迟到返回 captured，必须自动清理临时 PNG 且不签发授权', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'wt-r102-late-'))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const auth = await createNodeAuthority(['system.screen.capture', 'clipboard.write'])
  const resources = new CaptureResourceRegistry()
  const grantSlot = new CaptureFollowUpGrantSlot()
  const budget = new ExecutionBudget({ onTimeout: () => {} })
  t.after(() => budget.dispose())

  let resolveLate
  let createdPath = ''
  const caps = new WebHostCapabilities({
    authority: auth.authority,
    store: {},
    isRuntimeCurrent: () => auth.authority.isCurrent(),
    captureResources: resources,
    executionBudget: budget,
    followUpGrantSlot: grantSlot,
    allowCaptureFollowUp: true,
    effects: {
      confirm: async () => true,
      hasForegroundGesture: () => true,
      isAIConfigured: async () => false,
      completeAI: async () => ({ text: '', outputTokens: 0 }),
      clipboardWrite: () => {},
      captureRegion: async (options) => {
        options.onInteractionStarted?.()
        return await new Promise(resolve => {
          resolveLate = async () => {
            const captureId = randomUUID()
            createdPath = await makeTempPng(dir, `region-${captureId}.png`)
            resolve({
              status: 'captured',
              captureId,
              filePath: createdPath,
              width: 200,
              height: 150,
              release: async () => { await rm(createdPath, { force: true }) },
            })
          }
        })
      },
    },
  })
  t.after(() => caps.dispose())

  const ac = new AbortController()
  const pending = caps.dispatch({ method: 'system.captureRegion', payload: {} }, ac.signal)
  await new Promise(resolve => setImmediate(resolve))
  // 先撤权 + abort，让 abortable 立即结束
  auth.revoke()
  ac.abort()
  await assert.rejects(pending, err => err.code === 'CANCELLED' || err.code === 'STALE_RUNTIME')

  // 随后底层 Promise 迟到 resolve 为 captured
  await resolveLate()
  await new Promise(resolve => setTimeout(resolve, 25))
  assert.equal(grantSlot.activeGrant, null)
  await assert.rejects(stat(createdPath), { code: 'ENOENT' })
  assert.equal(resources.size, 0)
})

test('R1-02 宿主能力层: 生产 Node Command 缺失确认帧不得凭空分配 25s 续命；Web 主窗正常截图与取消可用', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'wt-r102-noconfirm-'))
  t.after(() => rm(dir, { recursive: true, force: true }))

  // 1. Node Command 有 executionBudget + allowCaptureFollowUp，但底层没有触发 onSelectionConfirmed 就返回 captured
  {
    const auth = await createNodeAuthority(['system.screen.capture', 'clipboard.write'])
    const resources = new CaptureResourceRegistry()
    const grantSlot = new CaptureFollowUpGrantSlot()
    const budget = new ExecutionBudget({ onTimeout: () => {} })
    t.after(() => budget.dispose())
    let createdPath = ''
    let clipboardCalls = 0
    const caps = new WebHostCapabilities({
      authority: auth.authority,
      store: {},
      isRuntimeCurrent: () => auth.authority.isCurrent(),
      captureResources: resources,
      executionBudget: budget,
      followUpGrantSlot: grantSlot,
      allowCaptureFollowUp: true,
      effects: {
        confirm: async () => true,
        hasForegroundGesture: () => true,
        isAIConfigured: async () => false,
        completeAI: async () => ({ text: '', outputTokens: 0 }),
        clipboardWrite: () => { clipboardCalls++ },
        captureRegion: async (options) => {
          options.onInteractionStarted?.()
          // 故意不调用 options.onSelectionConfirmed()
          const captureId = randomUUID()
          createdPath = await makeTempPng(dir, `region-${captureId}.png`)
          return {
            status: 'captured',
            captureId,
            filePath: createdPath,
            width: 100,
            height: 100,
            release: async () => { await rm(createdPath, { force: true }) },
          }
        },
      },
    })
    t.after(() => caps.dispose())
    await assert.rejects(
      caps.dispatch({ method: 'system.captureRegion', payload: {} }, new AbortController().signal),
      err => err.code === 'INTERNAL_ERROR',
    )
    assert.equal(grantSlot.activeGrant, null)
    assert.equal(clipboardCalls, 0)
    await assert.rejects(stat(createdPath), { code: 'ENOENT' })
    assert.equal(resources.size, 0)
  }

  // 2. Web 主窗（无 executionBudget，无 followUp）正常截图和取消均保持可用
  {
    const auth = await createNodeAuthority(['system.screen.capture'], { entryKind: 'web-bundle' })
    const resources = new CaptureResourceRegistry()
    let clock = 1000
    let cancelNext = false
    const caps = new WebHostCapabilities({
      authority: auth.authority,
      store: {},
      isRuntimeCurrent: () => auth.authority.isCurrent(),
      captureResources: resources,
      now: () => clock,
      effects: {
        confirm: async () => true,
        hasForegroundGesture: () => true,
        isAIConfigured: async () => false,
        completeAI: async () => ({ text: '', outputTokens: 0 }),
        clipboardWrite: () => {},
        captureRegion: async (options) => {
          options.onInteractionStarted?.()
          if (cancelNext) {
            options.onCancelled?.()
            return { status: 'cancelled' }
          }
          options.onSelectionConfirmed?.()
          const captureId = randomUUID()
          const filePath = await makeTempPng(dir, `region-${captureId}.png`)
          return {
            status: 'captured',
            captureId,
            filePath,
            width: 160,
            height: 90,
            release: async () => { await rm(filePath, { force: true }) },
          }
        },
      },
    })
    t.after(() => caps.dispose())
    const signal = new AbortController().signal
    const ok = await caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal)
    assert.equal(ok.status, 'captured')
    await caps.dispatch({ method: 'system.releaseCapture', payload: { captureId: ok.captureId } }, signal)
    await assert.rejects(stat(ok.filePath), { code: 'ENOENT' })
    clock += 200
    cancelNext = true
    const cancelled = await caps.dispatch({ method: 'system.captureRegion', payload: {} }, signal)
    assert.deepEqual(cancelled, { status: 'cancelled' })
  }
})
