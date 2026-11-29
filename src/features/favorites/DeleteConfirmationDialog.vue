<script setup lang="ts">
import { ref } from 'vue'
import { Trash2, X } from '@lucide/vue'
import { useFavoriteDialogFocus } from './dialog-focus'

const props = defineProps<{ title: string; message: string; note?: string; saving: boolean; error: string }>()
const emit = defineEmits<{ confirm: []; cancel: [] }>()
const dialog = ref<HTMLFormElement | null>(null)
const cancelButton = ref<HTMLButtonElement | null>(null)
const trapFocus = useFavoriteDialogFocus(dialog, cancelButton)

function cancel(): void {
  if (!props.saving) emit('cancel')
}
</script>

<template>
  <div class="dialog-backdrop modal-scrim" @click.self="cancel">
    <form ref="dialog" class="editor-dialog wt-modal delete-confirmation-dialog" role="alertdialog" aria-modal="true" aria-labelledby="delete-dialog-title" :aria-describedby="note ? 'delete-dialog-message delete-dialog-note' : 'delete-dialog-message'" @submit.prevent="!saving && emit('confirm')" @keydown="trapFocus" @keydown.esc.stop.prevent="cancel">
      <div class="dialog-heading wt-modal-head">
        <h2 id="delete-dialog-title" class="wt-modal-title">{{ title }}</h2>
        <button type="button" class="icon-button" aria-label="关闭" :disabled="saving" @click="cancel"><X :size="15" /></button>
      </div>
      <div class="wt-modal-body">
        <p id="delete-dialog-message">{{ message }}</p>
        <div v-if="note" id="delete-dialog-note" class="info-box">{{ note }}</div>
        <p v-if="error" class="inline-error" role="alert">{{ error }}</p>
      </div>
      <div class="dialog-actions wt-modal-foot">
        <button ref="cancelButton" type="button" class="secondary-button wt-btn-sec" :disabled="saving" @click="cancel">取消</button>
        <button type="submit" class="primary-button wt-btn-danger-solid delete-action" :disabled="saving"><Trash2 :size="14" />{{ saving ? '正在删除…' : '确认删除' }}</button>
      </div>
    </form>
  </div>
</template>

<style scoped>
.delete-confirmation-dialog {
  width: min(400px, 100%);
}
#delete-dialog-message {
  margin: 0;
  font-size: 13.5px;
  color: var(--text-primary);
  line-height: 1.6;
  overflow-wrap: anywhere;
}
#delete-dialog-note {
  margin: 0;
  overflow-wrap: anywhere;
}
</style>
