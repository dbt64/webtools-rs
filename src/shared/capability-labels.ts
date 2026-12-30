import type { InstalledPluginCapability } from './plugin-contracts.ts'

export interface PluginPermissionGroup {
  readonly id: string
  readonly label: string
  readonly shortLabel: string
  readonly capabilities: readonly InstalledPluginCapability[]
}

/** 安装与授权原生确认弹窗使用的能力说明（与 INSTALLED_PLUGIN_CAPABILITIES 一一对应） */
export const PLUGIN_CAPABILITY_CONSENT_NAMES: Readonly<Record<InstalledPluginCapability, string>> = Object.freeze({
  'manager.page': '添加 Manager 页面',
  'plugin.config.read': '读取插件设置',
  'plugin.config.write': '保存插件设置',
  'plugin.storage.read': '读取插件私有数据（键值、文件和备份）',
  'plugin.storage.write': '保存插件私有数据（键值、文件和备份）',
  'plugin.storage.secrets': '安全存储凭据与密钥',
  'external.open': '通过系统浏览器打开 HTTP(S) 链接',
  'clipboard.write': '写入剪贴板',
  'sharedAI.complete': '使用共享 AI（授权后在前台操作下可将插件请求发送至当前配置的模型服务，不获取密钥）',
  'clipboard.read': '仅在原生操作后接收一次剪贴板文本',
  'clipboard.current.read': '读取当前剪贴板',
  'clipboard.history.read': '读取常驻剪贴板历史并监听剪贴板变更',
  'network.domains': '访问声明的网络域名（当前不支持）',
  'plugin.window.manage': '创建并管理插件窗口',
  'plugin.navigation': '跳转到其他已启用的插件功能并传递上下文',
  'system.file.select': '选择文件或文件夹',
  'system.file.save': '通过系统保存对话框导出纯文本（TXT）文件',
  'system.file.drag': '将文件拖出到其他应用',
  'system.path.open': '打开文件或文件夹',
  'system.file.trash': '移入回收站（仅移入回收站，不永久删除）',
  'system.file.icon': '读取本地文件图标',
  'system.notification': '发送系统通知',
  'system.input.paste': '向原应用粘贴文本、图像或文件',
  'system.input.simulate': '在前台操作下模拟键盘按键、文本输入与鼠标操作（危险系统快捷键已被禁止）',
  'system.browser.automation': '在可视浏览器中操作网页和读取内容（按插件隔离登录会话）',
  'system.media.transcode': '经选择保存位置后转换音视频（FFmpeg）',
  'system.media.image': '调整图片尺寸并转换 PNG/JPEG',
  'plugin.tasks': '经逐项确认后创建定时任务，在宿主托盘运行时执行',
  'system.screen.capture': '读取显示器信息并截取屏幕',
})

/** 插件管理界面使用的能力简短标签 */
export const PLUGIN_CAPABILITY_LABELS: Readonly<Record<InstalledPluginCapability, string>> = Object.freeze({
  'system.browser.automation': '操作插件独立的可视浏览器，读取和填写网页',
  'system.media.transcode': '经选择保存位置后转换音视频（FFmpeg）',
  'system.media.image': '调整图片尺寸并转换 PNG/JPEG',
  'plugin.tasks': '经确认创建与管理定时任务',
  'clipboard.read': '仅在原生操作后接收一次剪贴板文本',
  'network.domains': '访问声明的网络域名（当前不支持）',
  'plugin.window.manage': '创建并管理插件窗口',
  'plugin.navigation': '跳转到其他插件功能',
  'clipboard.current.read': '读取当前剪贴板',
  'clipboard.history.read': '读取剪贴板历史并监听变更',
  'system.file.select': '选择文件或文件夹',
  'system.file.save': '通过保存对话框导出纯文本文件',
  'system.file.drag': '拖出文件到其他应用',
  'system.path.open': '打开文件或文件夹',
  'system.file.trash': '移入回收站（仅移入回收站，不永久删除）',
  'system.file.icon': '读取本地文件图标',
  'system.notification': '发送系统通知',
  'system.input.paste': '向原应用粘贴内容',
  'system.input.simulate': '模拟键盘与鼠标输入',
  'system.screen.capture': '读取显示器信息、像素取色并截取屏幕',
  'manager.page': '添加 Manager 页面',
  'plugin.config.read': '读取插件设置',
  'plugin.config.write': '保存插件设置',
  'plugin.storage.read': '读取插件私有数据',
  'plugin.storage.write': '保存插件私有数据',
  'plugin.storage.secrets': '安全存储凭据与密钥',
  'external.open': '打开插件声明的网址',
  'clipboard.write': '写入剪贴板',
  'sharedAI.complete': '使用共享 AI',
})

/** 插件管理界面使用的能力详细描述 */
export const PLUGIN_CAPABILITY_DESCRIPTIONS: Readonly<Record<InstalledPluginCapability, string>> = Object.freeze({
  'system.browser.automation': '操作插件独立的可视浏览器，读取和填写网页',
  'system.media.transcode': '经选择保存位置后转换音视频（FFmpeg）',
  'system.media.image': '调整图片尺寸并转换 PNG/JPEG',
  'plugin.tasks': '逐项确认后由托盘宿主定时运行插件；插件窗口关闭后仍可执行。',
  'manager.page': '在 WebTools 中打开已有的兼容插件页面。',
  'plugin.config.read': '读取该插件自己的设置，不包括 WebTools 全局设置和密钥。',
  'plugin.config.write': '保存该插件自己的设置。',
  'plugin.storage.read': '读取该插件自己的私有数据。',
  'plugin.storage.write': '保存该插件自己的私有数据。',
  'plugin.storage.secrets': '使用 Windows DPAPI 安全存储和读取该插件自己的凭据与密钥，按插件隔离。',
  'clipboard.read': '仅在用户明确的原生操作后接收一次剪贴板文本。',
  'clipboard.write': '将插件结果写入系统剪贴板。',
  'external.open': '由 WebTools 打开插件声明的网址。',
  'sharedAI.complete': '授权后在前台操作下可将插件请求发送至当前配置的共享 AI 模型服务；插件不会获取提供方密钥。',
  'network.domains': '旧网络域名能力在当前宿主中不可授予。',
  'plugin.window.manage': '创建和管理属于该插件的辅助窗口，以及隐藏当前窗口或返回搜索框。',
  'plugin.navigation': '在用户前台操作下跳转到其他已启用的插件功能并传递上下文。',
  'clipboard.current.read': '在用户操作时读取当前剪贴板内容。',
  'clipboard.history.read': '读取宿主常驻记录的剪贴板历史，并在窗口打开时实时监听剪贴板变更。',
  'system.file.select': '通过系统对话框选择文件或文件夹。',
  'system.file.save': '在用户前台操作下，通过系统保存对话框将纯文本导出为指定的 .txt 文件，不能读写其他路径。',
  'system.file.drag': '在用户前台拖拽操作下将指定本地文件拖出到其他应用。',
  'system.path.open': '通过系统默认程序打开指定文件或文件夹。',
  'system.file.trash': '在用户前台操作下将指定本地文件或文件夹移入回收站（仅移入回收站，不永久删除）。',
  'system.file.icon': '读取指定本地文件或文件夹的系统图标（仅返回 32×32 PNG，受频次限制）。',
  'system.notification': '向 Windows 通知中心发送插件消息。',
  'system.input.paste': '在用户操作时向启动插件前的应用粘贴文本、图像或文件。',
  'system.input.simulate': '在用户前台操作下向系统发送受控按键、文本输入与鼠标操作，受保护和危险系统组合键已被禁止。',
  'system.screen.capture': '读取显示器布局、原子屏幕像素取色，并在用户操作时截取所选屏幕。',
})

/** 插件权限面板的分组定义（与 INSTALLED_PLUGIN_CAPABILITIES 无遗漏、无重复） */
export const PLUGIN_PERMISSION_GROUPS: readonly PluginPermissionGroup[] = Object.freeze([
  Object.freeze({
    id: 'windows',
    label: '文件与窗口',
    shortLabel: '文件窗口',
    capabilities: Object.freeze(['manager.page', 'plugin.window.manage', 'plugin.navigation', 'system.file.select', 'system.file.save', 'system.file.drag', 'system.path.open', 'system.file.trash', 'system.file.icon', 'external.open', 'network.domains'] as const),
  }),
  Object.freeze({
    id: 'clipboard',
    label: '剪贴板与系统',
    shortLabel: '系统剪贴',
    capabilities: Object.freeze(['clipboard.read', 'clipboard.current.read', 'clipboard.history.read', 'clipboard.write', 'system.notification', 'system.input.paste', 'system.input.simulate', 'system.screen.capture'] as const),
  }),
  Object.freeze({
    id: 'data',
    label: '数据与后台',
    shortLabel: '数据任务',
    capabilities: Object.freeze(['plugin.storage.read', 'plugin.storage.write', 'plugin.storage.secrets', 'plugin.config.read', 'plugin.config.write', 'plugin.tasks'] as const),
  }),
  Object.freeze({
    id: 'ai',
    label: 'AI 与专用工具',
    shortLabel: 'AI 与工具',
    capabilities: Object.freeze(['sharedAI.complete', 'system.media.transcode', 'system.media.image', 'system.browser.automation'] as const),
  }),
])
