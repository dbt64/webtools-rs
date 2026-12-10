<script setup lang="ts">
import { computed, defineAsyncComponent, defineComponent, h, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import {
  ArrowLeft, ChevronDown, Ellipsis, Globe, HardDrive, Languages, Minus, Moon, Pin, Power, Puzzle, Settings2, Square, X,
} from '@lucide/vue'
import logoDark from '@/assets/brand/logo-dark.svg'
import logoLight from '@/assets/brand/logo-light.svg'
import FavoritesView from './features/favorites/FavoritesView.vue'
import WebRuntimeView from './features/plugins/WebRuntimeView.vue'
import type { ManagerWindowAction, NativeManagerIntent } from './shared/ipc'
import type { PluginPageDTO } from './shared/plugin-contracts.ts'
import type { CatalogEntryDTO, PluginRef } from './shared/plugin-catalog-contracts.ts'
import { catalogCanOpen, catalogInstalledNavigationItems, catalogKey, catalogPresentation, catalogShouldReturnToCenter, isCurrentCatalogRequest } from './features/plugins/catalog-view-model.ts'


type Section = 'favorites' | 'settings' | 'plugins' | 'plugin-page' | 'web-runtime'

function createSettingsLoadState(message: string, role: 'status' | 'alert') {
  return defineComponent({
    name: role === 'status' ? 'SettingsLoadingState' : 'SettingsErrorState',
    setup: () => () => h('section', { class: 'content-page settings-load-state' }, [
      h('div', { class: 'page-heading' }, [h('div', [
        h('h1', '设置'),
        h('p', { class: 'page-description', role, 'aria-live': role === 'status' ? 'polite' : 'assertive' }, message),
      ])]),
    ]),
  })
}

const SettingsLoading = createSettingsLoadState('正在加载设置…', 'status')
const SettingsLoadError = createSettingsLoadState('设置暂时无法加载，请返回其他页面后重试。', 'alert')
const SettingsView = defineAsyncComponent({
  loader: () => import('./features/settings/SettingsView.vue'),
  loadingComponent: SettingsLoading,
  errorComponent: SettingsLoadError,
  delay: 0,
})

function createPluginLoadState(message: string) {
  return defineComponent({
    name: 'PluginLoadingState',
    setup: () => () => h('section', { class: 'content-page settings-load-state', role: 'status', 'aria-live': 'polite' }, [
      h('div', { class: 'page-heading' }, [h('div', [h('h1', '插件'), h('p', { class: 'page-description' }, message)])]),
    ]),
  })
}
const PluginLoading = createPluginLoadState('正在加载插件管理…')
const DeclarativeLoading = createPluginLoadState('正在打开插件页面…')
const PluginManagerView = defineAsyncComponent({ loader: () => import('./features/plugins/PluginManagerView.vue'), loadingComponent: PluginLoading, delay: 0 })
const DeclarativePluginView = defineAsyncComponent({ loader: () => import('./features/plugins/DeclarativePluginView.vue'), loadingComponent: DeclarativeLoading, delay: 0 })

const activeSection = ref<Section>('favorites')
const webRuntimeGeneration = ref(0)
const webRuntimeFailure = ref<{ pluginId?: string; code: string } | null>(null)
const pluginCenterSelection = ref<PluginRef | null>(null)
const pluginManagerView = ref<{ canNavigateTo(ref: PluginRef | null, leaveSection?: boolean): boolean; focusPluginSection(section: 'about' | 'settings'): boolean } | null>(null)
function canNavigateConfiguration(section: Section, selection: PluginRef | null = pluginCenterSelection.value): boolean {
  return activeSection.value !== 'plugins' || pluginManagerView.value?.canNavigateTo(selection, section !== 'plugins') !== false
}
function navigateSection(section: Section): void {
  if (canNavigateConfiguration(section)) activeSection.value = section
}
const catalogEntries = ref<CatalogEntryDTO[]>([])
const pluginsLoading = ref(false)
const pluginsError = ref('')
const activePluginRef = ref<PluginRef | null>(null)
const activePluginPage = ref<PluginPageDTO | null>(null)
const pluginPageLoading = ref(false)
const pluginPageError = ref('')
const activeEntry = computed(() => activePluginRef.value ? catalogEntries.value.find(entry => catalogKey(entry) === catalogKey(activePluginRef.value!)) : undefined)
const activePluginName = computed(() => activeEntry.value ? catalogPresentation(activeEntry.value).name : '插件')
const selectedPluginEntry = computed(() => pluginCenterSelection.value ? catalogEntries.value.find(entry => catalogKey(entry) === catalogKey(pluginCenterSelection.value!)) : undefined)
const pluginNavItems = computed(() => catalogInstalledNavigationItems(catalogEntries.value))
const pluginsExpanded = ref(true)
const websiteCount = ref<number | null>(null)
const managerContent = ref<HTMLElement | null>(null)
watch([activeSection, () => pluginCenterSelection.value ? catalogKey(pluginCenterSelection.value) : ''], () => {
  if (!managerContent.value) return
  managerContent.value.scrollTop = 0
  managerContent.value.scrollLeft = 0
}, { flush: 'post' })
let catalogRevision = -1
let disposed = false
let pluginRefreshGeneration = 0
let pluginPageGeneration = 0
let pluginCenterFullRefreshRequested = false
let removeNativeManagerIntentListener: (() => void) | undefined
let removeWebRuntimeListener: (() => void) | undefined
let removeManagerMaximizedListener: (() => void) | undefined
let sectionBeforeWebRuntime: Section = 'plugins'
let latestWebRuntimeGeneration = -1
const currentNativeRequestId = ref<string | null>(null)
const managerMenuOpen = ref(false)
const managerDetached = ref(false)
const managerMaximized = ref(false)
const managerPinned = ref(false)
const managerTitlebar = ref<HTMLElement | null>(null)
const managerMenuButton = ref<HTMLButtonElement | null>(null)
const superPanelSettingsFocusRequest = ref<string | undefined>()
const aiSettingsFocusRequest = ref<string | undefined>()
function showSettings(): void {
  if (!canNavigateConfiguration('settings')) return
  superPanelSettingsFocusRequest.value = undefined; aiSettingsFocusRequest.value = undefined; activeSection.value = 'settings'
}
function showAISettings(): void {
  if (!canNavigateConfiguration('settings')) return
  superPanelSettingsFocusRequest.value = undefined; aiSettingsFocusRequest.value = crypto.randomUUID(); activeSection.value = 'settings'
}

function isPluginNavEnabled(key: string): boolean {
  const entry = catalogEntries.value.find(item => catalogKey(item) === key)
  if (!entry) return false
  return entry.kind === 'builtin' ? entry.state.enabled && entry.state.status === 'ready' : entry.package.enabled
}

const navItems: { id: Section; label: string; icon: typeof Globe }[] = [
  { id: 'favorites', label: '网址收藏', icon: Globe },
]

const sectionLabel = computed(() => activeSection.value === 'plugins'
    ? (selectedPluginEntry.value ? catalogPresentation(selectedPluginEntry.value).name : '插件管理')
    : activeSection.value === 'plugin-page' || activeSection.value === 'web-runtime'
      ? activePluginName.value
  : navItems.find((item) => item.id === activeSection.value)?.label ?? '设置')

onMounted(() => {
  document.addEventListener('pointerdown', closeManagerMenuOnOutside)
  document.addEventListener('keydown', handleManagerShortcut)
  removeManagerMaximizedListener = window.desktop.managerWindow?.onMaximizedChange?.(maximized => { managerMaximized.value = maximized })
  removeNativeManagerIntentListener = window.desktop.onNativeManagerIntent((intent) => handleNativeManagerIntent(intent))
  removeWebRuntimeListener = window.desktop.webRuntime.onState(status => {
    if (status.generation < latestWebRuntimeGeneration) return
    latestWebRuntimeGeneration = status.generation
    webRuntimeGeneration.value = status.generation
    if (status.errorCode) webRuntimeFailure.value = { pluginId: status.pluginId, code: status.errorCode }
    else if (status.state === 'READY' && webRuntimeFailure.value?.pluginId === status.pluginId) webRuntimeFailure.value = null
    // Switch only when a runtime actually starts; a later LOADING/READY event must not pull the
    // user back from another section they navigated to while the feature was loading.
    if (status.state === 'CREATING') {
      if (activeSection.value !== 'web-runtime') sectionBeforeWebRuntime = activeSection.value === 'plugin-page' && activePluginRef.value?.kind === 'web'
        ? 'plugins' : activeSection.value
      activeSection.value = 'web-runtime'
    } else if ((status.state === 'CLOSED' || status.state === 'ABSENT') && activeSection.value === 'web-runtime') {
      activeSection.value = sectionBeforeWebRuntime
    }
  })
  window.desktop.managerReady()
  void refreshPlugins()
})

onBeforeUnmount(() => {
  disposed = true
  pluginRefreshGeneration += 1
  pluginPageGeneration += 1
  removeNativeManagerIntentListener?.()
  removeWebRuntimeListener?.()
  removeManagerMaximizedListener?.()
  document.removeEventListener('pointerdown', closeManagerMenuOnOutside)
  document.removeEventListener('keydown', handleManagerShortcut)
})

function handleManagerShortcut(event: KeyboardEvent): void {
  if (event.defaultPrevented || event.isComposing || event.repeat) return
  if (event.key === 'Escape' && !event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey) {
    if (managerMenuOpen.value) {
      event.preventDefault()
      managerMenuOpen.value = false
      managerMenuButton.value?.focus()
    } else if (!document.querySelector('dialog[open]') && ![...document.querySelectorAll('[aria-modal="true"]')].some(dialog => dialog.getClientRects().length)) {
      void performManagerWindowAction('escape')
    }
    return
  }
  if (event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey && event.key.toLowerCase() === 'd') {
    event.preventDefault()
    void performManagerWindowAction('toggle-detach')
  }
}

function closeManagerMenuOnOutside(event: PointerEvent): void {
  if (event.target instanceof Node && managerTitlebar.value?.contains(event.target)) return
  managerMenuOpen.value = false
}

async function performManagerWindowAction(action: ManagerWindowAction): Promise<void> {
  managerMenuOpen.value = false
  const result = await window.desktop.managerWindow.perform(action).catch(() => null)
  if (!result?.ok) return
  if (action === 'toggle-detach') managerDetached.value = !managerDetached.value
  if (action === 'toggle-detach' || action === 'toggle-maximize') managerMaximized.value = result.data.maximized
  if (typeof result.data.pinned === 'boolean') managerPinned.value = result.data.pinned
}

function selectManagerMenuSection(section: 'favorites' | 'plugins' | 'settings'): void {
  managerMenuOpen.value = false
  if (section === 'plugins') showPluginCenter()
  else if (section === 'settings') showSettings()
  else navigateSection(section)
}

function handleNativeManagerIntent(intent: NativeManagerIntent): void {
  const target: Section = intent.kind === 'open-plugin' || intent.kind === 'open-feature' ? 'plugin-page'
    : intent.kind === 'select-plugin' ? 'plugins' : intent.section === 'entries' ? 'favorites' : intent.section
  if (!canNavigateConfiguration(target, intent.kind === 'select-plugin' ? intent.ref : pluginCenterSelection.value)) {
    window.desktop.acknowledgeNativeManagerIntent(intent.requestId, 'rejected')
    return
  }
  currentNativeRequestId.value = intent.requestId
  if (intent.kind === 'select-plugin') {
    activeSection.value = 'plugins'
    void (async () => {
      const refreshed = await refreshPlugins()
      if (disposed) return
      if (currentNativeRequestId.value !== intent.requestId) return
      if (activeSection.value !== 'plugins') { acknowledgeNativeIntent(intent.requestId, false); return }
      const exists = refreshed && catalogEntries.value.some(entry => catalogKey(entry) === catalogKey(intent.ref))
      if (!exists) { acknowledgeNativeIntent(intent.requestId, false); return }
      pluginPageGeneration += 1
      activePluginRef.value = null
      activePluginPage.value = null
      pluginPageLoading.value = false
      pluginPageError.value = ''
      pluginCenterSelection.value = { ...intent.ref }
      activeSection.value = 'plugins'
      if (intent.section) await import('./features/plugins/PluginManagerView.vue')
      await nextTick()
      if (disposed) return
      if (currentNativeRequestId.value !== intent.requestId) return
      if (activeSection.value !== 'plugins') { acknowledgeNativeIntent(intent.requestId, false); return }
      const focused = intent.section ? pluginManagerView.value?.focusPluginSection(intent.section) ?? false : true
      acknowledgeNativeIntent(intent.requestId, focused)
    })()
    return
  }
  if (intent.kind === 'open-plugin') {
    activeSection.value = 'plugins'
    void (async () => {
      const refreshed = await refreshPlugins()
      if (disposed) return
      if (currentNativeRequestId.value !== intent.requestId) return
      if (activeSection.value !== 'plugins') { acknowledgeNativeIntent(intent.requestId, false); return }
      const opened = refreshed && await openPluginPage(intent.ref)
      await nextTick()
      acknowledgeNativeIntent(intent.requestId, opened)
    })()
    return
  }
  if (intent.kind === 'open-feature') {
    activeSection.value = 'plugins'
    void (async () => {
      const refreshed = await refreshPlugins()
      if (disposed) return
      if (currentNativeRequestId.value !== intent.requestId) return
      if (activeSection.value !== 'plugins') { acknowledgeNativeIntent(intent.requestId, false); return }
      const supported = intent.ref.pluginId !== 'webtools.translation' && intent.ref.featureId === 'legacy-manager-page'
      const opened = refreshed && supported && await openPluginPage({ kind: 'declarative', id: intent.ref.pluginId })
      await nextTick()
      acknowledgeNativeIntent(intent.requestId, opened)
    })()
    return
  }
  const targetSection: Section = intent.section === 'entries' ? 'favorites' : intent.section
  aiSettingsFocusRequest.value = undefined
  superPanelSettingsFocusRequest.value = intent.section === 'settings' && intent.settingsSection === 'super-panel' ? intent.requestId : undefined
  activeSection.value = targetSection
  void nextTick().then(() => {
    if (currentNativeRequestId.value !== intent.requestId) return
    acknowledgeNativeIntent(intent.requestId, true)
  })
}

function acknowledgeNativeIntent(requestId: string, accepted: boolean): void {
  if (disposed || currentNativeRequestId.value !== requestId) return
  window.desktop.acknowledgeNativeManagerIntent(requestId, accepted ? 'accepted' : 'rejected')
  currentNativeRequestId.value = null
}

function showPluginCenter(): void {
  if (!canNavigateConfiguration('plugins', null)) return
  pluginCenterSelection.value = null
  activePluginRef.value = null
  activePluginPage.value = null
  pluginPageLoading.value = false
  pluginPageError.value = ''
  pluginPageGeneration += 1
  activeSection.value = 'plugins'
  // 首屏若走轻量快速快照，首次进入插件管理页时静默补刷一次完整列表以获取完整 webFeatures 与校验状态。
  if (!pluginCenterFullRefreshRequested) {
    pluginCenterFullRefreshRequested = true
    void refreshPlugins({ silent: true })
  }
}

function selectPluginDetail(ref: PluginRef): void {
  if (!catalogEntries.value.some(entry => catalogKey(entry) === catalogKey(ref))) return
  if (!canNavigateConfiguration('plugins', ref)) return
  pluginPageGeneration += 1
  activePluginRef.value = null
  activePluginPage.value = null
  pluginPageLoading.value = false
  pluginPageError.value = ''
  pluginCenterSelection.value = { ...ref }
  activeSection.value = 'plugins'
  if (!pluginCenterFullRefreshRequested) {
    pluginCenterFullRefreshRequested = true
    void refreshPlugins({ silent: true })
  }
}

async function refreshPlugins(options?: { silent?: boolean }): Promise<boolean> {
  const silent = options?.silent === true
  const generation = ++pluginRefreshGeneration
  if (!silent) pluginsLoading.value = true
  pluginsError.value = ''
  try {
    const result = await window.desktop.pluginCatalog.list()
    if (disposed || generation !== pluginRefreshGeneration) return false
    if (!result.ok) { pluginsError.value = result.error.message; return false }
    if (silent ? result.data.revision <= catalogRevision : result.data.revision < catalogRevision) return false
    catalogRevision = result.data.revision
    catalogEntries.value = result.data.entries
    if (pluginCenterSelection.value && !result.data.entries.some(entry => catalogKey(entry) === catalogKey(pluginCenterSelection.value!))) {
      pluginCenterSelection.value = null
    }
    if (result.data.declarativeAvailability.status === 'unavailable') pluginsError.value = '第三方插件暂时无法读取；内置翻译仍可使用。请重试。'
    if (activeSection.value === 'plugin-page' && catalogShouldReturnToCenter(activePluginRef.value, result.data.entries)) returnToPluginCenter()
    return true
  } catch { if (!disposed && generation === pluginRefreshGeneration) pluginsError.value = '无法读取插件目录，请重试。'; return false }
  finally { if (!silent && !disposed && generation === pluginRefreshGeneration) pluginsLoading.value = false }
}

async function openPluginPage(ref: PluginRef): Promise<boolean> {
  if (!canNavigateConfiguration('plugin-page')) return false
  const generation = ++pluginPageGeneration
  const entry = catalogEntries.value.find(item => catalogKey(item) === catalogKey(ref))
  if (!entry || !catalogCanOpen(entry)) { returnToPluginCenter(); return false }
  pluginCenterSelection.value = { ...ref }
  activePluginRef.value = { ...ref }
  activePluginPage.value = null
  pluginPageError.value = ''
  pluginPageLoading.value = true
  activeSection.value = 'plugin-page'
  const current = () => !disposed && isCurrentCatalogRequest({ section: activeSection.value, ref: activePluginRef.value, generation: pluginPageGeneration }, { section: 'plugin-page', ref, generation })
  try {
    const result = await window.desktop.pluginCatalog.open({ ...ref })
    if (result.ok && result.data.kind === 'web') {
      if (disposed || generation !== pluginPageGeneration || ref.kind !== 'web' || result.data.id !== ref.id) return false
      pluginPageLoading.value = false
      returnToPluginCenter()
      return true // Feature presentation is owned by an independent Main-process window.
    }
    if (!current()) return false
    if (!result.ok) { pluginPageError.value = result.error.message; pluginPageLoading.value = false; void refreshPlugins(); return false }
    const latest = catalogEntries.value.find(item => catalogKey(item) === catalogKey(ref))
    if (!latest || !catalogCanOpen(latest)) { returnToPluginCenter(); void refreshPlugins(); return false }
    if (result.data.kind === 'builtin') {
      if (ref.kind !== 'builtin' || latest.kind !== 'builtin' || result.data.id !== ref.id || result.data.key !== latest.entry.key) { returnToPluginCenter(); return false }
      if (result.data.presentation === 'window') {
        pluginPageLoading.value = false
        returnToPluginCenter()
        return true
      }
      returnToPluginCenter()
      return false // Built-in Translation is presented only in its independent window.
    }
    if (result.data.kind !== 'declarative') return false
    const page = result.data.page
    if (ref.kind !== 'declarative' || latest.kind !== 'declarative' || page.pluginId !== ref.id || page.version !== latest.package.version || page.hash !== latest.package.hash) {
      returnToPluginCenter(); void refreshPlugins(); return false
    }
    activePluginPage.value = page
    pluginPageLoading.value = false
    return true
  } catch {
    if (!current()) return false
    pluginPageError.value = '插件页面暂时无法加载，请重试。'
    pluginPageLoading.value = false
    void refreshPlugins()
    return false
  }
}

function returnToPluginCenter(): void {
  pluginPageGeneration += 1
  activePluginRef.value = null
  activePluginPage.value = null
  pluginPageLoading.value = false
  pluginPageError.value = ''
  activeSection.value = 'plugins'
}

</script>

<template>
  <div class="app-frame">
    <header ref="managerTitlebar" class="manager-window-titlebar">
      <div class="manager-titlebar-identity">
        <span class="manager-titlebar-app-mark" aria-hidden="true"><img class="brand-logo-dark" :src="logoDark" alt="" /><img class="brand-logo-light" :src="logoLight" alt="" /></span>
        <strong>WebTools</strong>
        <span class="manager-titlebar-slash" aria-hidden="true">/</span>
        <span class="manager-titlebar-section" :title="sectionLabel">{{ sectionLabel }}</span>
        <button v-if="!managerDetached" class="manager-capsule-close manager-titlebar-close" type="button" aria-label="关闭 Manager" title="关闭 Manager" @click="performManagerWindowAction('close')"><X :size="12" /></button>
      </div>
      <div class="manager-titlebar-controls">
        <button ref="managerMenuButton" class="manager-window-control manager-menu-trigger" type="button" aria-label="Manager 菜单" title="Manager 菜单" aria-controls="manager-window-menu" :aria-expanded="managerMenuOpen" @click="managerMenuOpen = !managerMenuOpen"><Ellipsis :size="15" /></button>
        <span class="manager-titlebar-app-mark manager-titlebar-brand" aria-hidden="true"><img class="brand-logo-dark" :src="logoDark" alt="" /><img class="brand-logo-light" :src="logoLight" alt="" /></span>
        <div v-if="managerDetached" class="manager-detached-ctrls" aria-label="独立窗口控制">
          <button class="manager-window-control manager-win-ctrl" :class="{ 'is-pinned': managerPinned }" type="button" :aria-label="managerPinned ? '取消置顶' : '置顶窗口'" :aria-pressed="managerPinned" :title="managerPinned ? '取消置顶' : '置顶窗口'" @click="performManagerWindowAction('toggle-pin')"><Pin :size="14" /></button>
          <button class="manager-window-control manager-win-ctrl" type="button" aria-label="最小化" title="最小化" @click="performManagerWindowAction('minimize')"><Minus :size="14" /></button>
          <button class="manager-window-control manager-win-ctrl" type="button" :aria-label="managerMaximized ? '还原窗口' : '最大化'" :title="managerMaximized ? '还原窗口' : '最大化'" @click="performManagerWindowAction('toggle-maximize')">
            <svg v-if="managerMaximized" width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><rect x="7" y="7" width="14" height="14" rx="2"/><path d="M17 7V5a2 2 0 0 0-2-2H5a2 2 0 0 0-2 2v10a2 2 0 0 0 2 2h2"/></svg>
            <Square v-else :size="13" />
          </button>
          <button class="manager-window-control manager-win-ctrl manager-titlebar-close" type="button" aria-label="关闭 Manager" title="关闭" @click="performManagerWindowAction('close')"><X :size="14" /></button>
        </div>
      </div>
      <nav v-if="managerMenuOpen" id="manager-window-menu" class="manager-window-menu" aria-label="Manager 菜单">
        <button type="button" role="menuitemcheckbox" :aria-checked="managerDetached" @click="performManagerWindowAction('toggle-detach')">
          <span class="manager-menu-check" aria-hidden="true"></span><span class="manager-menu-detach-label">分离为独立窗口</span><span class="manager-menu-shortcut">Ctrl+D</span>
        </button>
        <div class="manager-window-menu-divider"></div>
        <button type="button" @click="selectManagerMenuSection('settings')"><Settings2 :size="15" />设置</button>
        <div class="manager-window-menu-divider"></div>
        <button type="button" @click="performManagerWindowAction('exit-background')"><Moon :size="15" />退出到后台</button>
        <button class="manager-window-menu-danger" type="button" @click="performManagerWindowAction('end-run')"><Power :size="15" />结束运行</button>
      </nav>
    </header>
    <aside class="sidebar">
      <div class="wt-sidebar-top">
        <div class="wt-nav-group">
          <div v-if="activeSection === 'settings'" class="wt-nav-caption">工作区</div>
          <nav class="primary-nav" aria-label="主导航">
            <button
              v-for="item in navItems"
              :key="item.id"
              class="nav-item"
              :class="{ 'is-active': activeSection === item.id }"
              :aria-current="activeSection === item.id ? 'page' : undefined"
              @click="navigateSection(item.id)"
            >
              <component :is="item.icon" :size="15" :stroke-width="1.8" />
              <span class="wt-nav-label truncate">{{ item.label }}</span>
              <small v-if="activeSection !== 'settings' && item.id === 'favorites' && websiteCount !== null" class="nav-count">{{ websiteCount }}</small>
            </button>
            <button type="button" class="nav-item" :class="{ 'is-active': activeSection === 'plugins' && !pluginCenterSelection }" :aria-current="activeSection === 'plugins' && !pluginCenterSelection ? 'page' : undefined" @click="showPluginCenter">
              <Puzzle :size="15" /><span>插件管理</span>
              <small v-if="activeSection !== 'settings' && pluginNavItems.length" class="nav-count">{{ pluginNavItems.length }}</small>
            </button>
          </nav>
        </div>

        <div v-if="activeSection !== 'settings' && pluginNavItems.length" class="wt-nav-group">
          <button type="button" class="plugin-group-heading wt-nav-caption" :aria-expanded="pluginsExpanded" aria-controls="installed-plugin-navigation" @click="pluginsExpanded = !pluginsExpanded">
            <span>我的插件 ({{ pluginNavItems.length }})</span>
            <ChevronDown :size="13" :class="{ 'is-expanded': pluginsExpanded }" />
          </button>
          <div v-show="pluginsExpanded" id="installed-plugin-navigation" class="plugin-subnav" role="group" aria-label="我的插件">
            <button
              v-for="item in pluginNavItems"
              :key="item.key"
              type="button"
              class="nav-item nav-subitem"
              :class="{ 'is-active': activeSection === 'plugins' && pluginCenterSelection && catalogKey(pluginCenterSelection) === item.key }"
              :aria-current="activeSection === 'plugins' && pluginCenterSelection && catalogKey(pluginCenterSelection) === item.key ? 'page' : undefined"
              :title="item.label"
              @click="selectPluginDetail(item.ref)"
            >
              <span class="manager-plugin-icon" aria-hidden="true">
                <Languages v-if="item.icon.kind === 'host'" :size="11" />
                <img v-else-if="item.icon.kind === 'png'" :src="item.icon.dataUrl" alt="" />
                <Puzzle v-else :size="11" />
              </span>
              <span class="manager-plugin-label wt-nav-label truncate">{{ item.label }}</span>
              <span v-if="isPluginNavEnabled(item.key)" class="wt-badge-dot" aria-hidden="true"></span>
            </button>
          </div>
        </div>

        <div v-show="activeSection === 'settings'" class="wt-nav-group">
          <div class="wt-nav-caption">设置</div>
          <div id="manager-settings-navigation"></div>
        </div>
      </div>

      <div class="sidebar-bottom">
        <button v-if="activeSection === 'settings'" type="button" class="nav-item manager-workspace-back" @click="navigateSection('favorites')"><ArrowLeft :size="14" /><span>返回工作区</span></button>
        <div v-else class="profile-row">
          <div class="profile-meta">
            <div class="profile-avatar"><HardDrive :size="13" aria-hidden="true" /></div>
            <div class="profile-copy">
              <span class="truncate">本机空间</span>
              <small class="truncate">本地存储</small>
            </div>
          </div>
          <button type="button" class="manager-window-control manager-settings-button" aria-label="设置" title="设置" @click="showSettings"><Settings2 :size="15" /></button>
        </div>
      </div>
    </aside>

    <main class="main-panel">

      <WebRuntimeView v-if="activeSection === 'web-runtime'" :generation="webRuntimeGeneration" :title="activePluginName" />
      <div v-else ref="managerContent" class="manager-content">
        <aside v-if="webRuntimeFailure && activeSection !== 'plugins'" class="translation-handoff-banner wt-fail-banner" role="alert">
          <div class="wt-fail-banner-copy">
            <span>插件启动失败。错误代码：</span>
            <code class="wt-fail-code">{{ webRuntimeFailure.code }}</code>
          </div>
          <div class="row-ctrl">
            <button class="secondary-button" @click="showPluginCenter">查看插件</button>
            <button class="wt-btn-ghost text-button" @click="webRuntimeFailure = null">关闭提示</button>
          </div>
        </aside>

        <FavoritesView v-if="activeSection === 'favorites'" @count-change="websiteCount = $event" />
        <SettingsView v-else-if="activeSection === 'settings'" navigation-target="#manager-settings-navigation" :super-panel-focus-request-id="superPanelSettingsFocusRequest" :ai-focus-request-id="aiSettingsFocusRequest" @open-plugin-management="showPluginCenter" />
        <PluginManagerView v-else-if="activeSection === 'plugins'" ref="pluginManagerView" :entries="catalogEntries" :selection="pluginCenterSelection" :loading="pluginsLoading" :error="pluginsError" :runtime-error="webRuntimeFailure" @select-plugin="pluginCenterSelection = $event" @retry="refreshPlugins" @changed="refreshPlugins" @open-plugin="openPluginPage" @open-settings="showAISettings" />
        <DeclarativePluginView v-else-if="activeSection === 'plugin-page' && activePluginPage" :page="activePluginPage" :plugin-name="activePluginName" @leave="returnToPluginCenter" />
        <section v-else-if="activeSection === 'plugin-page'" class="content-page settings-load-state" role="status" aria-live="polite">
          <div class="page-heading"><div><h1>{{ activePluginName }}</h1><p class="page-description" :role="pluginPageError ? 'alert' : 'status'">{{ pluginPageError || (pluginPageLoading ? '正在载入声明式页面…' : '页面当前不可用。') }}</p></div></div>
          <div class="row-ctrl"><button v-if="pluginPageError && activePluginRef" class="secondary-button" @click="openPluginPage(activePluginRef!)">重试</button><button class="secondary-button" @click="returnToPluginCenter">返回插件管理</button></div>
        </section>
      </div>
      <div id="manager-drawer-layer"></div>
    </main>
  </div>
</template>

<style scoped>
.wt-fail-banner {
  margin: 18px 34px 0;
  padding: 10px 14px;
  border-radius: var(--r-ctrl);
  background: rgba(239, 68, 68, 0.11);
  border: 1px solid rgba(239, 68, 68, 0.28);
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
}
.wt-fail-banner-copy {
  flex: 1 1 200px;
  min-width: 0;
  font-size: 13px;
  color: var(--text-primary);
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.wt-fail-code {
  padding: 2px 7px;
  border-radius: 6px;
  background: rgba(239, 68, 68, 0.16);
  color: var(--danger);
  font-family: var(--wt-mono);
  font-size: 11.5px;
}

.manager-window-titlebar {
  position: absolute;
  z-index: 30;
  inset: 0 0 auto;
  display: flex;
  height: 42px;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding: 0 12px;
  border-bottom: 1px solid var(--sidebar-border);
  color: var(--text-primary);
  background: var(--bg-sidebar);
  -webkit-app-region: drag;
}
.manager-titlebar-identity {
  display: inline-flex;
  min-width: 0;
  max-width: calc(100% - 110px);
  height: 26px;
  align-items: center;
  gap: 6px;
  overflow: hidden;
  padding: 0 8px 0 6px;
  border-radius: 999px;
  background: var(--bg-capsule);
}
.manager-titlebar-identity strong {
  flex: 0 0 auto;
  font-size: 12px;
  font-weight: 600;
  white-space: nowrap;
}
.manager-titlebar-slash {
  font-size: 11.5px;
  color: var(--text-muted);
  flex: 0 0 auto;
}
.manager-titlebar-section {
  min-width: 0;
  overflow: hidden;
  color: var(--text-secondary);
  font-size: 12px;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.manager-capsule-close {
  display: inline-flex;
  width: 16px;
  height: 16px;
  flex: 0 0 16px;
  align-items: center;
  justify-content: center;
  padding: 0;
  border: 0;
  border-radius: 999px;
  color: var(--text-muted);
  background: transparent;
  cursor: pointer;
  -webkit-app-region: no-drag;
}
.manager-capsule-close:hover {
  color: var(--text-primary);
  background: var(--menu-hover);
}

.manager-titlebar-controls {
  display: flex;
  height: 100%;
  flex-shrink: 0;
  align-items: center;
  gap: 5px;
  -webkit-app-region: no-drag;
}
.manager-titlebar-app-mark {
  display: grid;
  width: 16px;
  height: 16px;
  flex: 0 0 16px;
  place-items: center;
  overflow: hidden;
  border: 1px solid rgba(255, 255, 255, 0.16);
  border-radius: 999px;
  background: #000;
  -webkit-app-region: no-drag;
}
.manager-titlebar-app-mark img {
  width: 100%;
  height: 100%;
  object-fit: contain;
}
.manager-titlebar-brand {
  width: 24px;
  height: 24px;
  flex-basis: 24px;
}
.manager-window-control {
  display: inline-flex;
  width: 26px;
  height: 26px;
  align-items: center;
  justify-content: center;
  padding: 0;
  border: 0;
  border-radius: 999px;
  color: var(--text-secondary);
  background: transparent;
  cursor: pointer;
  -webkit-app-region: no-drag;
}
.manager-window-control:hover {
  color: var(--text-primary);
  background: var(--menu-hover);
}
.manager-detached-ctrls {
  display: inline-flex;
  align-items: center;
  gap: 2px;
  margin-left: 2px;
}
.manager-win-ctrl {
  width: 30px;
  height: 26px;
  border-radius: 7px;
}
.manager-window-control.is-pinned {
  color: var(--accent-text);
  background: var(--accent-soft);
}
.manager-win-ctrl.manager-titlebar-close:hover {
  color: #fff;
  background: #dc2626;
}

.manager-window-menu {
  position: absolute;
  z-index: 90;
  top: 42px;
  right: 12px;
  display: flex;
  flex-direction: column;
  width: 226px;
  gap: 2px;
  padding: 5px;
  border: 1px solid var(--card-border);
  border-radius: var(--r-card);
  background: var(--bg-card);
  box-shadow: var(--pop-shadow), 0 0 0 1px var(--divider);
  -webkit-app-region: no-drag;
}
.manager-window-menu button {
  display: flex;
  width: 100%;
  min-height: 34px;
  align-items: center;
  gap: 9px;
  padding: 0 10px;
  border: 0;
  border-radius: calc(var(--r-ctrl) - 2px);
  color: var(--text-primary);
  background: transparent;
  font-size: 13px;
  text-align: left;
  cursor: pointer;
}
.manager-window-menu button:hover {
  background: var(--bg-hover);
}
.manager-menu-check {
  display: inline-flex;
  width: 15px;
  height: 15px;
  flex: none;
  align-items: center;
  justify-content: center;
  border: 1px solid var(--input-border);
  border-radius: 4px;
  color: var(--accent-ink);
  background: transparent;
}
.manager-window-menu [aria-checked="true"] .manager-menu-check {
  background: var(--accent);
  border-color: var(--accent);
}
.manager-window-menu [aria-checked="true"] .manager-menu-check::after {
  content: "✓";
  font-size: 11px;
  line-height: 1;
}
.manager-menu-detach-label {
  flex: 1;
}
.manager-menu-shortcut {
  color: var(--text-muted);
  font-family: var(--wt-mono);
  font-size: 11.5px;
}
.manager-window-menu .manager-window-menu-danger {
  color: var(--danger);
}
.manager-window-menu .manager-window-menu-danger:hover {
  background: rgba(239, 68, 68, 0.12);
}
.manager-window-menu-divider {
  height: 1px;
  margin: 4px;
  background: var(--divider);
}

/* ==================== Sidebar ==================== */
.wt-sidebar-top {
  flex: 1;
  min-height: 0;
  overflow-x: hidden;
  overflow-y: auto;
  display: flex;
  flex-direction: column;
  gap: 14px;
}
.wt-nav-group {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}
.wt-nav-caption {
  padding: 0 9px 4px;
  font-size: var(--fs-meta);
  color: var(--text-muted);
  font-weight: 500;
  font-variant-numeric: tabular-nums;
}
.primary-nav,
.plugin-subnav {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}
.nav-item {
  width: 100%;
  min-width: 0;
  height: 33px;
  padding: 0 9px;
  border: 0;
  border-radius: var(--r-ctrl);
  background: transparent;
  display: flex;
  align-items: center;
  gap: 8px;
  font-size: var(--fs-nav);
  color: var(--text-secondary);
  transition: background-color 120ms ease, color 120ms ease;
  white-space: nowrap;
  cursor: pointer;
}
.nav-item > svg {
  flex: 0 0 auto;
}
.nav-item:hover {
  background: var(--menu-hover);
  color: var(--text-primary);
}
.nav-item.is-active {
  background: var(--bg-active-nav);
  color: var(--accent-text);
  font-weight: 600;
}
.nav-item.is-active svg {
  color: inherit;
}
.wt-nav-label,
.nav-item > span:not(.manager-plugin-icon):not(.wt-badge-dot) {
  flex: 1;
  text-align: left;
  min-width: 0;
  font-size: inherit;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.nav-count {
  padding: 0;
  background: transparent;
  color: var(--text-muted);
  font-size: 11.5px;
  font-family: var(--wt-mono);
  font-variant-numeric: tabular-nums;
  flex: 0 0 auto;
}
.plugin-group-heading {
  display: flex;
  width: 100%;
  min-height: 24px;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding: 0 9px 4px;
  margin: 0;
  border: 0;
  border-radius: 6px;
  color: var(--text-muted);
  background: transparent;
  font-size: var(--fs-meta);
  font-weight: 500;
  text-align: left;
  cursor: pointer;
}
.plugin-group-heading:hover {
  color: var(--text-primary);
}
.plugin-group-heading svg {
  width: 13px;
  height: 13px;
  transform: rotate(-90deg);
  transition: transform 140ms ease;
}
.plugin-group-heading svg.is-expanded {
  transform: rotate(0deg);
}
.manager-plugin-icon {
  display: flex;
  width: 18px;
  height: 18px;
  flex: 0 0 18px;
  align-items: center;
  justify-content: center;
  border-radius: 5px;
  background: var(--accent-soft);
  color: var(--accent-text);
}
.manager-plugin-icon img {
  width: 13px;
  height: 13px;
  border-radius: 3px;
  object-fit: contain;
}
.wt-badge-dot {
  width: 6px;
  height: 6px;
  flex: 0 0 6px;
  border-radius: 999px;
  background: var(--good);
}

.sidebar-bottom {
  padding-top: 8px;
  margin-top: auto;
  flex-shrink: 0;
}
.profile-row {
  padding: 9px 4px 0;
  margin: 0;
  border-top: 1px solid var(--divider);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}
.profile-meta {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
  flex: 1;
}
.profile-avatar {
  width: 26px;
  height: 26px;
  flex: 0 0 26px;
  border-radius: 999px;
  background: var(--accent-soft);
  color: var(--accent-text);
  display: flex;
  align-items: center;
  justify-content: center;
}
.profile-copy {
  display: flex;
  flex-direction: column;
  gap: 1px;
  min-width: 0;
}
.profile-copy span {
  font-size: 12.5px;
  font-weight: 500;
  color: var(--text-primary);
}
.profile-copy small {
  font-size: 11.5px;
  color: var(--text-muted);
}
.manager-workspace-back {
  height: 40px;
  padding-top: 8px;
  border-top: 1px solid var(--divider);
  border-radius: 0;
  font-size: 12.5px;
}

@media (max-width: 640px) {
  .wt-fail-banner {
    margin-inline: 18px;
  }
  .wt-sidebar-top {
    flex-direction: row;
    align-items: center;
    gap: 6px;
    overflow: visible;
  }
  .wt-nav-group,
  .primary-nav,
  .plugin-subnav {
    flex-direction: row;
    align-items: center;
    gap: 4px;
  }
  .wt-nav-caption,
  .plugin-group-heading,
  .profile-meta {
    display: none;
  }
  .nav-item {
    width: auto;
    height: 30px;
    padding: 0 10px;
  }
  .sidebar-bottom,
  .profile-row {
    padding: 0;
    border-top: 0;
  }
  .manager-workspace-back {
    height: 30px;
    padding-top: 0;
    border-top: 0;
    border-radius: var(--r-ctrl);
  }
}
</style>
