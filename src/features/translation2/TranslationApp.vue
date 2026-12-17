<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref, watch } from 'vue'
import {
  AlertTriangle,
  ArrowLeft,
  ArrowLeftRight,
  Check,
  ChevronDown,
  ClipboardPaste,
  Copy,
  Eye,
  EyeOff,
  FileUp,
  Globe,
  GripVertical,
  Minus,
  Pencil,
  Pin,
  Play,
  Plug,
  RotateCcw,
  Settings2,
  Sparkles,
  Trash2,
  X,
} from '@lucide/vue'
import logoDark from '@/assets/brand/logo-dark.svg'
import logoLight from '@/assets/brand/logo-light.svg'
import { applyTheme } from '@/shared/theme.ts'
import { TRANSLATION_LANGUAGES, type TranslationLanguageCode, type TranslationSourceLanguage } from '@/shared/translation-contracts.ts'
import TranslationServiceEditor from './TranslationServiceEditor.vue'
import type { AIProviderId } from '@/shared/ai-config.ts'
import type { Translation2Bootstrap } from '@/shared/translation2-ipc.ts'
import type { Translation2TabSelection, Translation2WebsiteProviderId } from '@/shared/translation2-contracts.ts'
import {
  applyTranslation2Open,
  buildTranslation2ServiceGroups,
  buildTranslation2Tabs,
  createTranslation2ViewState,
} from './translation2-view-model.ts'
import { buildTranslation2ProviderCards } from './translation2-provider-cards.ts'
import { useTranslationRequest } from './useTranslationRequest.ts'
import { useTranslationWorkspace } from './useTranslationWorkspace.ts'
import { useImportedTranslationServices } from './useImportedTranslationServices.ts'

const props = defineProps<{ initialBootstrap: Translation2Bootstrap | null }>()
const bootstrap = ref(props.initialBootstrap)
const loadingBootstrap = ref(!props.initialBootstrap)
const fatalError = ref('')
const settingsOpen = ref(false)
const settingsSub = ref<'services' | 'websites' | 'custom'>('services')
const pinned = ref(props.initialBootstrap?.pinned ?? false)
const serviceEditorOpen = ref(false)
const editorTarget = ref('')
const openSelect = ref<'src' | 'tgt' | 'srv' | null>(null)
const copied = ref(false)
const initCopied = ref(false)
const websiteSyncNotice = ref('')
const websiteStatus = ref<{ providerId: string; phase: string; message: string } | null>(null)
const websitePane = ref<HTMLElement | null>(null)
const sourceLanguage = ref<TranslationSourceLanguage>(props.initialBootstrap?.languageDefaults.sourceLanguage ?? 'auto')
const targetLanguage = ref<TranslationLanguageCode>(props.initialBootstrap?.languageDefaults.targetLanguage ?? 'zh-CN')
const state = reactive(createTranslation2ViewState(props.initialBootstrap?.open ?? { generation: 0, sourceText: null }))

let removeOpened: (() => void) | undefined
let removeWebsiteState: (() => void) | undefined
let tabRevision = 0
let tabSelectionPending = false
let websiteResizeObserver: ResizeObserver | undefined

const workspace = computed(() => bootstrap.value?.settings)
const tabs = computed(() => (bootstrap.value ? buildTranslation2Tabs(bootstrap.value.settings, bootstrap.value.websites) : []))
const serviceGroups = computed(() => (bootstrap.value ? buildTranslation2ServiceGroups(bootstrap.value.settings, bootstrap.value.aiProviders, bootstrap.value.machineConfigured) : []))
const busy = computed(() => state.request !== null)
const activeTab = computed(() => workspace.value?.activeTab ?? { kind: 'webtools' as const })
const activeTabId = computed(() => (activeTab.value.kind === 'webtools' ? 'webtools' : activeTab.value.providerId))
const activeWebsiteName = computed(() => tabs.value.find(tab => tab.id === activeTabId.value)?.label ?? '网站')
const canTranslate = computed(() => state.sourceText.trim().length > 0 && state.sourceText.length <= 20_000 && !busy.value)
const languages = TRANSLATION_LANGUAGES.map(item => ({ value: item.code, label: item.label }))
const sourceLangLabel = computed(() => (sourceLanguage.value === 'auto' ? '自动识别' : languages.find(l => l.value === sourceLanguage.value)?.label ?? sourceLanguage.value))
const targetLangLabel = computed(() => languages.find(l => l.value === targetLanguage.value)?.label ?? targetLanguage.value)
const providerCards = computed(() => buildTranslation2ProviderCards(bootstrap.value, serviceGroups.value))

const {
  draggingWebsiteId,
  dropTargetWebsiteId,
  dropAfterWebsite,
  orderedWebsites,
  visibleWebsiteCount,
  selectedServiceValue,
  selectedCatalogService,
  applyWorkspace,
  updateWorkspace,
  selectService,
  toggleWebsite,
  startWebsiteDrag,
  dragOverWebsite,
  dropWebsite,
  endWebsiteDrag,
  reorderWebsite,
  moveWebsiteByKeyboard,
  handleProviderTabKeydown,
  restoreDefaults,
} = useTranslationWorkspace({
  bootstrap,
  workspace,
  activeTab,
  state,
  selectTab,
  scheduleAutoTranslate: reuseCompleted => scheduleAutoTranslate(reuseCompleted),
})

const activeProviderItem = computed(() => serviceGroups.value.flatMap(group => group.items).find(item => item.id === selectedServiceValue.value) ?? null)
const activeProviderLabel = computed(() => activeProviderItem.value?.label ?? '未选择服务')

const {
  clearAutoTranslateTimer,
  cancelPendingTranslation,
  scheduleAutoTranslate,
  translate,
  cancel,
  sourceChanged,
  pickSourceLanguage,
  pickTargetLanguage,
  swapLanguages,
  pasteFromClipboard,
  clearSourceText,
  copyResult,
} = useTranslationRequest({
  state,
  sourceLanguage,
  targetLanguage,
  selectedServiceValue,
  activeTab,
  canTranslate,
  copied,
  openSelect,
})

const {
  importPanelOpen,
  importFile,
  importedDefinition,
  importedFileName,
  importedName,
  importedSecret,
  importedSecretVisible,
  importedTested,
  importedBusy,
  importedMessage,
  importedIsError,
  editingServiceId,
  editingName,
  editingSecret,
  editingSecretVisible,
  importedServices,
  definitionSummary,
  chooseDefinition,
  importedSecretEdited,
  testImportedDraft,
  saveImported,
  testImported,
  toggleImported,
  beginEditImported,
  saveImportedEdit,
  deleteImported,
} = useImportedTranslationServices({
  bootstrap,
  workspace,
  applyWorkspace,
  scheduleAutoTranslate,
  serviceSaved,
})

function replaceState(next: ReturnType<typeof createTranslation2ViewState>): void {
  Object.assign(state, next)
}

function publishWebsiteBounds(): void {
  if (serviceEditorOpen.value || settingsOpen.value) {
    if (activeTab.value.kind === 'website') void window.translation2.setWebsiteBounds({ x: 0, y: 0, width: 1, height: 1 })
    return
  }
  const element = websitePane.value
  if (!element || activeTab.value.kind !== 'website') return
  const rect = element.getBoundingClientRect()
  void window.translation2.setWebsiteBounds({
    x: Math.max(0, Math.round(rect.x)),
    y: Math.max(0, Math.round(rect.y)),
    width: Math.max(1, Math.round(rect.width)),
    height: Math.max(1, Math.round(rect.height)),
  })
}

async function selectTab(tab: Translation2TabSelection, force = false): Promise<void> {
  openSelect.value = null
  if (settingsOpen.value) {
    settingsOpen.value = false
  }
  const nextId = tab.kind === 'webtools' ? 'webtools' : tab.providerId
  if (!workspace.value || (!force && activeTabId.value === nextId && !tabSelectionPending)) {
    await nextTick()
    publishWebsiteBounds()
    return
  }
  cancelPendingTranslation()
  const revision = ++tabRevision
  tabSelectionPending = true
  const requestedSourceText = state.sourceText
  const result = await window.translation2.selectTab({
    tab: { ...tab },
    sourceText: state.sourceText,
    sourceLanguage: sourceLanguage.value,
    targetLanguage: targetLanguage.value,
    openGeneration: state.openGeneration,
  })
  if (revision !== tabRevision) return
  tabSelectionPending = false
  if (!result.ok) {
    state.error = result.error.message
    return
  }
  applyWorkspace(result.data.settings)
  websiteSyncNotice.value = result.data.sourceSynchronized ? '' : '网站中的最新原文无法读取，已保留 WebTools 上次记录的原文。'
  if (state.sourceText === requestedSourceText && result.data.sourceText !== state.sourceText) {
    state.sourceText = result.data.sourceText
    state.contentGeneration += 1
  }
  await nextTick()
  if (websitePane.value) websiteResizeObserver?.observe(websitePane.value)
  publishWebsiteBounds()
  if (tab.kind === 'webtools') scheduleAutoTranslate(true)
}

function pickEngineFromMenu(item: { id: string; configured: boolean }): void {
  openSelect.value = null
  if (!item.configured) {
    const target = item.id.startsWith('ai:') ? item.id.slice(3) : 'deepl'
    settingsOpen.value = true
    settingsSub.value = 'services'
    editService(target)
    return
  }
  void selectService(item.id)
}

async function copyInitError(): Promise<void> {
  await navigator.clipboard.writeText(`TRANSLATION2_BOOTSTRAP_FAILED: ${fatalError.value || 'Translation 2.0 暂不可用。'}`)
  initCopied.value = true
  window.setTimeout(() => { initCopied.value = false }, 1400)
}

function closeWindow(): void { void window.translation2.close() }
async function togglePinned(): Promise<void> {
  const result = await window.translation2.setPinned(!pinned.value)
  if (result.ok) pinned.value = result.data.pinned
  else state.error = result.error.message
}
async function minimizeWindow(): Promise<void> {
  const result = await window.translation2.minimize()
  if (!result.ok) state.error = result.error.message
}

function toggleSettings(): void {
  openSelect.value = null
  settingsOpen.value = !settingsOpen.value
  void nextTick().then(publishWebsiteBounds)
}

function editService(target = ''): void {
  editorTarget.value = target
  serviceEditorOpen.value = true
  if (activeTab.value.kind === 'website') void window.translation2.setWebsiteBounds({ x: 0, y: 0, width: 1, height: 1 })
}

async function serviceSaved(provider: AIProviderId | null): Promise<void> {
  if (provider) await selectService(`ai:${provider}`)
  const result = await window.translation2.bootstrap()
  if (result.ok) bootstrap.value = result.data
  else state.error = result.error.message
  if (!provider) scheduleAutoTranslate()
}

async function closeServiceEditor(): Promise<void> {
  serviceEditorOpen.value = false
  await nextTick()
  publishWebsiteBounds()
}

async function loadBootstrap(): Promise<void> {
  loadingBootstrap.value = true
  fatalError.value = ''
  const result = await window.translation2.bootstrap()
  loadingBootstrap.value = false
  if (!result.ok) {
    fatalError.value = result.error.message
    return
  }
  bootstrap.value = result.data
  applyTheme(result.data.theme, result.data.palette ?? 'minimal')
  pinned.value = result.data.pinned
  sourceLanguage.value = result.data.languageDefaults.sourceLanguage
  targetLanguage.value = result.data.languageDefaults.targetLanguage
  replaceState(createTranslation2ViewState(result.data.open))
  if (result.data.settings.activeTab.kind === 'website') {
    const tab = result.data.settings.activeTab
    await nextTick()
    const selected = await window.translation2.selectTab({
      tab,
      sourceText: state.sourceText,
      sourceLanguage: sourceLanguage.value,
      targetLanguage: targetLanguage.value,
      openGeneration: state.openGeneration,
    })
    if (!selected.ok) {
      state.error = selected.error.message
      return
    }
    applyWorkspace(selected.data.settings)
    state.sourceText = selected.data.sourceText
    websiteSyncNotice.value = selected.data.sourceSynchronized ? '' : '网站中的最新原文无法读取，已保留 WebTools 上次记录的原文。'
    publishWebsiteBounds()
  } else {
    scheduleAutoTranslate()
  }
}

function onGlobalPointerDown(): void {
  openSelect.value = null
}

function onGlobalKeydown(event: KeyboardEvent): void {
  if (event.key === 'Escape' && openSelect.value) {
    openSelect.value = null
  }
}

onMounted(() => {
  window.addEventListener?.('pointerdown', onGlobalPointerDown)
  window.addEventListener?.('keydown', onGlobalKeydown)
  removeWebsiteState = window.translation2.onWebsiteState?.(value => { websiteStatus.value = value })
  websiteResizeObserver = new ResizeObserver(publishWebsiteBounds)
  if (websitePane.value) websiteResizeObserver.observe(websitePane.value)
  removeOpened = window.translation2.onOpened(open => {
    const previous = state.request
    const next = applyTranslation2Open(state, open)
    if (next === state) return
    if (previous) void window.translation2.cancel(previous.id)
    replaceState(next)
    if (activeTab.value.kind === 'website') void selectTab(activeTab.value, true)
    else scheduleAutoTranslate()
  })
  if (!bootstrap.value) void loadBootstrap()
  else if (bootstrap.value.settings.activeTab.kind === 'website') void selectTab(bootstrap.value.settings.activeTab, true)
  else scheduleAutoTranslate()
})

watch(websitePane, (next, previous) => {
  if (previous) websiteResizeObserver?.unobserve(previous)
  if (next) websiteResizeObserver?.observe(next)
})

onBeforeUnmount(() => {
  window.removeEventListener?.('pointerdown', onGlobalPointerDown)
  window.removeEventListener?.('keydown', onGlobalKeydown)
  ++tabRevision
  clearAutoTranslateTimer()
  removeWebsiteState?.()
  removeOpened?.()
  websiteResizeObserver?.disconnect()
  if (state.request) void window.translation2.cancel(state.request.id)
})
</script>

<template>
  <div class="tr-window">
    <!-- 44px 单层极简胶囊标题栏 -->
    <header class="tr-titlebar" :class="{ 'is-degraded': !bootstrap && !loadingBootstrap }">
      <div class="tr-brand-dot" title="WebTools 翻译 2.0">
        <img class="brand-logo-dark" :src="logoDark" alt="" />
        <img class="brand-logo-light" :src="logoLight" alt="" />
      </div>

      <nav class="tr-tabs-scroll" role="tablist" aria-label="翻译提供方" aria-orientation="horizontal">
        <button
          v-for="tab in tabs"
          :key="tab.id"
          type="button"
          role="tab"
          class="tr-tab provider-tab"
          :class="{
            'is-active': !settingsOpen && tab.id === activeTabId,
            active: !settingsOpen && tab.id === activeTabId,
            'is-website': tab.kind === 'website',
            dragging: tab.kind === 'website' && draggingWebsiteId === tab.id,
            'drop-target': tab.kind === 'website' && dropTargetWebsiteId === tab.id,
            'drop-after': tab.kind === 'website' && dropTargetWebsiteId === tab.id && dropAfterWebsite,
          }"
          :aria-label="tab.kind === 'website' ? `${tab.label}，可拖动排序` : tab.label"
          :aria-selected="!settingsOpen && tab.id === activeTabId"
          :tabindex="tab.id === activeTabId ? 0 : -1"
          aria-controls="translation-provider-panel"
          :draggable="tab.kind === 'website'"
          @click="selectTab(tab.kind === 'webtools' ? { kind: 'webtools' } : { kind: 'website', providerId: tab.id as Translation2WebsiteProviderId })"
          @keydown="handleProviderTabKeydown($event, tab)"
          @dragstart="tab.kind === 'website' && startWebsiteDrag($event, tab.id as Translation2WebsiteProviderId)"
          @dragover="tab.kind === 'website' && dragOverWebsite($event, tab.id as Translation2WebsiteProviderId)"
          @drop="tab.kind === 'website' && dropWebsite($event, tab.id as Translation2WebsiteProviderId, true)"
          @dragend="endWebsiteDrag"
        >
          <span>{{ tab.label }}</span>
        </button>
      </nav>

      <div class="tr-title-actions">
        <button
          type="button"
          class="tr-set-pill"
          :class="{ 'is-active': settingsOpen }"
          aria-label="翻译服务设置"
          :disabled="!bootstrap"
          @click="toggleSettings"
        >
          <Settings2 :size="14" />
          <span>{{ settingsOpen ? '返回翻译' : '设置' }}</span>
        </button>
        <button
          type="button"
          class="tr-win-btn"
          :class="{ 'is-active-ctrl': pinned }"
          :aria-label="pinned ? '取消置顶' : '置顶翻译窗口'"
          :aria-pressed="pinned"
          :title="pinned ? '取消置顶' : '置顶窗口'"
          @click="togglePinned"
        >
          <Pin :size="15" />
        </button>
        <button type="button" class="tr-win-btn" aria-label="最小化翻译窗口" title="最小化" @click="minimizeWindow">
          <Minus :size="15" />
        </button>
        <button type="button" class="tr-win-btn is-close" aria-label="关闭翻译" title="关闭" @click="closeWindow">
          <X :size="15" />
        </button>
      </div>
    </header>

    <div class="tr-body">
      <!-- 视图 A / B：双栏翻译或网站容器 -->
      <template v-if="bootstrap && !settingsOpen">
        <section
          v-if="activeTab.kind === 'webtools'"
          id="translation-provider-panel"
          class="tr-translate-wrap"
          role="tabpanel"
          tabindex="0"
          aria-label="WebTools 翻译"
        >
          <div v-if="websiteSyncNotice" class="tr-notice-bar" role="status">
            <span>{{ websiteSyncNotice }}</span>
            <button type="button" class="wt-btn-ghost" @click="websiteSyncNotice = ''">关闭</button>
          </div>

          <div class="tr-dual-shell">
            <button
              type="button"
              class="tr-mid-swap"
              :disabled="sourceLanguage === 'auto'"
              :title="sourceLanguage === 'auto' ? '自动识别不支持互换；选定具体源语言后可一键互换' : '交换语言'"
              aria-label="交换语言"
              @click="swapLanguages"
            >
              <ArrowLeftRight :size="14" />
            </button>

            <!-- 左栏：原文卡片 -->
            <div class="tr-pane-card is-src">
              <div class="tr-pane-head is-src">
                <div class="wt-select is-borderless" :class="{ 'is-open': openSelect === 'src' }" @pointerdown.stop>
                  <button
                    type="button"
                    class="wt-select-trigger"
                    aria-label="原文语言"
                    @click="openSelect = openSelect === 'src' ? null : 'src'"
                  >
                    <span class="truncate">{{ sourceLangLabel }}</span>
                    <ChevronDown :size="13" class="wt-select-chevron" />
                  </button>
                  <div v-if="openSelect === 'src'" class="wt-select-menu" role="listbox">
                    <button
                      type="button"
                      class="wt-select-opt"
                      :class="{ 'is-selected': sourceLanguage === 'auto' }"
                      @click="pickSourceLanguage('auto')"
                    >
                      <span>自动识别</span>
                      <span>{{ sourceLanguage === 'auto' ? '✓' : '' }}</span>
                    </button>
                    <button
                      v-for="lang in languages"
                      :key="lang.value"
                      type="button"
                      class="wt-select-opt"
                      :class="{ 'is-selected': sourceLanguage === lang.value }"
                      @click="pickSourceLanguage(lang.value)"
                    >
                      <span>{{ lang.label }}</span>
                      <span>{{ sourceLanguage === lang.value ? '✓' : '' }}</span>
                    </button>
                  </div>
                </div>
                <div class="head-mini-actions">
                  <button type="button" class="wt-btn-ghost" @click="pasteFromClipboard">
                    <ClipboardPaste :size="13" />粘贴
                  </button>
                  <button type="button" class="wt-btn-ghost" :disabled="!state.sourceText" @click="clearSourceText">清空</button>
                </div>
              </div>

              <div class="tr-pane-content">
                <textarea
                  v-model="state.sourceText"
                  class="tr-textarea"
                  maxlength="20000"
                  placeholder="输入、粘贴或从桌面选中文字直接带入翻译…"
                  @input="sourceChanged"
                  @keydown.ctrl.enter.prevent="translate()"
                />
                <div class="tr-corner-meta">
                  <span class="wt-mono tr-char-count">{{ state.sourceText.length }} / 20,000</span>
                  <button type="button" class="wt-btn-pri is-sm" :disabled="!canTranslate" @click="translate()">
                    {{ busy ? '正在翻译…' : '翻译 Ctrl+↵' }}
                  </button>
                </div>
              </div>
            </div>

            <!-- 右栏：译文卡片 -->
            <div class="tr-pane-card">
              <div class="tr-pane-head is-tgt">
                <div class="wt-select is-borderless" :class="{ 'is-open': openSelect === 'tgt' }" @pointerdown.stop>
                  <button
                    type="button"
                    class="wt-select-trigger"
                    aria-label="译文语言"
                    @click="openSelect = openSelect === 'tgt' ? null : 'tgt'"
                  >
                    <span class="truncate">{{ targetLangLabel }}</span>
                    <ChevronDown :size="13" class="wt-select-chevron" />
                  </button>
                  <div v-if="openSelect === 'tgt'" class="wt-select-menu" role="listbox">
                    <button
                      v-for="lang in languages"
                      :key="lang.value"
                      type="button"
                      class="wt-select-opt"
                      :class="{ 'is-selected': targetLanguage === lang.value }"
                      @click="pickTargetLanguage(lang.value)"
                    >
                      <span>{{ lang.label }}</span>
                      <span>{{ targetLanguage === lang.value ? '✓' : '' }}</span>
                    </button>
                  </div>
                </div>

                <div class="head-mini-actions">
                  <button
                    type="button"
                    class="wt-btn-ghost tr-narrow-swap"
                    :disabled="sourceLanguage === 'auto'"
                    aria-label="交换语言"
                    @click="swapLanguages"
                  >
                    <ArrowLeftRight :size="13" />
                  </button>
                  <div class="wt-select" :class="{ 'is-open': openSelect === 'srv' }" @pointerdown.stop>
                    <button
                      type="button"
                      class="wt-select-trigger is-pill"
                      aria-label="翻译服务"
                      @click="openSelect = openSelect === 'srv' ? null : 'srv'"
                    >
                      <span class="status-dot" :class="{ 'is-ready': activeProviderItem?.configured }" />
                      <span class="truncate" style="max-width: 132px">{{ activeProviderLabel }}</span>
                      <ChevronDown :size="13" class="wt-select-chevron" />
                    </button>
                    <div v-if="openSelect === 'srv'" class="wt-select-menu is-right" role="listbox">
                      <template v-for="group in serviceGroups" :key="group.kind">
                        <div class="wt-select-group-lbl">{{ group.label }}</div>
                        <button
                          v-for="item in group.items"
                          :key="item.id"
                          type="button"
                          class="wt-select-opt"
                          :class="{ 'is-selected': selectedServiceValue === item.id, 'is-unconfigured': !item.configured }"
                          @click="pickEngineFromMenu(item)"
                        >
                          <span class="truncate">{{ item.label }}{{ item.configured ? '' : '（去配置）' }}</span>
                          <span>{{ selectedServiceValue === item.id ? '✓' : (!item.configured ? '→' : '') }}</span>
                        </button>
                      </template>
                    </div>
                  </div>
                </div>
              </div>

              <div class="tr-pane-content" aria-live="polite">
                <div v-if="state.error" class="tr-err-box" role="alert">
                  <div class="tr-err-head">
                    <span class="tr-err-title"><AlertTriangle :size="14" />翻译请求失败</span>
                  </div>
                  <div class="tr-err-desc">{{ state.error }}</div>
                  <div class="tr-err-actions">
                    <button type="button" class="wt-btn-pri is-sm" :disabled="!canTranslate" @click="translate()">
                      <RotateCcw :size="13" />重试翻译
                    </button>
                    <button
                      type="button"
                      class="wt-btn-sec is-sm"
                      @click.stop="openSelect = 'srv'"
                    >
                      <ArrowLeftRight :size="13" />切换引擎
                    </button>
                    <button
                      type="button"
                      class="wt-btn-ghost"
                      @click="settingsOpen = true; settingsSub = 'services'; editService(selectedCatalogService.startsWith('ai:') ? selectedCatalogService.slice(3) : 'deepl')"
                    >
                      <Settings2 :size="13" />检查配置
                    </button>
                  </div>
                </div>

                <div class="tr-result-body" :class="{ 'is-empty': !state.result }">
                  {{ state.result || (busy ? '正在获取译文…' : '译文会显示在这里') }}
                </div>

                <div class="tr-corner-meta">
                  <span class="tr-status-note">
                    {{ busy ? '正在翻译…' : state.result ? `${activeProviderLabel} · 已完成` : `${activeProviderLabel} · 停止输入自动翻译` }}
                  </span>
                  <div class="head-mini-actions">
                    <button v-if="busy" type="button" class="wt-btn-sec is-sm" @click="cancel">停止</button>
                    <button v-if="state.result" type="button" class="wt-btn-sec is-sm" @click="copyResult">
                      <Check v-if="copied" :size="13" />
                      <Copy v-else :size="13" />
                      {{ copied ? '已复制' : '复制' }}
                    </button>
                  </div>
                </div>
              </div>
            </div>
          </div>
        </section>

        <!-- 视图 B：网站翻译挂载区 -->
        <section
          v-else
          id="translation-provider-panel"
          ref="websitePane"
          class="tr-web-pane"
          role="tabpanel"
          tabindex="0"
          :aria-label="`${activeWebsiteName}翻译内容`"
        >
          <div v-if="websiteStatus?.providerId === activeTabId && websiteStatus.phase === 'error'" class="tr-web-canvas is-err" role="alert">
            <div class="web-err-badge"><AlertTriangle :size="20" /></div>
            <div class="web-err-title">当前网站暂时无法连接</div>
            <p class="web-err-desc">{{ websiteStatus.message }}</p>
            <div class="head-mini-actions">
              <button type="button" class="wt-btn-pri" @click="selectTab(activeTab, true)"><RotateCcw :size="14" />重新载入</button>
              <button type="button" class="wt-btn-sec" @click="selectTab({ kind: 'webtools' })">切回 WebTools</button>
            </div>
          </div>
          <div v-else class="tr-web-canvas">
            <span class="web-loading-txt">正在载入 {{ activeWebsiteName }}…</span>
          </div>
        </section>
      </template>

      <!-- 视图 C：整页式「翻译设置」工作台 -->
      <section v-else-if="bootstrap && settingsOpen" class="ts-layout" aria-label="翻译设置">
        <aside class="ts-sidebar">
          <div>
            <div class="ts-nav-caption">翻译设置</div>
            <nav class="ts-nav-list" aria-label="翻译设置分类">
              <button type="button" class="ts-nav-item" :class="{ 'is-active': settingsSub === 'services' }" @click="settingsSub = 'services'">
                <Sparkles :size="15" /><span>翻译服务</span>
              </button>
              <button type="button" class="ts-nav-item" :class="{ 'is-active': settingsSub === 'websites' }" @click="settingsSub = 'websites'">
                <Globe :size="15" /><span>网页标签</span>
              </button>
              <button type="button" class="ts-nav-item" :class="{ 'is-active': settingsSub === 'custom' }" @click="settingsSub = 'custom'">
                <Plug :size="15" /><span>自定义接口</span>
              </button>
            </nav>
          </div>
          <div class="ts-side-foot">
            <button type="button" class="ts-nav-item is-muted" @click="restoreDefaults">
              <RotateCcw :size="14" /><span>恢复默认</span>
            </button>
            <button type="button" class="ts-nav-item is-back" @click="toggleSettings">
              <ArrowLeft :size="14" /><span>返回翻译</span>
            </button>
          </div>
        </aside>

        <div class="ts-main">
          <!-- 子页 1：翻译服务（2 列克制卡片矩阵） -->
          <div v-if="settingsSub === 'services'" class="ts-page-stack">
            <div class="ts-head">
              <div>
                <h1 class="ts-h1">翻译服务</h1>
                <p class="ts-sub">管理本窗口默认引擎与机器翻译凭据；AI 凭据与「设置 → AI 模型」互通</p>
              </div>
              <button type="button" class="wt-btn-sec" @click="editService('deepl')">＋ 新增 DeepL 实例</button>
            </div>

            <div class="ts-summary-card">
              <div class="summary-left">
                <span class="status-dot" :class="{ 'is-ready': activeProviderItem?.configured }" />
                <div>
                  <div class="summary-title">当前默认：{{ activeProviderLabel }}</div>
                  <div class="summary-sub">支持停止输入 0.5 秒后自动翻译；点击下方卡片可切换或配置密钥</div>
                </div>
              </div>
            </div>

            <div class="srv-grid">
              <div
                v-for="card in providerCards"
                :key="card.id"
                class="srv-card"
                :class="{ 'is-default': selectedServiceValue === card.id }"
              >
                <div class="srv-card-top">
                  <div class="srv-card-id">
                    <div class="srv-icon">{{ card.badge }}</div>
                    <div class="srv-meta">
                      <strong>{{ card.name }}</strong>
                      <small>{{ card.model }}</small>
                    </div>
                  </div>
                  <span class="pill-tag" :class="card.configured ? 'is-ok' : 'is-pending'">
                    {{ selectedServiceValue === card.id ? '当前默认' : (card.configured ? '已配置' : '待配置') }}
                  </span>
                </div>
                <div class="srv-card-note">{{ card.note }}</div>
                <div class="srv-card-foot">
                  <button
                    v-if="card.configured"
                    type="button"
                    class="wt-btn-sec is-sm"
                    :disabled="selectedServiceValue === card.id"
                    @click="selectService(card.id)"
                  >
                    {{ selectedServiceValue === card.id ? '使用中' : '设为默认' }}
                  </button>
                  <span v-else class="srv-need-hint">需要先填凭据</span>
                  <button
                    v-if="card.editTarget"
                    type="button"
                    class="wt-btn-ghost"
                    @click="editService(card.editTarget)"
                  >
                    {{ card.configured ? '编辑配置' : '配置 →' }}
                  </button>
                </div>
              </div>
            </div>
          </div>

          <!-- 子页 2：网页标签 -->
          <div v-else-if="settingsSub === 'websites'" class="ts-page-stack">
            <div class="ts-head">
              <div>
                <h1 class="ts-h1">网页标签</h1>
                <p class="ts-sub">拖动列表或按 Ctrl+Shift+←/→ 调整顺序；开启的网页将作为独立标签驻留顶栏</p>
              </div>
              <span class="pill-tag is-soft">已显示 {{ visibleWebsiteCount }} / {{ orderedWebsites.length }}</span>
            </div>

            <div class="pd-panel">
              <div
                v-for="provider in orderedWebsites"
                :key="provider.id"
                class="site-row website-setting"
                :class="{
                  dragging: draggingWebsiteId === provider.id,
                  'drop-target': dropTargetWebsiteId === provider.id,
                  'drop-after': dropTargetWebsiteId === provider.id && dropAfterWebsite,
                }"
                role="group"
                tabindex="0"
                :aria-label="`${provider.name}翻译服务，可拖动或使用 Ctrl+Shift+左右调整顺序`"
                draggable="true"
                @keydown="moveWebsiteByKeyboard($event, provider.id, false)"
                @dragstart="startWebsiteDrag($event, provider.id)"
                @dragover="dragOverWebsite($event, provider.id)"
                @drop="dropWebsite($event, provider.id, false)"
                @dragend="endWebsiteDrag"
              >
                <div class="site-row-left">
                  <GripVertical :size="15" class="site-grip" aria-hidden="true" />
                  <span class="site-name">{{ provider.name }}</span>
                </div>
                <label class="visibility-switch">
                  <input
                    type="checkbox"
                    role="switch"
                    :checked="workspace?.visibleWebsiteIds.includes(provider.id) ?? false"
                    :aria-label="`${provider.name}翻译标签`"
                    @change="toggleWebsite(provider.id, ($event.target as HTMLInputElement).checked)"
                  />
                  <span class="visibility-switch-track" aria-hidden="true" />
                </label>
              </div>
            </div>
          </div>

          <!-- 子页 3：自定义接口 -->
          <div v-else class="ts-page-stack">
            <div class="ts-head">
              <div>
                <h1 class="ts-h1">自定义接口</h1>
                <p class="ts-sub">导入基于 JSON Schema v1 的纯数据接口映射（仅支持 HTTPS 或本机地址，凭据加密保存）</p>
              </div>
              <button type="button" class="wt-btn-pri" :disabled="importedBusy" @click="importPanelOpen = !importPanelOpen; if (!definitionSummary && importPanelOpen) importFile?.click()">
                <FileUp :size="14" />导入 JSON 定义
              </button>
              <input ref="importFile" class="visually-hidden" type="file" accept="application/json,.json" :disabled="importedBusy" @change="chooseDefinition" />
            </div>

            <div v-if="importPanelOpen || definitionSummary" class="api-card is-highlight">
              <div class="api-card-head">
                <div>
                  <strong>{{ definitionSummary ? (definitionSummary.name || importedFileName) : '选择接口定义文件（最大 64 KiB）' }}</strong>
                  <div class="api-endpoint wt-mono">{{ definitionSummary ? definitionSummary.endpoint : '支持 POST JSON · 认证独立填写' }}</div>
                </div>
                <button type="button" class="wt-btn-sec is-sm" :disabled="importedBusy" @click="importFile?.click()">选择文件…</button>
              </div>
              <template v-if="definitionSummary">
                <div class="import-grid">
                  <div class="wt-field">
                    <label class="wt-field-label">显示名称</label>
                    <input v-model="importedName" class="wt-field-input" maxlength="80" placeholder="例如 DeepL 1" :disabled="importedBusy" />
                  </div>
                  <div class="wt-field">
                    <label class="wt-field-label">API 凭据（{{ definitionSummary.auth || '可选' }}）</label>
                    <div class="secret-row">
                      <input
                        v-model="importedSecret"
                        class="wt-field-input"
                        maxlength="4096"
                        :type="importedSecretVisible ? 'text' : 'password'"
                        autocomplete="new-password"
                        placeholder="无认证可留空"
                        :disabled="importedBusy"
                        @input="importedSecretEdited()"
                      />
                      <button type="button" class="wt-btn-sec is-icon" :aria-label="importedSecretVisible ? '隐藏凭据' : '显示凭据'" @click="importedSecretVisible = !importedSecretVisible">
                        <EyeOff v-if="importedSecretVisible" :size="14" />
                        <Eye v-else :size="14" />
                      </button>
                    </div>
                  </div>
                </div>
                <div class="api-card-foot">
                  <button type="button" class="wt-btn-ghost" @click="importPanelOpen = false; importedDefinition = null">取消</button>
                  <div class="head-mini-actions">
                    <button type="button" class="wt-btn-sec is-sm" :disabled="importedBusy" @click="testImportedDraft"><Play :size="13" />测试</button>
                    <button type="button" class="wt-btn-pri is-sm" :disabled="importedBusy || !importedTested" @click="saveImported">保存并选中</button>
                  </div>
                </div>
              </template>
            </div>

            <div v-if="importedMessage" :class="importedIsError ? 'tr-err-box' : 'info-box'" role="status">
              {{ importedMessage }}
            </div>

            <div v-if="importedServices.length === 0" class="info-box">尚未导入自定义机器翻译接口。</div>

            <div v-for="service in importedServices" :key="service.id" class="api-card">
              <template v-if="editingServiceId === service.id">
                <div class="import-grid">
                  <div class="wt-field">
                    <label class="wt-field-label">服务名称</label>
                    <input v-model="editingName" class="wt-field-input" maxlength="80" aria-label="服务名称" />
                  </div>
                  <div class="wt-field">
                    <label class="wt-field-label">新凭据（留空则不更改）</label>
                    <div class="secret-row">
                      <input
                        v-model="editingSecret"
                        class="wt-field-input"
                        maxlength="4096"
                        :type="editingSecretVisible ? 'text' : 'password'"
                        autocomplete="new-password"
                        placeholder="留空不修改"
                      />
                      <button type="button" class="wt-btn-sec is-icon" :aria-label="editingSecretVisible ? '隐藏凭据' : '显示凭据'" @click="editingSecretVisible = !editingSecretVisible">
                        <EyeOff v-if="editingSecretVisible" :size="14" />
                        <Eye v-else :size="14" />
                      </button>
                    </div>
                  </div>
                </div>
                <div class="api-card-foot">
                  <button type="button" class="wt-btn-ghost" @click="editingServiceId = ''">取消</button>
                  <button type="button" class="wt-btn-pri is-sm" :disabled="importedBusy" @click="saveImportedEdit">保存</button>
                </div>
              </template>
              <template v-else>
                <div class="api-card-head">
                  <div>
                    <strong>{{ service.name }}</strong>
                    <div class="api-sub">
                      {{ service.testStatus === 'passed' ? '连接测试通过' : service.testStatus === 'failed' ? '连接测试失败' : '尚未测试' }}
                    </div>
                  </div>
                  <span class="pill-tag" :class="bootstrap.machineConfigured[service.id] ? 'is-ok' : 'is-pending'">
                    {{ selectedServiceValue === `machine:${service.id}` ? '当前默认' : bootstrap.machineConfigured[service.id] ? (service.enabled ? '已显示' : '已隐藏') : '缺少凭据' }}
                  </span>
                </div>
                <div class="api-card-foot">
                  <div class="head-mini-actions">
                    <button type="button" class="wt-btn-sec is-sm" @click="testImported(service.id)"><Play :size="13" />测试</button>
                    <button type="button" class="wt-btn-sec is-sm" :disabled="selectedServiceValue === `machine:${service.id}`" @click="selectService(`machine:${service.id}`)">设为默认</button>
                    <button type="button" class="wt-btn-ghost" @click="toggleImported(service.id, !service.enabled)">{{ service.enabled ? '隐藏' : '显示' }}</button>
                  </div>
                  <div class="head-mini-actions">
                    <button type="button" class="wt-btn-ghost" @click="beginEditImported(service.id, service.name)"><Pencil :size="13" />编辑</button>
                    <button type="button" class="wt-btn-danger" @click="deleteImported(service.id)"><Trash2 :size="13" />删除</button>
                  </div>
                </div>
              </template>
            </div>
          </div>
        </div>
      </section>

      <!-- 视图 D：窗口初始化失败或加载中 -->
      <main v-else class="tr-init-err-wrap" :role="fatalError ? 'alert' : 'status'">
        <div v-if="loadingBootstrap" class="init-loading">正在载入 Translation 2.0…</div>
        <div v-else class="tr-init-err-card">
          <div class="web-err-badge"><AlertTriangle :size="22" /></div>
          <div class="init-err-title">Translation 2.0 窗口初始化失败</div>
          <span class="tr-fail-code">TRANSLATION2_BOOTSTRAP_FAILED</span>
          <p class="init-err-desc">{{ fatalError || '无法从 Electron Host 载入初始翻译设置与凭据状态；你的配置与标签顺序未被改动。' }}</p>
          <div class="head-mini-actions">
            <button type="button" class="wt-btn-pri" @click="loadBootstrap()"><RotateCcw :size="14" />重试初始化</button>
            <button type="button" class="wt-btn-sec" @click="copyInitError()">
              <Check v-if="initCopied" :size="14" />
              <Copy v-else :size="14" />
              {{ initCopied ? '已复制诊断' : '复制诊断详情' }}
            </button>
          </div>
        </div>
      </main>
    </div>

    <TranslationServiceEditor
      v-if="serviceEditorOpen && bootstrap"
      :selected-service="selectedCatalogService"
      :initial-target="editorTarget"
      :providers="bootstrap.aiProviders"
      :machine-services="workspace?.machineServices ?? []"
      @saved="serviceSaved"
      @close="closeServiceEditor"
    />
  </div>
</template>

<style scoped>
:global(*) {
  box-sizing: border-box;
}
:global(html),
:global(body),
:global(#app) {
  width: 100%;
  height: 100%;
  margin: 0;
  overflow: hidden;
}
:global(body) {
  font-family: 'DM Sans', 'Segoe UI Variable', 'Segoe UI', 'PingFang SC', 'Microsoft YaHei UI', sans-serif;
  color: var(--text-primary);
  background: var(--bg-canvas);
}
button,
input,
textarea {
  font: inherit;
  color: inherit;
}
button {
  border: 0;
  background: transparent;
  padding: 0;
  cursor: pointer;
  white-space: nowrap;
  flex-shrink: 0;
}
.truncate {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.wt-mono {
  font-family: var(--wt-mono);
  font-variant-numeric: tabular-nums;
}
.tr-window {
  display: flex;
  flex-direction: column;
  width: 100%;
  height: 100%;
  background: var(--bg-canvas);
  overflow: hidden;
}

/* 44px 单层可拖序标题栏 */
.tr-titlebar {
  height: 44px;
  flex-shrink: 0;
  padding: 0 10px 0 12px;
  background: var(--bg-sidebar);
  border-bottom: 1px solid var(--sidebar-border);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  -webkit-app-region: drag;
  app-region: drag;
  position: relative;
  z-index: 30;
}
.tr-titlebar.is-degraded .tr-tabs-scroll,
.tr-titlebar.is-degraded .tr-set-pill {
  opacity: 0.45;
  pointer-events: none;
}
.tr-brand-dot {
  width: 22px;
  height: 22px;
  border-radius: 999px;
  background: #000000;
  border: 1px solid rgba(255, 255, 255, 0.16);
  display: grid;
  place-items: center;
  overflow: hidden;
  flex-shrink: 0;
}
.tr-brand-dot img {
  width: 100%;
  height: 100%;
  object-fit: contain;
}
.tr-tabs-scroll {
  flex: 1 1 0;
  min-width: 0;
  display: flex;
  align-items: center;
  gap: 3px;
  overflow-x: auto;
  overflow-y: hidden;
  scrollbar-width: none;
}
.tr-tabs-scroll::-webkit-scrollbar {
  display: none;
}
.tr-tab {
  height: 29px;
  padding: 0 12px;
  border-radius: 999px;
  font-size: 12.5px;
  font-weight: 500;
  color: var(--text-secondary);
  background: transparent;
  display: inline-flex;
  align-items: center;
  gap: 5px;
  transition: background-color 120ms ease, color 120ms ease;
  -webkit-app-region: no-drag;
  app-region: no-drag;
}
.tr-tab:hover {
  background: var(--menu-hover);
  color: var(--text-primary);
}
.tr-tab.is-active {
  background: var(--bg-active-nav);
  color: var(--accent-text);
  font-weight: 600;
}
.tr-tab.is-website {
  cursor: grab;
  user-select: none;
}
.tr-tab.is-website:active {
  cursor: grabbing;
}
.tr-tab.dragging {
  opacity: 0.42;
}
.tr-tab.drop-target {
  box-shadow: inset 2.5px 0 0 var(--accent);
  background: var(--accent-soft);
}
.tr-tab.drop-target.drop-after {
  box-shadow: inset -2.5px 0 0 var(--accent);
}
.tr-title-actions {
  display: inline-flex;
  align-items: center;
  gap: 2px;
  flex-shrink: 0;
  -webkit-app-region: no-drag;
  app-region: no-drag;
}
.tr-set-pill {
  height: 28px;
  padding: 0 10px;
  border-radius: 999px;
  font-size: 12px;
  font-weight: 500;
  color: var(--text-secondary);
  display: inline-flex;
  align-items: center;
  gap: 5px;
  transition: background-color 120ms ease, color 120ms ease;
}
.tr-set-pill:hover:not(:disabled) {
  background: var(--menu-hover);
  color: var(--text-primary);
}
.tr-set-pill.is-active {
  background: var(--accent-soft);
  color: var(--accent-text);
  font-weight: 600;
}
.tr-set-pill:disabled {
  opacity: 0.45;
  cursor: default;
}
.tr-win-btn {
  width: 32px;
  height: 28px;
  border-radius: 7px;
  color: var(--text-secondary);
  display: inline-flex;
  align-items: center;
  justify-content: center;
  transition: background-color 120ms ease, color 120ms ease;
}
.tr-win-btn:hover {
  background: var(--menu-hover);
  color: var(--text-primary);
}
.tr-win-btn.is-active-ctrl {
  background: var(--accent-soft);
  color: var(--accent-text);
}
.tr-win-btn.is-close:hover {
  background: #dc2626;
  color: #ffffff;
}

/* 主体容器 */
.tr-body {
  flex: 1;
  min-height: 0;
  min-width: 0;
  position: relative;
  display: flex;
  flex-direction: column;
}
.tr-translate-wrap {
  flex: 1;
  min-height: 0;
  padding: 14px 18px 16px;
  display: flex;
  flex-direction: column;
  gap: 10px;
}
.tr-notice-bar {
  padding: 8px 13px;
  border-radius: var(--r-ctrl);
  background: var(--bg-subcard);
  border: 1px solid var(--card-border);
  font-size: 12px;
  color: var(--text-secondary);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-shrink: 0;
}
.tr-dual-shell {
  flex: 1;
  min-height: 0;
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 12px;
  position: relative;
}
.tr-mid-swap {
  position: absolute;
  left: 50%;
  top: 15px;
  transform: translateX(-50%);
  z-index: 20;
  width: 30px;
  height: 30px;
  border-radius: 999px;
  background: var(--bg-card);
  border: 1px solid var(--input-border);
  color: var(--text-primary);
  box-shadow: 0 4px 12px rgba(0, 0, 0, 0.22);
  display: inline-flex;
  align-items: center;
  justify-content: center;
  transition: border-color 120ms ease, background-color 120ms ease;
}
.tr-mid-swap:hover:not(:disabled) {
  border-color: var(--accent);
  background: var(--bg-hover);
}
.tr-mid-swap:disabled {
  opacity: 0.36;
  cursor: not-allowed;
}
.tr-narrow-swap {
  display: none;
}
.tr-pane-card {
  background: var(--bg-card);
  border: 1px solid var(--card-border);
  border-radius: var(--r-card);
  display: flex;
  flex-direction: column;
  min-height: 0;
  min-width: 0;
  transition: border-color 140ms ease;
}
.tr-pane-card.is-src:focus-within {
  border-color: var(--accent);
}
.tr-pane-head {
  padding: 10px 16px 9px;
  border-bottom: 1px solid var(--divider);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  flex-shrink: 0;
}
.tr-pane-head.is-src {
  padding-right: 22px;
}
.tr-pane-head.is-tgt {
  padding-left: 22px;
}
.head-mini-actions {
  display: flex;
  align-items: center;
  gap: 6px;
  flex-wrap: wrap;
}
.tr-pane-content {
  flex: 1;
  min-height: 0;
  padding: 14px 18px 12px;
  display: flex;
  flex-direction: column;
  gap: 10px;
  position: relative;
}
.tr-textarea {
  flex: 1;
  min-height: 0;
  width: 100%;
  border: 0;
  outline: none;
  resize: none;
  background: transparent;
  color: var(--text-primary);
  font-size: 15.5px;
  line-height: 1.72;
}
.tr-result-body {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  font-size: 15.5px;
  line-height: 1.72;
  color: var(--text-primary);
  white-space: pre-wrap;
  overflow-wrap: anywhere;
  user-select: text;
}
.tr-result-body.is-empty {
  color: var(--text-muted);
}
.tr-corner-meta {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  flex-shrink: 0;
  padding-top: 2px;
}
.tr-char-count,
.tr-status-note {
  font-size: 11.5px;
  color: var(--text-muted);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* 自绘 Popover 下拉控件 */
.wt-select {
  position: relative;
  min-width: 0;
}
.wt-select-trigger {
  height: 29px;
  padding: 0 9px;
  border-radius: 8px;
  background: var(--bg-subcard);
  border: 1px solid var(--input-border);
  color: var(--text-primary);
  font-size: 12.5px;
  font-weight: 500;
  display: inline-flex;
  align-items: center;
  justify-content: space-between;
  gap: 6px;
  max-width: 100%;
}
.wt-select-trigger.is-pill {
  height: 27px;
  padding: 0 9px;
  border-radius: 999px;
  font-size: 12px;
}
.wt-select.is-borderless .wt-select-trigger {
  background: transparent;
  border-color: transparent;
  padding: 0 6px;
  font-size: 13px;
  font-weight: 600;
}
.wt-select.is-borderless .wt-select-trigger:hover,
.wt-select.is-borderless.is-open .wt-select-trigger {
  background: var(--bg-hover);
  border-color: var(--card-border);
}
.wt-select-trigger:hover {
  background: var(--bg-hover);
}
.wt-select.is-open .wt-select-trigger {
  border-color: var(--accent);
  background: var(--bg-hover);
}
.wt-select-chevron {
  color: var(--text-secondary);
  transition: transform 150ms ease;
  flex-shrink: 0;
}
.wt-select.is-open .wt-select-chevron {
  transform: rotate(180deg);
}
.wt-select-menu {
  position: absolute;
  top: calc(100% + 6px);
  left: 0;
  z-index: 80;
  min-width: 176px;
  max-height: 260px;
  overflow-y: auto;
  padding: 5px;
  border-radius: var(--r-card);
  background: var(--bg-card);
  border: 1px solid var(--card-border);
  box-shadow: var(--pop-shadow), 0 0 0 1px var(--divider);
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.wt-select-menu.is-right {
  left: auto;
  right: 0;
  min-width: 224px;
}
.wt-select-group-lbl {
  padding: 6px 9px 3px;
  font-size: 11.5px;
  color: var(--text-muted);
  font-weight: 600;
}
.wt-select-opt {
  width: 100%;
  min-height: 30px;
  padding: 5px 10px;
  border-radius: calc(var(--r-ctrl) - 2px);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  font-size: 12.5px;
  color: var(--text-primary);
  text-align: left;
}
.wt-select-opt:hover {
  background: var(--bg-hover);
}
.wt-select-opt.is-selected {
  background: var(--accent-soft);
  color: var(--accent-text);
  font-weight: 600;
}
.wt-select-opt.is-unconfigured {
  color: var(--link-accent);
}
.status-dot {
  width: 7px;
  height: 7px;
  border-radius: 999px;
  background: var(--text-muted);
  flex-shrink: 0;
}
.status-dot.is-ready {
  background: var(--good);
}

/* 网站容器与降级错误 */
.tr-web-pane {
  flex: 1;
  min-height: 0;
  display: flex;
}
.tr-web-canvas {
  flex: 1;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 10px;
  padding: 24px;
  text-align: center;
  background: var(--bg-canvas);
}
.web-loading-txt {
  font-size: 13px;
  color: var(--text-muted);
}
.web-err-badge {
  width: 44px;
  height: 44px;
  border-radius: 12px;
  background: rgba(239, 68, 68, 0.14);
  color: var(--danger);
  display: flex;
  align-items: center;
  justify-content: center;
}
.web-err-title,
.init-err-title {
  font-size: 15.5px;
  font-weight: 700;
  color: var(--text-primary);
}
.web-err-desc,
.init-err-desc {
  margin: 0;
  max-width: 420px;
  font-size: 12.5px;
  color: var(--text-secondary);
  line-height: 1.6;
}
.tr-init-err-wrap {
  flex: 1;
  min-height: 0;
  padding: 24px 18px;
  display: flex;
  align-items: center;
  justify-content: center;
}
.tr-init-err-card {
  width: min(460px, 100%);
  background: var(--bg-card);
  border: 1px solid rgba(239, 68, 68, 0.32);
  border-radius: var(--r-card);
  padding: 26px 24px;
  display: flex;
  flex-direction: column;
  align-items: center;
  text-align: center;
  gap: 11px;
}
.tr-fail-code {
  padding: 2px 7px;
  border-radius: 6px;
  background: rgba(239, 68, 68, 0.14);
  color: var(--danger);
  font-family: var(--wt-mono);
  font-size: 11px;
}
.init-loading {
  font-size: 13px;
  color: var(--text-muted);
}

/* 整页式「翻译设置」三区工作台 */
.ts-layout {
  flex: 1;
  min-height: 0;
  min-width: 0;
  display: flex;
}
.ts-sidebar {
  width: 176px;
  flex-shrink: 0;
  background: var(--bg-sidebar);
  border-right: 1px solid var(--sidebar-border);
  padding: 14px 10px 12px;
  display: flex;
  flex-direction: column;
  justify-content: space-between;
  gap: 12px;
}
.ts-nav-caption {
  padding: 0 10px 6px;
  font-size: 11.5px;
  color: var(--text-muted);
  font-weight: 500;
}
.ts-nav-list {
  display: flex;
  flex-direction: column;
  gap: 3px;
}
.ts-nav-item {
  width: 100%;
  height: 34px;
  padding: 0 10px;
  border-radius: var(--r-ctrl);
  display: flex;
  align-items: center;
  gap: 8px;
  font-size: 13px;
  color: var(--text-secondary);
  transition: background-color 120ms ease, color 120ms ease;
}
.ts-nav-item:hover {
  background: var(--menu-hover);
  color: var(--text-primary);
}
.ts-nav-item.is-active {
  background: var(--bg-active-nav);
  color: var(--accent-text);
  font-weight: 600;
}
.ts-nav-item.is-muted {
  font-size: 12px;
  color: var(--text-muted);
}
.ts-nav-item.is-back {
  color: var(--accent-text);
  font-weight: 500;
}
.ts-side-foot {
  display: flex;
  flex-direction: column;
  gap: 4px;
  padding-top: 8px;
  border-top: 1px solid var(--divider);
}
.ts-main {
  flex: 1;
  min-width: 0;
  overflow-y: auto;
  padding: 22px 26px 30px;
}
.ts-page-stack {
  display: flex;
  flex-direction: column;
  gap: 18px;
}
.ts-head {
  display: flex;
  flex-wrap: wrap;
  align-items: flex-start;
  justify-content: space-between;
  gap: 12px;
}
.ts-h1 {
  margin: 0;
  font-size: 19px;
  font-weight: 700;
  letter-spacing: -0.02em;
  color: var(--text-primary);
}
.ts-sub {
  margin: 4px 0 0;
  font-size: 12px;
  color: var(--text-secondary);
  line-height: 1.5;
}
.ts-summary-card {
  padding: 13px 16px;
  border-radius: var(--r-card);
  background: var(--bg-card);
  border: 1px solid var(--card-border);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
}
.summary-left {
  display: flex;
  align-items: center;
  gap: 10px;
  min-width: 0;
}
.summary-title {
  font-size: 13.5px;
  font-weight: 600;
  color: var(--text-primary);
}
.summary-sub {
  font-size: 12px;
  color: var(--text-secondary);
  margin-top: 2px;
}
.srv-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(min(100%, 245px), 1fr));
  gap: 10px;
}
.srv-card {
  background: var(--bg-card);
  border: 1px solid var(--card-border);
  border-radius: var(--r-card);
  padding: 14px 15px;
  display: flex;
  flex-direction: column;
  justify-content: space-between;
  gap: 10px;
}
.srv-card.is-default {
  border-color: var(--accent);
}
.srv-card-top {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 8px;
}
.srv-card-id {
  display: flex;
  align-items: center;
  gap: 10px;
  min-width: 0;
}
.srv-icon {
  width: 34px;
  height: 34px;
  border-radius: 9px;
  background: var(--accent-soft);
  color: var(--accent-text);
  display: flex;
  align-items: center;
  justify-content: center;
  font-weight: 700;
  font-size: 12px;
  flex-shrink: 0;
}
.srv-meta {
  display: grid;
  min-width: 0;
  gap: 2px;
}
.srv-meta strong {
  font-size: 13.5px;
  font-weight: 600;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.srv-meta small {
  font-size: 11.5px;
  color: var(--text-muted);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.srv-card-note {
  font-size: 12px;
  color: var(--text-secondary);
}
.srv-card-foot {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding-top: 9px;
  border-top: 1px solid var(--divider);
}
.srv-need-hint {
  font-size: 11.5px;
  color: var(--text-muted);
}

.pd-panel {
  background: var(--bg-card);
  border: 1px solid var(--card-border);
  border-radius: var(--r-card);
  overflow: hidden;
}
.site-row {
  padding: 11px 15px;
  border-bottom: 1px solid var(--divider);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  cursor: grab;
  user-select: none;
}
.site-row:last-child {
  border-bottom: 0;
}
.site-row:hover {
  background: var(--menu-hover);
}
.site-row.dragging {
  opacity: 0.42;
}
.site-row.drop-target {
  box-shadow: inset 0 2.5px 0 var(--accent);
  background: var(--accent-soft);
}
.site-row.drop-target.drop-after {
  box-shadow: inset 0 -2.5px 0 var(--accent);
}
.site-row-left {
  display: flex;
  align-items: center;
  gap: 8px;
}
.site-grip {
  color: var(--text-muted);
}
.site-name {
  font-size: 13.5px;
  font-weight: 500;
}
.visibility-switch {
  position: relative;
  display: inline-flex;
  width: 40px;
  height: 22px;
  cursor: pointer;
}
.visibility-switch input {
  position: absolute;
  width: 1px;
  height: 1px;
  opacity: 0;
}
.visibility-switch-track {
  width: 40px;
  height: 22px;
  border-radius: 999px;
  background: var(--bg-pill);
  border: 1px solid var(--input-border);
  position: relative;
  transition: background-color 150ms ease, border-color 150ms ease;
}
.visibility-switch-track::after {
  content: '';
  position: absolute;
  top: 2px;
  left: 2px;
  width: 16px;
  height: 16px;
  border-radius: 999px;
  background: var(--knob-off);
  transition: transform 150ms ease, background-color 150ms ease;
}
.visibility-switch input:checked + .visibility-switch-track {
  background: var(--accent);
  border-color: var(--accent);
}
.visibility-switch input:checked + .visibility-switch-track::after {
  transform: translateX(18px);
  background: var(--accent-ink);
}

.api-card {
  background: var(--bg-card);
  border: 1px solid var(--card-border);
  border-radius: var(--r-card);
  padding: 14px 16px;
  display: flex;
  flex-direction: column;
  gap: 12px;
}
.api-card.is-highlight {
  background: var(--bg-subcard);
  border-color: var(--accent);
}
.api-card-head,
.api-card-foot {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-wrap: wrap;
}
.api-endpoint,
.api-sub {
  font-size: 12px;
  color: var(--text-secondary);
  margin-top: 2px;
}
.import-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(min(100%, 200px), 1fr));
  gap: 12px;
}
.secret-row {
  display: flex;
  gap: 6px;
}
.wt-field {
  display: flex;
  flex-direction: column;
  gap: 6px;
  min-width: 0;
}
.wt-field-label {
  font-size: 12.5px;
  font-weight: 500;
}
.wt-field-input {
  width: 100%;
  height: 34px;
  padding: 0 11px;
  border-radius: var(--r-ctrl);
  background: var(--bg-canvas);
  border: 1px solid var(--input-border);
  color: var(--text-primary);
  font-size: 13px;
  outline: none;
}
.wt-field-input:focus {
  border-color: var(--accent);
}
.visually-hidden {
  position: fixed;
  width: 1px;
  height: 1px;
  opacity: 0;
  pointer-events: none;
}

/* 共用按钮 / 徽标 / 错误卡 */
.wt-btn-pri {
  height: 32px;
  padding: 0 13px;
  border-radius: var(--r-ctrl);
  background: var(--accent);
  color: var(--accent-ink);
  font-size: 12.5px;
  font-weight: 600;
  display: inline-flex;
  align-items: center;
  gap: 6px;
}
.wt-btn-pri:hover:not(:disabled) {
  background: var(--accent-hover);
}
.wt-btn-pri:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}
.wt-btn-sec {
  height: 32px;
  padding: 0 12px;
  border-radius: var(--r-ctrl);
  background: var(--bg-pill);
  color: var(--text-primary);
  font-size: 12.5px;
  display: inline-flex;
  align-items: center;
  gap: 6px;
  border: 1px solid var(--card-border);
}
.wt-btn-sec:hover:not(:disabled) {
  background: var(--bg-hover);
}
.wt-btn-sec:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}
.wt-btn-pri.is-sm,
.wt-btn-sec.is-sm {
  height: 27px;
  padding: 0 10px;
  font-size: 12px;
}
.wt-btn-sec.is-icon {
  width: 34px;
  height: 34px;
  padding: 0;
  justify-content: center;
}
.wt-btn-ghost {
  height: 26px;
  padding: 0 8px;
  border-radius: 7px;
  color: var(--text-secondary);
  font-size: 12px;
  display: inline-flex;
  align-items: center;
  gap: 5px;
}
.wt-btn-ghost:hover:not(:disabled) {
  background: var(--menu-hover);
  color: var(--text-primary);
}
.wt-btn-ghost:disabled {
  opacity: 0.4;
  cursor: default;
}
.wt-btn-danger {
  height: 27px;
  padding: 0 10px;
  border-radius: 7px;
  background: rgba(239, 68, 68, 0.14);
  color: var(--danger);
  font-size: 12px;
  font-weight: 500;
  display: inline-flex;
  align-items: center;
  gap: 4px;
}
.pill-tag {
  padding: 2px 8px;
  border-radius: 999px;
  font-size: 11.5px;
  white-space: nowrap;
  display: inline-flex;
  align-items: center;
}
.pill-tag.is-ok {
  background: rgba(74, 222, 128, 0.14);
  color: var(--good);
}
.pill-tag.is-pending {
  background: var(--bg-pill);
  color: var(--text-secondary);
}
.pill-tag.is-soft {
  background: var(--accent-soft);
  color: var(--accent-text);
  padding: 4px 10px;
  font-weight: 600;
}
.info-box {
  padding: 10px 12px;
  border-radius: var(--r-ctrl);
  background: var(--bg-subcard);
  border: 1px solid var(--card-border);
  font-size: 12px;
  color: var(--text-secondary);
}
.tr-err-box {
  padding: 11px 13px;
  border-radius: var(--r-ctrl);
  background: rgba(239, 68, 68, 0.09);
  border: 1px solid rgba(239, 68, 68, 0.3);
  display: flex;
  flex-direction: column;
  gap: 7px;
  font-size: 12.5px;
  line-height: 1.5;
}
.tr-err-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
}
.tr-err-title {
  font-weight: 600;
  color: var(--danger);
  display: inline-flex;
  align-items: center;
  gap: 6px;
}
.tr-err-desc {
  color: var(--text-secondary);
  font-size: 12px;
}
.tr-err-actions {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 6px;
}

@media (max-width: 680px) {
  .tr-translate-wrap {
    padding: 12px 14px 14px;
    overflow-y: auto;
  }
  .tr-dual-shell {
    grid-template-columns: 1fr;
    flex: none;
    min-height: 410px;
    gap: 10px;
  }
  .tr-mid-swap {
    display: none;
  }
  .tr-narrow-swap {
    display: inline-flex;
  }
  .tr-pane-head.is-src,
  .tr-pane-head.is-tgt {
    padding: 10px 14px;
  }
  .ts-layout {
    flex-direction: column;
  }
  .ts-sidebar {
    width: 100%;
    flex-direction: row;
    align-items: center;
    padding: 8px 12px;
    border-right: 0;
    border-bottom: 1px solid var(--sidebar-border);
    overflow-x: auto;
  }
  .ts-nav-caption {
    display: none;
  }
  .ts-nav-list {
    flex-direction: row;
  }
  .ts-nav-item {
    width: auto;
    height: 30px;
  }
  .ts-side-foot {
    flex-direction: row;
    border-top: 0;
    padding-top: 0;
  }
  .ts-main {
    padding: 16px;
  }
}
</style>
