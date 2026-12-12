import { isFeatureRef, type FeatureRef } from './feature-contracts.ts'
import { validateInvocationContext, type InvocationContext } from 'webtools-plugin-sdk/internal/web/invocation-context.mjs'
import type { WindowContextInfo } from 'webtools-plugin-sdk/internal/web/capability-methods.mjs'

export const FEATURE_INVOCATION_MAX_BYTES = 16 * 1024
export const FEATURE_INVOCATION_RESULT_MAX_BYTES = 256

export type FeatureInvocationReasonCode =
  | 'accepted'
  | 'completed'
  | 'cancelled'
  | 'invalid-request'
  | 'feature-not-found'
  | 'plugin-disabled'
  | 'permission-denied'
  | 'feature-unavailable'
  | 'stale-request'
  | 'unsupported-feature-kind'
  | 'queue-full'
  | 'manager-not-ready'
  | 'manager-timeout'
  | 'manager-disconnected'
  | 'dispatch-failed'
  | 'command-failed'
  | 'command-timeout'

export type ActiveWindowInvocationContext = WindowContextInfo & {
  readonly currentFolder?: string
  readonly currentBrowserUrl?: string
}

export interface FeatureInvocationRequest {
  readonly requestId: string
  readonly ref: FeatureRef
  readonly source: 'launcher' | 'super-panel' | 'hotkey'
  readonly context?: InvocationContext & { readonly capturedAtUnixMs: number }
  readonly quickResult?: { readonly version: 1 }
  readonly activeWindow?: ActiveWindowInvocationContext
}

export type FeatureInvocationResult =
  | { readonly requestId: string; readonly status: 'accepted'; readonly reasonCode: 'accepted' }
  | { readonly requestId: string; readonly status: 'completed'; readonly reasonCode: 'completed'; readonly dismissPanel?: true }
  | { readonly requestId: string; readonly status: 'cancelled'; readonly reasonCode: 'cancelled' }
  | { readonly requestId: string; readonly status: 'rejected'; readonly reasonCode: Exclude<FeatureInvocationReasonCode, 'accepted' | 'completed' | 'cancelled' | 'manager-timeout' | 'manager-disconnected' | 'dispatch-failed' | 'command-failed' | 'command-timeout'> }
  | { readonly requestId: string; readonly status: 'failed'; readonly reasonCode: 'manager-timeout' | 'manager-disconnected' | 'dispatch-failed' | 'command-failed' | 'command-timeout' }

const requestIdPattern = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i
const rejectedReasons = new Set<FeatureInvocationReasonCode>([
  'invalid-request', 'feature-not-found', 'plugin-disabled', 'permission-denied', 'feature-unavailable',
  'stale-request', 'unsupported-feature-kind', 'queue-full', 'manager-not-ready',
])
const failedReasons = new Set<FeatureInvocationReasonCode>(['manager-timeout', 'manager-disconnected', 'dispatch-failed', 'command-failed', 'command-timeout'])

function hasExactOwnFields(value: unknown, fields: readonly string[]): value is Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false
  try {
    const prototype = Object.getPrototypeOf(value)
    if (prototype !== Object.prototype && prototype !== null) return false
    const keys = Reflect.ownKeys(value)
    if (keys.length !== fields.length || keys.some(key => typeof key !== 'string' || !fields.includes(key))) return false
    return fields.every(field => {
      const descriptor = Object.getOwnPropertyDescriptor(value, field)
      return Boolean(descriptor?.enumerable && 'value' in descriptor)
    })
  } catch {
    return false
  }
}

function withinJsonByteLimit(value: unknown, limit: number): boolean {
  try { return new TextEncoder().encode(JSON.stringify(value)).byteLength <= limit }
  catch { return false }
}

export function isFeatureInvocationRequestId(value: unknown): value is string {
  return typeof value === 'string' && requestIdPattern.test(value)
}

/** 校验可选字符串字段：排除 ASCII 控制字符并按 Unicode 码点限长（与 Rust contract.rs 对齐）。 */
function isBoundedCleanString(value: unknown, maxCodePoints: number): value is string {
  if (typeof value !== 'string') return false
  let count = 0
  for (const ch of value) {
    if (ch.codePointAt(0)! < 0x20) return false
    if (++count > maxCodePoints) return false
  }
  return true
}

function parseActiveWindowContext(value: unknown): ActiveWindowInvocationContext | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null
  const optional = ['currentFolder', 'currentBrowserUrl'].filter(key => Object.hasOwn(value, key))
  if (!hasExactOwnFields(value, ['processName', 'className', 'title', 'pid', 'rect', ...optional])) return null
  if (!isBoundedCleanString(value.processName, 128)) return null
  if (!isBoundedCleanString(value.className, 128)) return null
  if (!isBoundedCleanString(value.title, 512)) return null
  if (!Number.isSafeInteger(value.pid) || (value.pid as number) < 0 || (value.pid as number) > 0xFFFF_FFFF) return null
  const rawRect = value.rect
  if (!hasExactOwnFields(rawRect, ['x', 'y', 'width', 'height'])) return null
  if (!['x', 'y', 'width', 'height'].every(k => Number.isSafeInteger(rawRect[k]))
    || (rawRect.x as number) < -65536 || (rawRect.x as number) > 65536
    || (rawRect.y as number) < -65536 || (rawRect.y as number) > 65536
    || (rawRect.width as number) < 0 || (rawRect.width as number) > 65536
    || (rawRect.height as number) < 0 || (rawRect.height as number) > 65536) return null
  let currentFolder: string | undefined
  if (optional.includes('currentFolder')) {
    if (!isBoundedCleanString(value.currentFolder, 1024)) return null
    currentFolder = value.currentFolder
  }
  let currentBrowserUrl: string | undefined
  if (optional.includes('currentBrowserUrl')) {
    if (!isBoundedCleanString(value.currentBrowserUrl, 2048)
      || value.currentBrowserUrl.includes('?') || value.currentBrowserUrl.includes('#')) return null
    currentBrowserUrl = value.currentBrowserUrl
  }
  return {
    processName: value.processName,
    className: value.className,
    title: value.title,
    pid: value.pid as number,
    rect: {
      x: rawRect.x as number,
      y: rawRect.y as number,
      width: rawRect.width as number,
      height: rawRect.height as number,
    },
    ...(currentFolder !== undefined ? { currentFolder } : {}),
    ...(currentBrowserUrl !== undefined ? { currentBrowserUrl } : {}),
  }
}

/** Closed, bounded Native request; optional text is captured for this exact Feature click. */
export function parseFeatureInvocationRequest(value: unknown): FeatureInvocationRequest | null {
  const optional = value && typeof value === 'object' ? ['context', 'quickResult', 'activeWindow'].filter(key => Object.hasOwn(value, key)) : []
  if (!hasExactOwnFields(value, ['requestId', 'ref', 'source', ...optional])
    || !isFeatureInvocationRequestId(value.requestId)
    || !isFeatureRef(value.ref)
    || value.source !== 'launcher' && value.source !== 'super-panel' && value.source !== 'hotkey') return null
  if (optional.includes('quickResult') && (!hasExactOwnFields(value.quickResult, ['version']) || value.quickResult.version !== 1
    || value.source !== 'super-panel' || !optional.includes('context')
    || Object.getOwnPropertyDescriptor(value.context ?? {}, 'type')?.value !== 'text'
    || Object.getOwnPropertyDescriptor(value.context ?? {}, 'source')?.value !== 'selected-text')) return null
  const activeWindow = optional.includes('activeWindow') ? parseActiveWindowContext(value.activeWindow) : undefined
  if (optional.includes('activeWindow') && !activeWindow) return null
  const request: FeatureInvocationRequest = {
    requestId: value.requestId,
    ref: { pluginId: value.ref.pluginId, featureId: value.ref.featureId },
    source: value.source,
    ...(optional.includes('quickResult') ? { quickResult: { version: 1 as const } } : {}),
    ...(activeWindow ? { activeWindow } : {}),
  }
  if (Object.hasOwn(value, 'context')) {
    const context = value.context
    if (!context || typeof context !== 'object' || Array.isArray(context)) return null
    const contextType = Object.getOwnPropertyDescriptor(context, 'type')?.value
    const fields = contextType === 'text' ? ['type', 'source', 'text', 'capturedAtUnixMs'] : ['type', 'source', 'items', 'capturedAtUnixMs']
    if (!hasExactOwnFields(context, fields) || !Number.isSafeInteger(context.capturedAtUnixMs) || (context.capturedAtUnixMs as number) < 0) return null
    try {
      const { capturedAtUnixMs, ...payload } = context
      const parsed = validateInvocationContext(payload)
      if (!parsed
        || request.source === 'launcher' && (
          parsed.type === 'text' && !['launcher-input', 'clipboard', 'selected-text'].includes(parsed.source)
          || (parsed.type === 'files' || parsed.type === 'directories') && parsed.source !== 'explorer-selection'
        )
        || (request.source === 'super-panel' || request.source === 'hotkey') && parsed.source !== 'selected-text' && parsed.source !== 'explorer-selection') return null
      const normalized = { ...parsed, capturedAtUnixMs: capturedAtUnixMs as number }
      return withinJsonByteLimit({ ...request, context: normalized }, FEATURE_INVOCATION_MAX_BYTES) ? { ...request, context: normalized } : null
    } catch { return null }
  }
  return withinJsonByteLimit(request, activeWindow ? FEATURE_INVOCATION_MAX_BYTES : 1024) ? request : null
}

/** Closed response parser so Native can reject malformed or mismatched acknowledgements. */
export function parseFeatureInvocationResult(value: unknown): FeatureInvocationResult | null {
  const dismiss = value && typeof value === 'object' && Object.hasOwn(value, 'dismissPanel')
  if (!hasExactOwnFields(value, ['requestId', 'status', 'reasonCode', ...(dismiss ? ['dismissPanel'] : [])])
    || !isFeatureInvocationRequestId(value.requestId)
    || typeof value.reasonCode !== 'string'
    || dismiss && (value.status !== 'completed' || value.dismissPanel !== true)) return null

  let result: FeatureInvocationResult | null = null
  if (value.status === 'accepted' && value.reasonCode === 'accepted') {
    result = { requestId: value.requestId, status: 'accepted', reasonCode: 'accepted' }
  } else if (value.status === 'completed' && value.reasonCode === 'completed') {
    result = { requestId: value.requestId, status: 'completed', reasonCode: 'completed', ...(dismiss ? { dismissPanel: true } : {}) }
  } else if (value.status === 'cancelled' && value.reasonCode === 'cancelled') {
    result = { requestId: value.requestId, status: 'cancelled', reasonCode: 'cancelled' }
  } else if (value.status === 'rejected' && rejectedReasons.has(value.reasonCode as FeatureInvocationReasonCode)) {
    result = { requestId: value.requestId, status: 'rejected', reasonCode: value.reasonCode as Exclude<FeatureInvocationReasonCode, 'accepted' | 'completed' | 'cancelled' | 'manager-timeout' | 'manager-disconnected' | 'dispatch-failed' | 'command-failed' | 'command-timeout'> }
  } else if (value.status === 'failed' && failedReasons.has(value.reasonCode as FeatureInvocationReasonCode)) {
    result = { requestId: value.requestId, status: 'failed', reasonCode: value.reasonCode as 'manager-timeout' | 'manager-disconnected' | 'dispatch-failed' | 'command-failed' | 'command-timeout' }
  }
  return result && withinJsonByteLimit(result, FEATURE_INVOCATION_RESULT_MAX_BYTES) ? result : null
}
