import test from 'node:test'
import assert from 'node:assert/strict'
import { mkdtemp, rm, writeFile, readFile, readdir, rename, symlink, unlink } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { PluginManager } from './plugin-manager.ts'
import { verifyMaterializedRuntimePackage } from './plugin-package-installer.ts'
import { manifest, packageBytes, runtimeV3Manifest, runtimeV3Package, webManifest, webPackage } from './fixtures.mjs'
async function setup(t, options = {}) {
  const root = await mkdtemp(join(tmpdir(), 'webtools-plugin-manager-')); t.after(() => rm(root, { recursive: true, force: true }))
  const effects = []; const prompts = []
  const deps = { userData: root, hostVersion: '0.1.0', confirm: async request => { prompts.push(request); return true }, externalOpen: async url => { effects.push(['open', url]) }, clipboardWrite: text => { effects.push(['clipboard', text]) }, ai: { complete: async () => ({ text: 'answer', providerName: 'Mock', providerId: 'mock', model: 'mock' }), getDefaultProviderInfo: async () => ({ providerName: 'Mock', model: 'mock' }) }, ...options }
  const manager = new PluginManager(deps); await manager.initialize(); return { root, deps, manager, session: manager.session, effects, prompts }
}
const caps = ['manager.page', 'plugin.config.read', 'plugin.config.write', 'plugin.storage.read', 'plugin.storage.write', 'external.open', 'clipboard.write', 'sharedAI.complete']
function allManifest(extra = {}) { return manifest({ requestedCapabilities: caps, settings: [{ key: 'label', label: 'Label', type: 'text', minLength: 0, maxLength: 32, default: 'hello' }], actions: [{ id: 'get', type: 'plugin.config.read', key: 'label' }, { id: 'set', type: 'plugin.config.write', key: 'label' }, { id: 'read', type: 'plugin.storage.read', key: 'saved' }, { id: 'write', type: 'plugin.storage.write', key: 'saved' }, { id: 'open', type: 'external.open', url: 'https://example.org/' }, { id: 'copy', type: 'clipboard.write' }, { id: 'ai', type: 'sharedAI.complete' }], ...extra }) }
async function enabled(env, value = allManifest()) { const result = await env.manager.install(packageBytes(value), env.session); await env.manager.setEnabled(value.id, true, env.session); return (await env.manager.list())[0] }
function request(p, actionId, input = null) { return { pluginId: p.id, version: p.version, hash: p.hash, actionId, input } }
test('installed disable clears its temporary target synchronously before revoking authority', async t => {
  const events = []
  const env = await setup(t, { clearTemporaryWindowTarget: id => events.push(['clear', id]), closeFeatureWindows: async id => events.push(['close', id]) })
  const m = runtimeV3Manifest()
  await env.manager.install(runtimeV3Package(m), env.session)
  await env.manager.setEnabled(m.id, true, env.session)
  const dispatch = await env.manager.authorizeWebFeature({ pluginId: m.id, featureId: 'hello' }, env.session, authority => {
    authority.onRevoke(() => events.push(['revoke', m.id]))
  })
  await dispatch.completion
  events.length = 0
  const disabled = env.manager.setEnabled(m.id, false, env.session)
  assert.deepEqual(events[0], ['clear', m.id])
  assert.ok(events.findIndex(item => item[0] === 'revoke') > 0)
  await disabled
  assert.ok(events.findIndex(item => item[0] === 'close') > events.findIndex(item => item[0] === 'revoke'))
  env.manager.close()
})

test('Manager can stop installed plugin windows and commands without disabling the plugin', async t => {
  const closed = []
  const env = await setup(t, { closeFeatureWindows: async id => closed.push(id) })
  const m = runtimeV3Manifest()
  await env.manager.install(runtimeV3Package(m), env.session)
  await env.manager.setEnabled(m.id, true, env.session)
  let pendingAuthority
  const ticket = await env.manager.authorizeWebFeature({ pluginId: m.id, featureId: 'hello' }, env.session, async authority => { pendingAuthority = authority })
  await ticket.completion
  const stopped = env.manager.stopRuntime(m.id, env.session)
  assert.equal(pendingAuthority.isCurrent(), false, 'an activation waiting for old-window teardown must not recreate a stopped runtime')
  assert.deepEqual(await stopped, { stopped: true })
  assert.deepEqual(closed, [m.id])
  assert.equal((await env.manager.list()).find(item => item.id === m.id).enabled, true)
  const next = await env.manager.authorizeWebFeature({ pluginId: m.id, featureId: 'hello' }, env.session, async authority => {
    assert.equal(authority.isCurrent(), true); authority.revoke()
  })
  await next.completion
  await assert.rejects(env.manager.stopRuntime(m.id, 'stale'))
  env.manager.close()
})
test('first install is disabled/ungranted and repeated identical import is idempotent', async t => {
  const env = await setup(t); const bytes = packageBytes()
  const first = await env.manager.install(bytes, env.session); assert.equal(first.plugin.enabled, false); assert.deepEqual(first.plugin.granted, [])
  assert.equal((await env.manager.install(bytes, env.session)).outcome, 'already-installed')
  await assert.rejects(() => env.manager.getPages(first.plugin.id, env.session)); assert.equal(env.prompts.length, 1)
})
test('rejected adversarial packages leave installed registry, grants, and private data unchanged', async t => {
  const env = await setup(t)
  const preserved = await enabled(env, allManifest({ id: 'org.example.preserved' }))
  await env.manager.invoke(request(preserved, 'write', { value: { sentinel: 'preserve' } }), env.session)

  const registryPath = join(env.root, 'plugins', 'registry.json')
  const dataPath = join(env.root, 'plugins', 'data', `${preserved.id}.json`)
  const packagePath = join(env.root, 'plugins', 'packages', preserved.id, preserved.version)
  const registryBefore = await readFile(registryPath)
  const dataBefore = await readFile(dataPath)
  const rowsBefore = await env.manager.list()
  const packagesBefore = await readdir(packagePath)
  const dataFilesBefore = await readdir(join(env.root, 'plugins', 'data'))

  const malicious = [
    packageBytes(manifest({ id: 'org.example.attack' }), [{ name: '../escape.txt', data: 'outside' }]),
    packageBytes(manifest({ id: 'org.example.attack' }), [{ name: 'manifest.json', data: '{}' }]),
    packageBytes(manifest({ id: 'webtools.translation', type: 'builtin', builtin: true })),
    packageBytes(manifest({ id: 'org.example.attack', requestedCapabilities: ['filesystem.read'] })),
  ]
  for (const bytes of malicious) await assert.rejects(() => env.manager.install(bytes, env.session))

  assert.deepEqual(await env.manager.list(), rowsBefore)
  assert.deepEqual(await readFile(registryPath), registryBefore)
  assert.deepEqual(await readFile(dataPath), dataBefore)
  assert.deepEqual(await readdir(packagePath), packagesBefore)
  assert.deepEqual(await readdir(join(env.root, 'plugins', 'data')), dataFilesBefore)
  assert.deepEqual(await readdir(join(env.root, 'plugins', 'staging')), [])
  await assert.rejects(() => readFile(join(env.root, 'plugins', 'data', 'org.example.attack.json')), { code: 'ENOENT' })
})
test('retired v2 requires repack; authorized v3 replacement preserves private data without inheriting v1 grants', async t => {
  const env = await setup(t)
  const current = await enabled(env, allManifest({ id: 'org.example.preserved-v2' }))
  await env.manager.invoke(request(current, 'write', { value: { sentinel: 'preserve' } }), env.session)

  const registryPath = join(env.root, 'plugins', 'registry.json')
  const dataPath = join(env.root, 'plugins', 'data', `${current.id}.json`)
  const packageDirectory = join(env.root, 'plugins', 'packages', current.id, current.version)
  const registryBefore = await readFile(registryPath)
  const dataBefore = await readFile(dataPath)
  const packagesBefore = await readdir(packageDirectory)
  const rowsBefore = await env.manager.list()
  const promptCount = env.prompts.length

  const invalidUpdate = webPackage(webManifest({
    id: current.id,
    webBundle: { files: [] },
  }))
  await assert.rejects(() => env.manager.install(invalidUpdate, env.session), error => error.code === 'INVALID_FIELD')

  assert.deepEqual(await env.manager.list(), rowsBefore)
  assert.deepEqual(await readFile(registryPath), registryBefore)
  assert.deepEqual(await readFile(dataPath), dataBefore)
  assert.deepEqual(await readdir(packageDirectory), packagesBefore)
  assert.deepEqual(await readdir(join(env.root, 'plugins', 'staging')), [])
  assert.equal(env.prompts.length, promptCount, 'validation/rejection occurs before install consent')
  assert.deepEqual((await env.manager.invoke(request(current, 'read'), env.session)).value, { sentinel: 'preserve' })
  await assert.rejects(() => env.manager.install(webPackage(webManifest({ id: current.id, version: '2.0.0' })), env.session), error => error.code === 'INCOMPATIBLE_PLUGIN')
  assert.deepEqual(await env.manager.list(), rowsBefore, 'retired v2 is not registered')
  assert.deepEqual(await readFile(dataPath), dataBefore)
  const replacement = await env.manager.install(runtimeV3Package(runtimeV3Manifest({ id: current.id, version: '2.0.0' })), env.session)
  assert.equal(replacement.plugin.manifestVersion, 3)
  assert.deepEqual(replacement.plugin.granted, [])
  assert.deepEqual(await readFile(dataPath), dataBefore)
  await assert.rejects(() => env.manager.getPages(current.id, env.session))
})
test('conflicting hash and downgrade require separate consent; upgrade retains rollback and data', async t => {
  const env = await setup(t); let p = await enabled(env)
  await env.manager.invoke(request(p, 'write', { value: { retained: true } }), env.session)
  const replacement = packageBytes(allManifest({ description: 'Different' }))
  env.deps.confirm = async () => false
  assert.equal((await env.manager.install(replacement, env.session)).outcome, 'cancelled'); assert.equal((await env.manager.list())[0].hash, p.hash)
  env.deps.confirm = async () => true
  await env.manager.install(packageBytes(allManifest({ version: '2.0.0' })), env.session)
  p = (await env.manager.list())[0]; assert.equal(p.version, '2.0.0'); assert.equal(p.installedVersions.length, 2)
  assert.deepEqual((await env.manager.invoke(request(p, 'read'), env.session)).value, { retained: true })
  env.deps.confirm = async () => false
  assert.equal((await env.manager.install(packageBytes(allManifest()), env.session)).outcome, 'cancelled')
  assert.equal((await env.manager.list())[0].version, '2.0.0')
})
test('version consent and install result report current/incoming version and capability changes', async t => {
  const env = await setup(t)
  const original = manifest({ requestedCapabilities: ['manager.page', 'clipboard.write'], actions: [{ id: 'copy', type: 'clipboard.write' }] })
  await env.manager.install(packageBytes(original), env.session)
  await env.manager.setEnabled(original.id, true, env.session)

  const incoming = manifest({ version: '2.0.0', requestedCapabilities: ['manager.page', 'sharedAI.complete'], actions: [{ id: 'ai', type: 'sharedAI.complete' }] })
  const result = await env.manager.install(packageBytes(incoming), env.session)
  const consent = env.prompts.filter(prompt => prompt.kind === 'install').at(-1)

  assert.deepEqual(consent.versionChange, {
    kind: 'upgrade', currentVersion: '1.0.0', incomingVersion: '2.0.0',
    addedCapabilities: ['sharedAI.complete'], removedCapabilities: ['clipboard.write'], reauthorizationRequired: true,
  })
  assert.equal(result.change.kind, 'upgrade')
  assert.equal(result.plugin.status, 'needs-permission')
})
test('failed registry commit rolls back activation and removes new staged/package bytes', async t => {
  const env = await setup(t); const p = await enabled(env)
  const save = env.manager.registry.save.bind(env.manager.registry); env.manager.registry.save = async () => { throw new Error('simulated write failure') }
  await assert.rejects(() => env.manager.install(packageBytes(allManifest({ version: '2.0.0' })), env.session))
  env.manager.registry.save = save
  assert.equal((await env.manager.list())[0].hash, p.hash); assert.deepEqual(await readdir(join(env.root, 'plugins', 'staging')), [])
  assert.equal((await env.manager.invoke(request(p, 'get'), env.session)).value, 'hello')
})
test('permission, declaration, exact version/hash and closed action inputs enforced in Main', async t => {
  const env = await setup(t); const result = await env.manager.install(packageBytes(allManifest()), env.session); const p = result.plugin
  await assert.rejects(() => env.manager.invoke(request(p, 'open'), env.session))
  await env.manager.setEnabled(p.id, true, env.session)
  for (const r of [request(p, 'undeclared'), { ...request(p, 'get'), hash: '0'.repeat(64) }, request(p, 'open', { url: 'https://other.example/' }), request(p, 'set', { value: 42 }), request(p, 'copy', { text: 'ok', otherPluginId: 'org.other' })]) await assert.rejects(() => env.manager.invoke(r, env.session))
  await env.manager.invoke(request(p, 'open'), env.session); assert.deepEqual(env.effects, [['open', 'https://example.org/']])
  await env.manager.setGrants(p.id, ['manager.page'], env.session)
  await assert.rejects(() => env.manager.invoke(request(p, 'open'), env.session)); assert.equal(env.effects.length, 1)
})
test('sensitive action refusal/reload discards pending consent and performs no effect', async t => {
  const env = await setup(t); const p = await enabled(env)
  env.deps.confirm = async () => false; assert.deepEqual(await env.manager.invoke(request(p, 'copy', { text: 'text' }), env.session), { status: 'cancelled' }); assert.equal(env.effects.length, 0)
  let release; env.deps.confirm = () => new Promise(resolve => { release = resolve })
  const invocation = env.manager.invoke(request(p, 'open'), env.session); await until(() => release)
  env.manager.beginSession(); release(true)
  assert.deepEqual(await invocation, { status: 'cancelled' }); assert.equal(env.effects.length, 0)
})
async function until(condition) { for (let i = 0; i < 500; i++) { if (condition()) return; await new Promise(resolve => setTimeout(resolve, 2)) } throw new Error('test checkpoint timeout') }
test('pending upgrade cannot reactivate after disable or revoke intent, including session restore', async t => {
  for (const mode of ['disable', 'revoke']) {
    const env = await setup(t); const p = await enabled(env); let consent; let releaseFlush; let flushCalls = 0
    env.deps.confirm = () => new Promise(resolve => { consent = resolve })
    const upgrading = env.manager.install(packageBytes(allManifest({ version: '2.0.0' })), env.session); upgrading.catch(() => {}); await until(() => consent)
    const flush = env.manager.store.flush.bind(env.manager.store)
    env.manager.store.flush = async () => { if (++flushCalls === 1) await new Promise(resolve => { releaseFlush = resolve }); await flush() }
    const stopping = mode === 'disable' ? env.manager.setEnabled(p.id, false, env.session) : env.manager.setGrants(p.id, ['manager.page'], env.session)
    consent(true); await assert.rejects(upgrading, error => error.code === 'INTENT_SUPERSEDED'); await until(() => releaseFlush)
    const upgraded = (await env.manager.list())[0]
    assert.equal(upgraded.version, '1.0.0', 'superseded replacement must retain the previous package')
    await assert.rejects(() => env.manager.invoke(request(upgraded, 'get'), env.session))
    assert.notEqual(upgraded.status, 'active')
    // Restoration is queued too; it must not reopen access after the stop commits.
    const restore = env.manager.restoreSession(); releaseFlush(); await stopping; await restore
    await assert.rejects(() => env.manager.invoke(request(upgraded, 'get'), env.session))
  }
})
test('valid registry reconciles verified crash orphans without changing an active selection', async t => {
  const env = await setup(t); const p = await enabled(env)
  const { createHash } = await import('node:crypto'); const { mkdir } = await import('node:fs/promises')
  for (const m of [allManifest({ version: '2.0.0' }), manifest({ id: 'org.example.orphan' })]) {
    const bytes = packageBytes(m); const hash = createHash('sha256').update(bytes).digest('hex')
    const dir = join(env.root, 'plugins', 'packages', m.id, m.version); await mkdir(dir, { recursive: true }); await writeFile(join(dir, `${hash}.wtplugin`), bytes)
  }
  const restarted = new PluginManager(env.deps); await restarted.initialize(); const rows = await restarted.list()
  const existing = rows.find(row => row.id === p.id); assert.equal(existing.hash, p.hash); assert.equal(existing.status, 'active'); assert.equal(existing.installedVersions.length, 2)
  const orphan = rows.find(row => row.id === 'org.example.orphan'); assert.ok(orphan); assert.equal(orphan.enabled, false); assert.deepEqual(orphan.granted, []); assert.equal(orphan.errorCode, 'REGISTRY_RECOVERED')
  const again = new PluginManager(env.deps); await again.initialize(); assert.equal((await again.list()).find(row => row.id === orphan.id).errorCode, 'REGISTRY_RECOVERED')
})
test('AI preview, one concurrency slot, rate quota and no credentials in response', async t => {
  let finish; let calls = 0; const ai = { getDefaultProviderInfo: async () => ({ providerName: 'Mock', model: 'model' }), complete: async (messages, signal, tokens) => { calls++; assert.equal(tokens, 2048); return new Promise(resolve => { finish = () => resolve({ text: 'safe', apiKey: 'not-exposed', endpoint: 'not-exposed' }) }) } }
  const env = await setup(t, { ai }); const p = await enabled(env); const r = request(p, 'ai', { messages: [{ role: 'user', content: 'exact preview text' }] })
  const invocation = env.manager.invoke(r, env.session); await until(() => finish)
  await assert.rejects(() => env.manager.invoke(r, env.session), error => error.code === 'AI_BUSY')
  assert.ok(env.prompts.some(prompt => prompt.kind === 'ai' && prompt.preview.includes('exact preview text')))
  finish(); assert.deepEqual(await invocation, { status: 'success', value: { text: 'safe' } })
  env.deps.ai.complete = async () => ({ text: 'safe' })
  for (let i = 0; i < 4; i++) await env.manager.invoke(r, env.session)
  await assert.rejects(() => env.manager.invoke(r, env.session), error => error.code === 'AI_RATE_LIMIT'); assert.equal(calls, 1)
})
test('disable/revoke/uninstall/Manager close abort AI and ignore noncooperative late responses', async t => {
  for (const stop of ['disable', 'revoke', 'uninstall', 'close']) {
    let finish; let signal
    const env = await setup(t, { ai: { getDefaultProviderInfo: async () => ({ providerName: 'Mock', model: 'm' }), complete: async (_, s) => { signal = s; return new Promise(resolve => { finish = () => resolve({ text: 'late' }) }) } } })
    const p = await enabled(env); const invocation = env.manager.invoke(request(p, 'ai', { messages: [{ role: 'user', content: 'hello' }] }), env.session); await until(() => finish)
    if (stop === 'disable') await env.manager.setEnabled(p.id, false, env.session)
    if (stop === 'revoke') await env.manager.setGrants(p.id, ['manager.page'], env.session)
    if (stop === 'uninstall') await env.manager.uninstall(p.id, env.session)
    if (stop === 'close') env.manager.close()
    assert.equal(signal.aborted, true); assert.deepEqual(await invocation, { status: 'cancelled' }); finish()
  }
})
test('restart restores enabled valid packages, corruption recovery disables and tampering is rejected', async t => {
  const env = await setup(t); const p = await enabled(env)
  const restarted = new PluginManager(env.deps); await restarted.initialize(); assert.equal((await restarted.list())[0].status, 'active')
  await writeFile(join(env.root, 'plugins', 'registry.json'), '{broken')
  const recovery = new PluginManager(env.deps); await recovery.initialize(); assert.equal((await recovery.list())[0].enabled, false); assert.deepEqual((await recovery.list())[0].granted, [])
  const archive = join(env.root, 'plugins', 'packages', p.id, p.version, `${p.hash}.wtplugin`); await writeFile(archive, packageBytes(allManifest({ name: 'Tampered' })))
  await assert.rejects(() => restarted.invoke(request(p, 'get'), restarted.session)); assert.equal((await restarted.list())[0].enabled, false)
})
test('private data retained by default, explicitly deleted independently and serialized uninstall/install', async t => {
  const env = await setup(t); let p = await enabled(env); await env.manager.invoke(request(p, 'write', { value: 'saved' }), env.session)
  env.deps.confirm = async request => request.kind !== 'delete-data'
  assert.equal((await env.manager.uninstall(p.id, env.session)).removed, true)
  assert.ok(await readFile(join(env.root, 'plugins', 'data', `${p.id}.json`)))
  p = await enabled(env); assert.equal((await env.manager.invoke(request(p, 'read'), env.session)).value, 'saved')
  env.deps.confirm = async () => true
  await Promise.all([env.manager.uninstall(p.id, env.session), env.manager.install(packageBytes(allManifest()), env.session)])
  assert.equal((await env.manager.list()).length, 1); assert.equal((await env.manager.list())[0].enabled, false)
  await assert.rejects(() => readFile(join(env.root, 'plugins', 'data', `${p.id}.json`)))
})
test('compatible upgrade defaults, new capabilities require grants, and incompatible config rolls back', async t => {
  const env = await setup(t); const p = await enabled(env)
  await env.manager.invoke(request(p, 'set', { value: 'long-value' }), env.session)
  await assert.rejects(() => env.manager.install(packageBytes(allManifest({ version: '2.0.0', settings: [{ key: 'label', label: 'L', type: 'text', minLength: 0, maxLength: 2, default: '' }] })), env.session), error => error.code === 'CONFIG_INCOMPATIBLE')
  assert.equal((await env.manager.list())[0].version, '1.0.0')
  const second = manifest({ id: 'org.example.minimal' }); await env.manager.install(packageBytes(second), env.session); await env.manager.setEnabled(second.id, true, env.session)
  await env.manager.install(packageBytes({ ...second, version: '2.0.0', requestedCapabilities: ['manager.page', 'external.open'], actions: [{ id: 'open', type: 'external.open', url: 'https://example.org/' }] }), env.session)
  assert.equal((await env.manager.list()).find(p => p.id === second.id).status, 'needs-permission')
})
test('disabling immediately blocks new calls even when another mutation waits for consent', async t => {
  const env = await setup(t); const p = await enabled(env); let release
  env.deps.confirm = () => new Promise(resolve => { release = resolve })
  const install = env.manager.install(packageBytes(allManifest({ version: '2.0.0' })), env.session); install.catch(() => {}); await until(() => release)
  const disable = env.manager.setEnabled(p.id, false, env.session)
  await assert.rejects(() => env.manager.invoke(request(p, 'get'), env.session))
  release(true); await assert.rejects(install, error => error.code === 'INTENT_SUPERSEDED'); await disable
  assert.equal((await env.manager.list())[0].enabled, false)
})
test('late configuration writes cannot bypass upgraded schema compatibility', async t => {
  const env = await setup(t); const p = await enabled(env); let resolvePause; let writing = false
  const flush = env.manager.store.flush.bind(env.manager.store)
  env.manager.store.flush = async () => { writing = true; await new Promise(resolve => { resolvePause = resolve }); return flush() }
  const upgrading = env.manager.install(packageBytes(allManifest({ version: '2.0.0', settings: [{ key: 'label', label: 'L', type: 'text', minLength: 0, maxLength: 8, default: '' }] })), env.session)
  await until(() => writing)
  await assert.rejects(() => env.manager.invoke(request(p, 'set', { value: 'long-value' }), env.session))
  resolvePause(); await upgrading
  assert.equal((await env.manager.list())[0].version, '2.0.0')
})
test('AI aborts after 60 seconds and rejects provider changes after preview', async t => {
  let invoked = false
  const env = await setup(t, { ai: { getDefaultProviderInfo: async () => ({ providerName: 'Mock', model: 'm', identity: 'initial' }), complete: async () => { invoked = true; return new Promise(() => {}) } } })
  const p = await enabled(env)
  env.deps.confirm = async () => { env.deps.ai.getDefaultProviderInfo = async () => ({ providerName: 'Changed', model: 'new', identity: 'changed' }); return true }
  await assert.rejects(() => env.manager.invoke(request(p, 'ai', { messages: [{ role: 'user', content: 'hello' }] }), env.session)); assert.equal(invoked, false)
  env.deps.confirm = async () => true
  const { DeclarativeRuntime } = await import('./declarative-runtime.ts'); const { PermissionBroker } = await import('./permission-broker.ts'); const { parseManifest } = await import('./manifest.ts')
  const runtime = new DeclarativeRuntime(parseManifest(Buffer.from(JSON.stringify(allManifest())), '0.1.0'), p.hash, new Map())
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const call = runtime.invoke('ai', { messages: [{ role: 'user', content: 'hello' }] }, new PermissionBroker(env.deps), env.manager.store, () => true)
  const outcome = assert.rejects(call, error => error.code === 'AI_TIMEOUT')
  for (let i = 0; i < 20 && !invoked; i++) await Promise.resolve()
  assert.equal(invoked, true); t.mock.timers.tick(60_000); await outcome; t.mock.timers.reset()
})

test('declarative pages project safe config values and declaration-bound action keys', async t => {
  const env = await setup(t); const p = await enabled(env)
  await env.manager.invoke(request(p, 'set', { value: 'saved value' }), env.session)
  const page = await env.manager.getPages(p.id, env.session)
  assert.deepEqual(page.config, { label: 'saved value' })
  assert.ok(page.actions.some(action => action.id === 'set' && action.key === 'label'))
  assert.equal(JSON.stringify(page).includes(env.root), false)
})

test('Feature invocation revalidates current v1 page authority and dispatches only the validated route', async t => {
  const env = await setup(t)
  const plugin = await enabled(env, manifest({ id: 'org.example.feature-invoke', entry: { pageId: 'home', label: 'Current Home' } }))
  const ref = { pluginId: plugin.id, featureId: 'legacy-manager-page' }
  let dispatched
  const ticket = await env.manager.authorizeAndDispatchFeature(ref, env.session, feature => {
    dispatched = feature
    return Promise.resolve()
  })
  await ticket.completion
  assert.equal(dispatched.sourceKind, 'declarative')
  assert.equal(dispatched.ref.pluginId, plugin.id)
  assert.equal(dispatched.resolvedEntry.pageId, 'home')
  assert.equal(dispatched.resolvedEntry.kind, 'declarative-compatibility')
  await assert.rejects(() => env.manager.authorizeAndDispatchFeature({ ...ref, featureId: 'translate-text' }, env.session, () => Promise.resolve()), error => error.code === 'INVALID_INPUT')
})

test('stale Feature refs reject after disable, grant revoke, uninstall, or package integrity failure', async t => {
  for (const mutation of ['disable', 'revoke', 'uninstall', 'integrity']) {
    const env = await setup(t)
    const plugin = await enabled(env, manifest({ id: `org.example.stale${mutation}` }))
    const ref = { pluginId: plugin.id, featureId: 'legacy-manager-page' }
    if (mutation === 'disable') await env.manager.setEnabled(plugin.id, false, env.session)
    if (mutation === 'revoke') await env.manager.setGrants(plugin.id, [], env.session)
    if (mutation === 'uninstall') await env.manager.uninstall(plugin.id, env.session)
    if (mutation === 'integrity') await writeFile(join(env.root, 'plugins', 'packages', plugin.id, plugin.version, `${plugin.hash}.wtplugin`), 'tampered')
    let dispatchCount = 0
    await assert.rejects(() => env.manager.authorizeAndDispatchFeature(ref, env.session, () => { dispatchCount++; return Promise.resolve() }))
    assert.equal(dispatchCount, 0, `${mutation} must not invoke a stale route`)
  }
})

test('a permission change during integrity revalidation blocks dispatch before the serialized boundary releases', async t => {
  const env = await setup(t)
  const plugin = await enabled(env, manifest({ id: 'org.example.feature-race' }))
  const originalRead = env.manager.fs.read.bind(env.manager.fs)
  let reachedRead
  let releaseRead
  const readReached = new Promise(resolve => { reachedRead = resolve })
  const readGate = new Promise(resolve => { releaseRead = resolve })
  let pause = true
  env.manager.fs.read = async (...args) => {
    if (pause && args[0].startsWith(`packages/${plugin.id}/`)) { pause = false; reachedRead(); await readGate }
    return originalRead(...args)
  }
  let dispatchCount = 0
  const invocation = env.manager.authorizeAndDispatchFeature({ pluginId: plugin.id, featureId: 'legacy-manager-page' }, env.session, () => { dispatchCount++; return Promise.resolve() })
  await readReached
  const revoke = env.manager.setGrants(plugin.id, [], env.session)
  releaseRead()
  await assert.rejects(invocation)
  await revoke
  assert.equal(dispatchCount, 0)
})

test('AI review returns the complete exact request and only confirms once through Main', async t => {
  let sent; let provider = { providerName: 'Mock Provider', model: 'mock-model', identity: 'selected-provider-and-model' }
  const env = await setup(t, { ai: { getDefaultProviderInfo: async () => provider, complete: async messages => { sent = messages; return { text: 'reviewed answer', apiKey: 'must-not-leak' } } } })
  const p = await enabled(env); const input = { messages: [{ role: 'user', content: `exact preview ${'x'.repeat(30_000)}` }] }
  const review = await env.manager.prepareAIReview(request(p, 'ai', input), env.session)
  assert.equal(review.messages[0].content, input.messages[0].content)
  assert.equal(review.providerName, 'Mock Provider'); assert.equal(review.model, 'mock-model')
  assert.equal(review.characterCount, input.messages[0].content.length)
  assert.equal(JSON.stringify(review).includes('selected-provider-and-model'), false)
  assert.equal(JSON.stringify(review).includes('must-not-leak'), false)
  assert.deepEqual(sent, undefined)
  assert.deepEqual(await env.manager.confirmAIReview(review.reviewId, env.session), { status: 'success', value: { text: 'reviewed answer' } })
  assert.deepEqual(sent, input.messages)
  await assert.rejects(() => env.manager.confirmAIReview(review.reviewId, env.session), error => error.code === 'USER_CONFIRMATION_REQUIRED')
})

test('AI review expires, cancels, and fails closed when provider or plugin identity changes', async t => {
  let now = 1_000; let calls = 0; let provider = { providerName: 'Mock', model: 'one', identity: 'one' }
  const env = await setup(t, { now: () => now, ai: { getDefaultProviderInfo: async () => provider, complete: async () => { calls++; return { text: 'sent' } } } })
  const p = await enabled(env); const r = request(p, 'ai', { messages: [{ role: 'user', content: 'review me' }] })
  const expired = await env.manager.prepareAIReview(r, env.session); now += 120_001
  await assert.rejects(() => env.manager.confirmAIReview(expired.reviewId, env.session), error => error.code === 'USER_CONFIRMATION_REQUIRED')
  assert.equal(calls, 0)
  now = 2_000; const cancelled = await env.manager.prepareAIReview(r, env.session)
  assert.deepEqual(await env.manager.cancelAIReview(cancelled.reviewId, env.session), { cancelled: true })
  await assert.rejects(() => env.manager.confirmAIReview(cancelled.reviewId, env.session), error => error.code === 'USER_CONFIRMATION_REQUIRED')
  const changedProvider = await env.manager.prepareAIReview(r, env.session); provider = { providerName: 'Mock', model: 'two', identity: 'two' }
  await assert.rejects(() => env.manager.confirmAIReview(changedProvider.reviewId, env.session), error => error.code === 'USER_CONFIRMATION_REQUIRED')
  assert.equal(calls, 0)
  provider = { providerName: 'Mock', model: 'one', identity: 'one' }; const disabled = await env.manager.prepareAIReview(r, env.session)
  await env.manager.setEnabled(p.id, false, env.session)
  await assert.rejects(() => env.manager.confirmAIReview(disabled.reviewId, env.session), error => error.code === 'USER_CONFIRMATION_REQUIRED')
  assert.equal(calls, 0)
})
test('expired AI review drops its pending request without waiting for confirmation', async t => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  t.after(() => t.mock.timers.reset())
  let now = 1_000
  const env = await setup(t, { now: () => now })
  const p = await enabled(env)
  const review = await env.manager.prepareAIReview(request(p, 'ai', { messages: [{ role: 'user', content: 'large request to release' }] }), env.session)
  assert.equal(env.manager.pendingAIReviews.size, 1)

  now += 120_001
  t.mock.timers.tick(120_000)

  assert.equal(env.manager.pendingAIReviews.size, 0)
  env.manager.close()
})
test('AI review generations are pruned after cancellation and cancelled imports', async t => {
  const env = await setup(t)
  const p = await enabled(env)
  const review = await env.manager.prepareAIReview(request(p, 'ai', { messages: [{ role: 'user', content: 'cancel me' }] }), env.session)
  assert.equal(env.manager.reviewGenerations.size, 1)
  await env.manager.cancelAIReview(review.reviewId, env.session)
  assert.equal(env.manager.reviewGenerations.size, 0)

  env.deps.confirm = async () => false
  for (let i = 0; i < 30; i++) {
    const candidate = manifest({ id: `org.example.cancel${i}` })
    assert.equal((await env.manager.install(packageBytes(candidate), env.session)).outcome, 'cancelled')
  }
  assert.equal(env.manager.reviewGenerations.size, 0)
  env.manager.close()
})
test('AI review generation remains during preparation and is pruned after invalidation', async t => {
  let releaseProvider
  const env = await setup(t, { ai: { getDefaultProviderInfo: () => new Promise(resolve => { releaseProvider = resolve }), complete: async () => ({ text: 'unused' }) } })
  const p = await enabled(env)
  const pending = env.manager.prepareAIReview(request(p, 'ai', { messages: [{ role: 'user', content: 'stale review' }] }), env.session)
  await until(() => releaseProvider)
  await env.manager.setEnabled(p.id, false, env.session)
  assert.equal(env.manager.reviewGenerations.size, 1)
  releaseProvider({ providerName: 'Mock', model: 'model' })
  await assert.rejects(pending, error => error.code === 'USER_CONFIRMATION_REQUIRED')
  assert.equal(env.manager.reviewGenerations.size, 0)
  env.manager.close()
})
test('AI timeout measures provider work, and cancelled lookup never opens a late preview', async t => {
  const env = await setup(t); const p = await enabled(env)
  let infoReady; let prompts = 0
  env.deps.ai.getDefaultProviderInfo = () => new Promise(resolve => { infoReady = resolve })
  env.deps.confirm = async () => { prompts++; return true }
  const pending = env.manager.invoke(request(p, 'ai', { messages: [{ role: 'user', content: 'hello' }] }), env.session)
  await until(() => infoReady); await env.manager.setEnabled(p.id, false, env.session)
  infoReady({ providerName: 'Mock', model: 'm' }); await pending
  for (let i = 0; i < 20; i++) await Promise.resolve()
  assert.equal(prompts, 0)
  const { DeclarativeRuntime } = await import('./declarative-runtime.ts'); const { PermissionBroker } = await import('./permission-broker.ts'); const { parseManifest } = await import('./manifest.ts')
  env.deps.ai.getDefaultProviderInfo = async () => ({ providerName: 'Mock', model: 'm' })
  let consent; let invoked = false
  env.deps.confirm = () => new Promise(resolve => { consent = resolve })
  env.deps.ai.complete = async () => { invoked = true; return { text: 'safe' } }
  const runtime = new DeclarativeRuntime(parseManifest(Buffer.from(JSON.stringify(allManifest())), '0.1.0'), p.hash, new Map())
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const call = runtime.invoke('ai', { messages: [{ role: 'user', content: 'hello' }] }, new PermissionBroker(env.deps), env.manager.store, () => true)
  for (let i = 0; i < 20 && !consent; i++) await Promise.resolve()
  t.mock.timers.tick(60_000); assert.equal(invoked, false); consent(true)
  assert.deepEqual(await call, { status: 'success', value: { text: 'safe' } }); t.mock.timers.reset()
})

test('cached v3 web plugin skips redundant archive parsing while still rejecting on-disk .wtplugin tampering', async t => {
  const env = await setup(t)
  const m = runtimeV3Manifest({ id: 'org.example.web-cached' })
  await env.manager.install(runtimeV3Package(m), env.session)
  await env.manager.setEnabled(m.id, true, env.session)
  const summary = (await env.manager.list()).find(item => item.id === m.id)

  const seenSnapshots = []
  for (let i = 0; i < 2; i++) {
    const dispatch = await env.manager.authorizeWebFeature({ pluginId: m.id, featureId: 'hello' }, env.session, authority => {
      seenSnapshots.push(authority.snapshot)
      authority.revoke()
    })
    await dispatch.completion
  }
  assert.equal(seenSnapshots.length, 2)
  assert.equal(seenSnapshots[0], seenSnapshots[1], 'warm cache should reuse validated v3 snapshot instance')

  await writeFile(join(env.root, 'plugins', 'packages', m.id, summary.version, `${summary.hash}.wtplugin`), 'tampered')
  await assert.rejects(
    () => env.manager.authorizeWebFeature({ pluginId: m.id, featureId: 'hello' }, env.session, () => Promise.resolve()),
    error => error.code === 'INTEGRITY_FAILED',
  )
  env.manager.close()
})

test('resolveNodeRuntimePaths rejects junction replacements after authorization even on a preload hash hit', async t => {
  const env = await setup(t)
  const m = runtimeV3Manifest({
    runtime: { kind: 'node', preload: 'runtime/preload.cjs' },
    compatibility: { platforms: ['win32'], architectures: ['x64'], nodeAbi: process.versions.modules },
    runtimeFiles: [
      { path: 'web/index.html', role: 'web', mediaType: 'text/html' },
      { path: 'runtime/preload.cjs', role: 'node-preload', mediaType: 'text/javascript' },
    ],
  })
  await env.manager.install(runtimeV3Package(m, [
    { name: 'web/index.html', data: '<!doctype html>' },
    { name: 'runtime/preload.cjs', data: 'module.exports = {}' },
  ]), env.session)
  await env.manager.setEnabled(m.id, true, env.session)
  const ticket = await env.manager.authorizeWebFeature({ pluginId: m.id, featureId: 'hello' }, env.session, async authority => {
    const { packageHash, localDataPath } = await env.manager.resolveNodeRuntimePaths(authority)
    const root = join(env.root, 'plugins')
    const pkg = join(root, 'runtime', m.id, m.version, packageHash)
    for (const path of [join(pkg, 'runtime'), pkg, join(root, 'runtime'), localDataPath, join(root, 'local-data')]) {
      const moved = path + '-moved'
      await rename(path, moved)
      await symlink(moved, path, 'junction')
      try { await assert.rejects(env.manager.resolveNodeRuntimePaths(authority), { code: 'UNSAFE_PATH' }) }
      finally { await unlink(path); await rename(moved, path) }
    }
    authority.revoke()
    await assert.rejects(env.manager.resolveNodeRuntimePaths(authority), { code: 'OPERATION_FAILED' })
  })
  await ticket.completion
  env.manager.close()
})

test('cached v3 node plugin reuses preloadHash across calls and still rejects materialized file tampering', async t => {
  const env = await setup(t)
  const m = runtimeV3Manifest({
    id: 'org.example.node-cached',
    runtime: { kind: 'node', preload: 'runtime/preload.cjs' },
    compatibility: { platforms: ['win32'], architectures: ['x64'], nodeAbi: process.versions.modules },
    runtimeFiles: [
      { path: 'web/index.html', role: 'web', mediaType: 'text/html' },
      { path: 'runtime/preload.cjs', role: 'node-preload', mediaType: 'text/javascript' },
    ],
  })
  const pkgBytes = runtimeV3Package(m, [
    { name: 'web/index.html', data: '<!doctype html>' },
    { name: 'runtime/preload.cjs', data: 'module.exports = {}' },
  ])
  await env.manager.install(pkgBytes, env.session)
  await env.manager.setEnabled(m.id, true, env.session)
  const summary = (await env.manager.list()).find(item => item.id === m.id)

  const hashes = []
  for (let i = 0; i < 2; i++) {
    const dispatch = await env.manager.authorizeWebFeature({ pluginId: m.id, featureId: 'hello' }, env.session, async authority => {
      const resolved = await env.manager.resolveNodeRuntimePaths(authority)
      hashes.push(resolved.preloadHash)
      authority.revoke()
    })
    await dispatch.completion
  }
  assert.equal(hashes.length, 2)
  assert.equal(hashes[0], hashes[1])

  await writeFile(join(env.root, 'plugins', 'runtime', m.id, summary.version, summary.hash, 'runtime', 'preload.cjs'), 'tampered')
  await assert.rejects(
    () => env.manager.authorizeWebFeature({ pluginId: m.id, featureId: 'hello' }, env.session, () => Promise.resolve()),
    error => error.code === 'INTEGRITY_FAILED',
  )
  env.manager.close()
})

test('warm-cache listRuntimeFeatureCandidates does not block behind an unrelated queued disk validation', async t => {
  const env = await setup(t)
  const cachedManifest = runtimeV3Manifest({ id: 'org.example.fast-candidate' })
  await env.manager.install(runtimeV3Package(cachedManifest), env.session)
  await env.manager.setEnabled(cachedManifest.id, true, env.session)

  let releaseSlowRead
  const slowReadReached = new Promise(resolve => {
    const origRead = env.manager.fs.read.bind(env.manager.fs)
    env.manager.fs.read = async (...args) => {
      if (args[0].startsWith(`packages/${cachedManifest.id}/`)) {
        resolve()
        await new Promise(done => { releaseSlowRead = done })
      }
      return origRead(...args)
    }
  })

  // 前台授权实时校验磁盘，使 this.queue 进入等待磁盘读取的阻塞态。
  const blockedForeground = env.manager.authorizeWebFeature({ pluginId: cachedManifest.id, featureId: 'hello' }, env.session, authority => {
    authority.revoke()
    return Promise.resolve()
  })
  await slowReadReached

  let iconReads = 0
  env.deps.projectFeatureIcon = snapshot => {
    if (snapshot.manifest.id === cachedManifest.id) iconReads++
    return undefined
  }
  const candidates = await Promise.race([
    env.manager.listRuntimeFeatureCandidates(),
    new Promise((_, reject) => setTimeout(() => reject(new Error('listRuntimeFeatureCandidates blocked by this.queue')), 500)),
  ])
  assert.equal(iconReads, 1)
  assert.ok(candidates.some(item => item.feature.ref.pluginId === cachedManifest.id))

  releaseSlowRead()
  await blockedForeground
  env.manager.close()
})

test('equal-length tampering of materialized preload or non-preload resource fails INTEGRITY_FAILED', async t => {
  const env = await setup(t)
  const htmlOriginal = '<!doctype html><html><body>ok</body></html>'
  const preloadOriginal = 'module.exports = { ok: true }'
  const resourceOriginal = '{"mode":"strict"}'
  const m = runtimeV3Manifest({
    id: 'org.example.equal-length-tamper',
    runtime: { kind: 'node', preload: 'runtime/preload.cjs' },
    compatibility: { platforms: ['win32'], architectures: ['x64'], nodeAbi: process.versions.modules },
    runtimeFiles: [
      { path: 'web/index.html', role: 'web', mediaType: 'text/html' },
      { path: 'runtime/preload.cjs', role: 'node-preload', mediaType: 'text/javascript' },
      { path: 'assets/config.json', role: 'resource', mediaType: 'application/json' },
    ],
  })
  const pkgBytes = runtimeV3Package(m, [
    { name: 'web/index.html', data: htmlOriginal },
    { name: 'runtime/preload.cjs', data: preloadOriginal },
    { name: 'assets/config.json', data: resourceOriginal },
  ])
  await env.manager.install(pkgBytes, env.session)
  await env.manager.setEnabled(m.id, true, env.session)
  const summary = (await env.manager.list()).find(item => item.id === m.id)
  const runtimeDir = join(env.root, 'plugins', 'runtime', m.id, summary.version, summary.hash)

  // 1) 同长度篡改非 preload 的同包 web 资源
  const htmlTampered = '<!doctype html><html><body>XX</body></html>'
  assert.equal(Buffer.byteLength(htmlTampered), Buffer.byteLength(htmlOriginal))
  await writeFile(join(runtimeDir, 'web', 'index.html'), htmlTampered)
  await assert.rejects(
    () => env.manager.authorizeWebFeature({ pluginId: m.id, featureId: 'hello' }, env.session, () => Promise.resolve()),
    error => error.code === 'INTEGRITY_FAILED',
  )

  // 2) 还原 web 资源后，同长度篡改非 preload 的同包 resource 资源
  await writeFile(join(runtimeDir, 'web', 'index.html'), htmlOriginal)
  const resourceTampered = '{"mode":"bypass"}'
  assert.equal(Buffer.byteLength(resourceTampered), Buffer.byteLength(resourceOriginal))
  await writeFile(join(runtimeDir, 'assets', 'config.json'), resourceTampered)
  await assert.rejects(
    () => env.manager.authorizeWebFeature({ pluginId: m.id, featureId: 'hello' }, env.session, () => Promise.resolve()),
    error => error.code === 'INTEGRITY_FAILED',
  )

  // 3) 还原 resource 后，同长度篡改 preload 本身
  await writeFile(join(runtimeDir, 'assets', 'config.json'), resourceOriginal)
  const preloadTampered = 'module.exports = { ok: NOPE }'
  assert.equal(Buffer.byteLength(preloadTampered), Buffer.byteLength(preloadOriginal))
  await writeFile(join(runtimeDir, 'runtime', 'preload.cjs'), preloadTampered)
  await assert.rejects(
    () => env.manager.authorizeWebFeature({ pluginId: m.id, featureId: 'hello' }, env.session, () => Promise.resolve()),
    error => error.code === 'INTEGRITY_FAILED',
  )

  // 4) 全部还原后应恢复通过
  await writeFile(join(runtimeDir, 'runtime', 'preload.cjs'), preloadOriginal)
  const ticket = await env.manager.authorizeWebFeature({ pluginId: m.id, featureId: 'hello' }, env.session, authority => {
    authority.revoke()
    return Promise.resolve()
  })
  await ticket.completion
  env.manager.close()
})

test('pooled resume skips materialize verify but still enforces .wtplugin hash', async t => {
  let verifyCalls = 0
  const spyVerify = async (...args) => {
    verifyCalls++
    return verifyMaterializedRuntimePackage(...args)
  }
  const env = await setup(t, { verifyMaterializedRuntimePackage: spyVerify })
  const m = runtimeV3Manifest({
    id: 'org.example.pooled-skip-materialize',
    requestedCapabilities: ['clipboard.history.read'],
    features: [{ id: 'hello', title: 'Hello', commands: ['hello'], acceptedContexts: [{ type: 'none', sources: [] }], requiredCapabilities: ['clipboard.history.read'], entry: { kind: 'web-bundle', document: 'web/index.html' } }],
    runtime: { kind: 'node', preload: 'runtime/preload.cjs' },
    compatibility: { platforms: ['win32'], architectures: ['x64'], nodeAbi: process.versions.modules },
    runtimeFiles: [
      { path: 'web/index.html', role: 'web', mediaType: 'text/html' },
      { path: 'runtime/preload.cjs', role: 'node-preload', mediaType: 'text/javascript' },
    ],
  })
  const pkgBytes = runtimeV3Package(m, [
    { name: 'web/index.html', data: '<!doctype html>' },
    { name: 'runtime/preload.cjs', data: 'module.exports = {}' },
  ])
  await env.manager.install(pkgBytes, env.session)
  await env.manager.setGrants(m.id, ['clipboard.history.read'], env.session)
  await env.manager.setEnabled(m.id, true, env.session)

  verifyCalls = 0
  const coldTicket = await env.manager.authorizeWebFeature({ pluginId: m.id, featureId: 'hello' }, env.session, authority => {
    authority.revoke()
    return Promise.resolve()
  })
  await coldTicket.completion
  assert.equal(verifyCalls, 1)

  verifyCalls = 0
  let archiveReads = 0
  const origRead = env.manager.fs.read.bind(env.manager.fs)
  env.manager.fs.read = async (logical, ...rest) => {
    if (logical.startsWith(`packages/${m.id}/`)) archiveReads++
    return origRead(logical, ...rest)
  }

  let resumedValid = false
  const warmTicket = await env.manager.authorizeWebFeature({ pluginId: m.id, featureId: 'hello' }, env.session, authority => {
    resumedValid = authority.isCurrent()
    authority.revoke()
    return Promise.resolve()
  }, { reuseVerifiedRuntime: true })
  await warmTicket.completion

  assert.equal(resumedValid, true)
  assert.equal(verifyCalls, 0, 'pooled resume should skip verifyMaterializedRuntimePackage')
  assert.equal(archiveReads, 1, 'pooled resume must still read .wtplugin from disk for SHA-256 verification')

  // 即使命中暖池跳过 materialize，权限撤销后仍必须拒绝授权
  await env.manager.setGrants(m.id, [], env.session)
  await assert.rejects(
    () => env.manager.authorizeWebFeature({ pluginId: m.id, featureId: 'hello' }, env.session, () => Promise.resolve(), { reuseVerifiedRuntime: true }),
    error => error.code === 'PERMISSION_DENIED',
  )
  env.manager.close()
})

test('pooled resume rejects when .wtplugin hash changes', async t => {
  const env = await setup(t)
  const m = runtimeV3Manifest({
    id: 'org.example.pooled-hash-change',
    runtime: { kind: 'node', preload: 'runtime/preload.cjs' },
    compatibility: { platforms: ['win32'], architectures: ['x64'], nodeAbi: process.versions.modules },
    runtimeFiles: [
      { path: 'web/index.html', role: 'web', mediaType: 'text/html' },
      { path: 'runtime/preload.cjs', role: 'node-preload', mediaType: 'text/javascript' },
    ],
  })
  const pkgBytes = runtimeV3Package(m, [
    { name: 'web/index.html', data: '<!doctype html>' },
    { name: 'runtime/preload.cjs', data: 'module.exports = {}' },
  ])
  await env.manager.install(pkgBytes, env.session)
  await env.manager.setEnabled(m.id, true, env.session)
  const summary = (await env.manager.list()).find(item => item.id === m.id)

  const coldTicket = await env.manager.authorizeWebFeature({ pluginId: m.id, featureId: 'hello' }, env.session, authority => {
    authority.revoke()
    return Promise.resolve()
  })
  await coldTicket.completion

  const replacementBytes = runtimeV3Package({ ...m, name: 'Replaced Package' }, [
    { name: 'web/index.html', data: '<!doctype html>' },
    { name: 'runtime/preload.cjs', data: 'module.exports = {}' },
  ])
  await writeFile(join(env.root, 'plugins', 'packages', m.id, summary.version, `${summary.hash}.wtplugin`), replacementBytes)

  await assert.rejects(
    () => env.manager.authorizeWebFeature(
      { pluginId: m.id, featureId: 'hello' },
      env.session,
      () => Promise.resolve(),
      { reuseVerifiedRuntime: true },
    ),
    error => error.code === 'INTEGRITY_FAILED',
  )
  env.manager.close()
})

test('pooled resume falls back to full verify when runtime directory is missing', async t => {
  let verifyCalls = 0
  const spyVerify = async (...args) => {
    verifyCalls++
    return verifyMaterializedRuntimePackage(...args)
  }
  const env = await setup(t, { verifyMaterializedRuntimePackage: spyVerify })
  const m = runtimeV3Manifest({
    id: 'org.example.pooled-missing-runtime-dir',
    runtime: { kind: 'node', preload: 'runtime/preload.cjs' },
    compatibility: { platforms: ['win32'], architectures: ['x64'], nodeAbi: process.versions.modules },
    runtimeFiles: [
      { path: 'web/index.html', role: 'web', mediaType: 'text/html' },
      { path: 'runtime/preload.cjs', role: 'node-preload', mediaType: 'text/javascript' },
    ],
  })
  const pkgBytes = runtimeV3Package(m, [
    { name: 'web/index.html', data: '<!doctype html>' },
    { name: 'runtime/preload.cjs', data: 'module.exports = {}' },
  ])
  await env.manager.install(pkgBytes, env.session)
  await env.manager.setEnabled(m.id, true, env.session)
  const summary = (await env.manager.list()).find(item => item.id === m.id)

  verifyCalls = 0
  const coldTicket = await env.manager.authorizeWebFeature({ pluginId: m.id, featureId: 'hello' }, env.session, authority => {
    authority.revoke()
    return Promise.resolve()
  })
  await coldTicket.completion
  assert.equal(verifyCalls, 1)

  const runtimeDir = join(env.root, 'plugins', 'runtime', m.id, summary.version, summary.hash)
  await rm(runtimeDir, { recursive: true, force: true })

  verifyCalls = 0
  let rebuiltPreloadHash = ''
  const warmTicket = await env.manager.authorizeWebFeature({ pluginId: m.id, featureId: 'hello' }, env.session, async authority => {
    const resolved = await env.manager.resolveNodeRuntimePaths(authority)
    rebuiltPreloadHash = resolved.preloadHash
    authority.revoke()
  }, { reuseVerifiedRuntime: true })
  await warmTicket.completion

  assert.equal(verifyCalls, 1, 'missing runtime directory should fall back to full materialize and verify')
  assert.ok(rebuiltPreloadHash.length === 64)
  assert.equal(await readFile(join(runtimeDir, 'runtime', 'preload.cjs'), 'utf8'), 'module.exports = {}')
  env.manager.close()
})
