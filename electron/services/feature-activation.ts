import { Buffer } from 'node:buffer'
import type { FeatureInvocationSurface, FeatureRef } from '../../src/shared/feature-contracts.ts'
import { isFeatureRef } from '../../src/shared/feature-contracts.ts'
import type { InvocationTextContext } from '../plugins/web-host-capabilities.ts'
import { isWebFeatureAuthority, type WebFeatureAuthority } from '../plugins/web-feature-authority.ts'
import type { PluginWindowManager } from '../plugins/plugin-window-manager.ts'
import type { NodeCommandExecutionAdapter, NodeCommandOptions } from '../plugins/node-command-execution.ts'
import type { FeatureTextResult } from '../../src/shared/feature-quick-result-contracts.ts'
import { acceptsInvocationContext, validateInvocationContext } from 'webtools-plugin-sdk/internal/web/invocation-context.mjs'
import type { PluginFeatureV3 } from 'webtools-plugin-sdk/internal/runtime-v3/manifest-v3.mjs'
import type { WindowContextInfo } from 'webtools-plugin-sdk/internal/web/capability-methods.mjs'

export interface FeatureActivationRequest {
  ref: FeatureRef
  surface: FeatureInvocationSurface
  context?: InvocationTextContext
  activeWindow?: WindowContextInfo
  quickResult?: NodeCommandOptions
  redirectDepth?: number
  /** 为 true 且携带 context 时，若目标不接受该 context 则拒绝而不回退为 none。 */
  strictContext?: boolean
  /** 即将进入窗口打开或命令执行（不可逆副作用边界）前同步触发。 */
  onBeforePresent?: () => void
}
export interface FeatureActivationOutcome { readonly status: 'opened' | 'completed' | 'cancelled'; readonly result?: FeatureTextResult; readonly externalOpened?: true; readonly isSourceCurrent?: () => boolean }

const REDIRECT_TEXT_SOURCES = ['launcher-input', 'selected-text', 'clipboard'] as const
type RedirectTextSource = (typeof REDIRECT_TEXT_SOURCES)[number]
const REDIRECT_TEXT_MAX_UTF8_BYTES = 32_768
const REDIRECT_LAUNCHER_INPUT_MAX_CHARS = 300

/**
 * 按目标 feature 的 acceptedContexts 选择首个可接受文本的 source（launcher-input / selected-text / clipboard），
 * 并按 invocation-context.mjs 契约上限校验；若目标不接受文本则返回 CONTEXT_NOT_ACCEPTED。
 */
export function resolveRedirectTextContext(
  acceptedContexts: readonly { readonly type: string; readonly sources: readonly string[] }[] | undefined,
  text: string,
): InvocationTextContext {
  let matchedSource: RedirectTextSource | null = null
  for (const rule of acceptedContexts ?? []) {
    if (rule.type !== 'text') continue
    for (const candidate of rule.sources) {
      if ((REDIRECT_TEXT_SOURCES as readonly string[]).includes(candidate)) {
        matchedSource = candidate as RedirectTextSource
        break
      }
    }
    if (matchedSource) break
  }
  if (!matchedSource) {
    throw Object.assign(new Error('Target feature does not accept text context.'), { code: 'CONTEXT_NOT_ACCEPTED' })
  }
  if (Buffer.byteLength(text, 'utf8') > REDIRECT_TEXT_MAX_UTF8_BYTES) {
    throw Object.assign(new Error('Redirect text exceeds maximum 32KB limit.'), { code: 'LIMIT_EXCEEDED' })
  }
  if (matchedSource === 'launcher-input' && text.length > REDIRECT_LAUNCHER_INPUT_MAX_CHARS) {
    throw Object.assign(new Error('Redirect text exceeds launcher-input 300-character limit.'), { code: 'LIMIT_EXCEEDED' })
  }
  const validated = validateInvocationContext({ type: 'text', source: matchedSource, text })
  if (!validated || validated.type !== 'text') {
    throw Object.assign(new Error('Invalid redirect text context.'), { code: 'INVALID_REQUEST' })
  }
  return { ...validated, ageMs: 0 }
}

/** Explicit keyboard launches may open a window without passing a mismatched selection. */
export function contextForFeature(
  feature: PluginFeatureV3,
  context: InvocationTextContext | undefined,
  surface: FeatureInvocationSurface,
  strictContext = false,
): InvocationTextContext | undefined {
  if (!context) return undefined
  const { ageMs: _age, ...payload } = context
  if (acceptsInvocationContext(feature.acceptedContexts, validateInvocationContext(payload))) return context
  if (strictContext) {
    throw Object.assign(new Error('The Feature does not accept this redirect context.'), { code: 'CONTEXT_NOT_ACCEPTED' })
  }
  if (feature.acceptedContexts.length === 0 || feature.acceptedContexts.some(rule => rule.type === 'none')
    || surface === 'hotkey' && feature.presentation?.type !== 'command') return undefined
  throw Object.assign(new Error('The Feature does not accept this selection.'), { code: 'FEATURE_UNAVAILABLE' })
}

export class FeaturePresentationRouter {
  constructor(private readonly windows: PluginWindowManager, private readonly commands?: NodeCommandExecutionAdapter) {}
  async present(
    authority: WebFeatureAuthority,
    context?: InvocationTextContext,
    options?: NodeCommandOptions,
    surface: FeatureInvocationSurface = 'manager',
    activeWindow?: WindowContextInfo,
    presentOptions?: { readonly strictContext?: boolean; readonly onBeforePresent?: () => void; readonly redirectDepth?: number },
  ): Promise<FeatureActivationOutcome> {
    if (!isWebFeatureAuthority(authority) || !authority.isCurrent()) throw new Error('Feature authority unavailable.')
    const manifest = authority.snapshot.manifest
    if (manifest.manifestVersion !== 3) throw Object.assign(new Error('Independent Feature presentation requires Manifest v3.'), { code: 'UNSUPPORTED_FEATURE_KIND' })
    const feature = manifest.features.find(item => item.id === authority.featureId)
    if (!feature) throw new Error('Feature not found.')
    context = contextForFeature(feature, context, surface, presentOptions?.strictContext === true)
    if (feature.presentation?.type === 'command') {
      if (!this.commands || manifest.runtime.kind !== 'node' || feature.entry.kind !== 'node-command') {
        authority.revoke()
        throw Object.assign(new Error('This runtime/entry combination does not support windowless command execution.'), { code: 'UNSUPPORTED_FEATURE_KIND' })
      }
      presentOptions?.onBeforePresent?.()
      return this.commands.execute(authority, context, options, activeWindow)
    }
    if (options?.resultTarget) throw Object.assign(new Error('Quick Result requires a Node Command.'), { code: 'UNSUPPORTED_FEATURE_KIND' })
    presentOptions?.onBeforePresent?.()
    const status = await this.windows.open(
      authority,
      context,
      activeWindow,
      presentOptions?.redirectDepth !== undefined ? { redirectDepth: presentOptions.redirectDepth } : undefined,
    )
    return { status }
  }
}

/** Every entry surface reaches the same live authorization and presentation path. */
export class FeatureActivationService {
  constructor(private readonly authorize: (ref: FeatureRef, dispatch: (authority: WebFeatureAuthority, isSourceCurrent: () => boolean) => Promise<void>) => Promise<{ completion: Promise<void> }>,
    private readonly router: FeaturePresentationRouter, private readonly onOwnershipChanged: (delta: number) => void = () => {}) {}
  async activate(request: FeatureActivationRequest): Promise<FeatureActivationOutcome> {
    if (!isFeatureRef(request.ref) || !['manager', 'launcher', 'super-panel', 'hotkey'].includes(request.surface)) throw new TypeError('Invalid Feature activation.')
    const redirectDepth = request.redirectDepth ?? 0
    if (!Number.isSafeInteger(redirectDepth) || redirectDepth < 0) throw Object.assign(new Error('Invalid redirect depth.'), { code: 'INVALID_REQUEST' })
    if (redirectDepth > 1) throw Object.assign(new Error('Redirect depth exceeded.'), { code: 'REDIRECT_DEPTH_EXCEEDED' })
    const receivedAt = Date.now()
    this.onOwnershipChanged(1)
    try {
      let outcome: FeatureActivationOutcome | undefined
      const commandOptions: NodeCommandOptions | undefined = redirectDepth >= 1
        ? { ...request.quickResult, initiatedByRedirect: true, redirectDepth }
        : request.quickResult
      const ticket = await this.authorize(request.ref, async (authority, isSourceCurrent) => {
        if (Date.now() - receivedAt >= 30_000) throw Object.assign(new Error('Feature activation expired before execution.'), { code: 'STALE_REQUEST' })
        outcome = await this.router.present(
          authority,
          request.context ? { ...request.context, ageMs: request.context.ageMs + Math.max(0, Date.now() - receivedAt) } : undefined,
          commandOptions,
          request.surface,
          request.activeWindow,
          { strictContext: request.strictContext, onBeforePresent: request.onBeforePresent, redirectDepth },
        )
        if (request.quickResult && outcome.result) {
          if (!isSourceCurrent?.() || request.quickResult.signal?.aborted) throw Object.assign(new Error('Feature source changed before result delivery.'), { code: 'FEATURE_UNAVAILABLE' })
          outcome = { ...outcome, isSourceCurrent }
        }
      })
      await ticket.completion
      if (!outcome) throw new Error('Feature activation did not produce a result.')
      return outcome
    } finally { this.onOwnershipChanged(-1) }
  }
  async activateAuthorized(authority: WebFeatureAuthority, surface: FeatureInvocationSurface, context?: InvocationTextContext,
    options?: NodeCommandOptions, isSourceCurrent?: () => boolean, activeWindow?: WindowContextInfo): Promise<FeatureActivationOutcome> {
    if (!['manager', 'launcher', 'super-panel', 'hotkey'].includes(surface)) return Promise.reject(new TypeError('Invalid invocation surface.'))
    this.onOwnershipChanged(1)
    try {
      const outcome = await this.router.present(authority, context, options, surface, activeWindow)
      if (options?.resultTarget && outcome.result) {
        if (!isSourceCurrent?.() || options.signal?.aborted) throw Object.assign(new Error('Development source changed.'), { code: 'FEATURE_UNAVAILABLE' })
        return { ...outcome, isSourceCurrent }
      }
      return outcome
    }
    finally { this.onOwnershipChanged(-1) }
  }
}
