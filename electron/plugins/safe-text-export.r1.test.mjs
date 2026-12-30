import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { link, lstat, mkdir, mkdtemp, readdir, readFile, rename, rm, symlink, unlink, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { PluginManager } from './plugin-manager.ts'
import { runtimeV3Manifest, runtimeV3Package } from './fixtures.mjs'
import { WebHostCapabilities } from './web-host-capabilities.ts'
import { saveControlledTextFile } from './safe-text-export.ts'

function sha256(bufOrStr) {
  return createHash('sha256').update(bufOrStr).digest('hex')
}

function deferred() {
  let resolve
  let reject
  const promise = new Promise((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

async function createSaveCapEnv(t) {
  const root = await mkdtemp(join(tmpdir(), 'webtools-r1-save-env-'))
  t.after(() => rm(root, { recursive: true, force: true }))
  const manager = new PluginManager({
    userData: root,
    hostVersion: '0.1.0',
    confirm: async () => true,
    externalOpen: async () => {},
    clipboardWrite: () => {},
    ai: {
      complete: async () => ({ text: 'ok', providerName: 'Mock', providerId: 'mock', model: 'mock' }),
      getDefaultProviderInfo: async () => ({ providerName: 'Mock', model: 'mock' }),
    },
  })
  await manager.initialize()
  t.after(() => manager.close())

  const manifest = runtimeV3Manifest({
    id: 'dev.example.save-r1',
    requestedCapabilities: ['clipboard.write', 'system.file.save'],
    features: [
      {
        id: 'main',
        title: 'Save R1 Main',
        entry: { kind: 'web-bundle', document: 'web/index.html' },
        requiredCapabilities: ['clipboard.write'],
        optionalCapabilities: ['system.file.save'],
        acceptedContexts: [{ type: 'none', sources: [] }, { type: 'text', sources: ['selected-text'] }],
      },
    ],
  })
  await manager.install(runtimeV3Package(manifest), manager.session)
  await manager.setEnabled(manifest.id, true, manager.session)
  await manager.setGrants(manifest.id, ['clipboard.write', 'system.file.save'], manager.session)

  let auth
  await (await manager.authorizeWebFeature({ pluginId: manifest.id, featureId: 'main' }, manager.session, async a => { auth = a })).completion
  t.after(() => auth?.revoke())
  return { root, manager, manifest, auth }
}

test('R1-01: 新建目标在写入期间或最终检查后突然出现同名文件，绝不未经确认覆盖且无临时文件残留', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'webtools-r1-01-create-'))
  t.after(() => rm(dir, { recursive: true, force: true }))

  // 1. 正常新建：确认次数 0，UTF-8 逐字节一致，零临时文件
  const freshPath = join(dir, 'fresh.txt')
  const freshPayload = '\uFEFF第一行 😀\r\n第二行  '
  let freshConfirmCalls = 0
  const freshRes = await saveControlledTextFile({
    text: freshPayload,
    suggestedName: 'fresh.txt',
    chooseTarget: async () => ({ status: 'selected', filePath: freshPath, overwriteConfirmed: false }),
    confirmOverwrite: async () => { freshConfirmCalls += 1; return true },
    mayCommit: () => true,
  })
  assert.deepEqual(freshRes, { status: 'saved', bytesWritten: Buffer.byteLength(freshPayload, 'utf8') })
  assert.equal(freshConfirmCalls, 0)
  assert.equal(sha256(await readFile(freshPath)), sha256(Buffer.from(freshPayload, 'utf8')))
  assert.deepEqual(await readdir(dir), ['fresh.txt'])

  // 2. 最初不存在，写完临时文件后、第二次检查前出现同名新文件（即便 overwriteConfirmed 为 false 或 true 均不得覆盖）
  for (const flag of [false, true]) {
    const appearedPath = join(dir, `appeared-${String(flag)}.txt`)
    let lstatCalls = 0
    let confirmCalls = 0
    const res = await saveControlledTextFile({
      text: 'EXPORT-SHOULD-NOT-OVERWRITE',
      suggestedName: 'appeared.txt',
      chooseTarget: async () => ({ status: 'selected', filePath: appearedPath, overwriteConfirmed: flag }),
      confirmOverwrite: async () => { confirmCalls += 1; return true },
      mayCommit: () => true,
      fsOps: {
        lstat: async (target, opts) => {
          lstatCalls += 1
          if (lstatCalls === 2) {
            await writeFile(appearedPath, 'NEW-WORK', { flag: 'wx' })
          }
          return lstat(target, opts)
        },
      },
    })
    assert.deepEqual(res, { status: 'failed', code: 'TARGET_CONFLICT' }, `overwriteConfirmed=${String(flag)} 时中途出现的新文件必须报 TARGET_CONFLICT`)
    assert.equal(confirmCalls, 0)
    assert.equal(await readFile(appearedPath, 'utf8'), 'NEW-WORK')
    assert.equal((await readdir(dir)).filter(n => n.endsWith('.tmp')).length, 0)
  }

  // 3. 最终检查完成后、发布原语（link）真正调用前再出现同名新文件（TOCTOU 窗口）
  const lateRacePath = join(dir, 'late-race.txt')
  let linkCalled = 0
  let renameCalled = 0
  const lateRaceRes = await saveControlledTextFile({
    text: 'EXPORT-LATE-RACE',
    suggestedName: 'late-race.txt',
    chooseTarget: async () => ({ status: 'selected', filePath: lateRacePath, overwriteConfirmed: false }),
    mayCommit: () => true,
    fsOps: {
      link: async (src, dst) => {
        linkCalled += 1
        // 模拟最终检查完成之后、硬链接创建前的最后瞬间出现新文件
        await writeFile(lateRacePath, 'CONCURRENT-WINNER', { flag: 'wx' })
        return link(src, dst)
      },
      rename: async (src, dst) => {
        renameCalled += 1
        return rename(src, dst)
      },
    },
  })
  assert.equal(linkCalled, 1, '新建发布必须走目标存在即失败的 link 原语')
  assert.equal(renameCalled, 0, '新建发布不得降级调用无条件覆盖的 rename')
  assert.deepEqual(lateRaceRes, { status: 'failed', code: 'TARGET_CONFLICT' })
  assert.equal(await readFile(lateRacePath, 'utf8'), 'CONCURRENT-WINNER')
  assert.equal((await readdir(dir)).filter(n => n.endsWith('.tmp')).length, 0)
})

test('R1-01: 两笔独立新建并发竞争同一目标，严格最多一个成功且获胜内容逐字节保留、零残留', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'webtools-r1-01-race-'))
  t.after(() => rm(dir, { recursive: true, force: true }))

  const targetPath = join(dir, 'contended.txt')
  const payloadA = 'WINNER-OR-LOSER-A-😀\r\n'.repeat(200)
  const payloadB = 'WINNER-OR-LOSER-B-🚀\r\n'.repeat(200)

  // 同步屏障：让两笔新建都在写完临时文件后、发布前同时放行，制造真实内核级竞争
  let readyCount = 0
  const bothReady = deferred()
  const makeBarrierFsOps = () => ({
    link: async (src, dst) => {
      readyCount += 1
      if (readyCount === 2) bothReady.resolve()
      await bothReady.promise
      return link(src, dst)
    },
  })

  const [resA, resB] = await Promise.all([
    saveControlledTextFile({
      text: payloadA,
      suggestedName: 'contended.txt',
      chooseTarget: async () => ({ status: 'selected', filePath: targetPath, overwriteConfirmed: false }),
      mayCommit: () => true,
      fsOps: makeBarrierFsOps(),
    }),
    saveControlledTextFile({
      text: payloadB,
      suggestedName: 'contended.txt',
      chooseTarget: async () => ({ status: 'selected', filePath: targetPath, overwriteConfirmed: false }),
      mayCommit: () => true,
      fsOps: makeBarrierFsOps(),
    }),
  ])

  const results = [
    { name: 'A', payload: payloadA, res: resA },
    { name: 'B', payload: payloadB, res: resB },
  ]
  const winners = results.filter(item => item.res.status === 'saved')
  const losers = results.filter(item => item.res.status === 'failed')
  assert.equal(winners.length, 1, `竞争同一目标必须严格有且仅有一个成功，实测：${JSON.stringify(results.map(r => r.res))}`)
  assert.equal(losers.length, 1)
  assert.equal(losers[0].res.code, 'TARGET_CONFLICT')

  const finalBytes = await readFile(targetPath)
  assert.equal(sha256(finalBytes), sha256(Buffer.from(winners[0].payload, 'utf8')))
  assert.deepEqual(await readdir(dir), ['contended.txt'])
})

test('R1-01: 既有文件覆盖绑定确认版本，允许/拒绝/替换/修改/消失/无效/失败/清理失败全部受控', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'webtools-r1-01-overwrite-'))
  t.after(() => rm(dir, { recursive: true, force: true }))

  // 1. 允许覆盖既有文件（confirmOverwrite 返回 true）
  const allowPath = join(dir, 'allow.txt')
  await writeFile(allowPath, 'OLD-V1', 'utf8')
  let allowConfirmCount = 0
  const allowRes = await saveControlledTextFile({
    text: 'UPDATED-V2\r\n',
    suggestedName: 'allow.txt',
    chooseTarget: async () => ({ status: 'selected', filePath: allowPath, overwriteConfirmed: false }),
    confirmOverwrite: async () => { allowConfirmCount += 1; return true },
    mayCommit: () => true,
  })
  assert.deepEqual(allowRes, { status: 'saved', bytesWritten: 12 })
  assert.equal(allowConfirmCount, 1)
  assert.equal(await readFile(allowPath, 'utf8'), 'UPDATED-V2\r\n')

  // 2. 拒绝覆盖既有文件（confirmOverwrite 返回 false）
  const denyPath = join(dir, 'deny.txt')
  await writeFile(denyPath, 'KEEP-ME', 'utf8')
  let denyConfirmCount = 0
  const denyRes = await saveControlledTextFile({
    text: 'DO-NOT-WRITE',
    suggestedName: 'deny.txt',
    chooseTarget: async () => ({ status: 'selected', filePath: denyPath, overwriteConfirmed: false }),
    confirmOverwrite: async () => { denyConfirmCount += 1; return false },
    mayCommit: () => true,
  })
  assert.deepEqual(denyRes, { status: 'cancelled' })
  assert.equal(denyConfirmCount, 1)
  assert.equal(await readFile(denyPath, 'utf8'), 'KEEP-ME')

  // 3. 覆盖前原文件内容被修改（相同字节长度，确保不只依赖 size/mtime）
  const modifiedPath = join(dir, 'modified.txt')
  await writeFile(modifiedPath, 'AAAA-1111', 'utf8')
  let modCheck = 0
  const modRes = await saveControlledTextFile({
    text: 'EXPORT-MOD',
    suggestedName: 'modified.txt',
    chooseTarget: async () => ({ status: 'selected', filePath: modifiedPath, overwriteConfirmed: false }),
    confirmOverwrite: async () => true,
    mayCommit: () => true,
    fsOps: {
      lstat: async (target, opts) => {
        modCheck += 1
        if (modCheck === 2) {
          await writeFile(modifiedPath, 'BBBB-2222', 'utf8')
        }
        return lstat(target, opts)
      },
    },
  })
  assert.deepEqual(modRes, { status: 'failed', code: 'TARGET_CONFLICT' })
  assert.equal(await readFile(modifiedPath, 'utf8'), 'BBBB-2222')

  // 4. 覆盖前同名目标被删除并新建替换（哪怕内容相同，文件身份已变）
  const replacedPath = join(dir, 'replaced.txt')
  await writeFile(replacedPath, 'SAME-CONTENT', 'utf8')
  let repCheck = 0
  const repRes = await saveControlledTextFile({
    text: 'EXPORT-REP',
    suggestedName: 'replaced.txt',
    chooseTarget: async () => ({ status: 'selected', filePath: replacedPath, overwriteConfirmed: false }),
    confirmOverwrite: async () => true,
    mayCommit: () => true,
    fsOps: {
      lstat: async (target, opts) => {
        repCheck += 1
        if (repCheck === 2) {
          await unlink(replacedPath)
          const swapped = join(dir, 'swapped-src.txt')
          await writeFile(swapped, 'NEW-INODE-DATA', 'utf8')
          await rename(swapped, replacedPath)
        }
        return lstat(target, opts)
      },
    },
  })
  assert.deepEqual(repRes, { status: 'failed', code: 'TARGET_CONFLICT' })
  assert.equal(await readFile(replacedPath, 'utf8'), 'NEW-INODE-DATA')

  // 5. 覆盖前目标消失（ENOENT）-> 报 TARGET_CONFLICT，不静默新建
  const vanishedPath = join(dir, 'vanished.txt')
  await writeFile(vanishedPath, 'VANISH-ME', 'utf8')
  let vanCheck = 0
  const vanRes = await saveControlledTextFile({
    text: 'EXPORT-VANISH',
    suggestedName: 'vanished.txt',
    chooseTarget: async () => ({ status: 'selected', filePath: vanishedPath, overwriteConfirmed: false }),
    confirmOverwrite: async () => true,
    mayCommit: () => true,
    fsOps: {
      lstat: async (target, opts) => {
        vanCheck += 1
        if (vanCheck === 2) {
          await unlink(vanishedPath)
        }
        return lstat(target, opts)
      },
    },
  })
  assert.deepEqual(vanRes, { status: 'failed', code: 'TARGET_CONFLICT' })
  assert.equal((await readdir(dir)).includes('vanished.txt'), false)

  // 6. 无效目标（目录）与硬链接不支持（ENOTSUP）不得降级覆盖
  const dirTarget = join(dir, 'dir-as-txt.txt')
  await mkdir(dirTarget)
  const dirRes = await saveControlledTextFile({
    text: 'NOPE',
    suggestedName: 'dir-as-txt.txt',
    chooseTarget: async () => ({ status: 'selected', filePath: dirTarget, overwriteConfirmed: false }),
    mayCommit: () => true,
  })
  assert.deepEqual(dirRes, { status: 'failed', code: 'INVALID_TARGET' })

  const noLinkPath = join(dir, 'no-link-fs.txt')
  let noLinkRenameCalls = 0
  const noLinkRes = await saveControlledTextFile({
    text: 'NO-FALLBACK',
    suggestedName: 'no-link-fs.txt',
    chooseTarget: async () => ({ status: 'selected', filePath: noLinkPath, overwriteConfirmed: false }),
    mayCommit: () => true,
    fsOps: {
      link: async () => { throw Object.assign(new Error('not supported'), { code: 'ENOTSUP' }) },
      rename: async (s, d) => { noLinkRenameCalls += 1; return rename(s, d) },
    },
  })
  assert.deepEqual(noLinkRes, { status: 'failed', code: 'REPLACE_FAILED' })
  assert.equal(noLinkRenameCalls, 0)
  assert.equal((await readdir(dir)).includes('no-link-fs.txt'), false)

  // 7. 新建提交（link）成功但后续清理临时名（unlink）失败：记录清理错误，如实返回 saved，不删除目标
  const cleanupFailPath = join(dir, 'cleanup-fail.txt')
  const cleanupErrors = []
  let leakedTempName = null
  const cleanupFailRes = await saveControlledTextFile({
    text: 'COMMITTED-OK',
    suggestedName: 'cleanup-fail.txt',
    chooseTarget: async () => ({ status: 'selected', filePath: cleanupFailPath, overwriteConfirmed: false }),
    mayCommit: () => true,
    onTempCleanupError: err => cleanupErrors.push(err),
    fsOps: {
      unlink: async target => {
        leakedTempName = target
        throw Object.assign(new Error('simulated unlink busy'), { code: 'EBUSY' })
      },
    },
  })
  assert.deepEqual(cleanupFailRes, { status: 'saved', bytesWritten: 12 })
  assert.equal(await readFile(cleanupFailPath, 'utf8'), 'COMMITTED-OK')
  assert.equal(cleanupErrors.length, 1)
  if (leakedTempName) await unlink(leakedTempName).catch(() => {})

  assert.equal((await readdir(dir)).filter(n => n.endsWith('.tmp')).length, 0)
})

test('R1-01: 宿主对话框适配器区分新建与既有覆盖，不把选中路径当作无条件覆盖许可', async t => {
  const mod = await import('./safe-text-export.ts')
  assert.equal(typeof mod.saveControlledTextWithHostDialogs, 'function', '必须导出可测的宿主对话框适配器 saveControlledTextWithHostDialogs')

  const dir = await mkdtemp(join(tmpdir(), 'webtools-r1-01-adapter-'))
  t.after(() => rm(dir, { recursive: true, force: true }))

  // A. 新建目标：零次额外覆盖确认，直接新建成功
  const newPath = join(dir, 'adapter-new.txt')
  let confirmCalls = 0
  const resNew = await mod.saveControlledTextWithHostDialogs({
    text: 'ADAPTER-NEW',
    suggestedName: 'adapter-new.txt',
    mayCommit: () => true,
    showSaveDialog: async () => ({ canceled: false, filePath: newPath }),
    showOverwriteDialog: async () => { confirmCalls += 1; return true },
  })
  assert.deepEqual(resNew, { status: 'saved', bytesWritten: 11 })
  assert.equal(confirmCalls, 0)
  assert.equal(await readFile(newPath, 'utf8'), 'ADAPTER-NEW')

  // B. 选择已存在目标：触发宿主原生覆盖确认（1 次），用户拒绝则保留原文件
  const existPath = join(dir, 'adapter-exist.txt')
  await writeFile(existPath, 'KEEP-EXISTING', 'utf8')
  let denyCalls = 0
  const resDeny = await mod.saveControlledTextWithHostDialogs({
    text: 'SHOULD-NOT-REPLACE',
    suggestedName: 'adapter-exist.txt',
    mayCommit: () => true,
    showSaveDialog: async () => ({ canceled: false, filePath: existPath }),
    showOverwriteDialog: async () => { denyCalls += 1; return false },
  })
  assert.deepEqual(resDeny, { status: 'cancelled' })
  assert.equal(denyCalls, 1)
  assert.equal(await readFile(existPath, 'utf8'), 'KEEP-EXISTING')

  // C. 选择已存在目标且用户确认覆盖 -> 替换成功
  let okCalls = 0
  const resOk = await mod.saveControlledTextWithHostDialogs({
    text: 'CONFIRMED-NEW',
    suggestedName: 'adapter-exist.txt',
    mayCommit: () => true,
    showSaveDialog: async () => ({ canceled: false, filePath: existPath }),
    showOverwriteDialog: async () => { okCalls += 1; return true },
  })
  assert.deepEqual(resOk, { status: 'saved', bytesWritten: 13 })
  assert.equal(okCalls, 1)
  assert.equal(await readFile(existPath, 'utf8'), 'CONFIRMED-NEW')
})

test('R1-02: 最后一次异步检查期间注入取消或撤权（覆盖新建与允许覆盖），提交原语调用严格为 0 且零残留', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'webtools-r1-02-direct-'))
  t.after(() => rm(dir, { recursive: true, force: true }))

  for (const kind of ['create', 'overwrite']) {
    for (const trigger of ['abort', 'revoke']) {
      const targetPath = join(dir, `${kind}-${trigger}.txt`)
      if (kind === 'overwrite') {
        await writeFile(targetPath, 'ORIGINAL-DATA', 'utf8')
      }
      const controller = new AbortController()
      let allowed = true
      let lstatCount = 0
      let commitCalls = 0
      const enteredFinalCheck = deferred()
      const releaseFinalCheck = deferred()

      const pending = saveControlledTextFile({
        text: 'SHOULD-NOT-COMMIT',
        suggestedName: `${kind}-${trigger}.txt`,
        signal: controller.signal,
        mayCommit: () => allowed,
        chooseTarget: async () => ({ status: 'selected', filePath: targetPath, overwriteConfirmed: false }),
        confirmOverwrite: async () => true,
        fsOps: {
          lstat: async (target, opts) => {
            lstatCount += 1
            if (lstatCount === 2) {
              enteredFinalCheck.resolve()
              await releaseFinalCheck.promise
            }
            return lstat(target, opts)
          },
          link: async (s, d) => { commitCalls += 1; return link(s, d) },
          rename: async (s, d) => { commitCalls += 1; return rename(s, d) },
        },
      })

      await enteredFinalCheck.promise
      if (trigger === 'abort') controller.abort()
      if (trigger === 'revoke') allowed = false
      releaseFinalCheck.resolve()

      const result = await pending
      assert.deepEqual(result, { status: 'failed', code: 'ABORTED' }, `${kind}/${trigger} 必须中止`)
      assert.equal(commitCalls, 0, `${kind}/${trigger} 提交原语调用必须严格为 0`)
      if (kind === 'overwrite') {
        assert.equal(await readFile(targetPath, 'utf8'), 'ORIGINAL-DATA')
      } else {
        assert.equal((await readdir(dir)).includes(`${kind}-${trigger}.txt`), false)
      }
      assert.equal((await readdir(dir)).filter(n => n.endsWith('.tmp')).length, 0)
    }
  }
})

test('R1-02: WebHostCapabilities 经桥分发在最后异步检查期间注入取消/撤权/运行时失效/同窗换上下文，底层与桥均终止且提交 0 次', async t => {
  for (const mode of ['cancel-signal', 'revoke-grant', 'runtime-stale', 'context-switch']) {
    const { manager, manifest, auth } = await createSaveCapEnv(t)
    const dir = await mkdtemp(join(tmpdir(), `webtools-r1-02-cap-${mode}-`))
    t.after(() => rm(dir, { recursive: true, force: true }))

    const targetPath = join(dir, 'target.txt')
    await writeFile(targetPath, 'KEEP-SAFE', 'utf8')

    let runtimeCurrent = true
    let commitCalls = 0
    let lstatCount = 0
    const enteredFinalCheck = deferred()
    const releaseFinalCheck = deferred()
    let underlyingSavePromise = null

    const caps = new WebHostCapabilities({
      authority: auth,
      store: manager.store,
      isRuntimeCurrent: () => runtimeCurrent,
      effects: {
        confirm: async () => true,
        hasForegroundGesture: () => true,
        isAIConfigured: async () => false,
        completeAI: async () => ({ text: '' }),
        clipboardWrite: () => {},
        saveText: (input, mayCommit, signal) => {
          underlyingSavePromise = saveControlledTextFile({
            text: input.text,
            suggestedName: input.suggestedName,
            mayCommit,
            signal,
            chooseTarget: async () => ({ status: 'selected', filePath: targetPath, overwriteConfirmed: false }),
            confirmOverwrite: async () => true,
            fsOps: {
              lstat: async (target, opts) => {
                lstatCount += 1
                if (lstatCount === 2) {
                  enteredFinalCheck.resolve()
                  await releaseFinalCheck.promise
                }
                return lstat(target, opts)
              },
              link: async (s, d) => { commitCalls += 1; return link(s, d) },
              rename: async (s, d) => { commitCalls += 1; return rename(s, d) },
            },
          })
          return underlyingSavePromise
        },
      },
    })

    const reqController = new AbortController()
    const dispatchOutcome = caps.dispatch(
      { method: 'files.saveText', payload: { text: 'MUST-ABORT', suggestedName: 'target.txt' } },
      reqController.signal,
    ).then(
      value => ({ ok: true, value }),
      error => ({ ok: false, error }),
    )

    await enteredFinalCheck.promise
    if (mode === 'cancel-signal') {
      reqController.abort()
    } else if (mode === 'revoke-grant') {
      await manager.setGrants(manifest.id, ['clipboard.write'], manager.session)
    } else if (mode === 'runtime-stale') {
      runtimeCurrent = false
    } else if (mode === 'context-switch') {
      caps.setContext({ type: 'text', text: 'switched context', source: 'selected-text', ageMs: 0 })
    }
    releaseFinalCheck.resolve()

    const outcome = await dispatchOutcome
    assert.equal(outcome.ok, false, `${mode} 外层桥必须拒绝`)
    assert.ok(outcome.error && outcome.error.code, `${mode} 外层错误必须带错误码`)
    assert.ok(underlyingSavePromise, '底层保存 Promise 必须已创建')
    const underlyingResult = await underlyingSavePromise
    assert.deepEqual(underlyingResult, { status: 'failed', code: 'ABORTED' }, `${mode} 底层保存也必须明确中止并完成清理`)
    assert.equal(commitCalls, 0, `${mode} 提交函数调用次数必须为 0`)
    assert.equal(await readFile(targetPath, 'utf8'), 'KEEP-SAFE')
    assert.equal((await readdir(dir)).filter(n => n.endsWith('.tmp')).length, 0)
  }
})

test('R1-02: 提交原语已经交给 OS 完成后才断连，不删除目标、不重试且文件完好', async t => {
  const dir = await mkdtemp(join(tmpdir(), 'webtools-r1-02-postcommit-'))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const targetPath = join(dir, 'post-commit.txt')
  const controller = new AbortController()
  let linkCalls = 0

  const result = await saveControlledTextFile({
    text: 'COMMITTED-BEFORE-DISCONNECT',
    suggestedName: 'post-commit.txt',
    signal: controller.signal,
    mayCommit: () => !controller.signal.aborted,
    chooseTarget: async () => ({ status: 'selected', filePath: targetPath, overwriteConfirmed: false }),
    fsOps: {
      link: async (s, d) => {
        linkCalls += 1
        await link(s, d)
        // 模拟提交原语落盘后才断连
        controller.abort()
      },
    },
  })

  assert.equal(linkCalls, 1)
  assert.deepEqual(result, { status: 'saved', bytesWritten: 27 })
  assert.equal(await readFile(targetPath, 'utf8'), 'COMMITTED-BEFORE-DISCONNECT')
  assert.deepEqual(await readdir(dir), ['post-commit.txt'])
})
