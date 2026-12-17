import { type ComputedRef, type Ref } from 'vue'
import type { TranslationLanguageCode, TranslationSourceLanguage } from '@/shared/translation-contracts.ts'
import type { Translation2TabSelection } from '@/shared/translation2-contracts.ts'
import {
  isTranslation2RequestCurrent,
  translation2ResultKey,
  type Translation2ViewState,
} from './translation2-view-model.ts'

export interface UseTranslationRequestOptions {
  state: Translation2ViewState
  sourceLanguage: Ref<TranslationSourceLanguage>
  targetLanguage: Ref<TranslationLanguageCode>
  selectedServiceValue: ComputedRef<string>
  activeTab: ComputedRef<Translation2TabSelection>
  canTranslate: ComputedRef<boolean>
  copied: Ref<boolean>
  openSelect: Ref<'src' | 'tgt' | 'srv' | null>
}

/** 管理翻译请求发送、取消、自动翻译防抖调度、签名去重及结果失效逻辑。 */
export function useTranslationRequest(options: UseTranslationRequestOptions) {
  const {
    state,
    sourceLanguage,
    targetLanguage,
    selectedServiceValue,
    activeTab,
    canTranslate,
    copied,
    openSelect,
  } = options

  let autoTranslateTimer: ReturnType<typeof window.setTimeout> | undefined
  let lastAutoTranslateSignature = ''
  let lastCompletedResultKey = ''

  function clearAutoTranslateTimer(): void {
    if (autoTranslateTimer !== undefined) {
      window.clearTimeout(autoTranslateTimer)
      autoTranslateTimer = undefined
    }
  }

  function cancelPendingTranslation(): void {
    clearAutoTranslateTimer()
    const request = state.request
    if (request) void window.translation2.cancel(request.id)
    state.request = null
    state.contentGeneration += 1
  }

  function invalidateResult(): void {
    cancelPendingTranslation()
    state.result = ''
    state.error = ''
    copied.value = false
  }

  function resultKey(): string {
    return translation2ResultKey(state.sourceText, sourceLanguage.value, targetLanguage.value, selectedServiceValue.value)
  }

  function translationSignature(): string {
    return JSON.stringify([
      state.openGeneration, state.contentGeneration, state.sourceText.trim(),
      sourceLanguage.value, targetLanguage.value, selectedServiceValue.value,
    ])
  }

  function scheduleAutoTranslate(reuseCompleted = false): void {
    if (reuseCompleted && state.result && lastCompletedResultKey === resultKey()) return
    invalidateResult()
    if (activeTab.value.kind !== 'webtools' || !canTranslate.value) return
    const signature = translationSignature()
    autoTranslateTimer = window.setTimeout(() => {
      autoTranslateTimer = undefined
      if (signature !== translationSignature() || !canTranslate.value || signature === lastAutoTranslateSignature) return
      void translate(true)
    }, 500)
  }

  async function translate(automatic = false): Promise<void> {
    clearAutoTranslateTimer()
    if (!canTranslate.value) return
    const signature = translationSignature()
    const completedKey = resultKey()
    if (automatic && signature === lastAutoTranslateSignature) return
    if (automatic) lastAutoTranslateSignature = signature
    const token = { id: crypto.randomUUID(), contentGeneration: state.contentGeneration }
    state.request = token
    state.result = ''
    state.error = ''
    let result: Awaited<ReturnType<typeof window.translation2.translate>>
    try {
      result = await window.translation2.translate({
        requestId: token.id,
        text: state.sourceText,
        sourceLanguage: sourceLanguage.value,
        targetLanguage: targetLanguage.value,
      })
    } catch {
      if (!isTranslation2RequestCurrent(state, token)) return
      state.request = null
      state.error = '翻译请求未完成，请检查网络和当前服务配置后重试。'
      return
    }
    if (!isTranslation2RequestCurrent(state, token)) return
    state.request = null
    if (result.ok) {
      state.result = result.data.translation
      lastCompletedResultKey = completedKey
    } else {
      state.error = result.error.message
    }
  }

  async function cancel(): Promise<void> {
    const request = state.request
    if (!request) return
    state.request = null
    await window.translation2.cancel(request.id)
  }

  function sourceChanged(): void { scheduleAutoTranslate() }
  function languageChanged(): void { scheduleAutoTranslate() }

  function pickSourceLanguage(code: TranslationSourceLanguage): void {
    openSelect.value = null
    if (sourceLanguage.value === code) return
    sourceLanguage.value = code
    languageChanged()
  }

  function pickTargetLanguage(code: TranslationLanguageCode): void {
    openSelect.value = null
    if (targetLanguage.value === code) return
    targetLanguage.value = code
    languageChanged()
  }

  function swapLanguages(): void {
    if (sourceLanguage.value === 'auto') return
    const source = sourceLanguage.value
    sourceLanguage.value = targetLanguage.value
    targetLanguage.value = source
    scheduleAutoTranslate()
  }

  async function pasteFromClipboard(): Promise<void> {
    try {
      const text = await navigator.clipboard.readText()
      if (!text) return
      state.sourceText = text.slice(0, 20_000)
      sourceChanged()
    } catch {
      // Ignore clipboard read denial
    }
  }

  function clearSourceText(): void {
    state.sourceText = ''
    invalidateResult()
  }

  async function copyResult(): Promise<void> {
    if (!state.result) return
    await navigator.clipboard.writeText(state.result)
    copied.value = true
    window.setTimeout(() => { copied.value = false }, 1200)
  }

  return {
    clearAutoTranslateTimer,
    cancelPendingTranslation,
    invalidateResult,
    resultKey,
    translationSignature,
    scheduleAutoTranslate,
    translate,
    cancel,
    sourceChanged,
    languageChanged,
    pickSourceLanguage,
    pickTargetLanguage,
    swapLanguages,
    pasteFromClipboard,
    clearSourceText,
    copyResult,
  }
}
