import assert from 'node:assert/strict'
import test from 'node:test'
import { mkdtemp, rm, stat, unlink, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { CaptureResourceRegistry } from './capture-resource-registry.ts'

async function makeRealCaptureFile(dir, name) {
  const filePath = join(dir, name)
  await writeFile(filePath, Buffer.from('89504e470d0a1a0a0000000d49484452', 'hex'))
  return filePath
}

test('CaptureResourceRegistry: 按调用者四元组严格隔离归属、支持幂等释放及按调用/运行时/插件兜底清理', async () => {
  const registry = new CaptureResourceRegistry()
  const releasedIds = []

  const ownerA = { pluginId: 'dev.webtools.ocr', featureId: 'ocr', runtimeGeneration: 1, invocationId: 'inv-1' }
  const ownerB = { pluginId: 'dev.other.plugin', featureId: 'ocr', runtimeGeneration: 1, invocationId: 'inv-2' }

  registry.register({
    ...ownerA,
    captureId: '11111111-1111-4111-8111-111111111111',
    filePath: 'C:\\temp\\region-1.png',
    release: async () => { releasedIds.push('1') },
  })
  registry.register({
    ...ownerB,
    captureId: '22222222-2222-4222-8222-222222222222',
    filePath: 'C:\\temp\\region-2.png',
    release: async () => { releasedIds.push('2') },
  })

  // 跨插件尝试释放他人截图 -> forbidden，不删除他人文件
  assert.equal(await registry.releaseOwned('11111111-1111-4111-8111-111111111111', ownerB), 'forbidden')
  assert.equal(registry.hasOwned('11111111-1111-4111-8111-111111111111', ownerA), true)

  // 正确归属方释放 + 重复释放幂等
  assert.equal(await registry.releaseOwned('11111111-1111-4111-8111-111111111111', ownerA), 'released')
  assert.equal(await registry.releaseOwned('11111111-1111-4111-8111-111111111111', ownerA), 'already-released')
  assert.deepEqual(releasedIds, ['1'])

  // 按调用/插件兜底清理仅清理目标插件，不误删无关资源
  const summary = await registry.releaseForInvocation('inv-2')
  assert.equal(typeof summary === 'number' ? summary : summary.released, 1)
  assert.deepEqual(releasedIds, ['1', '2'])
  assert.equal(registry.size, 0)
})

test('R1-04: 临时 PNG 首次 EBUSY 失败退避重试成功、持续失败保留清理责任直至恢复、ENOENT 视为已删、并发共享单次删除', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'wt-r104-'))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const ownerA = { pluginId: 'dev.webtools.ocr', featureId: 'ocr-copy', runtimeGeneration: 1, invocationId: 'inv-a' }
  const ownerOther = { pluginId: 'dev.other.plugin', featureId: 'ocr-copy', runtimeGeneration: 1, invocationId: 'inv-other' }

  // 1. 首次抛 EBUSY、第二次成功：退避重试后真实文件被删且注册表归零
  {
    const file1 = await makeRealCaptureFile(dir, 'region-retry-once.png')
    const registry = new CaptureResourceRegistry({ retryDelaysMs: [1, 1], sleep: async () => {} })
    let attempts = 0
    registry.register({
      ...ownerA,
      captureId: 'cap-retry-once',
      filePath: file1,
      release: async () => {
        attempts++
        if (attempts === 1) throw Object.assign(new Error('busy'), { code: 'EBUSY' })
        await unlink(file1)
      },
    })
    const outcome = await registry.releaseOwned('cap-retry-once', ownerA)
    assert.equal(outcome, 'released')
    assert.equal(attempts, 2)
    assert.equal(registry.size, 0)
    await assert.rejects(stat(file1), { code: 'ENOENT' })
  }

  // 2. 持续 EBUSY 耗尽首次尝试：不可报 released，调用方失去访问权，文件与待清理记录均保留；恢复后 releaseAll 清理成功
  {
    const file2 = await makeRealCaptureFile(dir, 'region-recover.png')
    const diagnostics = []
    const registry = new CaptureResourceRegistry({
      retryDelaysMs: [1],
      sleep: async () => {},
      onCleanupDiagnostic: info => diagnostics.push(info),
    })
    let locked = true
    let attempts = 0
    registry.register({
      ...ownerA,
      captureId: 'cap-recover',
      filePath: file2,
      release: async () => {
        attempts++
        if (locked) throw Object.assign(new Error('locked by scanner'), { code: 'EBUSY' })
        await unlink(file2)
      },
    })
    const first = await registry.releaseOwned('cap-recover', ownerA)
    assert.equal(first, 'failed')
    assert.equal(attempts, 2) // 首次 + 1 次退避重试
    // 调用方必须已失去访问权，且跨身份仍返回 forbidden
    assert.equal(registry.hasOwned('cap-recover', ownerA), false)
    assert.equal(await registry.releaseOwned('cap-recover', ownerOther), 'forbidden')
    // 真实文件尚在，注册表保留待清理记录（绝不归零）
    await stat(file2)
    assert.equal(registry.size, 1)
    assert.equal(registry.pendingCount, 1)
    assert.ok(diagnostics.length >= 1)
    // 脱敏诊断不得包含真实文件路径
    assert.equal(JSON.stringify(diagnostics).includes(file2), false)

    // 锁释放后，宿主退出兜底 releaseAll 再次尝试并成功物理删除
    locked = false
    const summary = await registry.releaseAll()
    assert.equal(summary.attempted, 1)
    assert.equal(summary.released, 1)
    assert.equal(summary.pending, 0)
    assert.equal(attempts, 3)
    assert.equal(registry.size, 0)
    await assert.rejects(stat(file2), { code: 'ENOENT' })
  }

  // 3. 永久失败（始终 EPERM）保留待清理记录并记录脱敏诊断，不声称已释放
  {
    const file3 = await makeRealCaptureFile(dir, 'region-perm-fail.png')
    const registry = new CaptureResourceRegistry({ retryDelaysMs: [1], sleep: async () => {} })
    registry.register({
      ...ownerA,
      captureId: 'cap-perm',
      filePath: file3,
      release: async () => { throw Object.assign(new Error('access denied'), { code: 'EPERM' }) },
    })
    const summary = await registry.releaseForInvocation(ownerA.invocationId)
    assert.equal(summary.attempted, 1)
    assert.equal(summary.released, 0)
    assert.equal(summary.pending, 1)
    assert.equal(registry.size, 1)
    await stat(file3)
    const pendingList = registry.listPending()
    assert.equal(pendingList.length, 1)
    assert.equal(pendingList[0].captureId, 'cap-perm')
    assert.equal(pendingList[0].lastErrorCode, 'EPERM')
    assert.equal('filePath' in pendingList[0], false)
  }

  // 4. ENOENT 视为物理文件已删除，立即移除记录
  {
    const registry = new CaptureResourceRegistry()
    registry.register({
      ...ownerA,
      captureId: 'cap-enoent',
      filePath: join(dir, 'nonexistent.png'),
      release: async () => { throw Object.assign(new Error('not found'), { code: 'ENOENT' }) },
    })
    const outcome = await registry.releaseOwned('cap-enoent', ownerA)
    assert.equal(outcome, 'released')
    assert.equal(registry.size, 0)
  }

  // 5. 并发重复释放同一记录共享单个进行中的 Promise，不重复启动删除
  {
    const file5 = await makeRealCaptureFile(dir, 'region-concurrent.png')
    const registry = new CaptureResourceRegistry()
    let releaseInvocations = 0
    let finishUnlink
    registry.register({
      ...ownerA,
      captureId: 'cap-concurrent',
      filePath: file5,
      release: async () => {
        releaseInvocations++
        await new Promise(resolve => { finishUnlink = resolve })
        await unlink(file5)
      },
    })
    const p1 = registry.releaseOwned('cap-concurrent', ownerA)
    const p2 = registry.releaseForInvocation(ownerA.invocationId)
    const p3 = registry.releaseAll()
    await new Promise(resolve => setImmediate(resolve))
    assert.equal(releaseInvocations, 1)
    finishUnlink()
    const [r1, r2, r3] = await Promise.all([p1, p2, p3])
    assert.equal(r1, 'released')
    assert.equal(r2.released, 1)
    assert.equal(r3.released, 1)
    assert.equal(releaseInvocations, 1)
    assert.equal(registry.size, 0)
    await assert.rejects(stat(file5), { code: 'ENOENT' })
  }
})
