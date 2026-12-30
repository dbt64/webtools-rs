import test from 'node:test'
import assert from 'node:assert/strict'
import { readFile, mkdtemp, rm, open, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join, extname } from 'node:path'
import { stripTypeScriptTypes } from 'node:module'
import { runInNewContext } from 'node:vm'
import { PluginManager } from './plugin-manager.ts'
import { completeSharedAIForWeb } from './web-host-capabilities.ts'
import { formatPluginConsentDetail } from './plugin-consent-view.ts'
import { fail } from './errors.ts'
import { LIMITS } from './manifest.ts'
import { LIMITS_V3 } from 'webtools-plugin-sdk/internal/runtime-v3/manifest-v3.mjs'
import { runtimeV3Manifest, runtimeV3Package } from './fixtures.mjs'

test('local file picker admits valid v3 packages above the legacy archive cap and still bounds reads', async t => {
  const root = await mkdtemp(join(tmpdir(), 'webtools-local-package-'))
  t.after(() => rm(root, { recursive: true, force: true }))
  const path = join(root, '本地 模型.wtplugin')
  const source = stripTypeScriptTypes((await readFile(new URL('./electron-plugin-host.ts', import.meta.url), 'utf8'))
    .replace(/^import .*\r?\n/gm, '').replace('export function createElectronPluginHost', 'function createElectronPluginHost'))
  const dialog = { showOpenDialog: async () => ({ canceled: false, filePaths: [path] }), showMessageBox: async () => ({ response: 1 }) }
  const createHost = runInNewContext(`${source}\ncreateElectronPluginHost`, {
    PluginManager, completeSharedAIForWeb, formatPluginConsentDetail, fail, LIMITS, LIMITS_V3, join, extname, Buffer, open,
    app: {}, dialog, pluginRuntimeSession: { withHostDialog: (_window, show) => show() }, clipboard: {}, shell: {}, nativeImage: {},
    electronCipher: {}, createPluginWorkflowEffects: () => ({}), readClipboardImage: () => null, transcodeMedia: async () => null,
  })
  const window = { isDestroyed: () => false, webContents: { isDestroyed: () => false } }
  const host = createHost({ userData: root, hostVersion: '0.1.0', sharedAI: {}, dataStore: {}, getWindow: () => window })
  t.after(() => host.manager.close())
  await host.manager.initialize()
  const m = runtimeV3Manifest()
  m.runtimeFiles.push({ path: 'web/large.js', role: 'web', mediaType: 'text/javascript' })
  const archive = runtimeV3Package(m, [
    { name: 'web/index.html', data: '<!doctype html>' },
    { name: 'web/large.js', data: Buffer.alloc(LIMITS.archive, 32) },
  ])
  assert.ok(archive.length > LIMITS.archive)
  await writeFile(path, archive)
  const picked = await host.choosePackage()
  assert.ok(archive.equals(picked))
  assert.equal((await host.manager.install(picked, host.manager.session)).outcome, 'installed')
  const oversized = await open(path, 'w')
  try { await oversized.truncate(LIMITS_V3.archive + 1) } finally { await oversized.close() }
  await assert.rejects(host.choosePackage(), { code: 'INVALID_PACKAGE' })
})

test('production Host confirmation passes the same abort signal into Electron MessageBox options', async t => {
  const root = await mkdtemp(join(tmpdir(), 'webtools-dialog-signal-')); t.after(() => rm(root, { recursive: true, force: true }))
  const source = stripTypeScriptTypes((await readFile(new URL('./electron-plugin-host.ts', import.meta.url), 'utf8'))
    .replace(/^import .*\r?\n/gm, '').replace('export function createElectronPluginHost', 'function createElectronPluginHost'))
  let captured; let open = false
  const dialog = { showMessageBox: (_window, options) => {
    captured = options; open = true
    return new Promise(resolve => options.signal?.addEventListener('abort', () => { open = false; resolve({ response: 0 }) }, { once: true }))
  } }
  const pluginRuntimeSession = { withHostDialog: (_window, openDialog) => openDialog() }
  const createHost = runInNewContext(`${source}\ncreateElectronPluginHost`, { PluginManager, completeSharedAIForWeb, formatPluginConsentDetail,
    fail, LIMITS, join, extname, app: {}, dialog, pluginRuntimeSession, clipboard: { writeText: () => {} }, shell: {}, nativeImage: {},
    electronCipher: { isAvailable: async () => true, encrypt: async v => v, decrypt: async v => v },
    createPluginWorkflowEffects: () => ({}), readClipboardImage: () => null, transcodeMedia: async () => null })
  const window = { isDestroyed: () => false, webContents: { isDestroyed: () => false } }
  const host = createHost({ userData: root, hostVersion: '0.1.0', sharedAI: {}, dataStore: {}, getWindow: () => window })
  t.after(() => host.manager.close())
  const controller = new AbortController()
  const pending = host.webEffects.confirm({ kind: 'ai', pluginId: 'org.example.test', name: 'Test', version: '1.0.0', manifestVersion: 2, preview: 'synthetic' }, controller.signal)
  assert.equal(captured.signal, controller.signal); assert.equal(open, true)
  controller.abort(); assert.equal(await pending, false); assert.equal(open, false)
})

test('clipboard files pipe propagates CLIPBOARD_ERROR instead of silently falling back to helper', async t => {
  const root = await mkdtemp(join(tmpdir(), 'webtools-clip-err-')); t.after(() => rm(root, { recursive: true, force: true }))
  const source = stripTypeScriptTypes((await readFile(new URL('./electron-plugin-host.ts', import.meta.url), 'utf8'))
    .replace(/^import .*\r?\n/gm, '').replace('export function createElectronPluginHost', 'function createElectronPluginHost'))
  const createHost = runInNewContext(`${source}\ncreateElectronPluginHost`, { PluginManager, completeSharedAIForWeb, formatPluginConsentDetail,
    fail, LIMITS, join, extname, app: {}, dialog: { showMessageBox: async () => ({ response: 1 }) }, pluginRuntimeSession: { withHostDialog: (_w, fn) => fn() },
    clipboard: { writeText: () => {} }, shell: {}, nativeImage: {},
    electronCipher: { isAvailable: async () => true, encrypt: async v => v, decrypt: async v => v },
    createPluginWorkflowEffects: () => ({}), readClipboardImage: () => null, transcodeMedia: async () => null })
  const host = createHost({
    userData: root, hostVersion: '0.1.0', sharedAI: {}, dataStore: {}, getWindow: () => null,
    readClipboardFiles: async () => { throw Object.assign(new Error('clipboard locked'), { code: 'CLIPBOARD_ERROR' }) },
  })
  t.after(() => host.manager.close())
  await assert.rejects(() => host.webEffects.clipboardReadFiles(), err => err.code === 'CLIPBOARD_ERROR' && err.message === 'clipboard locked')
})

test('startFileDrag rejects UNC, device paths, malformed DATA icon and guards destroyed webContents', async t => {
  const { writeFile, lstat } = await import('node:fs/promises')
  const root = await mkdtemp(join(tmpdir(), 'webtools-drag-guard-')); t.after(() => rm(root, { recursive: true, force: true }))
  const localFile = join(root, 'demo.txt')
  await writeFile(localFile, 'ok')
  const source = stripTypeScriptTypes((await readFile(new URL('./electron-plugin-host.ts', import.meta.url), 'utf8'))
    .replace(/^import .*\r?\n/gm, '').replace('export function createElectronPluginHost', 'function createElectronPluginHost'))
  const dataUrlCalls = []
  let createFromPathCalled = 0
  let startDragCalls = 0
  const nativeImageStub = {
    createFromDataURL: url => { dataUrlCalls.push(url); return { isEmpty: () => false } },
    createFromPath: () => { createFromPathCalled++; return { isEmpty: () => false } },
  }
  const createHost = runInNewContext(`${source}\ncreateElectronPluginHost`, { PluginManager, completeSharedAIForWeb, formatPluginConsentDetail,
    fail, LIMITS, join, extname, lstat, app: {}, dialog: { showMessageBox: async () => ({ response: 1 }) }, pluginRuntimeSession: { withHostDialog: (_w, fn) => fn() },
    clipboard: { writeText: () => {} }, shell: {}, nativeImage: nativeImageStub,
    electronCipher: { isAvailable: async () => true, encrypt: async v => v, decrypt: async v => v },
    createPluginWorkflowEffects: () => ({}), readClipboardImage: () => null, transcodeMedia: async () => null })
  let destroyed = false
  const fakeContents = { isDestroyed: () => destroyed, startDrag: () => { startDragCalls++ } }
  const host = createHost({ userData: root, hostVersion: '0.1.0', sharedAI: {}, dataStore: {}, getWindow: () => ({ isDestroyed: () => false, webContents: fakeContents }) })
  t.after(() => host.manager.close())
  const effects = host.webEffectsForWindow(() => ({ isDestroyed: () => false, webContents: fakeContents }))

  await assert.rejects(() => effects.startFileDrag(['\\\\attacker\\share\\a.txt'], undefined, fakeContents), e => e.code === 'INVALID_INPUT')
  await assert.rejects(() => effects.startFileDrag(['\\\\?\\C:\\x'], undefined, fakeContents), e => e.code === 'INVALID_INPUT')
  await assert.rejects(() => effects.startFileDrag([localFile], 'DATA:image/png;base64,...', fakeContents), e => e.code === 'INVALID_INPUT')
  await assert.rejects(() => effects.startFileDrag([localFile], 'C:\\evil.png', fakeContents), e => e.code === 'INVALID_INPUT')
  assert.equal(createFromPathCalled, 0)

  // 合法大写前缀 DataURL 规范化为小写并只走 createFromDataURL，不触发 createFromPath
  await effects.startFileDrag([localFile], 'DATA:image/png;base64,iVBORw0KGgo=', fakeContents)
  assert.equal(createFromPathCalled, 0)
  assert.equal(startDragCalls, 1)
  assert.equal(dataUrlCalls.includes('data:image/png;base64,iVBORw0KGgo='), true)

  // 异步 lstat 后 webContents 已销毁时必须拦截，不得调用 startDrag
  let checkCount = 0
  const raceContents = { isDestroyed: () => (++checkCount) > 1, startDrag: () => { startDragCalls++ } }
  await assert.rejects(() => effects.startFileDrag([localFile], undefined, raceContents), e => e.code === 'NOT_AVAILABLE')
  assert.equal(startDragCalls, 1)
})

test('electron-plugin-host getKnownPath defensively rejects internal Electron path names (#6)', async t => {
  const root = await mkdtemp(join(tmpdir(), 'webtools-known-path-')); t.after(() => rm(root, { recursive: true, force: true }))
  const source = stripTypeScriptTypes((await readFile(new URL('./electron-plugin-host.ts', import.meta.url), 'utf8'))
    .replace(/^import .*\r?\n/gm, '').replace('export function createElectronPluginHost', 'function createElectronPluginHost'))
  const called = []
  const createHost = runInNewContext(`${source}\ncreateElectronPluginHost`, { PluginManager, completeSharedAIForWeb, formatPluginConsentDetail,
    fail, LIMITS, join, extname, app: { getPath: name => { called.push(name); return `C:\\Mock\\${name}` } },
    dialog: { showMessageBox: async () => ({ response: 1 }) }, pluginRuntimeSession: { withHostDialog: (_w, fn) => fn() },
    clipboard: { writeText: () => {} }, shell: {}, nativeImage: {},
    electronCipher: { isAvailable: async () => true, encrypt: async v => v, decrypt: async v => v },
    createPluginWorkflowEffects: () => ({}), readClipboardImage: () => null, transcodeMedia: async () => null })
  const host = createHost({ userData: root, hostVersion: '0.1.0', sharedAI: {}, dataStore: {}, getWindow: () => null })
  t.after(() => host.manager.close())

  for (const name of ['desktop', 'downloads', 'documents', 'pictures', 'music', 'videos', 'temp']) {
    assert.equal(host.webEffects.getKnownPath(name), `C:\\Mock\\${name}`)
  }
  for (const bad of ['userData', 'appData', 'exe', 'home', 'logs']) {
    assert.throws(() => host.webEffects.getKnownPath(bad), e => e.code === 'INVALID_REQUEST')
  }
  assert.deepEqual(called, ['desktop', 'downloads', 'documents', 'pictures', 'music', 'videos', 'temp'])
})
