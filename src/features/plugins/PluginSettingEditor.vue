<script setup lang="ts">
import { computed, nextTick, ref } from 'vue'
import { Check, ChevronDown, Save } from '@lucide/vue'
import type { PluginSetting, PluginSettingValue } from '../../shared/plugin-contracts.ts'

const props = defineProps<{ setting: PluginSetting; value: PluginSettingValue; error?: string; busy?: boolean; canSave?: boolean; idSuffix?: string; showSaveButton?: boolean }>()
const emit = defineEmits<{ 'update:value': [value: PluginSettingValue]; save: [] }>()
const inputId = computed(() => `plugin-setting-${props.setting.key}-${props.idSuffix ?? 'main'}`)
const enumOpen = ref(false)
const enumTrigger = ref<HTMLButtonElement | null>(null)
const enumOptions = ref<HTMLElement | null>(null)
function changed(event: Event): void {
  if (props.setting.type === 'text') emit('update:value', (event.target as HTMLInputElement).value)
  else if (props.setting.type === 'boolean') emit('update:value', (event.target as HTMLInputElement).checked)
  else emit('update:value', (event.target as HTMLInputElement).valueAsNumber)
}

function closeEnum(restoreFocus = false): void {
  enumOpen.value = false
  if (restoreFocus) enumTrigger.value?.focus()
}

function toggleEnum(): void {
  if (enumOpen.value) { closeEnum(); return }
  enumOpen.value = true
  void nextTick(() => {
    const choices = getEnumOptions()
    const current = choices.find(choice => choice.getAttribute('aria-selected') === 'true') ?? choices[0]
    current?.focus()
  })
}

function getEnumOptions(): HTMLButtonElement[] {
  return [...(enumOptions.value?.querySelectorAll<HTMLButtonElement>('button') ?? [])]
}

function chooseEnum(option: string): void {
  emit('update:value', option)
  closeEnum(true)
}

function handleEnumKeydown(event: KeyboardEvent): void {
  if (event.key === 'Escape') {
    event.preventDefault()
    event.stopPropagation()
    closeEnum(true)
    return
  }
  const choices = getEnumOptions()
  if (!choices.length || !['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) return
  event.preventDefault()
  const at = choices.findIndex(choice => choice === document.activeElement)
  const next = event.key === 'Home' ? 0 : event.key === 'End' ? choices.length - 1
    : (at + (event.key === 'ArrowDown' ? 1 : choices.length - 1)) % choices.length
  choices[next]?.focus()
}

function handleEnumFocusout(event: FocusEvent): void {
  const container = event.currentTarget as HTMLElement
  if (event.relatedTarget instanceof Node) {
    if (!container.contains(event.relatedTarget)) closeEnum()
    return
  }
  void nextTick(() => { if (!container.contains(document.activeElement)) closeEnum() })
}
</script>

<template>
  <div class="plugin-setting-editor decl-setting-row">
    <div class="row-copy">
      <label v-if="setting.type === 'text'" :for="inputId" class="plugin-setting-label row-title">{{ setting.label }}</label>
      <label v-else-if="setting.type === 'enum'" :id="`${inputId}-label`" :for="inputId" class="plugin-setting-label row-title">{{ setting.label }}</label>
      <label v-else-if="setting.type === 'number'" :for="inputId" class="plugin-setting-label row-title">{{ setting.label }}</label>
      <label v-else :for="inputId" class="plugin-setting-label row-title">{{ setting.label }}</label>
      <div v-if="setting.type === 'text'" class="row-desc">最多 {{ setting.maxLength }} 个字符</div>
      <div v-else-if="setting.type === 'number'" class="row-desc">允许范围：{{ setting.min }} 至 {{ setting.max }}</div>
      <small v-if="error" class="plugin-field-error" role="alert">{{ error }}</small>
      <small v-else-if="!canSave" class="plugin-setting-readonly">没有声明可用的保存操作，此设置只读。</small>
    </div>

    <div class="row-ctrl">
      <div v-if="setting.type === 'boolean'" class="plugin-setting-boolean">
        <input :id="inputId" type="checkbox" role="switch" :checked="Boolean(value)" :disabled="!canSave || busy" :aria-invalid="Boolean(error)" @change="changed" />
      </div>
      <input v-else-if="setting.type === 'text'" :id="inputId" class="wt-input" type="text" :value="value" :maxlength="setting.maxLength" :disabled="!canSave || busy" :aria-invalid="Boolean(error)" @input="changed" />
      <div v-else-if="setting.type === 'enum'" class="plugin-setting-enum wt-select" :class="{ 'is-open': enumOpen }" @focusout="handleEnumFocusout">
        <button :id="inputId" ref="enumTrigger" type="button" class="plugin-setting-enum-trigger wt-select-trigger" aria-haspopup="listbox" :aria-expanded="enumOpen" :aria-controls="`${inputId}-options`" :aria-labelledby="`${inputId}-label ${inputId}-choice`" :aria-invalid="Boolean(error)" :disabled="!canSave || busy" @click="toggleEnum" @keydown.down.prevent="!enumOpen && toggleEnum()">
          <span :id="`${inputId}-choice`" class="truncate">{{ value }}</span><ChevronDown :size="14" class="wt-select-chevron" />
        </button>
        <div v-if="enumOpen" :id="`${inputId}-options`" ref="enumOptions" class="plugin-setting-options wt-select-menu" role="listbox" :aria-labelledby="`${inputId}-label`" @keydown="handleEnumKeydown">
          <button v-for="option in setting.options" :key="option" type="button" class="wt-select-opt" :class="{ 'is-selected': option === value }" role="option" :aria-selected="option === value" :disabled="!canSave || busy" tabindex="-1" @click="chooseEnum(option)"><span>{{ option }}</span><Check v-if="option === value" :size="14" /></button>
        </div>
      </div>
      <input v-else type="number" :id="inputId" class="wt-input wt-mono number-input" :value="value" :min="setting.min" :max="setting.max" step="any" :disabled="!canSave || busy" :aria-invalid="Boolean(error)" @input="changed" />
      <button v-if="canSave && showSaveButton !== false" type="button" class="secondary-button wt-btn-sec plugin-save-setting" :disabled="Boolean(busy) || Boolean(error)" @click="emit('save')"><Save :size="13" />{{ busy ? '保存中…' : '保存设置' }}</button>
    </div>
  </div>
</template>

<style scoped>
.decl-setting-row {
  padding: 13px 16px;
  border-bottom: 1px solid var(--divider);
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 12px 20px;
}

.decl-setting-row:last-child {
  border-bottom: 0;
}

.plugin-setting-label {
  display: block;
  cursor: pointer;
}

.plugin-setting-readonly,
.plugin-field-error {
  display: block;
  margin-top: 3px;
  color: var(--text-secondary);
  font-size: 12px;
}

.plugin-field-error {
  color: var(--danger);
}

.wt-input {
  width: min(240px, 100%);
  min-width: 160px;
}

.number-input {
  width: 110px;
  min-width: 90px;
  text-align: center;
}

.plugin-setting-editor [aria-invalid='true'] {
  border-color: var(--danger);
}

.plugin-setting-enum {
  min-width: 180px;
}

.plugin-setting-boolean input {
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

.plugin-setting-boolean input::before {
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

.plugin-setting-boolean input:checked {
  background: var(--accent);
  border-color: var(--accent);
}

.plugin-setting-boolean input:checked::before {
  left: 22px;
  background: var(--accent-ink);
}

.plugin-setting-boolean input:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}
</style>
