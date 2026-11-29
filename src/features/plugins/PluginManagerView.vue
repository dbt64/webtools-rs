<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { Check, ChevronDown, ChevronRight, CircleAlert, CircleCheck, Copy, ExternalLink, Keyboard, Languages, PackagePlus, Plug, Puzzle, RefreshCw, ShieldCheck, X } from '@lucide/vue'
import type { InstalledPluginCapability as PluginCapability, PluginInstallResult, PluginSummary } from '../../shared/plugin-contracts.ts'
import type { BuiltinEntryDTO, CatalogEntryDTO, PluginRef } from '../../shared/plugin-catalog-contracts.ts'
import type { PluginFeatureShortcut } from '../../shared/domain.ts'
import { catalogFeatureRows, catalogFeatureSummary, catalogKey, catalogRef, catalogPresentation, type CatalogFeatureRow } from './catalog-view-model.ts'
import { pluginCanOpen, pluginCapabilityLabel, pluginGrantPayload, pluginInstallFeedback, pluginManagementError, pluginPermissionRows, pluginStatusView } from './plugin-view-model.ts'
import PluginDevelopmentPanel from './PluginDevelopmentPanel.vue'
import PluginConfigurationEditor from './PluginConfigurationEditor.vue'

const props = defineProps<{ entries: CatalogEntryDTO[]; selection?: PluginRef | null; loading: boolean; error?: string; runtimeError?: { pluginId?: string; code: string } | null }>()
const emit = defineEmits<{ changed: []; retry: []; openPlugin: [ref: PluginRef]; selectPlugin: [ref: PluginRef | null]; openSettings: [] }>()

const selectedRef = ref<PluginRef | null>(null)
const selected = computed(() => selectedRef.value ? props.entries.find(entry => catalogKey(entry) === catalogKey(selectedRef.value!)) ?? null : null)
const selectedPackage = computed(() => selected.value && selected.value.kind !== 'builtin' ? selected.value.package : null)
const selectedBuiltin = computed(() => selected.value?.kind === 'builtin' ? selected.value : null)
const overviewEntries = computed(() => props.entries)
const grantedDraft = ref<PluginCapability[]>([])
const busy = ref<string | null>(null)
const configurationBusy = ref(false)
const configurationDirty = ref(false)
const configurationEditor = ref<{ confirmLeave(): boolean } | null>(null)
const feedback = ref<{ kind: 'status' | 'error'; text: string } | null>(null)
const installResult = ref<PluginInstallResult | null>(null)
const permissionError = ref('')
const pluginFeatureShortcuts = ref<PluginFeatureShortcut[]>([])
const shortcutCaptureFeature = ref<string | null>(null)
const shortcutEditor = ref<string | null>(null)
const expandedFeatures = ref(new Set<string>())
const techDetailOpen = ref(false)
const shortcutPresets = ['Alt+Shift+1', 'Alt+Shift+2', 'Ctrl+Alt+P']
let shortcutCaptureListener: ((event: KeyboardEvent) => void) | null = null
const developerExpanded = ref(false)
const managementMenuOpen = ref(false)
const actionRoot = ref<HTMLElement | null>(null)
const managementMenuTrigger = ref<HTMLButtonElement | null>(null)
const managementMenu = ref<HTMLElement | null>(null)
const permissionRows = computed(() => selectedPackage.value ? pluginPermissionRows(selectedPackage.value) : [])
const detailTabs = [
  { id: 'features', label: '功能' }, { id: 'permissions', label: '权限' },
  { id: 'configuration', label: '配置' }, { id: 'details', label: '详情' },
] as const
type DetailTab = typeof detailTabs[number]['id']
const detailTab = ref<DetailTab>('features')
const permissionGroups: { id: string; label: string; shortLabel: string; capabilities: PluginCapability[] }[] = [
  { id: 'windows', label: '文件与窗口', shortLabel: '文件窗口', capabilities: ['manager.page', 'plugin.window.manage', 'system.file.select', 'system.path.open', 'external.open', 'network.domains'] },
  { id: 'clipboard', label: '剪贴板与系统', shortLabel: '系统剪贴', capabilities: ['clipboard.read', 'clipboard.current.read', 'clipboard.write', 'system.notification', 'system.input.paste', 'system.screen.capture'] },
  { id: 'data', label: '数据与后台', shortLabel: '数据任务', capabilities: ['plugin.storage.read', 'plugin.storage.write', 'plugin.config.read', 'plugin.config.write', 'plugin.tasks'] },
  { id: 'ai', label: 'AI 与专用工具', shortLabel: 'AI 与工具', capabilities: ['sharedAI.complete', 'system.media.transcode', 'system.media.image', 'system.browser.automation'] },
]
const permissionFilter = ref('all')
const visiblePermissionGroups = computed(() => permissionGroups
  .map(group => ({ ...group, rows: permissionRows.value.filter(row => group.capabilities.includes(row.id)) }))
  .filter(group => group.rows.length > 0))
const filteredPermissionGroups = computed(() => permissionFilter.value === 'all' ? visiblePermissionGroups.value : visiblePermissionGroups.value.filter(group => group.id === permissionFilter.value))
const grantedCount = computed(() => permissionRows.value.filter(row => row.grantable && grantedDraft.value.includes(row.id)).length)
const operationsDisabled = computed(() => props.loading || Boolean(busy.value) || configurationBusy.value)
const features = computed(() => selected.value ? catalogFeatureRows(selected.value) : [])
const selectedEnabled = computed(() => selectedBuiltin.value?.state.enabled ?? selectedPackage.value?.enabled ?? false)
const primaryFeature = computed(() => features.value.find(feature => feature.available) ?? null)
const compatibilityCanOpen = computed(() => selectedPackage.value && (selectedPackage.value.manifestVersion === 1 || selectedPackage.value.manifestVersion === undefined) && pluginCanOpen(selectedPackage.value))
const hasLegacyConfiguration = computed(() => selected.value?.kind === 'declarative' && selectedPackage.value?.requested.some(cap => cap === 'plugin.config.read' || cap === 'plugin.config.write'))
const permissionsChanged = computed(() => selectedPackage.value !== null && !sameGrants(grantedDraft.value, editableGrants(selectedPackage.value)))
const addedPermissionCount = computed(() => {
  const saved = new Set(editableGrants(selectedPackage.value))
  return grantedDraft.value.filter(cap => !saved.has(cap)).length
})
const healthCode = computed(() => {
  if (selectedPackage.value?.errorCode) return selectedPackage.value.errorCode
  const state = selectedBuiltin.value?.state
  return state && (state.status === 'faulted' || state.status === 'unavailable') ? state.errorCode : undefined
})
const healthDescription = computed(() => {
  if (healthCode.value) return pluginManagementError({ code: healthCode.value })
  if (selectedPackage.value) return pluginStatusView(selectedPackage.value).recovery || '插件已启用，功能可以按需使用。启用不代表正在后台常驻运行。'
  return selectedEnabled.value ? '内置翻译可用。打开后使用独立的 Translation 2.0 窗口。' : '内置翻译已停用；原有设置和密钥仍然保留。'
})
type PrimaryAction = 'open' | 'run' | 'enable' | 'retry' | 'recover' | 'permissions' | 'health' | 'unavailable'
type ManagementAction = 'toggle' | 'stop' | 'replace' | 'uninstall' | 'recover'
const primaryAction = computed<PrimaryAction>(() => {
  const entry = selected.value
  if (!entry) return 'unavailable'
  if (entry.kind === 'builtin') {
    if (entry.state.status === 'ready' && entry.state.enabled) return 'open'
    if (entry.state.status === 'disabled' && entry.management.canToggle) return 'enable'
    if (entry.state.status === 'faulted') {
      if (entry.management.canToggle) return 'retry'
      if (entry.management.canRecover) return 'recover'
    }
    if (entry.state.status === 'unavailable' && entry.management.canRecover) return 'recover'
    return 'unavailable'
  }
  if (entry.package.status === 'installed-disabled') return entry.management.canToggle ? 'enable' : 'unavailable'
  if (entry.package.status === 'needs-permission') return 'permissions'
  if (entry.package.status === 'faulted' || entry.package.status === 'invalid' || entry.package.status === 'incompatible') return 'health'
  if (!entry.package.enabled) return 'unavailable'
  if (entry.kind === 'web' && primaryFeature.value) return primaryFeature.value.actionKind === 'command' ? 'run' : 'open'
  if (entry.kind === 'declarative' && compatibilityCanOpen.value) return 'open'
  return 'unavailable'
})
const primaryActionLabel = computed(() => {
  if (primaryAction.value === 'retry' && selectedBuiltin.value?.state.status === 'faulted') {
    return selectedBuiltin.value.state.retryEnabled ? '重试启用' : '重试停用'
  }
  if (selectedBuiltin.value?.state.status === 'enabling') return '正在启用…'
  if (selectedBuiltin.value?.state.status === 'stopping') return '正在停用…'
  return ({
    open: '▲ 打开', run: '▶ 运行', enable: '▶ 启用', retry: '↻ 重试', recover: '备份并恢复状态',
    permissions: '查看权限', health: '查看状态', unavailable: selectedPackage.value?.mcpToolCount ? 'MCP 工具插件' : selected.value ? '暂不可用' : '选择插件',
  }[primaryAction.value])
})
const primaryActionDisabled = computed(() => operationsDisabled.value || primaryAction.value === 'unavailable')
const managementActions = computed(() => {
  const entry = selected.value
  if (!entry) return [] as { id: ManagementAction; label: string; danger?: boolean }[]
  const actions: { id: ManagementAction; label: string; danger?: boolean }[] = []
  if (entry.kind === 'builtin') {
    const toggleAvailable = ['ready', 'disabled'].includes(entry.state.status)
    if (entry.management.canToggle && toggleAvailable && primaryAction.value !== 'enable' && primaryAction.value !== 'retry') {
      actions.push({ id: 'toggle', label: entry.state.enabled ? '停用' : '启用' })
    }
    if (entry.management.canRecover && primaryAction.value !== 'recover') actions.push({ id: 'recover', label: '备份并恢复状态' })
    return actions
  }
  const toggleAvailable = ['installed-disabled', 'enabled', 'active', 'invoking', 'needs-permission'].includes(entry.package.status)
  if (entry.package.manifestVersion === 3 && entry.package.enabled) actions.push({ id: 'stop', label: '停止运行' })
  if (entry.management.canToggle && toggleAvailable && primaryAction.value !== 'enable') actions.push({ id: 'toggle', label: entry.package.enabled ? '停用' : '启用' })
  if (entry.management.canReplacePackage) actions.push({ id: 'replace', label: '从本地包替换…' })
  if (entry.management.canUninstall) actions.push({ id: 'uninstall', label: '卸载插件…', danger: true })
  return actions
})
const showSplitAction = computed(() => managementActions.value.length > 0)

function editableGrants(plugin?: PluginSummary | null): PluginCapability[] {
  return plugin?.granted.filter(capability => capability !== 'network.domains') ?? []
}

function sameGrants(left: readonly PluginCapability[], right: readonly PluginCapability[]): boolean {
  return left.length === right.length && left.every(capability => right.includes(capability))
}

function selectDetailTab(tab: DetailTab): void {
  if (tab === detailTab.value) return
  if (tab !== 'features') stopShortcutCapture()
  detailTab.value = tab
}

function handleDetailTabKeydown(event: KeyboardEvent): void {
  const current = detailTabs.findIndex(tab => tab.id === detailTab.value)
  let at: number
  switch (event.key) {
    case 'ArrowLeft': at = (current + detailTabs.length - 1) % detailTabs.length; break
    case 'ArrowRight': at = (current + 1) % detailTabs.length; break
    case 'Home': at = 0; break
    case 'End': at = detailTabs.length - 1; break
    default: return
  }
  event.preventDefault()
  const tab = detailTabs[at].id
  selectDetailTab(tab)
  document.getElementById(`plugin-tab-${tab}`)?.focus()
}

function featureTags(feature: CatalogFeatureRow): string[] {
  return [...new Set(feature.contexts.map(context => {
    if (context.startsWith('通用调用')) return '通用'
    if (context.startsWith('选中文件')) return '文件'
    if (context.startsWith('选中的文件夹')) return '文件夹'
    return context
  }))].slice(0, 3)
}

function toggleFeatureDetail(key: string): void {
  if (expandedFeatures.value.has(key)) expandedFeatures.value.delete(key)
  else expandedFeatures.value.add(key)
}

async function copyText(value: string, label: string): Promise<void> {
  if (!value) return
  try {
    await navigator.clipboard.writeText(value)
    feedback.value = { kind: 'status', text: `已复制${label}到剪贴板。` }
  } catch {
    feedback.value = { kind: 'error', text: `无法复制${label}。` }
  }
}

function closeManagementMenu(restoreFocus = false): void {
  managementMenuOpen.value = false
  if (restoreFocus) void nextTick(() => managementMenuTrigger.value?.focus())
}

function managementMenuItems(): HTMLButtonElement[] {
  return Array.from(managementMenu.value?.querySelectorAll<HTMLButtonElement>('button[role="menuitem"]:not(:disabled)') ?? [])
}

function openManagementMenu(edge: 'first' | 'last' = 'first'): void {
  if (!showSplitAction.value || operationsDisabled.value) return
  managementMenuOpen.value = true
  void nextTick(() => {
    if (!managementMenuOpen.value) return
    const items = managementMenuItems()
    items[edge === 'first' ? 0 : items.length - 1]?.focus()
  })
}

function toggleManagementMenu(): void {
  if (managementMenuOpen.value) closeManagementMenu(true)
  else openManagementMenu()
}

function handleManagementMenuKeydown(event: KeyboardEvent): void {
  if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); closeManagementMenu(true); return }
  if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) return
  event.preventDefault()
  const items = managementMenuItems()
  if (!items.length) return
  const current = items.findIndex(item => item === document.activeElement)
  const index = event.key === 'Home' ? 0 : event.key === 'End' ? items.length - 1
    : event.key === 'ArrowDown' ? (current + 1) % items.length : (current + items.length - 1) % items.length
  items[index]?.focus()
}

function handleActionFocusOut(event: FocusEvent): void {
  if (managementMenuOpen.value
    && (!(event.relatedTarget instanceof Node) || !actionRoot.value?.contains(event.relatedTarget))) closeManagementMenu()
}

function handleOutsidePointer(event: PointerEvent): void {
  if (managementMenuOpen.value && event.target instanceof Node && !actionRoot.value?.contains(event.target)) closeManagementMenu()
}

function handleWindowBlur(): void { closeManagementMenu() }

onMounted(() => {
  document.addEventListener('pointerdown', handleOutsidePointer, true)
  window.addEventListener('blur', handleWindowBlur)
})
onBeforeUnmount(() => {
  document.removeEventListener('pointerdown', handleOutsidePointer, true)
  window.removeEventListener('blur', handleWindowBlur)
  stopShortcutCapture()
})
watch(managementActions, () => closeManagementMenu())
watch(operationsDisabled, disabled => { if (disabled) closeManagementMenu() })

watch(() => props.selection, value => {
  selectedRef.value = value ? { ...value } : null
}, { immediate: true })

watch(selected, (plugin, previous) => {
  const samePlugin = plugin && previous && catalogKey(plugin) === catalogKey(previous)
  const currentPackage = plugin?.kind === 'builtin' ? null : plugin?.package
  const previousPackage = previous?.kind === 'builtin' ? null : previous?.package
  if (!samePlugin) {
    detailTab.value = 'features'
    permissionFilter.value = 'all'
    shortcutEditor.value = null
    expandedFeatures.value.clear()
    techDetailOpen.value = false
    permissionError.value = ''
    stopShortcutCapture()
    void loadPluginFeatureShortcuts()
  }
  if (!samePlugin || currentPackage?.hash !== previousPackage?.hash || sameGrants(grantedDraft.value, editableGrants(previousPackage))) {
    grantedDraft.value = editableGrants(currentPackage)
  } else if (currentPackage) {
    grantedDraft.value = grantedDraft.value.filter(capability => currentPackage.requested.includes(capability))
  }
  if (!visiblePermissionGroups.value.some(group => group.id === permissionFilter.value)) permissionFilter.value = 'all'
}, { immediate: true })

function errorText(error: { code: string; message: string }): string { return pluginManagementError(error) }

async function loadPluginFeatureShortcuts(): Promise<void> {
  try { pluginFeatureShortcuts.value = (await window.desktop.getSettings()).pluginFeatureShortcuts ?? [] }
  catch { pluginFeatureShortcuts.value = [] }
}

function featureShortcut(feature: CatalogFeatureRow): string | null {
  const plugin = selected.value
  if (plugin?.kind !== 'web') return null
  return pluginFeatureShortcuts.value.find(item => item.pluginId === plugin.id && item.featureId === feature.key)?.shortcut ?? null
}

function featureAutoCopy(feature: CatalogFeatureRow): boolean {
  return pluginFeatureShortcuts.value.find(item => item.pluginId === selected.value?.id && item.featureId === feature.key)?.autoCopy === true
}

function stopShortcutCapture(): void {
  if (shortcutCaptureListener) window.removeEventListener('keydown', shortcutCaptureListener, true)
  shortcutCaptureListener = null
  shortcutCaptureFeature.value = null
}

function toggleShortcutEditor(feature: CatalogFeatureRow): void {
  stopShortcutCapture()
  shortcutEditor.value = shortcutEditor.value === feature.key ? null : feature.key
}

function shortcutKeyName(event: KeyboardEvent): string | null {
  if (/^Key[A-Z]$/.test(event.code)) return event.code.slice(3)
  if (/^Digit[0-9]$/.test(event.code)) return event.code.slice(5)
  if (/^F(?:[1-9]|1[0-2])$/.test(event.code)) return event.code
  return ({ Space: 'Space', ArrowUp: 'Up', ArrowDown: 'Down', ArrowLeft: 'Left', ArrowRight: 'Right',
    PageUp: 'PageUp', PageDown: 'PageDown', Home: 'Home', End: 'End', Insert: 'Insert', Delete: 'Delete',
    Backspace: 'Backspace', Tab: 'Tab', Enter: 'Enter' } as Record<string, string>)[event.code] ?? null
}

function shortcutIdentity(shortcut: string): string {
  return shortcut.toLowerCase().split('+').map(part => {
    const key = part.trim()
    return ({ control: 'ctrl', meta: 'win', super: 'win', arrowup: 'up', arrowdown: 'down', arrowleft: 'left', arrowright: 'right' } as Record<string, string>)[key] ?? key
  }).sort().join('+')
}

function beginShortcutCapture(feature: CatalogFeatureRow): void {
  stopShortcutCapture()
  const plugin = selected.value
  if (plugin?.kind !== 'web' || feature.ref.kind !== 'web') return
  const captureKey = `${plugin.id}:${feature.key}`
  shortcutCaptureFeature.value = captureKey
  const listener = (event: KeyboardEvent) => {
    event.preventDefault()
    event.stopImmediatePropagation()
    if (event.key === 'Escape') { stopShortcutCapture(); return }
    if (['Control', 'Alt', 'Shift', 'Meta'].includes(event.key)) return
    const key = shortcutKeyName(event)
    if (!key) return
    const parts = [event.ctrlKey ? 'Ctrl' : '', event.altKey ? 'Alt' : '', event.shiftKey ? 'Shift' : '', event.metaKey ? 'Win' : '', key].filter(Boolean)
    if (parts.length === 1) return
    stopShortcutCapture()
    void saveFeatureShortcut(feature, parts.join('+'))
  }
  shortcutCaptureListener = listener
  window.addEventListener('keydown', listener, true)
}

async function saveFeatureShortcut(feature: CatalogFeatureRow, shortcut: string | null, autoCopy?: boolean): Promise<void> {
  const plugin = selected.value
  if (plugin?.kind !== 'web' || feature.ref.kind !== 'web') return
  const featureId = feature.key
  try {
    const current = await window.desktop.getSettings()
    const next = (current.pluginFeatureShortcuts ?? []).filter(item => item.pluginId !== plugin.id || item.featureId !== featureId)
    if (shortcut) {
      const identity = shortcutIdentity(shortcut)
      if (shortcutIdentity(current.quickSearchShortcut) === identity) {
        feedback.value = { kind: 'error', text: '该快捷键已用于唤出搜索框，请选择其他组合键。' }
        return
      }
      if (next.some(item => shortcutIdentity(item.shortcut) === identity)) {
        feedback.value = { kind: 'error', text: '该快捷键已分配给其他插件功能，请选择其他组合键。' }
        return
      }
    }
    if (shortcut) next.push({ pluginId: plugin.id, featureId, shortcut, autoCopy: autoCopy ?? featureAutoCopy(feature) })
    const result = await window.desktop.updateSettings({ pluginFeatureShortcuts: next })
    if (!result.ok) { feedback.value = { kind: 'error', text: errorText(result.error) }; return }
    pluginFeatureShortcuts.value = result.data.pluginFeatureShortcuts
    feedback.value = { kind: 'status', text: shortcut ? `已为“${feature.title}”设置 ${shortcut}。` : `已清除“${feature.title}”的快捷键。` }
  } catch (error) {
    feedback.value = { kind: 'error', text: error instanceof Error ? error.message : '快捷键未能保存。' }
  }
}

async function perform(key: string, operation: () => Promise<void>): Promise<void> {
  if (operationsDisabled.value) return
  busy.value = key
  feedback.value = null
  installResult.value = null
  try { await operation() }
  catch { feedback.value = { kind: 'error', text: '插件操作没有完成，请重试。' } }
  finally { busy.value = null; emit('changed') }
}

async function install(): Promise<void> {
  await perform('install', async () => {
    const result = await window.desktop.plugins.installFromUserDialog()
    if (!result.ok) { feedback.value = { kind: 'error', text: errorText(result.error) }; return }
    if (result.data.outcome === 'installed' && result.data.plugin) installResult.value = result.data
    else feedback.value = { kind: 'status', text: pluginInstallFeedback(result.data) }
  })
}

async function toggle(plugin: PluginSummary): Promise<void> {
  await perform(`toggle:${plugin.id}`, async () => {
    const result = await window.desktop.pluginCatalog.setEnabled({ kind: plugin.manifestVersion === 2 || plugin.manifestVersion === 3 ? 'web' : 'declarative', id: plugin.id }, !plugin.enabled)
    if (!result.ok) { feedback.value = { kind: 'error', text: errorText(result.error) }; return }
    if (result.data.kind === 'builtin') { feedback.value = { kind: 'error', text: '插件状态响应无效，请重新加载。' }; return }
    feedback.value = result.data.package.enabled
      ? { kind: 'status', text: '插件已启用。' }
      : { kind: 'status', text: plugin.enabled ? '插件已停用；设置和私有数据已保留。' : '权限确认已取消，插件仍保持停用。' }
  })
}

async function stopRuntime(plugin: PluginSummary): Promise<void> {
  await perform(`stop:${plugin.id}`, async () => {
    const result = await window.desktop.plugins.stopRuntime(plugin.id)
    feedback.value = result.ok ? { kind: 'status', text: '已停止插件窗口和后台任务，插件保持启用。' }
      : { kind: 'error', text: errorText(result.error) }
  })
}

async function toggleBuiltin(plugin: BuiltinEntryDTO): Promise<void> {
  if (!plugin.management.canToggle) return
  const enabled = plugin.state.status === 'faulted' ? plugin.state.retryEnabled : !plugin.state.enabled
  await perform('builtin-state', async () => {
    const result = await window.desktop.pluginCatalog.setEnabled(catalogRef(plugin), enabled)
    if (!result.ok) { feedback.value = { kind: 'error', text: errorText(result.error) }; return }
    feedback.value = { kind: 'status', text: enabled ? '翻译已启用。' : '翻译已停用；翻译设置和 AI 密钥已保留。' }
  })
}

async function recoverBuiltin(): Promise<void> {
  await perform('builtin-recovery', async () => {
    const result = await window.desktop.pluginCatalog.recoverBuiltinTranslation()
    if (!result.ok) { feedback.value = { kind: 'error', text: errorText(result.error) }; return }
    feedback.value = result.data.recovered
      ? { kind: 'status', text: '原状态文件已备份，翻译状态已恢复为启用。' }
      : { kind: 'status', text: '已取消恢复。' }
  })
}

function toggleDraft(capability: PluginCapability, checked: boolean): void {
  if (capability === 'network.domains') return
  permissionError.value = ''
  const current = new Set(grantedDraft.value)
  if (checked) current.add(capability); else current.delete(capability)
  grantedDraft.value = [...current]
}

function resetPermissionDraft(): void {
  permissionError.value = ''
  grantedDraft.value = editableGrants(selectedPackage.value)
}

async function savePermissions(): Promise<void> {
  const plugin = selectedPackage.value
  if (!plugin || !permissionsChanged.value) return
  await perform(`grants:${plugin.id}`, async () => {
    permissionError.value = ''
    const requested = pluginGrantPayload(grantedDraft.value)
    try {
      const result = await window.desktop.plugins.setGrants(plugin.id, requested)
      if (!result.ok) { permissionError.value = errorText(result.error); return }
      if (!sameGrants(requested, editableGrants(result.data))) {
        feedback.value = { kind: 'status', text: '授权已取消，未保存的修改已保留。' }
        return
      }
      grantedDraft.value = editableGrants(result.data)
      feedback.value = { kind: 'status', text: '权限已保存。' }
    } catch { permissionError.value = '权限未能保存，请重试。' }
  })
}

async function uninstall(): Promise<void> {
  const plugin = selectedPackage.value
  if (!plugin) return
  await perform(`uninstall:${plugin.id}`, async () => {
    const result = await window.desktop.plugins.uninstall(plugin.id)
    if (!result.ok) { feedback.value = { kind: 'error', text: errorText(result.error) }; return }
    feedback.value = result.data.removed
      ? { kind: 'status', text: '插件已卸载；数据是否删除由 WebTools 宿主中的单独选择决定。' }
      : { kind: 'status', text: '卸载已取消。' }
  })
}

function canNavigateTo(ref: PluginRef | null, leaveSection = false): boolean {
  const sameSelection = !ref && !selectedRef.value || ref && selectedRef.value && catalogKey(ref) === catalogKey(selectedRef.value)
  if (!leaveSection && sameSelection) return true
  if (configurationEditor.value) return configurationEditor.value.confirmLeave()
  return !configurationBusy.value && (!configurationDirty.value || window.confirm('放弃尚未保存的插件设置并离开当前页面？'))
}
defineExpose({ canNavigateTo, focusPluginSection })

function select(plugin: CatalogEntryDTO): void {
  if (!canNavigateTo(catalogRef(plugin))) return
  selectedRef.value = catalogRef(plugin)
  emit('selectPlugin', catalogRef(plugin))
  grantedDraft.value = plugin.kind !== 'builtin' ? editableGrants(plugin.package) : []
  feedback.value = null
  installResult.value = null
}

function scrollToDetailSection(id: string): void {
  const heading = document.getElementById(id)
  heading?.focus({ preventScroll: true })
  heading?.scrollIntoView({ behavior: window.matchMedia('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth', block: 'start' })
}

function focusPluginSection(section: 'about' | 'settings'): boolean {
  if (!selected.value) return false
  selectDetailTab(section === 'about' ? 'details' : 'configuration')
  const id = section === 'about' ? 'plugin-overview-title' : 'plugin-configuration-title'
  void nextTick(() => scrollToDetailSection(id))
  return true
}

function runPrimaryAction(): void {
  if (primaryActionDisabled.value) return
  closeManagementMenu()
  const action = primaryAction.value
  if (action === 'enable' && selectedBuiltin.value) { void toggleBuiltin(selectedBuiltin.value); return }
  if (action === 'enable' && selectedPackage.value && selected.value && selected.value.kind !== 'builtin') { void toggle(selectedPackage.value); return }
  if (action === 'retry' && selectedBuiltin.value) { void toggleBuiltin(selectedBuiltin.value); return }
  if (action === 'recover' && selectedBuiltin.value) { void recoverBuiltin(); return }
  if ((action === 'open' || action === 'run') && primaryFeature.value) { emit('openPlugin', primaryFeature.value.ref); return }
  if (action === 'open' && selected.value?.kind === 'declarative' && compatibilityCanOpen.value) { emit('openPlugin', catalogRef(selected.value)); return }
  if (action === 'permissions') {
    selectDetailTab('permissions')
    void nextTick(() => scrollToDetailSection('plugin-permission-title'))
  }
  if (action === 'health') {
    selectDetailTab('details')
    void nextTick(() => scrollToDetailSection('plugin-health-title'))
  }
}

function runManagementAction(action: ManagementAction): void {
  if (!managementActions.value.some(item => item.id === action) || operationsDisabled.value) return
  closeManagementMenu()
  managementMenuTrigger.value?.focus()
  if (action === 'toggle' && selectedBuiltin.value) { void toggleBuiltin(selectedBuiltin.value); return }
  if (action === 'toggle' && selectedPackage.value) { void toggle(selectedPackage.value); return }
  if (action === 'stop' && selectedPackage.value) { void stopRuntime(selectedPackage.value); return }
  if (action === 'replace') { void install(); return }
  if (action === 'uninstall') { void uninstall(); return }
  if (action === 'recover') void recoverBuiltin()
}
</script>

<template>
  <section class="content-page plugin-manager-page" :class="{ 'manager-grid-page': !selected, 'is-overview': !selected }">
    <header v-if="!selected" class="plugin-manager-heading flex-row">
      <div class="row-copy">
        <h1 class="page-h1">插件管理</h1>
        <p class="page-sub">管理本机插件，查看功能、权限和使用状态；启用后按需调用，不常驻后台</p>
      </div>
      <div class="row-ctrl">
        <button class="primary-button wt-btn-pri" :disabled="operationsDisabled" @click="install"><PackagePlus :size="15" />{{ busy === 'install' ? '正在安装…' : '安装本地插件' }}</button>
      </div>
    </header>

    <p v-if="runtimeError" class="plugin-feedback is-error" role="alert"><CircleAlert :size="16" /><span>最近一次插件功能调用未能完成。{{ pluginManagementError(runtimeError) }}</span><button class="text-button" @click="developerExpanded = true">开发者诊断</button></p>
    <p v-if="feedback" class="plugin-feedback" :class="`is-${feedback.kind}`" :role="feedback.kind === 'error' ? 'alert' : 'status'" aria-live="polite">
      <CircleAlert v-if="feedback.kind === 'error'" :size="16" /><CircleCheck v-else :size="16" /><span>{{ feedback.text }}</span>
      <button type="button" class="icon-button" aria-label="关闭提示" @click="feedback = null"><X :size="14" /></button>
    </p>
    <div v-if="installResult" class="plugin-feedback plugin-install-result" role="status">
      <CircleCheck :size="17" />
      <div>
        <strong>{{ installResult.plugin?.name }}</strong>
        <p>{{ pluginInstallFeedback(installResult) }}</p>
        <p v-if="installResult.change?.addedCapabilities.length">新增申请：{{ installResult.change.addedCapabilities.map(pluginCapabilityLabel).join('、') }}</p>
        <p v-if="installResult.change?.removedCapabilities.length">不再申请：{{ installResult.change.removedCapabilities.map(pluginCapabilityLabel).join('、') }}</p>
      </div>
      <button type="button" class="icon-button" aria-label="关闭安装结果" @click="installResult = null"><X :size="14" /></button>
    </div>
    <div v-if="busy === 'install' || busy?.startsWith('uninstall:')" class="plugin-feedback" role="status"><RefreshCw :size="16" class="plugin-spin" />{{ busy === 'install' ? '正在处理插件包…' : '正在处理插件卸载…' }}</div>
    <div v-if="loading" class="plugin-empty-state" role="status" aria-live="polite"><RefreshCw :size="17" class="plugin-spin" />正在读取插件状态…</div>
    <div v-if="error" class="plugin-empty-state plugin-empty-error" role="alert"><CircleAlert :size="17" /><span>{{ error }}</span><button class="secondary-button" :disabled="operationsDisabled" @click="emit('retry')">重新加载</button></div>
    <div v-if="!loading && !error && entries.length === 0" class="plugin-empty-state"><Puzzle :size="23" /><div><strong>尚未安装插件</strong><p>可从本机选择 .wtplugin 文件。安装后可查看权限并启用功能。</p></div></div>

    <section v-if="entries.length > 0 && !selected" class="plugin-overview" aria-labelledby="plugin-overview-heading">
      <h2 id="plugin-overview-heading" class="visually-hidden">已安装插件</h2>
      <div class="plugin-overview-grid">
        <button v-for="plugin in overviewEntries" :key="catalogKey(plugin)" type="button" class="plugin-overview-card wt-card is-clickable" :disabled="operationsDisabled" @click="select(plugin)">
          <span class="plugin-row-icon" aria-hidden="true"><Languages v-if="plugin.icon.kind === 'host'" :size="18" /><img v-else-if="plugin.icon.kind === 'png'" :src="plugin.icon.dataUrl" alt="" /><Puzzle v-else :size="18" /></span>
          <span class="plugin-card-copy">
            <span class="plugin-card-title">
              <strong :title="catalogPresentation(plugin).name">{{ catalogPresentation(plugin).name }}</strong>
              <span class="plugin-state pill-tag" :class="'tone-' + catalogPresentation(plugin).status.tone">{{ catalogPresentation(plugin).status.label }}</span>
            </span>
            <span class="plugin-card-description" :title="catalogPresentation(plugin).description">{{ catalogPresentation(plugin).description || catalogFeatureSummary(plugin) }}</span>
          </span>
        </button>
      </div>
    </section>

    <section v-if="selected" class="plugin-detail sec-stack" aria-labelledby="plugin-detail-title">
      <header class="plugin-detail-heading flex-row top">
        <div class="plugin-detail-identity row-copy">
          <div class="plugin-row-icon plugin-detail-icon" aria-hidden="true"><Languages v-if="selected.icon.kind === 'host'" :size="19" /><img v-else-if="selected.icon.kind === 'png'" :src="selected.icon.dataUrl" alt="" /><Puzzle v-else :size="19" /></div>
          <div class="plugin-detail-title">
            <div class="plugin-title-line">
              <h1 id="plugin-detail-title" class="page-h1">{{ catalogPresentation(selected).name }}</h1>
              <span class="plugin-state pill-tag" :class="'tone-' + catalogPresentation(selected).status.tone">{{ catalogPresentation(selected).status.tone === 'good' ? '● ' : '' }}{{ catalogPresentation(selected).status.label }} · {{ catalogPresentation(selected).version }}</span>
              <button v-if="selectedPackage?.mcpToolCount" class="plugin-mcp-chip pd-mcp-chip" type="button" @click="emit('openSettings')"><Plug :size="12" />{{ selectedPackage.mcpToolCount }} 个 MCP 工具 <ChevronRight :size="12" /></button>
            </div>
            <p v-if="catalogPresentation(selected).description" class="page-sub">{{ catalogPresentation(selected).description }}</p>
          </div>
        </div>
        <div ref="actionRoot" class="plugin-header-actions row-ctrl" @focusout="handleActionFocusOut">
          <div v-if="showSplitAction" class="plugin-split-action pd-split" :class="{ 'is-disabled': operationsDisabled }">
            <button type="button" class="primary-button plugin-primary-action pd-split-main" :disabled="primaryActionDisabled" @click="runPrimaryAction">{{ primaryActionLabel }}</button>
            <button
              ref="managementMenuTrigger"
              type="button"
              class="plugin-menu-trigger pd-split-drop"
              aria-label="更多插件操作"
              aria-haspopup="menu"
              aria-controls="plugin-management-menu"
              :aria-expanded="managementMenuOpen"
              :disabled="operationsDisabled"
              @click="toggleManagementMenu"
              @keydown.down.prevent="openManagementMenu('first')"
              @keydown.up.prevent="openManagementMenu('last')"
            ><ChevronDown :size="14" /></button>
            <div v-if="managementMenuOpen" id="plugin-management-menu" ref="managementMenu" class="plugin-management-popover pd-split-menu" role="menu" aria-label="插件管理操作" @keydown="handleManagementMenuKeydown">
              <div v-for="action in managementActions" :key="action.id" class="plugin-menu-entry" :class="{ 'is-destructive': action.danger }" role="none">
                <button type="button" role="menuitem" tabindex="-1" :class="{ 'is-danger': action.danger }" :disabled="operationsDisabled" @click="runManagementAction(action.id)">{{ action.label }}</button>
              </div>
              <p class="plugin-menu-note pd-split-note" role="none"><Check :size="12" />{{ selectedBuiltin ? '停用后保留设置和密钥。' : '停用保留数据；卸载时可单独选择是否删除。' }}</p>
            </div>
          </div>
          <button v-else type="button" class="plugin-primary-action" :class="primaryAction === 'unavailable' ? 'secondary-button' : 'primary-button'" :disabled="primaryActionDisabled" @click="runPrimaryAction">{{ primaryActionLabel }}</button>
        </div>
      </header>

      <nav class="plugin-detail-tabs pd-nav-bar" role="tablist" aria-label="插件详情" @keydown="handleDetailTabKeydown">
        <button v-for="tab in detailTabs" :id="`plugin-tab-${tab.id}`" :key="tab.id" type="button" role="tab" class="pd-nav-tab" :class="{ 'is-active': detailTab === tab.id }" :aria-selected="detailTab === tab.id" :aria-controls="`plugin-panel-${tab.id}`" :tabindex="detailTab === tab.id ? 0 : -1" @click="selectDetailTab(tab.id)">
          <span>{{ tab.label }}</span><span v-if="tab.id === 'features' || tab.id === 'permissions'" class="plugin-state pd-tab-cnt">{{ tab.id === 'features' ? features.length : (selectedBuiltin ? '内置' : permissionRows.length) }}</span>
        </button>
      </nav>

      <!-- Tab 1: 功能 -->
      <section v-show="detailTab === 'features'" id="plugin-panel-features" class="plugin-detail-section" role="tabpanel" aria-labelledby="plugin-tab-features" tabindex="0">
        <div v-if="features.length" class="plugin-directory pd-panel">
          <article v-for="feature in features" :key="feature.key" class="plugin-feature-row pd-feat-item">
            <div class="plugin-feature-heading pd-feat-main">
              <div class="plugin-feature-copy row-copy">
                <div class="plugin-feature-title">
                  <h2>{{ feature.title }}</h2>
                  <span v-if="features.length > 1 && primaryFeature?.key === feature.key" class="plugin-state pill-tag is-default-tag">默认</span>
                  <span v-for="tag in featureTags(feature)" :key="tag" class="pd-ctx-tag">{{ tag }}</span>
                </div>
                <p v-if="feature.description" class="row-desc">{{ feature.description }}</p>
                <p v-else-if="!feature.available" class="row-desc">当前不可调用</p>
              </div>
              <div class="plugin-feature-controls row-ctrl">
                <button v-if="selected.kind === 'web'" type="button" class="pd-hk-chip plugin-shortcut-chip" :class="{ 'is-bound': Boolean(featureShortcut(feature)) }" :aria-expanded="shortcutEditor === feature.key" :disabled="operationsDisabled" @click="toggleShortcutEditor(feature)">
                  <Keyboard :size="13" />{{ featureShortcut(feature) ?? '设热键' }}
                </button>
                <button v-if="features.length > 1 && selectedEnabled && primaryFeature?.key !== feature.key" type="button" class="secondary-button wt-btn-sec" :disabled="operationsDisabled || !feature.available" @click="emit('openPlugin', feature.ref)">{{ feature.openLabel }}</button>
                <button type="button" class="wt-btn-ghost" :aria-expanded="expandedFeatures.has(feature.key)" @click="toggleFeatureDetail(feature.key)">{{ expandedFeatures.has(feature.key) ? '收起 ▴' : '详情 ▾' }}</button>
              </div>
            </div>
            <div v-if="selected.kind === 'web' && shortcutEditor === feature.key" class="plugin-feature-shortcut pd-hk-pop">
              <div class="plugin-feature-shortcut-copy">
                <span>绑定热键：</span>
                <kbd>{{ shortcutCaptureFeature === `${selected.id}:${feature.key}` ? '按下组合键…（Esc 取消）' : featureShortcut(feature) ?? '未设置' }}</kbd>
              </div>
              <div class="plugin-feature-shortcut-actions">
                <button v-for="preset in shortcutPresets" :key="preset" type="button" class="secondary-button wt-mono" :aria-pressed="featureShortcut(feature) === preset" :disabled="operationsDisabled" @click="saveFeatureShortcut(feature, preset)">{{ preset }}</button>
                <button type="button" class="wt-btn-soft" :disabled="operationsDisabled" @click="beginShortcutCapture(feature)">{{ featureShortcut(feature) ? '重新录入' : '录制组合键' }}</button>
                <button v-if="featureShortcut(feature)" type="button" class="wt-btn-ghost is-danger-text" :disabled="operationsDisabled" @click="saveFeatureShortcut(feature, null)">清除</button>
              </div>
              <label v-if="featureShortcut(feature)" class="plugin-shortcut-option"><input type="checkbox" :checked="featureAutoCopy(feature)" @change="saveFeatureShortcut(feature, featureShortcut(feature), ($event.target as HTMLInputElement).checked)"> 使用当前选中内容（文字会通过复制获取）</label>
            </div>
            <dl v-show="expandedFeatures.has(feature.key)" class="plugin-feature-facts pd-feat-detail">
              <dt>使用入口</dt><dd>{{ feature.surfaces.join(' · ') }}</dd>
              <dt>操作方式</dt><dd>{{ feature.action }}</dd>
              <dt>适用内容</dt><dd>{{ feature.contexts.join('；') }}</dd>
              <template v-if="!feature.available"><dt>状态提示</dt><dd>当前不可调用，请查看启用状态、权限和运行状态。</dd></template>
            </dl>
          </article>
        </div>
        <p v-else class="plugin-empty-state">当前无法读取功能说明。可以重新加载状态或重新导入原始插件包。</p>
      </section>

      <!-- Tab 2: 权限 -->
      <section v-show="detailTab === 'permissions'" id="plugin-panel-permissions" class="plugin-detail-section" role="tabpanel" aria-labelledby="plugin-tab-permissions" tabindex="0">
        <h2 id="plugin-permission-title" class="visually-hidden" tabindex="-1">权限</h2>
        <template v-if="selectedPackage">
          <div v-if="permissionRows.length > 0" class="flex-row perm-toolbar">
            <div class="plugin-permission-filters pd-filter-row" role="group" aria-label="权限分类">
              <button type="button" class="pd-filter-pill" :class="{ 'is-active': permissionFilter === 'all' }" :aria-pressed="permissionFilter === 'all'" @click="permissionFilter = 'all'">全部 <span class="wt-num">{{ permissionRows.length }}</span></button>
              <button v-for="group in visiblePermissionGroups" :key="group.id" type="button" class="pd-filter-pill" :class="{ 'is-active': permissionFilter === group.id }" :aria-pressed="permissionFilter === group.id" @click="permissionFilter = group.id">{{ group.shortLabel }} <span class="wt-num">{{ group.rows.length }}</span></button>
            </div>
            <div class="row-ctrl">
              <span class="wt-num perm-summary-count">已开启 {{ grantedCount }} / {{ permissionRows.length }} 项</span>
            </div>
          </div>
          <div v-if="permissionRows.length > 0" class="pd-panel plugin-permission-panel">
            <fieldset v-for="group in filteredPermissionGroups" :key="group.id" class="plugin-permission-list" :disabled="operationsDisabled">
              <div v-if="permissionFilter === 'all'" class="pd-perm-group-title">
                <legend>{{ group.label }}</legend>
                <span class="wt-num">{{ group.rows.filter(r => r.grantable && grantedDraft.includes(r.id)).length }} / {{ group.rows.length }}</span>
              </div>
              <legend v-else class="visually-hidden">{{ group.label }}</legend>
              <label v-for="permission in group.rows" :key="permission.id" class="plugin-permission-row pd-perm-row">
                <span class="plugin-permission-copy row-copy">
                  <strong>{{ permission.label }}</strong>
                  <small>{{ permission.description }}</small>
                  <small v-if="!permission.grantable" class="perm-warn">当前不可授予</small>
                  <small v-else-if="!permission.implemented" class="perm-warn">当前宿主尚未实现此能力。</small>
                </span>
                <input class="plugin-toggle" type="checkbox" role="switch" :aria-label="permission.label" :disabled="!permission.grantable" :checked="permission.grantable && grantedDraft.includes(permission.id)" @change="toggleDraft(permission.id, ($event.target as HTMLInputElement).checked)" />
              </label>
            </fieldset>
          </div>
          <p v-if="permissionRows.length === 0" class="plugin-empty-state">此插件未申请额外能力。</p>
          <p v-if="permissionError" class="plugin-feedback is-error" role="alert"><CircleAlert :size="16" /><span>{{ permissionError }}</span></p>
          <div v-if="permissionsChanged" class="plugin-permission-save dirty-toast">
            <span>{{ addedPermissionCount > 0 ? `包含 ${addedPermissionCount} 项新增能力，点击保存后将由 WebTools 宿主弹窗确认` : '权限已调整（无新增能力），可直接保存' }}</span>
            <div class="row-ctrl">
              <button type="button" class="wt-btn-ghost text-button" :disabled="operationsDisabled" @click="resetPermissionDraft">还原</button>
              <button type="button" class="primary-button wt-btn-pri" :disabled="operationsDisabled" @click="savePermissions">{{ busy === `grants:${selectedPackage.id}` ? '正在保存…' : permissionError ? '重试保存' : '保存权限' }}</button>
            </div>
          </div>
        </template>
        <div v-else class="wt-card">
          <div class="row-title">随 WebTools 托管的内置功能</div>
          <p class="sec-sub">内置翻译由 WebTools 管理，停用翻译后其他功能仍可使用共享 AI。</p>
        </div>
      </section>

      <!-- Tab 3: 配置 -->
      <section v-show="detailTab === 'configuration'" id="plugin-panel-configuration" class="plugin-detail-section plugin-config-panel" role="tabpanel" aria-labelledby="plugin-tab-configuration" tabindex="0">
        <h2 id="plugin-configuration-title" class="visually-hidden" tabindex="-1">配置</h2>
        <div v-if="selectedBuiltin" class="wt-card plugin-config-card">
          <div class="flex-row top">
            <div class="row-copy">
              <div class="row-title">Translation 2.0 独立配置</div>
              <p class="row-desc">Translation 2.0 在自己的窗口中管理翻译服务；AI 提供方和凭据继续由平台 AI 统一管理。</p>
            </div>
          </div>
          <div class="row-ctrl">
            <button class="primary-button wt-btn-pri" :disabled="operationsDisabled || primaryAction !== 'open'" @click="emit('openPlugin', catalogRef(selected))">打开翻译窗口</button>
            <button class="secondary-button wt-btn-sec" :disabled="operationsDisabled" @click="emit('openSettings')">平台 AI 设置 →</button>
          </div>
        </div>
        <div v-else-if="hasLegacyConfiguration" class="wt-card plugin-config-card">
          <div class="row-copy">
            <div class="row-title">兼容配置页面</div>
            <p class="row-desc">已有设置通过兼容页面管理，需要插件已启用并拥有页面权限。当前停用时不可在此编辑设置；不会为显示配置而启动插件。</p>
          </div>
          <div class="row-ctrl">
            <button class="secondary-button wt-btn-sec" :disabled="operationsDisabled || !compatibilityCanOpen" @click="emit('openPlugin', catalogRef(selected))">打开兼容配置页面</button>
          </div>
        </div>
        <PluginConfigurationEditor v-else-if="selectedPackage?.manifestVersion === 3" ref="configurationEditor" :identity="{ pluginId: selectedPackage.id, version: selectedPackage.version, hash: selectedPackage.hash }" @busy="configurationBusy = $event" @dirty="configurationDirty = $event" />
        <div v-else class="pd-empty-card">
          <div class="row-title">此插件目前没有可用的配置界面</div>
          <p class="sec-sub">仅声明 Manifest 偏好的插件会在此生成配置表单；配置和私有数据仍按原有规则保留。</p>
          <div class="row-ctrl">
            <button type="button" class="wt-btn-ghost" :disabled="operationsDisabled" @click="emit('retry')"><RefreshCw :size="13" />重新读取状态</button>
          </div>
        </div>
      </section>

      <!-- Tab 4: 详情 -->
      <div v-show="detailTab === 'details'" id="plugin-panel-details" class="plugin-details-stack" role="tabpanel" aria-labelledby="plugin-tab-details" tabindex="0">
        <section class="sec-block plugin-info-section" aria-labelledby="plugin-health-title">
          <div class="flex-row">
            <div class="row-copy">
              <div class="plugin-title-line">
                <h2 id="plugin-health-title" class="sec-h2" tabindex="-1">运行状态</h2>
                <span class="plugin-state pill-tag" :class="'tone-' + catalogPresentation(selected).status.tone">{{ catalogPresentation(selected).status.tone === 'good' ? '● ' : '' }}{{ catalogPresentation(selected).status.label }}</span>
              </div>
              <p class="row-desc" :role="healthCode ? 'alert' : undefined">{{ healthDescription }}</p>
            </div>
            <div class="row-ctrl">
              <button type="button" class="wt-btn-ghost text-button" :disabled="operationsDisabled" @click="emit('retry')"><RefreshCw :size="13" />重新读取状态</button>
            </div>
          </div>
        </section>

        <section class="sec-block plugin-info-section" aria-labelledby="plugin-overview-title">
          <h2 id="plugin-overview-title" class="sec-h2" tabindex="-1">插件信息</h2>
          <dl class="plugin-facts pd-kv-grid">
            <div><dt class="pd-kv-label">版本</dt><dd class="pd-kv-val wt-mono">{{ catalogPresentation(selected).version }}</dd></div>
            <div><dt class="pd-kv-label">作者</dt><dd class="pd-kv-val">{{ catalogPresentation(selected).author }}<a v-if="selectedPackage?.author?.url" :href="selectedPackage.author.url" target="_blank" rel="noreferrer" aria-label="打开作者网站"><ExternalLink :size="13" /></a></dd></div>
            <div><dt class="pd-kv-label">来源</dt><dd class="pd-kv-val">{{ selectedBuiltin ? '随 WebTools 提供的内置功能' : '本机导入的插件包' }}</dd></div>
            <div><dt class="pd-kv-label">兼容性</dt><dd class="pd-kv-val">{{ selectedBuiltin ? '与当前 WebTools 一同提供' : selectedPackage?.status === 'incompatible' ? '与当前 WebTools 不兼容' : selectedPackage?.api ? `需要 WebTools ${selectedPackage.api.minHostVersion} 或更新版本` : '未提供兼容版本说明' }}</dd></div>
          </dl>
          <p v-if="selectedPackage" class="plugin-trust-note pd-trust-inline"><ShieldCheck :size="15" /><span>本地插件的发布者未经验证。文件摘要用于完整性识别，不代表身份或安全认证。</span></p>
        </section>

        <section class="sec-block plugin-info-section">
          <div class="flex-row">
            <div class="row-copy">
              <div class="pd-kv-label">插件 ID</div>
              <div class="plugin-title-line">
                <code class="wt-mono plugin-id-code">{{ selected.id }}</code>
                <button type="button" class="wt-btn-ghost" @click="copyText(selected.id, '插件 ID')"><Copy :size="12" />复制</button>
              </div>
            </div>
            <div class="row-ctrl">
              <button type="button" class="secondary-button wt-btn-sec" :aria-expanded="techDetailOpen" @click="techDetailOpen = !techDetailOpen">
                {{ techDetailOpen ? '收起技术指纹 ▴' : `技术指纹与版本 (${selectedPackage?.installedVersions.length ?? 1}) ⌄` }}
              </button>
            </div>
          </div>
          <div v-show="techDetailOpen" class="pd-tech-box plugin-advanced">
            <dl class="plugin-facts">
              <div v-if="selectedPackage?.api"><dt class="pd-kv-label">宿主 API</dt><dd class="pd-kv-val">API {{ selectedPackage.api.apiMajor }}</dd></div>
              <div v-if="selectedPackage" class="plugin-hash-row">
                <dt class="pd-kv-label">完整性摘要（SHA-256）</dt>
                <dd class="flex-row"><code class="wt-mono">{{ selectedPackage.hash }}</code><button type="button" class="wt-btn-ghost" @click="copyText(selectedPackage.hash, ' SHA-256 摘要')"><Copy :size="12" />复制摘要</button></dd>
              </div>
              <div v-if="selectedPackage && selectedPackage.installedVersions.length" class="plugin-hash-row">
                <dt class="pd-kv-label">保留版本（{{ selectedPackage.installedVersions.length }}）</dt>
                <dd class="pd-ver-chips">
                  <span v-for="(ver, idx) in selectedPackage.installedVersions" :key="ver" class="pd-ver-chip" :class="{ 'is-current': idx === 0 }">{{ ver }}{{ idx === 0 ? ' 当前' : '' }}</span>
                </dd>
              </div>
              <div v-if="healthCode"><dt class="pd-kv-label">状态代码</dt><dd class="pd-kv-val wt-mono">{{ healthCode }}</dd></div>
            </dl>
          </div>
        </section>

        <section v-if="managementActions.length" class="sec-block plugin-info-section">
          <div class="flex-row">
            <div class="row-copy">
              <div class="row-title">包生命周期管理</div>
              <div class="row-desc">{{ selectedBuiltin ? '停用保留翻译设置与共享 AI 密钥' : '停用保留设置与私有数据；卸载默认保留数据' }}</div>
            </div>
            <div class="row-ctrl">
              <button v-for="action in managementActions" :key="action.id" type="button" :class="action.danger ? 'wt-btn-danger' : 'secondary-button wt-btn-sec'" :disabled="operationsDisabled" @click="runManagementAction(action.id)">{{ action.label }}</button>
            </div>
          </div>
        </section>
      </div>
    </section>

    <details v-show="!selected || Boolean(runtimeError) && developerExpanded" class="plugin-developer-tools" :open="developerExpanded" @toggle="developerExpanded = ($event.target as HTMLDetailsElement).open">
      <summary>开发者工具<span>连接外部 pnpm dev 项目、模拟 5 种上下文入口与运行诊断</span></summary>
      <PluginDevelopmentPanel v-if="developerExpanded" />
    </details>
  </section>
</template>

<style scoped>
.plugin-manager-page {
  --plugin-danger: var(--danger);
  --plugin-warning: var(--warn);
  --plugin-good: var(--good);
  display: flex;
  flex-direction: column;
  gap: 20px;
}

.plugin-overview {
  display: flex;
  flex-direction: column;
  gap: 14px;
}

.plugin-overview-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(min(100%, 260px), 1fr));
  gap: 12px;
}

.plugin-overview-card {
  display: flex;
  align-items: flex-start;
  text-align: left;
  gap: 11px;
  min-width: 0;
  padding: 14px 16px;
}

.plugin-overview-card:disabled {
  opacity: 0.6;
  cursor: default;
}

.plugin-row-icon {
  display: flex;
  width: 36px;
  height: 36px;
  flex: 0 0 36px;
  align-items: center;
  justify-content: center;
  overflow: hidden;
  border-radius: 9px;
  color: var(--accent-text);
  background: var(--accent-soft);
}

.plugin-row-icon img {
  width: 22px;
  height: 22px;
  object-fit: contain;
}

.plugin-card-copy {
  display: flex;
  flex-direction: column;
  min-width: 0;
  flex: 1;
  gap: 4px;
}

.plugin-card-title {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}

.plugin-card-title strong {
  min-width: 0;
  font-size: 14px;
  font-weight: 500;
  color: var(--text-primary);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.plugin-card-description {
  color: var(--text-secondary);
  font-size: 12px;
  line-height: 1.5;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.plugin-state {
  display: inline-flex;
  align-items: center;
  padding: 2px 8px;
  border-radius: 999px;
  color: var(--text-muted);
  background: var(--bg-pill);
  font-size: 11.5px;
  white-space: nowrap;
}

.tone-good {
  color: var(--good);
  background: rgba(74, 222, 128, 0.14);
}

.tone-warning {
  color: var(--warn);
  background: rgba(245, 158, 11, 0.16);
}

.tone-danger {
  color: var(--danger);
  background: rgba(239, 68, 68, 0.14);
}

/* ==================== Plugin Detail ==================== */
.plugin-detail {
  max-width: 760px;
  gap: 18px;
}

.plugin-detail-identity {
  display: flex;
  align-items: flex-start;
  gap: 14px;
}

.plugin-detail-icon {
  width: 40px;
  height: 40px;
  flex: 0 0 40px;
  border-radius: 10px;
}

.plugin-detail-icon img {
  width: 24px;
  height: 24px;
}

.plugin-detail-title {
  min-width: 0;
  flex: 1;
}

.plugin-title-line {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}

.pd-mcp-chip {
  height: 22px;
  padding: 0 9px;
  border: 0;
  border-radius: 999px;
  font-size: 11.5px;
  font-weight: 500;
  background: var(--accent-soft);
  color: var(--accent-text);
  display: inline-flex;
  align-items: center;
  gap: 4px;
  cursor: pointer;
}

.pd-mcp-chip:hover {
  filter: brightness(1.1);
}

.pd-nav-bar {
  display: flex;
  align-items: center;
  gap: 22px;
  flex-wrap: wrap;
  border-bottom: 1px solid var(--divider);
}

.pd-nav-tab {
  position: relative;
  height: 36px;
  padding: 0 2px;
  border: 0;
  background: transparent;
  font-size: 13.5px;
  font-weight: 500;
  color: var(--text-secondary);
  display: inline-flex;
  align-items: center;
  gap: 6px;
  cursor: pointer;
  transition: color 120ms ease;
}

.pd-nav-tab:hover {
  color: var(--text-primary);
}

.pd-nav-tab.is-active,
.pd-nav-tab[aria-selected='true'] {
  color: var(--text-primary);
  font-weight: 600;
}

.pd-nav-tab.is-active::after,
.pd-nav-tab[aria-selected='true']::after {
  content: '';
  position: absolute;
  left: 0;
  right: 0;
  bottom: -1px;
  height: 2px;
  border-radius: 99px;
  background: var(--accent);
}

.pd-tab-cnt {
  padding: 1px 6px;
  border-radius: 999px;
  background: var(--bg-pill);
  color: var(--text-muted);
  font-size: 11px;
  font-variant-numeric: tabular-nums;
}

.pd-nav-tab.is-active .pd-tab-cnt,
.pd-nav-tab[aria-selected='true'] .pd-tab-cnt {
  background: var(--accent-soft);
  color: var(--accent-text);
}

/* ==================== Tab 1: Features ==================== */
.pd-feat-item {
  border-bottom: 1px solid var(--divider);
}

.pd-feat-item:last-child {
  border-bottom: 0;
}

.pd-feat-main {
  padding: 15px 18px;
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 10px 16px;
  transition: background-color 120ms ease;
}

.pd-feat-main:hover {
  background: var(--menu-hover);
}

.plugin-feature-title {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 7px;
}

.plugin-feature-title h2 {
  margin: 0;
  font-size: 14px;
  font-weight: 600;
  color: var(--text-primary);
  overflow-wrap: anywhere;
}

.is-default-tag {
  background: var(--accent-soft);
  color: var(--accent-text);
  font-weight: 600;
  padding: 1px 7px;
}

.pd-ctx-tag {
  padding: 1px 7px;
  border-radius: 5px;
  background: var(--bg-subcard);
  border: 1px solid var(--divider);
  color: var(--text-muted);
  font-size: 11.5px;
}

.pd-hk-chip {
  height: 28px;
  padding: 0 10px;
  border-radius: 7px;
  font-size: 12px;
  background: transparent;
  border: 1px dashed var(--input-border);
  color: var(--text-secondary);
  display: inline-flex;
  align-items: center;
  gap: 5px;
  cursor: pointer;
}

.pd-hk-chip:hover:not(:disabled) {
  border-style: solid;
  border-color: var(--accent);
  color: var(--text-primary);
}

.pd-hk-chip.is-bound {
  border-style: solid;
  border-color: transparent;
  background: var(--accent-soft);
  color: var(--accent-text);
  font-family: var(--wt-mono);
  font-weight: 600;
}

.pd-hk-pop {
  padding: 10px 18px;
  border-top: 1px solid var(--divider);
  background: var(--bg-subcard);
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 8px 12px;
}

.plugin-feature-shortcut-copy,
.plugin-feature-shortcut-actions {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
  font-size: 12px;
  color: var(--text-secondary);
}

.plugin-feature-shortcut-copy kbd {
  padding: 2px 8px;
  border: 1px solid var(--card-border);
  border-radius: 6px;
  color: var(--text-primary);
  background: var(--bg-card);
  font-family: var(--wt-mono);
  font-size: 12px;
}

.plugin-shortcut-option {
  display: flex;
  align-items: center;
  flex-basis: 100%;
  gap: 6px;
  color: var(--text-secondary);
  font-size: 12px;
}

.is-danger-text {
  color: var(--danger);
}

.pd-feat-detail {
  padding: 12px 18px 14px;
  border-top: 1px solid var(--divider);
  background: var(--bg-subcard);
  display: grid;
  grid-template-columns: 72px minmax(0, 1fr);
  gap: 6px 14px;
  margin: 0;
  font-size: 12px;
  line-height: 1.55;
}

.pd-feat-detail dt {
  color: var(--text-muted);
}

.pd-feat-detail dd {
  margin: 0;
  color: var(--text-secondary);
  min-width: 0;
  overflow-wrap: anywhere;
}

/* ==================== Tab 2: Permissions ==================== */
.perm-toolbar {
  margin-bottom: 12px;
}

.pd-filter-row {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  flex: 1 1 220px;
  min-width: 0;
}

.pd-filter-pill {
  height: 27px;
  padding: 0 11px;
  border: 0;
  border-radius: 999px;
  background: var(--bg-pill);
  color: var(--text-secondary);
  font-size: 12px;
  display: inline-flex;
  align-items: center;
  gap: 5px;
  cursor: pointer;
}

.pd-filter-pill:hover {
  background: var(--bg-hover);
  color: var(--text-primary);
}

.pd-filter-pill.is-active,
.pd-filter-pill[aria-pressed='true'] {
  background: var(--accent-soft);
  color: var(--accent-text);
  font-weight: 600;
}

.perm-summary-count {
  font-size: 12px;
  color: var(--text-muted);
}

.plugin-permission-list {
  display: flex;
  flex-direction: column;
  min-width: 0;
  padding: 0;
  margin: 0;
  border: 0;
}

.plugin-permission-list + .plugin-permission-list {
  border-top: 1px solid var(--divider);
}

.pd-perm-group-title {
  padding: 8px 16px;
  font-size: 11.5px;
  font-weight: 600;
  color: var(--text-muted);
  background: var(--bg-subcard);
  border-bottom: 1px solid var(--divider);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}

.pd-perm-group-title legend {
  padding: 0;
  font-size: inherit;
  font-weight: inherit;
  color: inherit;
}

.pd-perm-row {
  padding: 11px 16px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 14px;
  border-bottom: 1px solid var(--divider);
  cursor: pointer;
}

.pd-perm-row:last-child {
  border-bottom: 0;
}

.pd-perm-row:hover {
  background: var(--menu-hover);
}

.plugin-permission-copy {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}

.plugin-permission-copy strong {
  font-size: 13.5px;
  font-weight: 500;
  color: var(--text-primary);
}

.plugin-permission-copy small {
  color: var(--text-secondary);
  font-size: 12px;
  line-height: 1.5;
}

.plugin-permission-copy .perm-warn {
  color: var(--warn);
}

.plugin-toggle {
  appearance: none;
  position: relative;
  width: 42px;
  height: 22px;
  flex: 0 0 42px;
  padding: 0;
  margin: 0;
  border: 1px solid var(--input-border);
  border-radius: 999px;
  background: var(--bg-pill);
  cursor: pointer;
  transition: background-color 140ms ease, border-color 140ms ease;
}

.plugin-toggle::before {
  content: '';
  position: absolute;
  top: 2px;
  left: 2px;
  width: 16px;
  height: 16px;
  border-radius: 50%;
  background: var(--knob-off);
  transition: left 140ms ease, background-color 140ms ease;
}

.plugin-toggle:checked {
  background: var(--accent);
  border-color: var(--accent);
}

.plugin-toggle:checked::before {
  left: 22px;
  background: var(--accent-ink);
}

.plugin-toggle:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}

.plugin-permission-save {
  margin-top: 12px;
  font-size: 12.5px;
  color: var(--accent-text);
}

/* ==================== Tab 3 & 4: Configuration & Details ==================== */
.plugin-config-card {
  display: flex;
  flex-direction: column;
  gap: 14px;
}

.plugin-details-stack {
  display: flex;
  flex-direction: column;
  gap: 20px;
}

.pd-kv-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(min(100%, 160px), 1fr));
  gap: 14px 24px;
  margin: 0;
}

.pd-kv-label {
  font-size: 12px;
  color: var(--text-muted);
  margin-bottom: 3px;
}

.pd-kv-val {
  display: flex;
  align-items: center;
  gap: 6px;
  margin: 0;
  font-size: 13.5px;
  font-weight: 500;
  color: var(--text-primary);
  overflow-wrap: anywhere;
}

.pd-kv-val a {
  color: var(--link-accent);
  display: inline-flex;
}

.pd-trust-inline {
  font-size: 12px;
  color: var(--text-muted);
  display: flex;
  align-items: center;
  gap: 6px;
  line-height: 1.5;
  margin: 4px 0 0;
  padding-top: 12px;
  border-top: 1px solid var(--divider);
}

.plugin-id-code {
  font-size: 12.5px;
  color: var(--text-primary);
  overflow-wrap: anywhere;
}

.pd-tech-box {
  padding: 13px 16px;
  border-radius: var(--r-ctrl);
  background: var(--bg-subcard);
  border: 1px solid var(--card-border);
}

.pd-tech-box .plugin-facts {
  display: flex;
  flex-direction: column;
  gap: 10px;
  margin: 0;
}

.plugin-hash-row code {
  font-size: 12px;
  color: var(--text-secondary);
  overflow-wrap: anywhere;
}

.pd-ver-chips {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
  margin: 4px 0 0;
}

.pd-ver-chip {
  padding: 2px 8px;
  border-radius: 6px;
  background: var(--bg-card);
  border: 1px solid var(--card-border);
  font-family: var(--wt-mono);
  font-size: 11.5px;
  color: var(--text-secondary);
}

.pd-ver-chip.is-current {
  background: var(--accent-soft);
  border-color: transparent;
  color: var(--accent-text);
  font-weight: 600;
}

/* ==================== Split Action Button ==================== */
.plugin-header-actions {
  position: relative;
}

.pd-split {
  position: relative;
  display: inline-flex;
  align-items: stretch;
  border-radius: 999px;
  background: var(--accent);
  border: 1px solid var(--accent);
}

.pd-split > .pd-split-main {
  height: 32px;
  min-height: 32px;
  padding: 0 15px;
  border: 0;
  border-radius: 999px 0 0 999px;
  color: var(--accent-ink);
  background: transparent;
  font-size: 12.5px;
  font-weight: 600;
}

.pd-split > .pd-split-main:hover:not(:disabled) {
  background: var(--accent-hover);
}

.pd-split > .pd-split-main:disabled {
  background: var(--bg-subcard);
  color: var(--text-muted);
  opacity: 1;
}

.pd-split-drop {
  width: 32px;
  height: 32px;
  flex: 0 0 32px;
  border: 0;
  border-left: 1px solid color-mix(in srgb, var(--accent-ink) 22%, transparent);
  border-radius: 0 999px 999px 0;
  color: var(--accent-ink);
  background: transparent;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  cursor: pointer;
}

.pd-split-drop:hover:not(:disabled),
.pd-split-drop[aria-expanded='true'] {
  background: var(--accent-hover);
}

.pd-split.is-disabled {
  opacity: 0.5;
}

.pd-split-menu {
  position: absolute;
  z-index: 70;
  top: calc(100% + 6px);
  right: 0;
  width: 224px;
  max-width: calc(100vw - 36px);
  padding: 5px;
  border: 1px solid var(--card-border);
  border-radius: var(--r-card);
  color: var(--text-primary);
  background: var(--bg-card);
  box-shadow: var(--pop-shadow), 0 0 0 1px var(--divider);
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.plugin-menu-entry.is-destructive {
  padding-top: 4px;
  margin-top: 4px;
  border-top: 1px solid var(--divider);
}

.plugin-menu-entry > button {
  display: flex;
  align-items: center;
  width: 100%;
  height: 32px;
  padding: 0 10px;
  border: 0;
  border-radius: 7px;
  color: var(--text-primary);
  background: transparent;
  text-align: left;
  font-size: 12.5px;
  cursor: pointer;
}

.plugin-menu-entry > button:hover:not(:disabled),
.plugin-menu-entry > button:focus-visible {
  background: var(--bg-hover);
}

.plugin-menu-entry > button.is-danger {
  color: var(--danger);
}

.pd-split-note {
  display: flex;
  align-items: flex-start;
  gap: 6px;
  margin: 4px 0 0;
  padding: 7px 9px 4px;
  border-top: 1px solid var(--divider);
  font-size: 11.5px;
  color: var(--text-muted);
  line-height: 1.45;
  white-space: normal;
}

.pd-split-note svg {
  flex: 0 0 auto;
  margin-top: 2px;
}

/* ==================== Feedback & Developer Tools ==================== */
.plugin-feedback,
.plugin-empty-state {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 11px 14px;
  margin: 0;
  border: 1px solid var(--card-border);
  border-radius: var(--r-ctrl);
  color: var(--text-primary);
  background: var(--bg-card);
  font-size: 12.5px;
  line-height: 1.55;
}

.plugin-feedback > svg {
  flex-shrink: 0;
}

.plugin-feedback > span,
.plugin-install-result > div {
  min-width: 0;
  flex: 1;
  overflow-wrap: anywhere;
}

.plugin-feedback.is-error,
.plugin-empty-error {
  color: var(--danger);
  background: rgba(239, 68, 68, 0.09);
  border-color: rgba(239, 68, 68, 0.28);
}

.plugin-install-result {
  align-items: flex-start;
  background: rgba(74, 222, 128, 0.09);
  border-color: rgba(74, 222, 128, 0.28);
}

.plugin-install-result strong,
.plugin-install-result > svg {
  color: var(--good);
}

.plugin-install-result p {
  margin: 2px 0 0;
}

.plugin-empty-state {
  min-height: 76px;
  color: var(--text-secondary);
}

.plugin-empty-state strong {
  color: var(--text-primary);
  font-size: 14px;
}

.plugin-empty-state p {
  margin: 4px 0 0;
}

.plugin-empty-state .secondary-button {
  margin-left: auto;
}

.plugin-developer-tools {
  padding-top: 18px;
  margin-top: 6px;
  border-top: 1px solid var(--divider);
}

.plugin-developer-tools summary {
  width: fit-content;
  color: var(--text-primary);
  font-size: 14px;
  font-weight: 600;
  cursor: pointer;
}

.plugin-developer-tools summary > span {
  color: var(--text-secondary);
  font-size: 12px;
  font-weight: 400;
  margin-inline-start: 8px;
}

.plugin-developer-tools :deep(.plugin-development-panel) {
  margin-top: 14px;
}

.plugin-spin {
  animation: plugin-spin 1.2s linear infinite;
}

@keyframes plugin-spin {
  to {
    transform: rotate(360deg);
  }
}

.visually-hidden {
  position: absolute;
  width: 1px;
  height: 1px;
  overflow: hidden;
  clip: rect(0, 0, 0, 0);
  white-space: nowrap;
  clip-path: inset(50%);
}

@media (max-width: 640px) {
  .pd-feat-detail {
    grid-template-columns: 64px minmax(0, 1fr);
    gap: 5px 10px;
  }
}

@media (prefers-reduced-motion: reduce) {
  .plugin-spin {
    animation: none;
  }
}
</style>
