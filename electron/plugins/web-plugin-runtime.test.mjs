import test from 'node:test'
import assert from 'node:assert/strict'
import { EventEmitter } from 'node:events'
import { readFile } from 'node:fs/promises'
import { stripTypeScriptTypes } from 'node:module'
import { runInNewContext } from 'node:vm'
import { isAbsolute, join } from 'node:path'
import { WebPluginBridge } from './web-plugin-bridge.ts'
import { PLUGIN_BRIDGE_CLIENT_ROUTE, PLUGIN_BRIDGE_HOST_ROUTE, PLUGIN_RUNTIME_PRELOAD_ERROR_ROUTE } from './web-plugin-bridge-routes.ts'
import { runtimeV3Manifest, runtimeV3Package } from './fixtures.mjs'
import { isValidatedPluginRuntimeSnapshot, validatePackageV3ForRuntime } from './package-validator.ts'
import { isWebFeatureAuthority } from './web-feature-authority.ts'
import { WebHostCapabilities } from './web-host-capabilities.ts'
import { buildRuntimeCsp, buildRuntimeResourceUrl, createRuntimeOrigin, parseRuntimePackageUrl, selectValidatedWebFeature } from './web-runtime-policy.ts'
import { resolvePluginWindowTheme } from './plugin-window-theme.ts'
import { createBridgeConnection } from 'webtools-plugin-sdk/internal/web/bridge-client.mjs'
import { BridgeWireError, encodeMessage } from 'webtools-plugin-sdk/internal/web/protocol.mjs'

const source = stripTypeScriptTypes(
  (await readFile(new URL('./web-plugin-runtime.ts', import.meta.url), 'utf8'))
    .replace(/^import .*\r?\n/gm, '').replace('export class WebPluginRuntime', 'class WebPluginRuntime'),
  { mode: 'transform' },
)

function deferred() {
  let resolve
  const promise = new Promise(done => { resolve = done })
  return { promise, resolve }
}
async function runtimeSnapshot(value = runtimeV3Manifest()) {
  return (await validatePackageV3ForRuntime(runtimeV3Package(value), '0.1.0')).snapshot
}

function harness(preloadHello = true, autoFinish = true, runtimeOptions = undefined, capabilityDependencies = undefined, resolveNodePreload = undefined, frameUrlMode = 'normal', theme = undefined, handleEscape = undefined, clipboardSubscription = undefined) {
  const ipcMain = new EventEmitter()
  const views = []
  const partitions = []
  let clearStorageCalls = 0
  const currentSession = Object.assign(new EventEmitter(), {
    setPermissionRequestHandler() {}, setPermissionCheckHandler() {},
    webRequest: { onBeforeRequest() {} }, protocol: { handle() {} }, cookies: { async get() { return [] } },
    async setProxy() {}, async closeAllConnections() {}, async clearStorageData() { clearStorageCalls++ }, async clearCache() {},
  })
  const sessionOwners = new Map()
  let sessionCleanup = Promise.resolve()
  let sessionCreated = false
  const pluginRuntimeSession = {
    async get() {
      await sessionCleanup
      if (!sessionCreated) {
        currentSession.partition = 'persist:webtools-web-plugin-runtime'
        partitions.push(currentSession.partition)
        sessionCreated = true
      }
      return currentSession
    },
    async attach(owner) {
      await sessionCleanup
      if (!owner.current()) throw new Error('Runtime was revoked before Session attachment.')
      sessionOwners.set(owner.contents.id, owner)
      return async () => {
        if (sessionOwners.get(owner.contents.id) !== owner) return
        sessionOwners.delete(owner.contents.id)
        if (!sessionOwners.size) {
          sessionCleanup = Promise.resolve(currentSession.closeAllConnections())
          await sessionCleanup
        }
      }
    },
    async clearPluginData() { await this.get(); await currentSession.clearStorageData() },
  }
  class Contents extends EventEmitter {
    id = views.length + 1
    destroyed = false
    mainFrame = { url: '', detached: false }
    sent = []
    cssRequests = []
    styles = new Map()
    async insertCSS(css) {
      this.cssRequests.push(css)
      const key = await (theme?.insertCSS?.(css) ?? Promise.resolve(`css-${this.cssRequests.length}`))
      if (!this.destroyed) this.styles.set(key, css)
      return key
    }
    async removeInsertedCSS(key) { this.styles.delete(key) }
    getURL() { return this.mainFrame.url }
    send(route, raw) { this.sent.push({ route, message: JSON.parse(raw) }) }
    isDestroyed() { return this.destroyed }
    isFocused() { return true }
    setWebRTCIPHandlingPolicy() {}
    setWindowOpenHandler() {}
    async loadURL(url) {
      if (frameUrlMode === 'hello-before-navigation' && preloadHello)
        ipcMain.emit(PLUGIN_BRIDGE_CLIENT_ROUTE, { sender: this, senderFrame: this.mainFrame }, '{"type":"hello","protocolMajor":1}')
      if (frameUrlMode === 'blank-initial-frame-url') {
        this.emit('did-start-navigation', { url, isMainFrame: true, isSameDocument: false })
        queueMicrotask(() => {
          if (preloadHello) ipcMain.emit(PLUGIN_BRIDGE_CLIENT_ROUTE, { sender: this, senderFrame: this.mainFrame }, '{"type":"hello","protocolMajor":1}')
          this.mainFrame.url = url
          if (autoFinish) this.emit('did-finish-load')
        })
        return
      }
      this.mainFrame.url = url
      this.emit('did-start-navigation', { url, isMainFrame: true, isSameDocument: false })
      queueMicrotask(() => {
        if (preloadHello) ipcMain.emit(PLUGIN_BRIDGE_CLIENT_ROUTE, { sender: this, senderFrame: this.mainFrame }, '{"type":"hello","protocolMajor":1}')
        if (autoFinish) this.emit('did-finish-load')
      })
    }
    close() { this.destroyed = true; this.styles.clear(); this.emit('destroyed') }
  }
  class View {
    webContents = new Contents()
    visible = true
    backgroundColor = undefined
    constructor(options) { this.options = options; views.push(this) }
    setBackgroundColor(color) { this.backgroundColor = color }
    setBounds() {}
    setVisible(visible) { this.visible = visible }
  }
  const children = []
  const window = {
    visible: false, isVisible() { return this.visible }, isMinimized: () => false,
    isDestroyed: () => false, isFocused: () => true, webContents: { isDestroyed: () => false },
    contentView: { children, addChildView: view => children.push(view), removeChildView: view => children.splice(children.indexOf(view), 1) },
  }
  const Runtime = runInNewContext(`${source}\nWebPluginRuntime`, {
    WebContentsView: View, pluginRuntimeSession,
    dialog: { async showMessageBox() { return { response: 0 } }, async showSaveDialog() { return { canceled: true } } },
    ipcMain, WebPluginBridge: class extends WebPluginBridge {
      // The VM is a test isolation boundary. Production Runtime and Bridge share a realm.
      publishEvent(event, payload) { super.publishEvent(event, structuredClone(payload)) }
    }, PLUGIN_BRIDGE_CLIENT_ROUTE, PLUGIN_BRIDGE_HOST_ROUTE, join, __dirname: '.',
    PLUGIN_RUNTIME_PRELOAD_ERROR_ROUTE, isAbsolute, Buffer, tracePluginRuntimeAcceptance: () => undefined,
    buildRuntimeCsp, buildRuntimeResourceUrl, createRuntimeOrigin, parseRuntimePackageUrl, selectValidatedWebFeature,
    isValidatedPluginRuntimeSnapshot, isWebFeatureAuthority, WebHostCapabilities, BridgeWireError, nextRuntimeGeneration: (() => { let generation = 0; return () => ++generation })(),
    Date, performance, setTimeout, clearTimeout, process: { argv: [], env: {} }, Headers, Response,
  })
  return { runtime: new Runtime(() => window, runtimeOptions, capabilityDependencies, resolveNodePreload, undefined, theme?.source, handleEscape, undefined, undefined, undefined, undefined, clipboardSubscription), currentSession, views, ipcMain, partitions, window, get clearStorageCalls() { return clearStorageCalls } }
}

test('runtime view can be hidden behind the Host loading shell and restored without replacing it', async () => {
  const h = harness()
  await h.runtime.open(await runtimeSnapshot(), 'hello')
  const view = h.views[0]
  assert.equal(view.visible, true)
  h.runtime.setVisible(false)
  assert.equal(view.visible, false)
  h.runtime.setVisible(true)
  assert.equal(view.visible, true)
  await h.runtime.close()
})

test('Host intercepts plain Esc before the plugin page, while a modal can keep the key', async () => {
  let handled = true; let calls = 0; let prevented = 0
  const h = harness(true, true, undefined, undefined, undefined, 'normal', undefined, () => { calls++; return handled })
  await h.runtime.open(await runtimeSnapshot(), 'hello')
  const contents = h.views[0].webContents
  const emit = extra => contents.emit('before-input-event', { preventDefault() { prevented++ } }, { type: 'keyDown', key: 'Escape', ...extra })
  emit({}); assert.equal(prevented, 1)
  handled = false; emit({}); assert.equal(prevented, 1)
  emit({ control: true }); emit({ isAutoRepeat: true })
  assert.equal(calls, 4, 'the Host input router receives every keyDown; it filters modifiers/repeats and also owns Ctrl+D')
  await h.runtime.close()
})

function themeSource(scheme = 'light') {
  let current = resolvePluginWindowTheme(scheme, false)
  const events = new EventEmitter()
  return {
    get current() { return current },
    subscribe(listener) { events.on('change', listener); return () => events.off('change', listener) },
    change(next) { current = resolvePluginWindowTheme(next, false); events.emit('change', current) },
  }
}
async function waitUntil(predicate) {
  for (let i = 0; i < 100; i++) { if (predicate()) return; await new Promise(resolve => setImmediate(resolve)) }
  assert.fail('runtime did not reach expected state')
}

test('hidden scheduled runtime delivers stable code through real SDK, awaits async callback and propagates failure without launcher lifecycle entry', async t => {
  const { PluginManager } = await import('./plugin-manager.ts')
  const { mkdtemp, rm } = await import('node:fs/promises'); const { tmpdir } = await import('node:os')
  const root = await mkdtemp(join(tmpdir(), 'webtools-scheduled-runtime-')); t.after(() => rm(root, { recursive: true, force: true }))
  const manager = new PluginManager({ userData: root, hostVersion: '0.1.0', confirm: async () => true, externalOpen: async () => {}, clipboardWrite() {},
    ai: { complete: async () => ({ text: '' }), getDefaultProviderInfo: async () => ({ providerName: 'test', model: 'test' }) } })
  await manager.initialize(); t.after(() => manager.close())
  const base = runtimeV3Manifest(); const grants = ['plugin.tasks', 'plugin.storage.write']
  const manifest = runtimeV3Manifest({ requestedCapabilities: grants, features: [{ ...base.features[0], requiredCapabilities: grants }] })
  await manager.install(runtimeV3Package(manifest), manager.session); await manager.setEnabled(manifest.id, true, manager.session)
  const h = harness(true, true, undefined, () => ({ store: manager.store, effects: {} })); t.after(() => h.runtime.close())
  const ticket = await manager.authorizeWebFeature({ pluginId: manifest.id, featureId: 'hello' }, null, a => h.runtime.openAuthority(a).then(() => {})); await ticket.completion
  const contents = h.views[0].webContents; const events = new Map(); const replies = new Map(); let sequence = 0
  const originalSend = contents.send.bind(contents)
  contents.send = (route, raw) => {
    originalSend(route, raw); const message = JSON.parse(raw)
    if (message.type === 'response') { replies.get(message.requestId)?.(message); replies.delete(message.requestId) }
    if (message.type === 'event') events.get(message.event)?.(message.payload)
  }
  const connection = createBridgeConnection({ getReady: async () => ({ accepted: true }), onClose: () => () => {},
    onEvent: (name, fn) => { events.set(name, fn); return () => events.delete(name) },
    submit: (method, payload) => {
      const requestId = String(++sequence)
      const response = new Promise(resolve => replies.set(requestId, resolve))
      h.ipcMain.emit(PLUGIN_BRIDGE_CLIENT_ROUTE, { sender: contents, senderFrame: contents.mainFrame }, encodeMessage({ type: 'request', protocolMajor: 1, requestId, method, payload }, 'client'))
      return { response, cancel() {} }
    } }); t.after(() => connection.dispose())
  const api = connection.publicClient; await api.ready
  const gate = deferred(); let received; let finished = false
  const off = api.tasks.onTrigger(async event => { received = event; await gate.promise; await api.storage.set('task-result', event.code) })
  const executing = h.runtime.runScheduledTask({ code: 'stable-code', executionId: 'run-1', scheduledAtMs: 1234 }).then(() => { finished = true })
  await waitUntil(() => received)
  assert.equal(received.code, 'stable-code'); assert.equal(finished, false); assert.equal(h.window.visible, false)
  assert.equal(contents.sent.some(item => item.message.event === 'lifecycle.changed'), false)
  gate.resolve(); await executing
  assert.equal(await manager.store.readData(manifest.id, 'task-result'), 'stable-code')
  off(); const offFailure = api.tasks.onTrigger(async () => { await Promise.resolve(); throw new Error('intentional async failure') })
  await assert.rejects(h.runtime.runScheduledTask({ code: 'failed-code', executionId: 'run-2', scheduledAtMs: 2345 }), /intentional async failure/)
  offFailure(); const callbackEntered = deferred()
  api.tasks.onTrigger(async () => { callbackEntered.resolve(); await new Promise(() => {}) })
  const cancelled = h.runtime.runScheduledTask({ code: 'revoked', executionId: 'run-3', scheduledAtMs: 3456 })
  const cancellation = assert.rejects(cancelled, /cancelled/)
  await callbackEntered.promise
  await manager.setEnabled(manifest.id, false, manager.session); await cancellation
  await h.runtime.waitForTeardown(); assert.equal(contents.destroyed, true)
  await assert.rejects(h.runtime.runScheduledTask({ code: 'revoked', executionId: 'run-4', scheduledAtMs: 4567 }), /unavailable/)
})

test('theme is installed before READY and live replacement keeps one current root stylesheet', async () => {
  const first = deferred(); const source = themeSource(); let inserts = 0
  const env = harness(true, true, undefined, undefined, undefined, 'normal', { source,
    insertCSS: () => ++inserts === 1 ? first.promise : Promise.resolve('updated') })
  const states = []; env.runtime.subscribe(status => states.push(status.state))
  const opening = env.runtime.open(await runtimeSnapshot(), 'hello')
  await waitUntil(() => env.views[0]?.webContents.cssRequests.length > 0)
  assert.equal(env.views[0].backgroundColor, '#ffffff')
  assert.equal(env.runtime.status.state, 'LOADING')
  assert.equal(states.includes('READY'), false)
  first.resolve('initial')
  await opening
  assert.equal(env.runtime.status.state, 'READY')
  const contents = env.views[0].webContents
  source.change('dark')
  await waitUntil(() => [...contents.styles.values()].some(css => css.includes('--webtools-color-scheme: dark')))
  assert.equal(env.views[0].backgroundColor, '#171717')
  assert.equal(contents.styles.size, 1)
  await env.runtime.close()
  const requests = contents.cssRequests.length
  source.change('light'); await new Promise(resolve => setImmediate(resolve))
  assert.equal(contents.styles.size, 0)
  assert.equal(contents.cssRequests.length, requests)
})

test('theme changes during load are settled before the first READY publication', async () => {
  const first = deferred(); const source = themeSource('dark'); let calls = 0
  const env = harness(true, true, undefined, undefined, undefined, 'normal', { source,
    insertCSS: () => ++calls === 1 ? first.promise : Promise.resolve(`updated-${calls}`) })
  const readyStyles = []
  env.runtime.subscribe(status => { if (status.state === 'READY') readyStyles.push([...env.views[0].webContents.styles.values()]) })
  const opening = env.runtime.open(await runtimeSnapshot(), 'hello')
  await waitUntil(() => calls === 1)
  source.change('light'); first.resolve('initial')
  await opening
  assert.equal(readyStyles.length, 1)
  assert.equal(readyStyles[0].length, 1)
  assert.match(readyStyles[0][0], /--webtools-color-scheme: light/)
  await env.runtime.close()
})

test('close during a pending CSS insertion revokes readiness and cannot style the replacement runtime', async () => {
  const first = deferred(); const source = themeSource(); let calls = 0
  const env = harness(true, true, undefined, undefined, undefined, 'normal', { source,
    insertCSS: () => ++calls === 1 ? first.promise : Promise.resolve(`new-${calls}`) })
  const snapshot = await runtimeSnapshot()
  const opening = env.runtime.open(snapshot, 'hello')
  const rejected = assert.rejects(opening, /closed|Stale/)
  await waitUntil(() => calls === 1)
  await env.runtime.close(); await rejected
  await env.runtime.open(snapshot, 'hello')
  first.resolve('obsolete'); await new Promise(resolve => setImmediate(resolve))
  assert.equal(env.runtime.status.state, 'READY')
  assert.equal(env.views[1].webContents.styles.size, 1)
  assert.equal(env.views[1].webContents.styles.has('obsolete'), false)
  await env.runtime.close()
})

test('CSS failures use plugin fallback and a failed replacement retains the previous style', async () => {
  const source = themeSource(); let fail = true
  const env = harness(true, true, undefined, undefined, undefined, 'normal', { source,
    insertCSS: () => fail ? Promise.reject(new Error('contents unavailable')) : Promise.resolve('valid') })
  await env.runtime.open(await runtimeSnapshot(), 'hello')
  assert.equal(env.runtime.status.state, 'READY')
  const contents = env.views[0].webContents
  assert.equal(contents.styles.size, 0)
  fail = false; source.change('dark')
  await waitUntil(() => contents.styles.size === 1)
  fail = true; source.change('light')
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(env.runtime.status.state, 'READY')
  assert.match(contents.styles.get('valid'), /--webtools-color-scheme: dark/)
  await env.runtime.close()
})

test('Web Features keep the sandbox-safe preload while Node Features use the Node-capable bootstrap', async t => {
  const { PluginManager } = await import('./plugin-manager.ts')
  const { mkdtemp, rm } = await import('node:fs/promises')
  const { tmpdir } = await import('node:os')
  const root = await mkdtemp(join(tmpdir(), 'webtools-runtime-preloads-'))
  t.after(() => rm(root, { recursive: true, force: true }))
  const manager = new PluginManager({ userData: root, hostVersion: '0.1.0', confirm: async () => true, externalOpen: async () => {}, clipboardWrite: () => {},
    ai: { complete: async () => ({ text: 'test' }), getDefaultProviderInfo: async () => ({ providerName: 'test', model: 'test' }) } })
  await manager.initialize(); t.after(() => manager.close())
  const dependencies = () => ({ store: manager.store, effects: { confirm: async () => true, isAIConfigured: async () => false,
    completeAI: async () => ({ text: 'test' }), clipboardWrite: () => {} } })

  const webManifest = runtimeV3Manifest({ id: 'org.example.web-runtime' })
  await manager.install(runtimeV3Package(webManifest), manager.session)
  await manager.setEnabled(webManifest.id, true, manager.session)
  const webHarness = harness(true, true, undefined, dependencies)
  t.after(() => webHarness.runtime.close())
  const webOpen = await manager.authorizeWebFeature({ pluginId: webManifest.id, featureId: 'hello' }, manager.session,
    authority => webHarness.runtime.openAuthority(authority).then(() => {}))
  await webOpen.completion
  const webPreferences = webHarness.views[0].options.webPreferences
  assert.equal(webPreferences.sandbox, true)
  assert.equal(webPreferences.nodeIntegration, false)
  assert.equal(webPreferences.contextIsolation, true)
  assert.match(webPreferences.preload, /preload[\\/]web-plugin\.js$/)
  await webHarness.runtime.close()

  const nodeManifest = runtimeV3Manifest({ id: 'org.example.node-runtime',
    runtime: { kind: 'node', preload: 'runtime/preload.cjs' },
    compatibility: { platforms: ['win32'], architectures: ['x64'], nodeAbi: process.versions.modules },
    runtimeFiles: [
      { path: 'web/index.html', role: 'web', mediaType: 'text/html' },
      { path: 'runtime/preload.cjs', role: 'node-preload', mediaType: 'text/javascript' },
    ],
  })
  await manager.install(runtimeV3Package(nodeManifest, [
    { name: 'web/index.html', data: '<!doctype html>' },
    { name: 'runtime/preload.cjs', data: 'module.exports = {}' },
  ]), manager.session)
  await manager.setEnabled(nodeManifest.id, true, manager.session)
  const nodeHarness = harness(true, true, undefined, dependencies, authority => ({
    pluginId: authority.snapshot.manifest.id, packageHash: authority.snapshot.packageHash,
    preloadPath: 'C:\\plugin-runtime\\preload.cjs', preloadHash: 'a'.repeat(64),
    localDataPath: 'C:\\plugin-runtime\\local-data',
  }))
  t.after(() => nodeHarness.runtime.close())
  const nodeOpen = await manager.authorizeWebFeature({ pluginId: nodeManifest.id, featureId: 'hello' }, manager.session,
    authority => nodeHarness.runtime.openAuthority(authority).then(() => {}))
  await nodeOpen.completion
  const nodePreferences = nodeHarness.views[0].options.webPreferences
  assert.equal(nodePreferences.sandbox, false)
  assert.equal(nodePreferences.nodeIntegration, false)
  assert.equal(nodePreferences.contextIsolation, true)
  assert.match(nodePreferences.preload, /preload[\\/]node-web-plugin\.js$/)
})

test('ordinary capabilities require real installed authority; revoke synchronously cancels the production runtime before teardown', async t => {
  const { PluginManager } = await import('./plugin-manager.ts')
  const { mkdtemp, rm } = await import('node:fs/promises'); const { tmpdir } = await import('node:os')
  const root = await mkdtemp(join(tmpdir(), 'webtools-runtime-authority-')); t.after(() => rm(root, { recursive: true, force: true }))
  const effects = { confirm: async () => true, isAIConfigured: async () => true, completeAI: async () => ({ text: 'test' }), clipboardWrite: () => {} }
  const manager = new PluginManager({ userData: root, hostVersion: '0.1.0', confirm: async () => true, externalOpen: async () => {}, clipboardWrite: () => {},
    ai: { complete: async () => ({ text: 'test' }), getDefaultProviderInfo: async () => ({ providerName: 'test', model: 'test' }) } })
  await manager.initialize(); t.after(() => manager.close())
  const base = runtimeV3Manifest(); const m = runtimeV3Manifest({ requestedCapabilities: ['plugin.storage.read', 'plugin.storage.write'],
    features: [{ ...base.features[0], requiredCapabilities: ['plugin.storage.read', 'plugin.storage.write'], acceptedContexts: [{ type: 'text', sources: ['launcher-input'] }] }] })
  await manager.install(runtimeV3Package(m), manager.session); await manager.setEnabled(m.id, true, manager.session)
  const h = harness(true, true, undefined, () => ({ store: manager.store, effects }))
  t.after(() => h.runtime.close())
  let originalAuthority
  const opened = await manager.authorizeWebFeature({ pluginId: m.id, featureId: 'hello' }, manager.session,
    authority => { originalAuthority = authority; return h.runtime.openAuthority(authority, { type: 'text', source: 'launcher-input', text: 'exact 中文', ageMs: 0 }).then(() => {}) })
  await opened.completion
  const contents = h.views[0].webContents
  h.ipcMain.emit(PLUGIN_BRIDGE_CLIENT_ROUTE, { sender: contents, senderFrame: contents.mainFrame },
    '{"type":"request","protocolMajor":1,"requestId":"1","method":"context.current","payload":null}')
  await new Promise(resolve => setImmediate(resolve))
  assert.deepEqual(contents.sent.at(-1).message.result, { type: 'text', source: 'launcher-input', text: 'exact 中文' })
  const replacement = await manager.authorizeWebFeature({ pluginId: m.id, featureId: 'hello' }, manager.session, authority => {
    const switching = h.runtime.openAuthority(authority); switching.catch(() => {})
    assert.equal(originalAuthority.isCurrent(), false, 'READY Feature loses authority synchronously on replacement request')
    assert.equal(h.ipcMain.listenerCount(PLUGIN_BRIDGE_CLIENT_ROUTE), 0)
    return switching.then(() => {})
  })
  await replacement.completion
  const disabled = manager.setEnabled(m.id, false, manager.session)
  assert.equal(h.runtime.status.state, 'ABSENT'); assert.equal(h.ipcMain.listenerCount(PLUGIN_BRIDGE_CLIENT_ROUTE), 0)
  await disabled; await h.runtime.close(); assert.equal(contents.destroyed, true)
})

test('a READY production Runtime is synchronously revoked before update confirmation completes', async t => {
  const { PluginManager } = await import('./plugin-manager.ts')
  const { mkdtemp, rm } = await import('node:fs/promises'); const { tmpdir } = await import('node:os')
  const root = await mkdtemp(join(tmpdir(), 'webtools-ready-update-')); t.after(() => rm(root, { recursive: true, force: true }))
  const deps = { userData: root, hostVersion: '0.1.0', confirm: async () => true, externalOpen: async () => {}, clipboardWrite: () => {},
    ai: { complete: async () => ({ text: 'isolated' }), getDefaultProviderInfo: async () => ({ providerName: 'test', model: 'test' }) } }
  const manager = new PluginManager(deps); await manager.initialize(); t.after(() => manager.close())
  const m = runtimeV3Manifest(); await manager.install(runtimeV3Package(m), manager.session); await manager.setEnabled(m.id, true, manager.session)
  const effects = { confirm: async () => true, isAIConfigured: async () => true, completeAI: async () => ({ text: 'isolated', outputTokens: 1 }), clipboardWrite: () => {} }
  const h = harness(true, true, undefined, () => ({ store: manager.store, effects })); t.after(() => h.runtime.close())
  let authority
  const opened = await manager.authorizeWebFeature({ pluginId: m.id, featureId: 'hello' }, manager.session,
    value => { authority = value; return h.runtime.openAuthority(value).then(() => {}) })
  await opened.completion; assert.equal(h.runtime.status.state, 'READY')
  const entered = deferred(); const answer = deferred()
  deps.confirm = async () => { entered.resolve(); return answer.promise }
  const replacement = manager.install(runtimeV3Package(runtimeV3Manifest({ version: '2.0.0' })), manager.session)
  await entered.promise
  try {
    assert.equal(authority.isCurrent(), false)
    assert.equal(h.runtime.status.state, 'ABSENT')
    assert.equal(h.ipcMain.listenerCount(PLUGIN_BRIDGE_CLIENT_ROUTE), 0)
  } finally { answer.resolve(false); await replacement }
  assert.equal(authority.isCurrent(), false)
})

test('loaded document alone stays LOADING until the dedicated preload handshake arrives', async () => {
  const snapshot = await runtimeSnapshot()
  const h = harness(false)
  const opening = h.runtime.open(snapshot, 'hello')
  await new Promise(resolve => setImmediate(resolve))
  try {
    assert.equal(h.runtime.status.state, 'LOADING')
    const contents = h.views[0].webContents
    h.ipcMain.emit(PLUGIN_BRIDGE_CLIENT_ROUTE, { sender: contents, senderFrame: contents.mainFrame }, '{"type":"hello","protocolMajor":1}')
    assert.equal((await opening).state, 'READY')
  } finally { await h.runtime.close(); await opening.catch(() => {}) }
})

test('blank Chromium frame URL is tolerated only during the exact initial document commit', async () => {
  const snapshot = await runtimeSnapshot()
  const committing = harness(true, true, undefined, undefined, undefined, 'blank-initial-frame-url')
  try {
    assert.equal((await committing.runtime.open(snapshot, 'hello')).state, 'READY')
    const contents = committing.views[0].webContents
    contents.mainFrame.url = ''
    committing.ipcMain.emit(PLUGIN_BRIDGE_CLIENT_ROUTE, { sender: contents, senderFrame: contents.mainFrame }, ping('1'))
    await flush()
    assert.equal(committing.runtime.status.state, 'ABSENT', 'blank frame identity after initial commit remains invalid')
  } finally { await committing.runtime.close() }

  const beforeNavigation = harness(true, true, undefined, undefined, undefined, 'hello-before-navigation')
  try {
    await assert.rejects(beforeNavigation.runtime.open(snapshot, 'hello'), /closed/)
    assert.equal(beforeNavigation.runtime.status.state, 'ABSENT', 'a blank frame before the authorized first navigation is rejected')
  } finally { await beforeNavigation.runtime.close() }
})

test('runtime uses a persistent Manager-isolated Session and ordinary close preserves browser storage', async () => {
  const snapshot = await runtimeSnapshot()
  const h = harness()
  await h.runtime.open(snapshot, 'hello')
  assert.deepEqual(h.partitions, ['persist:webtools-web-plugin-runtime'])
  assert.equal(h.currentSession.partition, 'persist:webtools-web-plugin-runtime')
  await h.runtime.close()
  assert.equal(h.clearStorageCalls, 0, 'ordinary close must not clear localStorage/IndexedDB/session data')
})

test('cross-document reload revokes the generation and removes its private IPC listener', async () => {
  const snapshot = await runtimeSnapshot()
  const h = harness()
  await h.runtime.open(snapshot, 'hello')
  h.views[0].webContents.emit('did-start-navigation', { isMainFrame: true, isSameDocument: false })
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(h.views[0].webContents.destroyed, true)
  assert.equal(h.ipcMain.listenerCount(PLUGIN_BRIDGE_CLIENT_ROUTE), 0)
  await h.runtime.open(snapshot, 'hello')
  assert.equal(h.ipcMain.listenerCount(PLUGIN_BRIDGE_CLIENT_ROUTE), 1)
  await h.runtime.close()
})

test('reload between preload hello and document finish revokes the old handshake', async () => {
  const snapshot = await runtimeSnapshot()
  const h = harness(false, false)
  const opening = h.runtime.open(snapshot, 'hello')
  opening.catch(() => {})
  await new Promise(resolve => setImmediate(resolve))
  const contents = h.views[0].webContents
  h.ipcMain.emit(PLUGIN_BRIDGE_CLIENT_ROUTE, { sender: contents, senderFrame: contents.mainFrame }, '{"type":"hello","protocolMajor":1}')
  contents.emit('did-start-navigation', { url: contents.mainFrame.url, isMainFrame: true, isSameDocument: false })
  contents.emit('did-finish-load')
  try {
    await assert.rejects(opening, /closed/)
    assert.equal(contents.destroyed, true)
    assert.equal(h.ipcMain.listenerCount(PLUGIN_BRIDGE_CLIENT_ROUTE), 0)
  } finally { await h.runtime.close() }
})

test('crash teardown closes outstanding Session connections before a replacement reuses the persistent Session', async () => {
  const snapshot = await runtimeSnapshot()
  const { runtime, currentSession, views } = harness()
  await runtime.open(snapshot, 'hello')
  const cleanupStarted = deferred()
  const releaseCleanup = deferred()
  currentSession.closeAllConnections = () => { cleanupStarted.resolve(); return releaseCleanup.promise }
  views[0].webContents.emit('render-process-gone', {}, { reason: 'crashed', exitCode: 1 })
  await cleanupStarted.promise
  const replacement = runtime.open(snapshot, 'hello')
  try {
    await new Promise(resolve => setImmediate(resolve))
    assert.equal(views.length, 1, 'replacement view must wait for outstanding Session connection cleanup')
    releaseCleanup.resolve()
    assert.equal((await replacement).state, 'READY')
    assert.equal(views.length, 2)
  } finally {
    releaseCleanup.resolve()
    await replacement.catch(() => undefined)
    await runtime.close()
  }
})

test('failed Session connection cleanup prevents the in-progress Feature switch from creating a replacement', async () => {
  const snapshot = await runtimeSnapshot()
  const { runtime, currentSession, views } = harness()
  await runtime.open(snapshot, 'hello')
  currentSession.closeAllConnections = async () => { throw new Error('controlled cleanup failure') }
  try {
    // A different validated package hash requires replacing the READY runtime.
    const replacement = await runtimeSnapshot(runtimeV3Manifest({ version: '1.0.1' }))
    await assert.rejects(runtime.open(replacement, 'hello'), /unavailable after an incomplete security cleanup/)
    assert.equal(views.length, 1, 'a failed security cleanup must not admit another view')
    await assert.rejects(runtime.open(snapshot, 'hello'), /unavailable/)
  } finally { await runtime.close() }
})

const ping = id => `{"type":"request","protocolMajor":1,"requestId":"${id}","method":"bridge.ping","payload":null}`
const flush = () => new Promise(resolve => setImmediate(resolve))

test('actual runtime authentication drops a foreign sender without consuming tokens or canceling the current call', async () => {
  const snapshot = await runtimeSnapshot()
  const h = harness(); await h.runtime.open(snapshot, 'hello')
  const contents = h.views[0].webContents
  const current = { sender: contents, senderFrame: contents.mainFrame }
  const foreign = { sender: { mainFrame: contents.mainFrame }, senderFrame: contents.mainFrame }
  try {
    h.ipcMain.emit(PLUGIN_BRIDGE_CLIENT_ROUTE, current, ping('1'))
    h.ipcMain.emit(PLUGIN_BRIDGE_CLIENT_ROUTE, foreign, '{"type":"cancel","protocolMajor":1,"requestId":"1"}')
    for (let i = 1; i <= 21; i++) h.ipcMain.emit(PLUGIN_BRIDGE_CLIENT_ROUTE, foreign, ping(String(i)))
    await flush()
    assert.equal(h.runtime.status.state, 'READY')
    assert.equal(contents.sent.at(-1).message.ok, true)
    assert.equal(contents.sent.filter(x => x.message.type === 'response').length, 1)
    for (let i = 2; i <= 60; i++) {
      h.ipcMain.emit(PLUGIN_BRIDGE_CLIENT_ROUTE, current, ping(String(i))); await flush()
      assert.equal(contents.sent.at(-1).message.ok, true)
    }
    h.ipcMain.emit(PLUGIN_BRIDGE_CLIENT_ROUTE, current, ping('61'))
    assert.equal(contents.sent.at(-1).message.error.code, 'LIMIT_EXCEEDED')
  } finally { await h.runtime.close() }
})

test('current Plugin subframe violation revokes before Session connection cleanup can finish', async () => {
  const snapshot = await runtimeSnapshot()
  const h = harness(); await h.runtime.open(snapshot, 'hello')
  const contents = h.views[0].webContents
  const cleanup = deferred()
  h.currentSession.closeAllConnections = () => cleanup.promise
  const oldListener = h.ipcMain.listeners(PLUGIN_BRIDGE_CLIENT_ROUTE)[0]
  try {
    h.ipcMain.emit(PLUGIN_BRIDGE_CLIENT_ROUTE, { sender: contents, senderFrame: { ...contents.mainFrame } }, ping('1'))
    assert.equal(h.runtime.status.state, 'ABSENT')
    assert.equal(h.ipcMain.listenerCount(PLUGIN_BRIDGE_CLIENT_ROUTE), 0)
    oldListener({ sender: contents, senderFrame: contents.mainFrame }, ping('2'))
    assert.equal(contents.sent.filter(x => x.message.type === 'response').length, 0)
    assert.equal(contents.sent.at(-1).message.type, 'runtime-closed')
  } finally { cleanup.resolve(); await h.runtime.close() }
})

test('normal close removes old authority before await and replacement cannot inherit an old listener', async () => {
  const snapshot = await runtimeSnapshot()
  const h = harness(); await h.runtime.open(snapshot, 'hello')
  const contents = h.views[0].webContents
  const oldGeneration = h.runtime.status.generation
  const oldListener = h.ipcMain.listeners(PLUGIN_BRIDGE_CLIENT_ROUTE)[0]
  const cleanup = deferred()
  h.currentSession.closeAllConnections = () => cleanup.promise
  const closing = h.runtime.close()
  assert.equal(h.runtime.status.state, 'ABSENT')
  assert.equal(h.ipcMain.listenerCount(PLUGIN_BRIDGE_CLIENT_ROUTE), 0)
  const replacement = h.runtime.open(snapshot, 'hello')
  try {
    await flush(); assert.equal(h.views.length, 1)
    cleanup.resolve(); await closing; await replacement
    assert.ok(h.runtime.status.generation > oldGeneration)
    const next = h.views[1].webContents
    h.ipcMain.emit(PLUGIN_BRIDGE_CLIENT_ROUTE, { sender: next, senderFrame: next.mainFrame }, ping('1'))
    oldListener({ sender: contents, senderFrame: contents.mainFrame }, '{"type":"cancel","protocolMajor":1,"requestId":"1"}')
    await flush()
    assert.equal(next.sent.at(-1).message.ok, true)
    assert.equal(h.ipcMain.listenerCount(PLUGIN_BRIDGE_CLIENT_ROUTE), 1)
  } finally { cleanup.resolve(); await replacement.catch(() => {}); await h.runtime.close() }
  assert.equal(h.ipcMain.listenerCount(PLUGIN_BRIDGE_CLIENT_ROUTE), 0)
})

test('a controlled runtime ping is canceled by the current Bridge exactly once and later pings still work', async () => {
  const snapshot = await runtimeSnapshot()
  const started = deferred()
  const aborted = deferred()
  let dispatchCount = 0
  const dispatchPing = signal => {
    dispatchCount++
    if (dispatchCount > 1) return null
    started.resolve()
    return new Promise(resolve => {
      const onAbort = () => {
        signal.removeEventListener('abort', onAbort)
        aborted.resolve()
        resolve(null)
      }
      if (signal.aborted) onAbort()
      else signal.addEventListener('abort', onAbort, { once: true })
    })
  }
  const h = harness(true, true, { dispatchPing })
  await h.runtime.open(snapshot, 'hello')
  const contents = h.views[0].webContents
  try {
    h.ipcMain.emit(PLUGIN_BRIDGE_CLIENT_ROUTE, { sender: contents, senderFrame: contents.mainFrame }, ping('1'))
    await flush()
    assert.equal(dispatchCount, 1, 'the Host must start the accepted ping before cancellation')
    await started.promise
    assert.equal(contents.sent.filter(item => item.message.type === 'response' && item.message.requestId === '1').length, 0)
    h.ipcMain.emit(PLUGIN_BRIDGE_CLIENT_ROUTE, { sender: contents, senderFrame: contents.mainFrame }, '{"type":"cancel","protocolMajor":1,"requestId":"1"}')
    await aborted.promise
    await flush()
    const terminal = contents.sent.filter(item => item.message.type === 'response' && item.message.requestId === '1')
    assert.equal(terminal.length, 1)
    assert.deepEqual(terminal[0].message, { type: 'response', protocolMajor: 1, requestId: '1', ok: false, error: { code: 'CANCELLED', retryable: false } })
    assert.equal(h.runtime.status.state, 'READY')
    h.ipcMain.emit(PLUGIN_BRIDGE_CLIENT_ROUTE, { sender: contents, senderFrame: contents.mainFrame }, ping('2'))
    await flush()
    assert.deepEqual(contents.sent.at(-1).message, { type: 'response', protocolMajor: 1, requestId: '2', ok: true, result: null })
  } finally { await h.runtime.close() }
})


test('lifecycle is opt-in, replays current state, and distinguishes recall from a new entry', async () => {
  const h = harness()
  await h.runtime.open(await runtimeSnapshot(), 'hello')
  const contents = h.views[0].webContents
  const events = () => contents.sent.map(entry => entry.message).filter(message => message.event === 'lifecycle.changed')
  h.runtime.notifyEnter()
  h.window.visible = true; h.runtime.notifyVisibility(true)
  assert.equal(events().length, 0, 'old SDK clients receive no new event envelopes')
  h.ipcMain.emit(PLUGIN_BRIDGE_CLIENT_ROUTE, { sender: contents, senderFrame: contents.mainFrame },
    '{"type":"request","protocolMajor":1,"requestId":"1","method":"lifecycle.subscribe","payload":null}')
  await new Promise(resolve => setImmediate(resolve))
  assert.deepEqual(events().map(message => message.payload.phase), ['enter', 'show'], JSON.stringify(contents.sent))
  assert.equal(events()[0].payload.entryCount, 1)
  h.runtime.notifyVisibility(false); h.runtime.notifyVisibility(false)
  h.runtime.notifyVisibility(true)
  assert.deepEqual(events().slice(-2).map(message => message.payload.phase), ['hide', 'show'])
  assert.equal(events().at(-1).payload.entryCount, 1, 'hotkey recall is not a new invocation')
  h.runtime.notifyEnter()
  assert.equal(events().at(-1).payload.entryCount, 2)
  const generation = events().at(-1).payload.generation
  const eventCount = events().length
  await h.runtime.close()
  h.runtime.notifyEnter(); h.runtime.notifyVisibility(true)
  assert.equal(events().length, eventCount)
  await h.runtime.open(await runtimeSnapshot(), 'hello')
  h.runtime.notifyEnter()
  assert.equal(h.views[1].webContents.sent.some(entry => entry.message.event === 'lifecycle.changed'), false)
  assert.notEqual(h.runtime.status.generation, generation)
  await h.runtime.close()
})

test('runtime applies pre-configured bounds and hidden state immediately on child view mount without 1x1 layout pass', async () => {
  const h = harness()
  const appliedBounds = []
  const appliedVisible = []
  const origAddChildView = h.window.contentView.addChildView
  h.window.getContentSize = () => [960, 680]
  h.window.contentView.addChildView = view => {
    const origSetBounds = view.setBounds.bind(view)
    const origSetVisible = view.setVisible.bind(view)
    view.setBounds = bounds => { appliedBounds.push(bounds); origSetBounds(bounds) }
    view.setVisible = visible => { appliedVisible.push(visible); origSetVisible(visible) }
    origAddChildView(view)
  }
  h.runtime.setBounds({ x: 0, y: 42, width: 960, height: 638 })
  h.runtime.setVisible(false)
  await h.runtime.open(await runtimeSnapshot(), 'hello')
  assert.deepEqual({ ...appliedBounds[0] }, { x: 0, y: 42, width: 960, height: 638 })
  assert.equal(appliedVisible[0], false)
  await h.runtime.close()
})

test('unfocusable floating window satisfies foreground gesture when visible with recent mouseDown', async t => {
  const { PluginManager } = await import('./plugin-manager.ts')
  const { mkdtemp, rm } = await import('node:fs/promises'); const { tmpdir } = await import('node:os')
  const root = await mkdtemp(join(tmpdir(), 'webtools-floating-gesture-')); t.after(() => rm(root, { recursive: true, force: true }))
  let clipboardWriteCount = 0
  const manager = new PluginManager({ userData: root, hostVersion: '0.1.0', confirm: async () => true, externalOpen: async () => {}, clipboardWrite() {},
    ai: { complete: async () => ({ text: '' }), getDefaultProviderInfo: async () => ({ providerName: 'test', model: 'test' }) } })
  await manager.initialize(); t.after(() => manager.close())
  const base = runtimeV3Manifest(); const grants = ['clipboard.write']
  const manifest = runtimeV3Manifest({ requestedCapabilities: grants, features: [{ ...base.features[0], requiredCapabilities: grants }] })
  await manager.install(runtimeV3Package(manifest), manager.session)
  await manager.setEnabled(manifest.id, true, manager.session)
  const h = harness(true, true, undefined, () => ({
    store: manager.store,
    effects: {
      confirm: async () => true,
      hasForegroundGesture: () => false,
      isAIConfigured: async () => false,
      completeAI: async () => ({ text: '' }),
      clipboardWrite: () => { clipboardWriteCount++ },
    },
  }))
  t.after(() => h.runtime.close())
  h.window.isFocusable = () => false
  h.window.isVisible = () => true
  h.window.isFocused = () => false
  const ticket = await manager.authorizeWebFeature({ pluginId: manifest.id, featureId: 'hello' }, null, a => h.runtime.openAuthority(a, undefined, { windowId: 'floating-1', ownsAuthority: false }).then(() => {}))
  await ticket.completion
  const view = h.views[0]
  view.getBounds = () => ({ x: 0, y: 0, width: 360, height: 585 })
  const contents = view.webContents
  contents.isFocused = () => false
  contents.emit('before-mouse-event', {}, { type: 'mouseDown', x: 10, y: 10 })
  const replies = []
  const origSend = contents.send.bind(contents)
  contents.send = (route, raw) => { origSend(route, raw); replies.push(JSON.parse(raw)) }
  h.ipcMain.emit(PLUGIN_BRIDGE_CLIENT_ROUTE, { sender: contents, senderFrame: contents.mainFrame }, encodeMessage({ type: 'request', protocolMajor: 1, requestId: '1', method: 'clipboard.write', payload: { text: 'floating copy' } }, 'client'))
  await waitUntil(() => replies.some(m => m.type === 'response' && m.requestId === '1'))
  const resp = replies.find(m => m.type === 'response' && m.requestId === '1')
  assert.equal(resp.ok, true, JSON.stringify(resp))
  assert.equal(clipboardWriteCount, 1)
})

test('clipboard.subscribe delivers clipboard.changed events and auto-unsubscribes on runtime close', async t => {
  const { PluginManager } = await import('./plugin-manager.ts')
  const { mkdtemp, rm } = await import('node:fs/promises'); const { tmpdir } = await import('node:os')
  const root = await mkdtemp(join(tmpdir(), 'webtools-clip-sub-')); t.after(() => rm(root, { recursive: true, force: true }))
  const manager = new PluginManager({ userData: root, hostVersion: '0.1.0', confirm: async () => true, externalOpen: async () => {}, clipboardWrite() {},
    ai: { complete: async () => ({ text: '' }), getDefaultProviderInfo: async () => ({ providerName: 'test', model: 'test' }) } })
  await manager.initialize(); t.after(() => manager.close())
  const base = runtimeV3Manifest(); const grants = ['clipboard.history.read']
  const manifest = runtimeV3Manifest({ requestedCapabilities: grants, features: [{ ...base.features[0], requiredCapabilities: grants }] })
  await manager.install(runtimeV3Package(manifest), manager.session)
  await manager.setEnabled(manifest.id, true, manager.session)

  const subs = new Map()
  const trace = []
  const h = harness(true, true, undefined, () => ({
    store: manager.store,
    effects: {
      confirm: async () => true,
      hasForegroundGesture: () => false,
      isAIConfigured: async () => false,
      completeAI: async () => ({ text: '' }),
      clipboardWrite() {},
    },
  }), undefined, 'normal', undefined, undefined, {
    async subscribe(gen, cb) { trace.push(['sub', gen]); subs.set(gen, cb) },
    async unsubscribe(gen) { trace.push(['unsub', gen]); subs.delete(gen) },
  })
  t.after(() => h.runtime.close())
  const ticket = await manager.authorizeWebFeature({ pluginId: manifest.id, featureId: 'hello' }, null, a => h.runtime.openAuthority(a).then(() => {}))
  await ticket.completion
  const view = h.views[0]
  assert.equal(view.options.webPreferences.additionalArguments.includes('--webtools-plugin-clipboard'), true)
  const contents = view.webContents
  const replies = []
  const origSend = contents.send.bind(contents)
  contents.send = (route, raw) => { origSend(route, raw); replies.push(JSON.parse(raw)) }

  h.ipcMain.emit(PLUGIN_BRIDGE_CLIENT_ROUTE, { sender: contents, senderFrame: contents.mainFrame }, encodeMessage({ type: 'request', protocolMajor: 1, requestId: '1', method: 'clipboard.subscribe', payload: null }, 'client'))
  await waitUntil(() => replies.some(m => m.type === 'response' && m.requestId === '1'))
  assert.equal(replies.find(m => m.type === 'response' && m.requestId === '1').ok, true)
  assert.equal(subs.size, 1)

  const [[gen, emitEntry]] = [...subs.entries()]
  emitEntry({ seq: 9, kind: 'text', capturedAt: 1700000000999, text: 'live-item' })
  await waitUntil(() => replies.some(m => m.type === 'event' && m.event === 'clipboard.changed'))
  assert.equal(replies.find(m => m.type === 'event' && m.event === 'clipboard.changed').payload.seq, 9)

  // 关闭运行时必须自动回收订阅，避免泄漏
  await h.runtime.close()
  assert.equal(subs.size, 0)
  assert.deepEqual(trace, [['sub', gen], ['unsub', gen]])
})

test('clipboard.subscribe rolls back subscription when aborted mid-flight (A4/I3)', async t => {
  const { PluginManager } = await import('./plugin-manager.ts')
  const { mkdtemp, rm } = await import('node:fs/promises'); const { tmpdir } = await import('node:os')
  const root = await mkdtemp(join(tmpdir(), 'webtools-clip-abort-')); t.after(() => rm(root, { recursive: true, force: true }))
  const manager = new PluginManager({ userData: root, hostVersion: '0.1.0', confirm: async () => true, externalOpen: async () => {}, clipboardWrite() {},
    ai: { complete: async () => ({ text: '' }), getDefaultProviderInfo: async () => ({ providerName: 'test', model: 'test' }) } })
  await manager.initialize(); t.after(() => manager.close())
  const base = runtimeV3Manifest(); const grants = ['clipboard.history.read']
  const manifest = runtimeV3Manifest({ requestedCapabilities: grants, features: [{ ...base.features[0], requiredCapabilities: grants }] })
  await manager.install(runtimeV3Package(manifest), manager.session)
  await manager.setEnabled(manifest.id, true, manager.session)

  const subs = new Map()
  const trace = []
  const gate = deferred()
  const h = harness(true, true, undefined, () => ({
    store: manager.store,
    effects: {
      confirm: async () => true,
      hasForegroundGesture: () => false,
      isAIConfigured: async () => false,
      completeAI: async () => ({ text: '' }),
      clipboardWrite() {},
    },
  }), undefined, 'normal', undefined, undefined, {
    async subscribe(gen, cb) {
      trace.push(['sub-start', gen])
      await gate.promise
      subs.set(gen, cb)
      trace.push(['sub-done', gen])
    },
    async unsubscribe(gen) {
      trace.push(['unsub', gen])
      subs.delete(gen)
    },
  })
  t.after(() => h.runtime.close())
  const ticket = await manager.authorizeWebFeature({ pluginId: manifest.id, featureId: 'hello' }, null, a => h.runtime.openAuthority(a).then(() => {}))
  await ticket.completion
  const contents = h.views[0].webContents
  const replies = []
  const origSend = contents.send.bind(contents)
  contents.send = (route, raw) => { origSend(route, raw); replies.push(JSON.parse(raw)) }

  // 发起 clipboard.subscribe 后在其挂起期间发送 cancel 帧触发 signal abort
  h.ipcMain.emit(PLUGIN_BRIDGE_CLIENT_ROUTE, { sender: contents, senderFrame: contents.mainFrame }, encodeMessage({ type: 'request', protocolMajor: 1, requestId: '1', method: 'clipboard.subscribe', payload: null }, 'client'))
  await waitUntil(() => trace.length === 1)
  h.ipcMain.emit(PLUGIN_BRIDGE_CLIENT_ROUTE, { sender: contents, senderFrame: contents.mainFrame }, encodeMessage({ type: 'cancel', protocolMajor: 1, requestId: '1' }, 'client'))
  await waitUntil(() => replies.some(m => m.type === 'response' && m.requestId === '1'))
  const resp = replies.find(m => m.type === 'response' && m.requestId === '1')
  assert.equal(resp.ok, false)
  assert.equal(resp.error.code, 'CANCELLED')

  // 底层 subscribe 随后落定，运行时必须自动补偿退订，最终不残留已订阅状态
  gate.resolve()
  await waitUntil(() => trace.some(item => item[0] === 'unsub'))
  assert.equal(subs.size, 0)
})

test('performCloseRuntime aborts in-flight ai.stream HTTP signal immediately on window close (#7)', async t => {
  const { PluginManager } = await import('./plugin-manager.ts')
  const { encodeMessage } = await import('webtools-plugin-sdk/internal/web/protocol.mjs')
  const { mkdtemp, rm } = await import('node:fs/promises'); const { tmpdir } = await import('node:os')
  const root = await mkdtemp(join(tmpdir(), 'webtools-ai-stream-close-')); t.after(() => rm(root, { recursive: true, force: true }))
  const manager = new PluginManager({ userData: root, hostVersion: '0.1.0', confirm: async () => true, externalOpen: async () => {}, clipboardWrite: () => {},
    ai: { complete: async () => ({ text: '' }), getDefaultProviderInfo: async () => ({ providerName: 'test', model: 'test' }) } })
  await manager.initialize(); t.after(() => manager.close())
  const manifest = runtimeV3Manifest({ requestedCapabilities: ['sharedAI.complete'], features: [{ ...runtimeV3Manifest().features[0], requiredCapabilities: ['sharedAI.complete'] }] })
  await manager.install(runtimeV3Package(manifest), manager.session)
  await manager.setEnabled(manifest.id, true, manager.session)

  let streamSignal
  const h = harness(true, true, undefined, () => ({
    store: manager.store,
    effects: {
      confirm: async () => true,
      hasForegroundGesture: () => true,
      isAIConfigured: async () => true,
      completeAI: async () => ({ text: '' }),
      streamAI: (_prompt, signal) => {
        streamSignal = signal
        return new Promise(() => {})
      },
      clipboardWrite() {},
    },
  }))
  t.after(() => h.runtime.close())
  const ticket = await manager.authorizeWebFeature({ pluginId: manifest.id, featureId: 'hello' }, null, a => h.runtime.openAuthority(a).then(() => {}))
  await ticket.completion

  const view = h.views[0]
  view.getBounds = () => ({ x: 0, y: 0, width: 360, height: 585 })
  const contents = view.webContents
  contents.emit('before-mouse-event', {}, { type: 'mouseDown', x: 10, y: 10 })
  h.ipcMain.emit(PLUGIN_BRIDGE_CLIENT_ROUTE, { sender: contents, senderFrame: contents.mainFrame }, encodeMessage({ type: 'request', protocolMajor: 1, requestId: '1', method: 'ai.stream', payload: { prompt: 'stream forever', streamId: 's-close' } }, 'client'))
  await waitUntil(() => Boolean(streamSignal))
  assert.equal(streamSignal.aborted, false)

  // 关闭窗口触发 performCloseRuntime，必须在途立即 abort
  await h.runtime.close()
  assert.equal(streamSignal.aborted, true)
})

test('Zero-Authority warm pool revokes all capabilities during hide, aborts automation, and seamlessly resumes with new authority', async t => {
  const { PluginManager } = await import('./plugin-manager.ts')
  const { encodeMessage } = await import('webtools-plugin-sdk/internal/web/protocol.mjs')
  const { mkdtemp, rm } = await import('node:fs/promises'); const { tmpdir } = await import('node:os')
  const root = await mkdtemp(join(tmpdir(), 'webtools-zero-auth-pool-')); t.after(() => rm(root, { recursive: true, force: true }))
  const manager = new PluginManager({ userData: root, hostVersion: '0.1.0', confirm: async () => true, externalOpen: async () => {}, clipboardWrite: () => {} })
  await manager.initialize(); t.after(() => manager.close())
  const capabilities = ['plugin.window.manage', 'system.notification', 'system.path.open', 'clipboard.history.read', 'plugin.tasks', 'system.browser.automation', 'plugin.storage.read', 'plugin.storage.write']
  const manifest = runtimeV3Manifest({ requestedCapabilities: capabilities, features: [{ ...runtimeV3Manifest().features[0], requiredCapabilities: capabilities }] })
  await manager.install(runtimeV3Package(manifest), manager.session)
  await manager.setEnabled(manifest.id, true, manager.session)

  const subscribed = []
  const unsubscribed = []
  let activeClipboardListener = null
  let automationSignal = null
  let notifyCount = 0
  const clipboardSubscription = {
    async subscribe(gen, listener) { subscribed.push(gen); activeClipboardListener = listener },
    async unsubscribe(gen) { unsubscribed.push(gen); activeClipboardListener = null },
  }
  const h = harness(true, true, undefined, () => ({
    store: manager.store,
    effects: {
      confirm: async () => true,
      hasForegroundGesture: () => true,
      clipboardWrite() {},
      notify: async () => { notifyCount++ },
      showInFolder: async () => {},
      browserOpen: (_pluginId, _url, signal) => {
        automationSignal = signal
        return new Promise((_, reject) => {
          signal.addEventListener('abort', () => reject(new Error('Automation aborted')), { once: true })
        })
      },
      browserStep: async () => ({ ok: true }),
    },
  }), undefined, 'normal', undefined, undefined, clipboardSubscription)
  t.after(() => h.runtime.close())

  let firstAuthority = null
  const ticket1 = await manager.authorizeWebFeature({ pluginId: manifest.id, featureId: 'hello' }, null, async a => {
    firstAuthority = a
    await h.runtime.openAuthority(a)
  })
  await ticket1.completion
  h.window.visible = true
  h.runtime.notifyEnter()
  h.runtime.notifyVisibility(true)

  const view = h.views[0]
  view.getBounds = () => ({ x: 0, y: 0, width: 360, height: 585 })
  const contents = view.webContents
  const sendReq = (requestId, method, payload = null) => {
    h.ipcMain.emit(PLUGIN_BRIDGE_CLIENT_ROUTE, { sender: contents, senderFrame: contents.mainFrame },
      encodeMessage({ type: 'request', protocolMajor: 1, requestId, method, payload }, 'client'))
  }
  const responseFor = requestId => contents.sent.find(item => item.message.type === 'response' && item.message.requestId === requestId)?.message

  sendReq('1', 'clipboard.subscribe')
  sendReq('2', 'lifecycle.subscribe')
  contents.emit('before-mouse-event', {}, { type: 'mouseDown', x: 10, y: 10 })
  sendReq('3', 'system.browserOpen', { url: 'https://example.com' })
  await waitUntil(() => Boolean(responseFor('1')) && Boolean(responseFor('2')) && Boolean(automationSignal))
  assert.equal(responseFor('1').ok, true)
  assert.equal(responseFor('2').ok, true)
  assert.equal(subscribed.length, 1)
  assert.equal(automationSignal.aborted, false)

  // 入暖池：触发 hide，吊销旧 authority，退订剪贴板并中止自动化 signal
  assert.equal(h.runtime.suspendToPool(), true)
  assert.equal(h.runtime.status.state, 'POOLED')
  assert.equal(firstAuthority.isCurrent(), false)
  assert.equal(automationSignal.aborted, true)
  await waitUntil(() => unsubscribed.length === 1)
  const lifecycleEvents = () => contents.sent.map(item => item.message).filter(msg => msg.event === 'lifecycle.changed')
  assert.equal(lifecycleEvents().at(-1)?.payload.phase, 'hide')

  // 池中隐藏期：即使推送剪贴板也不下发给插件；5 类无手势高危与普通能力全返回 STALE_RUNTIME
  activeClipboardListener?.({ seq: 98, kind: 'text', capturedAt: 1700000000998, text: 'should-not-deliver' })
  assert.equal(contents.sent.some(item => item.message.event === 'clipboard.changed'), false)

  const blockedMethods = [
    ['10', 'window.create', { title: 'x' }],
    ['11', 'system.notify', { title: 'hi', body: 'hidden' }],
    ['12', 'files.showInFolder', { path: 'C:\\Windows\\win.ini' }],
    ['13', 'clipboard.history', { limit: 10 }],
    ['14', 'clipboard.subscribe', null],
    ['15', 'tasks.subscribe', null],
    ['16', 'system.browserStep', { id: 'session-1', action: 'text', selector: 'body' }],
    ['17', 'storage.get', { key: 'k' }],
    ['18', 'storage.set', { key: 'k', value: 'v' }],
    ['19', 'lifecycle.subscribe', null],
    ['20', 'subInput.show', { placeholder: 'search' }],
  ]
  for (const [id, method, payload] of blockedMethods) sendReq(id, method, payload)
  await waitUntil(() => blockedMethods.every(([id]) => Boolean(responseFor(id))))
  for (const [id, method] of blockedMethods) {
    const resp = responseFor(id)
    assert.equal(resp.ok, false, `${method} should be rejected in warm pool`)
    assert.equal(resp.error.code, 'STALE_RUNTIME', `${method} should return STALE_RUNTIME`)
  }
  assert.equal(notifyCount, 0)

  // 以新 authority 唤醒同一视图，验证复用同一 generation、恢复能力并自动重订剪贴板
  let secondAuthority = null
  const ticket2 = await manager.authorizeWebFeature({ pluginId: manifest.id, featureId: 'hello' }, null, async a => {
    secondAuthority = a
    assert.equal(h.runtime.canResumeFromPool(a), true)
    h.runtime.resumeFromPool(a)
  })
  await ticket2.completion
  assert.equal(h.runtime.status.state, 'READY')
  assert.equal(h.views.length, 1)
  assert.equal(secondAuthority.isCurrent(), true)
  await waitUntil(() => subscribed.length === 2)
  activeClipboardListener?.({ seq: 99, kind: 'text', capturedAt: 1700000000999, text: 'live-after-resume' })
  assert.equal(contents.sent.filter(item => item.message.event === 'clipboard.changed').length, 1)

  sendReq('30', 'system.notify', { title: 'resumed', body: 'ok' })
  sendReq('31', 'storage.set', { key: 'k', value: 'resumed-val' })
  for (let i = 0; i < 100 && !(responseFor('30') && responseFor('31')); i++) {
    await new Promise(resolve => setTimeout(resolve, 10))
  }
  assert.ok(responseFor('30'), 'system.notify response received')
  assert.ok(responseFor('31'), 'storage.set response received')
  assert.equal(responseFor('30').ok, true, JSON.stringify(responseFor('30')))
  assert.equal(responseFor('31').ok, true, JSON.stringify(responseFor('31')))
  assert.equal(notifyCount, 1)
})

async function prepareShowHarness(t) {
  const { PluginManager } = await import('./plugin-manager.ts')
  const { mkdtemp, rm } = await import('node:fs/promises'); const { tmpdir } = await import('node:os')
  const root = await mkdtemp(join(tmpdir(), 'webtools-prepare-show-')); t.after(() => rm(root, { recursive: true, force: true }))
  const manager = new PluginManager({ userData: root, hostVersion: '0.1.0', confirm: async () => true, externalOpen: async () => {}, clipboardWrite() {},
    ai: { complete: async () => ({ text: '' }), getDefaultProviderInfo: async () => ({ providerName: 'test', model: 'test' }) } })
  await manager.initialize(); t.after(() => manager.close())
  const manifest = runtimeV3Manifest()
  await manager.install(runtimeV3Package(manifest), manager.session)
  await manager.setEnabled(manifest.id, true, manager.session)

  const h = harness(true, true, undefined, () => ({
    store: manager.store,
    effects: {
      confirm: async () => true,
      hasForegroundGesture: () => false,
      isAIConfigured: async () => false,
      completeAI: async () => ({ text: '' }),
      clipboardWrite() {},
    },
  }))
  t.after(() => h.runtime.close())

  let firstAuthority = null
  const ticket1 = await manager.authorizeWebFeature({ pluginId: manifest.id, featureId: 'hello' }, null, async a => {
    firstAuthority = a
    await h.runtime.openAuthority(a)
  })
  await ticket1.completion
  const contents = h.views[0].webContents
  const sendReq = (id, method, payload = null) => h.ipcMain.emit(
    PLUGIN_BRIDGE_CLIENT_ROUTE,
    { sender: contents, senderFrame: contents.mainFrame },
    encodeMessage({ type: 'request', protocolMajor: 1, requestId: id, method, payload }, 'client'),
  )
  const responseFor = id => contents.sent.map(item => item.message).find(msg => msg.type === 'response' && msg.requestId === id)
  const prepareEvents = () => contents.sent.map(item => item.message).filter(msg => msg.type === 'event' && msg.event === 'lifecycle.prepareShow')
  return { h, manager, manifest, firstAuthority, sendReq, responseFor, prepareEvents }
}

test('only an explicit no-listener signal releases a cold wait and a later subscription wins', async t => {
  const { h, sendReq, responseFor, prepareEvents } = await prepareShowHarness(t)
  h.runtime.notifyEnter()
  const cold = () => h.runtime.prepareForShow(260, { waitForSubscribeMs: 120 })
  let settled = false
  const pending = cold().then(value => { settled = true; return value })
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(settled, false)
  sendReq('1', 'lifecycle.prepareSkip')
  await waitUntil(() => Boolean(responseFor('1')))
  assert.equal(responseFor('1').ok, true)
  assert.equal(await pending, 'skipped')
  const immediate = await Promise.race([cold(), new Promise(resolve => setImmediate(() => resolve('still waiting')))])
  assert.equal(immediate, 'skipped')
  assert.equal(prepareEvents().length, 0)
  sendReq('2', 'lifecycle.prepareSubscribe')
  await waitUntil(() => Boolean(responseFor('2')))
  sendReq('3', 'lifecycle.prepareSkip')
  await waitUntil(() => Boolean(responseFor('3')))
  const subscribed = cold()
  await waitUntil(() => prepareEvents().length === 1)
  sendReq('4', 'lifecycle.prepareComplete', { prepareId: prepareEvents()[0].payload.prepareId })
  assert.equal(await subscribed, 'completed')
})

test('prepareForShow handles skipped, completed, mismatched prepareId, timeout, waitForSubscribe, and pool/close abort', async t => {
  const { h, manager, manifest, firstAuthority, sendReq, responseFor, prepareEvents } = await prepareShowHarness(t)

  // 1) 未订阅时零等待直接 skipped
  assert.equal(await h.runtime.prepareForShow(), 'skipped')
  assert.equal(prepareEvents().length, 0)

  // 2) waitForSubscribeMs 窗口内收到 lifecycle.prepareSubscribe 立刻进入握手并等待匹配 prepareId 回执
  h.runtime.notifyEnter()
  const waitingCold = h.runtime.prepareForShow(200, { waitForSubscribeMs: 80 })
  sendReq('1', 'lifecycle.prepareSubscribe', null)
  await waitUntil(() => prepareEvents().length === 1)
  const firstPrepare = prepareEvents()[0].payload
  assert.equal(firstPrepare.featureId, 'hello')
  assert.equal(firstPrepare.entryCount, 1)

  // 过期或错误的 prepareId 不得误放行
  let coldDone = false
  waitingCold.then(() => { coldDone = true })
  sendReq('2', 'lifecycle.prepareComplete', { prepareId: 'wrong-prepare-id' })
  await waitUntil(() => Boolean(responseFor('2')))
  await new Promise(resolve => setTimeout(resolve, 15))
  assert.equal(coldDone, false)

  sendReq('3', 'lifecycle.prepareComplete', { prepareId: firstPrepare.prepareId })
  assert.equal(await waitingCold, 'completed')

  // 3) 插件不回执时按有界超时兜底放行
  assert.equal(await h.runtime.prepareForShow(30), 'timeout')
  assert.equal(prepareEvents().length, 2)

  // 4) 等待期间 suspendToPool 立即 aborted，且 POOLED 态拒绝 prepareSubscribe/prepareComplete
  const waitingPool = h.runtime.prepareForShow(500)
  await waitUntil(() => prepareEvents().length === 3)
  assert.equal(h.runtime.suspendToPool(), true)
  assert.equal(await waitingPool, 'aborted')
  sendReq('4', 'lifecycle.prepareSubscribe', null)
  sendReq('5', 'lifecycle.prepareComplete', { prepareId: 'prep-stale' })
  await waitUntil(() => Boolean(responseFor('4')) && Boolean(responseFor('5')))
  assert.equal(responseFor('4').error.code, 'STALE_RUNTIME')
  assert.equal(responseFor('5').error.code, 'STALE_RUNTIME')
  sendReq('6', 'lifecycle.prepareSkip')
  await waitUntil(() => Boolean(responseFor('6')))
  assert.equal(responseFor('6').error.code, 'STALE_RUNTIME')

  // 5) 暖池唤醒后等待期间 authority.revoke 立即 aborted
  let secondAuthority = null
  const ticket2 = await manager.authorizeWebFeature({ pluginId: manifest.id, featureId: 'hello' }, null, async a => {
    secondAuthority = a
    h.runtime.resumeFromPool(a)
  })
  await ticket2.completion
  assert.equal(firstAuthority.isCurrent(), false)
  const waitingRevoke = h.runtime.prepareForShow(500)
  await waitUntil(() => prepareEvents().length === 4)
  secondAuthority.revoke()
  assert.equal(await waitingRevoke, 'aborted')
})

test('D1 Runtime: 跳板打开/复用/暖池重入严格绑定窗口上下文代次与可信前台新手势，阻止自动二次跳转与失焦跳转', async t => {
  const { mkdtemp, rm } = await import('node:fs/promises')
  const { tmpdir } = await import('node:os')
  const { PluginManager } = await import('./plugin-manager.ts')
  const root = await mkdtemp(join(tmpdir(), 'wt-runtime-d1-'))
  t.after(() => rm(root, { recursive: true, force: true }))
  const manager = new PluginManager({
    userData: root,
    hostVersion: '0.1.0',
    confirm: async () => true,
    externalOpen: async () => {},
    clipboardWrite: () => {},
    ai: { complete: async () => ({ text: 'ok', providerName: 'Mock', providerId: 'mock', model: 'mock' }), getDefaultProviderInfo: async () => ({ providerName: 'Mock', model: 'mock' }) },
  })
  await manager.initialize()
  t.after(() => manager.close())

  const manifest = runtimeV3Manifest({
    id: 'org.example.d1-runtime',
    requestedCapabilities: ['clipboard.write', 'plugin.navigation'],
    features: [{
      id: 'hello',
      title: 'Hello',
      entry: { kind: 'web-bundle', document: 'web/index.html' },
      requiredCapabilities: ['clipboard.write'],
      optionalCapabilities: ['plugin.navigation'],
      acceptedContexts: [{ type: 'none', sources: [] }],
    }],
  })
  await manager.install(runtimeV3Package(manifest), manager.session)
  await manager.setEnabled(manifest.id, true, manager.session)

  const redirected = []
  const h = harness(true, true, undefined, () => ({
    store: manager.store,
    effects: {
      confirm: async () => true,
      isAIConfigured: async () => false,
      completeAI: async () => ({ text: '' }),
      clipboardWrite: () => {},
      redirectFeature: async input => { redirected.push(input) },
    },
  }))
  t.after(() => h.runtime.close())
  const waitUntil = async (fn, tries = 50) => {
    for (let i = 0; i < tries; i++) {
      if (fn()) return
      await new Promise(resolve => setImmediate(resolve))
    }
    throw new Error('Timed out waiting for bridge response')
  }

  let auth1
  await (await manager.authorizeWebFeature({ pluginId: manifest.id, featureId: 'hello' }, manager.session, async a => {
    auth1 = a
    await h.runtime.openAuthority(a, undefined, { redirectDepth: 1 })
  })).completion
  const view = h.views[0]
  view.getBounds = () => ({ x: 0, y: 0, width: 960, height: 620 })
  const sendReq = (id, method, payload) => {
    h.ipcMain.emit(PLUGIN_BRIDGE_CLIENT_ROUTE, { sender: view.webContents, senderFrame: view.webContents.mainFrame },
      encodeMessage({ type: 'request', protocolMajor: 1, requestId: id, method, payload }, 'client'))
  }
  const responseFor = id => view.webContents.sent
    .map(item => item.message)
    .find(msg => msg?.type === 'response' && msg.requestId === id)

  const redirectPayload = { pluginId: 'webtools.translation', featureId: 'translate-text', context: { type: 'text', text: '测试文本😀' } }

  // 1) 跳板直开 (redirectDepth=1) 无真实用户点击 -> 拦截 LIMIT_EXCEEDED (REDIRECT_DEPTH_EXCEEDED)
  sendReq('1', 'host.redirect', redirectPayload)
  await waitUntil(() => Boolean(responseFor('1')))
  assert.equal(responseFor('1').ok, false)
  assert.equal(responseFor('1').error.code, 'LIMIT_EXCEEDED')

  // 2) 真实前台鼠标点击 -> 仅允许一次独立跳转，且 depth 归零为 0 透传给目标
  view.webContents.emit('before-mouse-event', {}, { type: 'mouseDown', x: 10, y: 10 })
  sendReq('2', 'host.redirect', redirectPayload)
  await waitUntil(() => Boolean(responseFor('2')))
  assert.equal(responseFor('2').ok, true)
  assert.equal(redirected.length, 1)
  assert.equal(redirected[0].depth, 0)
  assert.equal(redirected[0].context.text, '测试文本😀')

  // 3) 同一次手势内自动第二次跳转 -> 被拦截 LIMIT_EXCEEDED
  sendReq('3', 'host.redirect', redirectPayload)
  await waitUntil(() => Boolean(responseFor('3')))
  assert.equal(responseFor('3').ok, false)
  assert.equal(responseFor('3').error.code, 'LIMIT_EXCEEDED')
  assert.equal(redirected.length, 1)

  // 4) 窗口复用 updateContext(..., redirectDepth=1) 立即清空旧手势
  view.webContents.emit('before-mouse-event', {}, { type: 'mouseDown', x: 12, y: 12 })
  h.runtime.updateContext(undefined, null, 1)
  sendReq('4', 'host.redirect', redirectPayload)
  await waitUntil(() => Boolean(responseFor('4')))
  assert.equal(responseFor('4').ok, false)
  assert.equal(responseFor('4').error.code, 'LIMIT_EXCEEDED')

  // 5) 失焦窗口即使有点击也拒绝
  view.webContents.emit('before-mouse-event', {}, { type: 'mouseDown', x: 14, y: 14 })
  h.window.isFocused = () => false
  sendReq('5', 'host.redirect', redirectPayload)
  await waitUntil(() => Boolean(responseFor('5')))
  assert.equal(responseFor('5').ok, false)
  h.window.isFocused = () => true

  // 6) 暖池挂起 + 重入 (redirectDepth=1)：旧手势作废，新点击可独立跳转一次
  assert.equal(h.runtime.suspendToPool(), true)
  let auth2
  await (await manager.authorizeWebFeature({ pluginId: manifest.id, featureId: 'hello' }, manager.session, async a => {
    auth2 = a
    h.runtime.resumeFromPool(a, undefined, null, 1)
  })).completion
  sendReq('6', 'host.redirect', redirectPayload)
  await waitUntil(() => Boolean(responseFor('6')))
  assert.equal(responseFor('6').ok, false)
  assert.equal(responseFor('6').error.code, 'LIMIT_EXCEEDED')

  view.webContents.emit('before-mouse-event', {}, { type: 'mouseDown', x: 16, y: 16 })
  sendReq('7', 'host.redirect', redirectPayload)
  await waitUntil(() => Boolean(responseFor('7')))
  assert.equal(responseFor('7').ok, true)
  assert.equal(redirected.length, 2)
  assert.equal(auth1.isCurrent(), false)
  auth2.revoke()
})
