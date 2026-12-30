import { randomUUID } from 'node:crypto'
import { BridgeWireError, type JsonValue } from 'webtools-plugin-sdk/internal/web/protocol.mjs'
import { SAVE_TEXT_MAX_BYTES, validateCapabilityRequest, validateCapabilityResult, validateSuggestedTextFilename, type AIModelInfo, type CapabilityRequest, type ClipboardHistoryPage, type ClipboardHistoryQuery, type CursorPoint, type FileDialogFilter, type HostCapabilitiesInfo, type HostInfo, type HostRedirectInput, type KeyboardModifier, type KnownSystemPathName, type MouseButton, type PixelColorInfo, type SaveTextResult, type WindowContextInfo } from 'webtools-plugin-sdk/internal/web/capability-methods.mjs'
import type { PluginConsent } from './permission-broker.ts'
import type { PluginStore } from './plugin-store.ts'
import { isWebFeatureAuthority, type WebFeatureAuthority, type WebCapability } from './web-feature-authority.ts'
import { isValidatedPluginPackageSnapshotV3 } from './validated-plugin-package-snapshot.ts'
import type { SharedAIService } from '../services/shared-ai-service.ts'
import { validateInvocationContext, acceptsInvocationContext, type InvocationContext } from 'webtools-plugin-sdk/internal/web/invocation-context.mjs'
import { CaptureResourceRegistry, type CaptureResourceOwner } from './capture-resource-registry.ts'
import { RegionCaptureRateLimiter } from './region-capture-rate-limiter.ts'
import { isPreDispatchRedirectRejection, type CaptureFollowUpGrantSlot, type RedirectGrantAttempt } from './capture-follow-up-grant.ts'
import type { ConfirmedSelectionBudget, ExecutionBudget, InteractiveCaptureLease } from './execution-budget.ts'

export type NativeRegionCaptureEffectResult =
  | {
      readonly status: 'captured'
      readonly captureId: string
      readonly filePath: string
      readonly width: number
      readonly height: number
      readonly release: () => Promise<void>
    }
  | {
      readonly status: 'cancelled'
    }

export interface CaptureRegionEffectOptions {
  readonly hidePluginWindow?: boolean
  readonly interactionBudgetMs?: number
  readonly onInteractionStarted?: () => void
  readonly onSelectionConfirmed?: () => void
  readonly onCancelled?: () => void
}

export type InvocationTextContext = InvocationContext & { readonly ageMs: number }
export interface ScreenDisplayInfo {
  id: string
  label: string
  bounds: { x: number; y: number; width: number; height: number }
  workArea: { x: number; y: number; width: number; height: number }
  scaleFactor: number
  rotation: 0 | 90 | 180 | 270
  primary: boolean
}
export interface WebCapabilityEffects {
  mediaTranscode?(input: import('webtools-plugin-sdk/internal/web/capability-methods.mjs').MediaTranscode, signal: AbortSignal): Promise<{ path: string } | null>
  browserOpen?(pluginId: string, url: string, lifetime: AbortSignal): Promise<{ id: string }>
  browserStep?(input: import('webtools-plugin-sdk/internal/web/capability-methods.mjs').BrowserStep, lifetime: AbortSignal, signal: AbortSignal): Promise<string | null>
  browserClose?(id: string, lifetime: AbortSignal): Promise<void>
  imageTransform?(input: import('webtools-plugin-sdk/internal/web/capability-methods.mjs').ImageTransform): Promise<{ dataUrl: string; width: number; height: number; bytes: number }>
  scheduledTasks?(method: 'request' | 'list' | 'remove', pluginId: string, featureId: string, payload: JsonValue): Promise<JsonValue>
  confirm(request: PluginConsent, signal?: AbortSignal): Promise<boolean>
  hasForegroundGesture(): boolean
  consumeRedirectGesture?(): { readonly granted: boolean; readonly freshUserGesture: boolean; readonly alreadyUsedForRedirect?: boolean }
  isAIConfigured(): Promise<boolean>
  completeAI(prompt: string, signal: AbortSignal): Promise<{ text: string; outputTokens?: number | null }>
  streamAI?(prompt: string, signal: AbortSignal, onChunk: (chunk: { delta?: string; done?: boolean }) => void): Promise<{ text: string }>
  listAIModels?(): Promise<AIModelInfo[]>
  clipboardWrite(text: string): void | Promise<void>
  clipboardReadText?(): Promise<string>
  clipboardReadImage?(): Promise<string | null>
  clipboardWriteImage?(dataUrl: string): Promise<void>
  clipboardReadFiles?(): Promise<string[]>
  clipboardWriteFiles?(paths: string[]): Promise<void>
  clipboardHistory?(query: ClipboardHistoryQuery): Promise<ClipboardHistoryPage>
  clipboardReadHistoryImage?(seq: number, thumbnail?: boolean): Promise<string | null>
  externalOpen?(url: string): Promise<void>
  choosePaths?(kind: 'file' | 'directory', multiple: boolean, options?: { mode?: 'open' | 'save'; defaultPath?: string; filters?: readonly FileDialogFilter[]; title?: string }): Promise<string[] | string | null>
  saveText?(input: { readonly text: string; readonly suggestedName: string }, mayCommit: () => boolean, signal: AbortSignal): Promise<SaveTextResult>
  openPath?(path: string): Promise<string>
  showItemInFolder?(path: string): void | Promise<void>
  trashItem?(path: string): Promise<void>
  getFileIcon?(path: string): Promise<{ dataUrl: string } | null>
  getKnownPath?(name: KnownSystemPathName): string | Promise<string>
  notify?(title: string, body: string): Promise<void>
  pasteText?(text: string, mode?: import('webtools-plugin-sdk/internal/web/capability-methods.mjs').PasteCallMode): Promise<void>
  pasteFiles?(paths: string[], mode?: import('webtools-plugin-sdk/internal/web/capability-methods.mjs').PasteCallMode): Promise<void>
  pasteClipboard?(mode?: import('webtools-plugin-sdk/internal/web/capability-methods.mjs').PasteCallMode): Promise<void>
  keyboardTap?(key: string, modifiers?: KeyboardModifier[]): Promise<void>
  typeText?(text: string): Promise<void>
  mouseMove?(x: number, y: number): Promise<void>
  mouseClick?(button?: MouseButton, double?: boolean): Promise<void>
  getCursorPoint?(): Promise<CursorPoint>
  getPixelColor?(x: number, y: number): Promise<PixelColorInfo>
  startFileDrag?(files: string[], icon?: string, webContents?: unknown): Promise<void>
  getHostInfo?(): HostInfo
  hideCurrentWindow?(): Promise<void>
  returnToLauncher?(): Promise<void>
  redirectFeature?(input: HostRedirectInput & { depth?: number }): Promise<void>
  getDisplays?(): Promise<ScreenDisplayInfo[]>
  captureScreen?(displayId?: string): Promise<string>
  captureRegion?(options: CaptureRegionEffectOptions, signal: AbortSignal): Promise<NativeRegionCaptureEffectResult>
  getFeatureShortcut?(pluginId: string, featureId: string): string | null
}
interface Dependencies {
  authority: WebFeatureAuthority; store: PluginStore; effects: WebCapabilityEffects
  isRuntimeCurrent(): boolean; context?: InvocationTextContext; activeWindow?: WindowContextInfo | null; redirectDepth?: number; now?: () => number
  captureResources?: CaptureResourceRegistry
  regionCaptureRateLimiter?: RegionCaptureRateLimiter
  executionBudget?: ExecutionBudget
  followUpGrantSlot?: CaptureFollowUpGrantSlot
  runtimeGeneration?: number
  invocationId?: string
  allowCaptureFollowUp?: boolean
  disallowRegionCapture?: boolean
  onInteractiveCaptureStart?: (request: { readonly interactionBudgetMs: number; readonly remainingHardWallMs: number }) => void | number | Promise<void | number>
  onInteractiveCaptureSettled?: (info: { readonly remainingComputeMs: number; readonly confirmed: boolean }) => void
}
const DRAG_LOCAL_DRIVE_PATH = /^[a-z]:[\\/]/i
const DRAG_ICON_DATA_URL = /^data:image\/png;base64,[a-z0-9+/]+=*$/iu
const DRAG_ICON_MAX_LENGTH = 524_288
const KNOWN_SYSTEM_PATH_NAMES: ReadonlySet<string> = new Set([
  'desktop', 'downloads', 'documents', 'pictures', 'music', 'videos', 'temp',
])

/** 宿主权威校验（files.openPath / files.showInFolder / files.startDrag 共用）：仅放行本地盘符绝对路径，拒绝 UNC、设备路径（\\?\ / \\.\）、.. 与盘符后的 NTFS ADS。 */
export function isSafeLocalFilePath(filePath: unknown): filePath is string {
  if (typeof filePath !== 'string' || filePath.length === 0 || filePath.length > 4096) return false
  if (/[\u0000-\u001f\u007f]/.test(filePath)) return false
  if (!DRAG_LOCAL_DRIVE_PATH.test(filePath)) return false
  // 禁止盘符之后的冒号（拦截 NTFS ADS，如 C:\a.txt:hidden）
  if (filePath.slice(2).includes(':')) return false
  if (filePath.slice(3).split(/[\\/]+/).includes('..')) return false
  return true
}

/** 向后兼容导出别名，与 isSafeLocalFilePath 共用同一实现。 */
export const isSafeLocalDragFilePath = isSafeLocalFilePath

/** 宿主权威校验：拖拽图标仅允许 PNG DataURL，禁止本地/UNC 文件路径与非法 base64。 */
export function isSafeDragIconDataUrl(icon: unknown): icon is string {
  return typeof icon === 'string' && icon.length > 0 && icon.length <= DRAG_ICON_MAX_LENGTH && DRAG_ICON_DATA_URL.test(icon)
}
/** Reuse SharedAIService; retain only output usage internally and strip provider metadata. */
export async function completeSharedAIForWeb(service: Pick<SharedAIService, 'complete'>, prompt: string, signal: AbortSignal) {
  let outputTokens: number | null = null
  const result = await service.complete([{ role: 'user', content: prompt }], signal, 1024, tokens => { outputTokens = tokens })
  return { text: result.text, outputTokens }
}
const fail = (code: ConstructorParameters<typeof BridgeWireError>[0]): never => { throw new BridgeWireError(code) }
function abortable<T>(work: Promise<T>, signal: AbortSignal): Promise<T> {
  if (signal.aborted) return Promise.reject(new BridgeWireError('CANCELLED'))
  return new Promise((resolve, reject) => {
    const abort = () => { signal.removeEventListener('abort', abort); reject(new BridgeWireError('CANCELLED')) }
    signal.addEventListener('abort', abort, { once: true })
    work.then(value => { signal.removeEventListener('abort', abort); resolve(value) }, error => { signal.removeEventListener('abort', abort); reject(error) })
  })
}

/** One active runtime; registry authority, namespaces, credentials and effects stay Main-owned. */
export class WebHostCapabilities {
  private readonly deps: Dependencies
  private readonly now: () => number
  private redirectDepth: number
  private readonly captureResources: CaptureResourceRegistry
  private readonly regionCaptureRateLimiter: RegionCaptureRateLimiter
  private readonly executionBudget?: ExecutionBudget
  private readonly followUpGrantSlot?: CaptureFollowUpGrantSlot
  private readonly runtimeGeneration: number
  private readonly invocationId: string
  private readonly allowCaptureFollowUp: boolean
  private readonly disallowRegionCapture: boolean
  private readonly onInteractiveCaptureStart?: (request: { readonly interactionBudgetMs: number; readonly remainingHardWallMs: number }) => void | number | Promise<void | number>
  private readonly onInteractiveCaptureSettled?: (info: { readonly remainingComputeMs: number; readonly confirmed: boolean }) => void
  private readonly controller = new AbortController()
  private readonly rates = new Map<string, number[]>()
  private readonly typeTextWindow: Array<{ at: number; chars: number }> = []
  private context: InvocationContext | null = null
  private activeWindow: WindowContextInfo | null = null
  private currentFolderPath: string | null = null
  private currentBrowserUrlValue: string | null = null
  private contextCreatedAt = 0
  private contextDelivered = false
  private contextExpired = false
  private contextTimer?: ReturnType<typeof setTimeout>
  private aiBusy = false
  private saveTextBusy = false
  private contextEpoch = 0
  private activeSaveController: AbortController | null = null
  private removeRevoke: () => void = () => {}
  constructor(deps: Dependencies) {
    if (!isWebFeatureAuthority(deps.authority) || !deps.authority.isCurrent()) fail('UNAUTHORIZED')
    this.deps = { authority: deps.authority, store: deps.store, effects: deps.effects, isRuntimeCurrent: deps.isRuntimeCurrent }
    this.now = deps.now ?? (() => performance.now())
    this.redirectDepth = deps.redirectDepth ?? 0
    this.captureResources = deps.captureResources ?? new CaptureResourceRegistry()
    this.regionCaptureRateLimiter = deps.regionCaptureRateLimiter ?? new RegionCaptureRateLimiter()
    this.executionBudget = deps.executionBudget
    this.followUpGrantSlot = deps.followUpGrantSlot
    this.runtimeGeneration = deps.runtimeGeneration ?? 1
    this.invocationId = deps.invocationId ?? randomUUID()
    this.allowCaptureFollowUp = Boolean(deps.allowCaptureFollowUp)
    this.disallowRegionCapture = Boolean(deps.disallowRegionCapture)
    this.onInteractiveCaptureStart = deps.onInteractiveCaptureStart
    this.onInteractiveCaptureSettled = deps.onInteractiveCaptureSettled
    this.setContext(deps.context)
    this.setActiveWindow(deps.activeWindow)
    this.removeRevoke = deps.authority.onRevoke(() => this.dispose())
  }
  private ownerScope(): CaptureResourceOwner {
    return {
      pluginId: this.deps.authority.snapshot.manifest.id,
      featureId: this.deps.authority.featureId,
      runtimeGeneration: this.runtimeGeneration,
      invocationId: this.invocationId,
    }
  }
  setRedirectDepth(depth: number): void {
    this.redirectDepth = Number.isSafeInteger(depth) && depth >= 0 ? depth : 0
  }
  setActiveWindow(window?: (WindowContextInfo & { readonly currentFolder?: string | null; readonly currentBrowserUrl?: string | null }) | null): void {
    if (!window) {
      this.activeWindow = null
      this.currentFolderPath = null
      this.currentBrowserUrlValue = null
      return
    }
    this.activeWindow = Object.freeze({
      processName: window.processName,
      className: window.className,
      title: window.title,
      pid: window.pid,
      rect: Object.freeze({ ...window.rect }),
    })
    this.currentFolderPath = typeof window.currentFolder === 'string' && window.currentFolder.trim() ? window.currentFolder : null
    this.currentBrowserUrlValue = typeof window.currentBrowserUrl === 'string' && window.currentBrowserUrl.trim() ? window.currentBrowserUrl : null
  }
  setContext(input?: InvocationTextContext): void {
    this.contextEpoch += 1
    this.activeSaveController?.abort()
    this.context = null; this.contextDelivered = false; this.contextExpired = false; clearTimeout(this.contextTimer)
    const feature = this.deps.authority.snapshot.manifest.features.find(f => f.id === this.deps.authority.featureId)!
    if (input) {
      const { ageMs, ...payload } = input
      const context = validateInvocationContext(payload)
      if (!context || !acceptsInvocationContext(feature.acceptedContexts, context)) return
      if (input.source === 'clipboard' && !this.deps.authority.isCurrent('clipboard.read') && !this.deps.authority.isCurrent('clipboard.current.read')) fail('PERMISSION_DENIED')
      if (!Number.isFinite(ageMs) || ageMs < -16 || ageMs >= 30000) fail('CONTEXT_EXPIRED')
      this.context = context
      this.contextCreatedAt = this.now() - Math.max(0, ageMs); this.armContextExpiry(30000)
    }
  }
  dispose(): void {
    this.followUpGrantSlot?.revoke()
    this.activeSaveController?.abort()
    this.controller.abort(); this.context = null; clearTimeout(this.contextTimer); this.rates.clear(); this.removeRevoke()
    void this.captureResources.releaseForInvocation(this.invocationId).catch(() => {})
  }
  private armContextExpiry(ttl: number): void {
    clearTimeout(this.contextTimer)
    this.contextTimer = setTimeout(() => {
      this.context = null
      this.contextExpired = true
    }, Math.max(0, this.contextCreatedAt + ttl - this.now()))
    this.contextTimer.unref?.()
  }
  private check(signal: AbortSignal, capability?: WebCapability): void {
    if (!this.deps.authority.isCurrent() || !this.deps.isRuntimeCurrent()) fail('STALE_RUNTIME')
    if (signal.aborted || this.controller.signal.aborted) fail('CANCELLED')
    if (capability && !this.deps.authority.isCurrent(capability)) fail('PERMISSION_DENIED')
  }
  private rate(name: string, limit: number): void {
    const now = this.now(); const times = (this.rates.get(name) ?? []).filter(time => now - time < 60000)
    if (times.length >= limit) fail('LIMIT_EXCEEDED')
    times.push(now); this.rates.set(name, times)
  }
  private consumeTypeTextBudget(chars: number): void {
    const now = this.now()
    while (this.typeTextWindow.length > 0 && now - this.typeTextWindow[0].at >= 60_000) {
      this.typeTextWindow.shift()
    }
    const used = this.typeTextWindow.reduce((sum, entry) => sum + entry.chars, 0)
    if (used + chars > 12_000) fail('LIMIT_EXCEEDED')
    this.typeTextWindow.push({ at: now, chars })
  }
  async dispatch(value: CapabilityRequest, inputSignal: AbortSignal, streamSink?: (chunk: { streamId: string; delta?: string; done?: boolean }) => void): Promise<JsonValue> {
    const request = validateCapabilityRequest(value.method, value.payload)
    const signal = AbortSignal.any([inputSignal, this.controller.signal])
    this.check(signal)
    try {
      switch (request.method) {
        case 'system.mediaTranscode': {
          this.check(signal, 'system.media.transcode')
          if (!this.deps.effects.hasForegroundGesture()) return fail('USER_CANCELLED')
          if (!this.deps.effects.mediaTranscode) return fail('NOT_AVAILABLE')
          const result = await this.deps.effects.mediaTranscode(request.payload, signal)
          this.check(signal, 'system.media.transcode'); validateCapabilityResult(request.method, result); return result
        }

        case 'system.browserOpen': case 'system.browserStep': case 'system.browserClose': case 'system.imageTransform': {
          const capability = request.method === 'system.imageTransform' ? 'system.media.image' : 'system.browser.automation'
          this.check(signal, capability)
          const effects = this.deps.effects
          let result: JsonValue = null
          if (request.method === 'system.browserOpen') {
            if (!effects.browserOpen) return fail('NOT_AVAILABLE')
            if (!effects.hasForegroundGesture()) return fail('USER_CANCELLED')
            result = await effects.browserOpen(this.deps.authority.snapshot.manifest.id, request.payload.url, this.controller.signal)
            if (signal.aborted && effects.browserClose) await effects.browserClose((result as { id: string }).id, this.controller.signal)
          } else if (request.method === 'system.browserStep') {
            if (!effects.browserStep) return fail('NOT_AVAILABLE')
            result = await effects.browserStep(request.payload, this.controller.signal, signal)
          } else if (request.method === 'system.browserClose') {
            if (!effects.browserClose) return fail('NOT_AVAILABLE')
            await effects.browserClose(request.payload.id, this.controller.signal)
          } else {
            if (!effects.imageTransform) return fail('NOT_AVAILABLE')
            result = await effects.imageTransform(request.payload)
          }
          this.check(signal, capability); validateCapabilityResult(request.method, result); return result
        }

        case 'tasks.request': case 'tasks.list': case 'tasks.remove': {
          this.check(signal, 'plugin.tasks')
          if (this.deps.authority.development || !this.deps.effects.scheduledTasks) return fail('NOT_AVAILABLE')
          if (request.method === 'tasks.request') {
            if (!this.deps.effects.hasForegroundGesture()) return fail('USER_CANCELLED')
            this.rate('schedule', 8)
            const manifest = this.deps.authority.snapshot.manifest
            const accepted = await abortable(this.deps.effects.confirm({ kind: 'schedule', pluginId: manifest.id, name: manifest.name,
              version: manifest.version, manifestVersion: manifest.manifestVersion,
              ...(manifest.manifestVersion === 3 ? { runtimeKind: manifest.runtime.kind } : {}),
              preview: `${request.payload.description}\n任务代码：${request.payload.code}\n${JSON.stringify(request.payload.schedule)}\nCron 使用本机时区。周期任务不重放退出期间错过的次数。` }, signal), signal)
            this.check(signal, 'plugin.tasks'); if (!accepted) return fail('USER_CANCELLED')
          }
          const result = await abortable(this.deps.effects.scheduledTasks(request.method.slice(6) as 'request' | 'list' | 'remove',
            this.deps.authority.snapshot.manifest.id, this.deps.authority.featureId, request.payload), signal)
          this.check(signal, 'plugin.tasks'); validateCapabilityResult(request.method, result); return result
        }
        case 'tasks.subscribe': case 'tasks.complete': return fail('NOT_AVAILABLE')
        case 'system.pasteText': {
          this.check(signal, 'system.input.paste')
          if (!this.deps.effects.hasForegroundGesture()) return fail('USER_CANCELLED')
          if (!this.deps.effects.pasteText) return fail('NOT_AVAILABLE')
          await abortable(this.deps.effects.pasteText(request.payload.text, request.payload.mode), signal)
          this.check(signal, 'system.input.paste'); return null
        }
        case 'system.pasteImage': {
          this.check(signal, 'system.input.paste')
          if (!this.deps.effects.hasForegroundGesture()) return fail('USER_CANCELLED')
          if (!this.deps.effects.clipboardWriteImage || !this.deps.effects.pasteClipboard) return fail('NOT_AVAILABLE')
          await abortable(this.deps.effects.clipboardWriteImage(request.payload.dataUrl), signal)
          await abortable(this.deps.effects.pasteClipboard(request.payload.mode), signal)
          this.check(signal, 'system.input.paste'); return null
        }
        case 'system.pasteFiles': {
          this.check(signal, 'system.input.paste')
          if (!this.deps.effects.hasForegroundGesture()) return fail('USER_CANCELLED')
          if (this.deps.effects.pasteFiles) {
            await abortable(this.deps.effects.pasteFiles(request.payload.paths, request.payload.mode), signal)
          } else {
            if (!this.deps.effects.clipboardWriteFiles || !this.deps.effects.pasteClipboard) return fail('NOT_AVAILABLE')
            await abortable(this.deps.effects.clipboardWriteFiles(request.payload.paths), signal)
            await abortable(this.deps.effects.pasteClipboard(request.payload.mode), signal)
          }
          this.check(signal, 'system.input.paste'); return null
        }
        case 'system.pasteClipboard': {
          this.check(signal, 'system.input.paste')
          if (!this.deps.effects.hasForegroundGesture()) return fail('USER_CANCELLED')
          if (!this.deps.effects.pasteClipboard) return fail('NOT_AVAILABLE')
          await abortable(this.deps.effects.pasteClipboard(request.payload?.mode), signal)
          this.check(signal, 'system.input.paste'); return null
        }
        case 'system.notify': {
          this.check(signal, 'system.notification')
          if (!this.deps.effects.notify) return fail('NOT_AVAILABLE')
          await abortable(this.deps.effects.notify(request.payload.title, request.payload.body), signal)
          this.check(signal, 'system.notification'); return null
        }
        case 'system.getDisplays': {
          this.check(signal, 'system.screen.capture')
          if (!this.deps.effects.getDisplays) return fail('NOT_AVAILABLE')
          const result = await abortable(this.deps.effects.getDisplays(), signal)
          this.check(signal, 'system.screen.capture')
          validateCapabilityResult(request.method, result); return result as unknown as JsonValue
        }
        case 'system.captureScreen': {
          this.check(signal, 'system.screen.capture')
          if (!this.deps.effects.hasForegroundGesture()) return fail('USER_CANCELLED')
          if (!this.deps.effects.captureScreen) return fail('NOT_AVAILABLE')
          const result = await abortable(this.deps.effects.captureScreen(request.payload.displayId), signal)
          this.check(signal, 'system.screen.capture')
          validateCapabilityResult(request.method, result); return result
        }
        case 'system.captureRegion': {
          this.check(signal, 'system.screen.capture')
          const manifest = this.deps.authority.snapshot.manifest
          // 纯 Web 运行时无受控本地文件读取路径，严禁开放任意本地文件读取，因此仅对 Manifest v3 Node Runtime 开放。
          if (manifest.manifestVersion !== 3 || manifest.runtime.kind !== 'node') return fail('NOT_AVAILABLE')
          if (!this.deps.effects.captureRegion) return fail('NOT_AVAILABLE')
          // MCP、定时任务及重定向链路（无真实用户主动操作来源）一律禁止触发交互截图。
          if (this.disallowRegionCapture || this.redirectDepth >= 1) return fail('USER_CANCELLED')
          if (this.executionBudget?.isInteractiveCaptureActive) return fail('LIMIT_EXCEEDED')
          if (this.executionBudget?.checkExpired()) return fail('TIMEOUT')
          const initialPlannedBudgetMs = this.executionBudget ? this.executionBudget.getPlannedInteractionBudgetMs() : undefined
          if (this.executionBudget && initialPlannedBudgetMs === null) return fail('TIMEOUT')
          // 区域截图仅消费原始前台手势/主动激活，绝不消费或链式复用 CaptureFollowUpGrant；
          // 必须在权限、来源、手势全部校验通过后再执行跨命令共享防抖/限流占位，防止未授权请求耗尽合法配额。
          if (!this.deps.effects.hasForegroundGesture()) return fail('USER_CANCELLED')
          const now = this.now()
          const rateTicket = this.regionCaptureRateLimiter.tryAcquire({
            pluginId: manifest.id,
            featureId: this.deps.authority.featureId,
          }, now)
          if (!rateTicket.ok) return fail('LIMIT_EXCEEDED')

          // 独立维护不可逆终态：取消/超时/撤权后即使底层迟到返回 captured，也绝不签发授权并回收临时 PNG。
          const captureCtx: {
            state: 'preparing' | 'interactive' | 'confirmed' | 'cancelled' | 'aborted'
            lease: InteractiveCaptureLease | null
            confirmedInfo: ConfirmedSelectionBudget | null
          } = {
            state: 'preparing',
            lease: null,
            confirmedInfo: null,
          }

          const isStillValid = () => (
            !signal.aborted
            && !this.controller.signal.aborted
            && this.deps.authority.isCurrent('system.screen.capture')
            && this.deps.isRuntimeCurrent()
            && !(this.executionBudget?.checkExpired() ?? false)
          )

          const releaseOrphanRaw = async (raw: Extract<NativeRegionCaptureEffectResult, { status: 'captured' }>) => {
            const scope = this.ownerScope()
            try {
              this.captureResources.register({
                ...scope,
                captureId: raw.captureId,
                filePath: raw.filePath,
                release: raw.release,
              })
              await this.captureResources.releaseOwned(raw.captureId, scope)
            } catch {
              await raw.release().catch(() => {})
            }
          }

          const handleInteractionStarted = () => {
            if (captureCtx.state !== 'preparing') return
            if (!isStillValid()) {
              captureCtx.state = 'aborted'
              this.followUpGrantSlot?.revoke()
              return
            }
            if (this.executionBudget) {
              captureCtx.lease = this.executionBudget.beginInteractiveCapture()
              if (!captureCtx.lease) {
                captureCtx.state = 'aborted'
                this.followUpGrantSlot?.revoke()
                return
              }
            }
            captureCtx.state = 'interactive'
          }

          const handleSelectionConfirmed = () => {
            if (captureCtx.state === 'cancelled' || captureCtx.state === 'aborted' || captureCtx.state === 'confirmed') return
            if (!isStillValid()) {
              captureCtx.state = 'aborted'
              captureCtx.lease?.cancelOrFail()
              this.followUpGrantSlot?.revoke()
              return
            }
            if (this.executionBudget) {
              if (!captureCtx.lease) {
                // 兼容未单独触发 onInteractionStarted 的内部 mock：仅在当前仍未超时时开启交互租约
                captureCtx.lease = this.executionBudget.beginInteractiveCapture()
                if (!captureCtx.lease) {
                  captureCtx.state = 'aborted'
                  this.followUpGrantSlot?.revoke()
                  return
                }
              }
              const info = captureCtx.lease.confirmSelection()
              if (!info) {
                captureCtx.state = 'aborted'
                this.followUpGrantSlot?.revoke()
                return
              }
              captureCtx.confirmedInfo = info
              captureCtx.state = 'confirmed'
              this.onInteractiveCaptureSettled?.({ remainingComputeMs: info.remainingComputeMs, confirmed: true })
            } else {
              captureCtx.state = 'confirmed'
            }
          }

          const handleCancelled = () => {
            if (captureCtx.state === 'cancelled' || captureCtx.state === 'aborted') return
            captureCtx.state = 'cancelled'
            this.followUpGrantSlot?.revoke()
            if (captureCtx.lease) {
              const info = captureCtx.lease.cancelOrFail()
              this.onInteractiveCaptureSettled?.({ remainingComputeMs: info.remainingComputeMs, confirmed: false })
            }
          }

          try {
            // 交互前准备与跨进程 IPC 延期协商期间不无条件暂停普通计算计时；
            // 若依赖管道延期且协商失败/拒绝，绝不吞错继续长交互。
            if (this.executionBudget && this.onInteractiveCaptureStart) {
              const plannedBeforeDefer = this.executionBudget.getPlannedInteractionBudgetMs()
              if (plannedBeforeDefer === null) return fail('TIMEOUT')
              const requestedAt = this.now()
              const remainingHardWallMs = this.executionBudget.getRemainingHardWallMs()
              const grantedRemainingMs = await abortable(
                Promise.resolve(this.onInteractiveCaptureStart({
                  interactionBudgetMs: plannedBeforeDefer,
                  remainingHardWallMs,
                })),
                signal,
              )
              if (typeof grantedRemainingMs === 'number' && Number.isFinite(grantedRemainingMs)) {
                this.executionBudget.clampHardWallRemainingMs(grantedRemainingMs, requestedAt)
              }
            }
            if (this.executionBudget?.checkExpired()) return fail('TIMEOUT')
            this.check(signal, 'system.screen.capture')

            const effectivePlannedBudgetMs = this.executionBudget
              ? this.executionBudget.getPlannedInteractionBudgetMs()
              : undefined
            if (this.executionBudget && effectivePlannedBudgetMs === null) return fail('TIMEOUT')

            const capturePromise = this.deps.effects.captureRegion({
              hidePluginWindow: request.payload.hidePluginWindow ?? true,
              interactionBudgetMs: effectivePlannedBudgetMs ?? undefined,
              onInteractionStarted: handleInteractionStarted,
              onSelectionConfirmed: handleSelectionConfirmed,
              onCancelled: handleCancelled,
            }, signal)

            // 由交付结果决定清理责任。取消抢先时，即使底层 Promise 已兑现，
            // 也会走同一个回收分支，无需等待尚未完成的原生截图。
            let raw: NativeRegionCaptureEffectResult
            try {
              raw = await abortable(capturePromise, signal)
            } catch (error) {
              if (signal.aborted) {
                void capturePromise.then(result => {
                  if (result.status === 'captured') return releaseOrphanRaw(result)
                }, () => {})
              }
              throw error
            }

            // 任何终态冲突、取消、超时、撤权或运行态失效均必须释放临时文件并拒绝签发后续授权
            if (captureCtx.state === 'cancelled') {
              if (raw.status === 'captured') {
                this.followUpGrantSlot?.revoke()
                await releaseOrphanRaw(raw)
                return fail('INTERNAL_ERROR')
              }
              if (this.executionBudget?.isTimedOut) return fail('TIMEOUT')
              const cancelledResult = { status: 'cancelled' as const }
              validateCapabilityResult(request.method, cancelledResult)
              return cancelledResult
            }
            if (captureCtx.state === 'aborted' || !isStillValid()) {
              if (raw.status === 'captured') {
                this.followUpGrantSlot?.revoke()
                await releaseOrphanRaw(raw)
              }
              if (captureCtx.lease) {
                const info = captureCtx.lease.cancelOrFail()
                this.onInteractiveCaptureSettled?.({ remainingComputeMs: info.remainingComputeMs, confirmed: false })
              }
              if (this.executionBudget?.isTimedOut) return fail('TIMEOUT')
              this.check(signal, 'system.screen.capture')
              return fail('CANCELLED')
            }
            if (raw.status === 'cancelled') {
              handleCancelled()
              if (this.executionBudget?.isTimedOut) return fail('TIMEOUT')
              const cancelledResult = { status: 'cancelled' as const }
              validateCapabilityResult(request.method, cancelledResult)
              return cancelledResult
            }

            // 生产 Node 截图禁止依赖缺失确认帧时凭空补发 25s 续命：必须存在可信选区确认
            if ((this.executionBudget || this.allowCaptureFollowUp) && captureCtx.state !== 'confirmed') {
              this.followUpGrantSlot?.revoke()
              await releaseOrphanRaw(raw)
              return fail('INTERNAL_ERROR')
            }
            if (this.executionBudget && !captureCtx.confirmedInfo) {
              this.followUpGrantSlot?.revoke()
              await releaseOrphanRaw(raw)
              return fail('TIMEOUT')
            }

            const sanitizedResult = {
              status: 'captured' as const,
              captureId: raw.captureId,
              filePath: raw.filePath,
              width: raw.width,
              height: raw.height,
            }
            try {
              validateCapabilityResult(request.method, sanitizedResult)
            } catch (validationError) {
              await releaseOrphanRaw(raw)
              throw validationError
            }
            const scope = this.ownerScope()
            this.captureResources.register({
              ...scope,
              captureId: raw.captureId,
              filePath: raw.filePath,
              release: raw.release,
            })
            if (this.allowCaptureFollowUp && this.followUpGrantSlot) {
              const expiresAt = captureCtx.confirmedInfo
                ? captureCtx.confirmedInfo.postCaptureDeadline
                : (this.now() + 25_000)
              if (this.now() >= expiresAt) {
                await this.captureResources.releaseOwned(raw.captureId, scope)
                return fail('TIMEOUT')
              }
              this.followUpGrantSlot.issue({ ...scope, captureId: raw.captureId }, expiresAt, this.now)
            }
            return sanitizedResult
          } catch (error) {
            if (captureCtx.state !== 'cancelled') {
              captureCtx.state = 'aborted'
              this.followUpGrantSlot?.revoke()
              if (captureCtx.lease) {
                const info = captureCtx.lease.cancelOrFail()
                this.onInteractiveCaptureSettled?.({ remainingComputeMs: info.remainingComputeMs, confirmed: false })
              }
            }
            if (this.executionBudget?.isTimedOut) return fail('TIMEOUT')
            throw error
          } finally {
            rateTicket.releaseInFlight()
          }
        }
        case 'system.releaseCapture': {
          this.check(signal, 'system.screen.capture')
          const outcome = await this.captureResources.releaseOwned(request.payload.captureId, this.ownerScope())
          if (outcome === 'forbidden') return fail('PERMISSION_DENIED')
          if (outcome === 'failed') return fail('INTERNAL_ERROR')
          return null
        }
        case 'clipboard.readText': {
          this.check(signal, 'clipboard.current.read')
          if (!this.deps.effects.hasForegroundGesture()) return fail('USER_CANCELLED')
          if (!this.deps.effects.clipboardReadText) return fail('NOT_AVAILABLE')
          const result = await abortable(this.deps.effects.clipboardReadText(), signal)
          this.check(signal, 'clipboard.current.read')
          validateCapabilityResult(request.method, result); return result
        }
        case 'clipboard.readImage': case 'clipboard.readFiles': {
          this.check(signal, 'clipboard.current.read')
          if (!this.deps.effects.hasForegroundGesture()) return fail('USER_CANCELLED')
          const effect = request.method === 'clipboard.readImage' ? this.deps.effects.clipboardReadImage : this.deps.effects.clipboardReadFiles
          if (!effect) return fail('NOT_AVAILABLE')
          const result: string | string[] | null = await abortable(Promise.resolve(effect() as Promise<string | string[] | null>), signal)
          this.check(signal, 'clipboard.current.read'); validateCapabilityResult(request.method, result); return result
        }
        case 'clipboard.writeImage': case 'clipboard.writeFiles': {
          this.check(signal, 'clipboard.write')
          if (!this.deps.effects.hasForegroundGesture()) return fail('USER_CANCELLED')
          if (request.method === 'clipboard.writeImage') {
            if (!this.deps.effects.clipboardWriteImage) return fail('NOT_AVAILABLE')
            await abortable(this.deps.effects.clipboardWriteImage(request.payload.dataUrl), signal)
          } else {
            if (!this.deps.effects.clipboardWriteFiles) return fail('NOT_AVAILABLE')
            await abortable(this.deps.effects.clipboardWriteFiles(request.payload.paths), signal)
          }
          this.check(signal, 'clipboard.write'); return null
        }
        case 'clipboard.history': {
          this.check(signal, 'clipboard.history.read')
          if (!this.deps.effects.clipboardHistory) return fail('NOT_AVAILABLE')
          const result = await abortable(this.deps.effects.clipboardHistory(request.payload), signal)
          this.check(signal, 'clipboard.history.read')
          validateCapabilityResult(request.method, result); return result as unknown as JsonValue
        }
        case 'clipboard.readHistoryImage': {
          this.check(signal, 'clipboard.history.read')
          if (!this.deps.effects.clipboardReadHistoryImage) return fail('NOT_AVAILABLE')
          const result = await abortable(this.deps.effects.clipboardReadHistoryImage(request.payload.seq, request.payload.thumbnail), signal)
          this.check(signal, 'clipboard.history.read')
          validateCapabilityResult(request.method, result); return result
        }
        case 'clipboard.subscribe': case 'clipboard.unsubscribe': return fail('NOT_AVAILABLE')
        case 'context.activeWindow': {
          const result = this.activeWindow ? {
            ...this.activeWindow,
            rect: { ...this.activeWindow.rect },
          } : null
          validateCapabilityResult(request.method, result)
          return result as unknown as JsonValue
        }
        case 'context.currentFolder': {
          const result = this.currentFolderPath
          validateCapabilityResult(request.method, result)
          return result
        }
        case 'context.currentBrowserUrl': {
          const result = this.currentBrowserUrlValue
          validateCapabilityResult(request.method, result)
          return result
        }
        case 'files.select': {
          this.check(signal, 'system.file.select')
          if (!this.deps.effects.choosePaths) return fail('NOT_AVAILABLE')
          if (!this.deps.effects.hasForegroundGesture()) return fail('USER_CANCELLED')
          const payload = request.payload
          const selected = payload.mode === 'save'
            ? await abortable(this.deps.effects.choosePaths('file', false, {
              mode: 'save',
              ...(payload.defaultPath !== undefined ? { defaultPath: payload.defaultPath } : {}),
              ...(payload.filters !== undefined ? { filters: payload.filters } : {}),
              ...(payload.title !== undefined ? { title: payload.title } : {}),
            }), signal)
            : await abortable(this.deps.effects.choosePaths(payload.kind, payload.multiple, {
              mode: 'open',
              ...(payload.filters !== undefined ? { filters: payload.filters } : {}),
              ...(payload.title !== undefined ? { title: payload.title } : {}),
            }), signal)
          this.check(signal, 'system.file.select')
          validateCapabilityResult(request.method, selected)
          return selected
        }
        case 'files.saveText': {
          this.check(signal, 'system.file.save')
          if (!this.deps.effects.saveText) return fail('NOT_AVAILABLE')
          if (this.saveTextBusy) return fail('LIMIT_EXCEEDED')
          if (!this.deps.effects.hasForegroundGesture()) return fail('USER_CANCELLED')
          this.rate('saveText', 20)
          const suggestedName = request.payload.suggestedName ?? 'ocr-result.txt'
          validateSuggestedTextFilename(suggestedName)
          if (Buffer.byteLength(request.payload.text, 'utf8') > SAVE_TEXT_MAX_BYTES) return fail('LIMIT_EXCEEDED')
          const requestContextEpoch = this.contextEpoch
          const saveController = new AbortController()
          const forwardAbort = () => saveController.abort()
          if (signal.aborted || this.controller.signal.aborted) {
            saveController.abort()
          } else {
            signal.addEventListener('abort', forwardAbort, { once: true })
            this.controller.signal.addEventListener('abort', forwardAbort, { once: true })
          }
          const mayCommit = () => !signal.aborted
            && !this.controller.signal.aborted
            && !saveController.signal.aborted
            && this.contextEpoch === requestContextEpoch
            && this.deps.isRuntimeCurrent()
            && this.deps.authority.isCurrent('system.file.save')
          this.saveTextBusy = true
          this.activeSaveController = saveController
          let saveSlotReleased = false
          const releaseSaveSlot = () => {
            if (saveSlotReleased) return
            saveSlotReleased = true
            try {
              signal.removeEventListener('abort', forwardAbort)
              this.controller.signal.removeEventListener('abort', forwardAbort)
            } catch {
              // 卸载监听器兜底，确保不阻断保存槽位释放
            }
            if (this.activeSaveController === saveController) {
              this.activeSaveController = null
              this.saveTextBusy = false
            }
          }
          let saveWork: Promise<SaveTextResult>
          try {
            saveWork = Promise.resolve(this.deps.effects.saveText({ text: request.payload.text, suggestedName }, mayCommit, saveController.signal))
          } catch (error) {
            releaseSaveSlot()
            throw error
          }
          // 显式同时观察 fulfilled/rejected 分支以清理保存槽位，避免 saveWork.finally() 派生出未处理的拒绝 Promise；
          // 外层提前中止时仍保持 saveTextBusy，直到当前底层保存任务真正结算才释放。
          const onSaveWorkSettled = () => {
            try {
              releaseSaveSlot()
            } catch {
              // 兜底保护，防止清理异常转化为未处理拒绝
            }
          }
          void saveWork.then(onSaveWorkSettled, onSaveWorkSettled)
          const saved = await abortable(saveWork, saveController.signal)
          if (this.contextEpoch !== requestContextEpoch) return fail('CANCELLED')
          this.check(signal, 'system.file.save')
          validateCapabilityResult(request.method, saved)
          return saved as unknown as JsonValue
        }
        case 'files.openPath': {
          this.check(signal, 'system.path.open')
          if (!this.deps.effects.openPath) return fail('NOT_AVAILABLE')
          if (!this.deps.effects.hasForegroundGesture()) return fail('USER_CANCELLED')
          if (!isSafeLocalFilePath(request.payload.path)) return fail('INVALID_REQUEST')
          if (await this.deps.effects.openPath(request.payload.path)) return fail('NOT_AVAILABLE')
          this.check(signal, 'system.path.open'); return null
        }
        case 'files.showInFolder': {
          this.check(signal, 'system.path.open')
          if (!this.deps.effects.showItemInFolder) return fail('NOT_AVAILABLE')
          if (!isSafeLocalFilePath(request.payload.path)) return fail('INVALID_REQUEST')
          // 只读资源管理器定位（非破坏性），不要求前台手势
          await abortable(Promise.resolve(this.deps.effects.showItemInFolder(request.payload.path)), signal)
          this.check(signal, 'system.path.open'); return null
        }
        case 'files.trash': {
          this.check(signal, 'system.file.trash')
          if (!this.deps.effects.trashItem) return fail('NOT_AVAILABLE')
          if (!this.deps.effects.hasForegroundGesture()) return fail('USER_CANCELLED')
          if (!isSafeLocalFilePath(request.payload.path) || /^[a-z]:[\\/]*$/i.test(request.payload.path)) return fail('INVALID_REQUEST')
          try {
            await abortable(this.deps.effects.trashItem(request.payload.path), signal)
          } catch (error) {
            if (error instanceof BridgeWireError) throw error
            return fail('INVALID_REQUEST')
          }
          this.check(signal, 'system.file.trash'); return null
        }
        case 'files.getIcon': {
          this.check(signal, 'system.file.icon')
          if (!this.deps.effects.getFileIcon) return fail('NOT_AVAILABLE')
          if (!isSafeLocalFilePath(request.payload.path)) return fail('INVALID_REQUEST')
          // 只读系统图标查询，不要求手势，按 60 次/分钟限流
          this.rate('file.icon', 60)
          const icon = await abortable(this.deps.effects.getFileIcon(request.payload.path), signal)
          this.check(signal, 'system.file.icon')
          const result = icon && typeof icon.dataUrl === 'string' && Buffer.byteLength(icon.dataUrl, 'utf8') <= 65536
            ? { dataUrl: icon.dataUrl }
            : null
          validateCapabilityResult(request.method, result)
          return result
        }
        case 'files.getKnownPath': {
          this.check(signal, 'system.path.open')
          if (typeof request.payload.name !== 'string' || !KNOWN_SYSTEM_PATH_NAMES.has(request.payload.name)) {
            return fail('INVALID_REQUEST')
          }
          if (!this.deps.effects.getKnownPath) return fail('NOT_AVAILABLE')
          const knownPath = await abortable(Promise.resolve(this.deps.effects.getKnownPath(request.payload.name)), signal)
          this.check(signal, 'system.path.open')
          validateCapabilityResult(request.method, knownPath)
          return knownPath
        }
        case 'files.startDrag': {
          this.check(signal, 'system.file.drag')
          if (!this.deps.effects.startFileDrag) return fail('NOT_AVAILABLE')
          if (!this.deps.effects.hasForegroundGesture()) return fail('USER_CANCELLED')
          if (!request.payload.files.every(isSafeLocalFilePath)) return fail('INVALID_REQUEST')
          if (request.payload.icon !== undefined && !isSafeDragIconDataUrl(request.payload.icon)) return fail('INVALID_REQUEST')
          await abortable(this.deps.effects.startFileDrag(request.payload.files, request.payload.icon), signal)
          this.check(signal, 'system.file.drag'); return null
        }
        case 'system.keyboardTap': {
          this.check(signal, 'system.input.simulate')
          if (!this.deps.effects.keyboardTap) return fail('NOT_AVAILABLE')
          if (!this.deps.effects.hasForegroundGesture()) return fail('USER_CANCELLED')
          await abortable(this.deps.effects.keyboardTap(request.payload.key, request.payload.modifiers), signal)
          this.check(signal, 'system.input.simulate'); return null
        }
        case 'system.typeText': {
          this.check(signal, 'system.input.simulate')
          if (!this.deps.effects.typeText) return fail('NOT_AVAILABLE')
          if (!this.deps.effects.hasForegroundGesture()) return fail('USER_CANCELLED')
          let chars = 0
          for (const _ch of request.payload.text) chars++
          this.consumeTypeTextBudget(chars)
          await abortable(this.deps.effects.typeText(request.payload.text), signal)
          this.check(signal, 'system.input.simulate'); return null
        }
        case 'system.mouseMove': {
          this.check(signal, 'system.input.simulate')
          if (!this.deps.effects.mouseMove) return fail('NOT_AVAILABLE')
          if (!this.deps.effects.hasForegroundGesture()) return fail('USER_CANCELLED')
          await abortable(this.deps.effects.mouseMove(request.payload.x, request.payload.y), signal)
          this.check(signal, 'system.input.simulate'); return null
        }
        case 'system.mouseClick': {
          this.check(signal, 'system.input.simulate')
          if (!this.deps.effects.mouseClick) return fail('NOT_AVAILABLE')
          if (!this.deps.effects.hasForegroundGesture()) return fail('USER_CANCELLED')
          await abortable(this.deps.effects.mouseClick(request.payload?.button, request.payload?.double), signal)
          this.check(signal, 'system.input.simulate'); return null
        }
        case 'system.getCursorPoint': {
          // 允许 system.input.simulate 或 system.screen.capture 任一授权只读读取光标坐标，方便取色插件无需申请模拟输入权限
          if (!this.deps.authority.isCurrent('system.input.simulate') && !this.deps.authority.isCurrent('system.screen.capture')) return fail('PERMISSION_DENIED')
          if (!this.deps.effects.getCursorPoint) return fail('NOT_AVAILABLE')
          const point = await abortable(this.deps.effects.getCursorPoint(), signal)
          if (!this.deps.authority.isCurrent('system.input.simulate') && !this.deps.authority.isCurrent('system.screen.capture')) return fail('PERMISSION_DENIED')
          validateCapabilityResult(request.method, point)
          return { x: point.x, y: point.y }
        }
        case 'system.getPixelColor': {
          this.check(signal, 'system.screen.capture')
          if (!this.deps.effects.getPixelColor) return fail('NOT_AVAILABLE')
          const color = await abortable(this.deps.effects.getPixelColor(request.payload.x, request.payload.y), signal)
          this.check(signal, 'system.screen.capture')
          validateCapabilityResult(request.method, color)
          return { hex: color.hex, r: color.r, g: color.g, b: color.b, x: color.x, y: color.y }
        }
        case 'host.info': {
          if (!this.deps.effects.getHostInfo) return fail('NOT_AVAILABLE')
          const info = this.deps.effects.getHostInfo()
          const result = {
            appName: info.appName,
            appVersion: info.appVersion,
            protocolMajor: info.protocolMajor,
            platform: info.platform,
            arch: info.arch,
            supportedCapabilities: [...info.supportedCapabilities],
            isDarkColors: info.isDarkColors,
          }
          validateCapabilityResult(request.method, result)
          return result
        }
        case 'host.capabilities': {
          this.check(signal)
          const manifest = this.deps.authority.snapshot.manifest
          const feature = manifest.features.find(item => item.id === this.deps.authority.featureId)
          if (!feature) return fail('STALE_RUNTIME')
          const required = [...(feature.requiredCapabilities ?? [])]
          const optional = [...((feature as { optionalCapabilities?: readonly string[] }).optionalCapabilities ?? [])]
          const declared = [...new Set([...required, ...optional])]
          const granted = declared.filter(cap => this.deps.authority.isCurrent(cap as WebCapability))
          const supportedMethods = [
            'manifest.optionalCapabilities',
            'host.capabilities',
            'host.redirect.userGesture',
            ...(this.deps.effects.saveText ? ['files.saveText'] : []),
          ]
          const result: HostCapabilitiesInfo = { required, optional, granted, supportedMethods }
          validateCapabilityResult(request.method, result)
          return result as unknown as JsonValue
        }
        case 'host.hideWindow': {
          this.check(signal, 'plugin.window.manage')
          if (!this.deps.effects.hideCurrentWindow) return fail('NOT_AVAILABLE')
          await abortable(this.deps.effects.hideCurrentWindow(), signal)
          return null
        }
        case 'host.returnToLauncher': {
          this.check(signal, 'plugin.window.manage')
          if (!this.deps.effects.returnToLauncher) return fail('NOT_AVAILABLE')
          if (!this.deps.effects.hasForegroundGesture()) return fail('USER_CANCELLED')
          await abortable(this.deps.effects.returnToLauncher(), signal)
          this.check(signal, 'plugin.window.manage')
          return null
        }
        case 'host.redirect': {
          this.check(signal, 'plugin.navigation')
          if (this.executionBudget?.checkExpired()) {
            this.followUpGrantSlot?.revoke()
            return fail('TIMEOUT')
          }
          if (!this.deps.effects.redirectFeature) {
            // 缺少宿主分发服务不属于经可信校验的业务前置拒绝，撤销后续授权并返回不可回退错误，防止误触发自动复制
            this.followUpGrantSlot?.revoke()
            return fail('INTERNAL_ERROR')
          }
          let redirectGrant: RedirectGrantAttempt | null = null
          let effectiveDepth = this.redirectDepth
          if (this.deps.effects.consumeRedirectGesture) {
            // 窗口运行时由宿主主进程可信输入钩子核验当前窗口/上下文代次的新手势：
            // 1. 同一手势最多允许触发一次独立跳转（杜绝同手势连跳）；
            // 2. 前序自动重定向深度 >= 1 且未获真实新手势时保持 REDIRECT_DEPTH_EXCEEDED；
            // 3. 仅在获可信新手势时对本次调用采用 effectiveDepth = 0，绝不修改 this.redirectDepth。
            const gestureOutcome = this.deps.effects.consumeRedirectGesture()
            if (gestureOutcome.granted && gestureOutcome.freshUserGesture) {
              effectiveDepth = 0
            } else if (gestureOutcome.alreadyUsedForRedirect || this.redirectDepth >= 1) {
              throw Object.assign(new Error('Redirect depth exceeded'), { code: 'REDIRECT_DEPTH_EXCEEDED' })
            } else {
              return fail('USER_CANCELLED')
            }
          } else {
            if (this.redirectDepth >= 1) {
              throw Object.assign(new Error('Redirect depth exceeded'), { code: 'REDIRECT_DEPTH_EXCEEDED' })
            }
            if (!this.deps.effects.hasForegroundGesture()) {
              redirectGrant = this.followUpGrantSlot?.tryBeginRedirect(this.ownerScope()) ?? null
              if (!redirectGrant) return fail('USER_CANCELLED')
            }
          }
          try {
            this.rate('redirect', 20)
            await abortable(this.deps.effects.redirectFeature({ ...request.payload, depth: effectiveDepth }), signal)
            this.check(signal, 'plugin.navigation')
            redirectGrant?.commitSuccess()
            return null
          } catch (error) {
            const explicitPreDispatch = isPreDispatchRedirectRejection(error)
            const timedOut = Boolean(this.executionBudget?.isTimedOut || this.executionBudget?.checkExpired())
            const cancelled = signal.aborted || this.controller.signal.aborted
            const authorityValid = this.deps.isRuntimeCurrent() && this.deps.authority.isCurrent('plugin.navigation')
            const canGrantFallback = !timedOut && !cancelled && authorityValid && explicitPreDispatch

            if (redirectGrant) {
              // 仅在未超时、未取消、权限与运行态仍有效且具备宿主私有前置拒绝标记时才回退至 FallbackClipboardOnly；
              // 分发后异常（含 SDK BridgeWireError）、限流、超时、取消、撤权一律撤销授权，严禁双重副作用。
              if (canGrantFallback) {
                redirectGrant.commitExplicitPreDispatchRejection()
              } else {
                redirectGrant.commitUncertainOrFailure()
              }
            }

            // 最高优先级控制状态裁决：超时 / 取消 / 撤权，统一覆盖普通 Error 与 BridgeWireError
            if (timedOut) return fail('TIMEOUT')
            if (cancelled) return fail('CANCELLED')
            if (!authorityValid) return fail('PERMISSION_DENIED')

            const code = error && typeof error === 'object' && 'code' in error && typeof error.code === 'string' ? error.code : undefined

            // 仅凭宿主不可伪造私有前置拒绝标记才允许映射可回退业务错误码；绝不透传私有标记给插件
            if (explicitPreDispatch) {
              if (code === 'REDIRECT_DEPTH_EXCEEDED') {
                throw Object.assign(new Error('Redirect depth exceeded'), { code: 'REDIRECT_DEPTH_EXCEEDED' })
              }
              if (code === 'CONTEXT_NOT_ACCEPTED') {
                throw Object.assign(new Error('Target feature does not accept this redirect context'), { code: 'CONTEXT_NOT_ACCEPTED' })
              }
              if (code === 'PERMISSION_DENIED') return fail('PERMISSION_DENIED')
              if (code === 'LIMIT_EXCEEDED') return fail('LIMIT_EXCEEDED')
              if (code === 'INVALID_REQUEST') return fail('INVALID_REQUEST')
              if (
                code === 'PLUGIN_DISABLED'
                || code === 'NOT_INSTALLED'
                || code === 'FEATURE_NOT_FOUND'
                || code === 'FEATURE_UNAVAILABLE'
                || code === 'ACTION_NOT_DECLARED'
                || code === 'UNSUPPORTED_FEATURE_KIND'
                || code === 'NOT_AVAILABLE'
                || code === 'STALE_REQUEST'
              ) {
                return fail('NOT_AVAILABLE')
              }
              return fail('NOT_AVAILABLE')
            }

            // 未获前置拒绝标记（分发后抛出普通 Error 或 SDK BridgeWireError 同名码、限流等）：
            // 统一按不确定失败处理，严禁对外透传 NOT_AVAILABLE / LIMIT_EXCEEDED / CONTEXT_NOT_ACCEPTED 触发误复制请求
            if (code === 'CANCELLED') return fail('CANCELLED')
            if (code === 'USER_CANCELLED') return fail('USER_CANCELLED')
            if (code === 'TIMEOUT') return fail('TIMEOUT')
            if (code === 'PERMISSION_DENIED') return fail('PERMISSION_DENIED')
            if (code === 'REDIRECT_DEPTH_EXCEEDED') {
              throw Object.assign(new Error('Redirect depth exceeded'), { code: 'REDIRECT_DEPTH_EXCEEDED' })
            }
            return fail('INTERNAL_ERROR')
          }
        }
        case 'context.current': {
          if (this.contextExpired || this.context && this.now() >= this.contextCreatedAt + (this.contextDelivered ? 600000 : 30000)) {
            this.context = null; this.contextExpired = true; clearTimeout(this.contextTimer); fail('CONTEXT_EXPIRED')
          }
          if (!this.context) return null
          const result = this.context.type === 'text' ? { ...this.context } : { ...this.context, items: this.context.items.map(item => ({ ...item })) }
          this.contextDelivered = true; this.armContextExpiry(600000)
          if (result.source === 'clipboard') { this.context = null; clearTimeout(this.contextTimer) }
          return result
        }
        case 'shortcuts.current': {
          const pluginId = this.deps.authority.snapshot.manifest.id
          const result = this.deps.effects.getFeatureShortcut?.(pluginId, this.deps.authority.featureId) ?? null
          validateCapabilityResult(request.method, result)
          return result
        }
        case 'storage.secrets.get': case 'storage.secrets.set': case 'storage.secrets.delete': case 'storage.secrets.list': {
          this.check(signal, 'plugin.storage.secrets'); this.rate('storage', 60)
          const id = this.deps.authority.snapshot.manifest.id
          let result: unknown = null
          const mayCommit = () => !signal.aborted && this.deps.isRuntimeCurrent() && this.deps.authority.isCurrent('plugin.storage.secrets')
          if (request.method === 'storage.secrets.list') result = await abortable(this.deps.store.listSecrets(id), signal)
          else if (request.method === 'storage.secrets.get') result = await abortable(this.deps.store.getSecret(id, request.payload.key), signal)
          else if (request.method === 'storage.secrets.set') await abortable(this.deps.store.setSecret(id, request.payload.key, request.payload.value, mayCommit), signal)
          else if (request.method === 'storage.secrets.delete') await abortable(this.deps.store.deleteSecret(id, request.payload.key, mayCommit), signal)
          this.check(signal, 'plugin.storage.secrets'); validateCapabilityResult(request.method, result)
          return result === null ? null : result as JsonValue
        }
        case 'storage.get': case 'storage.set': case 'storage.delete': case 'storage.list':
        case 'storage.files.list': case 'storage.files.read': case 'storage.files.write': case 'storage.files.delete':
        case 'storage.backup.export': case 'storage.backup.import': {
          const readOnly = request.method === 'storage.get' || request.method === 'storage.list'
            || request.method === 'storage.files.list' || request.method === 'storage.files.read' || request.method === 'storage.backup.export'
          const cap = readOnly ? 'plugin.storage.read' : 'plugin.storage.write'
          this.check(signal, cap); this.rate('storage', 60)
          const id = this.deps.authority.snapshot.manifest.id
          let result: unknown = null
          const mayCommit = () => !signal.aborted && this.deps.isRuntimeCurrent() && this.deps.authority.isCurrent(cap)
          if (request.method === 'storage.list') result = await abortable(this.deps.store.listDataKeys(id, request.payload.prefix), signal)
          else if (request.method === 'storage.get') result = await abortable(this.deps.store.readData(id, request.payload.key), signal)
          else if (request.method === 'storage.set') await abortable(this.deps.store.writeData(id, request.payload.key, request.payload.value, mayCommit), signal)
          else if (request.method === 'storage.delete') await abortable(this.deps.store.deleteData(id, request.payload.key, mayCommit), signal)
          else if (request.method === 'storage.files.list') result = await abortable(this.deps.store.listFiles(id, request.payload.prefix), signal)
          else if (request.method === 'storage.files.read') result = await abortable(this.deps.store.readFile(id, request.payload.path), signal)
          else if (request.method === 'storage.files.write') await abortable(this.deps.store.writeFile(id, request.payload.path, request.payload.data, mayCommit), signal)
          else if (request.method === 'storage.files.delete') await abortable(this.deps.store.deleteFile(id, request.payload.path, mayCommit), signal)
          else if (request.method === 'storage.backup.export') result = await abortable(this.deps.store.exportBackup(id), signal)
          else if (request.method === 'storage.backup.import') await abortable(this.deps.store.importBackup(id, request.payload.backup, mayCommit), signal)
          this.check(signal, cap); validateCapabilityResult(request.method, result)
          if (result === null) return null
          return result as JsonValue
        }
        case 'config.get': case 'config.set': {
          const cap = request.method === 'config.get' ? 'plugin.config.read' : 'plugin.config.write'
          this.check(signal, cap); this.rate('config', 60)
          const snapshot = this.deps.authority.snapshot
          if (!isValidatedPluginPackageSnapshotV3(snapshot)) return fail('CONFIGURATION_NOT_DECLARED')
          const manifest = snapshot.manifest
          if (!manifest.configuration) return fail('CONFIGURATION_NOT_DECLARED')
          const mayCommit = () => !signal.aborted && this.deps.isRuntimeCurrent() && this.deps.authority.isCurrent(cap)
          let result: JsonValue = null
          if (request.method === 'config.get') result = await abortable(this.deps.store.configuration.get(manifest), signal)
          else await abortable(this.deps.store.configuration.set(manifest, request.payload.key, request.payload.value, mayCommit), signal)
          this.check(signal, cap); validateCapabilityResult(request.method, result); return result
        }
        case 'ai.models': {
          this.check(signal, 'sharedAI.complete')
          if (!this.deps.effects.listAIModels) return fail('NOT_AVAILABLE')
          const models = await abortable(this.deps.effects.listAIModels(), signal)
          this.check(signal, 'sharedAI.complete')
          validateCapabilityResult(request.method, models)
          return models as unknown as JsonValue
        }
        case 'ai.stream': {
          this.check(signal, 'sharedAI.complete')
          if (this.aiBusy) fail('LIMIT_EXCEEDED')
          if (!this.deps.effects.hasForegroundGesture()) return fail('USER_CANCELLED')
          if (!this.deps.effects.streamAI) return fail('NOT_AVAILABLE')
          this.rate('ai', 15); this.aiBusy = true
          const streamController = new AbortController()
          let timedOut = false
          const onOuterAbort = () => streamController.abort()
          signal.addEventListener('abort', onOuterAbort, { once: true })
          const streamTimer = setTimeout(() => {
            timedOut = true
            streamController.abort()
          }, 120_000)
          streamTimer.unref?.()
          try {
            if (!await abortable(this.deps.effects.isAIConfigured(), streamController.signal)) fail('NOT_AVAILABLE')
            this.check(streamController.signal, 'sharedAI.complete')
            const response = await abortable(
              this.deps.effects.streamAI(request.payload.prompt, streamController.signal, chunk => {
                if (streamController.signal.aborted) return
                streamSink?.({ streamId: request.payload.streamId, ...chunk })
              }),
              streamController.signal,
            )
            this.check(streamController.signal, 'sharedAI.complete')
            const result = { text: response.text }
            validateCapabilityResult(request.method, result)
            return result
          } catch (error) {
            if (timedOut) return fail('TIMEOUT')
            throw error
          } finally {
            clearTimeout(streamTimer)
            signal.removeEventListener('abort', onOuterAbort)
            this.aiBusy = false
          }
        }
        case 'ai.complete': {
          this.check(signal, 'sharedAI.complete')
          if (this.aiBusy) fail('LIMIT_EXCEEDED')
          if (!this.deps.effects.hasForegroundGesture()) return fail('USER_CANCELLED')
          this.rate('ai', 15); this.aiBusy = true
          try {
            if (!await abortable(this.deps.effects.isAIConfigured(), signal)) fail('NOT_AVAILABLE')
            this.check(signal, 'sharedAI.complete')
            const response = await abortable(this.deps.effects.completeAI(request.payload.prompt, signal), signal)
            this.check(signal, 'sharedAI.complete')
            if (typeof response.outputTokens !== 'number' || !Number.isSafeInteger(response.outputTokens) || response.outputTokens < 0) return fail('NOT_AVAILABLE')
            if (response.outputTokens > 1024) fail('LIMIT_EXCEEDED')
            const result = { text: response.text }; validateCapabilityResult(request.method, result); return result
          } finally { this.aiBusy = false }
        }
        case 'external.open':
          this.check(signal, 'external.open')
          if (!this.deps.effects.externalOpen) return fail('NOT_AVAILABLE')
          // 已在 Manager 授予 external.open 权限时，仅校验真实前台手势即直接打开，与 files.openPath / system.browserOpen 保持一致
          if (!this.deps.effects.hasForegroundGesture()) return fail('USER_CANCELLED')
          await abortable(this.deps.effects.externalOpen(request.payload.url), signal)
          this.check(signal, 'external.open')
          return null
        case 'clipboard.write':
          this.check(signal, 'clipboard.write')
          if (this.executionBudget?.checkExpired()) {
            this.followUpGrantSlot?.revoke()
            return fail('TIMEOUT')
          }
          // 已在 Manager 授予 clipboard.write 权限时，校验原始前台手势或限定用途的 CaptureFollowUpGrant 一次消费
          if (!this.deps.effects.hasForegroundGesture() && !(this.followUpGrantSlot?.tryConsumeClipboard(this.ownerScope()) ?? false)) {
            return fail('USER_CANCELLED')
          }
          await abortable(Promise.resolve(this.deps.effects.clipboardWrite(request.payload.text)), signal)
          this.check(signal, 'clipboard.write')
          return null
      }
      return fail('NOT_AVAILABLE')
    } catch (error) {
      if (error instanceof BridgeWireError) throw error
      this.check(signal)
      const code = error && typeof error === 'object' && 'code' in error ? error.code : undefined
      const message = error instanceof Error ? error.message : ''
      if (code === 'REDIRECT_DEPTH_EXCEEDED' || code === 'CONTEXT_NOT_ACCEPTED') throw error
      if (code === 'CONFIGURATION_NOT_DECLARED' || code === 'CONFIGURATION_KEY_NOT_FOUND' || code === 'CONFIG_INCOMPATIBLE') return fail(code)
      if (code === 'TIMEOUT' || message === 'CAPTURE_TIMEOUT') return fail('TIMEOUT')
      if (code === 'SCREEN_CAPTURE_UNAVAILABLE' || code === 'NOT_AVAILABLE' || code === 'FEATURE_UNAVAILABLE' || code === 'UNSUPPORTED_FEATURE_KIND' || message === 'CAPTURE_FAILED' || message === 'INVALID_CAPTURE' || message === 'INVALID_CAPTURE_SIZE') return fail('NOT_AVAILABLE')
      if (code === 'LIMIT_EXCEEDED' || code === 'STORAGE_LIMIT' || message === 'CAPTURE_BUSY' || message === 'CAPTURE_TOO_LARGE') return fail('LIMIT_EXCEEDED')
      if (code === 'INVALID_INPUT' || code === 'UNSUPPORTED_COMBINATION' || code === 'INVALID_REQUEST') return fail('INVALID_REQUEST')
      return fail('INTERNAL_ERROR')
    }
  }
}
