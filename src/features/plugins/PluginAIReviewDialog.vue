<script setup lang="ts">
import { nextTick, onBeforeUnmount, ref, watch } from 'vue'
import { CircleAlert, Send, X } from '@lucide/vue'
import type { IpcResult } from '../../shared/ipc.ts'
import type { PluginAIReviewDTO, PluginActionResult } from '../../shared/plugin-contracts.ts'

const props = defineProps<{ review: PluginAIReviewDTO | null }>()
const emit = defineEmits<{ completed: [result: IpcResult<PluginActionResult>]; cancelled: [] }>()
const dialog = ref<HTMLDialogElement | null>(null)
const cancelButton = ref<HTMLButtonElement | null>(null)
const busy = ref(false)
const error = ref('')
let previousFocus: HTMLElement | null = null

watch(() => props.review, async review => {
  error.value = ''
  if (review) {
    previousFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null
    await nextTick()
    const element = dialog.value
    if (element && !element.open) element.showModal()
    cancelButton.value?.focus()
  } else {
    if (dialog.value?.open) dialog.value.close()
    await nextTick()
    previousFocus?.focus()
    previousFocus = null
  }
}, { immediate: true })

async function cancel(): Promise<void> {
  const reviewId = props.review?.reviewId
  if (!reviewId || busy.value) return
  busy.value = true
  try { await window.desktop.plugins.cancelAIReview(reviewId) }
  finally { busy.value = false; emit('cancelled') }
}

async function confirm(): Promise<void> {
  const review = props.review
  if (!review || busy.value) return
  busy.value = true
  error.value = ''
  try {
    const result = await window.desktop.plugins.confirmAIReview(review.reviewId)
    if (result.ok) emit('completed', result)
    else error.value = result.error.code === 'USER_CONFIRMATION_REQUIRED'
      ? '此预览已失效或共享 AI 设置已变化。请关闭后重新检查完整请求。'
      : result.error.message
  } catch { error.value = '发送没有完成；请检查共享 AI 设置后重试。' }
  finally { busy.value = false }
}

function onCancel(event: Event): void { event.preventDefault(); void cancel() }
onBeforeUnmount(() => {
  if (props.review) void window.desktop.plugins.cancelAIReview(props.review.reviewId)
  if (dialog.value?.open) dialog.value.close()
})
</script>

<template>
  <dialog ref="dialog" class="plugin-review-dialog wt-modal is-wide" aria-labelledby="plugin-review-title" aria-describedby="plugin-review-description" @cancel="onCancel">
    <div v-if="review" class="plugin-review-shell">
      <header class="plugin-review-heading wt-modal-head">
        <div>
          <h2 id="plugin-review-title" class="wt-modal-title">发送前检查共享 AI 请求</h2>
          <p id="plugin-review-description" class="plugin-review-notice">以下完整消息将发送给当前共享 AI 提供方。插件不会获得 API Key 或 SecretStore 内容。</p>
        </div>
        <button type="button" class="icon-button" aria-label="取消并关闭预览" :disabled="busy" @click="cancel"><X :size="15" /></button>
      </header>
      <div class="wt-modal-body">
        <div class="ai-rev-meta-pill plugin-review-facts">
          <span>🔌 来源：<strong>{{ review.pluginName }}</strong> <span class="wt-mono">{{ review.version }}</span></span>
          <span>❖ 模型：<strong class="wt-mono">{{ review.providerName }} · {{ review.model }}</strong></span>
          <span class="wt-mono">{{ review.messageCount }} 条消息 · {{ review.characterCount }} 个字符</span>
        </div>
        <section class="plugin-review-messages" aria-label="将发送的完整消息">
          <article v-for="(message, index) in review.messages" :key="`${index}-${message.role}`" class="plugin-review-message ai-rev-msg">
            <div class="ai-rev-msg-head">
              <span class="pill-tag" :class="message.role === 'user' ? 'is-user-tag' : 'is-sys-tag'">{{ message.role === 'system' ? 'SYSTEM · 系统消息' : message.role === 'assistant' ? 'ASSISTANT · 助手消息' : 'USER · 用户消息' }}</span>
            </div>
            <pre class="ai-rev-pre">{{ message.content }}</pre>
          </article>
        </section>
        <p v-if="error" class="inline-error plugin-review-error" role="alert"><CircleAlert :size="15" />{{ error }}</p>
      </div>
      <footer class="plugin-review-actions wt-modal-foot">
        <button ref="cancelButton" type="button" class="secondary-button wt-btn-ghost" :disabled="busy" @click="cancel">取消</button>
        <button type="button" class="primary-button wt-btn-pri" :disabled="busy" @click="confirm"><Send :size="14" />{{ busy ? '正在发送…' : '确认并发送' }}</button>
      </footer>
    </div>
  </dialog>
</template>

<style scoped>
.plugin-review-dialog {
  width: min(680px, calc(100vw - 32px));
  max-height: min(88vh, 820px);
  padding: 0;
  border: 1px solid var(--card-border);
  border-radius: var(--r-card);
  color: var(--text-primary);
  background: var(--bg-drawer);
  box-shadow: var(--pop-shadow), 0 0 0 1px var(--divider);
}

.plugin-review-dialog::backdrop {
  background: var(--scrim);
  backdrop-filter: blur(3px);
}

.plugin-review-shell {
  display: flex;
  flex-direction: column;
  max-height: min(88vh, 820px);
}

.plugin-review-notice {
  margin: 3px 0 0;
  color: var(--text-secondary);
  font-size: 12px;
  line-height: 1.5;
}

.ai-rev-meta-pill {
  padding: 10px 13px;
  border-radius: var(--r-ctrl);
  background: var(--bg-subcard);
  border: 1px solid var(--card-border);
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 8px 14px;
  font-size: 12.5px;
  color: var(--text-secondary);
}

.ai-rev-meta-pill strong {
  color: var(--text-primary);
}

.plugin-review-messages {
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.ai-rev-msg {
  padding: 12px 14px;
  border-radius: var(--r-ctrl);
  background: var(--bg-card);
  border: 1px solid var(--card-border);
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.ai-rev-msg-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}

.is-sys-tag {
  background: var(--bg-pill);
  color: var(--text-secondary);
}

.is-user-tag {
  background: var(--accent-soft);
  color: var(--accent-text);
}

.ai-rev-pre {
  margin: 0;
  font-family: var(--wt-mono);
  font-size: 12.5px;
  line-height: 1.6;
  color: var(--text-primary);
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}

.plugin-review-error {
  display: flex;
  align-items: flex-start;
  gap: 7px;
  margin: 0;
}
</style>
