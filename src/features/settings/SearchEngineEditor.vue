<script setup lang="ts">
import { computed, nextTick, ref, watch } from 'vue'
import { Check, ChevronDown, ChevronUp, Eye, EyeOff, Pencil, Plus, Trash2, X } from '@lucide/vue'
import type { AppSettings, SearchEngine } from '@/shared/domain'

const props = defineProps<{ settings: AppSettings }>()
const emit = defineEmits<{ saved: [settings: AppSettings] }>()
const engines = ref<SearchEngine[]>([])
const saving = ref(false)
const error = ref('')
const editing = ref(false)
const editingId = ref<string>()
const name = ref('')
const template = ref('')
const dialog = ref<HTMLFormElement | null>(null)
const nameInput = ref<HTMLInputElement | null>(null)
const preview = computed(() => template.value.includes('%s') ? template.value.trim().replace('%s', 'WebTools') : '')
let editorTrigger: HTMLElement | null = null

watch(() => props.settings.searchEngines, (value) => { engines.value = value.map((engine) => ({ ...engine })).sort((a, b) => a.order - b.order) }, { immediate: true, deep: true })

async function persist(next: SearchEngine[], defaultId = props.settings.defaultSearchEngineId): Promise<void> {
  if (saving.value) return
  saving.value = true
  error.value = ''
  try {
    const searchEngines = next.map((engine) => ({
      id: engine.id,
      name: engine.name,
      template: engine.template,
      builtIn: engine.builtIn,
      enabled: engine.enabled,
      order: engine.order,
    }))
    const result = await window.desktop.updateSettings({ searchEngines, defaultSearchEngineId: defaultId })
    if (!result.ok) { error.value = result.error.message; return }
    emit('saved', result.data)
  } catch {
    error.value = '无法保存网页搜索设置，请检查本机数据后重试。'
  } finally { saving.value = false }
}

function openEditor(engine?: SearchEngine): void {
  editorTrigger = document.activeElement instanceof HTMLElement ? document.activeElement : null
  error.value = ''
  editingId.value = engine?.id
  name.value = engine?.name ?? ''
  template.value = engine?.template ?? ''
  editing.value = true
  void nextTick(() => nameInput.value?.focus())
}
function closeEditor(): void {
  if (saving.value) return
  editing.value = false
  error.value = ''
  void nextTick(() => editorTrigger?.focus())
}
function dialogKey(event: KeyboardEvent): void {
  if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); closeEditor(); return }
  if (event.key !== 'Tab') return
  const controls = [...(dialog.value?.querySelectorAll<HTMLElement>('button:not(:disabled), input:not(:disabled)') ?? [])]
  if (event.shiftKey && document.activeElement === controls[0]) { event.preventDefault(); controls.at(-1)?.focus() }
  else if (!event.shiftKey && document.activeElement === controls.at(-1)) { event.preventDefault(); controls[0]?.focus() }
}

async function saveEditor(): Promise<void> {
  const label = name.value.trim()
  const url = template.value.trim()
  if (!label || (url.match(/%s/g) ?? []).length !== 1) { error.value = '名称不能为空，搜索网址必须且只能包含一个 %s。'; return }
  const existing = engines.value.find(engine => engine.id === editingId.value)
  const item: SearchEngine = { id: existing?.id ?? `custom-${crypto.randomUUID()}`, name: label, template: url, builtIn: false, enabled: existing?.enabled ?? true, order: existing?.order ?? engines.value.length }
  const next = editingId.value ? engines.value.map((x) => x.id === editingId.value ? item : x) : [...engines.value, item]
  await persist(next)
  if (!error.value) closeEditor()
}

async function setDefault(id: string): Promise<void> { await persist(engines.value, id) }

async function toggle(engine: SearchEngine): Promise<void> {
  const next = engines.value.map((item) => item.id === engine.id ? { ...item, enabled: !item.enabled } : item)
  const nextDefault = engine.id === props.settings.defaultSearchEngineId && engine.enabled ? next.find((item) => item.enabled)?.id ?? engine.id : props.settings.defaultSearchEngineId
  await persist(next, nextDefault)
}

async function move(index: number, delta: number): Promise<void> {
  const next = [...engines.value]
  const target = index + delta
  if (target < 0 || target >= next.length) return
  ;[next[index], next[target]] = [next[target], next[index]]
  await persist(next.map((engine, order) => ({ ...engine, order })))
}

async function remove(engine: SearchEngine): Promise<void> {
  if (engine.builtIn) return
  const next = engines.value.filter((item) => item.id !== engine.id).map((item, order) => ({ ...item, order }))
  const nextDefault = props.settings.defaultSearchEngineId === engine.id ? next.find((item) => item.enabled)?.id ?? 'google' : props.settings.defaultSearchEngineId
  await persist(next, nextDefault)
}
</script>

<template>
  <section class="search-engine-group">
    <header class="engine-heading flex-row">
      <div class="row-copy">
        <h2 class="row-title">网页搜索引擎</h2>
        <p class="row-desc">在搜索框输入 <code class="wt-mono">?关键词</code>，使用默认引擎搜索网页。</p>
      </div>
      <div class="row-ctrl">
        <button type="button" class="wt-btn-soft secondary-button engine-add" :disabled="saving" @click="openEditor()"><Plus :size="14" />自定义引擎</button>
      </div>
    </header>
    <div class="engine-list">
      <article v-for="(engine, index) in engines" :key="engine.id" class="engine-row" :class="{ disabled: !engine.enabled }">
        <div class="engine-left">
          <span class="engine-logo">{{ [...engine.name][0]?.toLocaleUpperCase() ?? '?' }}</span>
          <span class="engine-copy">
            <strong>
              {{ engine.name }}
              <span v-if="settings.defaultSearchEngineId === engine.id && engine.enabled" class="pill-tag is-default-pill">默认</span>
              <span v-else-if="engine.builtIn" class="pill-tag is-builtin-pill">内置</span>
              <span v-else class="pill-tag is-builtin-pill">自定义</span>
            </strong>
            <code class="wt-mono truncate">{{ engine.template }}</code>
          </span>
        </div>
        <div class="engine-actions row-ctrl">
          <button v-if="engine.enabled && settings.defaultSearchEngineId !== engine.id" type="button" class="wt-btn-ghost engine-default" :disabled="saving" @click="setDefault(engine.id)">设为默认</button>
          <span v-else-if="!engine.enabled" class="engine-disabled-label">已停用</span>
          <button type="button" class="icon-button" :disabled="index === 0 || saving" aria-label="上移" title="上移" @click="move(index, -1)"><ChevronUp :size="15" /></button>
          <button type="button" class="icon-button" :disabled="index === engines.length - 1 || saving" aria-label="下移" title="下移" @click="move(index, 1)"><ChevronDown :size="15" /></button>
          <button type="button" class="icon-button" :disabled="saving" :aria-label="engine.enabled ? '停用搜索引擎' : '启用搜索引擎'" :title="engine.enabled ? '停用搜索引擎' : '启用搜索引擎'" @click="toggle(engine)"><Eye v-if="engine.enabled" :size="14" /><EyeOff v-else :size="14" /></button>
          <button v-if="!engine.builtIn" type="button" class="icon-button" :disabled="saving" aria-label="编辑搜索引擎" title="编辑搜索引擎" @click="openEditor(engine)"><Pencil :size="14" /></button>
          <button v-if="!engine.builtIn" type="button" class="icon-button danger" :disabled="saving" aria-label="删除搜索引擎" title="删除搜索引擎" @click="remove(engine)"><Trash2 :size="14" /></button>
        </div>
      </article>
    </div>
    <p v-if="error && !editing" class="inline-error" role="alert">{{ error }}</p>
    <div v-if="editing" class="dialog-backdrop modal-scrim" @click.self="closeEditor">
      <form ref="dialog" class="editor-dialog wt-modal engine-editor" role="dialog" aria-modal="true" aria-labelledby="engine-editor-title" @submit.prevent="saveEditor" @keydown="dialogKey">
        <div class="dialog-heading wt-modal-head">
          <h2 id="engine-editor-title" class="wt-modal-title">{{ editingId ? '编辑搜索引擎' : '添加自定义搜索引擎' }}</h2>
          <button type="button" class="icon-button" aria-label="关闭" :disabled="saving" @click="closeEditor"><X :size="15" /></button>
        </div>
        <div class="wt-modal-body">
          <label class="field-label wt-field"><span class="wt-field-label">搜索引擎名称</span><input ref="nameInput" v-model="name" class="wt-field-input" placeholder="例如 DuckDuckGo" :disabled="saving" /></label>
          <label class="field-label wt-field">
            <span class="wt-field-head">
              <span class="wt-field-label">搜索网址模板</span>
              <small class="wt-field-hint">需且仅需一个 <code class="wt-mono">%s</code></small>
            </span>
            <input v-model="template" class="wt-field-input wt-mono" placeholder="https://example.com/search?q=%s" :disabled="saving" />
          </label>
          <div v-if="preview" class="engine-preview info-box wt-mono">检索预览：{{ preview }}</div>
          <p v-if="error" class="inline-error" role="alert">{{ error }}</p>
        </div>
        <div class="dialog-actions wt-modal-foot">
          <button type="button" class="secondary-button wt-btn-ghost" :disabled="saving" @click="closeEditor">取消</button>
          <button type="submit" class="primary-button wt-btn-pri" :disabled="saving">{{ saving ? '保存中…' : '保存' }}</button>
        </div>
      </form>
    </div>
  </section>
</template>

<style scoped>
.search-engine-group {
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.engine-list {
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.engine-row {
  padding: 12px 15px;
  border-radius: var(--r-ctrl);
  background: var(--bg-card);
  border: 1px solid var(--card-border);
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 10px 14px;
}

.engine-row.disabled {
  opacity: 0.62;
}

.engine-left {
  display: flex;
  align-items: center;
  gap: 12px;
  min-width: 0;
  flex: 1 1 180px;
}

.engine-logo {
  display: flex;
  width: 26px;
  height: 26px;
  flex: 0 0 26px;
  align-items: center;
  justify-content: center;
  border-radius: 7px;
  color: var(--text-primary);
  background: var(--bg-pill);
  font-size: 11px;
  font-weight: 700;
}

.engine-copy {
  display: flex;
  flex-direction: column;
  min-width: 0;
  flex: 1;
  gap: 2px;
}

.engine-copy strong {
  display: flex;
  align-items: center;
  gap: 6px;
  color: var(--text-primary);
  font-size: 13.5px;
  font-weight: 500;
}

.is-default-pill {
  background: var(--accent-soft);
  color: var(--accent-text);
}

.is-builtin-pill {
  background: var(--bg-pill);
  color: var(--text-muted);
}

.engine-copy code {
  font-size: 11.5px;
  color: var(--text-muted);
}

.engine-default {
  color: var(--accent-text);
}

.engine-disabled-label {
  font-size: 12px;
  color: var(--text-muted);
  padding: 0 6px;
}

.engine-actions {
  gap: 3px;
}

.engine-preview {
  padding: 8px 11px;
  font-size: 12px;
  overflow-wrap: anywhere;
}
</style>
