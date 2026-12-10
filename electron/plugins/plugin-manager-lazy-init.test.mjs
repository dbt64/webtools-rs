import test from 'node:test'
import assert from 'node:assert/strict'
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { PluginManager } from './plugin-manager.ts'
import { runtimeV3Manifest, runtimeV3Package } from './fixtures.mjs'

async function createDeps(t) {
  const root = await mkdtemp(join(tmpdir(), 'webtools-lazy-init-'))
  t.after(() => rm(root, { recursive: true, force: true }))
  return {
    root,
    deps: {
      userData: root,
      hostVersion: '0.1.0',
      confirm: async () => true,
      externalOpen: async () => undefined,
      clipboardWrite: () => undefined,
      ai: {
        complete: async () => ({ text: 'ok', providerName: 'Mock', providerId: 'mock', model: 'mock' }),
        getDefaultProviderInfo: async () => ({ providerName: 'Mock', model: 'mock' }),
      },
    },
  }
}

test('deferPackageValidation skips reading .wtplugin during initialize and hydrates on demand', async t => {
  const { deps } = await createDeps(t)
  const m = runtimeV3Manifest()

  const installer = new PluginManager(deps)
  await installer.initialize()
  await installer.install(runtimeV3Package(m), installer.session)
  await installer.setEnabled(m.id, true, installer.session)
  installer.close()

  const lazy = new PluginManager(deps)
  t.after(() => lazy.close())
  const readPaths = []
  const originalRead = lazy.fs.read.bind(lazy.fs)
  lazy.fs.read = async (logical, max) => {
    readPaths.push(logical)
    return originalRead(logical, max)
  }

  let authorityNotifications = 0
  lazy.subscribeFeatureAuthorityChanged(() => { authorityNotifications += 1 })

  await lazy.initialize({ deferPackageValidation: true })
  assert.deepEqual(readPaths, ['registry.json'], '快速初始化只允许读取 registry.json，不得读取 .wtplugin')
  assert.equal(authorityNotifications, 0, '延后阶段尚未校验前不应提前广播权威变更')

  const fastList = await lazy.list({ hydrate: false })
  assert.equal(fastList.length, 1, '非水合快速列表应直接返回已登记插件摘要')
  assert.equal(fastList[0].id, m.id)
  assert.deepEqual(readPaths, ['registry.json'], 'list({ hydrate: false }) 不得触发 .wtplugin 读盘')

  await lazy.ensureHydrated()
  assert.ok(readPaths.some(item => item.endsWith('.wtplugin')), 'hydrate 后应完整校验并加载插件包')
  assert.equal(authorityNotifications, 1)

  const list = await lazy.list()
  assert.equal(list.length, 1)
  assert.equal(list[0].webFeatures.length, 1)
  assert.equal(list[0].webFeatures[0].id, 'hello')
})

test('authorizeWebFeature still verifies .wtplugin SHA-256 even before background hydration runs', async t => {
  const { root, deps } = await createDeps(t)
  const m = runtimeV3Manifest()

  const installer = new PluginManager(deps)
  await installer.initialize()
  const installed = await installer.install(runtimeV3Package(m), installer.session)
  await installer.setEnabled(m.id, true, installer.session)
  installer.close()

  const packagePath = join(root, 'plugins', 'packages', m.id, m.version, `${installed.plugin.hash}.wtplugin`)
  await writeFile(packagePath, Buffer.from('tampered-archive'))

  const lazy = new PluginManager(deps)
  t.after(() => lazy.close())
  await lazy.initialize({ deferPackageValidation: true })

  await assert.rejects(
    () => lazy.authorizeWebFeature({ pluginId: m.id, featureId: 'hello' }, lazy.session, async () => undefined),
    error => error?.code === 'INTEGRITY_FAILED',
  )
})

test('concurrent hydrateInstalledPackages does not revoke in-flight WebFeatureAuthority for valid plugin', async t => {
  const { deps } = await createDeps(t)
  const first = runtimeV3Manifest({ id: 'org.example.first', name: 'First Plugin' })
  const target = runtimeV3Manifest({ id: 'org.example.target', name: 'Target Plugin' })
  const clearedTargets = []

  const installer = new PluginManager(deps)
  await installer.initialize()
  await installer.install(runtimeV3Package(first), installer.session)
  await installer.setEnabled(first.id, true, installer.session)
  await installer.install(runtimeV3Package(target), installer.session)
  await installer.setEnabled(target.id, true, installer.session)
  installer.close()

  const lazy = new PluginManager({
    ...deps,
    clearTemporaryWindowTarget: id => { clearedTargets.push(id) },
  })
  t.after(() => lazy.close())
  await lazy.initialize({ deferPackageValidation: true })

  let revoked = false
  let openedAuthority
  const hydration = lazy.hydrateInstalledPackages()
  const { completion } = await lazy.authorizeWebFeature({ pluginId: target.id, featureId: 'hello' }, null, async authority => {
    openedAuthority = authority
    authority.onRevoke(() => { revoked = true })
    await new Promise(resolve => setTimeout(resolve, 60))
  })
  await Promise.all([hydration, completion])

  assert.equal(revoked, false, '后台水合不得吊销正在打开的插件权限票据')
  assert.equal(openedAuthority?.isCurrent(), true, '水合完成后正在运行的插件权限票据仍应保持有效')
  assert.deepEqual(clearedTargets, [], '健康插件水合不得误清临时窗口目标')
})
