import assert from 'node:assert/strict'
import { test } from 'node:test'
import { mkdtemp, readFile, readdir, rm, writeFile, utimes } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { NativeRegionCapture, selectNativeRegion } from './native-region-capture.ts'

const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==', 'base64')

async function fixture(t, select) {
  const dir = await mkdtemp(join(tmpdir(), 'wt capture 屏幕 '))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const events = []
  const window = {
    isVisible: () => true, isFocused: () => true, isDestroyed: () => false,
    hide: () => events.push('hide'), show: () => events.push('show'), focus: () => events.push('focus'),
    showInactive: () => events.push('inactive')
  }
  const service = new NativeRegionCapture(dir, select)
  return { dir, service, events, window }
}

test('capture restores a hidden window and hands off only the temporary PNG', async t => {
  const f = await fixture(t, async () => {
    assert.deepEqual(f.events, ['hide'])
    return png
  })
  const result = await f.service.capture({ hideWindow: f.window })
  assert.equal(result.status, 'captured')
  assert.deepEqual([result.width, result.height],[1,1])
  assert.deepEqual(await readFile(result.filePath), png)
  assert.deepEqual(f.events, ['hide','show','focus'])
  await result.release()
  await result.release()
  assert.deepEqual(await readdir(f.dir), [])
})

test('concurrent requests fail and an aborted late response leaves no PNG', async t => {
  let resolve
  const pending = new Promise(r => { resolve = r })
  const f = await fixture(t, () => pending)
  const controller = new AbortController()
  const first = f.service.capture({ signal: controller.signal, hideWindow:f.window })
  await assert.rejects(f.service.capture({}), /BUSY/)
  controller.abort()
  resolve(png)
  assert.equal((await first).status,'cancelled')
  assert.deepEqual(await readdir(f.dir), [])
  assert.deepEqual(f.events, ['hide','show','focus'])
})

test('esc, native error and damaged output restore visibility without leaving files', async t => {
  for (const output of [null, Buffer.alloc(0), png.subarray(0, 31), new Error('native failed')]) {
    const f = await fixture(t, async () => {
      if (output instanceof Error) throw output
      return output
    })
    const result = f.service.capture({ hideWindow:f.window })
    if (output === null) assert.equal((await result).status,'cancelled')
    else await assert.rejects(result)
    assert.deepEqual(f.events, ['hide','show','focus'])
    assert.deepEqual(await readdir(f.dir), [])
  }
})

test('startup cleanup only removes stale captures owned by the service', async t => {
  const f = await fixture(t, async () => png)
  const old = await f.service.capture({})
  const fresh = await f.service.capture({})
  const unrelated = join(f.dir,'other.png')
  await writeFile(unrelated, png)
  for (const file of [old.filePath, unrelated]) await utimes(file, 1, 1)
  await f.service.sweep()
  await assert.rejects(readFile(old.filePath),{ code:'ENOENT' })
  assert.deepEqual(await readFile(fresh.filePath),png)
  assert.deepEqual(await readFile(unrelated),png)
  await fresh.release()
  await old.release()
})

test('selectNativeRegion parses V2 control frames strictly in order and triggers onSelectionConfirmed before PNG flush', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'wt-select-v2-'))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const fakeJs = join(dir, 'fake-native.mjs')
  await writeFile(fakeJs, `
    import { createInterface } from 'node:readline'
    const png = Buffer.from('${png.toString('base64')}', 'base64')
    const rl = createInterface({ input: process.stdin })
    rl.once('line', line => {
      if (!line.startsWith('WT_REGION_V2:')) process.exit(2)
      process.stderr.write('WT_REGION_EVT_V2:INTERACTION_STARTED\\n')
      process.stderr.write('WT_REGION_EVT_V2:INTERACTION_STARTED\\n')
      setTimeout(() => {
        process.stderr.write('WT_REGION_EVT_V2:SELECTION_CONFIRMED\\n')
        process.stderr.write('WT_REGION_EVT_V2:SELECTION_CONFIRMED\\n')
        setTimeout(() => {
          process.stdout.write(png)
          process.stderr.write('WT_REGION_EVT_V2:CAPTURE_COMPLETED\\n')
          process.exit(0)
        }, 40)
      }, 20)
    })
  `, 'utf8')

  const events = []
  let confirmedAt = 0
  const result = await selectNativeRegion(process.execPath, undefined, {
    args: [fakeJs],
    interactionBudgetMs: 120_000,
    onInteractionStarted: () => events.push('started'),
    onSelectionConfirmed: () => {
      confirmedAt = performance.now()
      events.push('confirmed')
    },
    onCancelled: () => events.push('cancelled'),
  })
  const completedAt = performance.now()
  assert.deepEqual(events, ['started', 'confirmed'])
  assert.ok(Buffer.isBuffer(result) && result.equals(png))
  assert.ok(completedAt - confirmedAt >= 25, 'onSelectionConfirmed should fire before PNG completes')
})

test('R1-02: V2 取消终态不可逆（取消后写入 PNG 必须拒收且 0 次确认）、缺帧/乱序/未知帧/编码失败均拒收、兼容分块粘包与旧协议边界', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'wt-r102-native-'))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const pngB64 = png.toString('base64')

  async function runFake(scriptBody, extraOpts = {}) {
    const file = join(dir, `fake-${Math.random().toString(36).slice(2)}.mjs`)
    await writeFile(file, `
      import { createInterface } from 'node:readline'
      const png = Buffer.from('${pngB64}', 'base64')
      const rl = createInterface({ input: process.stdin })
      rl.once('line', () => {
        ${scriptBody}
      })
    `, 'utf8')
    const events = []
    let result
    let error
    try {
      result = await selectNativeRegion(process.execPath, extraOpts.signal, {
        args: [file],
        interactionBudgetMs: 60_000,
        onInteractionStarted: () => events.push('started'),
        onSelectionConfirmed: () => events.push('confirmed'),
        onCancelled: () => events.push('cancelled'),
        ...extraOpts,
      })
    } catch (err) {
      error = err
    }
    return { events, result, error }
  }

  // 1. 核心故障注入：INTERACTION_STARTED -> CANCELLED，随后向 stdout 写合法 PNG 并 exit(0)
  {
    const out = await runFake(`
      process.stderr.write('WT_REGION_EVT_V2:INTERACTION_STARTED\\n')
      process.stderr.write('WT_REGION_EVT_V2:CANCELLED\\n')
      setTimeout(() => {
        process.stdout.write(png)
        process.exit(0)
      }, 15)
    `)
    assert.ok(out.error, '取消后又输出 PNG 必须抛出协议错误')
    assert.equal(out.error.message, 'CAPTURE_PROTOCOL_ERROR')
    assert.equal(out.events.includes('confirmed'), false, '取消后绝不得触发 onSelectionConfirmed')
    assert.deepEqual(out.events, ['started', 'cancelled'])
  }

  // 2. 启动前取消（idle -> CANCELLED，无 stdout，exit 0）属于合法取消
  {
    const out = await runFake(`
      process.stderr.write('WT_REGION_EVT_V2:CANCELLED\\n')
      process.exit(0)
    `)
    assert.equal(out.error, undefined)
    assert.equal(out.result, null)
    assert.deepEqual(out.events, ['cancelled'])
  }

  // 3. 损坏的 V2 缺帧（仅有 INTERACTION_STARTED + PNG + exit 0）不得自动降级为 V1 成功
  {
    const out = await runFake(`
      process.stderr.write('WT_REGION_EVT_V2:INTERACTION_STARTED\\n')
      process.stdout.write(png)
      process.exit(0)
    `)
    assert.ok(out.error)
    assert.equal(out.error.message, 'CAPTURE_PROTOCOL_ERROR')
    assert.equal(out.events.includes('confirmed'), false)
  }

  // 4. 缺 CAPTURE_COMPLETED 帧（STARTED -> CONFIRMED + PNG + exit 0）拒绝
  {
    const out = await runFake(`
      process.stderr.write('WT_REGION_EVT_V2:INTERACTION_STARTED\\n')
      process.stderr.write('WT_REGION_EVT_V2:SELECTION_CONFIRMED\\n')
      process.stdout.write(png)
      process.exit(0)
    `)
    assert.ok(out.error)
    assert.equal(out.error.message, 'CAPTURE_PROTOCOL_ERROR')
  }

  // 5. 乱序（idle 直接收到 SELECTION_CONFIRMED）与未知协议事件均拒绝
  {
    const outOrder = await runFake(`
      process.stderr.write('WT_REGION_EVT_V2:SELECTION_CONFIRMED\\n')
      process.stderr.write('WT_REGION_EVT_V2:CAPTURE_COMPLETED\\n')
      process.stdout.write(png)
      process.exit(0)
    `)
    assert.ok(outOrder.error)
    assert.equal(outOrder.error.message, 'CAPTURE_PROTOCOL_ERROR')
    assert.equal(outOrder.events.includes('confirmed'), false)

    const outUnknown = await runFake(`
      process.stderr.write('WT_REGION_EVT_V2:INTERACTION_STARTED\\n')
      process.stderr.write('WT_REGION_EVT_V2:UNKNOWN_FRAME\\n')
      process.exit(0)
    `)
    assert.ok(outUnknown.error)
    assert.equal(outUnknown.error.message, 'CAPTURE_PROTOCOL_ERROR')
  }

  // 6. 取消后再发 SELECTION_CONFIRMED + CAPTURE_COMPLETED 拒绝且不回调 confirmed
  {
    const out = await runFake(`
      process.stderr.write('WT_REGION_EVT_V2:INTERACTION_STARTED\\n')
      process.stderr.write('WT_REGION_EVT_V2:CANCELLED\\n')
      process.stderr.write('WT_REGION_EVT_V2:SELECTION_CONFIRMED\\n')
      process.stderr.write('WT_REGION_EVT_V2:CAPTURE_COMPLETED\\n')
      process.stdout.write(png)
      process.exit(0)
    `)
    assert.ok(out.error)
    assert.equal(out.error.message, 'CAPTURE_PROTOCOL_ERROR')
    assert.equal(out.events.includes('confirmed'), false)
  }

  // 7. 确认后编码失败（exit 1）拒绝为 CAPTURE_FAILED
  {
    const out = await runFake(`
      process.stderr.write('WT_REGION_EVT_V2:INTERACTION_STARTED\\n')
      process.stderr.write('WT_REGION_EVT_V2:SELECTION_CONFIRMED\\n')
      process.exit(1)
    `)
    assert.ok(out.error)
    assert.equal(out.error.message, 'CAPTURE_FAILED')
  }

  // 8. 分块拆字节 + 粘包 + 无尾换行 + stdout 先于 COMPLETED 到达：完整 V2 正常成功
  {
    const out = await runFake(`
      process.stderr.write('WT_REGION_EVT_V2:INTER')
      setTimeout(() => {
        process.stderr.write('ACTION_STARTED\\nWT_REGION_EVT_V2:SELECTION_CONFIRMED\\n')
        process.stdout.write(png.subarray(0, 20))
        setTimeout(() => {
          process.stdout.write(png.subarray(20))
          process.stderr.write('WT_REGION_EVT_V2:CAPTURE_COMPLETED')
          process.exit(0)
        }, 15)
      }, 15)
    `)
    assert.equal(out.error, undefined)
    assert.ok(Buffer.isBuffer(out.result) && out.result.equals(png))
    assert.deepEqual(out.events, ['started', 'confirmed'])
  }

  // 9. 旧 V1 兼容边界：完全无 V2 帧且明确空 stdout 退出 0 -> 取消(null)；显式允许 legacy V1 时合法 PNG 可返回
  {
    const outEmpty = await runFake(`process.exit(0)`)
    assert.equal(outEmpty.error, undefined)
    assert.equal(outEmpty.result, null)

    const outLegacy = await runFake(`
      process.stdout.write(png)
      process.exit(0)
    `, { allowLegacyV1: true })
    assert.equal(outLegacy.error, undefined)
    assert.ok(Buffer.isBuffer(outLegacy.result) && outLegacy.result.equals(png))
  }
})
