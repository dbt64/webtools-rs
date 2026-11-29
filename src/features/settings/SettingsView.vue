<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { Check, ChevronDown, Clock, Keyboard, Monitor, Moon, Plug, Settings2, Search, Mouse, Sparkles, Palette, Sun } from '@lucide/vue'
import { createDefaultAppData, type AppSettings, type LauncherDisplayMode, type ThemePalette, type ThemePreference } from '@/shared/domain'
import { applyTheme } from '@/shared/theme'
import SearchEngineEditor from './SearchEngineEditor.vue'
import SuperPanelSettings from './SuperPanelSettings.vue'
import SharedAISettings from './SharedAISettings.vue'
import PluginMcpPanel from '../plugins/PluginMcpPanel.vue'
import PluginScheduledTasksPanel from './PluginScheduledTasksPanel.vue'

const props = defineProps<{ superPanelFocusRequestId?: string; aiFocusRequestId?: string; navigationTarget?: string }>()
const emit = defineEmits<{ openPluginManagement: [] }>()

const settings = ref<AppSettings>(createDefaultAppData().settings)
const saved = ref(false)
const errorMessage = ref('')
const recordingShortcut = ref(false)
const savingShortcut = ref(false)
const pendingShortcut = ref<string | null>(null)
const shortcutMessage = ref('')
const savingTheme = ref(false)
const savingPalette = ref(false)
const savingLauncherMode = ref(false)
let isMounted = false

const shortcutPresets = [
  { value: 'Alt+Space', label: 'Alt + Space' },
  { value: 'Control+Space', label: 'Ctrl + Space' },
] as const
const doubleModifierPresets = [
  { value: 'DoubleModifier:Control', label: '双击 Ctrl' },
  { value: 'DoubleModifier:Alt', label: '双击 Alt' },
] as const
const functionKeyPresets = Array.from({ length: 10 }, (_, index) => {
  const number = index + 1
  return { value: `FunctionKey:F${number}`, label: `F${number}` }
})
const displayedShortcut = computed(() => formatShortcut(pendingShortcut.value ?? settings.value.quickSearchShortcut))

function formatShortcut(value: string): string {
  if (value === 'DoubleModifier:Control') return '双击 Ctrl'
  if (value === 'DoubleModifier:Alt') return '双击 Alt'
  if (value.startsWith('FunctionKey:')) return value.slice('FunctionKey:'.length)
  const modifierLabels: Record<string, string> = { Control: 'Ctrl', Super: 'Win' }
  return value.split('+').map((part) => modifierLabels[part] ?? part).join(' + ')
}

let savedTimer: number | undefined
function markSaved(): void {
  if (!isMounted) return
  saved.value = true
  if (savedTimer !== undefined) window.clearTimeout(savedTimer)
  savedTimer = window.setTimeout(() => { saved.value = false }, 1800)
}

function stageShortcut(shortcut: string): void {
  pendingShortcut.value = shortcut === settings.value.quickSearchShortcut ? null : shortcut
  recordingShortcut.value = false
  shortcutMessage.value = ''
}

function beginShortcutCapture(): void {
  recordingShortcut.value = true
  shortcutMessage.value = ''
}

function cancelPendingShortcut(): void {
  pendingShortcut.value = null
  recordingShortcut.value = false
  shortcutMessage.value = ''
}

async function applyPendingShortcut(): Promise<void> {
  if (!pendingShortcut.value || savingShortcut.value) return
  savingShortcut.value = true
  shortcutMessage.value = ''
  try {
    const result = await window.desktop.updateSettings({ quickSearchShortcut: pendingShortcut.value })
    if (!isMounted) return
    if (!result.ok) {
      shortcutMessage.value = '无法应用此快捷键，可能与 Windows 或其他应用冲突。当前快捷键保持不变。'
      return
    }
    settings.value = result.data
    pendingShortcut.value = null
    shortcutMessage.value = ''
    markSaved()
  } catch {
    shortcutMessage.value = '无法应用此快捷键，可能与 Windows 或其他应用冲突。当前快捷键保持不变。'
  } finally {
    savingShortcut.value = false
  }
}

function handleShortcutKeydown(event: KeyboardEvent): void {
  if (!recordingShortcut.value) return
  event.preventDefault()
  event.stopPropagation()
  if (event.key === 'Escape') { recordingShortcut.value = false; shortcutMessage.value = ''; return }
  if (event.repeat) return
  if (['Control', 'Alt', 'Shift', 'Meta'].includes(event.key)) return
  const modifiers = [event.ctrlKey ? 'Control' : '', event.altKey ? 'Alt' : '', event.shiftKey ? 'Shift' : '', event.metaKey ? 'Super' : ''].filter(Boolean)
  if (!modifiers.length) return
  const names: Record<string, string> = { ' ': 'Space', ArrowUp: 'Up', ArrowDown: 'Down', ArrowLeft: 'Left', ArrowRight: 'Right', PageUp: 'PageUp', PageDown: 'PageDown' }
  const key = names[event.key] ?? (/^[a-z]$/i.test(event.key) ? event.key.toUpperCase() : event.key)
  if (!/^[A-Z0-9]$/.test(key) && !/^F(?:[1-9]|1[0-2])$/.test(key) && !['Space', 'Up', 'Down', 'Left', 'Right', 'PageUp', 'PageDown', 'Home', 'End', 'Insert', 'Delete', 'Backspace', 'Tab', 'Enter'].includes(key)) {
    shortcutMessage.value = '该组合键不受支持。请使用 Ctrl、Alt、Shift 或 Win 加字母、数字、方向键等按键。'
    return
  }
  stageShortcut([...modifiers, key].join('+'))
}

async function toggleStartup(): Promise<void> {
  if (savingStartup.value) return
  savingStartup.value = true
  try {
    const result = await window.desktop.updateSettings({ launchOnStartup: !settings.value.launchOnStartup })
    if (!isMounted) return
    if (!result.ok) errorMessage.value = result.error.message
    else { settings.value = result.data; errorMessage.value = ''; markSaved() }
  } catch { if (isMounted) errorMessage.value = '无法更新开机启动，请重试。' }
  finally { if (isMounted) savingStartup.value = false }
}

function handleEnginesSaved(value: AppSettings): void { if (isMounted) { settings.value = value; markSaved() } }

async function saveTheme(theme: ThemePreference): Promise<void> {
  if (savingTheme.value || theme === settings.value.theme) return
  savingTheme.value = true
  try {
    const result = await window.desktop.updateSettings({ theme })
    if (!isMounted) return
    if (!result.ok) { errorMessage.value = result.error.message; return }
    settings.value = result.data
    applyTheme(result.data.theme, result.data.palette ?? 'minimal')
    errorMessage.value = ''
    markSaved()
  } catch {
    errorMessage.value = '无法保存主题设置，请重试。'
  } finally {
    savingTheme.value = false
  }
}

async function savePalette(palette: ThemePalette): Promise<void> {
  const current = settings.value.palette ?? 'minimal'
  if (savingPalette.value || palette === current) return
  savingPalette.value = true
  try {
    const result = await window.desktop.updateSettings({ palette })
    if (!isMounted) return
    if (!result.ok) { errorMessage.value = result.error.message; return }
    settings.value = result.data
    applyTheme(result.data.theme, result.data.palette ?? palette)
    errorMessage.value = ''
    markSaved()
  } catch {
    errorMessage.value = '无法保存配色方案，请重试。'
  } finally {
    savingPalette.value = false
  }
}

async function saveLauncherMode(launcherDisplayMode: LauncherDisplayMode): Promise<void> {
  if (savingLauncherMode.value || launcherDisplayMode === settings.value.launcherDisplayMode) return
  savingLauncherMode.value = true
  try {
    const result = await window.desktop.updateSettings({ launcherDisplayMode })
    if (!isMounted) return
    if (!result.ok) { errorMessage.value = result.error.message; return }
    settings.value = result.data
    errorMessage.value = ''
    markSaved()
  } catch {
    errorMessage.value = '无法保存搜索框模式，请重试。'
  } finally {
    savingLauncherMode.value = false
  }
}

async function toggleEverything(): Promise<void> {
  try {
    const result = await window.desktop.updateSettings({ everythingEnabled: !settings.value.everythingEnabled })
    if (!isMounted) return
    if (!result.ok) errorMessage.value = result.error.message
    else { settings.value = result.data; errorMessage.value = ''; markSaved() }
  } catch { if (isMounted) errorMessage.value = '无法保存文件搜索设置，请重试。' }
}

const categories = [
  { id: 'general', label: '通用', icon: Settings2, description: '系统启动行为、插件管理入口与版本信息' },
  { id: 'launcher', label: 'Launcher', icon: Search, description: '控制全局搜索框唤出热键、初始布局模式以及扩展检索源' },
  { id: 'super-panel', label: 'Super Panel', icon: Mouse, description: '由 NativeHost 驱动的鼠标手势与上下文快捷操作面板' },
  { id: 'ai', label: 'AI 设置', icon: Sparkles, description: '管理本机 MCP 服务和共享 AI 模型' },
  { id: 'scheduled-tasks', label: '定时任务', icon: Clock, description: '统一调度并监控插件后台任务 · 退出 WebTools 后停止' },
  { id: 'appearance', label: '外观', icon: Palette, description: '选择窗口与控件的色彩外观模式' },
] as const
type SettingsSection = typeof categories[number]['id']
const activeCategory = ref<SettingsSection>(props.superPanelFocusRequestId ? 'super-panel' : props.aiFocusRequestId ? 'ai' : 'general')
const activeSettings = computed(() => categories.find(category => category.id === activeCategory.value))
const categoryContent = ref<HTMLElement | null>(null)
const shortcutOpen = ref(false)
const aiTab = ref<'mcp' | 'models'>('mcp')
const modelsOpened = ref(false)
const aiTabs = [{ id: 'mcp', label: 'MCP 服务', icon: Plug }, { id: 'models', label: 'AI 模型', icon: Sparkles }] as const
const themeOptions = [{ value: 'light', label: '浅色', icon: Sun }, { value: 'dark', label: '深色', icon: Moon }, { value: 'system', label: '跟随系统', icon: Monitor }] as const
const paletteOptions = [
  { value: 'minimal', label: 'Minimal Neutral', desc: '14px 圆角 · 柔和中性灰', swatches: ['#171717', '#222222', '#e5e5e5'] },
  { value: 'fluenzy', label: 'Fluenzy', desc: '10px 圆角 · 紧凑冷灰与高对比文字', swatches: ['#18181b', '#1e1e22', '#f8fafc'] },
] as const
const aiEditor = ref<InstanceType<typeof SharedAISettings> | null>(null)
const mcpEditor = ref<InstanceType<typeof PluginMcpPanel> | null>(null)
const superPanelEditor = ref<InstanceType<typeof SuperPanelSettings> | null>(null)
const scheduledTasksEditor = ref<InstanceType<typeof PluginScheduledTasksPanel> | null>(null)
const pendingCategory = ref<SettingsSection | null>(null)
const loading = ref(true)
const loaded = ref(false)
const savingStartup = ref(false)
const version = ref('')
const navigationBusy = computed(() => savingShortcut.value || savingTheme.value || savingPalette.value || savingLauncherMode.value || savingStartup.value || Boolean(aiEditor.value?.busy) || Boolean(mcpEditor.value?.busy) || Boolean(superPanelEditor.value?.busy) || Boolean(scheduledTasksEditor.value?.busy))
let loadGeneration = 0

function selectCategory(category: SettingsSection): void {
  if (activeCategory.value === category) return
  if (navigationBusy.value) {
    errorMessage.value = '请等待当前保存或测试操作完成后切换分类。'
    return
  }
  if (pendingShortcut.value || recordingShortcut.value || aiEditor.value?.hasPendingChanges || superPanelEditor.value?.hasPendingChanges) {
    pendingCategory.value = category
    return
  }
  switchCategory(category)
}
function switchCategory(category: SettingsSection): void {
  pendingCategory.value = null
  cancelPendingShortcut()
  errorMessage.value = ''
  saved.value = false
  if (activeCategory.value === 'ai') {
    aiTab.value = 'mcp'
    modelsOpened.value = false
  }
  activeCategory.value = category
}
function selectAiTab(tab: 'mcp' | 'models'): void {
  if (navigationBusy.value) return
  if (tab === 'models') modelsOpened.value = true
  aiTab.value = tab
}
function confirmCategorySwitch(): void {
  if (pendingCategory.value && !navigationBusy.value) switchCategory(pendingCategory.value)
}
async function focusCategory(category: SettingsSection): Promise<void> {
  selectCategory(category)
  await nextTick()
  if (isMounted) categoryContent.value?.focus({ preventScroll: true })
}
watch(() => props.superPanelFocusRequestId, value => { if (value) void focusCategory('super-panel') })
watch(() => props.aiFocusRequestId, value => {
  if (value) { selectAiTab('mcp'); void focusCategory('ai') }
})

async function loadSettings(): Promise<void> {
  const generation = ++loadGeneration
  loading.value = true
  errorMessage.value = ''
  try {
    const result = await window.desktop.getSettings()
    if (!isMounted || generation !== loadGeneration) return
    settings.value = result
    applyTheme(result.theme, result.palette ?? 'minimal')
    loaded.value = true
  } catch { if (isMounted && generation === loadGeneration) errorMessage.value = '无法读取本机设置，请重试。' }
  finally { if (isMounted && generation === loadGeneration) loading.value = false }
}
onMounted(() => {
  isMounted = true
  void loadSettings()
  void window.desktop.getVersion().then(value => { if (isMounted) version.value = value }, () => {})
})
onBeforeUnmount(() => {
  isMounted = false
  ++loadGeneration
  if (savedTimer !== undefined) window.clearTimeout(savedTimer)
})
</script>

<template>
  <section class="content-page settings-page platform-settings-page sec-stack">
    <Teleport :to="props.navigationTarget ?? 'body'" :disabled="!props.navigationTarget">
      <nav class="settings-categories" :class="{ 'in-sidebar': props.navigationTarget }" aria-label="设置分类">
        <button v-for="category in categories" :key="category.id" type="button" :class="{ selected: activeCategory === category.id }" :aria-current="activeCategory === category.id ? 'page' : undefined" :disabled="navigationBusy" @click="selectCategory(category.id)"><component :is="category.icon" :size="15" aria-hidden="true" /><span>{{ category.label }}</span></button>
      </nav>
    </Teleport>

    <div v-if="activeCategory !== 'scheduled-tasks' && activeCategory !== 'ai'" class="settings-page-heading page-head">
      <h1 class="page-h1">{{ activeSettings?.label }}</h1>
      <p class="page-sub">{{ activeSettings?.description }}</p>
    </div>

    <div v-if="pendingCategory" class="dirty-toast" role="alert">
      <span class="settings-note">当前分类有未保存的更改，是否放弃并切换？</span>
      <div class="row-ctrl">
        <button type="button" class="wt-btn-ghost secondary-button" @click="pendingCategory = null">继续编辑</button>
        <button type="button" class="primary-button wt-btn-pri" :disabled="navigationBusy" @click="confirmCategorySwitch">放弃并切换</button>
      </div>
    </div>

    <p v-if="loading" class="settings-note" role="status">正在读取设置…</p>

    <div v-if="loaded" ref="categoryContent" class="settings-category-content sec-stack" tabindex="-1">
      <!-- 1. 通用 -->
      <template v-if="activeCategory === 'general'">
        <div class="sec-block settings-group">
          <h2 class="sec-h2 settings-section-title">启动与平台</h2>
          <div class="flex-row shortcut-row">
            <div class="row-copy">
              <strong class="row-title">登录 Windows 时启动</strong>
              <small class="row-desc">由 NativeHost 静默驻留托盘，不自动打开 Manager</small>
            </div>
            <div class="row-ctrl">
              <button type="button" class="toggle-switch" :class="{ enabled: settings.launchOnStartup }" role="switch" aria-label="登录 Windows 时启动" :aria-checked="settings.launchOnStartup" :disabled="savingStartup" @click="toggleStartup"><span /></button>
            </div>
          </div>
          <div class="flex-row shortcut-row">
            <div class="row-copy">
              <strong class="row-title">插件管理与开发者工具</strong>
              <small class="row-desc">查看扩展权限、开发连接与运行状态</small>
            </div>
            <div class="row-ctrl">
              <button type="button" class="secondary-button wt-btn-sec" @click="emit('openPluginManagement')">打开插件管理 →</button>
            </div>
          </div>
        </div>
        <div class="sec-block settings-group">
          <h2 class="sec-h2 settings-section-title">关于</h2>
          <div class="flex-row shortcut-row">
            <div class="row-copy">
              <strong class="row-title">WebTools 桌面版</strong>
              <small class="row-desc">Native 常驻检索 + Electron 按需唤醒</small>
            </div>
            <div class="row-ctrl">
              <span class="wt-mono pill-tag version-pill">WebTools {{ version || '版本信息暂不可用' }}</span>
            </div>
          </div>
        </div>
      </template>

      <!-- 2. Launcher -->
      <template v-else-if="activeCategory === 'launcher'">
        <div class="sec-block settings-group launcher-mode-settings">
          <h2 class="sec-h2 settings-section-title">核心唤出方式</h2>
          <div class="flex-row shortcut-row">
            <div class="row-copy">
              <strong class="row-title">搜索框初始布局</strong>
              <small class="row-desc">简洁模式仅显示搜索框，展开模式同时展示快捷内容。</small>
            </div>
            <div class="settings-segment seg-ctrl" role="group" aria-label="搜索框显示模式">
              <button class="preference-option seg-opt" :class="{ selected: settings.launcherDisplayMode === 'compact', 'is-active': settings.launcherDisplayMode === 'compact' }" :aria-pressed="settings.launcherDisplayMode === 'compact'" :disabled="savingLauncherMode" @click="saveLauncherMode('compact')">
                <span>简洁模式</span>
              </button>
              <button class="preference-option seg-opt" :class="{ selected: settings.launcherDisplayMode === 'expanded', 'is-active': settings.launcherDisplayMode === 'expanded' }" :aria-pressed="settings.launcherDisplayMode === 'expanded'" :disabled="savingLauncherMode" @click="saveLauncherMode('expanded')">
                <span>展开模式</span>
              </button>
            </div>
          </div>
          <div class="flex-row shortcut-row">
            <div class="row-copy">
              <strong class="row-title">快速搜索快捷键</strong>
              <small class="row-desc">点击右侧按钮展开预设或录制组合键，应用后全局生效。</small>
            </div>
            <div class="shortcut-controls row-ctrl">
              <kbd class="wt-mono pill-tag hk-current-pill">{{ formatShortcut(settings.quickSearchShortcut) }}</kbd>
              <button type="button" class="secondary-button wt-btn-sec" :aria-expanded="shortcutOpen" @click="shortcutOpen = !shortcutOpen">修改热键 <ChevronDown :size="14" /></button>
            </div>
          </div>

          <div v-show="shortcutOpen" class="shortcut-settings wt-card">
            <div class="flex-row">
              <span class="hk-group-caption">常用预设与双击触发</span>
              <button type="button" class="wt-btn-soft shortcut-recorder" :class="{ recording: recordingShortcut }" :disabled="savingShortcut" :aria-pressed="recordingShortcut" @click="beginShortcutCapture" @keydown="handleShortcutKeydown">
                <Keyboard v-if="!recordingShortcut" :size="13" />
                {{ recordingShortcut ? '按下组合键…（Esc 取消）' : '录制组合键' }}
              </button>
            </div>
            <div class="hk-preset-row" role="group" aria-label="常用组合与快速触发">
              <button v-for="option in [...shortcutPresets, ...doubleModifierPresets]" :key="option.value" type="button" class="hotkey-option hk-preset-pill" :class="{ selected: (pendingShortcut ?? settings.quickSearchShortcut) === option.value, pending: pendingShortcut === option.value }" :aria-pressed="(pendingShortcut ?? settings.quickSearchShortcut) === option.value" :disabled="savingShortcut" @click="stageShortcut(option.value)">
                <span>{{ option.label }}</span>
                <Check v-if="(pendingShortcut ?? settings.quickSearchShortcut) === option.value" :size="13" />
              </button>
            </div>
            <div class="hotkey-options function-key-options fkey-wrap wt-mono" role="group" aria-label="功能键 F1 到 F10">
              <button v-for="option in functionKeyPresets" :key="option.value" type="button" class="hotkey-option fkey-cap" :class="{ selected: (pendingShortcut ?? settings.quickSearchShortcut) === option.value, 'is-active': (pendingShortcut ?? settings.quickSearchShortcut) === option.value, pending: pendingShortcut === option.value }" :aria-pressed="(pendingShortcut ?? settings.quickSearchShortcut) === option.value" :disabled="savingShortcut" @click="stageShortcut(option.value)">
                <span>{{ option.label }}</span>
              </button>
            </div>
            <div class="hotkey-binding-status flex-row" aria-live="polite">
              <div class="hk-status-left">
                <span>当前生效</span>
                <kbd class="wt-mono">{{ formatShortcut(settings.quickSearchShortcut) }}</kbd>
                <span v-if="pendingShortcut" class="hotkey-pending-label">待应用：{{ displayedShortcut }}</span>
              </div>
              <div v-if="pendingShortcut" class="hotkey-pending-actions row-ctrl">
                <button type="button" class="secondary-button wt-btn-ghost" :disabled="savingShortcut" @click="cancelPendingShortcut">取消</button>
                <button type="button" class="primary-button wt-btn-pri" :disabled="savingShortcut" @click="applyPendingShortcut">{{ savingShortcut ? '应用中…' : '应用' }}</button>
              </div>
            </div>
            <p v-if="shortcutMessage" class="inline-error hotkey-error" role="alert">{{ shortcutMessage }}</p>
          </div>
        </div>

        <div class="sec-block settings-group everything-settings">
          <h2 class="sec-h2 settings-section-title">搜索能力扩展</h2>
          <div class="flex-row shortcut-row">
            <div class="row-copy">
              <strong class="row-title">Everything 本机文件索引</strong>
              <small class="row-desc">使用 <code class="wt-mono">file:关键词</code> 搜索文件名和所在文件夹。</small>
            </div>
            <div class="row-ctrl">
              <button type="button" class="toggle-switch" :class="{ enabled: settings.everythingEnabled }" role="switch" aria-label="启用文件搜索" :aria-checked="settings.everythingEnabled" @click="toggleEverything"><span /></button>
            </div>
          </div>
          <SearchEngineEditor :settings="settings" @saved="handleEnginesSaved" />
        </div>
      </template>

      <!-- 3. Super Panel -->
      <SuperPanelSettings v-else-if="activeCategory === 'super-panel'" ref="superPanelEditor" :focus-request-id="props.superPanelFocusRequestId" />

      <!-- 4. AI 设置 -->
      <template v-else-if="activeCategory === 'ai'">
        <nav class="ai-settings-tabs ai-capsule-bar" aria-label="AI 设置分类">
          <button v-for="tab in aiTabs" :key="tab.id" type="button" class="ai-capsule-tab" :class="{ selected: aiTab === tab.id, 'is-active': aiTab === tab.id }" :aria-current="aiTab === tab.id ? 'page' : undefined" :disabled="navigationBusy" @click="selectAiTab(tab.id)">
            <component :is="tab.icon" :size="15" aria-hidden="true" /><span>{{ tab.label }}</span>
          </button>
        </nav>
        <PluginMcpPanel v-show="aiTab === 'mcp'" ref="mcpEditor" :drawer-target="props.navigationTarget ? '#manager-drawer-layer' : undefined" />
        <SharedAISettings v-if="modelsOpened" v-show="aiTab === 'models'" ref="aiEditor" @saved="handleEnginesSaved" />
      </template>

      <!-- 5. 定时任务 -->
      <PluginScheduledTasksPanel v-else-if="activeCategory === 'scheduled-tasks'" ref="scheduledTasksEditor" :drawer-target="props.navigationTarget ? '#manager-drawer-layer' : undefined" />

      <!-- 6. 外观 -->
      <template v-else-if="activeCategory === 'appearance'">
        <div class="sec-block settings-group appearance-settings">
          <h2 class="sec-h2 settings-section-title">颜色主题</h2>
          <div class="preference-options theme-options" role="group" aria-label="外观主题">
            <button v-for="option in themeOptions" :key="option.value" type="button" class="preference-option wt-card is-clickable" :class="{ selected: settings.theme === option.value }" :aria-pressed="settings.theme === option.value" :disabled="savingTheme" @click="saveTheme(option.value)">
              <span class="theme-preview" :class="option.value" aria-hidden="true"><i /><i /></span>
              <span class="theme-card-label"><component :is="option.icon" :size="15" aria-hidden="true" /><span class="preference-option-title">{{ option.label }}</span><Check v-if="settings.theme === option.value" class="theme-check" :size="15" /></span>
            </button>
          </div>
        </div>
        <div class="sec-block settings-group appearance-settings palette-settings">
          <h2 class="sec-h2 settings-section-title">配色方案</h2>
          <div class="preference-options palette-options" role="group" aria-label="配色方案">
            <button v-for="option in paletteOptions" :key="option.value" type="button" class="preference-option wt-card is-clickable" :class="{ selected: (settings.palette ?? 'minimal') === option.value }" :aria-pressed="(settings.palette ?? 'minimal') === option.value" :disabled="savingPalette" @click="savePalette(option.value)">
              <span class="palette-card-head">
                <span class="palette-swatches" aria-hidden="true"><i v-for="hex in option.swatches" :key="hex" :style="{ background: hex }" /></span>
                <span class="preference-option-title">{{ option.label }}</span>
                <Check v-if="(settings.palette ?? 'minimal') === option.value" class="theme-check" :size="15" />
              </span>
              <span class="palette-card-desc">{{ option.desc }}</span>
            </button>
          </div>
        </div>
      </template>
    </div>

    <p v-if="saved" class="save-indicator" role="status"><Check :size="14" /> 已保存</p>
    <p v-if="errorMessage" class="inline-error" role="alert">{{ errorMessage }}</p>
    <button v-if="!loaded && !loading" type="button" class="secondary-button wt-btn-sec" @click="loadSettings">重新读取设置</button>
  </section>
</template>

<style scoped>
.platform-settings-page {
  max-width: 720px;
}

.settings-category-content {
  min-width: 0;
}

.settings-category-content:focus {
  outline: none;
}

.platform-settings-page :deep(.settings-group) {
  max-width: none;
  padding: 0;
  margin: 0;
  border: 0;
  background: none;
}

.platform-settings-page :deep(.shortcut-row) {
  min-height: 0;
  padding: 0;
  border-bottom: 0;
}

.platform-settings-page :deep(.shortcut-row > .row-copy) {
  display: flex;
  flex-direction: column;
  gap: 3px;
}

.version-pill {
  background: var(--bg-pill);
  color: var(--text-secondary);
  padding: 4px 10px;
}

.hk-current-pill {
  background: var(--accent-soft);
  color: var(--accent-text);
  padding: 5px 12px;
  font-size: 12.5px;
  font-weight: 600;
  border: 0;
}

.shortcut-settings {
  background: var(--bg-subcard);
  display: flex;
  flex-direction: column;
  gap: 14px;
  padding: 16px;
}

.hk-group-caption {
  font-size: 12px;
  color: var(--text-secondary);
}

.shortcut-recorder {
  height: 28px;
  min-height: 28px;
  font-size: 12px;
}

.shortcut-recorder.recording {
  border: 1px solid var(--accent);
}

.hk-preset-row {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}

.hk-preset-pill {
  height: 28px;
  padding: 0 11px;
  border-radius: var(--r-ctrl);
  background: var(--bg-pill);
  border: 1px solid var(--card-border);
  color: var(--text-secondary);
  font-size: 12px;
  display: inline-flex;
  align-items: center;
  gap: 5px;
  cursor: pointer;
}

.hk-preset-pill:hover:not(:disabled) {
  background: var(--bg-hover);
  color: var(--text-primary);
}

.hk-preset-pill.selected {
  background: var(--accent-soft);
  border-color: var(--accent);
  color: var(--accent-text);
  font-weight: 600;
}

.hk-preset-pill.pending,
.fkey-cap.pending {
  border-style: dashed;
}

.fkey-wrap {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(46px, 1fr));
  gap: 6px;
}

.fkey-cap {
  height: 30px;
  border-radius: 6px;
  background: var(--bg-card);
  border: 1px solid var(--card-border);
  font-size: 12px;
  color: var(--text-secondary);
  display: flex;
  align-items: center;
  justify-content: center;
  cursor: pointer;
}

.fkey-cap:hover:not(:disabled) {
  background: var(--bg-hover);
  color: var(--text-primary);
}

.fkey-cap.selected,
.fkey-cap.is-active {
  background: var(--accent-soft);
  border-color: var(--accent);
  color: var(--accent-text);
  font-weight: 600;
}

.hotkey-binding-status {
  padding-top: 8px;
  border-top: 1px solid var(--divider);
  font-size: 12px;
  color: var(--text-secondary);
}

.hk-status-left {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 8px;
}

.hk-status-left kbd {
  padding: 2px 8px;
  border: 1px solid var(--card-border);
  border-radius: 5px;
  color: var(--text-primary);
  background: var(--bg-card);
}

.hotkey-pending-label {
  color: var(--accent-text);
  font-weight: 500;
}

.hotkey-error {
  margin: 0;
}

/* ==================== AI Capsule Bar ==================== */
.ai-capsule-bar {
  width: 100%;
  padding: 4px;
  border-radius: 999px;
  background: var(--bg-card);
  border: 1px solid var(--card-border);
  display: flex;
  align-items: center;
  gap: 4px;
  flex-wrap: wrap;
}

.ai-capsule-tab {
  height: 36px;
  padding: 0 18px;
  border: 0;
  border-radius: 999px;
  background: transparent;
  font-size: 13.5px;
  font-weight: 500;
  color: var(--text-secondary);
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 8px;
  cursor: pointer;
}

.ai-capsule-tab:hover:not(:disabled) {
  color: var(--text-primary);
}

.ai-capsule-tab.selected,
.ai-capsule-tab.is-active {
  background: var(--bg-active-nav);
  color: var(--accent-text);
  font-weight: 600;
}

/* ==================== Appearance Theme Cards ==================== */
.theme-options {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 12px;
}

.theme-options .preference-option {
  display: flex;
  flex-direction: column;
  align-items: stretch;
  gap: 10px;
  padding: 14px;
  text-align: left;
}

.theme-options .preference-option.selected {
  border-color: var(--accent);
  background: var(--bg-card);
  color: var(--text-primary);
}

.theme-preview {
  height: 52px;
  border-radius: 6px;
  padding: 6px;
  display: flex;
  gap: 5px;
  border: 1px solid var(--divider);
  background: #f5f5f5;
}

.theme-preview i:first-child {
  width: 28%;
  background: #ffffff;
  border-radius: 3px;
}

.theme-preview i:last-child {
  flex: 1;
  background: #ffffff;
  border-radius: 3px;
}

.theme-preview.dark {
  background: #0e0e0e;
}

.theme-preview.dark i:first-child {
  background: #1e1e1e;
}

.theme-preview.dark i:last-child {
  background: #171717;
}

.theme-preview.system {
  background: linear-gradient(90deg, #f5f5f5 50%, #0e0e0e 50%);
}

.theme-preview.system i:first-child {
  background: #ffffff;
}

.theme-preview.system i:last-child {
  background: linear-gradient(90deg, #ffffff 30%, #171717 30%);
}

.theme-card-label {
  display: flex;
  align-items: center;
  gap: 7px;
  font-size: 13.5px;
  font-weight: 500;
  color: var(--text-primary);
}

.theme-check {
  margin-inline-start: auto;
  color: var(--accent-text);
}

.palette-settings {
  margin-top: 20px;
}

.palette-options {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 12px;
}

.palette-options .preference-option {
  display: flex;
  flex-direction: column;
  align-items: stretch;
  gap: 6px;
  padding: 14px;
  text-align: left;
}

.palette-options .preference-option.selected {
  border-color: var(--accent);
  background: var(--bg-card);
  color: var(--text-primary);
}

.palette-card-head {
  display: flex;
  align-items: center;
  gap: 8px;
  font-size: 13.5px;
  font-weight: 500;
  color: var(--text-primary);
}

.palette-swatches {
  display: inline-flex;
  align-items: center;
  gap: 3px;
}

.palette-swatches i {
  display: inline-block;
  width: 11px;
  height: 11px;
  border-radius: 50%;
  border: 1px solid var(--divider);
}

.palette-card-desc {
  font-size: 12px;
  color: var(--text-secondary);
}

/* ==================== Sidebar Settings Navigation ==================== */
.settings-categories {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}

.settings-categories.in-sidebar {
  display: flex;
  flex-direction: column;
  gap: 3px;
}

.settings-categories button {
  width: 100%;
  height: 33px;
  padding: 0 9px;
  border: 0;
  border-radius: var(--r-ctrl);
  background: transparent;
  color: var(--text-secondary);
  font-size: var(--fs-nav);
  display: flex;
  align-items: center;
  gap: 8px;
  text-align: left;
  cursor: pointer;
  transition: background-color 120ms ease, color 120ms ease;
}

.settings-categories button:hover:not(:disabled) {
  background: var(--menu-hover);
  color: var(--text-primary);
}

.settings-categories button.selected {
  background: var(--bg-active-nav);
  color: var(--accent-text);
  font-weight: 600;
}

.save-indicator {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  color: var(--good);
  font-size: 12.5px;
  margin: 0;
}

@media (max-width: 640px) {
  .settings-categories.in-sidebar {
    flex-direction: row;
    flex-wrap: nowrap;
    overflow-x: auto;
  }
  .settings-categories button {
    width: auto;
    height: 30px;
    white-space: nowrap;
  }
  .ai-capsule-tab {
    flex: 1;
  }
}

@media (max-width: 560px) {
  .theme-options {
    grid-template-columns: 1fr;
  }
}
</style>
