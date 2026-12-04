import test from 'node:test'
import assert from 'node:assert/strict'
import { mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { PluginManager } from './plugin-manager.ts'
import { runtimeV3Manifest, runtimeV3Package } from './fixtures.mjs'
import { WebHostCapabilities } from './web-host-capabilities.ts'

const caps = ['plugin.storage.read', 'plugin.storage.write', 'sharedAI.complete', 'clipboard.write']

test('workflow capabilities enforce grants, gestures and dispose their browser lifetime', async t => {
  let lifetime
  const effects = { browserOpen: async (_pluginId, _url, signal) => { lifetime = signal; return { id: 'owned-browser' } } }
  const env = await setup(t, effects, ['system.browser.automation'])
  assert.deepEqual(await env.call('system.browserOpen', { url: 'https://example.com' }), { id: 'owned-browser' })
  assert.equal(lifetime.aborted, false)
  await env.manager.setEnabled(env.m.id, false, env.manager.session)
  assert.equal(lifetime.aborted, true)
  const denied = await setup(t, effects, [])
  await assert.rejects(() => denied.call('system.browserOpen', { url: 'https://example.com' }), e => e.code === 'PERMISSION_DENIED')
  const background = await setup(t, { ...effects, hasForegroundGesture: () => false }, ['system.browser.automation'])
  await assert.rejects(() => background.call('system.browserOpen', { url: 'https://example.com' }), e => e.code === 'USER_CANCELLED')
  const imageDenied = await setup(t, { imageTransform: () => assert.fail('must not decode') }, [])
  await assert.rejects(() => imageDenied.call('system.imageTransform', { dataUrl: 'data:image/png;base64,AAAA', width: 10, format: 'png', quality: 85 }), e => e.code === 'PERMISSION_DENIED')
})
test('scheduled tasks bind host identity and require explicit confirmation before persistence', async t => {
  const calls = []
  const env = await setup(t, { scheduledTasks: async (...args) => { calls.push(args); return { ...args[3], pluginId: args[1] } } }, ['plugin.tasks'])
  const request = { code: 'reminder', description: 'Run reminder', schedule: { kind: 'once', atMs: Date.now() + 30000 } }
  assert.equal((await env.call('tasks.request', request)).code, 'reminder')
  assert.equal(env.prompts[0].kind, 'schedule'); assert.match(env.prompts[0].preview, /reminder/)
  assert.equal(calls[0][1], env.m.id); assert.equal(calls[0][2], env.m.features[0].id)
  const cancelled = await setup(t, { confirm: async () => false, scheduledTasks: async () => { assert.fail('must not persist rejected task') } }, ['plugin.tasks'])
  await assert.rejects(() => cancelled.call('tasks.request', request), e => e.code === 'USER_CANCELLED')
  const background = await setup(t, { hasForegroundGesture: () => false, scheduledTasks: async () => null }, ['plugin.tasks'])
  await assert.rejects(() => background.call('tasks.request', request), e => e.code === 'USER_CANCELLED')
  await env.manager.setEnabled(env.m.id, false, env.manager.session)
  await assert.rejects(() => env.call('tasks.list', null), e => ['STALE_RUNTIME', 'CANCELLED'].includes(e.code))
})
test('paste sends text to the original application only with permission and a foreground user gesture', async t => {
  const sent = []
  const env = await setup(t, { pasteText: async text => sent.push(text) }, ['system.input.paste'])
  assert.equal(await env.call('system.pasteText', { text: 'Hello 中文' }), null)
  assert.deepEqual(sent, ['Hello 中文'])
  const denied = await setup(t, { pasteText: async () => {} }, [])
  await assert.rejects(() => denied.call('system.pasteText', { text: 'x' }), e => e.code === 'PERMISSION_DENIED')
  const background = await setup(t, { pasteText: async () => {}, hasForegroundGesture: () => false }, ['system.input.paste'])
  await assert.rejects(() => background.call('system.pasteText', { text: 'x' }), e => e.code === 'USER_CANCELLED')
})
test('pasteImage and pasteFiles write clipboard payload then trigger native pasteClipboard', async t => {
  const png = 'data:image/png;base64,iVBORw0KGgo='
  const trace = []
  const env = await setup(t, {
    clipboardWriteImage: async dataUrl => { trace.push(['writeImage', dataUrl]) },
    clipboardWriteFiles: async paths => { trace.push(['writeFiles', paths]) },
    pasteClipboard: async () => { trace.push(['pasteClipboard']) },
  }, ['system.input.paste'])
  assert.equal(await env.call('system.pasteImage', { dataUrl: png }), null)
  assert.equal(await env.call('system.pasteFiles', { paths: ['D:\\a.png', 'D:\\dir'] }), null)
  assert.deepEqual(trace, [
    ['writeImage', png],
    ['pasteClipboard'],
    ['writeFiles', ['D:\\a.png', 'D:\\dir']],
    ['pasteClipboard'],
  ])
  const denied = await setup(t, { clipboardWriteImage: async () => {}, pasteClipboard: async () => {} }, [])
  await assert.rejects(() => denied.call('system.pasteImage', { dataUrl: png }), e => e.code === 'PERMISSION_DENIED')
  const background = await setup(t, { clipboardWriteFiles: async () => {}, pasteClipboard: async () => {}, hasForegroundGesture: () => false }, ['system.input.paste'])
  await assert.rejects(() => background.call('system.pasteFiles', { paths: ['D:\\a.png'] }), e => e.code === 'USER_CANCELLED')
})
test('system notifications require the declared grant and deliver title and body', async t => {
  const notifications = []
  const env = await setup(t, { notify: async (title, body) => notifications.push({ title, body }) }, ['system.notification'])
  assert.equal(await env.call('system.notify', { title: '验收通知', body: '插件发送的消息' }), null)
  assert.deepEqual(notifications, [{ title: '验收通知', body: '插件发送的消息' }])
  const denied = await setup(t, { notify: async () => {} }, [])
  await assert.rejects(() => denied.call('system.notify', { title: '测试', body: '' }), e => e.code === 'PERMISSION_DENIED')
})
test('screen information requires its grant; screen capture also requires a foreground gesture', async t => {
  const display = { id: 'display-1', label: '主显示器', bounds: { x: 0, y: 0, width: 1920, height: 1080 }, workArea: { x: 0, y: 0, width: 1920, height: 1040 }, scaleFactor: 1, rotation: 0, primary: true }
  const captures = []
  const env = await setup(t, { getDisplays: async () => [display], captureScreen: async id => { captures.push(id); return 'data:image/png;base64,iVBORw0KGgo=' } }, ['system.screen.capture'])
  assert.deepEqual(await env.call('system.getDisplays', null), [display])
  assert.equal(await env.call('system.captureScreen', { displayId: 'display-1' }), 'data:image/png;base64,iVBORw0KGgo=')
  assert.deepEqual(captures, ['display-1'])
  const denied = await setup(t, { getDisplays: async () => [display] }, [])
  await assert.rejects(() => denied.call('system.getDisplays', null), e => e.code === 'PERMISSION_DENIED')
  const background = await setup(t, { captureScreen: async () => 'data:image/png;base64,iVBORw0KGgo=', hasForegroundGesture: () => false }, ['system.screen.capture'])
  await assert.rejects(() => background.call('system.captureScreen', {}), e => e.code === 'USER_CANCELLED')
})
test('clipboard image and file operations exchange real payloads with the host', async t => {
  const png = 'data:image/png;base64,iVBORw0KGgo='
  const writes = []
  const env = await setup(t, { clipboardReadImage: async () => png, clipboardReadFiles: async () => ['D:\\a.txt', 'D:\\文件夹'],
    clipboardWriteImage: async data => writes.push(data), clipboardWriteFiles: async paths => writes.push(paths) }, ['clipboard.current.read', 'clipboard.write'])
  assert.equal(await env.call('clipboard.readImage', null), png)
  assert.deepEqual(await env.call('clipboard.readFiles', null), ['D:\\a.txt', 'D:\\文件夹'])
  assert.equal(await env.call('clipboard.writeImage', { dataUrl: png }), null)
  assert.equal(await env.call('clipboard.writeFiles', { paths: ['D:\\a.txt', 'D:\\文件夹'] }), null)
  assert.deepEqual(writes, [png, ['D:\\a.txt', 'D:\\文件夹']])
  await assert.rejects(() => env.call('clipboard.writeFiles', { paths: ['https://example.com'] }), e => e.code === 'INVALID_REQUEST')
})
test('clipboard text read requires permission and a user gesture', async t => {
  const env = await setup(t, { clipboardReadText: async () => '中文 clipboard' }, ['clipboard.current.read'])
  assert.equal(await env.call('clipboard.readText', null), '中文 clipboard')
  const denied = await setup(t, { clipboardReadText: () => 'secret' }, [])
  await assert.rejects(() => denied.call('clipboard.readText', null), e => e.code === 'PERMISSION_DENIED')
  const background = await setup(t, { clipboardReadText: () => 'secret', hasForegroundGesture: () => false }, ['clipboard.current.read'])
  await assert.rejects(() => background.call('clipboard.readText', null), e => e.code === 'USER_CANCELLED')
})
test('desktop file selection and opening use the plugin capability and user gesture', async t => {
  const opened = []
  const env = await setup(t, { choosePaths: async kind => kind === 'file' ? ['D:\\example.txt'] : ['D:\\example'], openPath: async path => { opened.push(path); return '' } }, ['system.file.select', 'system.path.open'])
  assert.deepEqual(await env.call('files.select', { kind: 'file', multiple: false }), ['D:\\example.txt'])
  assert.deepEqual(await env.call('files.select', { kind: 'directory', multiple: false }), ['D:\\example'])
  assert.equal(await env.call('files.openPath', { path: 'D:\\example.txt' }), null)
  assert.deepEqual(opened, ['D:\\example.txt'])
  await assert.rejects(() => env.call('files.openPath', { path: 'https://example.com' }), e => e.code === 'INVALID_REQUEST')
  const denied = await setup(t, { choosePaths: async () => [] }, [])
  await assert.rejects(() => denied.call('files.select', { kind: 'file', multiple: false }), e => e.code === 'PERMISSION_DENIED')
  const cancelled = await setup(t, { choosePaths: async () => [] }, ['system.file.select'])
  assert.deepEqual(await cancelled.call('files.select', { kind: 'file', multiple: false }), [])
  const background = await setup(t, { choosePaths: async () => ['D:\\example.txt'], hasForegroundGesture: () => false }, ['system.file.select'])
  await assert.rejects(() => background.call('files.select', { kind: 'file', multiple: false }), e => e.code === 'USER_CANCELLED')
})
async function setup(t, overrides = {}, capabilities = caps, pluginId) {
  const root = await mkdtemp(join(tmpdir(), 'webtools-capability-')); t.after(() => rm(root, { recursive: true, force: true }))
  const base = runtimeV3Manifest(); const m = runtimeV3Manifest({ ...(pluginId ? { id: pluginId } : {}), requestedCapabilities: capabilities,
    features: [{ ...base.features[0], requiredCapabilities: capabilities, acceptedContexts: [{ type: 'text', sources: ['launcher-input'] }] }] })
  const testSecretCipher = {
    isAvailable: async () => true,
    encrypt: async value => Buffer.from(`enc:${value}`, 'utf8').toString('base64'),
    decrypt: async value => {
      const decoded = Buffer.from(value, 'base64').toString('utf8')
      if (!decoded.startsWith('enc:')) throw new Error('corrupt')
      return decoded.slice(4)
    },
  }
  const manager = new PluginManager({ userData: root, hostVersion: '0.1.0', secretCipher: testSecretCipher, confirm: async () => true,
    externalOpen: async () => {}, clipboardWrite: () => {}, ai: { complete: async () => ({ text: 'unused' }), getDefaultProviderInfo: async () => ({ providerName: 'test', model: 'test' }) } })
  await manager.initialize(); t.after(() => manager.close())
  await manager.install(runtimeV3Package(m), manager.session); await manager.setEnabled(m.id, true, manager.session)
  let authority; const ticket = await manager.authorizeWebFeature({ pluginId: m.id, featureId: m.features[0].id }, manager.session, async a => { authority = a }); await ticket.completion
  const writes = []; const prompts = []; let now = 0; let aiCalls = 0
  const effects = { confirm: async request => { prompts.push(request); return true }, hasForegroundGesture: () => true,
    isAIConfigured: async () => true, completeAI: async (_prompt, signal) => { aiCalls++; return { text: signal.aborted ? 'late' : 'answer', outputTokens: 1, providerId: 'NEVER EXPOSE' } },
    clipboardWrite: text => writes.push(text), ...overrides }
  const service = new WebHostCapabilities({ authority, store: manager.store, effects, isRuntimeCurrent: () => true,
    context: { type: 'text', source: 'launcher-input', text: ' 中文 exact 😀 ', ageMs: 0 }, now: () => now })
  t.after(() => service.dispose())
  const call = (method, payload, signal = new AbortController().signal) => service.dispatch({ method, payload }, signal)
  return { manager, authority, m, service, writes, prompts, call, setNow: n => { now = n }, aiCalls: () => aiCalls }
}
test('external browser action requires declared grant and one-use explicit activation, and rejects unsafe URLs', async t => {
  const opened = []; let gesture = true
  const env = await setup(t, { externalOpen: async url => opened.push(url), hasForegroundGesture: () => { const value = gesture; gesture = false; return value } }, ['external.open'])
  for (const url of ['file:///D:/x', 'javascript:alert(1)', 'https://user:password@example.com', 'https://example.com/\npath'])
    await assert.rejects(() => env.call('external.open', { url }), error => error.code === 'INVALID_REQUEST')
  assert.equal(opened.length, 0)
  assert.equal(await env.call('external.open', { url: 'https://www.bing.com/search?q=selected%20text' }), null)
  assert.deepEqual(opened, ['https://www.bing.com/search?q=selected%20text'])
  assert.equal(env.prompts.length, 0)
  await assert.rejects(() => env.call('external.open', { url: 'https://example.com' }), error => error.code === 'USER_CANCELLED')
  const denied = await setup(t, { externalOpen: async url => opened.push(url) })
  await assert.rejects(() => denied.call('external.open', { url: 'https://example.com' }), error => error.code === 'PERMISSION_DENIED')
  env.authority.revoke()
  await assert.rejects(() => env.call('external.open', { url: 'https://example.com' }))
  assert.equal(opened.length, 1)
})
test('context exposes only immutable invocation text and expires; revoked context cannot be retrieved', async t => {
  const env = await setup(t)
  assert.deepEqual(await env.call('context.current', null), { type: 'text', source: 'launcher-input', text: ' 中文 exact 😀 ' })
  env.setNow(600000); await assert.rejects(() => env.call('context.current', null), e => e.code === 'CONTEXT_EXPIRED')
  env.authority.revoke(); await assert.rejects(() => env.call('context.current', null))
})
test('clipboard text context requires clipboard.read or clipboard.current.read capability', async t => {
  const root = await mkdtemp(join(tmpdir(), 'webtools-clip-ctx-')); t.after(() => rm(root, { recursive: true, force: true }))
  const make = async capabilities => {
    const base = runtimeV3Manifest()
    const m = runtimeV3Manifest({ id: `org.example.${capabilities.length}`, requestedCapabilities: capabilities,
      features: [{ ...base.features[0], requiredCapabilities: capabilities, acceptedContexts: [{ type: 'text', sources: ['clipboard'] }] }] })
    const manager = new PluginManager({ userData: join(root, String(capabilities.length)), hostVersion: '0.1.0', confirm: async () => true,
      externalOpen: async () => {}, clipboardWrite: () => {}, ai: { complete: async () => ({ text: 'unused' }), getDefaultProviderInfo: async () => ({ providerName: 'test', model: 'test' }) } })
    await manager.initialize(); t.after(() => manager.close())
    await manager.install(runtimeV3Package(m), manager.session); await manager.setEnabled(m.id, true, manager.session)
    let authority; const ticket = await manager.authorizeWebFeature({ pluginId: m.id, featureId: m.features[0].id }, manager.session, async a => { authority = a }); await ticket.completion
    return { manager, authority }
  }
  const denied = await make([])
  assert.throws(() => new WebHostCapabilities({ authority: denied.authority, store: denied.manager.store,
    effects: { confirm: async () => true, hasForegroundGesture: () => true, isAIConfigured: async () => false, completeAI: async () => ({ text: '' }), clipboardWrite: () => {} },
    isRuntimeCurrent: () => true, context: { type: 'text', source: 'clipboard', text: 'secret', ageMs: 0 } }), e => e.code === 'PERMISSION_DENIED')
  const allowed = await make(['clipboard.current.read'])
  const service = new WebHostCapabilities({ authority: allowed.authority, store: allowed.manager.store,
    effects: { confirm: async () => true, hasForegroundGesture: () => true, isAIConfigured: async () => false, completeAI: async () => ({ text: '' }), clipboardWrite: () => {} },
    isRuntimeCurrent: () => true, context: { type: 'text', source: 'clipboard', text: 'copied', ageMs: 0 } })
  t.after(() => service.dispose())
  assert.deepEqual(await service.dispatch({ method: 'context.current', payload: null }, new AbortController().signal), { type: 'text', source: 'clipboard', text: 'copied' })
})
test('undelivered context expires without revoking the running feature', async t => {
  const env = await setup(t); env.setNow(30000)
  await assert.rejects(() => env.call('context.current', null), e => e.code === 'CONTEXT_EXPIRED')
  assert.equal(env.authority.isCurrent(), true)
  assert.equal(await env.call('clipboard.write', { text: 'still usable' }), null)
})
test('AI byte excess and raw provider failures are rejected without truncation or secret exposure', async t => {
  const oversized = await setup(t, { completeAI: async () => ({ text: 'x'.repeat(32769), outputTokens: 1 }) })
  await assert.rejects(() => oversized.call('ai.complete', { prompt: 'safe' }), e => e.code === 'LIMIT_EXCEEDED')
  const failure = await setup(t, { completeAI: async () => { throw new Error('TOKEN SECRET PROVIDER ENDPOINT') } })
  await assert.rejects(() => failure.call('ai.complete', { prompt: 'safe' }), e => e.code === 'INTERNAL_ERROR' && !e.message.includes('SECRET'))
  await assert.rejects(() => failure.call('ai.complete', { prompt: 'x'.repeat(32769) }), e => e.code === 'LIMIT_EXCEEDED')
})
test('AI output rejects token overflow even with short text, and missing token usage fails closed', async t => {
  const overflow = await setup(t, { completeAI: async () => ({ text: 'short', outputTokens: 1025 }) })
  await assert.rejects(() => overflow.call('ai.complete', { prompt: 'safe' }), e => e.code === 'LIMIT_EXCEEDED')
  const missing = await setup(t, { completeAI: async () => ({ text: 'short' }) })
  await assert.rejects(() => missing.call('ai.complete', { prompt: 'safe' }), e => e.code === 'NOT_AVAILABLE')
  const exact = await setup(t, { completeAI: async () => ({ text: 'short', outputTokens: 1024 }) })
  assert.deepEqual(await exact.call('ai.complete', { prompt: 'safe' }), { text: 'short' })
})
test('storage lists only matching keys in its own namespace and requires read permission', async t => {
  const env = await setup(t)
  await env.call('storage.set', { key: 'note-b', value: 'b' })
  await env.call('storage.set', { key: 'note-a', value: 'a' })
  await env.call('storage.set', { key: 'other', value: 'c' })
  assert.deepEqual(await env.call('storage.list', { prefix: 'note-' }), ['note-a', 'note-b'])
  assert.deepEqual(await env.call('storage.list', { prefix: 'missing' }), [])
  await assert.rejects(() => env.call('storage.list', { prefix: '../' }))
  const denied = await setup(t, {}, ['plugin.storage.write'])
  await assert.rejects(() => denied.call('storage.list', { prefix: '' }), e => e.code === 'PERMISSION_DENIED')
})
test('storage uses Main namespace, read/write/delete and rolling quota; no caller identity/path survives schema', async t => {
  const env = await setup(t)
  await env.call('storage.set', { key: 'note', value: { saved: true } })
  assert.deepEqual(await env.call('storage.get', { key: 'note' }), { saved: true })
  await env.call('storage.delete', { key: 'note' }); assert.equal(await env.call('storage.get', { key: 'note' }), null)
  await assert.rejects(() => env.call('storage.get', { key: 'note', pluginId: 'forged' }))
  for (let i = 4; i < 60; i++) await env.call('storage.get', { key: 'note' })
  await assert.rejects(() => env.call('storage.get', { key: 'note' }), e => e.code === 'LIMIT_EXCEEDED')
  env.setNow(60000); assert.equal(await env.call('storage.get', { key: 'note' }), null)
})
test('AI requires foreground intent without repeated confirmation after grant; returns text only, caps rates and safe errors', async t => {
  const env = await setup(t)
  for (let i = 0; i < 15; i++) assert.deepEqual(await env.call('ai.complete', { prompt: 'hello' }), { text: 'answer' })
  assert.equal(env.prompts.length, 0); assert.equal(env.aiCalls(), 15)
  await assert.rejects(() => env.call('ai.complete', { prompt: 'hello' }), e => e.code === 'LIMIT_EXCEEDED')
  const background = await setup(t, { hasForegroundGesture: () => false })
  await assert.rejects(() => background.call('ai.complete', { prompt: 'hello' }), e => e.code === 'USER_CANCELLED')
  assert.equal(background.prompts.length, 0); assert.equal(background.aiCalls(), 0)
  const unavailable = await setup(t, { isAIConfigured: async () => false })
  await assert.rejects(() => unavailable.call('ai.complete', { prompt: 'hello' }), e => e.code === 'NOT_AVAILABLE')
})
test('confirmation deny/cancel and revoke during asynchronous confirmation block scheduled task persistence', async t => {
  const taskPayload = { code: 'daily-check', description: '每日检查', schedule: { kind: 'once', atMs: 1_900_000_000_000 } }
  let created = 0
  const denied = await setup(t, { confirm: async () => false, scheduledTasks: async () => { created++; return taskPayload } }, ['plugin.tasks'])
  await assert.rejects(() => denied.call('tasks.request', taskPayload), e => e.code === 'USER_CANCELLED')
  assert.equal(created, 0)
  let resolve; const env = await setup(t, { confirm: () => new Promise(done => { resolve = done }), scheduledTasks: async () => { created++; return taskPayload } }, ['plugin.tasks'])
  const pending = env.call('tasks.request', taskPayload); pending.catch(() => {})
  await new Promise(done => setImmediate(done)); env.authority.revoke(); resolve(true)
  await assert.rejects(pending); assert.equal(created, 0)
})
test('capability confirmation receives the composed cancellation signal so Host modal and preview can close', async t => {
  let observed
  const taskPayload = { code: 'daily-check', description: '每日检查', schedule: { kind: 'once', atMs: 1_900_000_000_000 } }
  let created = 0
  const env = await setup(t, { confirm: (_request, signal) => { observed = signal; return new Promise(() => {}) }, scheduledTasks: async () => { created++; return taskPayload } }, ['plugin.tasks'])
  const controller = new AbortController(); const pending = env.call('tasks.request', taskPayload, controller.signal); pending.catch(() => {})
  await new Promise(done => setImmediate(done))
  assert.ok(observed, 'Host confirmation must receive an AbortSignal')
  controller.abort(); await assert.rejects(pending, e => e.code === 'CANCELLED'); assert.equal(observed.aborted, true)
  assert.equal(created, 0)
})
test('paste fast-path forwards fire-and-forget mode and uses atomic pasteFiles effect when available', async t => {
  const events = []
  const env = await setup(t, {
    pasteText: async (text, mode) => { events.push(['text', text, mode]) },
    pasteFiles: async (paths, mode) => { events.push(['files', paths, mode]) },
    pasteClipboard: async mode => { events.push(['clipboard', mode]) },
    clipboardWriteFiles: async () => { events.push(['fallback-write-files']) },
  }, ['system.input.paste'])
  assert.equal(await env.call('system.pasteText', { text: 'hello', mode: 'fire-and-forget' }), null)
  assert.equal(await env.call('system.pasteFiles', { paths: ['D:\\demo.txt'], mode: 'fire-and-forget' }), null)
  assert.equal(await env.call('system.pasteClipboard', { mode: 'wait' }), null)
  assert.deepEqual(events, [
    ['text', 'hello', 'fire-and-forget'],
    ['files', ['D:\\demo.txt'], 'fire-and-forget'],
    ['clipboard', 'wait'],
  ])
})
test('AI cancellation/revocation aborts pending local work; late response never returns and concurrent calls deny', async t => {
  let resolve; let observed
  const env = await setup(t, { completeAI: (_prompt, signal) => { observed = signal; return new Promise(done => { resolve = done }) } })
  const controller = new AbortController(); const pending = env.call('ai.complete', { prompt: 'hello' }, controller.signal); pending.catch(() => {})
  await new Promise(done => setImmediate(done))
  await assert.rejects(() => env.call('ai.complete', { prompt: 'second' }), e => e.code === 'LIMIT_EXCEEDED')
  controller.abort(); await assert.rejects(pending, e => e.code === 'CANCELLED'); assert.equal(observed.aborted, true)
  resolve({ text: 'late' })
})
test('clipboard successful bounded write, foreground gesture check, and storage revocation before commit', async t => {
  const env = await setup(t)
  await env.call('clipboard.write', { text: 'x'.repeat(65536) }); assert.equal(env.writes[0].length, 65536)
  assert.equal(env.prompts.length, 0)
  await assert.rejects(() => env.call('clipboard.write', { text: 'x'.repeat(65537) }), e => e.code === 'LIMIT_EXCEEDED')
  for (let i = 1; i <= 8; i++) await env.call('clipboard.write', { text: 'safe-' + i })
  assert.equal(env.writes.length, 9)
  const bg = await setup(t, { hasForegroundGesture: () => false })
  await assert.rejects(() => bg.call('clipboard.write', { text: 'bg' }), e => e.code === 'USER_CANCELLED')
  const denied = await setup(t, {}, [])
  await assert.rejects(() => denied.call('clipboard.write', { text: 'no-grant' }), e => e.code === 'PERMISSION_DENIED')
  const original = env.manager.store.fs.atomicJson.bind(env.manager.store.fs)
  env.manager.store.fs.atomicJson = async (...args) => { env.authority.revoke(); return original(...args) }
  await assert.rejects(() => env.call('storage.set', { key: 'note', value: 'stale' }))
  assert.equal(await env.manager.store.readData(env.m.id, 'note'), null)
})
test('clipboard.history, readHistoryImage and context.activeWindow enforce permission and return frozen data', async t => {
  const samplePage = {
    entries: [{ seq: 3, kind: 'text', capturedAt: 1700000000000, sourceApp: 'Code.exe', text: 'copied' }],
    hasMore: false,
    latestSeq: 3,
  }
  const sampleWin = {
    processName: 'Code.exe',
    className: 'Chrome_WidgetWin_1',
    title: 'app.ts',
    pid: 2048,
    rect: { x: 10, y: 20, width: 1200, height: 800 },
  }
  const env = await setup(t, {
    hasForegroundGesture: () => false,
    clipboardHistory: async query => {
      assert.equal(query.limit, 10)
      return samplePage
    },
    clipboardReadHistoryImage: async (seq, thumbnail) => {
      assert.equal(seq, 3)
      assert.equal(thumbnail, true)
      return 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUg=='
    },
  }, ['clipboard.history.read'])
  // 首屏读取历史与缩略图无需前台手势
  assert.deepEqual(await env.call('clipboard.history', { limit: 10 }), samplePage)
  assert.match(await env.call('clipboard.readHistoryImage', { seq: 3, thumbnail: true }), /^data:image\/png;base64,/)
  // 未设置活动窗口时返回 null，设置后返回快照副本
  assert.equal(await env.call('context.activeWindow', null), null)
  env.service.setActiveWindow(sampleWin)
  assert.deepEqual(await env.call('context.activeWindow', null), sampleWin)
  // 未授权 clipboard.history.read 时拒绝
  const denied = await setup(t, {}, ['clipboard.write'])
  await assert.rejects(() => denied.call('clipboard.history', { limit: 5 }), e => e.code === 'PERMISSION_DENIED')
  await assert.rejects(() => denied.call('clipboard.readHistoryImage', { seq: 1 }), e => e.code === 'PERMISSION_DENIED')
})

test('Phase 2 capabilities enforce single-purpose permissions, foreground gestures, and typeText rolling quota', async t => {
  const calls = []
  const env = await setup(t, {
    keyboardTap: async (key, modifiers) => { calls.push(['tap', key, modifiers]) },
    typeText: async text => { calls.push(['type', text.length]) },
    mouseMove: async (x, y) => { calls.push(['move', x, y]) },
    mouseClick: async (button, double) => { calls.push(['click', button, double]) },
    getCursorPoint: async () => ({ x: 100, y: 200 }),
    getPixelColor: async (x, y) => ({ hex: '#FF00AA', r: 255, g: 0, b: 170, x, y }),
    startFileDrag: async (files, icon) => { calls.push(['drag', files, icon]) },
    getHostInfo: () => ({ appName: 'WebTools', appVersion: '0.1.0', protocolMajor: 1, platform: 'win32', arch: 'x64', supportedCapabilities: ['system.input.simulate', 'system.file.drag', 'plugin.navigation'], isDarkColors: false }),
    hideCurrentWindow: async () => { calls.push(['hide']) },
    returnToLauncher: async () => { calls.push(['launcher']) },
    redirectFeature: async input => { calls.push(['redirect', input.pluginId, input.featureId]) },
  }, ['system.input.simulate', 'system.screen.capture', 'system.file.drag', 'plugin.window.manage', 'plugin.navigation'])

  await env.call('system.keyboardTap', { key: 'a', modifiers: ['ctrl'] })
  await env.call('system.mouseMove', { x: 10, y: 20 })
  await env.call('system.mouseClick', { button: 'left', double: false })
  assert.deepEqual(await env.call('system.getCursorPoint', null), { x: 100, y: 200 })
  assert.deepEqual(await env.call('system.getPixelColor', { x: 100, y: 200 }), { hex: '#FF00AA', r: 255, g: 0, b: 170, x: 100, y: 200 })
  await env.call('files.startDrag', { files: ['D:\\demo.txt'] })
  assert.equal((await env.call('host.info', null)).appName, 'WebTools')
  await env.call('host.hideWindow', null)
  await env.call('host.returnToLauncher', null)
  await env.call('host.redirect', { pluginId: 'dev.webtools.ocr', featureId: 'scan' })

  // typeText 60 秒滚动 12,000 字符配额验证
  await env.call('system.typeText', { text: 'a'.repeat(4000) })
  await env.call('system.typeText', { text: 'b'.repeat(4000) })
  await env.call('system.typeText', { text: 'c'.repeat(4000) })
  await assert.rejects(() => env.call('system.typeText', { text: 'd' }), e => e.code === 'LIMIT_EXCEEDED')
  env.setNow(61_000)
  await env.call('system.typeText', { text: 'ok-after-window' })

  // 权限单一语义隔离：system.path.open 不能调 files.startDrag；plugin.window.manage 不能调 host.redirect；host.info 无需权限
  const wrongPerm = await setup(t, {
    startFileDrag: async () => {},
    redirectFeature: async () => {},
    getCursorPoint: async () => ({ x: 1, y: 2 }),
    getHostInfo: () => ({ appName: 'WebTools', appVersion: '0.1.0', protocolMajor: 1, platform: 'win32', arch: 'x64', supportedCapabilities: [], isDarkColors: false }),
  }, ['system.path.open', 'plugin.window.manage', 'system.screen.capture'])
  await assert.rejects(() => wrongPerm.call('files.startDrag', { files: ['D:\\demo.txt'] }), e => e.code === 'PERMISSION_DENIED')
  await assert.rejects(() => wrongPerm.call('host.redirect', { pluginId: 'dev.webtools.ocr', featureId: 'scan' }), e => e.code === 'PERMISSION_DENIED')
  // 仅授予 system.screen.capture 即可只读调用 getCursorPoint，且 host.info 零权限可调用
  assert.deepEqual(await wrongPerm.call('system.getCursorPoint', null), { x: 1, y: 2 })
  assert.equal((await wrongPerm.call('host.info', null)).protocolMajor, 1)

  // 无前台手势时写操作与退回搜索框均拦截
  const bg = await setup(t, {
    hasForegroundGesture: () => false,
    keyboardTap: async () => {},
    startFileDrag: async () => {},
    returnToLauncher: async () => {},
    redirectFeature: async () => {},
  }, ['system.input.simulate', 'system.file.drag', 'plugin.window.manage', 'plugin.navigation'])
  await assert.rejects(() => bg.call('system.keyboardTap', { key: 'a' }), e => e.code === 'USER_CANCELLED')
  await assert.rejects(() => bg.call('files.startDrag', { files: ['D:\\demo.txt'] }), e => e.code === 'USER_CANCELLED')
  await assert.rejects(() => bg.call('host.returnToLauncher', null), e => e.code === 'USER_CANCELLED')
  await assert.rejects(() => bg.call('host.redirect', { pluginId: 'dev.webtools.ocr', featureId: 'scan' }), e => e.code === 'USER_CANCELLED')
})

test('files.startDrag rejects UNC paths, extended device paths, traversal, ADS, and unsafe icon inputs', async t => {
  let called = 0
  const env = await setup(t, {
    hasForegroundGesture: () => true,
    startFileDrag: async () => { called++ },
  }, ['system.file.drag'])

  // UNC 路径、\\?\ 设备路径、\\.\ 设备路径、.. 穿越、盘符后 ADS 均必须被拒
  for (const badPath of [
    '\\\\attacker.example\\share\\secret.txt',
    '\\\\?\\C:\\x',
    '\\\\.\\NUL',
    'C:\\dir\\..\\secret.txt',
    'C:\\demo.txt:hidden',
  ]) {
    await assert.rejects(
      () => env.call('files.startDrag', { files: [badPath] }),
      e => e.code === 'INVALID_REQUEST',
      `path ${badPath} must be rejected`,
    )
  }

  // icon 仅允许合法 PNG DataURL，禁止本地/UNC 路径与畸形 DATA:image/png;base64,...
  for (const badIcon of [
    'C:\\evil.png',
    '\\\\attacker.example\\share\\icon.png',
    'DATA:image/png;base64,...',
  ]) {
    await assert.rejects(
      () => env.call('files.startDrag', { files: ['C:\\demo.txt'], icon: badIcon }),
      e => e.code === 'INVALID_REQUEST',
      `icon ${badIcon} must be rejected`,
    )
  }
  assert.equal(called, 0)

  // 合法本地盘符路径与大写前缀合法 Base64 DataURL 正常放行
  assert.equal(
    await env.call('files.startDrag', { files: ['C:\\demo.txt'], icon: 'DATA:image/png;base64,iVBORw0KGgo=' }),
    null,
  )
  assert.equal(called, 1)
})

test('host.redirect enforces redirectDepth >= 1 with REDIRECT_DEPTH_EXCEEDED and strips command gesture', async t => {
  const { EventEmitter } = await import('node:events')
  const { NodeCommandExecutionAdapter } = await import('./node-command-execution.ts')
  const { PluginRuntimeDiagnostics } = await import('./plugin-runtime-diagnostics.ts')
  const { validatePackageV3ForRuntime } = await import('./package-validator.ts')
  const { createWebFeatureAuthority } = await import('./web-feature-authority.ts')
  const { FeatureActivationService, FeaturePresentationRouter } = await import('../services/feature-activation.ts')

  const seenDepths = []
  const depth0 = await setup(t, {
    hasForegroundGesture: () => true,
    redirectFeature: async input => { seenDepths.push(input.depth) },
  }, ['plugin.navigation'])
  assert.equal(await depth0.call('host.redirect', { pluginId: 'dev.webtools.ocr', featureId: 'scan' }), null)
  assert.deepEqual(seenDepths, [0])

  // 模拟 redirectDepth = 1 的已重定向上下文：再次跳转必须拒绝返回 REDIRECT_DEPTH_EXCEEDED
  const depth1Caps = new WebHostCapabilities({
    authority: depth0.authority,
    store: {},
    redirectDepth: 1,
    isRuntimeCurrent: () => true,
    effects: {
      confirm: async () => true,
      hasForegroundGesture: () => true,
      isAIConfigured: async () => false,
      completeAI: async () => ({ text: '', outputTokens: 0 }),
      clipboardWrite: () => {},
      redirectFeature: async () => assert.fail('depth >= 1 must not invoke redirectFeature'),
    },
  })
  t.after(() => depth1Caps.dispose())
  await assert.rejects(
    () => depth1Caps.dispatch({ method: 'host.redirect', payload: { pluginId: 'dev.webtools.ocr', featureId: 'scan' } }, new AbortController().signal),
    e => e.code === 'REDIRECT_DEPTH_EXCEEDED',
  )

  // 验证经 FeatureActivationService.activate(redirectDepth: 1) 拉起的 node-command：
  // 1) 不整体禁用 command，只读 host.info 仍可执行；
  // 2) 强制 gesture = false（external.open 报 USER_CANCELLED）；
  // 3) 禁止再跳一次（host.redirect 报 REDIRECT_DEPTH_EXCEEDED）；
  // 4) activate(redirectDepth: 2) 直接报 REDIRECT_DEPTH_EXCEEDED。
  const cmdManifest = runtimeV3Manifest({
    runtime: { kind: 'node' },
    requestedCapabilities: ['external.open', 'plugin.navigation'],
    features: [{
      id: 'quick',
      title: 'Quick',
      entry: { kind: 'node-command', module: 'command.cjs' },
      presentation: { type: 'command' },
      requiredCapabilities: ['external.open', 'plugin.navigation'],
    }],
    runtimeFiles: [{ path: 'command.cjs', role: 'node-command', mediaType: 'text/javascript' }],
  })
  const cmdPkg = await validatePackageV3ForRuntime(runtimeV3Package(cmdManifest, [{ name: 'command.cjs', data: 'module.exports=()=>{}' }]), '0.1.0')
  const cmdAuthority = createWebFeatureAuthority(cmdPkg.snapshot, 'quick', () => true, () => {})
  const replies = []
  const child = new EventEmitter()
  child.postMessage = msg => {
    if (msg.type === 'start') {
      queueMicrotask(() => {
        child.emit('message', { type: 'capability', id: 1, method: 'host.info', payload: null })
        child.emit('message', { type: 'capability', id: 2, method: 'external.open', payload: { url: 'https://example.test' } })
        child.emit('message', { type: 'capability', id: 3, method: 'host.redirect', payload: { pluginId: 'dev.webtools.ocr', featureId: 'scan' } })
      })
    } else if (msg.type === 'capability-result') {
      replies.push(msg)
      if (replies.length === 3) queueMicrotask(() => child.emit('message', { type: 'completed' }))
    }
  }
  child.kill = () => { child.emit('exit', 0); return true }
  const commands = new NodeCommandExecutionAdapter({
    fork: () => { queueMicrotask(() => child.emit('spawn')); return child },
    resolve: async () => ({ pluginId: cmdManifest.id, packageHash: cmdPkg.hash, preloadPath: 'D:/isolated/command.cjs', preloadHash: 'a'.repeat(64), localDataPath: 'D:/isolated/data' }),
    capabilities: () => ({
      store: {},
      effects: {
        confirm: async () => true,
        isAIConfigured: async () => false,
        completeAI: async () => ({ text: '', outputTokens: 0 }),
        clipboardWrite: () => {},
        externalOpen: async () => assert.fail('redirected command must not receive foreground gesture'),
        redirectFeature: async () => assert.fail('redirected command must not chain redirect'),
        getHostInfo: () => ({ appName: 'WebTools', appVersion: '0.1.0', protocolMajor: 1, platform: 'win32', arch: 'x64', supportedCapabilities: [], isDarkColors: false }),
      },
    }),
    diagnostics: new PluginRuntimeDiagnostics([]),
    onOwnershipChanged() {},
    onCleanupFailed() {},
  })
  const router = new FeaturePresentationRouter({}, commands)
  const activation = new FeatureActivationService(
    async (_ref, dispatch) => ({ completion: dispatch(cmdAuthority, () => true) }),
    router,
  )

  const outcome = await activation.activate({
    ref: { pluginId: cmdManifest.id, featureId: 'quick' },
    surface: 'manager',
    redirectDepth: 1,
  })
  assert.equal(outcome.status, 'completed')
  const byId = new Map(replies.map(r => [r.id, r]))
  assert.equal(byId.get(1)?.ok, true)
  assert.equal(byId.get(2)?.ok, false)
  assert.equal(byId.get(2)?.code, 'USER_CANCELLED')
  assert.equal(byId.get(3)?.ok, false)
  assert.equal(byId.get(3)?.code, 'REDIRECT_DEPTH_EXCEEDED')

  await assert.rejects(
    () => activation.activate({ ref: { pluginId: cmdManifest.id, featureId: 'quick' }, surface: 'manager', redirectDepth: 2 }),
    e => e.code === 'REDIRECT_DEPTH_EXCEEDED',
  )
})

test('resolveRedirectTextContext selects target acceptedContexts source and rejects unsupported text targets', async () => {
  const { resolveRedirectTextContext } = await import('../services/feature-activation.ts')

  // 目标只接受 selected-text 时，>300 字符的长文本应成功匹配 selected-text
  const longText = '中'.repeat(500)
  const selectedCtx = resolveRedirectTextContext(
    [{ type: 'text', sources: ['selected-text'] }],
    longText,
  )
  assert.equal(selectedCtx.type, 'text')
  assert.equal(selectedCtx.source, 'selected-text')
  assert.equal(selectedCtx.text, longText)

  // 目标同时支持 launcher-input 且在 300 字符内时选中首个可用 source；超 300 字符按该 source 上限拒绝
  const launcherCtx = resolveRedirectTextContext(
    [{ type: 'text', sources: ['launcher-input', 'selected-text'] }],
    'hello',
  )
  assert.equal(launcherCtx.source, 'launcher-input')
  assert.throws(
    () => resolveRedirectTextContext([{ type: 'text', sources: ['launcher-input'] }], 'a'.repeat(301)),
    e => e.code === 'LIMIT_EXCEEDED',
  )

  // 目标不接受 text（如只接受 files 或 none）时必须拒绝并返回 CONTEXT_NOT_ACCEPTED
  assert.throws(
    () => resolveRedirectTextContext([{ type: 'files', sources: ['explorer-selection'] }], 'hello'),
    e => e.code === 'CONTEXT_NOT_ACCEPTED',
  )
  assert.throws(
    () => resolveRedirectTextContext([{ type: 'none', sources: [] }], 'hello'),
    e => e.code === 'CONTEXT_NOT_ACCEPTED',
  )
})

test('files.select supports open and save modes, returns null on save cancel, and enforces foreground gesture (#2)', async t => {
  const received = []
  let cancelSave = false
  const env = await setup(t, {
    hasForegroundGesture: () => true,
    choosePaths: async (kind, multiple, options) => {
      received.push({ kind, multiple, options })
      if (options?.mode === 'save') return cancelSave ? null : 'D:\\exports\\note.json'
      return ['D:\\imports\\a.txt']
    },
  }, ['system.file.select'])

  assert.deepEqual(
    await env.call('files.select', { mode: 'open', kind: 'file', multiple: true, title: 'Open Files', filters: [{ name: 'Text', extensions: ['txt'] }] }),
    ['D:\\imports\\a.txt'],
  )
  assert.equal(
    await env.call('files.select', { mode: 'save', defaultPath: 'note.json', title: 'Save Note', filters: [{ name: 'JSON', extensions: ['json'] }] }),
    'D:\\exports\\note.json',
  )
  cancelSave = true
  assert.equal(await env.call('files.select', { mode: 'save' }), null)
  assert.equal(received.length, 3)
  assert.equal(received[0].options.mode, 'open')
  assert.equal(received[1].options.mode, 'save')
  assert.equal(received[1].options.defaultPath, 'note.json')

  const bg = await setup(t, {
    hasForegroundGesture: () => false,
    choosePaths: async () => 'D:\\exports\\blocked.json',
  }, ['system.file.select'])
  await assert.rejects(() => bg.call('files.select', { mode: 'save', defaultPath: 'blocked.json' }), e => e.code === 'USER_CANCELLED')
})

test('files.showInFolder reuses system.path.open and shared isSafeLocalFilePath without requiring foreground gesture (#3a)', async t => {
  const { isSafeLocalFilePath, isSafeLocalDragFilePath } = await import('./web-host-capabilities.ts')
  assert.equal(isSafeLocalFilePath, isSafeLocalDragFilePath)

  const revealed = []
  const env = await setup(t, {
    hasForegroundGesture: () => false,
    showItemInFolder: path => { revealed.push(path) },
  }, ['system.path.open'])

  assert.equal(await env.call('files.showInFolder', { path: 'D:\\docs\\report.pdf' }), null)
  assert.deepEqual(revealed, ['D:\\docs\\report.pdf'])

  for (const badPath of [
    '\\\\attacker.example\\share\\file.txt',
    'C:\\docs\\report.pdf:hidden',
    'C:\\docs\\..\\secret.txt',
  ]) {
    await assert.rejects(() => env.call('files.showInFolder', { path: badPath }), e => e.code === 'INVALID_REQUEST')
  }
  assert.equal(revealed.length, 1)

  const denied = await setup(t, { showItemInFolder: () => {} }, ['system.file.select'])
  await assert.rejects(() => denied.call('files.showInFolder', { path: 'D:\\docs\\report.pdf' }), e => e.code === 'PERMISSION_DENIED')
})

test('files.trash enforces system.file.trash, foreground gesture, safe local paths, and maps trashItem errors to INVALID_REQUEST (#3b)', async t => {
  const trashed = []
  let failTrash = false
  const env = await setup(t, {
    hasForegroundGesture: () => true,
    trashItem: async path => {
      if (failTrash) throw new Error('ENOENT: missing file')
      trashed.push(path)
    },
  }, ['system.file.trash'])

  assert.equal(await env.call('files.trash', { path: 'D:\\temp\\draft.txt' }), null)
  assert.deepEqual(trashed, ['D:\\temp\\draft.txt'])

  // 非法路径与盘符根目录必须拒绝
  for (const badPath of [
    'C:\\',
    'D:/',
    '\\\\server\\share\\file.txt',
    'C:\\docs\\a.txt:hidden',
    'C:\\docs\\..\\secret.txt',
  ]) {
    await assert.rejects(() => env.call('files.trash', { path: badPath }), e => e.code === 'INVALID_REQUEST')
  }

  // shell.trashItem 抛错映射为 INVALID_REQUEST
  failTrash = true
  await assert.rejects(() => env.call('files.trash', { path: 'D:\\temp\\missing.txt' }), e => e.code === 'INVALID_REQUEST')
  assert.equal(trashed.length, 1)

  // 无前景手势返回 USER_CANCELLED
  const bg = await setup(t, { hasForegroundGesture: () => false, trashItem: async () => {} }, ['system.file.trash'])
  await assert.rejects(() => bg.call('files.trash', { path: 'D:\\temp\\draft.txt' }), e => e.code === 'USER_CANCELLED')

  // 无权限返回 PERMISSION_DENIED
  const denied = await setup(t, { trashItem: async () => {} }, ['system.path.open'])
  await assert.rejects(() => denied.call('files.trash', { path: 'D:\\temp\\draft.txt' }), e => e.code === 'PERMISSION_DENIED')
})

test('files.getIcon enforces system.file.icon, 64KB cap, 60/min rate limit, and safe local paths without gesture (#4)', async t => {
  const smallIcon = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUg=='
  const oversizedIcon = `data:image/png;base64,${'A'.repeat(66000)}`
  let returnOversized = false
  const env = await setup(t, {
    hasForegroundGesture: () => false,
    getFileIcon: async () => ({ dataUrl: returnOversized ? oversizedIcon : smallIcon }),
  }, ['system.file.icon'])

  // 正常返回（无需手势）
  assert.deepEqual(await env.call('files.getIcon', { path: 'D:\\apps\\tool.exe' }), { dataUrl: smallIcon })

  // 超过 64 KB 返回 null
  returnOversized = true
  assert.equal(await env.call('files.getIcon', { path: 'D:\\apps\\huge.exe' }), null)
  returnOversized = false

  // 非法路径拒绝（在限流计数前拦截）
  await assert.rejects(() => env.call('files.getIcon', { path: '\\\\server\\share\\a.exe' }), e => e.code === 'INVALID_REQUEST')

  // 限流：前 2 次已消耗，再连续 58 次成功，第 61 次触发 LIMIT_EXCEEDED
  for (let i = 0; i < 58; i++) {
    assert.deepEqual(await env.call('files.getIcon', { path: `D:\\apps\\f${i}.exe` }), { dataUrl: smallIcon })
  }
  await assert.rejects(() => env.call('files.getIcon', { path: 'D:\\apps\\f61.exe' }), e => e.code === 'LIMIT_EXCEEDED')

  // 窗口推进 60 秒后恢复
  env.setNow(60_001)
  assert.deepEqual(await env.call('files.getIcon', { path: 'D:\\apps\\after-window.exe' }), { dataUrl: smallIcon })

  // 无权限拒绝
  const denied = await setup(t, { getFileIcon: async () => ({ dataUrl: smallIcon }) }, ['system.path.open'])
  await assert.rejects(() => denied.call('files.getIcon', { path: 'D:\\apps\\tool.exe' }), e => e.code === 'PERMISSION_DENIED')
})

test('storage.secrets isolates per plugin, enforces 4KB/64KB quotas and key format, and excludes secrets from backup (#5)', async t => {
  const env = await setup(t, {}, ['plugin.storage.secrets', 'plugin.storage.read'])

  // 基本 set / get / list / delete
  assert.deepEqual(await env.call('storage.secrets.list', null), [])
  assert.equal(await env.call('storage.secrets.get', { key: 'api.token_1' }), null)
  assert.equal(await env.call('storage.secrets.set', { key: 'api.token_1', value: 's3cr3t-value' }), null)
  assert.equal(await env.call('storage.secrets.set', { key: 'db-pass.2', value: 'p@ssword' }), null)
  assert.equal(await env.call('storage.secrets.get', { key: 'api.token_1' }), 's3cr3t-value')
  // list 只返回排序后的键名数组，绝不返回值
  assert.deepEqual(await env.call('storage.secrets.list', null), ['api.token_1', 'db-pass.2'])

  // 明文备份导出不得包含 secrets
  const backup = await env.call('storage.backup.export', null)
  assert.equal(JSON.stringify(backup).includes('s3cr3t-value'), false)

  // 删除键
  assert.equal(await env.call('storage.secrets.delete', { key: 'api.token_1' }), null)
  assert.equal(await env.call('storage.secrets.get', { key: 'api.token_1' }), null)
  assert.deepEqual(await env.call('storage.secrets.list', null), ['db-pass.2'])

  // 非法 key 拒绝
  for (const badKey of ['ab', 'UPPER.key', 'bad key', 'bad\nkey', '__proto__', 'a'.repeat(65)]) {
    await assert.rejects(() => env.call('storage.secrets.set', { key: badKey, value: 'ok' }), e => e.code === 'INVALID_REQUEST')
  }

  // 单键超 4 KB (4096 UTF-8 bytes) 拒绝
  await assert.rejects(() => env.call('storage.secrets.set', { key: 'big.key', value: 'x'.repeat(4097) }), e => e.code === 'LIMIT_EXCEEDED')

  // 总配额超 64 KB (65536 UTF-8 bytes) 拒绝：写 16 个 4096 B 键（共 65536 B），第 17 个触发 LIMIT_EXCEEDED
  await env.call('storage.secrets.delete', { key: 'db-pass.2' })
  const chunk4k = 'a'.repeat(4096)
  for (let i = 0; i < 16; i++) {
    await env.call('storage.secrets.set', { key: `slot.${String(i).padStart(2, '0')}`, value: chunk4k })
  }
  await assert.rejects(() => env.call('storage.secrets.set', { key: 'slot.16', value: 'b' }), e => e.code === 'LIMIT_EXCEEDED')

  // 删除私有数据同步清理 secrets
  await env.manager.store.deletePrivateData(env.m.id)
  assert.deepEqual(await env.call('storage.secrets.list', null), [])

  // 无权限拒绝
  const denied = await setup(t, {}, ['plugin.storage.read', 'plugin.storage.write'])
  await assert.rejects(() => denied.call('storage.secrets.list', null), e => e.code === 'PERMISSION_DENIED')
})

test('capability tables strictly agree across SDK CAPABILITIES_V3, schema enum, V3_CAPABILITIES, and IMPLEMENTED_WEB_CAPABILITIES (26 items)', async () => {
  const { readFile } = await import('node:fs/promises')
  const { CAPABILITIES_V3 } = await import('webtools-plugin-sdk/manifest')
  const { V3_CAPABILITIES } = await import('./plugin-registry.ts')
  const { IMPLEMENTED_WEB_CAPABILITIES } = await import('./web-feature-authority.ts')
  const schemaV3 = JSON.parse(await readFile(new URL(import.meta.resolve('webtools-plugin-sdk/manifest.schema.v3.json')), 'utf8'))

  const expected = [...CAPABILITIES_V3].sort()
  assert.equal(expected.length, 26)
  assert.deepEqual([...schemaV3.$defs.capability.enum].sort(), expected)
  assert.deepEqual([...V3_CAPABILITIES].sort(), expected)
  assert.deepEqual([...IMPLEMENTED_WEB_CAPABILITIES].sort(), expected)
})

test('host.info.isDarkColors and files.getKnownPath enforce whitelist and system.path.open permission (#6)', async t => {
  const requestedNames = []
  const env = await setup(t, {
    getHostInfo: () => ({ appName: 'WebTools', appVersion: '0.1.0', protocolMajor: 1, platform: 'win32', arch: 'x64', supportedCapabilities: ['system.path.open'], isDarkColors: true }),
    getKnownPath: name => { requestedNames.push(name); return `C:\\Users\\demo\\${name}` },
  }, ['system.path.open'])

  const info = await env.call('host.info', null)
  assert.equal(info.isDarkColors, true)

  for (const name of ['desktop', 'downloads', 'documents', 'pictures', 'music', 'videos', 'temp']) {
    assert.equal(await env.call('files.getKnownPath', { name }), `C:\\Users\\demo\\${name}`)
  }
  assert.equal(requestedNames.length, 7)

  for (const bad of ['userData', 'appData', 'exe', 'home', 'logs']) {
    await assert.rejects(() => env.call('files.getKnownPath', { name: bad }), e => e.code === 'INVALID_REQUEST')
  }
  // 绕过 SDK 直接发 bridge 请求时，宿主自身闭集校验必须在调用 effects 前拒绝
  await assert.rejects(
    () => env.service.dispatch({ method: 'files.getKnownPath', payload: { name: 'userData' } }, new AbortController().signal),
    e => e.code === 'INVALID_REQUEST',
  )
  assert.equal(requestedNames.length, 7)

  const denied = await setup(t, { getKnownPath: name => `C:\\Users\\demo\\${name}` }, ['system.file.select'])
  await assert.rejects(() => denied.call('files.getKnownPath', { name: 'downloads' }), e => e.code === 'PERMISSION_DENIED')
})

test('ai.models, ai.stream, and context folder/browserUrl enforce permissions, abort, and 120s timeout (#7, #8)', async t => {
  const chunks = []
  let streamSignal
  const env = await setup(t, {
    hasForegroundGesture: () => true,
    listAIModels: async () => [{ id: 'gpt-4o-mini', providerId: 'openai', providerName: 'OpenAI', configured: true }],
    streamAI: async (_prompt, signal, onChunk) => {
      streamSignal = signal
      onChunk({ delta: 'hi ' })
      onChunk({ delta: 'there' })
      onChunk({ done: true })
      return { text: 'hi there' }
    },
  }, ['sharedAI.complete'])

  const models = await env.call('ai.models', null)
  assert.deepEqual(models, [{ id: 'gpt-4o-mini', providerId: 'openai', providerName: 'OpenAI', configured: true }])

  const res = await env.service.dispatch(
    { method: 'ai.stream', payload: { prompt: 'hello', streamId: 's-1' } },
    new AbortController().signal,
    chunk => chunks.push(chunk),
  )
  assert.deepEqual(res, { text: 'hi there' })
  assert.deepEqual(chunks, [
    { streamId: 's-1', delta: 'hi ' },
    { streamId: 's-1', delta: 'there' },
    { streamId: 's-1', done: true },
  ])
  assert.equal(streamSignal.aborted, false)

  // 权限撤销时 onRevoke 触发 dispose 并中止在途流
  let hungSignal
  const hungEnv = await setup(t, {
    hasForegroundGesture: () => true,
    streamAI: (_prompt, signal) => {
      hungSignal = signal
      return new Promise(() => {})
    },
  }, ['sharedAI.complete'])
  const pendingStream = hungEnv.service.dispatch(
    { method: 'ai.stream', payload: { prompt: 'hang', streamId: 's-2' } },
    new AbortController().signal,
  )
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(hungSignal.aborted, false)
  hungEnv.authority.revoke()
  assert.equal(hungSignal.aborted, true)
  await assert.rejects(() => pendingStream)

  // context.currentFolder / context.currentBrowserUrl 零新增权限，从 activeWindow 通道透传
  env.service.setActiveWindow({
    processName: 'explorer',
    className: 'CabinetWClass',
    title: 'WebTools',
    pid: 1001,
    rect: { x: 0, y: 0, width: 800, height: 600 },
    currentFolder: 'D:\\Projects\\WebTools',
    currentBrowserUrl: 'https://example.com/docs',
  })
  assert.equal(await env.call('context.currentFolder', null), 'D:\\Projects\\WebTools')
  assert.equal(await env.call('context.currentBrowserUrl', null), 'https://example.com/docs')
  // context.activeWindow 仍保持严格的 5 字段契约
  assert.deepEqual(Object.keys(await env.call('context.activeWindow', null)).sort(), ['className', 'pid', 'processName', 'rect', 'title'])
})
