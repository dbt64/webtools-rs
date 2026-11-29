<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { Check, ChevronDown } from '@lucide/vue'
import { cloneSharedAISettings, isCredentialLikeAIValue, QWEN_REGIONS, safeAIModel, type AIProviderConfig, type AIProviderId, type QwenRegion } from '@/shared/ai-config'
import type { AppSettings } from '@/shared/domain'
import type { AIProviderDescriptor, AIProviderStatus } from '@/shared/ipc'

const emit = defineEmits<{ saved: [settings: AppSettings] }>()
const providers = ref<AIProviderDescriptor[]>([])
const statuses = ref<Partial<Record<AIProviderId, AIProviderStatus>>>({})
const statusErrors = ref<Partial<Record<AIProviderId, boolean>>>({})
const selectedProvider = ref<AIProviderId>('openai')
const editorOpen = ref(true)
const defaultProvider = ref<AIProviderId>('openai')
const config = ref<AIProviderConfig>({ model: '' })
const savedConfig = ref<AIProviderConfig>({ model: '' })
const credentialDraft = ref('')
const removeConfirmation = ref(false)
const loading = ref(true)
const ready = ref(false)
const busy = ref(false)
const message = ref('')
const error = ref('')
const connectionResult = ref('')
const defaultSelectOpen = ref(false)
const regionSelectOpen = ref(false)
const defaultSelectRoot = ref<HTMLElement | null>(null)
const regionSelectRoot = ref<HTMLElement | null>(null)
const selectedDescriptor = computed(() => providers.value.find(provider => provider.id === selectedProvider.value))
const selectedStatus = computed(() => statuses.value[selectedProvider.value])
const configDirty = computed(() => JSON.stringify(config.value) !== JSON.stringify(savedConfig.value))
const hasPendingChanges = computed(() => configDirty.value || Boolean(credentialDraft.value.trim()))
const defaultDescriptor = computed(() => providers.value.find(provider => provider.id === defaultProvider.value))
const defaultStatus = computed(() => statuses.value[defaultProvider.value])
const regionLabels: Record<QwenRegion, string> = {
  'cn-beijing': '中国（北京）', 'ap-southeast-1': '新加坡', 'eu-central-1': '德国（法兰克福）',
  'ap-northeast-1': '日本（东京）', 'cn-hongkong': '中国香港', 'us-east-1': '美国（弗吉尼亚）',
}
let mounted = false
let generation = 0
let statusGeneration = 0

function closePopoversOnOutside(event: PointerEvent): void {
  if (event.target instanceof Node) {
    if (defaultSelectOpen.value && !defaultSelectRoot.value?.contains(event.target)) defaultSelectOpen.value = false
    if (regionSelectOpen.value && !regionSelectRoot.value?.contains(event.target)) regionSelectOpen.value = false
  }
}

function handlePopoverKeydown(event: KeyboardEvent): void {
  if (event.key === 'Escape' && (defaultSelectOpen.value || regionSelectOpen.value)) {
    event.preventDefault()
    event.stopPropagation()
    defaultSelectOpen.value = false
    regionSelectOpen.value = false
  }
}

function applyConfig(settings: AppSettings): void {
  defaultProvider.value = settings.sharedAI.defaultProviderId
  const providerConfig = settings.sharedAI.providers[selectedProvider.value] ?? { model: '' }
  config.value = { ...providerConfig, model: safeAIModel(providerConfig.model) }
  savedConfig.value = { ...config.value }
}

async function refreshStatuses(): Promise<void> {
  const current = generation
  const request = ++statusGeneration
  const results = await Promise.all(providers.value.map(async provider => {
    try { return { id: provider.id, result: await window.desktop.getAIProviderStatus(provider.id) } }
    catch { return { id: provider.id, result: null } }
  }))
  if (!mounted || current !== generation || request !== statusGeneration) return
  const next: Partial<Record<AIProviderId, AIProviderStatus>> = {}
  const errors: Partial<Record<AIProviderId, boolean>> = {}
  for (const { id, result } of results) {
    if (result?.ok) next[id] = result.data
    else errors[id] = true
  }
  statuses.value = next
  statusErrors.value = errors
}

async function load(): Promise<void> {
  if (busy.value) return
  const current = ++generation
  loading.value = true
  ready.value = false
  error.value = ''
  try {
    const [settings, descriptors] = await Promise.all([window.desktop.getSettings(), window.desktop.getAIProviderDescriptors()])
    if (!mounted || current !== generation) return
    if (!descriptors.ok) { error.value = '无法读取 AI 提供方，请重试。'; return }
    providers.value = descriptors.data
    selectedProvider.value = settings.sharedAI.defaultProviderId
    applyConfig(settings)
    await refreshStatuses()
    if (mounted && current === generation) ready.value = true
  } catch { if (mounted && current === generation) error.value = '无法读取平台 AI 配置，请重试。' }
  finally { if (mounted && current === generation) loading.value = false }
}

async function selectProvider(id: AIProviderId): Promise<void> {
  if (busy.value) return
  regionSelectOpen.value = false
  if (id === selectedProvider.value) { editorOpen.value = !editorOpen.value; return }
  busy.value = true
  error.value = ''
  message.value = ''
  credentialDraft.value = ''
  removeConfirmation.value = false
  connectionResult.value = ''
  try {
    const settings = await window.desktop.getSettings()
    if (!mounted) return
    selectedProvider.value = id
    editorOpen.value = true
    applyConfig(settings)
  } catch { if (mounted) error.value = '无法读取提供方配置，当前选择保持不变。' }
  finally { if (mounted) busy.value = false }
}

async function saveConfiguration(testAfterSave = false): Promise<void> {
  if (!ready.value || busy.value) return
  const id = selectedProvider.value
  if (isCredentialLikeAIValue(config.value.model)) {
    config.value.model = ''
    error.value = '模型 ID 只填写公开模型名称。检测到密钥格式，已清除；请填写下方的密码型 API Key 输入框。'
    return
  }
  const draft: AIProviderConfig = { model: config.value.model.trim() }
  if (id === 'custom') draft.baseUrl = config.value.baseUrl?.trim() ?? ''
  if (id === 'qwen') {
    if (config.value.region) draft.region = config.value.region
    draft.workspaceId = config.value.workspaceId?.trim() ?? ''
  }
  busy.value = true
  error.value = ''; message.value = ''; connectionResult.value = ''
  try {
    const hasNewCredential = Boolean(credentialDraft.value.trim())
    const current = await window.desktop.getSettings()
    if (!mounted) return
    const sharedAI = cloneSharedAISettings(current.sharedAI)
    sharedAI.providers[id] = draft
    const result = await window.desktop.updateSettings({ sharedAI })
    if (!mounted) return
    if (!result.ok) { error.value = '提供方配置未保存，请检查模型、服务地址或地区与工作空间。'; return }
    applyConfig(result.data)
    emit('saved', result.data)
    if (credentialDraft.value.trim()) {
      const credentialResult = await window.desktop.saveAIProviderKey(id, credentialDraft.value.trim())
      if (!mounted) return
      if (!credentialResult.ok) {
        error.value = '模型配置已保存，但 API Key 未保存。输入仍保留为遮蔽状态，请重试保存。'
        await refreshStatuses()
        return
      }
      credentialDraft.value = ''
    }
    message.value = hasNewCredential
      ? '配置已保存；API Key 已交给 Host 安全存储，输入框已清空。平台默认提供方保持不变。'
      : '模型配置已保存；已保存的 API Key 保持不变。平台默认提供方保持不变。'
    await refreshStatuses()
    if (testAfterSave) {
      const tested = await window.desktop.testAIConnection(id)
      if (!mounted) return
      if (tested.ok) connectionResult.value = `连接测试成功 · ${tested.data.providerName} · ${tested.data.model}`
      else error.value = tested.error.message
    }
  } catch { if (mounted) error.value = '无法保存 AI 配置，请重试。' }
  finally { if (mounted) busy.value = false }
}

function rejectCredentialInModel(event: Event): void {
  const input = event.currentTarget as HTMLInputElement
  if (!isCredentialLikeAIValue(input.value)) {
    if (error.value.startsWith('模型 ID 只填写公开模型名称。')) error.value = ''
    return
  }
  input.value = ''
  config.value.model = ''
  error.value = '模型 ID 只填写公开模型名称。检测到密钥格式，已清除；请填写下方的密码型 API Key 输入框。'
}

async function setDefaultProvider(id: AIProviderId): Promise<void> {
  defaultSelectOpen.value = false
  if (!ready.value || busy.value || id === defaultProvider.value) return
  busy.value = true
  error.value = ''; message.value = ''
  try {
    const current = await window.desktop.getSettings()
    if (!mounted) return
    const sharedAI = cloneSharedAISettings(current.sharedAI)
    sharedAI.defaultProviderId = id
    const result = await window.desktop.updateSettings({ sharedAI })
    if (!mounted) return
    if (!result.ok) { error.value = '默认提供方未保存，请重试。'; return }
    defaultProvider.value = result.data.sharedAI.defaultProviderId
    emit('saved', result.data)
    message.value = '默认提供方已保存。Shared AI 使用该提供方的已保存模型。'
    await refreshStatuses()
  } catch { if (mounted) error.value = '无法保存默认提供方，请重试。' }
  finally { if (mounted) busy.value = false }
}

function chooseRegion(region: QwenRegion): void {
  config.value.region = region
  regionSelectOpen.value = false
}

async function removeCredential(): Promise<void> {
  if (!ready.value || busy.value || !removeConfirmation.value) return
  busy.value = true
  error.value = ''; message.value = ''; connectionResult.value = ''
  credentialDraft.value = ''
  try {
    const result = await window.desktop.clearAIProviderKey(selectedProvider.value)
    if (!mounted) return
    if (!result.ok) { error.value = '无法移除凭据，请重试。'; return }
    removeConfirmation.value = false
    message.value = '已移除当前提供方凭据；其他提供方保持不变。'
    await refreshStatuses()
  } catch { if (mounted) error.value = '无法移除凭据，请重试。' }
  finally { if (mounted) busy.value = false }
}

watch(config, () => { connectionResult.value = ''; removeConfirmation.value = false }, { deep: true })
onMounted(() => {
  mounted = true
  document.addEventListener('pointerdown', closePopoversOnOutside)
  void load()
})
onBeforeUnmount(() => {
  mounted = false; ++generation; credentialDraft.value = ''
  document.removeEventListener('pointerdown', closePopoversOnOutside)
})
defineExpose({ hasPendingChanges, busy })
</script>

<template>
  <div class="shared-ai-settings" @keydown="handlePopoverKeydown">
    <p v-if="loading" class="settings-note" role="status">正在读取平台 AI 配置…</p>
    <template v-if="ready">
      <div class="default-model wt-card flex-row">
        <div class="row-copy">
          <h2 class="sec-h2">默认共享 AI 模型</h2>
          <p class="sec-sub">
            {{ statusErrors[defaultProvider] ? '安全存储状态暂不可读' : defaultStatus?.model || defaultDescriptor?.defaultModel || '尚未设置' }}
            <span v-if="defaultStatus && !defaultStatus.configured"> · 配置尚不完整</span>
          </p>
        </div>
        <div ref="defaultSelectRoot" class="row-ctrl">
          <div class="wt-select ai-default-select" :class="{ 'is-open': defaultSelectOpen }">
            <button
              type="button"
              class="wt-select-trigger"
              aria-label="平台默认提供方"
              aria-haspopup="listbox"
              :aria-expanded="defaultSelectOpen"
              :disabled="busy"
              @click="defaultSelectOpen = !defaultSelectOpen"
            >
              <span class="truncate">{{ defaultDescriptor?.name ?? defaultProvider }}</span>
              <ChevronDown :size="14" class="wt-select-chevron" />
            </button>
            <div v-if="defaultSelectOpen" class="wt-select-menu" role="listbox" aria-label="平台默认提供方">
              <button
                v-for="provider in providers"
                :key="provider.id"
                type="button"
                role="option"
                class="wt-select-opt"
                :class="{ 'is-selected': provider.id === defaultProvider }"
                :aria-selected="provider.id === defaultProvider"
                @click="setDefaultProvider(provider.id)"
              >
                <span>{{ provider.name }}</span>
                <Check v-if="provider.id === defaultProvider" :size="14" />
              </button>
            </div>
          </div>
        </div>
      </div>

      <section class="ai-provider-list wt-card" aria-label="AI 提供方">
        <header class="provider-list-header">
          <h2 class="sec-h2">服务提供方</h2>
          <p class="sec-sub">展开一项即可配置模型和 API Key。切换提供方会放弃当前未保存的输入。</p>
        </header>
        <div class="provider-accordion-stack">
          <article v-for="provider in providers" :key="provider.id" class="provider-row" :class="{ 'is-open': editorOpen && selectedProvider === provider.id }">
            <button type="button" class="provider-trigger provider-head" :aria-expanded="editorOpen && selectedProvider === provider.id" :disabled="busy" @click="selectProvider(provider.id)">
              <span class="provider-name">
                <span class="provider-dot status-dot" :class="{ configured: statuses[provider.id]?.configured && !statusErrors[provider.id] }" aria-hidden="true" />
                <span class="row-title">{{ provider.name }}</span>
                <small v-if="defaultProvider === provider.id" class="pill-tag is-default-pill">默认</small>
              </span>
              <span class="provider-summary">
                <code v-if="!statusErrors[provider.id] && statuses[provider.id]?.model" class="wt-mono">{{ statuses[provider.id]?.model }}</code>
                <span :class="{ 'is-configured-text': statuses[provider.id]?.configured && !statusErrors[provider.id] }">{{ statusErrors[provider.id] ? '状态不可读' : statuses[provider.id]?.configured ? '配置完整' : '待配置' }}</span>
                <ChevronDown :size="14" aria-hidden="true" />
              </span>
            </button>

            <div v-if="editorOpen && selectedProvider === provider.id" class="provider-editor provider-drawer">
              <label class="field-label wt-field">
                <span class="wt-field-label">模型 ID</span>
                <input v-model="config.model" class="wt-field-input wt-mono" maxlength="120" :disabled="busy" :placeholder="selectedDescriptor?.modelHint" @input="rejectCredentialInModel" />
              </label>
              <label v-if="selectedProvider === 'custom'" class="field-label wt-field">
                <span class="wt-field-label">OpenAI 兼容服务地址</span>
                <input v-model="config.baseUrl" class="wt-field-input wt-mono" maxlength="500" :disabled="busy" placeholder="https://example.com/v1" />
              </label>
              <template v-if="selectedProvider === 'qwen'">
                <div ref="regionSelectRoot" class="field-label wt-field">
                  <span class="wt-field-label">Qwen 服务地区</span>
                  <div class="wt-select" :class="{ 'is-open': regionSelectOpen }">
                    <button
                      type="button"
                      class="wt-select-trigger"
                      aria-label="Qwen 服务地区"
                      aria-haspopup="listbox"
                      :aria-expanded="regionSelectOpen"
                      :disabled="busy"
                      @click="regionSelectOpen = !regionSelectOpen"
                    >
                      <span class="truncate">{{ config.region ? regionLabels[config.region] : '请选择地区' }}</span>
                      <ChevronDown :size="14" class="wt-select-chevron" />
                    </button>
                    <div v-if="regionSelectOpen" class="wt-select-menu" role="listbox" aria-label="Qwen 服务地区">
                      <button
                        v-for="region in QWEN_REGIONS"
                        :key="region"
                        type="button"
                        role="option"
                        class="wt-select-opt"
                        :class="{ 'is-selected': config.region === region }"
                        :aria-selected="config.region === region"
                        @click="chooseRegion(region)"
                      >
                        <span>{{ regionLabels[region] }}</span>
                        <Check v-if="config.region === region" :size="14" />
                      </button>
                    </div>
                  </div>
                </div>
                <label class="field-label wt-field">
                  <span class="wt-field-label">工作空间 ID</span>
                  <input v-model="config.workspaceId" class="wt-field-input wt-mono" maxlength="100" :disabled="busy" placeholder="DashScope 工作空间 ID" />
                </label>
              </template>
              <p v-if="selectedDescriptor" class="settings-note provider-documentation">官方文档 {{ selectedDescriptor.documentationUrl }}</p>
              <label class="field-label wt-field">
                <span class="wt-field-label">API Key</span>
                <input v-model="credentialDraft" class="wt-field-input" type="password" maxlength="4096" autocomplete="new-password" autocapitalize="off" spellcheck="false" :disabled="busy" :placeholder="selectedStatus?.hasApiKey ? '已保存；输入新密钥可替换' : '粘贴 API Key'" />
              </label>
              <div class="ai-settings-actions flex-row">
                <div class="row-ctrl">
                  <button type="button" class="primary-button wt-btn-pri" :disabled="busy || (!configDirty && !credentialDraft.trim())" @click="saveConfiguration(false)">{{ busy ? '保存中…' : '保存配置' }}</button>
                  <button type="button" class="secondary-button wt-btn-sec" :disabled="busy || (!configDirty && !credentialDraft.trim() && !selectedStatus?.configured)" @click="saveConfiguration(true)">{{ busy ? '处理中…' : '保存并测试连接' }}</button>
                </div>
                <button v-if="selectedStatus?.hasApiKey" type="button" class="wt-btn-danger secondary-button" :disabled="busy" @click="removeConfirmation = true">移除 API Key</button>
              </div>
              <div v-if="removeConfirmation" class="credential-confirmation info-box">
                <p class="settings-note">确认移除 {{ selectedDescriptor?.name }} 的已保存 API Key？此提供方将无法连接，其他服务不受影响。</p>
                <div class="row-ctrl">
                  <button type="button" class="secondary-button wt-btn-sec" :disabled="busy" @click="removeConfirmation = false">返回</button>
                  <button type="button" class="wt-btn-danger secondary-button" :disabled="busy" @click="removeCredential">确认移除</button>
                </div>
              </div>
              <p class="secret-note">API Key 由宿主安全存储，保存成功后清空输入框。</p>
              <p v-if="connectionResult" class="settings-result" role="status">{{ connectionResult }}</p>
            </div>
          </article>
        </div>
      </section>
    </template>
    <p v-if="message" class="settings-note" role="status">{{ message }}</p>
    <p v-if="error" class="inline-error" role="alert">{{ error }}</p>
    <button v-if="!ready && !loading" type="button" class="secondary-button wt-btn-sec" @click="load">重新读取 AI 配置</button>
  </div>
</template>

<style scoped>
.shared-ai-settings {
  display: flex;
  flex-direction: column;
  gap: 16px;
}

.ai-default-select {
  min-width: 190px;
}

.ai-provider-list {
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.provider-accordion-stack {
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.provider-row {
  background: var(--bg-subcard);
  border: 1px solid var(--card-border);
  border-radius: var(--r-ctrl);
  overflow: hidden;
}

.provider-row.is-open {
  border-color: var(--accent);
  background: var(--bg-card);
}

.provider-trigger {
  width: 100%;
  padding: 12px 15px;
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  text-align: left;
  border: 0;
  background: transparent;
  color: var(--text-primary);
  cursor: pointer;
}

.provider-trigger:hover:not(:disabled) {
  background: var(--menu-hover);
}

.provider-trigger[aria-expanded='true'] svg {
  transform: rotate(180deg);
}

.provider-name,
.provider-summary {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
}

.is-default-pill {
  background: var(--accent-soft);
  color: var(--accent-text);
}

.provider-dot {
  background: var(--text-muted);
}

.provider-dot.configured {
  background: var(--good);
}

.provider-summary {
  color: var(--text-secondary);
  font-size: 12px;
  white-space: nowrap;
}

.provider-summary code {
  max-width: 180px;
  overflow: hidden;
  text-overflow: ellipsis;
}

.is-configured-text {
  color: var(--good);
}

.provider-drawer {
  padding: 16px;
  border-top: 1px solid var(--divider);
  display: flex;
  flex-direction: column;
  gap: 14px;
}

.provider-documentation,
.secret-note {
  margin: 0;
  font-size: 12px;
  color: var(--text-secondary);
  overflow-wrap: anywhere;
}

.settings-result {
  margin: 0;
  color: var(--good);
  font-size: 12.5px;
}

.credential-confirmation {
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.credential-confirmation p {
  margin: 0;
}

@media (max-width: 560px) {
  .provider-summary code {
    display: none;
  }
}
</style>
