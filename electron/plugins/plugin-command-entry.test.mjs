import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { createHash } from 'node:crypto'
import { EventEmitter } from 'node:events'
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { pathToFileURL } from 'node:url'
import { runInNewContext } from 'node:vm'
import test from 'node:test'
import ts from 'typescript'
import { parseFeatureTextResult } from '../../src/shared/feature-quick-result-contracts.ts'

test('command entry boots using the actual Utility process.parentPort contract and returns guarded text', async () => {
  const port = new EventEmitter(); const messages = []
  port.postMessage = value => {
    messages.push(value)
    if (value.type === 'capability') queueMicrotask(() => port.emit('message', { data: { type: 'capability-result', id: value.id, ok: true, value: { type: 'text', source: 'selected-text', text: 'synthetic' } } }))
  }
  const source = await readFile(new URL('./plugin-command-entry.ts', import.meta.url), 'utf8')
  const output = ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText
  runInNewContext(output, { exports: {}, process: { parentPort: port, env: {} }, Buffer, AbortController,
    require: name => {
      if (name === 'node:fs') return { readFileSync() {} }
      if (name === 'node:module') return { createRequire: () => () => async ({ resultTarget, context }) => resultTarget === 'super-panel' ? { kind: 'text', text: context.text } : undefined }
      if (name.includes('node-plugin-preload-bootstrap')) return { loadNodePluginPreload: (_args, deps) => deps.requirePlugin('synthetic.cjs') }
      if (name.includes('feature-quick-result-contracts')) return { parseFeatureTextResult }
      assert.fail(`Unexpected runtime dependency: ${name}`)
    } })
  assert.equal(port.listenerCount('message'), 1)
  port.emit('message', { data: { type: 'start', descriptor: {}, capabilities: [], resultTarget: 'super-panel' } })
  await new Promise(done => setImmediate(done))
  assert.deepEqual(messages.at(-1).result, { kind: 'text', text: 'synthetic' })
  assert.equal(messages.at(-1).type, 'completed')
})

async function runCommandEntryWithGrants(t, grants, handlerSource, onCapability) {
  const dir = await mkdtemp(join(tmpdir(), 'wt-cmd-entry-'))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const cmdPath = join(dir, 'command.cjs')
  await writeFile(cmdPath, handlerSource, 'utf8')
  const preloadHash = createHash('sha256').update(handlerSource, 'utf8').digest('hex')
  const entryUrl = pathToFileURL(join(process.cwd(), 'electron', 'plugins', 'plugin-command-entry.ts')).href

  const harness = `
    import { EventEmitter } from 'node:events';
    const port = new EventEmitter();
    port.postMessage = msg => process.send(msg);
    process.parentPort = port;
    process.on('message', data => port.emit('message', { data }));
    await import(${JSON.stringify(entryUrl)});
    process.send({ type: '__ready__' });
  `
  const harnessPath = join(dir, 'harness.mjs')
  await writeFile(harnessPath, harness, 'utf8')

  return await new Promise((resolve, reject) => {
    const child = spawn(process.execPath, ['--experimental-transform-types', harnessPath], {
      stdio: ['ignore', 'pipe', 'pipe', 'ipc'],
    })
    let stderr = ''
    child.stderr.on('data', chunk => { stderr += chunk.toString() })
    child.on('error', reject)
    child.on('exit', code => {
      if (code !== 0) reject(new Error(`harness exited ${code}: ${stderr}`))
    })
    child.on('message', async msg => {
      if (msg.type === '__ready__') {
        child.send({
          type: 'start',
          descriptor: {
            pluginId: 'dev.webtools.test',
            packageHash: 'b'.repeat(64),
            preloadPath: cmdPath,
            preloadHash,
            localDataPath: dir,
            generation: 1,
          },
          capabilities: grants,
          remainingBudgetMs: 28_000,
        })
        return
      }
      if (msg.type === 'capability') {
        if (msg.method === 'context.current') {
          child.send({ type: 'capability-result', id: msg.id, ok: true, value: null })
          return
        }
        try {
          const reply = onCapability ? await onCapability(msg, child) : { ok: true, value: null }
          child.send({ type: 'capability-result', id: msg.id, ...reply })
        } catch (err) {
          child.send({ type: 'capability-result', id: msg.id, ok: false, code: err.code || 'INTERNAL_ERROR' })
        }
        return
      }
      if (msg.type === 'completed' || msg.type === 'failed' || msg.type === 'cancelled') {
        child.kill()
        resolve(msg)
      }
    })
  })
}

test('plugin-command-entry 合并构建 system 命名空间（7 种权限组合无覆盖）、传递 Error.code 并支持 budget-update', async t => {
  const cases = [
    { grants: ['system.media.image'], expect: { hasSystem: true, image: true, capture: false, notify: false, host: false } },
    { grants: ['system.screen.capture'], expect: { hasSystem: true, image: false, capture: true, notify: false, host: false } },
    { grants: ['system.notification'], expect: { hasSystem: true, image: false, capture: false, notify: true, host: false } },
    { grants: ['system.media.image', 'system.screen.capture'], expect: { hasSystem: true, image: true, capture: true, notify: false, host: false } },
    { grants: ['system.screen.capture', 'system.notification'], expect: { hasSystem: true, image: false, capture: true, notify: true, host: false } },
    { grants: ['system.media.image', 'system.screen.capture', 'system.notification', 'plugin.navigation', 'clipboard.write'], expect: { hasSystem: true, image: true, capture: true, notify: true, host: true } },
    { grants: [], expect: { hasSystem: false, image: false, capture: false, notify: false, host: false } },
  ]

  for (const item of cases) {
    const res = await runCommandEntryWithGrants(t, item.grants, `
      module.exports = async ({ webtools, getRemainingBudgetMs }) => {
        const shape = {
          hasSystem: Boolean(webtools.system),
          image: typeof webtools.system?.image?.transform === 'function',
          capture: typeof webtools.system?.captureRegion === 'function' && typeof webtools.system?.releaseCapture === 'function',
          notify: typeof webtools.system?.notify === 'function',
          host: typeof webtools.host?.redirect === 'function',
          budgetOk: typeof getRemainingBudgetMs === 'function' && getRemainingBudgetMs() > 0,
        };
        return { kind: 'text', text: JSON.stringify(shape) };
      };
    `)
    assert.equal(res.type, 'completed', `grants=${item.grants.join(',')} failed: ${res.message}`)
    const parsed = JSON.parse(res.result.text)
    assert.deepEqual(parsed, { ...item.expect, budgetOk: true }, `mismatch for grants=${item.grants.join(',')}`)
  }

  // 验证能力拒绝 Error 正确挂载 .code 属性，且 budget-update 动态更新 getRemainingBudgetMs()
  const errCheck = await runCommandEntryWithGrants(
    t,
    ['system.screen.capture', 'clipboard.write'],
    `
      module.exports = async ({ webtools, getRemainingBudgetMs }) => {
        let caughtCode = null;
        try {
          await webtools.clipboard.writeText('denied');
        } catch (err) {
          caughtCode = err && err.code;
        }
        const before = getRemainingBudgetMs();
        await webtools.system.captureRegion({ hidePluginWindow: false });
        const after = getRemainingBudgetMs();
        return { kind: 'text', text: JSON.stringify({ caughtCode, before, after }) };
      };
    `,
    (msg, child) => {
      if (msg.method === 'clipboard.write') return { ok: false, code: 'USER_CANCELLED' }
      if (msg.method === 'system.captureRegion') {
        child.send({ type: 'budget-update', remainingMs: 12_000 })
        return { ok: true, value: { status: 'cancelled' } }
      }
      return { ok: true, value: null }
    },
  )
  assert.equal(errCheck.type, 'completed', errCheck.message)
  const info = JSON.parse(errCheck.result.text)
  assert.equal(info.caughtCode, 'USER_CANCELLED')
  assert.ok(info.before > 20_000 && info.before <= 28_500)
  assert.ok(info.after > 5_000 && info.after <= 12_500)
})
