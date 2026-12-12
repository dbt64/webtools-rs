// 校验宿主运行时与已安装 webtools-plugin-sdk 之间的版本目标、Manifest v3 能力闭集及结构化 UI 标签严格一致。
import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import { CAPABILITIES_V3 } from 'webtools-plugin-sdk/manifest'
import { V3_CAPABILITIES } from '../electron/plugins/plugin-registry.ts'
import { IMPLEMENTED_WEB_CAPABILITIES } from '../electron/plugins/web-feature-authority.ts'
import { INSTALLED_PLUGIN_CAPABILITIES } from '../src/shared/plugin-contracts.ts'
import {
  PLUGIN_CAPABILITY_CONSENT_NAMES,
  PLUGIN_CAPABILITY_DESCRIPTIONS,
  PLUGIN_CAPABILITY_LABELS,
  PLUGIN_PERMISSION_GROUPS,
} from '../src/shared/capability-labels.ts'

const root = new URL('../', import.meta.url)
const read = async p => JSON.parse(await readFile(new URL(p, root), 'utf8'))
const sortUnique = (items, label) => {
  const list = [...items]
  assert.equal(new Set(list).size, list.length, `${label} 存在重复能力项`)
  return list.sort()
}

const sdk = JSON.parse(await readFile(new URL(import.meta.resolve('webtools-plugin-sdk/package.json')), 'utf8'))
const target = JSON.parse(await readFile(new URL(import.meta.resolve('webtools-plugin-sdk/runtime-target.json')), 'utf8'))
const schemaV3 = JSON.parse(await readFile(new URL(import.meta.resolve('webtools-plugin-sdk/manifest.schema.v3.json')), 'utf8'))
const product = await read('package.json')
// 若宿主通过本地 file: 依赖接入 SDK，校验 node_modules 快照未滞后于源码目录版本
const sdkSpec = product.dependencies?.['webtools-plugin-sdk']
if (sdkSpec?.startsWith('file:') && sdkSpec.endsWith('.tgz')) {
  assert.equal(sdkSpec, `file:vendor/webtools-plugin-sdk-${sdk.version}.tgz`, 'SDK 包版本与本地安装不一致，请重新安装依赖')
  await readFile(new URL(sdkSpec.slice(5), root))
} else if (typeof sdkSpec === 'string' && sdkSpec.startsWith('file:')) {
  const sourceDir = new URL(sdkSpec.slice('file:'.length).replace(/\/?$/u, '/'), root)
  const sourceSdk = JSON.parse(await readFile(new URL('package.json', sourceDir), 'utf8'))
  if (sdk.version !== sourceSdk.version) {
    throw Error(`Installed SDK snapshot (${sdk.version}) drifted from local source (${sourceSdk.version}); run pnpm install`)
  }
}
if (target.productVersion !== product.version) throw Error('Runtime target product version drift')
const installedElectron = await read('node_modules/electron/package.json')
if (target.electronVersion !== installedElectron.version) throw Error('Runtime target Electron version drift')

// 1. SDK v3 能力闭集不得含 v1 专属 manager.page，且与 Schema v3、宿主注册表与运行权威严格相等
const sdkV3 = sortUnique(CAPABILITIES_V3, 'SDK CAPABILITIES_V3')
assert.equal(sdkV3.includes('manager.page'), false, 'SDK CAPABILITIES_V3 不得包含 v1 专属能力 manager.page')
assert.deepEqual(sortUnique(schemaV3.$defs.capability.enum, 'manifest.schema.v3.json capability enum'), sdkV3)
assert.deepEqual(sortUnique(V3_CAPABILITIES, 'Host V3_CAPABILITIES'), sdkV3)
assert.deepEqual(sortUnique(IMPLEMENTED_WEB_CAPABILITIES, 'Host IMPLEMENTED_WEB_CAPABILITIES'), sdkV3)

// 2. 宿主已安装能力全集 === CAPABILITIES_V3 ∪ {manager.page, network.domains}
const expectedInstalled = sortUnique([...CAPABILITIES_V3, 'manager.page', 'network.domains'], 'expected INSTALLED_PLUGIN_CAPABILITIES')
const actualInstalled = sortUnique(INSTALLED_PLUGIN_CAPABILITIES, 'Host INSTALLED_PLUGIN_CAPABILITIES')
assert.deepEqual(actualInstalled, expectedInstalled)

// 3. 结构化能力文案与分组覆盖全部已安装能力，无遗漏无重复
assert.deepEqual(sortUnique(Object.keys(PLUGIN_CAPABILITY_CONSENT_NAMES), 'PLUGIN_CAPABILITY_CONSENT_NAMES'), actualInstalled)
assert.deepEqual(sortUnique(Object.keys(PLUGIN_CAPABILITY_LABELS), 'PLUGIN_CAPABILITY_LABELS'), actualInstalled)
assert.deepEqual(sortUnique(Object.keys(PLUGIN_CAPABILITY_DESCRIPTIONS), 'PLUGIN_CAPABILITY_DESCRIPTIONS'), actualInstalled)
assert.deepEqual(sortUnique(PLUGIN_PERMISSION_GROUPS.flatMap(group => group.capabilities), 'PLUGIN_PERMISSION_GROUPS'), actualInstalled)

console.log(`Plugin toolchain ${sdk.version}: runtime target, ${sdkV3.length} v3 capabilities, and ${actualInstalled.length} UI label entries strictly agree`)
