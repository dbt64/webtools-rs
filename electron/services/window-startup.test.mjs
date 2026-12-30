import test from 'node:test'
import assert from 'node:assert/strict'
import { mkdtemp, readFile, readdir, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { bindWindowStartupTrace, presentWindow, traceWindowStartup, withWindowRequest } from './window-startup.ts'
import { PluginManager } from '../plugins/plugin-manager.ts'
import { runtimeV3Manifest, runtimeV3Package } from '../plugins/fixtures.mjs'

async function withTraceEnv(value, fn) {
  const previous = process.env.WEBTOOLS_STARTUP_TRACE_DIR
  if (value === undefined) delete process.env.WEBTOOLS_STARTUP_TRACE_DIR
  else process.env.WEBTOOLS_STARTUP_TRACE_DIR = value
  try {
    return await fn()
  } finally {
    if (previous === undefined) delete process.env.WEBTOOLS_STARTUP_TRACE_DIR
    else process.env.WEBTOOLS_STARTUP_TRACE_DIR = previous
  }
}

test('unfocusable floating handoff only shows inactive, including native fallback', async () => {
  await withTraceEnv(undefined, async () => {
    for (const swapped of [true, false]) {
      const calls = []
      const window = {
        isDestroyed: () => false, isMinimized: () => false, isFocusable: () => false,
        setOpacity() {}, showInactive() { calls.push('inactive') },
        show() { assert.fail('unexpected activating show') },
        focus() { assert.fail('unexpected focus') },
      }
      await withWindowRequest({ requestId: 'floating', entry: 'hotkey', pluginId: 'demo', startup: 'warm' },
        () => presentWindow(window, async () => { calls.push('handoff'); return swapped },
          () => assert.fail('unexpected focus restoration')))
      assert.equal(calls[0], 'handoff')
      assert.ok(calls.includes('inactive'))
    }
  })
})

test('warm focus recovery runs at native acknowledgement before show, never on fallback', async () => {
  await withTraceEnv(undefined, async () => {
    for (const swapped of [true, false]) {
      const calls = []
      const window = {
        isDestroyed: () => false, isMinimized: () => false, isFocusable: () => true,
        setOpacity() { calls.push('opacity') }, showInactive() { calls.push('inactive') },
        show() { calls.push('show') }, focus() { calls.push('focus') },
      }
      await withWindowRequest({ requestId: 'warm', entry: 'hotkey', pluginId: 'demo', startup: 'warm' },
        () => presentWindow(window, async () => { calls.push('ack'); return swapped }, () => calls.push('restore')))
      assert.deepEqual(calls, ['ack', swapped ? 'restore' : 'inactive', 'opacity', 'show', 'focus'])
    }
  })
})

test('superseded activation never restores, reveals or focuses a window on delayed handoff', async () => {
  for (const swapped of [true, false]) {
    const calls = []
    const window = {
      isDestroyed: () => false, isMinimized: () => true, isFocusable: () => true,
      setOpacity(value) { calls.push(value) }, restore() { assert.fail('unexpected restore') },
      showInactive() { assert.fail('unexpected reveal') }, show() { assert.fail('unexpected show') },
      focus() { assert.fail('unexpected focus') },
    }
    let active = true
    await withWindowRequest({ requestId: 'late', entry: 'panel', pluginId: 'demo', startup: 'cold' }, async () => {
      await presentWindow(window, async () => { active = false; return swapped },
        () => assert.fail('unexpected content focus'), () => active)
      await presentWindow(window, async () => assert.fail('unexpected duplicate handoff'))
    })
    assert.deepEqual(calls, [1])
  }
})

test('traceWindowStartup writes nothing when WEBTOOLS_STARTUP_TRACE_DIR is unset or relative', async t => {
  const probeDir = await mkdtemp(join(tmpdir(), 'webtools-trace-unset-'))
  t.after(() => rm(probeDir, { recursive: true, force: true }))

  await withTraceEnv(undefined, async () => {
    withWindowRequest({ requestId: 'req-unset', entry: 'launcher', pluginId: 'demo', startup: 'warm' }, () => {
      traceWindowStartup('plugin-authorize-start')
    })
  })

  await withTraceEnv('relative-trace-dir', async () => {
    traceWindowStartup('plugin-authorize-start')
  })

  const entries = await readdir(probeDir)
  assert.deepEqual(entries, [])
})

test('authorizeWebFeature traces sha256, materialize verify, and authorize stages with the same requestId', async t => {
  const traceDir = await mkdtemp(join(tmpdir(), 'webtools-trace-dir-'))
  const userData = await mkdtemp(join(tmpdir(), 'webtools-trace-plugin-'))
  t.after(async () => {
    await rm(traceDir, { recursive: true, force: true })
    await rm(userData, { recursive: true, force: true })
  })

  const manifest = runtimeV3Manifest({
    id: 'test.trace.node',
    runtime: { kind: 'node', preload: 'runtime/preload.cjs' },
    compatibility: { platforms: ['win32'], architectures: ['x64'], nodeAbi: process.versions.modules },
    features: [{ id: 'main', title: 'Main', entry: { kind: 'web-bundle', document: 'web/index.html' }, requiredCapabilities: [] }],
    runtimeFiles: [
      { path: 'web/index.html', role: 'web', mediaType: 'text/html' },
      { path: 'runtime/preload.cjs', role: 'node-preload', mediaType: 'text/javascript' },
    ],
  })
  const pkgBytes = runtimeV3Package(manifest, [
    { name: 'web/index.html', data: '<!doctype html><html><body>ok</body></html>' },
    { name: 'runtime/preload.cjs', data: 'module.exports = {}' },
  ])

  const manager = new PluginManager({
    userData,
    hostVersion: '0.1.0',
    confirm: async () => true,
    externalOpen: async () => undefined,
    clipboardWrite: () => undefined,
    ai: {
      complete: async () => ({ text: 'ok', providerName: 'Mock', providerId: 'mock', model: 'mock' }),
      getDefaultProviderInfo: async () => ({ providerName: 'Mock', model: 'mock' }),
    },
  })
  t.after(() => manager.close())

  await manager.initialize()
  await manager.install(pkgBytes, manager.session)
  await manager.setEnabled(manifest.id, true, manager.session)

  await withTraceEnv(traceDir, async () => {
    await withWindowRequest({ requestId: 'req-node-1', entry: 'launcher', pluginId: manifest.id, startup: 'warm' }, async () => {
      const bound = bindWindowStartupTrace()
      const ticket = await manager.authorizeWebFeature({ pluginId: manifest.id, featureId: 'main' }, null, async authority => {
        bound('custom-bound-stage')
        authority.revoke()
      })
      await ticket.completion
    })
  })

  const raw = await readFile(join(traceDir, 'electron-startup.jsonl'), 'utf8')
  const records = raw.trim().split('\n').map(line => JSON.parse(line)).filter(item => item.requestId === 'req-node-1')
  assert.deepEqual(
    records.map(item => item.stage),
    [
      'plugin-authorize-start',
      'plugin-archive-sha256-done',
      'plugin-materialize-verify-done',
      'plugin-authorize-done',
      'custom-bound-stage',
    ],
  )
  assert.ok(records.every(item => item.pluginId === manifest.id && item.startup === 'warm' && typeof item.monotonicMs === 'number'))
  assert.ok(records.every(item => item.processStartedUnixMs === performance.timeOrigin))
})
