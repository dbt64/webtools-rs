<script setup lang="ts">
import { computed, ref } from 'vue'
import { Check, Folder, FolderPlus, X } from '@lucide/vue'
import type { BookmarkFolder } from '@/shared/domain'
import { useFavoriteDialogFocus } from '../favorites/dialog-focus'

const props = defineProps<{
  folders: BookmarkFolder[]
  websiteName: string
  allowUnclassified?: boolean
  saving?: boolean
  error?: string
}>()
const emit = defineEmits<{ save: [input: { folderId?: string; newFolderName?: string }]; cancel: [] }>()
const selection = ref(props.folders[0]?.id ?? '__new__')
const newFolderName = ref('')
const isNewFolder = computed(() => selection.value === '__new__')
const valid = computed(() => !isNewFolder.value || newFolderName.value.trim().length > 0)
const dialog = ref<HTMLFormElement | null>(null)
const cancelButton = ref<HTMLButtonElement | null>(null)
const trapFocus = useFavoriteDialogFocus(dialog, cancelButton)

function cancel(): void {
  if (!props.saving) emit('cancel')
}

function submit(): void {
  if (!valid.value || props.saving) return
  if (isNewFolder.value) emit('save', { newFolderName: newFolderName.value.trim() })
  else emit('save', { folderId: selection.value === '__unclassified__' ? undefined : selection.value })
}
</script>

<template>
  <div class="dialog-backdrop modal-scrim" @click.self="cancel">
    <form ref="dialog" class="editor-dialog wt-modal bookmark-dialog" role="dialog" aria-modal="true" aria-labelledby="bookmark-dialog-title" @submit.prevent="submit" @keydown="trapFocus" @keydown.esc.stop.prevent="cancel">
      <div class="dialog-heading wt-modal-head">
        <h2 id="bookmark-dialog-title" class="wt-modal-title">移至收藏夹</h2>
        <button type="button" class="icon-button" aria-label="关闭" :disabled="saving" @click="cancel"><X :size="15" /></button>
      </div>
      <div class="wt-modal-body">
        <div class="bookmark-destination">
          <span>目标网址：</span>
          <strong class="truncate">{{ websiteName }}</strong>
        </div>
        <fieldset class="bookmark-choices pd-panel" :disabled="saving">
          <legend class="visually-hidden">选择收藏夹</legend>
          <label v-for="folder in folders" :key="folder.id" class="bookmark-choice bm-folder-row" :class="{ 'is-selected': selection === folder.id }">
            <input v-model="selection" type="radio" :value="folder.id" name="bookmark-destination" />
            <span class="bm-folder-left"><Folder :size="15" /><span class="truncate">{{ folder.name }}</span></span>
            <span class="bookmark-choice-mark bm-radio"><Check v-if="selection === folder.id" :size="11" /></span>
          </label>
          <label v-if="allowUnclassified" class="bookmark-choice bm-folder-row" :class="{ 'is-selected': selection === '__unclassified__' }">
            <input v-model="selection" type="radio" value="__unclassified__" name="bookmark-destination" />
            <span class="bm-folder-left"><Folder :size="15" /><span class="truncate">未分类</span></span>
            <span class="bookmark-choice-mark bm-radio"><Check v-if="selection === '__unclassified__'" :size="11" /></span>
          </label>
          <label class="bookmark-choice bm-folder-row new-bookmark-choice" :class="{ 'is-selected': isNewFolder }">
            <input v-model="selection" type="radio" value="__new__" name="bookmark-destination" />
            <span class="bm-folder-left"><FolderPlus :size="15" /><span class="truncate">新建收藏夹并移入</span></span>
            <span class="bookmark-choice-mark bm-radio"><Check v-if="isNewFolder" :size="11" /></span>
          </label>
        </fieldset>
        <label v-if="isNewFolder" class="field-label wt-field"><span class="wt-field-label">新收藏夹名称</span><input v-model="newFolderName" class="wt-field-input" maxlength="80" :disabled="saving" placeholder="例如：每日必看" /></label>
        <p v-if="selection === '__unclassified__'" class="bookmark-move-note info-box">移至未分类将从网址的所有收藏夹中移除。</p>
        <p v-if="error" class="inline-error" role="alert">{{ error }}</p>
      </div>
      <div class="dialog-actions wt-modal-foot">
        <button ref="cancelButton" type="button" class="secondary-button wt-btn-ghost" :disabled="saving" @click="cancel">取消</button>
        <button type="submit" class="primary-button wt-btn-pri" :disabled="!valid || saving">{{ saving ? '正在移动…' : '确定移入' }}</button>
      </div>
    </form>
  </div>
</template>

<style scoped>
.bookmark-dialog {
  width: min(420px, 100%);
}
.bookmark-destination {
  padding: 10px 13px;
  border-radius: var(--r-ctrl);
  background: var(--bg-subcard);
  border: 1px solid var(--card-border);
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
  font-size: 13px;
  color: var(--text-secondary);
}
.bookmark-destination strong {
  font-size: 13.5px;
  color: var(--text-primary);
  min-width: 0;
}
.bookmark-choices {
  display: flex;
  flex-direction: column;
  min-inline-size: 0;
  max-height: 224px;
  margin: 0;
  padding: 0;
  overflow-y: auto;
}
.visually-hidden {
  position: absolute;
  width: 1px;
  height: 1px;
  overflow: hidden;
  clip: rect(0, 0, 0, 0);
  white-space: nowrap;
}
.bm-folder-row {
  position: relative;
  width: 100%;
  min-height: 42px;
  padding: 8px 14px;
  border-bottom: 1px solid var(--divider);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  font-size: 13.5px;
  color: var(--text-primary);
  cursor: pointer;
}
.bm-folder-row:last-child {
  border-bottom: 0;
}
.bm-folder-row:hover {
  background: var(--menu-hover);
}
.bm-folder-row.is-selected,
.bm-folder-row:has(input:checked) {
  background: var(--accent-soft);
  color: var(--accent-text);
  font-weight: 600;
}
.bm-folder-left {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
  flex: 1;
}
.bm-folder-row input {
  position: absolute;
  top: 50%;
  left: 9px;
  width: 1px;
  height: 1px;
  opacity: 0;
}
.bm-folder-row:has(input:focus-visible) {
  outline: 2px solid var(--accent);
  outline-offset: -2px;
}
.new-bookmark-choice {
  color: var(--link-accent);
}
.bm-radio {
  width: 17px;
  height: 17px;
  border-radius: 999px;
  border: 1.5px solid var(--input-border);
  display: inline-flex;
  align-items: center;
  justify-content: center;
  flex-shrink: 0;
}
.bm-folder-row.is-selected .bm-radio,
.bm-folder-row:has(input:checked) .bm-radio {
  background: var(--accent);
  border-color: var(--accent);
  color: var(--accent-ink);
}
.bookmark-move-note {
  margin: 0;
}
</style>
