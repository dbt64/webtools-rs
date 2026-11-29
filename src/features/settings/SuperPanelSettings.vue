<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { Check, ChevronDown } from '@lucide/vue'
import { DEFAULT_SUPER_PANEL_SETTINGS, type SuperPanelSettings, type SuperPanelSettingsStatus } from '@/shared/super-panel-settings'
type SuperPanelMouseButton = SuperPanelSettings['mouseButton']

const props = defineProps<{ focusRequestId?: string }>()
const section = ref<HTMLElement | null>(null)
const state = ref<SuperPanelSettingsStatus | null>(null)
const draft = ref<SuperPanelSettings>({ ...DEFAULT_SUPER_PANEL_SETTINGS })
const loading = ref(true)
const saving = ref(false)
const message = ref('')
const feedbackError = ref(false)
const mouseSelectOpen = ref(false)
const mouseSelectRoot = ref<HTMLElement | null>(null)
const mouseLabels: Record<SuperPanelMouseButton, string> = { middle: '鼠标中键', xbutton1: '鼠标侧键 1 / 后退键', xbutton2: '鼠标侧键 2 / 前进键' }
const mouseOptions = Object.entries(mouseLabels) as [SuperPanelMouseButton, string][]
const statusLabels = { registered: '已启用', failed: '触发器未就绪', disabled: '已禁用' }
const dirty = computed(() => !!state.value && Object.entries(draft.value).some(([key, value]) => value !== state.value!.settings[key as keyof SuperPanelSettings]))
const activeDescription = computed(() => {
  const active = state.value?.activeTrigger
  return active ? mouseLabels[active.mouseButton] + (active.gesture === 'press' ? ' · 按下' : ' · 长按 ' + active.holdMilliseconds + ' ms') : ''
})
let mounted = false
let request = 0
let unsubscribe: (() => void) | undefined

function pickMouseButton(value: SuperPanelMouseButton): void {
  draft.value.mouseButton = value
  mouseSelectOpen.value = false
}

function closeMouseSelectOnOutside(event: PointerEvent): void {
  if (mouseSelectOpen.value && event.target instanceof Node && !mouseSelectRoot.value?.contains(event.target)) {
    mouseSelectOpen.value = false
  }
}

function handleMouseSelectKeydown(event: KeyboardEvent): void {
  if (event.key === 'Escape' && mouseSelectOpen.value) {
    event.preventDefault()
    event.stopPropagation()
    mouseSelectOpen.value = false
  }
}

function receive(value: SuperPanelSettingsStatus): void {
  const keepDraft = dirty.value
  state.value = value
  if (!keepDraft) draft.value = { ...value.settings }
  message.value = value.error ?? ''
  feedbackError.value = value.error !== null
}
async function refresh(): Promise<void> {
  if (saving.value) return
  loading.value = state.value === null
  const id = ++request
  try {
    const result = await window.desktop.superPanel.get()
    if (!mounted || id !== request) return
    if (result.ok) receive(result.data)
    else { state.value = null; message.value = result.error.message; feedbackError.value = true }
  } catch { if (mounted && id === request) { state.value = null; message.value = '无法读取 NativeHost 的 Super Panel 设置。'; feedbackError.value = true } }
  finally { if (mounted && id === request) loading.value = false }
}
async function apply(): Promise<void> {
  if (saving.value || !state.value) return
  saving.value = true
  const id = ++request
  try {
    const result = await window.desktop.superPanel.update({ ...draft.value })
    if (!mounted || id !== request) return
    if (!result.ok) { message.value = result.error.message; feedbackError.value = true; return }
    state.value = result.data
    message.value = result.data.error ?? '设置已应用。'
    feedbackError.value = result.data.error !== null
    if (result.data.error === null) draft.value = { ...result.data.settings }
  } catch { if (mounted) { message.value = '无法应用设置，请检查 NativeHost 连接。'; feedbackError.value = true } }
  finally { if (mounted) saving.value = false }
}
function cancel(): void { if (state.value) draft.value = { ...state.value.settings }; message.value = state.value?.error ?? ''; feedbackError.value = !!state.value?.error }
function defaults(): void { draft.value = { ...DEFAULT_SUPER_PANEL_SETTINGS }; message.value = '默认设置待应用。'; feedbackError.value = false }
async function focusSection(): Promise<void> {
  if (!props.focusRequestId) return
  await nextTick()
  if (!mounted) return
  section.value?.scrollIntoView({ block: 'start' })
  section.value?.focus({ preventScroll: true })
}
watch(() => props.focusRequestId, () => { void focusSection() })
onMounted(() => {
  mounted = true
  unsubscribe = window.desktop.superPanel.onChanged(status => { if (mounted) { if (!saving.value) ++request; loading.value = false; receive(status) } })
  window.addEventListener('focus', refresh)
  document.addEventListener('pointerdown', closeMouseSelectOnOutside)
  void refresh(); void focusSection()
})
onBeforeUnmount(() => {
  mounted = false; ++request; unsubscribe?.()
  window.removeEventListener('focus', refresh)
  document.removeEventListener('pointerdown', closeMouseSelectOnOutside)
})
defineExpose({ hasPendingChanges: dirty, busy: saving })
</script>

<template>
  <div ref="section" class="super-panel-settings sec-stack" tabindex="-1" aria-label="Super Panel 设置" @keydown="handleMouseSelectKeydown">
    <p v-if="loading" class="settings-note" role="status">正在读取 NativeHost 状态…</p>
    <template v-if="state">
      <section class="sec-block">
        <div class="flex-row">
          <div class="row-copy">
            <div class="sp-head-row">
              <h2 class="sec-h2">核心开关与触发</h2>
              <span class="pill-tag" :class="state.triggerStatus === 'registered' ? 'task-pill-ok' : state.triggerStatus === 'failed' ? 'task-pill-err' : 'is-disabled-pill'">
                {{ state.triggerStatus === 'registered' ? '● ' : '' }}{{ statusLabels[state.triggerStatus] }}<template v-if="activeDescription"> · {{ activeDescription }}</template>
              </span>
            </div>
            <p class="sec-sub">关闭后仅停用鼠标触发，Launcher 快捷键不受影响，托盘设置入口始终可用。</p>
          </div>
          <div class="row-ctrl">
            <button type="button" class="toggle-switch" :class="{ enabled: draft.enabled }" role="switch" aria-label="启用 Super Panel" :aria-checked="draft.enabled" :disabled="saving" @click="draft.enabled = !draft.enabled"><span /></button>
          </div>
        </div>

        <div class="flex-row shortcut-row mouse-binding">
          <div class="row-copy">
            <strong class="row-title">鼠标触发按键</strong>
            <small class="row-desc">长按未达到阈值时，保留原本的点击操作。</small>
          </div>
          <div ref="mouseSelectRoot" class="row-ctrl">
            <div class="wt-select sp-mouse-select" :class="{ 'is-open': mouseSelectOpen }">
              <button
                type="button"
                class="wt-select-trigger"
                aria-label="鼠标触发按键"
                aria-haspopup="listbox"
                :aria-expanded="mouseSelectOpen"
                :disabled="saving || !draft.enabled"
                @click="mouseSelectOpen = !mouseSelectOpen"
              >
                <span class="truncate">{{ mouseLabels[draft.mouseButton] }}</span>
                <ChevronDown :size="14" class="wt-select-chevron" />
              </button>
              <div v-if="mouseSelectOpen" class="wt-select-menu" role="listbox" aria-label="鼠标触发按键选项">
                <button
                  v-for="[val, label] in mouseOptions"
                  :key="val"
                  type="button"
                  role="option"
                  class="wt-select-opt"
                  :class="{ 'is-selected': draft.mouseButton === val }"
                  :aria-selected="draft.mouseButton === val"
                  @click="pickMouseButton(val)"
                >
                  <span>{{ label }}</span>
                  <Check v-if="draft.mouseButton === val" :size="14" />
                </button>
              </div>
            </div>
          </div>
        </div>

        <div class="flex-row shortcut-row">
          <div class="row-copy">
            <strong class="row-title">手势模式</strong>
          </div>
          <div class="gesture-options seg-ctrl" role="group" aria-label="手势模式">
            <button v-for="option in [{ id: 'press', label: '按下唤出' }, { id: 'hold', label: '长按唤出' }] as const" :key="option.id" type="button" class="seg-opt" :class="{ 'is-active': draft.gesture === option.id }" :aria-pressed="draft.gesture === option.id" :disabled="saving || !draft.enabled" @click="draft.gesture = option.id">{{ option.label }}</button>
          </div>
        </div>

        <div v-if="draft.gesture === 'hold'" class="flex-row shortcut-row">
          <label class="row-copy" for="super-panel-hold">
            <strong class="row-title">长按时间阈值</strong>
            <small class="row-desc">300 ms – 1500 ms</small>
          </label>
          <div class="panel-hold row-ctrl">
            <input id="super-panel-hold" v-model.number="draft.holdMilliseconds" type="range" min="300" max="1500" step="50" :disabled="saving || !draft.enabled" />
            <output class="wt-mono" for="super-panel-hold">{{ draft.holdMilliseconds }} ms</output>
          </div>
        </div>
      </section>

      <section class="sec-block">
        <h2 class="sec-h2">上下文智能翻译</h2>
        <div class="flex-row shortcut-row">
          <div class="row-copy">
            <strong class="row-title">英文选区自动翻译预览</strong>
            <small class="row-desc">唤出面板后，使用当前翻译服务预览符合条件的英文选区。</small>
          </div>
          <div class="row-ctrl">
            <button type="button" class="toggle-switch" :class="{ enabled: draft.autoTranslationPreview }" role="switch" aria-label="英文选区自动翻译预览" :aria-checked="draft.autoTranslationPreview" :disabled="saving || !draft.enabled" @click="draft.autoTranslationPreview = !draft.autoTranslationPreview"><span /></button>
          </div>
        </div>
        <details class="privacy-details">
          <summary>ⓘ 预览说明</summary>
          <p class="info-box">默认关闭。预览使用翻译设置中的目标语言，可能消耗服务额度或产生费用。链接、混合中文或超出服务限制的文本不会自动发送。</p>
        </details>
      </section>

      <div class="panel-settings-actions" :class="{ 'dirty-toast': dirty || saving }">
        <button type="button" class="secondary-button wt-btn-sec" :disabled="saving" @click="defaults">恢复默认设置</button>
        <div v-if="dirty || saving" class="row-ctrl">
          <button type="button" class="wt-btn-ghost secondary-button" :disabled="saving || !dirty" @click="cancel">恢复原样</button>
          <button type="button" class="primary-button wt-btn-pri" :disabled="saving" @click="apply">{{ saving ? '应用中…' : '应用到 NativeHost' }}</button>
        </div>
      </div>
    </template>
    <p v-if="message" :class="feedbackError ? 'inline-error' : 'settings-note'" :role="feedbackError ? 'alert' : 'status'">{{ message }}</p>
    <button v-if="!state && !loading" type="button" class="secondary-button wt-btn-sec" @click="refresh">重新读取状态</button>
  </div>
</template>

<style scoped>
.super-panel-settings {
  scroll-margin-top: 20px;
}

.super-panel-settings:focus {
  outline: none;
}

.sp-head-row {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}

.is-disabled-pill {
  background: var(--bg-pill);
  color: var(--text-muted);
}

.sp-mouse-select {
  min-width: 210px;
}

.panel-hold {
  width: min(240px, 100%);
  display: flex;
  align-items: center;
  gap: 10px;
}

.panel-hold input {
  flex: 1;
  margin: 0;
  accent-color: var(--accent);
}

.panel-hold output {
  font-size: 12px;
  color: var(--text-secondary);
  white-space: nowrap;
}

.privacy-details {
  color: var(--text-secondary);
  font-size: 12px;
}

.privacy-details summary {
  width: fit-content;
  cursor: pointer;
  color: var(--accent-text);
  font-weight: 500;
}

.privacy-details p {
  margin: 8px 0 0;
}

.panel-settings-actions {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
}
</style>
