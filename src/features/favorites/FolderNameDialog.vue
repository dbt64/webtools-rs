<script setup lang="ts">
import { ref } from 'vue'
import { X } from '@lucide/vue'
import { useFavoriteDialogFocus } from './dialog-focus'

const props = defineProps<{ saving?: boolean; error?: string; initialName?: string; dialogTitle?: string; submitLabel?: string }>()
const emit = defineEmits<{ save: [name: string]; cancel: [] }>()
const name = ref(props.initialName ?? '')
const dialog = ref<HTMLFormElement | null>(null)
const nameInput = ref<HTMLInputElement | null>(null)
const trapFocus = useFavoriteDialogFocus(dialog, nameInput)

function cancel(): void {
  if (!props.saving) emit('cancel')
}

function submit(): void {
  const value = name.value.trim()
  if (value && !props.saving) emit('save', value)
}
</script>

<template>
  <div class="dialog-backdrop modal-scrim" @click.self="cancel">
    <form ref="dialog" class="editor-dialog wt-modal folder-name-dialog" role="dialog" aria-modal="true" aria-labelledby="folder-dialog-title" @submit.prevent="submit" @keydown="trapFocus" @keydown.esc.stop.prevent="cancel">
      <div class="dialog-heading wt-modal-head">
        <h2 id="folder-dialog-title" class="wt-modal-title">{{ dialogTitle ?? '新建收藏夹' }}</h2>
        <button type="button" class="icon-button" aria-label="关闭" :disabled="saving" @click="cancel"><X :size="15" /></button>
      </div>
      <div class="wt-modal-body">
        <label class="field-label wt-field">
          <span class="folder-name-field-heading wt-field-head">
            <span class="wt-field-label">收藏夹名称</span>
            <small class="wt-field-hint">最多 80 字符</small>
          </span>
          <input ref="nameInput" v-model="name" class="wt-field-input" maxlength="80" :disabled="saving" placeholder="例如：开发手册、设计灵感" />
        </label>
        <p v-if="error" class="inline-error" role="alert">{{ error }}</p>
      </div>
      <div class="dialog-actions wt-modal-foot">
        <button type="button" class="secondary-button wt-btn-ghost" :disabled="saving" @click="cancel">取消</button>
        <button type="submit" class="primary-button wt-btn-pri" :disabled="!name.trim() || saving">{{ saving ? '正在保存…' : submitLabel ?? '创建收藏夹' }}</button>
      </div>
    </form>
  </div>
</template>

<style scoped>
.folder-name-dialog {
  width: min(400px, 100%);
}
</style>
