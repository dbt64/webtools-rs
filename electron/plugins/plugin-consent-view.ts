import type { InstalledPluginCapability as PluginCapability, PluginVersionChangeKind } from '../../src/shared/plugin-contracts.ts'
import { PLUGIN_CAPABILITY_CONSENT_NAMES } from '../../src/shared/capability-labels.ts'
import type { PluginConsent } from './permission-broker.ts'

const capabilityNames = PLUGIN_CAPABILITY_CONSENT_NAMES

const changeNames: Record<PluginVersionChangeKind, string> = {
  'new-install': '新安装',
  'same-version-replacement': '同版本内容替换',
  upgrade: '升级',
  downgrade: '降级',
}

function capabilityList(values: PluginCapability[]): string {
  return values.length ? values.map(value => capabilityNames[value]).join('、') : '无'
}

/** Human-readable details for the Main-owned native consent prompt. */
export function formatPluginConsentDetail(request: PluginConsent): string {
  const lines = [`${request.name}（${request.pluginId}）`]
  if (request.manifestVersion === 3 && request.runtimeKind === 'node') {
    lines.push('本地代码信任：此插件会在当前 Windows 用户身份下运行 Node.js 代码，可使用 Node.js、npm 依赖、文件系统和子进程访问该用户本来可访问的资源。WebTools 不提供 OS 级隔离。')
    lines.push('WebTools 边界：此信任不会授予 Manager 私有 IPC、Shared AI 原始凭据、SecretStore 或 NativeHost 特权接口。')
  }
  const change = request.versionChange
  if (change) {
    lines.push(`当前版本：${change.currentVersion ?? '未安装'}`)
    lines.push(`即将导入：${change.incomingVersion}`)
    lines.push(`操作类型：${changeNames[change.kind]}`)
    lines.push(`新增申请能力：${capabilityList(change.addedCapabilities)}`)
    lines.push(`不再申请能力：${capabilityList(change.removedCapabilities)}`)
    if (change.reauthorizationRequired) lines.push('权限影响：此版本需要重新授权缺少的申请能力；确认导入不会自动授权，启用前需单独确认。')
    else if (change.currentVersion) lines.push('权限影响：仍申请且已授予的能力会保留；此版本不再申请的能力将自动撤销。')
    else lines.push('权限影响：新插件将保持停用；导入不会自动授予申请的能力。')
  } else {
    lines.push(`版本：${request.version}`)
  }
  if (request.capabilities?.length) lines.push(`本次请求的能力：${capabilityList(request.capabilities)}`)
  if (request.preview) lines.push(request.preview)
  return lines.join('\n')
}
