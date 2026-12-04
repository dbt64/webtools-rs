import { BridgeWireError, type JsonValue } from 'webtools-plugin-sdk/internal/web/protocol.mjs'
import { validateCapabilityRequest, validateCapabilityResult, type AIModelInfo, type CapabilityRequest, type ClipboardHistoryPage, type ClipboardHistoryQuery, type CursorPoint, type FileDialogFilter, type HostInfo, type HostRedirectInput, type KeyboardModifier, type KnownSystemPathName, type MouseButton, type PixelColorInfo, type WindowContextInfo } from 'webtools-plugin-sdk/internal/web/capability-methods.mjs'
import type { PluginConsent } from './permission-broker.ts'
import type { PluginStore } from './plugin-store.ts'
import { isWebFeatureAuthority, type WebFeatureAuthority, type WebCapability } from './web-feature-authority.ts'
import { isValidatedPluginPackageSnapshotV3 } from './validated-plugin-package-snapshot.ts'
import type { SharedAIService } from '../services/shared-ai-service.ts'
import { validateInvocationContext, acceptsInvocationContext, type InvocationContext } from 'webtools-plugin-sdk/internal/web/invocation-context.mjs'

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
  getFeatureShortcut?(pluginId: string, featureId: string): string | null
}
interface Dependencies {
  authority: WebFeatureAuthority; store: PluginStore; effects: WebCapabilityEffects
  isRuntimeCurrent(): boolean; context?: InvocationTextContext; activeWindow?: WindowContextInfo | null; redirectDepth?: number; now?: () => number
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
  private readonly redirectDepth: number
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
  private removeRevoke: () => void = () => {}
  constructor(deps: Dependencies) {
    if (!isWebFeatureAuthority(deps.authority) || !deps.authority.isCurrent()) fail('UNAUTHORIZED')
    this.deps = { authority: deps.authority, store: deps.store, effects: deps.effects, isRuntimeCurrent: deps.isRuntimeCurrent }
    this.now = deps.now ?? (() => performance.now())
    this.redirectDepth = deps.redirectDepth ?? 0
    this.setContext(deps.context)
    this.setActiveWindow(deps.activeWindow)
    this.removeRevoke = deps.authority.onRevoke(() => this.dispose())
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
    this.controller.abort(); this.context = null; clearTimeout(this.contextTimer); this.rates.clear(); this.removeRevoke()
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
          if (!this.deps.effects.redirectFeature) return fail('NOT_AVAILABLE')
          if (this.redirectDepth >= 1) {
            throw Object.assign(new Error('Redirect depth exceeded'), { code: 'REDIRECT_DEPTH_EXCEEDED' })
          }
          if (!this.deps.effects.hasForegroundGesture()) return fail('USER_CANCELLED')
          this.rate('redirect', 20)
          await abortable(this.deps.effects.redirectFeature({ ...request.payload, depth: this.redirectDepth }), signal)
          this.check(signal, 'plugin.navigation'); return null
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
          // 已在 Manager 授予 clipboard.write 权限时，与 clipboard.writeImage / clipboard.writeFiles 对齐：校验前台手势直接静默写入，不再反复弹确认框与限流
          if (!this.deps.effects.hasForegroundGesture()) return fail('USER_CANCELLED')
          await abortable(Promise.resolve(this.deps.effects.clipboardWrite(request.payload.text)), signal)
          this.check(signal, 'clipboard.write')
          return null
      }
      return fail('NOT_AVAILABLE')
    } catch (error) {
      if (error instanceof BridgeWireError) throw error
      this.check(signal)
      const code = error && typeof error === 'object' && 'code' in error ? error.code : undefined
      if (code === 'REDIRECT_DEPTH_EXCEEDED' || code === 'CONTEXT_NOT_ACCEPTED') throw error
      if (code === 'CONFIGURATION_NOT_DECLARED' || code === 'CONFIGURATION_KEY_NOT_FOUND' || code === 'CONFIG_INCOMPATIBLE') return fail(code)
      if (code === 'SCREEN_CAPTURE_UNAVAILABLE' || code === 'NOT_AVAILABLE' || code === 'FEATURE_UNAVAILABLE' || code === 'UNSUPPORTED_FEATURE_KIND') return fail('NOT_AVAILABLE')
      if (code === 'LIMIT_EXCEEDED' || code === 'STORAGE_LIMIT') return fail('LIMIT_EXCEEDED')
      if (code === 'INVALID_INPUT' || code === 'UNSUPPORTED_COMBINATION' || code === 'INVALID_REQUEST') return fail('INVALID_REQUEST')
      return fail('INTERNAL_ERROR')
    }
  }
}
