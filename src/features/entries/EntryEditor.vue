<script setup lang="ts">
import { computed, reactive, ref } from 'vue'
import { Check, RefreshCw, X } from '@lucide/vue'
import type { BookmarkFolder, WebsiteEntry, WebsiteSaveInput } from '@/shared/domain'
import Favicon from '../bookmarks/Favicon.vue'
import { resolveFaviconDataUrl } from '../bookmarks/favicon-rasterizer'
import { useFavoriteDialogFocus } from '../favorites/dialog-focus'

const props = defineProps<{
  entry?: WebsiteEntry
  folders: BookmarkFolder[]
  initialFolderIds?: string[]
  saving?: boolean
  error?: string
}>()
const emit = defineEmits<{ save: [value: WebsiteSaveInput]; cancel: [] }>()
const form = reactive({ name: props.entry?.name ?? '', url: props.entry?.url ?? '', description: props.entry?.description ?? '' })
const favicon = ref(props.entry?.favicon)
const folderIds = ref([...(props.entry?.folderIds ?? props.initialFolderIds ?? [])])
const fetchedTitle = ref('')
const metadataLoading = ref(false)
const metadataMessage = ref('')
const submitting = ref(false)
const busy = computed(() => Boolean(props.saving) || submitting.value)
const valid = computed(() => form.url.trim().length > 0)
const dialog = ref<HTMLFormElement | null>(null)
const urlInput = ref<HTMLInputElement | null>(null)
const trapFocus = useFavoriteDialogFocus(dialog, urlInput)
let loadedUrl = props.entry?.favicon ? props.entry.url.trim() : ''
let metadataGeneration = 0
let pending: { url: string; request: Promise<void> } | null = null

function cancel(): void {
  if (!busy.value) emit('cancel')
}

function resetMetadata(): void {
  metadataGeneration += 1
  favicon.value = form.url.trim() === props.entry?.url.trim() ? props.entry?.favicon : undefined
  fetchedTitle.value = ''
  metadataMessage.value = ''
  metadataLoading.value = false
  loadedUrl = ''
  pending = null
}

async function requestMetadata(url: string, generation: number): Promise<void> {
  if (generation !== metadataGeneration) return
  metadataLoading.value = true
  metadataMessage.value = ''
  try {
    const result = await window.desktop.fetchWebsiteMetadata(url)
    if (generation !== metadataGeneration) return
    if (result.ok) {
      const resolvedFavicon = await resolveFaviconDataUrl(result.data)
      if (generation !== metadataGeneration) return
      fetchedTitle.value = result.data.title ?? ''
      if (!props.entry && !form.name.trim() && fetchedTitle.value) form.name = fetchedTitle.value
      if (resolvedFavicon) favicon.value = resolvedFavicon
      metadataMessage.value = result.data.title && resolvedFavicon
        ? '已读取网站标题与图标'
        : result.data.title
          ? '已读取网站标题，未获取到网站图标'
          : resolvedFavicon
            ? '已读取网站图标'
            : '未获取到网站图标，将使用首字显示'
    } else {
      metadataMessage.value = result.error.message
    }
  } catch {
    if (generation === metadataGeneration) metadataMessage.value = '暂时无法读取网站信息，可继续手动填写。'
  } finally {
    if (generation === metadataGeneration) {
      loadedUrl = url
      pending = null
      metadataLoading.value = false
    }
  }
}

function fetchMetadata(force = false): Promise<void> | undefined {
  const url = form.url.trim()
  if (!url) return
  if (pending?.url === url) return pending.request
  if (!force && loadedUrl === url) return
  const generation = ++metadataGeneration
  const request = Promise.resolve().then(() => requestMetadata(url, generation))
  pending = { url, request }
  return request
}

async function submit(): Promise<void> {
  if (!valid.value || busy.value) return
  submitting.value = true
  try {
    const targetUrl = form.url.trim()
    if (pending?.url === targetUrl) await pending.request
    const urlChanged = props.entry ? targetUrl !== props.entry.url.trim() : true
    if (loadedUrl !== targetUrl && (!favicon.value || urlChanged || (!props.entry && !form.name.trim() && !fetchedTitle.value))) {
      await fetchMetadata()
    }
    let name = form.name.trim() || fetchedTitle.value
    if (!name) {
      try { name = new URL(form.url).hostname.replace(/^www\./i, '') } catch { name = targetUrl }
    }
    const icon = urlChanged ? (favicon.value ?? (props.entry ? null : undefined))
      : favicon.value === props.entry?.favicon ? undefined : favicon.value
    emit('save', { id: props.entry?.id, name, url: targetUrl, description: form.description.trim(), favicon: icon, folderIds: folderIds.value })
  } finally {
    submitting.value = false
  }
}
</script>

<template>
  <div class="dialog-backdrop modal-scrim" @click.self="cancel">
    <form ref="dialog" class="editor-dialog wt-modal website-editor-dialog" role="dialog" aria-modal="true" aria-labelledby="website-editor-title" @submit.prevent="submit" @keydown="trapFocus" @keydown.esc.stop.prevent="cancel">
      <div class="dialog-heading wt-modal-head">
        <h2 id="website-editor-title" class="wt-modal-title">{{ entry ? '编辑网址' : '添加网址' }}</h2>
        <button type="button" class="icon-button" aria-label="关闭" :disabled="busy" @click="cancel"><X :size="15" /></button>
      </div>
      <div class="wt-modal-body">
        <div class="field-label wt-field">
          <div class="website-field-heading wt-field-head">
            <label class="wt-field-label" for="website-editor-url">网址 URL</label>
            <button type="button" class="text-button link-action" :disabled="busy || metadataLoading || !valid" @click="fetchMetadata(true)"><RefreshCw :size="12" />{{ metadataLoading ? '正在获取…' : '自动读取标题与图标' }}</button>
          </div>
          <input id="website-editor-url" ref="urlInput" v-model="form.url" class="wt-field-input wt-mono" :disabled="busy" inputmode="url" placeholder="https://example.com" @input="resetMetadata" @blur="fetchMetadata()" />
          <div class="website-favicon-preview-row">
            <span class="website-favicon-preview-box"><Favicon :url="form.url.trim() || 'https://example.com'" :favicon="favicon" /></span>
            <p class="metadata-status wt-field-hint" role="status">{{ metadataLoading ? '正在读取网站标题和图标…' : metadataMessage || (favicon ? '已获取网站图标' : '未获取到图标时将使用首字显示') }}</p>
          </div>
        </div>
        <label class="field-label wt-field"><span class="wt-field-label">显示名称</span><input v-model="form.name" class="wt-field-input" :disabled="busy" maxlength="120" placeholder="输入或自动读取名称" /></label>
        <label class="field-label wt-field"><span class="wt-field-label">备注说明（可选）</span><input v-model="form.description" class="wt-field-input" :disabled="busy" maxlength="1000" placeholder="帮助你快速记起它的用途" /></label>
        <fieldset v-if="folders.length" class="website-folder-chips wt-field" :disabled="busy">
          <div class="wt-field-head">
            <legend class="wt-field-label">归属收藏夹</legend>
            <span class="wt-field-hint">点击标签快速加入或取消</span>
          </div>
          <div class="folder-chip-grid">
            <label v-for="folder in folders" :key="folder.id" class="website-folder-chip folder-chip" :class="{ 'is-picked': folderIds.includes(folder.id) }">
              <input v-model="folderIds" type="checkbox" :value="folder.id" />
              <Check v-if="folderIds.includes(folder.id)" :size="12" /><span>{{ folder.name }}</span>
            </label>
          </div>
        </fieldset>
        <p v-if="error" class="inline-error" role="alert">{{ error }}</p>
      </div>
      <div class="dialog-actions wt-modal-foot">
        <button type="button" class="secondary-button wt-btn-ghost" :disabled="busy" @click="cancel">取消</button>
        <button type="submit" class="primary-button wt-btn-pri" :disabled="!valid || busy">{{ busy ? '正在保存…' : '保存网址' }}</button>
      </div>
    </form>
  </div>
</template>

<style scoped>
.website-editor-dialog {
  width: min(460px, 100%);
}
.website-field-heading {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  justify-content: space-between;
  gap: 4px 8px;
}
.website-favicon-preview-row {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 7px 10px;
  border: 1px solid var(--input-border);
  border-radius: 8px;
  background: var(--bg-subcard);
}
.website-favicon-preview-box {
  display: grid;
  width: 26px;
  height: 26px;
  flex: 0 0 auto;
  place-items: center;
}
.website-favicon-preview-box :deep(.favicon-image),
.website-favicon-preview-box :deep(.favicon-fallback) {
  width: 26px;
  height: 26px;
  border-radius: 6px;
  font-size: 11px;
}
.metadata-status {
  margin: 0;
  color: var(--text-secondary);
  font-size: 12px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.website-folder-chips {
  margin: 0;
  padding: 0;
  border: 0;
  min-inline-size: 0;
}
.website-folder-chips legend {
  padding: 0;
}
.folder-chip-grid {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}
.website-folder-chip {
  position: relative;
  height: 30px;
  padding: 0 11px;
  border-radius: 999px;
  background: var(--bg-subcard);
  border: 1px solid var(--input-border);
  font-size: 12.5px;
  font-weight: 400;
  color: var(--text-secondary);
  display: inline-flex;
  align-items: center;
  gap: 5px;
  cursor: pointer;
  max-width: 100%;
}
.website-folder-chip:hover {
  background: var(--bg-hover);
  color: var(--text-primary);
}
.website-folder-chip span {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.website-folder-chip input {
  position: absolute;
  width: 1px;
  height: 1px;
  opacity: 0;
}
.website-folder-chip.is-picked,
.website-folder-chip:has(input:checked) {
  background: var(--accent-soft);
  border-color: var(--accent);
  color: var(--accent-text);
  font-weight: 600;
}
.website-folder-chip:has(input:focus-visible) {
  outline: 2px solid var(--accent);
  outline-offset: 2px;
}
</style>
