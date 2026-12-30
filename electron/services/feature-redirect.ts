import { Buffer } from 'node:buffer'
import { randomUUID } from 'node:crypto'
import type { FeatureRef } from '../../src/shared/feature-contracts.ts'
import type { HostRedirectInput } from 'webtools-plugin-sdk/internal/web/capability-methods.mjs'
import { acceptsInvocationContext, validateInvocationContext } from 'webtools-plugin-sdk/internal/web/invocation-context.mjs'
import { BUILTIN_TRANSLATION_FEATURE, type BuiltInResolvedFeature } from '../plugins/feature-contracts.ts'
import type { ResolvedFeatureCandidate } from '../plugins/feature-registry.ts'
import { markPreDispatchRedirectRejection } from '../plugins/capture-follow-up-grant.ts'
import type { InvocationTextContext } from '../plugins/web-host-capabilities.ts'
import { resolveRedirectTextContext, type FeatureActivationOutcome, type FeatureActivationRequest } from './feature-activation.ts'
import { isValidTranslationText } from './translation-prefill.ts'

export const BUILTIN_TRANSLATION_REDIRECT_KEY = BUILTIN_TRANSLATION_FEATURE.resolvedEntry.key
const REDIRECT_TEXT_MAX_UTF8_BYTES = 32_768

const PRE_DISPATCH_ACTIVATE_ERROR_CODES = new Set([
  'NOT_INSTALLED',
  'PLUGIN_DISABLED',
  'FEATURE_NOT_FOUND',
  'ACTION_NOT_DECLARED',
  'UNSUPPORTED_FEATURE_KIND',
  'PERMISSION_DENIED',
  'CONTEXT_NOT_ACCEPTED',
  'FEATURE_UNAVAILABLE',
  'STALE_REQUEST',
  'INVALID_REQUEST',
])

export type FeatureRedirectInput = HostRedirectInput & { readonly depth?: number }

export type BuiltInRedirectHandler = (input: FeatureRedirectInput) => Promise<void>

export interface FeatureRedirectDependencies {
  resolveFeature(ref: FeatureRef): ResolvedFeatureCandidate | null
  isTranslationEnabled(): boolean
  isTranslationWindowReady(): boolean
  openTranslation(requestId: string, text: string | null): Promise<void>
  activateFeature?(request: FeatureActivationRequest): Promise<FeatureActivationOutcome>
  builtInHandlers?: Partial<Record<BuiltInResolvedFeature['resolvedEntry']['key'], BuiltInRedirectHandler>>
  createRequestId?: () => string
}

function preDispatchError(code: string, message: string): Error {
  return markPreDispatchRedirectRejection(Object.assign(new Error(message), { code }))
}

function isBuiltinTranslationRef(ref: FeatureRef): boolean {
  return ref.pluginId === BUILTIN_TRANSLATION_FEATURE.ref.pluginId
    && ref.featureId === BUILTIN_TRANSLATION_FEATURE.ref.featureId
}

/**
 * 通用宿主重定向分发服务（由 main.ts 与自动化测试共用）。
 *
 * 边界不变量：
 * 1. 所有目标解析均经可信 FeatureRegistry，依据 feature.sourceKind 与 resolvedEntry 选择处理器，
 *    绝不依据来源插件 ID、命令名称或标题硬编码放行；
 * 2. 严格区分「分发前前置拒绝」（打宿主私有 Symbol，可触发 CaptureFollowUpGrant 一次剪贴板回退）
 *    与「进入目标窗口/命令激活后的不确定失败或取消」（绝不打标，绝不触发自动复制兜底）；
 * 3. 明确携带上下文的跳转对目标 acceptedContexts 做严格校验，不因目标声明 none 而静默丢弃上下文。
 */
export function createFeatureRedirectHandler(deps: FeatureRedirectDependencies): (input: FeatureRedirectInput) => Promise<void> {
  const createRequestId = deps.createRequestId ?? randomUUID

  const defaultTranslationHandler: BuiltInRedirectHandler = async input => {
    // 兼顾 FeatureRegistry 刷新滞后，在真正进入窗口分发前复核启用状态与窗口服务就绪状态
    if (!deps.isTranslationEnabled()) {
      throw preDispatchError('PLUGIN_DISABLED', 'Translation plugin is disabled.')
    }
    if (!deps.isTranslationWindowReady()) {
      throw preDispatchError('NOT_AVAILABLE', 'Translation window service is unavailable.')
    }

    let sourceText: string | null = null
    if (input.context !== undefined) {
      if (input.context.type !== 'text') {
        throw preDispatchError('CONTEXT_NOT_ACCEPTED', 'Built-in translation only accepts text or empty context.')
      }
      const text = input.context.text
      if (typeof text !== 'string' || text.trim().length === 0) {
        throw preDispatchError('INVALID_REQUEST', 'Translation redirect text must be non-empty.')
      }
      if (Buffer.byteLength(text, 'utf8') > REDIRECT_TEXT_MAX_UTF8_BYTES || !isValidTranslationText(text)) {
        throw preDispatchError('LIMIT_EXCEEDED', 'Translation redirect text exceeds supported limits.')
      }
      sourceText = text
    }

    // 跨过不可逆分发边界：从 openTranslation 起可能已取消旧翻译、创建/复用/预填窗口，
    // 此后抛出的任何错误（即使碰巧带 NOT_AVAILABLE 等同名 code）绝不打前置拒绝标记。
    const requestId = createRequestId()
    await deps.openTranslation(requestId, sourceText)
  }

  const builtInHandlers: Record<string, BuiltInRedirectHandler | undefined> = {
    [BUILTIN_TRANSLATION_REDIRECT_KEY]: defaultTranslationHandler,
    ...(deps.builtInHandlers ?? {}),
  }

  return async input => {
    const currentDepth = input.depth ?? 0
    if (!Number.isSafeInteger(currentDepth) || currentDepth < 0) {
      throw preDispatchError('INVALID_REQUEST', 'Invalid redirect depth.')
    }
    if (currentDepth >= 1) {
      throw preDispatchError('REDIRECT_DEPTH_EXCEEDED', 'Redirect depth exceeded.')
    }

    const ref: FeatureRef = { pluginId: input.pluginId, featureId: input.featureId }
    const resolved = deps.resolveFeature(ref)
    if (!resolved) {
      if (isBuiltinTranslationRef(ref) && !deps.isTranslationEnabled()) {
        throw preDispatchError('PLUGIN_DISABLED', 'Translation plugin is disabled.')
      }
      throw preDispatchError('FEATURE_UNAVAILABLE', 'Target feature is unavailable.')
    }

    const { feature } = resolved

    if (feature.sourceKind === 'built-in') {
      if (feature.resolvedEntry.kind !== 'built-in') {
        throw preDispatchError('UNSUPPORTED_FEATURE_KIND', 'Invalid built-in feature entry.')
      }
      const handler = Object.hasOwn(builtInHandlers, feature.resolvedEntry.key)
        ? builtInHandlers[feature.resolvedEntry.key]
        : undefined
      if (!handler) {
        throw preDispatchError('UNSUPPORTED_FEATURE_KIND', `Unsupported built-in redirect target: ${feature.resolvedEntry.key}`)
      }
      await handler(input)
      return
    }

    if (feature.sourceKind !== 'runtime-v3') {
      throw preDispatchError('UNSUPPORTED_FEATURE_KIND', `Redirect target source kind is unsupported: ${feature.sourceKind}`)
    }

    if (!deps.activateFeature) {
      throw preDispatchError('NOT_AVAILABLE', 'Feature activation service is unavailable.')
    }

    // Pre-Dispatch 上下文构建与严格校验：绝不允许目标因声明 none 而静默清空明确携带的文件/目录上下文
    let context: InvocationTextContext | undefined
    if (input.context?.type === 'text') {
      try {
        context = resolveRedirectTextContext(feature.acceptedContexts, input.context.text)
      } catch (error) {
        throw error instanceof Error ? markPreDispatchRedirectRejection(error) : error
      }
    } else if (input.context?.type === 'files' || input.context?.type === 'directories') {
      const itemKind = input.context.type === 'files' ? 'file' : 'directory'
      const payload = {
        type: input.context.type,
        source: 'explorer-selection' as const,
        items: input.context.paths.map(path => ({ kind: itemKind, path })),
      }
      let validated: ReturnType<typeof validateInvocationContext>
      try {
        validated = validateInvocationContext(payload)
      } catch {
        throw preDispatchError('INVALID_REQUEST', 'Invalid redirect file context.')
      }
      if (!validated || !acceptsInvocationContext(feature.acceptedContexts, validated)) {
        throw preDispatchError('CONTEXT_NOT_ACCEPTED', 'Target feature does not accept this file context.')
      }
      context = { ...validated, ageMs: 0 }
    } else {
      if (!acceptsInvocationContext(feature.acceptedContexts, null)) {
        throw preDispatchError('CONTEXT_NOT_ACCEPTED', 'Target feature requires an invocation context.')
      }
    }

    // 精确区分 authorize/context 校验阶段与真正进入窗口打开/命令启动阶段
    let enteredDispatch = false
    let outcome: FeatureActivationOutcome
    try {
      outcome = await deps.activateFeature({
        ref,
        surface: 'manager',
        redirectDepth: currentDepth + 1,
        strictContext: context !== undefined,
        onBeforePresent: () => { enteredDispatch = true },
        ...(context ? { context } : {}),
      })
    } catch (error) {
      const code = error && typeof error === 'object' && 'code' in error && typeof error.code === 'string' ? error.code : ''
      if (!enteredDispatch && error instanceof Error && PRE_DISPATCH_ACTIVATE_ERROR_CODES.has(code)) {
        throw markPreDispatchRedirectRejection(error)
      }
      throw error
    }

    // 目标激活返回 cancelled 时，不得无条件视作交接成功；且已进入窗口/命令流程，不打前置拒绝标记
    if (!outcome || outcome.status === 'cancelled') {
      throw Object.assign(new Error('Target feature activation was cancelled.'), { code: 'CANCELLED' })
    }
  }
}
