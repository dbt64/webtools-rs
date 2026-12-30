import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { link, lstat, mkdir, mkdtemp, open, readdir, readFile, rename, rm, rmdir, symlink, unlink, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { basename, dirname, join } from 'node:path'
import test from 'node:test'
import { PluginManager } from './plugin-manager.ts'
import { runtimeV3Manifest, runtimeV3Package } from './fixtures.mjs'
import { WebHostCapabilities } from './web-host-capabilities.ts'
import { formatSanitizedCleanupWarning, saveControlledTextFile, saveControlledTextWithHostDialogs } from './safe-text-export.ts'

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

async function flushEventLoop(turns = 4) {
  for (let i = 0; i < turns; i += 1) {
    await new Promise(resolve => setImmediate(resolve))
  }
}

async function createSaveCapEnv(t) {
  const root = await mkdtemp(join(tmpdir(), 'webtools-r2-save-env-'))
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
    id: 'dev.example.save-r2',
    requestedCapabilities: ['clipboard.write', 'system.file.save'],
    features: [
      {
        id: 'main',
        title: 'Save R2 Main',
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

test('R2-02: 同步抛错、选择框异步拒绝、覆盖确认拒绝、外层取消后迟到拒绝、换上下文后迟到成功及正常恢复均零 unhandledRejection 且锁生命周期准确', async t => {
  const unhandled = []
  const onUnhandled = reason => unhandled.push(reason)
  process.on('unhandledRejection', onUnhandled)
  t.after(() => process.off('unhandledRejection', onUnhandled))

  const { manager, auth } = await createSaveCapEnv(t)
  const dir = await mkdtemp(join(tmpdir(), 'webtools-r2-02-lifecycle-'))
  t.after(() => rm(dir, { recursive: true, force: true }))

  let mode = 'sync-throw'
  let activeDeferred = null
  const existingPath = join(dir, 'existing.txt')
  await writeFile(existingPath, 'EXISTING-CONTENT', 'utf8')
  const freshPath = join(dir, 'fresh-ok.txt')

  const caps = new WebHostCapabilities({
    authority: auth,
    store: manager.store,
    isRuntimeCurrent: () => true,
    effects: {
      confirm: async () => true,
      hasForegroundGesture: () => true,
      isAIConfigured: async () => false,
      completeAI: async () => ({ text: '' }),
      clipboardWrite: () => {},
      saveText: (input, mayCommit, signal) => {
        if (mode === 'sync-throw') {
          throw new Error('synthetic sync throw')
        }
        if (mode === 'async-dialog-reject') {
          return Promise.reject(new Error('synthetic async save dialog reject'))
        }
        if (mode === 'overwrite-confirm-reject') {
          return saveControlledTextWithHostDialogs({
            text: input.text,
            suggestedName: input.suggestedName,
            mayCommit,
            signal,
            showSaveDialog: async () => ({ canceled: false, filePath: existingPath }),
            showOverwriteDialog: async () => {
              throw new Error('synthetic overwrite dialog reject')
            },
          })
        }
        if (mode === 'deferred') {
          activeDeferred = deferred()
          return activeDeferred.promise
        }
        if (mode === 'cancelled') {
          return Promise.resolve({ status: 'cancelled' })
        }
        return saveControlledTextWithHostDialogs({
          text: input.text,
          suggestedName: input.suggestedName,
          mayCommit,
          signal,
          showSaveDialog: async () => ({ canceled: false, filePath: freshPath }),
          showOverwriteDialog: async () => true,
        })
      },
    },
  })
  t.after(() => caps.dispose())

  const callSave = (text = 'SAMPLE', signal = new AbortController().signal) =>
    caps.dispatch({ method: 'files.saveText', payload: { text, suggestedName: 'out.txt' } }, signal)

  // 1. 同步抛错 -> INTERNAL_ERROR，锁立即释放
  mode = 'sync-throw'
  await assert.rejects(() => callSave(), err => err.code === 'INTERNAL_ERROR')
  await flushEventLoop()
  assert.equal(unhandled.length, 0, '同步抛错不得产生 unhandledRejection')

  // 2. 选择对话框异步拒绝 -> INTERNAL_ERROR，锁释放
  mode = 'async-dialog-reject'
  await assert.rejects(() => callSave(), err => err.code === 'INTERNAL_ERROR')
  await flushEventLoop()
  assert.equal(unhandled.length, 0, '异步拒绝不得产生 unhandledRejection')

  // 3. 覆盖确认对话框拒绝 Promise -> INTERNAL_ERROR，原文件不受损，锁释放
  mode = 'overwrite-confirm-reject'
  await assert.rejects(() => callSave('SHOULD-NOT-WRITE'), err => err.code === 'INTERNAL_ERROR')
  await flushEventLoop()
  assert.equal(await readFile(existingPath, 'utf8'), 'EXISTING-CONTENT')
  assert.equal((await readdir(dir)).filter(n => n.endsWith('.tmp')).length, 0)
  assert.equal(unhandled.length, 0, '覆盖确认拒绝不得产生 unhandledRejection')

  // 4. 外层先取消后，底层仍在运行期间并发被拒（LIMIT_EXCEEDED），底层迟到拒绝后释放锁且零 unhandledRejection
  mode = 'deferred'
  const c4 = new AbortController()
  const p4 = callSave('LATE-REJECT', c4.signal).then(v => ({ ok: true, v }), e => ({ ok: false, e }))
  await flushEventLoop(2)
  c4.abort()
  const r4 = await p4
  assert.equal(r4.ok, false)
  assert.equal(r4.e.code, 'CANCELLED')

  // 底层未结算前并发请求必须被锁拒绝
  await assert.rejects(() => callSave('CONCURRENT-WHILE-BUSY'), err => err.code === 'LIMIT_EXCEEDED')
  // 底层迟到拒绝
  activeDeferred.reject(new Error('synthetic late rejection after abort'))
  await flushEventLoop()
  assert.equal(unhandled.length, 0, '外层取消后底层迟到拒绝不得产生 unhandledRejection')

  // 5. 换上下文（setContext）后底层迟到成功：未结算前并发被拒，结算后释放锁且不误释放后续请求的锁
  mode = 'deferred'
  const p5 = callSave('CTX-SWITCH').then(v => ({ ok: true, v }), e => ({ ok: false, e }))
  await flushEventLoop(2)
  const d5 = activeDeferred
  caps.setContext({ type: 'text', text: 'NEW-CTX', source: 'selected-text', ageMs: 0 })
  const r5 = await p5
  assert.equal(r5.ok, false)
  assert.equal(r5.e.code, 'CANCELLED')

  await assert.rejects(() => callSave('CONCURRENT-AFTER-CTX'), err => err.code === 'LIMIT_EXCEEDED')
  d5.resolve({ status: 'cancelled' })
  await flushEventLoop()
  assert.equal(unhandled.length, 0)

  // 6. 正常取消 -> 随后正常保存落盘成功
  mode = 'cancelled'
  const r6 = await callSave('CANCEL-ME')
  assert.deepEqual(r6, { status: 'cancelled' })

  mode = 'save-ok'
  const r7 = await callSave('FINAL-SAVED-OK')
  assert.deepEqual(r7, { status: 'saved', bytesWritten: 14 })
  assert.equal(await readFile(freshPath, 'utf8'), 'FINAL-SAVED-OK')
  await flushEventLoop()
  assert.equal(unhandled.length, 0, '全流程 unhandledRejection 必须严格为 0')
})

test('R2-02: 隔离子进程严格模式（--unhandled-rejections=throw）复核异步拒绝与取消后迟到拒绝', () => {
  const script = `
    import { mkdtemp, rm } from 'node:fs/promises';
    import { tmpdir } from 'node:os';
    import { join } from 'node:path';
    import { PluginManager } from './electron/plugins/plugin-manager.ts';
    import { runtimeV3Manifest, runtimeV3Package } from './electron/plugins/fixtures.mjs';
    import { WebHostCapabilities } from './electron/plugins/web-host-capabilities.ts';

    const root = await mkdtemp(join(tmpdir(), 'webtools-r2-strict-'));
    const manager = new PluginManager({
      userData: root,
      hostVersion: '0.1.0',
      confirm: async () => true,
      externalOpen: async () => {},
      clipboardWrite: () => {},
      ai: { complete: async () => ({ text: 'ok', providerName: 'M', providerId: 'm', model: 'm' }), getDefaultProviderInfo: async () => ({ providerName: 'M', model: 'm' }) },
    });
    await manager.initialize();
    const manifest = runtimeV3Manifest({
      id: 'dev.example.save-strict',
      requestedCapabilities: ['clipboard.write', 'system.file.save'],
      features: [{ id: 'main', title: 'M', entry: { kind: 'web-bundle', document: 'web/index.html' }, requiredCapabilities: ['clipboard.write'], optionalCapabilities: ['system.file.save'], acceptedContexts: [{ type: 'none', sources: [] }] }],
    });
    await manager.install(runtimeV3Package(manifest), manager.session);
    await manager.setEnabled(manifest.id, true, manager.session);
    await manager.setGrants(manifest.id, ['clipboard.write', 'system.file.save'], manager.session);
    let auth;
    await (await manager.authorizeWebFeature({ pluginId: manifest.id, featureId: 'main' }, manager.session, async a => { auth = a })).completion;

    let step = 0;
    let lateReject;
    const caps = new WebHostCapabilities({
      authority: auth,
      store: manager.store,
      isRuntimeCurrent: () => true,
      effects: {
        confirm: async () => true,
        hasForegroundGesture: () => true,
        isAIConfigured: async () => false,
        completeAI: async () => ({ text: '' }),
        clipboardWrite: () => {},
        saveText: () => {
          step += 1;
          if (step === 1) return Promise.reject(new Error('strict dialog reject'));
          if (step === 2) return new Promise((_res, rej) => { lateReject = rej; });
          return Promise.resolve({ status: 'cancelled' });
        },
      },
    });
    try {
      let c1 = '';
      try { await caps.dispatch({ method: 'files.saveText', payload: { text: 'A', suggestedName: 'a.txt' } }, new AbortController().signal); } catch (e) { c1 = e.code; }
      const ac = new AbortController();
      const p2 = caps.dispatch({ method: 'files.saveText', payload: { text: 'B', suggestedName: 'b.txt' } }, ac.signal).catch(e => e.code);
      await new Promise(r => setImmediate(r));
      ac.abort();
      const c2 = await p2;
      lateReject(new Error('strict late reject'));
      await new Promise(r => setImmediate(r));
      await new Promise(r => setImmediate(r));
      const r3 = await caps.dispatch({ method: 'files.saveText', payload: { text: 'C', suggestedName: 'c.txt' } }, new AbortController().signal);
      console.log(JSON.stringify({ c1, c2, r3 }));
    } finally {
      caps.dispose();
      auth?.revoke();
      await manager.close();
      await rm(root, { recursive: true, force: true });
    }
  `
  const run = spawnSync(process.execPath, ['--unhandled-rejections=throw', '--experimental-transform-types', '--input-type=module', '-e', script], {
    cwd: process.cwd(),
    encoding: 'utf8',
    timeout: 20000,
  })
  assert.equal(run.status, 0, `严格拒绝模式子进程必须退出码 0，实际 ${run.status}\nstdout: ${run.stdout}\nstderr: ${run.stderr}`)
  const lastLine = run.stdout.trim().split(/\r?\n/).pop() ?? '{}'
  const parsed = JSON.parse(lastLine)
  assert.deepEqual(parsed, { c1: 'INTERNAL_ERROR', c2: 'CANCELLED', r3: { status: 'cancelled' } })
})

test('R2-03: 短暂 EBUSY 删除失败在提交成功/提交前取消/写入 ENOSPC 均能有限重试恢复且零残留', async () => {
  for (const mode of ['commit', 'cancel', 'enospc']) {
    const dir = await mkdtemp(join(tmpdir(), `webtools-r2-03-recover-${mode}-`))
    const targetPath = join(dir, 'target.txt')
    const existingBackup = mode === 'commit' ? null : 'KEEP-ORIGINAL-DATA'
    if (existingBackup) await writeFile(targetPath, existingBackup, 'utf8')

    let unlinkCalls = 0
    let commitCalls = 0
    let allowed = true
    const sleeps = []
    const diagnostics = []

    try {
      const result = await saveControlledTextFile({
        text: 'SYNTHETIC-PAYLOAD-😀\r\n',
        suggestedName: 'target.txt',
        mayCommit: () => allowed,
        chooseTarget: async () => ({ status: 'selected', filePath: targetPath, overwriteConfirmed: false }),
        confirmOverwrite: async () => true,
        onTempCleanupError: diag => diagnostics.push(diag),
        fsOps: {
          sleep: async ms => { sleeps.push(ms) },
          link: async (s, d) => { commitCalls += 1; return link(s, d) },
          rename: async (s, d) => { commitCalls += 1; return rename(s, d) },
          unlink: async p => {
            unlinkCalls += 1
            if (unlinkCalls === 1) {
              throw Object.assign(new Error(`EBUSY: resource busy, unlink '${p}'`), { code: 'EBUSY' })
            }
            await unlink(p)
          },
          writeFile: async (handle, bytes) => {
            await handle.writeFile(bytes.subarray(0, 6))
            if (mode === 'cancel') allowed = false
            if (mode === 'enospc') throw Object.assign(new Error('no space left'), { code: 'ENOSPC' })
            await handle.writeFile(bytes.subarray(6))
          },
        },
      })

      const entries = await readdir(dir)
      const temps = entries.filter(n => n.endsWith('.tmp'))
      assert.equal(temps.length, 0, `${mode}: 重试恢复后临时名必须为 0，实测 ${JSON.stringify(entries)}`)
      assert.equal(unlinkCalls, 2, `${mode}: 首次 EBUSY 后应重试 1 次成功（共 2 次）`)
      assert.deepEqual(sleeps, [20], `${mode}: 应执行受控退避等待`)
      assert.equal(diagnostics.length, 0, `${mode}: 重试恢复成功后不应上报持续清理失败诊断`)

      if (mode === 'commit') {
        assert.deepEqual(result, { status: 'saved', bytesWritten: Buffer.byteLength('SYNTHETIC-PAYLOAD-😀\r\n', 'utf8') })
        assert.equal(commitCalls, 1)
        assert.equal(sha256(await readFile(targetPath)), sha256(Buffer.from('SYNTHETIC-PAYLOAD-😀\r\n', 'utf8')))
      } else if (mode === 'cancel') {
        assert.deepEqual(result, { status: 'failed', code: 'ABORTED' })
        assert.equal(commitCalls, 0)
        assert.equal(await readFile(targetPath, 'utf8'), existingBackup)
      } else {
        assert.deepEqual(result, { status: 'failed', code: 'DISK_FULL' })
        assert.equal(commitCalls, 0)
        assert.equal(await readFile(targetPath, 'utf8'), existingBackup)
      }
    } finally {
      for (const name of await readdir(dir)) {
        await unlink(join(dir, name)).catch(() => {})
      }
      await rmdir(dir)
    }
  }
})

test('R2-03: 拒绝覆盖/同名冲突/替换失败/ENOENT 无越权删除且区分无需清理与已不存在', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'webtools-r2-03-matrix-'))
  try {
    // 1. 拒绝覆盖：未创建临时文件，unlink 调用严格 0 次
    const denyPath = join(dir, 'deny.txt')
    await writeFile(denyPath, 'KEEP-DENY', 'utf8')
    let denyUnlinks = 0
    const denyRes = await saveControlledTextFile({
      text: 'NOPE',
      suggestedName: 'deny.txt',
      mayCommit: () => true,
      chooseTarget: async () => ({ status: 'selected', filePath: denyPath, overwriteConfirmed: false }),
      confirmOverwrite: async () => false,
      fsOps: {
        unlink: async p => { denyUnlinks += 1; await unlink(p) },
      },
    })
    assert.deepEqual(denyRes, { status: 'cancelled' })
    assert.equal(denyUnlinks, 0)
    assert.equal(await readFile(denyPath, 'utf8'), 'KEEP-DENY')

    // 2. 同名冲突 + ENOENT（临时文件已被外部移走）：只尝试 1 次不重试，不触发故障诊断
    const conflictPath = join(dir, 'conflict.txt')
    let enoentUnlinks = 0
    const enoentDiags = []
    const conflictRes = await saveControlledTextFile({
      text: 'CONFLICT-NEW',
      suggestedName: 'conflict.txt',
      mayCommit: () => true,
      chooseTarget: async () => ({ status: 'selected', filePath: conflictPath, overwriteConfirmed: false }),
      onTempCleanupError: d => enoentDiags.push(d),
      fsOps: {
        link: async () => {
          await writeFile(conflictPath, 'CONCURRENT-FILE', { flag: 'wx' })
          throw Object.assign(new Error('file exists'), { code: 'EEXIST' })
        },
        unlink: async p => {
          enoentUnlinks += 1
          await unlink(p)
          // 模拟 unlink 收到 ENOENT
          throw Object.assign(new Error('already gone'), { code: 'ENOENT' })
        },
      },
    })
    assert.deepEqual(conflictRes, { status: 'failed', code: 'TARGET_CONFLICT' })
    assert.equal(enoentUnlinks, 1, 'ENOENT 应直接确认已不存在，不再重试')
    assert.equal(enoentDiags.length, 0, 'ENOENT 不得上报故障诊断')
    assert.equal(await readFile(conflictPath, 'utf8'), 'CONCURRENT-FILE')

    // 3. 硬链接不支持（ENOTSUP）替换失败：绝不删目标、清理临时文件
    const noLinkPath = join(dir, 'nolink.txt')
    const noLinkRes = await saveControlledTextFile({
      text: 'NOLINK',
      suggestedName: 'nolink.txt',
      mayCommit: () => true,
      chooseTarget: async () => ({ status: 'selected', filePath: noLinkPath, overwriteConfirmed: false }),
      fsOps: {
        link: async () => { throw Object.assign(new Error('not supported'), { code: 'ENOTSUP' }) },
      },
    })
    assert.deepEqual(noLinkRes, { status: 'failed', code: 'REPLACE_FAILED' })
    assert.equal((await readdir(dir)).filter(n => n.endsWith('.tmp')).length, 0)
  } finally {
    for (const name of await readdir(dir)) {
      await unlink(join(dir, name)).catch(() => {})
    }
    await rmdir(dir)
  }
})

test('R2-03: 持续清理失败（提交后与提交前）受总预算上限约束、保留真实业务结果、单次脱敏诊断且回调抛错不影响结果', async () => {
  const unhandled = []
  const onUnhandled = err => unhandled.push(err)
  process.on('unhandledRejection', onUnhandled)

  const dirSentinel = 'SENTINEL-DIR-991'
  const fileSentinel = 'SENTINEL-FILE-772.txt'
  const suggestSentinel = 'SENTINEL-SUGGEST-553.txt'
  const bodySentinel = 'SENTINEL-BODY-334'
  const sentinels = [dirSentinel, fileSentinel, suggestSentinel, bodySentinel]

  try {
    for (const scenario of ['post-commit', 'pre-commit-abort', 'pre-commit-error']) {
      const parent = await mkdtemp(join(tmpdir(), `webtools-r2-03-persist-${scenario}-`))
      const dir = join(parent, dirSentinel)
      await mkdir(dir)
      const targetPath = join(dir, fileSentinel)
      let unlinkCalls = 0
      let commitCalls = 0
      const sleeps = []
      const diagnostics = []
      let allowed = true

      try {
        const result = await saveControlledTextFile({
          text: bodySentinel,
          suggestedName: suggestSentinel,
          mayCommit: () => allowed,
          chooseTarget: async () => ({ status: 'selected', filePath: targetPath, overwriteConfirmed: false }),
          onTempCleanupError: diag => {
            diagnostics.push(diag)
            // 验证诊断回调同步抛错或异步拒绝均不破坏主结果、不产生 unhandledRejection
            if (scenario === 'post-commit') throw new Error('callback sync boom')
            if (scenario === 'pre-commit-abort') return Promise.reject(new Error('callback async boom'))
          },
          fsOps: {
            sleep: async ms => { sleeps.push(ms) },
            link: async (s, d) => { commitCalls += 1; return link(s, d) },
            unlink: async p => {
              unlinkCalls += 1
              const code = scenario === 'pre-commit-error' ? 'EXOTIC_CUSTOM_CODE' : 'EBUSY'
              throw Object.assign(
                new Error(`${code}: unlink '${p}' body=${bodySentinel} suggest=${suggestSentinel}`),
                { code },
              )
            },
            writeFile: async (handle, bytes) => {
              await handle.writeFile(bytes)
              if (scenario === 'pre-commit-abort') allowed = false
              if (scenario === 'pre-commit-error') {
                throw Object.assign(new Error(`disk full at ${targetPath}`), { code: 'ENOSPC' })
              }
            },
          },
        })

        await flushEventLoop()
        const entries = await readdir(dir)
        const temps = entries.filter(n => n.endsWith('.tmp'))
        assert.equal(temps.length, 1, `${scenario}: 持续删除失败时应真实观察到 1 个残留临时名`)
        assert.equal(diagnostics.length, 1, `${scenario}: 整个保存操作至多上报 1 次最终诊断（finally 不得重复上报）`)

        const diag = diagnostics[0]
        assert.equal(diag.phase, scenario)
        assert.equal(diag.tempFileMayRemain, true)
        if (scenario === 'pre-commit-error') {
          // 非白名单错误码不盲目重试，归入 UNKNOWN
          assert.equal(diag.code, 'UNKNOWN')
          assert.equal(unlinkCalls, 1)
          assert.deepEqual(result, { status: 'failed', code: 'DISK_FULL' })
          assert.equal(commitCalls, 0)
        } else {
          assert.equal(diag.code, 'EBUSY')
          assert.equal(unlinkCalls, 3, `${scenario}: EBUSY 总预算严格上限 3 次（finally 不得开启新一轮）`)
          assert.deepEqual(sleeps, [20, 60])
          if (scenario === 'post-commit') {
            assert.deepEqual(result, { status: 'saved', bytesWritten: Buffer.byteLength(bodySentinel, 'utf8') })
            assert.equal(commitCalls, 1)
            assert.equal(await readFile(targetPath, 'utf8'), bodySentinel)
          } else {
            assert.deepEqual(result, { status: 'failed', code: 'ABORTED' })
            assert.equal(commitCalls, 0)
            assert.equal(entries.includes(fileSentinel), false)
          }
        }

        // 严格脱敏哨兵校验：诊断与返回对象绝不包含任何路径、目录、文件名、建议名或正文哨兵
        const warningLine = formatSanitizedCleanupWarning(diag)
        const serialized = JSON.stringify({ result, diag, warningLine })
        for (const s of sentinels) {
          assert.equal(serialized.includes(s), false, `${scenario}: 诊断与返回对象不得泄露哨兵 ${s}，实际：${serialized}`)
        }
        assert.equal(warningLine.includes(`phase=${scenario}`), true)
        assert.equal(warningLine.includes(`code=${diag.code}`), true)
        assert.equal('message' in diag, false)
        assert.equal('stack' in diag, false)
        assert.equal('path' in diag, false)
      } finally {
        for (const name of await readdir(dir)) {
          await unlink(join(dir, name)).catch(() => {})
        }
        await rmdir(dir)
        await rmdir(parent)
      }
    }
    assert.equal(unhandled.length, 0, '清理诊断回调抛错/异步拒绝不得产生 unhandledRejection')
  } finally {
    process.off('unhandledRejection', onUnhandled)
  }
})

test('R2-03: 重试期间若临时项身份变为非普通文件则保守停止不再强删', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'webtools-r2-03-identity-'))
  const targetPath = join(dir, 'id-check.txt')
  let unlinkCalls = 0
  let capturedTemp = null
  const diagnostics = []

  try {
    const result = await saveControlledTextFile({
      text: 'IDENTITY-TEST',
      suggestedName: 'id-check.txt',
      mayCommit: () => true,
      chooseTarget: async () => ({ status: 'selected', filePath: targetPath, overwriteConfirmed: false }),
      onTempCleanupError: diag => diagnostics.push(diag),
      fsOps: {
        sleep: async () => {},
        unlink: async p => {
          unlinkCalls += 1
          capturedTemp = p
          // 首次失败后将临时路径替换为目录，模拟重试间隙身份异常
          await unlink(p)
          await mkdir(p)
          throw Object.assign(new Error('transient busy'), { code: 'EBUSY' })
        },
      },
    })

    assert.deepEqual(result, { status: 'saved', bytesWritten: 13 })
    assert.equal(await readFile(targetPath, 'utf8'), 'IDENTITY-TEST')
    assert.equal(unlinkCalls, 1, '身份变为非普通文件后必须保守停止，不再发起第 2 次 unlink')
    assert.equal(diagnostics.length, 1)
    assert.equal(diagnostics[0].code, 'UNEXPECTED_TYPE')
    assert.equal(JSON.stringify(diagnostics[0]).includes(dir), false)
  } finally {
    if (capturedTemp) {
      await rm(capturedTemp, { recursive: true, force: true }).catch(() => {})
    }
    await rm(dir, { recursive: true, force: true })
  }
})

test('R3-01: 退避期间同名替换为另一份普通文件与首次清理前同内容同长替换均不误删替换样本且仅报一次脱敏诊断', async () => {
  // A. 退避期间改名保留原临时文件并在原路径独占创建新普通文件（对应 newRegular）
  {
    const dir = await mkdtemp(join(tmpdir(), 'webtools-r3-01-newreg-'))
    const targetPath = join(dir, 'chosen.txt')
    const movedOriginal = join(dir, 'first.link')
    let tempName = null
    let unlinkCalls = 0
    let different = false
    const waits = []
    const diagnostics = []
    const sepPayload = 'SEPARATE-SAMPLE-DO-NOT-DELETE'
    let handleInoStr = ''

    try {
      const result = await saveControlledTextFile({
        text: 'SYNTHETIC-TARGET',
        suggestedName: 'chosen.txt',
        mayCommit: () => true,
        chooseTarget: async () => ({ status: 'selected', filePath: targetPath, overwriteConfirmed: false }),
        onTempCleanupError: diag => diagnostics.push(diag),
        fsOps: {
          open: async (p, flags, mode) => {
            const h = await open(p, flags, mode)
            handleInoStr = String((await h.stat({ bigint: true })).ino)
            return h
          },
          sleep: async ms => {
            waits.push(ms)
            if (waits.length === 1 && tempName) {
              await rename(tempName, movedOriginal)
              await writeFile(tempName, sepPayload, { flag: 'wx' })
              different = (await lstat(movedOriginal, { bigint: true })).ino !== (await lstat(tempName, { bigint: true })).ino
            }
          },
          unlink: async p => {
            tempName = p
            unlinkCalls += 1
            if (unlinkCalls === 1) {
              throw Object.assign(new Error(`EBUSY: unlink '${p}'`), { code: 'EBUSY' })
            }
            await unlink(p)
          },
        },
      })

      const names = await readdir(dir)
      assert.deepEqual(result, { status: 'saved', bytesWritten: 16 })
      assert.equal(different, true)
      assert.equal(unlinkCalls, 1, '退避期间发现同名新普通文件后绝不得发起第 2 次 unlink')
      assert.equal(names.includes(basename(tempName)), true, '替换上的新普通文件必须保留完好')
      assert.equal(await readFile(tempName, 'utf8'), sepPayload, '替换样本内容必须逐字节不变')
      assert.equal(names.includes('first.link'), true, '改名保留的原文件绝不得被追删')
      assert.equal(await readFile(targetPath, 'utf8'), 'SYNTHETIC-TARGET')
      assert.equal(diagnostics.length, 1)
      assert.equal(diagnostics[0].code, 'IDENTITY_MISMATCH')
      const diagText = JSON.stringify({ diag: diagnostics[0], warn: formatSanitizedCleanupWarning(diagnostics[0]) })
      assert.equal(diagText.includes(dir), false)
      assert.equal(diagText.includes(handleInoStr), false, '脱敏诊断不得泄露文件标识 ino')
    } finally {
      await rm(dir, { recursive: true, force: true })
    }
  }

  // B. 首次清理前即替换为同内容、同字节长度但身份不同的普通文件 -> 对替换文件 unlink 严格为 0
  {
    const dir = await mkdtemp(join(tmpdir(), 'webtools-r3-01-first-replace-'))
    const targetPath = join(dir, 'chosen.txt')
    const movedOriginal = join(dir, 'orig-moved.tmp')
    const payload = 'SAME-LEN-CONTENT-12345'
    let capturedTemp = null
    let unlinkCalls = 0
    const diagnostics = []

    try {
      const result = await saveControlledTextFile({
        text: payload,
        suggestedName: 'chosen.txt',
        mayCommit: () => true,
        chooseTarget: async () => ({ status: 'selected', filePath: targetPath, overwriteConfirmed: false }),
        onTempCleanupError: diag => diagnostics.push(diag),
        fsOps: {
          link: async (src, dst) => {
            capturedTemp = src
            await link(src, dst)
            // link 提交成功后、首次 cleanupTemp 前替换为同内容同长度但不同 ino 的新普通文件
            await rename(src, movedOriginal)
            await writeFile(src, payload, { flag: 'wx' })
          },
          unlink: async p => {
            unlinkCalls += 1
            await unlink(p)
          },
        },
      })

      const names = await readdir(dir)
      assert.deepEqual(result, { status: 'saved', bytesWritten: Buffer.byteLength(payload, 'utf8') })
      assert.equal(unlinkCalls, 0, '首次清理前已替换为不同身份的同内容普通文件，必须 0 次调用 unlink')
      assert.equal(names.includes(basename(capturedTemp)), true)
      assert.equal(await readFile(capturedTemp, 'utf8'), payload)
      assert.notEqual(
        (await lstat(movedOriginal, { bigint: true })).ino,
        (await lstat(capturedTemp, { bigint: true })).ino,
      )
      assert.equal(await readFile(targetPath, 'utf8'), payload)
      assert.equal(diagnostics.length, 1)
      assert.equal(diagnostics[0].code, 'IDENTITY_MISMATCH')
    } finally {
      await rm(dir, { recursive: true, force: true })
    }
  }
})

test('R3-01: 临时路径身份核验持续失败/短暂失败后恢复/原句柄身份不可用均严格受控且绝不盲删', async () => {
  // A. 从第一次核验起就持续 EBUSY -> 总 unlink 严格为 0，消耗 3 轮预算 [20, 60]，诊断 1 次
  {
    const dir = await mkdtemp(join(tmpdir(), 'webtools-r3-01-lstat-always-'))
    const targetPath = join(dir, 'target.txt')
    let unlinkCalls = 0
    let tempProbeCalls = 0
    const waits = []
    const diagnostics = []

    try {
      const result = await saveControlledTextFile({
        text: 'SYNTHETIC-CHECK-FAIL',
        suggestedName: 'target.txt',
        mayCommit: () => true,
        chooseTarget: async () => ({ status: 'selected', filePath: targetPath, overwriteConfirmed: false }),
        onTempCleanupError: diag => diagnostics.push(diag),
        fsOps: {
          sleep: async ms => { waits.push(ms) },
          lstat: async (p, opts) => {
            if (dirname(p) === dir && basename(p).startsWith('.wt-export-')) {
              tempProbeCalls += 1
              throw Object.assign(new Error(`EBUSY lstat '${p}'`), { code: 'EBUSY' })
            }
            return lstat(p, opts)
          },
          unlink: async p => {
            unlinkCalls += 1
            await unlink(p)
          },
        },
      })

      const names = await readdir(dir)
      assert.deepEqual(result, { status: 'saved', bytesWritten: 20 })
      assert.equal(unlinkCalls, 0, '从首次核验即持续失败时总 unlink 必须为 0')
      assert.equal(tempProbeCalls, 3, '持续核验失败应受 3 轮总预算上限约束')
      assert.deepEqual(waits, [20, 60])
      assert.equal(names.filter(n => n.endsWith('.tmp')).length, 1)
      assert.equal(diagnostics.length, 1)
      assert.equal(diagnostics[0].code, 'EBUSY')
      assert.equal(await readFile(targetPath, 'utf8'), 'SYNTHETIC-CHECK-FAIL')
    } finally {
      await rm(dir, { recursive: true, force: true })
    }
  }

  // B. 短暂核验失败后恢复 -> 第 1 轮零删除，第 2 轮确认同一对象后正常删除，临时名消失，诊断 0
  {
    const dir = await mkdtemp(join(tmpdir(), 'webtools-r3-01-lstat-recover-'))
    const targetPath = join(dir, 'target.txt')
    let tempProbeCalls = 0
    let unlinkCalls = 0
    const waits = []
    const diagnostics = []

    try {
      const result = await saveControlledTextFile({
        text: 'RECOVER-AFTER-STAT',
        suggestedName: 'target.txt',
        mayCommit: () => true,
        chooseTarget: async () => ({ status: 'selected', filePath: targetPath, overwriteConfirmed: false }),
        onTempCleanupError: diag => diagnostics.push(diag),
        fsOps: {
          sleep: async ms => { waits.push(ms) },
          lstat: async (p, opts) => {
            if (dirname(p) === dir && basename(p).startsWith('.wt-export-')) {
              tempProbeCalls += 1
              if (tempProbeCalls === 1) {
                throw Object.assign(new Error(`EBUSY lstat '${p}'`), { code: 'EBUSY' })
              }
            }
            return lstat(p, opts)
          },
          unlink: async p => {
            unlinkCalls += 1
            await unlink(p)
          },
        },
      })

      const names = await readdir(dir)
      assert.deepEqual(result, { status: 'saved', bytesWritten: 18 })
      assert.equal(tempProbeCalls, 2)
      assert.equal(unlinkCalls, 1, '首轮核验失败零删除，次轮确认同一对象后执行 1 次删除')
      assert.deepEqual(waits, [20])
      assert.equal(names.filter(n => n.endsWith('.tmp')).length, 0)
      assert.equal(diagnostics.length, 0)
      assert.equal(await readFile(targetPath, 'utf8'), 'RECOVER-AFTER-STAT')
    } finally {
      await rm(dir, { recursive: true, force: true })
    }
  }

  // C. 原句柄身份不可用（handle.stat 抛错 / 返回不可靠 ino=0n）-> 绝不退回按路径认领或盲删
  for (const kind of ['throw', 'zero-ino']) {
    const dir = await mkdtemp(join(tmpdir(), `webtools-r3-01-noid-${kind}-`))
    const targetPath = join(dir, 'target.txt')
    let unlinkCalls = 0
    let tempLstatCalls = 0
    const diagnostics = []

    try {
      const result = await saveControlledTextFile({
        text: 'NO-RELIABLE-HANDLE-ID',
        suggestedName: 'target.txt',
        mayCommit: () => true,
        chooseTarget: async () => ({ status: 'selected', filePath: targetPath, overwriteConfirmed: false }),
        onTempCleanupError: diag => diagnostics.push(diag),
        fsOps: {
          open: async (p, flags, mode) => {
            const realHandle = await open(p, flags, mode)
            return new Proxy(realHandle, {
              get(target, prop, receiver) {
                if (prop === 'stat') {
                  return async () => {
                    if (kind === 'throw') throw Object.assign(new Error('handle stat failed'), { code: 'EIO' })
                    return { dev: 0n, ino: 0n, isFile: () => true, isSymbolicLink: () => false }
                  }
                }
                const val = Reflect.get(target, prop, receiver)
                return typeof val === 'function' ? val.bind(target) : val
              },
            })
          },
          lstat: async (p, opts) => {
            if (dirname(p) === dir && basename(p).startsWith('.wt-export-')) tempLstatCalls += 1
            return lstat(p, opts)
          },
          unlink: async p => {
            unlinkCalls += 1
            await unlink(p)
          },
        },
      })

      const names = await readdir(dir)
      assert.deepEqual(result, { status: 'saved', bytesWritten: 21 })
      assert.equal(unlinkCalls, 0, `${kind}: 原句柄身份不可用时绝不得按路径盲删`)
      assert.equal(tempLstatCalls, 0, `${kind}: 原句柄身份不可用时不得按路径认领原文件`)
      assert.equal(names.filter(n => n.endsWith('.tmp')).length, 1)
      assert.equal(diagnostics.length, 1)
      assert.equal(diagnostics[0].code, 'IDENTITY_UNAVAILABLE')
      assert.equal(await readFile(targetPath, 'utf8'), 'NO-RELIABLE-HANDLE-ID')
    } finally {
      await rm(dir, { recursive: true, force: true })
    }
  }

  // D. 独占创建（open wx）本身失败 -> 零清理、零诊断
  {
    const dir = await mkdtemp(join(tmpdir(), 'webtools-r3-01-open-fail-'))
    const targetPath = join(dir, 'target.txt')
    let unlinkCalls = 0
    const diagnostics = []

    try {
      const result = await saveControlledTextFile({
        text: 'OPEN-FAIL',
        suggestedName: 'target.txt',
        mayCommit: () => true,
        chooseTarget: async () => ({ status: 'selected', filePath: targetPath, overwriteConfirmed: false }),
        onTempCleanupError: diag => diagnostics.push(diag),
        fsOps: {
          open: async () => { throw Object.assign(new Error('access denied'), { code: 'EACCES' }) },
          unlink: async p => { unlinkCalls += 1; await unlink(p) },
        },
      })
      assert.deepEqual(result, { status: 'failed', code: 'ACCESS_DENIED' })
      assert.equal(unlinkCalls, 0)
      assert.equal(diagnostics.length, 0)
    } finally {
      await rm(dir, { recursive: true, force: true })
    }
  }

  // E. 临时路径变为符号链接时保守停止、零删除且仅报一次 UNEXPECTED_TYPE
  {
    const dir = await mkdtemp(join(tmpdir(), 'webtools-r3-01-symlink-'))
    const targetPath = join(dir, 'target.txt')
    let unlinkCalls = 0
    const diagnostics = []

    try {
      const result = await saveControlledTextFile({
        text: 'SYMLINK-GUARD',
        suggestedName: 'target.txt',
        mayCommit: () => true,
        chooseTarget: async () => ({ status: 'selected', filePath: targetPath, overwriteConfirmed: false }),
        onTempCleanupError: diag => diagnostics.push(diag),
        fsOps: {
          lstat: async (p, opts) => {
            if (dirname(p) === dir && basename(p).startsWith('.wt-export-')) {
              return { dev: 1n, ino: 2n, isSymbolicLink: () => true, isFile: () => false }
            }
            return lstat(p, opts)
          },
          unlink: async p => {
            unlinkCalls += 1
            await unlink(p)
          },
        },
      })

      assert.deepEqual(result, { status: 'saved', bytesWritten: 13 })
      assert.equal(unlinkCalls, 0)
      assert.equal(diagnostics.length, 1)
      assert.equal(diagnostics[0].code, 'UNEXPECTED_TYPE')
      assert.equal(await readFile(targetPath, 'utf8'), 'SYMLINK-GUARD')
    } finally {
      await rm(dir, { recursive: true, force: true })
    }
  }
})

void symlink
