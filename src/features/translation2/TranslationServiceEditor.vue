<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { ChevronDown, RotateCcw, X } from '@lucide/vue'
import {
  isAIProviderId,
  isCredentialLikeAIValue,
  QWEN_REGIONS,
  type AIProviderConfig,
  type AIProviderId,
  type QwenRegion,
} from '@/shared/ai-config.ts'
import type { Translation2MachineServiceSettings } from '@/shared/translation2-contracts.ts'

const props = defineProps<{
  selectedService?: string
  initialTarget?: string
  providers: { id: AIProviderId; name: string }[]
  machineServices?: Translation2MachineServiceSettings[]
}>()
const emit = defineEmits<{ close: []; saved: [providerId: AIProviderId | null] }>()

const QWEN_REGION_LABELS: Record<QwenRegion, string> = {
  'cn-beijing': '中国（北京） cn-beijing',
  'cn-hongkong': '中国香港 cn-hongkong',
  'ap-southeast-1': '新加坡 ap-southeast-1',
  'ap-northeast-1': '日本（东京） ap-northeast-1',
  'eu-central-1': '德国（法兰克福） eu-central-1',
  'us-east-1': '美国（弗吉尼亚） us-east-1',
}

const selected = ref(props.initialTarget ?? '')
const config = ref<AIProviderConfig>({ model: '' })
const defaultModel = ref('')
const secret = ref('')
const hasKey = ref(false)
const name = ref('DeepL 1')
const apiPlan = ref<'free' | 'pro'>('free')
const regionMenuOpen = ref(false)
const busy = ref(false)
const message = ref('')
const error = ref('')
const lastActionWasTest = ref(false)
let alive = true
let generation = 0

const aiId = computed(() => (isAIProviderId(selected.value) ? selected.value : null))
const deepLInstanceId = computed(() => (selected.value.startsWith('deepl:') ? selected.value.slice('deepl:'.length) : null))
const isDeepL = computed(() => selected.value === 'deepl' || deepLInstanceId.value !== null)
const title = computed(() => {
  if (isDeepL.value) return 'DeepL API'
  return props.providers.find(p => p.id === selected.value)?.name ?? '配置翻译服务'
})
const subtitle = computed(() => {
  if (!selected.value) return '选择需要配置的翻译服务'
  if (isDeepL.value) return '配置 DeepL API 实例与密钥'
  return '配置模型与安全密钥（与共享 AI 凭据互通）'
})
const currentQwenRegion = computed<QwenRegion>(() => config.value.region ?? 'cn-beijing')
const currentQwenRegionLabel = computed(() => QWEN_REGION_LABELS[currentQwenRegion.value] ?? currentQwenRegion.value)

async function choose(id: string) {
  if (busy.value) return
  const token = ++generation
  selected.value = id
  secret.value = ''
  message.value = ''
  error.value = ''
  regionMenuOpen.value = false
  config.value = { model: '' }
  hasKey.value = false
  if (id.startsWith('deepl:')) {
    const existing = props.machineServices?.find(item => item.id === id.slice('deepl:'.length))
    if (existing) {
      name.value = existing.name
      apiPlan.value = existing.apiPlan ?? 'free'
      hasKey.value = true
    }
    return
  }
  if (id === 'deepl') {
    name.value = 'DeepL 1'
    apiPlan.value = 'free'
    return
  }
  if (!isAIProviderId(id)) return
  busy.value = true
  try {
    const result = await window.translation2.getAIConfiguration(id)
    if (!alive || token !== generation) return
    if (!result.ok) {
      error.value = result.error.message
      return
    }
    config.value = { ...result.data.config }
    defaultModel.value = result.data.defaultModel
    hasKey.value = result.data.hasApiKey
  } catch {
    if (alive) error.value = '无法读取服务配置，请重试。'
  } finally {
    if (alive && token === generation) busy.value = false
  }
}

async function save(test = false) {
  if (busy.value) return
  regionMenuOpen.value = false
  lastActionWasTest.value = test
  if (aiId.value && isCredentialLikeAIValue(config.value.model)) {
    error.value = '模型 ID 中不能填写密钥。请将 API Key 放入下方独立输入框。'
    return
  }
  if (!secret.value.trim() && ((isDeepL.value && !deepLInstanceId.value) || !hasKey.value)) {
    error.value = '请在 API Key 输入框填写密钥。'
    return
  }
  busy.value = true
  message.value = ''
  error.value = ''
  let secretPersisted = false
  try {
    if (isDeepL.value) {
      const instanceId = deepLInstanceId.value ?? undefined
      if (test) {
        const tested = await window.translation2.testDeepL({
          ...(instanceId ? { instanceId } : {}),
          ...(secret.value.trim() ? { secret: secret.value } : {}),
          apiPlan: apiPlan.value,
        })
        if (!tested.ok) {
          error.value = tested.error.message
          return
        }
        message.value = 'DeepL 连接测试通过，正在保存服务…'
      }
      const saved = await window.translation2.saveDeepL({
        ...(instanceId ? { instanceId } : {}),
        name: name.value,
        ...(secret.value.trim() ? { secret: secret.value } : {}),
        apiPlan: apiPlan.value,
      })
      if (!saved.ok) {
        error.value = saved.error.message
        return
      }
      message.value = test ? 'DeepL 连接测试通过，服务已保存；密钥输入已清空。' : 'DeepL 服务已保存；密钥输入已清空。'
      secretPersisted = Boolean(secret.value.trim())
      if (instanceId) hasKey.value = true
      secret.value = ''
      emit('saved', null)
      if (!test) emit('close')
    } else if (aiId.value) {
      const providerId = aiId.value
      const draft: AIProviderConfig = { model: config.value.model.trim() || defaultModel.value }
      if (providerId === 'custom') draft.baseUrl = config.value.baseUrl?.trim() ?? ''
      if (providerId === 'qwen') {
        draft.region = config.value.region ?? 'cn-beijing'
        draft.workspaceId = config.value.workspaceId?.trim() ?? ''
      }
      const saved = await window.translation2.saveAIConfiguration({
        providerId,
        config: draft,
        ...(secret.value ? { secret: secret.value } : {}),
      })
      if (!saved.ok) {
        error.value = saved.error.message
        return
      }
      secretPersisted = Boolean(secret.value)
      secret.value = ''
      const status = await window.translation2.getAIConfiguration(providerId)
      hasKey.value = status.ok && status.data.hasApiKey
      emit('saved', providerId)
      if (test) {
        const tested = await window.translation2.testAIConnection(providerId)
        if (!tested.ok) {
          error.value = tested.error.message
          return
        }
        message.value = '连接测试通过，已选中此服务用于翻译。'
      } else {
        message.value = '配置已保存并用于翻译；尚未测试连接。'
      }
    }
  } catch {
    if (alive) error.value = '操作未完成，请检查配置和网络后重试。'
  } finally {
    if (secretPersisted) secret.value = ''
    if (alive) busy.value = false
  }
}

function rejectCredentialInModel(event: Event) {
  const input = event.currentTarget as HTMLInputElement
  if (!isCredentialLikeAIValue(input.value)) {
    if (error.value.startsWith('模型 ID 只填写公开模型名称。')) error.value = ''
    return
  }
  input.value = ''
  config.value.model = ''
  error.value = '模型 ID 只填写公开模型名称。检测到密钥格式，已清除；请改填到下方独立的 API Key 输入框。'
}

function selectQwenRegion(region: QwenRegion) {
  config.value.region = region
  regionMenuOpen.value = false
}

function close() {
  if (!busy.value) {
    regionMenuOpen.value = false
    secret.value = ''
    emit('close')
  }
}

function onWindowKeydown(event: KeyboardEvent) {
  if (event.key === 'Escape') {
    if (regionMenuOpen.value) {
      regionMenuOpen.value = false
      return
    }
    close()
  }
}

onMounted(() => {
  window.addEventListener('keydown', onWindowKeydown)
  if (selected.value) void choose(selected.value)
})

onBeforeUnmount(() => {
  window.removeEventListener('keydown', onWindowKeydown)
  alive = false
  ++generation
  secret.value = ''
})
</script>

<template>
  <div class="drawer-scrim" @click.self="close">
    <aside class="ts-drawer" role="dialog" aria-modal="true" :aria-label="title" @click="regionMenuOpen = false">
      <header class="ts-drawer-head">
        <div class="drawer-title-group">
          <div class="drawer-badge">{{ isDeepL ? 'DL' : (selected ? selected.slice(0, 2).toUpperCase() : 'AI') }}</div>
          <div class="drawer-title-copy">
            <h2>{{ title }}</h2>
            <p>{{ subtitle }}</p>
          </div>
        </div>
        <button class="drawer-close-btn" type="button" :disabled="busy" aria-label="关闭服务配置" @click="close">
          <X :size="16" />
        </button>
      </header>

      <div class="ts-drawer-body">
        <template v-if="!selected">
          <div class="catalog-sections" aria-label="翻译服务列表">
            <section class="catalog-section">
              <h3>AI 服务</h3>
              <div class="catalog">
                <button
                  v-for="p in providers"
                  :key="p.id"
                  type="button"
                  class="catalog-option"
                  :class="{ selected: selectedService === `ai:${p.id}` }"
                  :aria-pressed="selectedService === `ai:${p.id}`"
                  @click="choose(p.id)"
                >
                  <span class="catalog-option-name">{{ p.name }}</span>
                  <span class="catalog-option-action">{{ selectedService === `ai:${p.id}` ? '当前选择' : '配置' }}</span>
                </button>
              </div>
            </section>
            <section class="catalog-section">
              <h3>机器翻译 API</h3>
              <div class="catalog">
                <button
                  type="button"
                  class="catalog-option"
                  :class="{ selected: selectedService === 'deepl' }"
                  :aria-pressed="selectedService === 'deepl'"
                  @click="choose('deepl')"
                >
                  <span class="catalog-option-name">DeepL API</span>
                  <span class="catalog-option-action">{{ selectedService === 'deepl' ? '当前服务' : '添加实例' }}</span>
                </button>
              </div>
            </section>
          </div>
        </template>

        <template v-else>
          <template v-if="isDeepL">
            <div class="wt-field">
              <label class="wt-field-label">服务实例名称</label>
              <input v-model="name" class="wt-field-input" :disabled="busy" maxlength="80" placeholder="例如 DeepL 1" />
            </div>
            <div class="wt-field">
              <div class="wt-field-head">
                <span class="wt-field-label">API 套餐类型</span>
                <span class="wt-field-hint wt-mono">{{ apiPlan === 'free' ? 'api-free.deepl.com' : 'api.deepl.com' }}</span>
              </div>
              <div class="seg-ctrl" role="radiogroup" aria-label="DeepL API 类型">
                <button
                  type="button"
                  class="seg-opt"
                  :class="{ 'is-active': apiPlan === 'free' }"
                  :disabled="busy"
                  @click="apiPlan = 'free'"
                >DeepL API Free</button>
                <button
                  type="button"
                  class="seg-opt"
                  :class="{ 'is-active': apiPlan === 'pro' }"
                  :disabled="busy"
                  @click="apiPlan = 'pro'"
                >DeepL API Pro</button>
              </div>
            </div>
          </template>

          <template v-else>
            <div class="wt-field">
              <div class="wt-field-head">
                <label class="wt-field-label">模型 ID</label>
                <span class="wt-field-hint">仅填公开名称，禁填密钥</span>
              </div>
              <input
                v-model="config.model"
                class="wt-field-input wt-mono"
                :disabled="busy"
                maxlength="120"
                :placeholder="defaultModel || '例如 deepseek-flash'"
                @input="rejectCredentialInModel"
              />
            </div>

            <div v-if="selected === 'custom'" class="wt-field">
              <label class="wt-field-label">OpenAI 兼容 API 地址</label>
              <input v-model="config.baseUrl" class="wt-field-input wt-mono" :disabled="busy" placeholder="https://example.com/v1" />
            </div>

            <template v-if="selected === 'qwen'">
              <div class="wt-field">
                <label class="wt-field-label">服务地区</label>
                <div class="wt-select" :class="{ 'is-open': regionMenuOpen }" @click.stop>
                  <button
                    type="button"
                    class="wt-select-trigger is-full"
                    :disabled="busy"
                    @click="regionMenuOpen = !regionMenuOpen"
                  >
                    <span class="truncate">{{ currentQwenRegionLabel }}</span>
                    <ChevronDown :size="14" class="wt-select-chevron" />
                  </button>
                  <div v-if="regionMenuOpen" class="wt-select-menu is-full" role="listbox" aria-label="Qwen 服务地区">
                    <button
                      v-for="region in QWEN_REGIONS"
                      :key="region"
                      type="button"
                      class="wt-select-opt"
                      :class="{ 'is-selected': currentQwenRegion === region }"
                      @click="selectQwenRegion(region)"
                    >
                      <span>{{ QWEN_REGION_LABELS[region] ?? region }}</span>
                      <span>{{ currentQwenRegion === region ? '✓' : '' }}</span>
                    </button>
                  </div>
                </div>
              </div>
              <div class="wt-field">
                <label class="wt-field-label">DashScope 工作空间 ID（可选）</label>
                <input v-model="config.workspaceId" class="wt-field-input wt-mono" :disabled="busy" maxlength="100" placeholder="ws_..." />
              </div>
            </template>
          </template>

          <div class="wt-field">
            <div class="wt-field-head">
              <label class="wt-field-label">API Key</label>
              <span class="wt-field-hint">{{ hasKey ? '已安全保存' : '仅写入 SecretStore' }}</span>
            </div>
            <input
              v-model="secret"
              class="wt-field-input"
              :disabled="busy"
              type="password"
              autocomplete="new-password"
              autocapitalize="off"
              spellcheck="false"
              maxlength="4096"
              :placeholder="hasKey ? '已安全保存；输入新密钥可替换' : '粘贴 API Key'"
            />
          </div>

          <div class="info-box">
            安全策略：密钥由 Host 加密存储且不回显至界面；保存成功后输入框自动清空。若保存失败，已填写字段与遮蔽状态密钥保留原位便于重试。
          </div>

          <div v-if="message" class="ok-box" role="status">{{ message }}</div>

          <div v-if="error" class="tr-err-box" role="alert">
            <div class="tr-err-head">
              <span class="tr-err-title">⚠ {{ lastActionWasTest ? '连接测试或保存失败' : '保存失败' }}</span>
            </div>
            <div class="tr-err-desc">{{ error }}</div>
            <div class="tr-err-actions">
              <button type="button" class="wt-btn-pri is-sm" :disabled="busy" @click="save(lastActionWasTest)">
                <RotateCcw :size="13" />重试{{ lastActionWasTest ? '测试' : '保存' }}
              </button>
            </div>
          </div>
        </template>
      </div>

      <footer v-if="selected" class="ts-drawer-foot">
        <button type="button" class="wt-btn-sec" :disabled="busy" @click="save(false)">保存并使用</button>
        <button type="button" class="wt-btn-pri" :disabled="busy" @click="save(true)">
          {{ busy ? '正在处理…' : '保存并测试连接' }}
        </button>
      </footer>
    </aside>
  </div>
</template>

<style scoped>
.drawer-scrim {
  position: fixed;
  inset: 0;
  z-index: 60;
  background: var(--scrim);
  backdrop-filter: blur(2px);
  display: flex;
  justify-content: flex-end;
}
.ts-drawer {
  width: min(390px, 100%);
  height: 100%;
  background: var(--bg-drawer);
  border-left: 1px solid var(--card-border);
  box-shadow: -16px 0 44px rgba(0, 0, 0, 0.45);
  display: flex;
  flex-direction: column;
  min-width: 0;
}
.ts-drawer-head {
  padding: 14px 18px;
  border-bottom: 1px solid var(--divider);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-shrink: 0;
}
.drawer-title-group {
  display: flex;
  align-items: center;
  gap: 10px;
  min-width: 0;
}
.drawer-badge {
  width: 34px;
  height: 34px;
  border-radius: 9px;
  background: var(--accent-soft);
  color: var(--accent-text);
  display: flex;
  align-items: center;
  justify-content: center;
  font-weight: 700;
  font-size: 12.5px;
  flex-shrink: 0;
}
.drawer-title-copy {
  min-width: 0;
}
.drawer-title-copy h2 {
  margin: 0;
  font-size: 15px;
  font-weight: 600;
  color: var(--text-primary);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.drawer-title-copy p {
  margin: 2px 0 0;
  font-size: 12px;
  color: var(--text-secondary);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.drawer-close-btn {
  width: 30px;
  height: 28px;
  border: 0;
  border-radius: 8px;
  background: var(--bg-pill);
  color: var(--text-secondary);
  display: inline-flex;
  align-items: center;
  justify-content: center;
  cursor: pointer;
  flex-shrink: 0;
}
.drawer-close-btn:hover {
  background: var(--bg-hover);
  color: var(--text-primary);
}
.ts-drawer-body {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  padding: 16px 18px;
  display: flex;
  flex-direction: column;
  gap: 14px;
}
.ts-drawer-foot {
  padding: 12px 18px;
  border-top: 1px solid var(--divider);
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: flex-end;
  gap: 8px;
  flex-shrink: 0;
}
.wt-field {
  display: flex;
  flex-direction: column;
  gap: 6px;
  min-width: 0;
}
.wt-field-head {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: 8px;
  flex-wrap: wrap;
}
.wt-field-label {
  font-size: 13px;
  font-weight: 500;
  color: var(--text-primary);
}
.wt-field-hint {
  font-size: 12px;
  color: var(--text-secondary);
}
.wt-field-input {
  width: 100%;
  height: 36px;
  padding: 0 12px;
  border-radius: var(--r-ctrl);
  background: var(--bg-subcard);
  border: 1px solid var(--input-border);
  color: var(--text-primary);
  font-size: 13px;
  outline: none;
}
.wt-field-input:focus {
  border-color: var(--accent);
}
.wt-mono {
  font-family: var(--wt-mono);
  font-variant-numeric: tabular-nums;
}
.seg-ctrl {
  display: inline-flex;
  width: 100%;
  padding: 3px;
  border-radius: var(--r-ctrl);
  background: var(--bg-pill);
  border: 1px solid var(--card-border);
  gap: 2px;
}
.seg-opt {
  flex: 1;
  height: 28px;
  padding: 0 10px;
  border: 0;
  border-radius: calc(var(--r-ctrl) - 2px);
  background: transparent;
  color: var(--text-secondary);
  font-size: 12.5px;
  cursor: pointer;
}
.seg-opt.is-active {
  background: var(--accent-soft);
  color: var(--accent-text);
  font-weight: 600;
}
.wt-select {
  position: relative;
  min-width: 0;
}
.wt-select-trigger {
  height: 36px;
  padding: 0 10px;
  border-radius: var(--r-ctrl);
  background: var(--bg-subcard);
  border: 1px solid var(--input-border);
  color: var(--text-primary);
  font-size: 13px;
  display: inline-flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  cursor: pointer;
}
.wt-select-trigger.is-full {
  width: 100%;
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
  width: 100%;
  max-height: 220px;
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
.wt-select-opt {
  width: 100%;
  min-height: 31px;
  padding: 5px 10px;
  border: 0;
  border-radius: calc(var(--r-ctrl) - 2px);
  background: transparent;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  font-size: 12.5px;
  color: var(--text-primary);
  text-align: left;
  cursor: pointer;
}
.wt-select-opt:hover {
  background: var(--bg-hover);
}
.wt-select-opt.is-selected {
  background: var(--accent-soft);
  color: var(--accent-text);
  font-weight: 600;
}
.info-box {
  padding: 10px 12px;
  border-radius: var(--r-ctrl);
  background: var(--bg-subcard);
  border: 1px solid var(--card-border);
  font-size: 12px;
  color: var(--text-secondary);
  line-height: 1.55;
}
.ok-box {
  padding: 10px 12px;
  border-radius: var(--r-ctrl);
  background: rgba(74, 222, 128, 0.1);
  border: 1px solid rgba(74, 222, 128, 0.35);
  color: var(--good);
  font-size: 12.5px;
  line-height: 1.5;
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
.tr-err-title {
  font-weight: 600;
  color: var(--danger);
}
.tr-err-desc {
  color: var(--text-secondary);
  font-size: 12px;
}
.tr-err-actions {
  display: flex;
  gap: 6px;
}
.wt-btn-pri,
.wt-btn-sec {
  height: 32px;
  padding: 0 13px;
  border-radius: var(--r-ctrl);
  font-size: 12.5px;
  display: inline-flex;
  align-items: center;
  gap: 6px;
  cursor: pointer;
  white-space: nowrap;
}
.wt-btn-pri {
  border: 0;
  background: var(--accent);
  color: var(--accent-ink);
  font-weight: 600;
}
.wt-btn-pri.is-sm {
  height: 26px;
  padding: 0 10px;
  font-size: 12px;
}
.wt-btn-pri:hover:not(:disabled) {
  background: var(--accent-hover);
}
.wt-btn-sec {
  background: var(--bg-pill);
  color: var(--text-primary);
  border: 1px solid var(--card-border);
}
.wt-btn-sec:hover:not(:disabled) {
  background: var(--bg-hover);
}
.wt-btn-pri:disabled,
.wt-btn-sec:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}
.catalog-sections {
  display: flex;
  flex-direction: column;
  gap: 16px;
}
.catalog-section h3 {
  margin: 0 0 8px;
  font-size: 13px;
  color: var(--text-secondary);
}
.catalog {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 8px;
}
.catalog-option {
  padding: 10px 12px;
  border-radius: var(--r-ctrl);
  border: 1px solid var(--card-border);
  background: var(--bg-card);
  color: var(--text-primary);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  cursor: pointer;
  text-align: left;
}
.catalog-option:hover {
  background: var(--bg-hover);
}
.catalog-option.selected {
  border-color: var(--accent);
  background: var(--accent-soft);
}
.catalog-option-name {
  font-size: 13px;
  font-weight: 600;
}
.catalog-option-action {
  font-size: 11.5px;
  color: var(--text-secondary);
}
.truncate {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
</style>
