import { WebContentsView, ipcMain, type BrowserWindow, type Rectangle, type Session, type NativeImage } from 'electron'
import { appendFileSync } from 'node:fs'
import { isAbsolute, join } from 'node:path'
import { WebPluginBridge } from './web-plugin-bridge.ts'
import { PLUGIN_BRIDGE_CLIENT_ROUTE, PLUGIN_BRIDGE_HOST_ROUTE, PLUGIN_RUNTIME_PRELOAD_ERROR_ROUTE } from './web-plugin-bridge-routes.ts'
import { buildRuntimeResourceUrl, createRuntimeOrigin, parseRuntimePackageUrl, selectValidatedWebFeature } from './web-runtime-policy.ts'
import type { ValidatedPluginRuntimeSnapshot } from './package-validator.ts'
import { isValidatedPluginRuntimeSnapshot } from './package-validator.ts'
import { isWebFeatureAuthority, type WebFeatureAuthority } from './web-feature-authority.ts'
import { WebHostCapabilities, type InvocationTextContext, type WebCapabilityEffects } from './web-host-capabilities.ts'
import type { CaptureResourceRegistry } from './capture-resource-registry.ts'
import type { RegionCaptureRateLimiter } from './region-capture-rate-limiter.ts'
import type { PluginStore } from './plugin-store.ts'
import { tracePluginRuntimeAcceptance } from './plugin-runtime-acceptance-trace.ts'
import type { PluginRuntimeDiagnostics } from './plugin-runtime-diagnostics.ts'
import { pluginRuntimeSession } from './plugin-runtime-session.ts'
import { nextRuntimeGeneration } from './runtime-generation.ts'
import type { PluginThemeSource } from './plugin-window-theme.ts'
import { BridgeWireError, type ClipboardHistoryEntry, type JsonValue } from 'webtools-plugin-sdk/internal/web/protocol.mjs'
import type { CapabilityRequest, WindowContextInfo } from 'webtools-plugin-sdk/internal/web/capability-methods.mjs'
import type { PluginSearchUiAction } from './plugin-window-chrome-contract.ts'

const LOAD_TIMEOUT_MS = 15_000
const CLEANUP_TIMEOUT_MS = 5_000
const PREPARE_SHOW_TIMEOUT_MS = 180

export type PrepareShowOutcome = 'completed' | 'skipped' | 'timeout' | 'aborted'

function pluginSearchAction(request: CapabilityRequest): PluginSearchUiAction | null {
  switch (request.method) {
    case 'subInput.show': return { type: 'show', placeholder: request.payload.placeholder }
    case 'subInput.hide': return { type: 'hide' }
    case 'subInput.getText': return { type: 'get-text' }
    case 'subInput.setText': return { type: 'set-text', text: request.payload.text }
    case 'subInput.focus': return { type: 'focus' }
    case 'subInput.releaseFocus': return { type: 'release-focus' }
    case 'search.results.update': return { type: 'results-update', ...request.payload }
    case 'search.results.clear': return { type: 'results-clear', ...request.payload }
    default: return null
  }
}

export type WebRuntimeState = 'ABSENT' | 'CREATING' | 'LOADING' | 'READY' | 'POOLED' | 'FAULTED' | 'CLOSING' | 'CLOSED'
export interface WebRuntimeStatus {
  readonly state: WebRuntimeState
  readonly featureId?: string
  readonly pluginId?: string
  readonly pluginName?: string
  readonly developmentSessionId?: string
  readonly errorCode?: string
  readonly generation: number
}
interface RuntimeInstance {
  readonly snapshot: ValidatedPluginRuntimeSnapshot
  readonly featureId: string
  readonly feature: ReturnType<typeof selectValidatedWebFeature>['feature']
  readonly host: string
  readonly generation: number
  readonly view: WebContentsView
  lifecycleSubscribed?: boolean
  prepareShowMode?: 'subscribed' | 'skip'
  prepareSeq?: number
  prepareSubscribeWaiters?: Set<() => void>
  pendingPrepareShow?: {
    readonly id: string
    readonly settle: (outcome: PrepareShowOutcome) => void
    timer?: ReturnType<typeof setTimeout>
  }
  entryCount?: number
  lifecycleVisible?: boolean
  state: WebRuntimeState
  removeView: boolean
  rejectLoad?: (error: Error) => void
  timeout?: NodeJS.Timeout
  closePromise?: Promise<void>
  entryUrl: string
  documentLoaded: boolean
  initialNavigationStarted: boolean
  bridge?: WebPluginBridge
  removeBridgeListener?: () => void
  removePreloadErrorListener?: () => void
  authority?: WebFeatureAuthority
  ownsAuthority?: boolean
  requiresAuthority?: boolean
  windowId?: string
  capabilities?: WebHostCapabilities
  clipboardSubscribed?: boolean
  wantsClipboardSubscription?: boolean
  removeAuthorityListener?: () => void
  contextEpoch: number
  redirectDepth: number
  gesture?: { at: number; remaining: number; contextEpoch: number; redirectUsed: boolean }
  errorCode?: string
  releaseSession?: () => Promise<void>
  themeWork?: Promise<void>
  themeCss?: string
  themeKeys?: Set<string>
  removeThemeListener?: () => void
  traceStage?: (stage: string) => void
}

interface WebRuntimeTestOptions {
  readonly dispatchPing?: (signal: AbortSignal) => null | Promise<null>
}

interface NodePluginPreloadDescriptor { pluginId: string; packageHash: string; preloadPath: string; preloadHash: string; localDataPath: string; generation: number }

export class WebPluginRuntime {
  private readonly getWindow: () => BrowserWindow | null
  private readonly runtimeTestOptions: WebRuntimeTestOptions
  private readonly getCapabilityDependencies?: (authority?: WebFeatureAuthority, window?: BrowserWindow) => { store: PluginStore; effects: Omit<WebCapabilityEffects, 'hasForegroundGesture'> } | null
  private readonly resolveNodePreload?: (authority: WebFeatureAuthority) => Promise<Omit<NodePluginPreloadDescriptor, 'generation'>>
  private active: RuntimeInstance | null = null
  private pendingTeardown: Promise<void> = Promise.resolve()
  private generation = 0
  private requestGeneration = 0
  private unavailable = false
  private operationQueue: Promise<void> = Promise.resolve()
  private readonly listeners = new Set<(status: WebRuntimeStatus) => void>()
  private taskSubscribed = false
  private pendingBounds: Rectangle | null = null
  private pendingVisible: boolean | null = null
  private scheduledWork?: { event: import('webtools-plugin-sdk/internal/web/protocol.mjs').ScheduledTrigger; resolve(): void; reject(error: Error): void; published: boolean }

  /** Used only by an execution-owned hidden runtime, never a user's open window. */
  async runScheduledTask(event: import('webtools-plugin-sdk/internal/web/protocol.mjs').ScheduledTrigger): Promise<void> {
    if (this.scheduledWork || this.active?.state !== 'READY') throw new Error('Scheduled runtime unavailable')
    let timer: ReturnType<typeof setTimeout> | undefined
    try {
      await new Promise<void>((resolve, reject) => {
        this.scheduledWork = { event, resolve, reject, published: false }
        timer = setTimeout(() => reject(new Error('Scheduled callback timed out after 30 seconds (register tasks.onTrigger during initialization)')), 30_000)
        this.publishScheduledTask()
      })
    } finally { clearTimeout(timer); this.scheduledWork = undefined }
  }
  private publishScheduledTask(): void {
    const work = this.scheduledWork
    if (work && this.taskSubscribed && !work.published) { work.published = true; this.active?.bridge?.publishEvent('tasks.trigger', work.event) }
  }

  constructor(getWindow: () => BrowserWindow | null, runtimeTestOptions: WebRuntimeTestOptions = {},
    getCapabilityDependencies?: (authority?: WebFeatureAuthority, window?: BrowserWindow) => { store: PluginStore; effects: Omit<WebCapabilityEffects, 'hasForegroundGesture'> } | null,
    resolveNodePreload?: (authority: WebFeatureAuthority) => Promise<Omit<NodePluginPreloadDescriptor, 'generation'>>,
    private readonly diagnostics?: PluginRuntimeDiagnostics,
    private readonly themeSource?: PluginThemeSource,
    private readonly handleWindowEscape?: (window: BrowserWindow, input: { key: string; type: string; isAutoRepeat?: boolean; control?: boolean; meta?: boolean; alt?: boolean; shift?: boolean }) => boolean,
    private readonly handlePluginMouseDown?: (window: BrowserWindow, point: { x: number; y: number }) => void,
    private readonly startupStage?: (stage: string, frame?: NativeImage) => void,
    private readonly dispatchPluginSearch?: (window: BrowserWindow, action: PluginSearchUiAction) => JsonValue | undefined | Promise<JsonValue | undefined>,
    private readonly dispatchPluginWindow?: (window: BrowserWindow, windowId: string, request: CapabilityRequest) => Promise<JsonValue>,
    private readonly clipboardSubscription?: {
      subscribe(generation: number, listener: (entry: ClipboardHistoryEntry) => void): Promise<void>
      unsubscribe(generation: number): Promise<void>
    },
    private readonly bindStartupStage?: () => (stage: string, frame?: NativeImage) => void,
    private readonly captureResources?: CaptureResourceRegistry,
    private readonly regionCaptureRateLimiter?: RegionCaptureRateLimiter) {
    this.getWindow = getWindow
    this.runtimeTestOptions = runtimeTestOptions
    this.getCapabilityDependencies = getCapabilityDependencies
    this.resolveNodePreload = resolveNodePreload
  }

  subscribe(listener: (status: WebRuntimeStatus) => void): () => void {
    this.listeners.add(listener)
    return () => this.listeners.delete(listener)
  }

  get status(): WebRuntimeStatus {
    const active = this.active
    return active ? this.describe(active) : Object.freeze({ state: this.unavailable ? 'CLOSED' : 'ABSENT', generation: this.generation })
  }

  authorityForWindow(): WebFeatureAuthority | undefined { return this.active?.authority }

  setBounds(bounds: Rectangle): void {
    if (![bounds.x, bounds.y, bounds.width, bounds.height].every(Number.isFinite) || bounds.width < 1 || bounds.height < 1) return
    const normalized = { x: Math.round(bounds.x), y: Math.round(bounds.y), width: Math.round(bounds.width), height: Math.round(bounds.height) }
    this.pendingBounds = normalized
    const active = this.active
    if (!active || active.state === 'CLOSING' || active.state === 'CLOSED') return
    const window = this.getWindow()
    if (!window || window.isDestroyed() || !window.contentView.children.includes(active.view)) return
    active.view.setBounds(normalized)
  }

  setVisible(visible: boolean): void {
    this.pendingVisible = visible
    const active = this.active
    if (!active || active.state === 'CLOSING' || active.state === 'CLOSED') return
    const window = this.getWindow()
    if (!window || window.isDestroyed() || !window.contentView.children.includes(active.view)) return
    active.view.setVisible(visible)
  }

  publishSearchInput(value: string, revision: number): void {
    const runtime = this.active
    if (runtime?.state === 'READY' && runtime.generation === this.generation) runtime.bridge?.publishEvent('subInput.change', { value, revision })
  }

  publishWindowMessage(from: string, data: JsonValue): void {
    if (this.active?.state === 'READY') this.active.bridge?.publishEvent('window.message', { from, data })
  }

  publishWindowClosed(id: string): void {
    if (this.active?.state === 'READY') this.active.bridge?.publishEvent('window.closed', { id })
  }

  publishSearchSelection(selection: { id: string; query: string; revision: number; item: { id: string; title: string; description: string; icon: string } }): void {
    const runtime = this.active
    if (runtime?.state === 'READY' && runtime.generation === this.generation) runtime.bridge?.publishEvent('search.result-selected', selection)
  }

  openAuthority(authority: WebFeatureAuthority, context?: InvocationTextContext, options: { windowId?: string; ownsAuthority?: boolean; document?: string; activeWindow?: WindowContextInfo | null; redirectDepth?: number } = {}): Promise<WebRuntimeStatus> {
    tracePluginRuntimeAcceptance('runtime-open-authority', { pluginId: authority.snapshot.manifest.id, featureId: authority.featureId })
    if (!isWebFeatureAuthority(authority) || !authority.isCurrent()) return Promise.reject(new Error('Web Feature authority unavailable'))
    return this.open(authority.snapshot, authority.featureId, { authority, context, receivedAtUnixMs: Date.now(), ...options })
  }

  async open(snapshot: ValidatedPluginRuntimeSnapshot, featureId: string,
    invocation?: { authority: WebFeatureAuthority; context?: InvocationTextContext; activeWindow?: WindowContextInfo | null; receivedAtUnixMs: number; windowId?: string; ownsAuthority?: boolean; document?: string; redirectDepth?: number }): Promise<WebRuntimeStatus> {
    tracePluginRuntimeAcceptance('runtime-open-queued', { pluginId: snapshot.manifest.id, featureId })
    const traceStage = this.bindStartupStage?.() ?? ((stage: string) => this.startupStage?.(stage))
    const requestGeneration = ++this.requestGeneration
    const diagnosticRequest: { generation?: number } = {}
    const previous = this.active
    const reuse = previous && !invocation && !previous.authority && previous.state === 'READY'
      && previous.snapshot.packageHash === snapshot.packageHash && previous.featureId === featureId
    const preempt = previous && !reuse
      ? this.closeRuntime(previous)
      : Promise.resolve()
    const operation = this.operationQueue.then(async () => {
      tracePluginRuntimeAcceptance('runtime-open-dequeued', { pluginId: snapshot.manifest.id, featureId })
      await preempt
      return this.openInternal(snapshot, featureId, requestGeneration, invocation, diagnosticRequest, traceStage)
    }).catch(error => {
      if (requestGeneration === this.requestGeneration
        && (diagnosticRequest.generation === undefined || !this.diagnostics?.has(snapshot.manifest.id, diagnosticRequest.generation))
        && !/Stale|runtime closed|authority revoked/i.test(error instanceof Error ? error.message : '')) {
        this.diagnostics?.record({ pluginId: snapshot.manifest.id, featureId, phase: 'runtime', code: 'RUNTIME_INITIALIZATION_FAILED',
          message: error instanceof Error ? error.message : String(error), stack: error instanceof Error ? error.stack : undefined,
          timestamp: Date.now(), runtimeGeneration: diagnosticRequest.generation ?? this.generation })
      }
      throw error
    })
    this.operationQueue = operation.then(() => undefined, () => undefined)
    return operation
  }

  private async openInternal(snapshot: ValidatedPluginRuntimeSnapshot, featureId: string, requestGeneration: number,
    invocation?: { authority: WebFeatureAuthority; context?: InvocationTextContext; activeWindow?: WindowContextInfo | null; receivedAtUnixMs: number; windowId?: string; ownsAuthority?: boolean; document?: string; redirectDepth?: number },
    diagnosticRequest: { generation?: number } = {},
    traceStage: (stage: string) => void = stage => this.startupStage?.(stage)): Promise<WebRuntimeStatus> {
    tracePluginRuntimeAcceptance('runtime-open-internal', { pluginId: snapshot.manifest.id, featureId })
    // Crash teardown starts outside operationQueue; replacement must still wait for it.
    await this.pendingTeardown
    tracePluginRuntimeAcceptance('runtime-after-teardown', { featureId })
    this.assertCurrentRequest(requestGeneration)
    if (this.unavailable) throw new Error('Web Plugin runtime is unavailable after an incomplete security cleanup')
    if (!isValidatedPluginRuntimeSnapshot(snapshot)) throw new TypeError('Web Plugin runtime accepts only Host-validated package snapshots')
    if (invocation && (!isWebFeatureAuthority(invocation.authority) || !invocation.authority.isCurrent()
      || invocation.authority.snapshot !== snapshot || invocation.authority.featureId !== featureId)) throw new Error('Web Feature authority unavailable')
    const selection = selectValidatedWebFeature(snapshot, featureId)
    const entryPath = invocation?.document ?? selection.entryPath
    if (!snapshot.inventory.some(item => item.canonicalPath === entryPath && item.mimeType === 'text/html')) throw new Error('Custom window entry is not a packaged HTML document')
    const existing = this.active
    if (existing && !invocation && !existing.authority && existing.snapshot.packageHash === snapshot.packageHash && existing.featureId === featureId && existing.state === 'READY') return this.status
    // This method already runs inside operationQueue; enqueueing close() here would await itself.
    if (existing) await this.closeRuntime(existing)
    this.assertCurrentRequest(requestGeneration)
    if (this.unavailable) throw new Error('Web Plugin runtime is unavailable after an incomplete security cleanup')
    const window = this.getWindow()
    if (!window || window.isDestroyed() || window.webContents.isDestroyed()) throw new Error('Manager window is unavailable')

    const identity = createRuntimeOrigin(invocation?.authority.development?.originIdentity
      ?? (snapshot.manifest.manifestVersion === 3 ? snapshot.manifest.id : undefined))
    const currentSession = await this.getRuntimeSession()
    tracePluginRuntimeAcceptance('runtime-after-session', { featureId })
    this.assertCurrentRequest(requestGeneration)
    if (invocation && !invocation.authority.isCurrent()) throw new Error('Web Feature authority revoked')
    const capabilityDependencies = invocation ? this.getCapabilityDependencies?.(invocation.authority, window) : null
    if (invocation && !capabilityDependencies) throw new Error('Web capabilities unavailable')
    const runtimeGeneration = nextRuntimeGeneration()
    this.generation = runtimeGeneration
    diagnosticRequest.generation = runtimeGeneration
    this.diagnostics?.begin(snapshot.manifest.id, runtimeGeneration, featureId)
    let nodePreload: NodePluginPreloadDescriptor | undefined
    if (snapshot.manifest.manifestVersion === 3 && snapshot.manifest.runtime.kind === 'node') {
      if (!invocation || !this.resolveNodePreload) throw new Error('Node Plugin preload resolver is unavailable')
      tracePluginRuntimeAcceptance('runtime-node-preload-resolving', { pluginId: snapshot.manifest.id, featureId })
      const resolved = await this.resolveNodePreload(invocation.authority)
      tracePluginRuntimeAcceptance('runtime-node-preload-resolved', { pluginId: snapshot.manifest.id, featureId })
      if (resolved.pluginId !== snapshot.manifest.id || resolved.packageHash !== snapshot.packageHash
        || !isAbsolute(resolved.preloadPath) || !isAbsolute(resolved.localDataPath)) throw new Error('Node Plugin preload identity mismatch')
      nodePreload = { ...resolved, generation: runtimeGeneration }
      this.assertCurrentRequest(requestGeneration)
      if (!invocation.authority.isCurrent()) throw new Error('Web Feature authority revoked')
    }
    const view = new WebContentsView({ webPreferences: {
      session: currentSession,
      preload: join(__dirname, '../preload', nodePreload ? 'node-web-plugin.js' : 'web-plugin.js'),
      sandbox: nodePreload === undefined,
      contextIsolation: true,
      nodeIntegration: false,
      webSecurity: true,
      backgroundThrottling: false,
      webviewTag: false,
      allowRunningInsecureContent: false,
      devTools: false,
      additionalArguments: [
        ...(this.diagnostics?.enabled ? ['--webtools-plugin-developer-diagnostics'] : []),
        ...(isAcceptanceRuntime() ? ['--plugin-runtime-acceptance'] : []),
        ...(invocation ? [
          ...(invocation.authority.isCurrent('sharedAI.complete') ? ['--webtools-plugin-ai'] : []),
          ...(invocation.authority.isCurrent('clipboard.write') || invocation.authority.isCurrent('clipboard.current.read') || invocation.authority.isCurrent('clipboard.history.read') ? ['--webtools-plugin-clipboard'] : []),
          ...(invocation.authority.isCurrent('system.notification') || invocation.authority.isCurrent('system.input.paste') || invocation.authority.isCurrent('system.input.simulate') || invocation.authority.isCurrent('system.screen.capture') || invocation.authority.isCurrent('system.browser.automation') || invocation.authority.isCurrent('system.media.image') || invocation.authority.isCurrent('system.media.transcode') ? ['--webtools-plugin-system'] : []),
          ...(invocation.authority.isCurrent('system.file.select') || invocation.authority.isCurrent('system.file.save') || invocation.authority.isCurrent('system.file.drag') || invocation.authority.isCurrent('system.path.open') || invocation.authority.isCurrent('system.file.trash') || invocation.authority.isCurrent('system.file.icon') ? ['--webtools-plugin-files'] : []),
          ...(invocation.authority.isCurrent('external.open') ? ['--webtools-plugin-external'] : []),
          ...(invocation.authority.isCurrent('plugin.window.manage') ? ['--webtools-plugin-windows', `--webtools-plugin-window-id=${invocation.windowId ?? 'main'}`] : []),
        ] : []),
        ...(nodePreload ? [`--webtools-plugin-runtime=${Buffer.from(JSON.stringify(nodePreload)).toString('base64url')}`] : []),
      ],
    } })
    this.syncViewBackground(view)
    traceStage('webview-created')
    const runtime: RuntimeInstance = {
      snapshot, featureId, feature: selection.feature, host: identity.host,
      generation: runtimeGeneration, view, state: 'CREATING', removeView: false,
      entryUrl: buildRuntimeResourceUrl(identity.host, entryPath), documentLoaded: false, initialNavigationStarted: false,
      authority: invocation?.authority,
      ownsAuthority: invocation?.ownsAuthority !== false,
      requiresAuthority: Boolean(invocation),
      windowId: invocation?.windowId ?? 'main',
      contextEpoch: 1,
      redirectDepth: invocation?.redirectDepth ?? 0,
      traceStage,
    }
    this.active = runtime
    if (invocation) {
      try {
        this.attachAuthority(runtime, invocation.authority, invocation.context, invocation.activeWindow, invocation.receivedAtUnixMs, invocation.redirectDepth ?? 0)
      } catch (error) { await this.closeRuntime(runtime); throw error }
    }
    try {
      runtime.releaseSession = await pluginRuntimeSession.attach({ contents: view.webContents, window, host: runtime.host,
        snapshot, featureId, getAuthority: () => runtime.authority,
        current: () => this.active === runtime && runtime.generation === this.generation
          && !['POOLED', 'CLOSING', 'CLOSED', 'FAULTED'].includes(runtime.state) && !view.webContents.isDestroyed()
          && (!runtime.authority || runtime.authority.isCurrent()),
        foregroundGesture: consume => this.consumeGesture(runtime, consume),
      })
    } catch (error) { await this.closeRuntime(runtime); throw error }
    runtime.bridge = new WebPluginBridge({
      authenticate: event => this.authenticateBridge(runtime, event),
      send: raw => view.webContents.send(PLUGIN_BRIDGE_HOST_ROUTE, raw),
      onReady: () => {
        if (this.active !== runtime || runtime.generation !== this.generation || runtime.errorCode) return
        traceAcceptanceRuntime('runtime-ready', { featureId: runtime.featureId, generation: runtime.generation })
        runtime.traceStage?.('runtime-bridge-ready')
        runtime.state = 'READY'; this.diagnostics?.ready(snapshot.manifest.id, runtime.generation, runtime.featureId); this.publish(runtime)
      },
      onFatal: reason => {
        traceAcceptanceRuntime('bridge-fatal', { state: runtime.state, featureId: runtime.featureId, reason })
        this.fault(runtime, 'runtime', 'BRIDGE_INITIALIZATION_FAILED', new Error(reason))
        void this.closeRuntime(runtime)
      },
      dispatchPing: this.runtimeTestOptions.dispatchPing,
      dispatchCapability: async (request, signal) => {
        if (this.active !== runtime || runtime.state !== 'READY') throw new BridgeWireError('STALE_RUNTIME')
        if (runtime.requiresAuthority && !runtime.authority?.isCurrent()) throw new BridgeWireError('STALE_RUNTIME')
        if (request.method === 'tasks.subscribe') {
          if (!runtime.authority?.isCurrent('plugin.tasks')) throw new BridgeWireError('PERMISSION_DENIED')
          this.taskSubscribed = true; this.publishScheduledTask(); return null
        }
        if (request.method === 'tasks.complete') {
          const work = this.scheduledWork
          if (!work || !work.published || work.event.executionId !== request.payload.executionId || !runtime.authority?.isCurrent('plugin.tasks')) throw new BridgeWireError('STALE_RUNTIME')
          if (request.payload.error === null) work.resolve(); else work.reject(new Error(request.payload.error))
          return null
        }
        if (request.method.startsWith('window.')) {
          if (signal.aborted) throw new BridgeWireError('CANCELLED')
          const owner = this.getWindow()
          if (!owner || owner.isDestroyed() || this.active !== runtime || runtime.state !== 'READY') throw new BridgeWireError('RUNTIME_CLOSED')
          if (!runtime.authority?.isCurrent('plugin.window.manage')) throw new BridgeWireError('PERMISSION_DENIED')
          if (!this.dispatchPluginWindow) throw new BridgeWireError('NOT_AVAILABLE')
          return this.dispatchPluginWindow(owner, runtime.windowId ?? 'main', request)
        }
        if (request.method === 'clipboard.subscribe') {
          // 剪贴板订阅三端不变量（运行时侧）：
          // I1. 只要本运行时处于已订阅状态，宿主订阅表必须包含本 generation；
          // I2. 退订或关闭后本 generation 必须从宿主订阅表移除；
          // I3. subscribe 失败或 signal 被 abort 时必须回滚退订，不残留已订阅状态。
          if (signal.aborted) throw new BridgeWireError('CANCELLED')
          if (this.active !== runtime || runtime.state !== 'READY') throw new BridgeWireError('RUNTIME_CLOSED')
          if (!runtime.authority?.isCurrent('clipboard.history.read')) throw new BridgeWireError('PERMISSION_DENIED')
          if (!this.clipboardSubscription) throw new BridgeWireError('NOT_AVAILABLE')
          if (!runtime.clipboardSubscribed) {
            runtime.clipboardSubscribed = true
            let abortReject: (() => void) | undefined
            const onAbort = () => { abortReject?.() }
            const abortPromise = new Promise<never>((_, reject) => {
              abortReject = () => reject(new BridgeWireError('CANCELLED'))
            })
            signal.addEventListener('abort', onAbort, { once: true })
            const subPromise = this.clipboardSubscription.subscribe(runtime.generation, entry => {
              if (this.active === runtime && runtime.generation === this.generation && runtime.state === 'READY' && runtime.clipboardSubscribed) {
                runtime.bridge?.publishEvent('clipboard.changed', entry)
              }
            })
            try {
              await Promise.race([subPromise, abortPromise])
            } catch (error) {
              runtime.clipboardSubscribed = false
              // 若因 abort 提前退出，待底层 subscribe settle 后立即回滚退订（守住 I2/I3）
              if (signal.aborted) {
                void subPromise.then(
                  () => this.clipboardSubscription?.unsubscribe(runtime.generation).catch(() => {}),
                  () => {},
                )
              } else {
                void this.clipboardSubscription.unsubscribe(runtime.generation).catch(() => {})
              }
              throw error instanceof BridgeWireError ? error : new BridgeWireError('NOT_AVAILABLE')
            } finally {
              signal.removeEventListener('abort', onAbort)
            }
            if (signal.aborted || this.active !== runtime || runtime.state !== 'READY' || !runtime.authority?.isCurrent('clipboard.history.read')) {
              runtime.clipboardSubscribed = false
              runtime.wantsClipboardSubscription = false
              await this.clipboardSubscription.unsubscribe(runtime.generation).catch(() => {})
              throw new BridgeWireError(signal.aborted ? 'CANCELLED' : 'RUNTIME_CLOSED')
            }
            runtime.wantsClipboardSubscription = true
          }
          return null
        }
        if (request.method === 'clipboard.unsubscribe') {
          if (this.active !== runtime || runtime.state !== 'READY') throw new BridgeWireError('RUNTIME_CLOSED')
          if (!runtime.authority?.isCurrent('clipboard.history.read')) throw new BridgeWireError('PERMISSION_DENIED')
          runtime.wantsClipboardSubscription = false
          if (runtime.clipboardSubscribed) {
            runtime.clipboardSubscribed = false
            await this.clipboardSubscription?.unsubscribe(runtime.generation).catch(() => {})
          }
          return null
        }
        if (request.method === 'lifecycle.subscribe') {
          if (this.active !== runtime || runtime.state !== 'READY') throw new BridgeWireError('RUNTIME_CLOSED')
          runtime.lifecycleSubscribed = true
          if (runtime.entryCount) {
            runtime.bridge?.publishEvent('lifecycle.changed', { phase: 'enter', featureId: runtime.featureId,
              generation: runtime.generation, entryCount: runtime.entryCount })
            if (runtime.lifecycleVisible !== undefined) runtime.bridge?.publishEvent('lifecycle.changed', {
              phase: runtime.lifecycleVisible ? 'show' : 'hide', featureId: runtime.featureId,
              generation: runtime.generation, entryCount: runtime.entryCount })
          }
          return null
        }
        if (request.method === 'lifecycle.prepareSubscribe' || request.method === 'lifecycle.prepareSkip') {
          if (this.active !== runtime || runtime.state !== 'READY') throw new BridgeWireError('RUNTIME_CLOSED')
          // An actual subscription always wins, including over a delayed initialization signal.
          if (request.method === 'lifecycle.prepareSubscribe') runtime.prepareShowMode = 'subscribed'
          else runtime.prepareShowMode ??= 'skip'
          if (runtime.prepareSubscribeWaiters?.size) {
            const waiters = [...runtime.prepareSubscribeWaiters]
            runtime.prepareSubscribeWaiters.clear()
            for (const wake of waiters) wake()
          }
          return null
        }
        if (request.method === 'lifecycle.prepareComplete') {
          if (this.active !== runtime || runtime.state !== 'READY') throw new BridgeWireError('RUNTIME_CLOSED')
          if (runtime.pendingPrepareShow && runtime.pendingPrepareShow.id === request.payload.prepareId) {
            this.settlePendingPrepareShow(runtime, 'completed')
          }
          return null
        }
        const action = pluginSearchAction(request)
        if (action) {
          if (signal.aborted) throw new BridgeWireError('CANCELLED')
          const owner = this.getWindow()
          if (!owner || owner.isDestroyed() || this.active !== runtime || runtime.state !== 'READY') throw new BridgeWireError('RUNTIME_CLOSED')
          const result = await this.dispatchPluginSearch?.(owner, action)
          if (result === undefined) throw new BridgeWireError('NOT_AVAILABLE')
          return result
        }
        if (!runtime.capabilities) throw new BridgeWireError('NOT_AVAILABLE')
        return runtime.capabilities.dispatch(request, signal, chunk => {
          if (this.active === runtime && runtime.generation === this.generation && runtime.state === 'READY') {
            runtime.bridge?.publishEvent('ai.stream', chunk)
          }
        })
      },
    })
    const receive = (event: Electron.IpcMainEvent, raw: unknown) => runtime.bridge?.receive(event, raw)
    ipcMain.on(PLUGIN_BRIDGE_CLIENT_ROUTE, receive)
    if (isAcceptanceRuntime()) console.log(`[plugin-runtime-acceptance] bridge-listeners=${ipcMain.listenerCount(PLUGIN_BRIDGE_CLIENT_ROUTE)} action=attach generation=${runtime.generation}`)
    runtime.removeBridgeListener = () => {
      ipcMain.removeListener(PLUGIN_BRIDGE_CLIENT_ROUTE, receive)
      if (isAcceptanceRuntime()) console.log(`[plugin-runtime-acceptance] bridge-listeners=${ipcMain.listenerCount(PLUGIN_BRIDGE_CLIENT_ROUTE)} action=detach generation=${runtime.generation}`)
    }
    const preloadFailed = (event: Electron.IpcMainEvent, value: unknown) => {
      if (event.sender !== view.webContents || event.senderFrame !== view.webContents.mainFrame
        || runtime !== this.active || runtime.state !== 'LOADING' || runtime.generation !== this.generation) return
      if (!value || typeof value !== 'object' || (value as Record<string, unknown>).code !== 'NODE_PRELOAD_FAILED') return
      traceAcceptanceRuntime('node-preload-failed', { state: runtime.state, featureId: runtime.featureId })
      const detail = (value as Record<string, unknown>).detail
      const failure = new Error('Node Plugin preload failed integrity or execution checks')
      if (this.diagnostics?.enabled && detail && typeof detail === 'object') {
        const fields = detail as Record<string, unknown>
        if (typeof fields.message === 'string') failure.message = fields.message.slice(0, 4096)
        if (typeof fields.stack === 'string') failure.stack = fields.stack.slice(0, 8192)
      }
      this.fault(runtime, 'preload', 'NODE_PRELOAD_FAILED', failure)
      runtime.rejectLoad?.(new Error('Node Plugin preload failed integrity or execution checks'))
    }
    ipcMain.on(PLUGIN_RUNTIME_PRELOAD_ERROR_ROUTE, preloadFailed)
    runtime.removePreloadErrorListener = () => ipcMain.removeListener(PLUGIN_RUNTIME_PRELOAD_ERROR_ROUTE, preloadFailed)
    view.webContents.on('preload-error', (_event, _path, error) => {
      this.fault(runtime, 'preload', nodePreload ? 'NODE_PRELOAD_FAILED' : 'HOST_BRIDGE_PRELOAD_FAILED', error)
      runtime.rejectLoad?.(new Error('Plugin preload failed'))
    })
    this.publish(runtime)
    tracePluginRuntimeAcceptance('runtime-view-published', { pluginId: snapshot.manifest.id, featureId })
    window.contentView.addChildView(view)
    runtime.removeView = true
    // 优先应用目标内容区尺寸与初始可见性，避免先以 1x1 渲染再二次全页重排。
    if (this.pendingBounds) {
      view.setBounds(this.pendingBounds)
    } else if (typeof window.getContentSize === 'function') {
      const [width, height] = window.getContentSize()
      view.setBounds({ x: 0, y: 0, width: Math.max(1, Math.round(width)), height: Math.max(1, Math.round(height)) })
    } else {
      view.setBounds({ x: 1, y: 1, width: 1, height: 1 })
    }
    if (this.pendingVisible !== null) view.setVisible(this.pendingVisible)
    view.webContents.setWebRTCIPHandlingPolicy('disable_non_proxied_udp')
    view.webContents.setWindowOpenHandler(() => ({ action: 'deny' }))
    view.webContents.on('before-input-event', (event, input) => {
      if (input.type === 'keyDown' && this.handleWindowEscape?.(window, input)) {
        event.preventDefault(); return
      }
      // 允许带修饰键的组合快捷键（如 Ctrl+Enter / Alt+1 / Ctrl+C）刷新手势，仅忽略纯修饰键单独按下与自动重复
      if (input.type === 'keyDown' && !input.isAutoRepeat && !['Control', 'Shift', 'Alt', 'Meta', 'Dead', 'Unidentified'].includes(input.key)) {
        runtime.gesture = { at: performance.now(), remaining: 3, contextEpoch: runtime.contextEpoch, redirectUsed: false }
      }
    })
    view.webContents.on('before-mouse-event', (_event, input) => {
      if (input.type === 'mouseDown') {
        runtime.gesture = { at: performance.now(), remaining: 3, contextEpoch: runtime.contextEpoch, redirectUsed: false }
        const bounds = view.getBounds()
        this.handlePluginMouseDown?.(window, { x: bounds.x + input.x, y: bounds.y + input.y })
      }
    })
    this.bindNavigationPolicy(runtime)
    runtime.state = 'LOADING'
    this.publish(runtime)
    try {
      await this.load(runtime, runtime.entryUrl)
      await runtime.bridge.ready
      if (this.active !== runtime || runtime.generation !== this.generation || (runtime.state as WebRuntimeState) !== 'READY') throw new Error('Stale Web Plugin runtime load')
      return this.status
    } catch (error) {
      if (!runtime.errorCode) this.fault(runtime, 'runtime', 'PLUGIN_RUNTIME_FAILED', error)
      runtime.removePreloadErrorListener?.(); runtime.removePreloadErrorListener = undefined
      if ((runtime.state as WebRuntimeState) !== 'CLOSING' && (runtime.state as WebRuntimeState) !== 'CLOSED') {
        runtime.state = 'FAULTED'
        this.publish(runtime)
      }
      await this.closeRuntime(runtime)
      throw error
    }
  }

  async close(): Promise<void> {
    ++this.requestGeneration
    const activeAtRequest = this.active
    const immediateClose = activeAtRequest ? this.closeRuntime(activeAtRequest) : Promise.resolve()
    const operation = this.operationQueue.then(async () => {
      await immediateClose
      await this.pendingTeardown
      const active = this.active
      if (active) await this.closeRuntime(active)
    })
    this.operationQueue = operation.then(() => undefined, () => undefined)
    await operation
  }

  waitForTeardown(): Promise<void> { return this.pendingTeardown }
  focus(): void {
    const active = this.active
    if (active?.state === 'READY' && !active.view.webContents.isDestroyed()) active.view.webContents.focus()
  }
  notifyEnter(): void {
    const runtime = this.active
    if (!runtime || runtime.state !== 'READY') return
    runtime.entryCount = (runtime.entryCount ?? 0) + 1
    if (runtime.lifecycleSubscribed) runtime.bridge?.publishEvent('lifecycle.changed', { phase: 'enter', featureId: runtime.featureId,
      generation: runtime.generation, entryCount: runtime.entryCount })
    const window = this.getWindow()
    if (window && !window.isDestroyed()) this.notifyVisibility(window.isVisible() && !window.isMinimized())
  }
  notifyVisibility(visible: boolean): void {
    const runtime = this.active
    if (!runtime || runtime.state !== 'READY' || !runtime.entryCount || runtime.lifecycleVisible === visible) return
    // A newly created, still hidden window has not been presented yet.
    if (runtime.lifecycleVisible === undefined && !visible) return
    runtime.lifecycleVisible = visible
    if (runtime.lifecycleSubscribed) runtime.bridge?.publishEvent('lifecycle.changed', { phase: visible ? 'show' : 'hide', featureId: runtime.featureId,
      generation: runtime.generation, entryCount: runtime.entryCount })
  }
  updateContext(context?: InvocationTextContext, activeWindow?: WindowContextInfo | null, redirectDepth = 0): void {
    const runtime = this.active
    if (!runtime || runtime.state !== 'READY' || !runtime.capabilities) return
    runtime.contextEpoch += 1
    runtime.redirectDepth = redirectDepth
    runtime.gesture = undefined
    runtime.capabilities.setRedirectDepth(redirectDepth)
    runtime.capabilities.setContext(context)
    if (activeWindow !== undefined) runtime.capabilities.setActiveWindow(activeWindow)
    runtime.bridge?.publishEvent('context.changed', null)
  }

  /** 在呈窗前向已注册 onPrepareShow 的插件下发有界准备屏障，确保首帧呈现最新状态且永不无限阻塞。 */
  async prepareForShow(timeoutMs = PREPARE_SHOW_TIMEOUT_MS, options?: { waitForSubscribeMs?: number }): Promise<PrepareShowOutcome> {
    const runtime = this.active
    if (!runtime || runtime.state !== 'READY' || !runtime.bridge || runtime.view.webContents.isDestroyed()) {
      return 'skipped'
    }
    const waitSubscribeMs = options?.waitForSubscribeMs ?? 0
    if (runtime.prepareShowMode === undefined && Number.isFinite(waitSubscribeMs) && waitSubscribeMs > 0) {
      await new Promise<void>(resolve => {
        const waiters = runtime.prepareSubscribeWaiters ?? (runtime.prepareSubscribeWaiters = new Set())
        let done = false
        const wake = () => {
          if (done) return
          done = true
          clearTimeout(timer)
          waiters.delete(wake)
          resolve()
        }
        const timer = setTimeout(wake, Math.min(waitSubscribeMs, 100))
        timer.unref?.()
        waiters.add(wake)
      })
    }
    if (this.active !== runtime || runtime.state !== 'READY' || !runtime.bridge || runtime.view.webContents.isDestroyed()) {
      return 'aborted'
    }
    if (runtime.prepareShowMode !== 'subscribed') return 'skipped'
    this.settlePendingPrepareShow(runtime, 'aborted')
    const prepareId = `prepare-${runtime.generation}-${runtime.prepareSeq = (runtime.prepareSeq ?? 0) + 1}`
    const entryCount = runtime.entryCount && runtime.entryCount >= 1 ? runtime.entryCount : 1
    return new Promise<PrepareShowOutcome>(resolve => {
      let settled = false
      const finish = (outcome: PrepareShowOutcome) => {
        if (settled) return
        settled = true
        resolve(outcome)
      }
      const boundedMs = Number.isFinite(timeoutMs) && timeoutMs > 0 ? Math.min(timeoutMs, 2_000) : PREPARE_SHOW_TIMEOUT_MS
      const timer = setTimeout(() => {
        if (runtime.pendingPrepareShow?.id === prepareId) {
          this.settlePendingPrepareShow(runtime, 'timeout')
        }
      }, boundedMs)
      timer.unref?.()
      runtime.pendingPrepareShow = { id: prepareId, settle: finish, timer }
      runtime.bridge!.publishEvent('lifecycle.prepareShow', {
        prepareId,
        featureId: runtime.featureId,
        generation: runtime.generation,
        entryCount,
      })
      if (this.active !== runtime || runtime.state !== 'READY') {
        this.settlePendingPrepareShow(runtime, 'aborted')
      }
    })
  }

  private settlePendingPrepareShow(runtime: RuntimeInstance, outcome: PrepareShowOutcome): void {
    if (runtime.prepareSubscribeWaiters?.size) {
      const waiters = [...runtime.prepareSubscribeWaiters]
      runtime.prepareSubscribeWaiters.clear()
      for (const wake of waiters) wake()
    }
    const pending = runtime.pendingPrepareShow
    if (!pending) return
    runtime.pendingPrepareShow = undefined
    if (pending.timer) clearTimeout(pending.timer)
    pending.settle(outcome)
  }

  /** 将就绪插件视图挂入限时暖池：通知隐藏态并撤权/退订，确保隐藏期间零权限执行。 */
  suspendToPool(): boolean {
    const runtime = this.active
    if (!runtime || (runtime.state !== 'READY' && runtime.state !== 'POOLED')) return false
    if (runtime.state === 'POOLED') return true
    this.settlePendingPrepareShow(runtime, 'aborted')
    this.notifyVisibility(false)
    runtime.state = 'POOLED'
    runtime.traceStage = undefined
    runtime.gesture = undefined
    if (runtime.clipboardSubscribed) {
      runtime.clipboardSubscribed = false
      void this.clipboardSubscription?.unsubscribe(runtime.generation).catch(() => {})
    }
    runtime.removeAuthorityListener?.()
    runtime.removeAuthorityListener = undefined
    runtime.capabilities?.dispose()
    runtime.capabilities = undefined
    void this.captureResources?.releaseForRuntime(runtime.snapshot.manifest.id, runtime.generation).catch(() => {})
    const previousAuthority = runtime.authority
    runtime.authority = undefined
    if (runtime.ownsAuthority !== false) previousAuthority?.revoke()
    this.publish(runtime)
    return true
  }

  /** 返回暖池内可复用实例对应的包哈希；仅当处于安全 POOLED 态且视图未销毁时返回。 */
  pooledCandidate(featureId: string): { packageHash: string } | null {
    const runtime = this.active
    if (!runtime || runtime.state !== 'POOLED' || runtime.featureId !== featureId
      || runtime.view.webContents.isDestroyed() || runtime.authority !== undefined) return null
    return { packageHash: runtime.snapshot.packageHash }
  }

  /** 判断当前暖池视图是否可被同一插件/版本的新 authority 无缝接管恢复。 */
  canResumeFromPool(authority: WebFeatureAuthority): boolean {
    const runtime = this.active
    return Boolean(runtime && runtime.state === 'POOLED'
      && isWebFeatureAuthority(authority) && authority.isCurrent()
      && !runtime.view.webContents.isDestroyed()
      && runtime.snapshot.packageHash === authority.snapshot.packageHash
      && runtime.featureId === authority.featureId
      && runtime.authority === undefined)
  }

  /** 以新签发的 authority 与上下文唤醒暖池运行时，不重建 WebContentsView 与通信桥。 */
  resumeFromPool(authority: WebFeatureAuthority, context?: InvocationTextContext, activeWindow?: WindowContextInfo | null, redirectDepth = 0): void {
    const runtime = this.active
    if (!runtime || runtime.state !== 'POOLED' || !this.canResumeFromPool(authority)) {
      throw new Error('Pooled runtime unavailable for resumption')
    }
    runtime.traceStage = this.bindStartupStage?.() ?? ((stage: string) => this.startupStage?.(stage))
    runtime.state = 'READY'
    runtime.errorCode = undefined
    runtime.contextEpoch += 1
    runtime.redirectDepth = redirectDepth
    runtime.gesture = undefined
    this.attachAuthority(runtime, authority, context, activeWindow, Date.now(), redirectDepth)
    if (runtime.wantsClipboardSubscription && !runtime.clipboardSubscribed && this.clipboardSubscription && authority.isCurrent('clipboard.history.read')) {
      runtime.clipboardSubscribed = true
      void this.clipboardSubscription.subscribe(runtime.generation, entry => {
        if (this.active === runtime && runtime.generation === this.generation && runtime.state === 'READY' && runtime.clipboardSubscribed) {
          runtime.bridge?.publishEvent('clipboard.changed', entry)
        }
      }).catch(() => { runtime.clipboardSubscribed = false })
    }
    runtime.bridge?.publishEvent('context.changed', null)
    this.publish(runtime)
  }

  private consumeGesture(runtime: RuntimeInstance, consume: boolean): boolean {
    const window = this.getWindow()
    if (!window || window.isDestroyed()) return false
    const isFloatingUnfocusable = typeof (window as { isFocusable?: () => boolean }).isFocusable === 'function'
      && !(window as { isFocusable(): boolean }).isFocusable()
    const gestureActive = isFloatingUnfocusable
      ? (typeof (window as { isVisible?: () => boolean }).isVisible === 'function' ? (window as { isVisible(): boolean }).isVisible() : true)
      : (window.isFocused() && runtime.view.webContents.isFocused())
    const gesture = runtime.gesture
    if (!gesture || gesture.remaining <= 0 || runtime.state !== 'READY' || this.active !== runtime || !gestureActive) return false
    const elapsed = performance.now() - gesture.at
    // 首次消费允许 5s 内完成；同一手势的连续复合动作（第 2、3 次）允许在 1500ms 短窗口内放行
    const maxWindowMs = gesture.remaining === 3 ? 5000 : 1500
    if (elapsed < 0 || elapsed >= maxWindowMs) {
      runtime.gesture = undefined
      return false
    }
    if (consume) {
      gesture.remaining -= 1
      if (gesture.remaining <= 0) runtime.gesture = undefined
    }
    return true
  }

  private consumeRedirectGesture(runtime: RuntimeInstance): { readonly granted: boolean; readonly freshUserGesture: boolean; readonly alreadyUsedForRedirect?: boolean } {
    const window = this.getWindow()
    if (!window || window.isDestroyed()) return { granted: false, freshUserGesture: false }
    const isFloatingUnfocusable = typeof (window as { isFocusable?: () => boolean }).isFocusable === 'function'
      && !(window as { isFocusable(): boolean }).isFocusable()
    const gestureActive = isFloatingUnfocusable
      ? (typeof (window as { isVisible?: () => boolean }).isVisible === 'function' ? (window as { isVisible(): boolean }).isVisible() : true)
      : (window.isFocused() && runtime.view.webContents.isFocused())
    const gesture = runtime.gesture
    if (!gesture || gesture.remaining <= 0 || runtime.state !== 'READY' || this.active !== runtime || !gestureActive) {
      return { granted: false, freshUserGesture: false }
    }
    if (gesture.contextEpoch !== runtime.contextEpoch) {
      runtime.gesture = undefined
      return { granted: false, freshUserGesture: false }
    }
    const elapsed = performance.now() - gesture.at
    const maxWindowMs = gesture.remaining === 3 ? 5000 : 1500
    if (elapsed < 0 || elapsed >= maxWindowMs) {
      runtime.gesture = undefined
      return { granted: false, freshUserGesture: false }
    }
    if (gesture.redirectUsed) {
      return { granted: false, freshUserGesture: false, alreadyUsedForRedirect: true }
    }
    gesture.redirectUsed = true
    gesture.remaining -= 1
    if (gesture.remaining <= 0) runtime.gesture = undefined
    return { granted: true, freshUserGesture: true }
  }

  private attachAuthority(runtime: RuntimeInstance, authority: WebFeatureAuthority,
    context?: InvocationTextContext, activeWindow?: WindowContextInfo | null, receivedAtUnixMs = Date.now(), redirectDepth = 0): void {
    const window = this.getWindow()
    const capabilityDependencies = this.getCapabilityDependencies?.(authority, window ?? undefined)
    if (capabilityDependencies) {
      runtime.capabilities = new WebHostCapabilities({ authority, store: capabilityDependencies.store,
        context: context ? { ...context, ageMs: context.ageMs + Math.max(0, Date.now() - receivedAtUnixMs) } : undefined,
        activeWindow: activeWindow ?? null,
        redirectDepth,
        captureResources: this.captureResources,
        regionCaptureRateLimiter: this.regionCaptureRateLimiter,
        runtimeGeneration: runtime.generation,
        isRuntimeCurrent: () => this.active === runtime && runtime.generation === this.generation && runtime.state === 'READY',
        effects: {
          ...capabilityDependencies.effects,
          ...(capabilityDependencies.effects.startFileDrag
            ? { startFileDrag: (files, icon) => capabilityDependencies.effects.startFileDrag!(files, icon, runtime.view.webContents) }
            : {}),
          hasForegroundGesture: () => this.consumeGesture(runtime, true),
          consumeRedirectGesture: () => this.consumeRedirectGesture(runtime),
        } })
    }
    runtime.authority = authority
    runtime.removeAuthorityListener?.()
    runtime.removeAuthorityListener = authority.onRevoke(() => {
      traceAcceptanceRuntime('authority-revoked', { state: runtime.state, featureId: runtime.featureId })
      void this.closeRuntime(runtime)
    })
  }

  async clearPluginData(pluginId: string): Promise<void> {
    if (!/^[a-z0-9]+(?:[.-][a-z0-9]+)*$/.test(pluginId) || pluginId.length > 128) throw new TypeError('Invalid plugin identity')
    const active = this.active
    if (active?.snapshot.manifest.manifestVersion === 3 && active.snapshot.manifest.id === pluginId
      && !active.authority?.development) await this.closeRuntime(active)
    await pluginRuntimeSession.clearPluginData(pluginId)
  }

  private describe(runtime: RuntimeInstance): WebRuntimeStatus {
    return Object.freeze({ state: runtime.state, featureId: runtime.featureId, pluginId: runtime.snapshot.manifest.id,
      pluginName: runtime.snapshot.manifest.name, generation: runtime.generation,
      ...(runtime.authority?.development ? { developmentSessionId: runtime.authority.development.sessionId } : {}),
      ...(runtime.errorCode ? { errorCode: runtime.errorCode } : {}) })
  }

  private fault(runtime: RuntimeInstance, phase: 'runtime' | 'preload', code: string, error: unknown): void {
    if (this.active !== runtime || runtime.generation !== this.generation || ['CLOSING', 'CLOSED'].includes(runtime.state)) return
    runtime.errorCode = code
    const manifest = runtime.snapshot.manifest
    this.diagnostics?.record({ pluginId: manifest.id, featureId: runtime.featureId, phase, code,
      message: error instanceof Error ? error.message : String(error), stack: error instanceof Error ? error.stack : undefined,
      source: phase === 'preload' && manifest.manifestVersion === 3 && manifest.runtime.kind === 'node'
        ? manifest.runtime.preload : runtime.feature.entry.kind === 'web-bundle' ? runtime.feature.entry.document : runtime.feature.entry.module,
      timestamp: Date.now(), runtimeGeneration: runtime.generation })
  }

  private publish(runtime: RuntimeInstance): void {
    const status = this.describe(runtime)
    for (const listener of [...this.listeners]) {
      try { listener(status) } catch { /* A UI observer cannot break runtime lifecycle. */ }
    }
  }

  private getRuntimeSession(): Promise<Session> { return pluginRuntimeSession.get() }

  private acceptsTheme(runtime: RuntimeInstance): boolean {
    return this.active === runtime && runtime.generation === this.generation
      && ['LOADING', 'READY'].includes(runtime.state) && !runtime.view.webContents.isDestroyed()
      && (!runtime.authority || runtime.authority.isCurrent())
  }

  private async removeThemeStyles(runtime: RuntimeInstance, keep?: string): Promise<void> {
    for (const key of runtime.themeKeys ?? []) {
      if (key === keep) continue
      try {
        if (!runtime.view.webContents.isDestroyed()) await runtime.view.webContents.removeInsertedCSS(key)
        runtime.themeKeys?.delete(key)
      } catch { console.warn('[plugin-theme] Could not remove a retired theme stylesheet.') }
    }
  }

  /** 将子 WebContentsView 原生背景色与宿主当前主题对齐，防止插件首帧合成前或切换时闪烁默认白底。 */
  private syncViewBackground(view: WebContentsView): void {
    if (!this.themeSource) return
    const target = view as unknown as { setBackgroundColor?: (color: string) => void }
    if (typeof target.setBackgroundColor === 'function') {
      target.setBackgroundColor(this.themeSource.current.backgroundColor)
    }
  }

  private updateTheme(runtime: RuntimeInstance): Promise<void> {
    const work = (runtime.themeWork ?? Promise.resolve()).then(async () => {
      if (!this.themeSource || !this.acceptsTheme(runtime)) return
      const theme = this.themeSource.current
      this.syncViewBackground(runtime.view)
      const css = theme.css
      if (runtime.themeCss === css) return
      try {
        const key = await runtime.view.webContents.insertCSS(css)
        ;(runtime.themeKeys ??= new Set()).add(key)
        if (!this.acceptsTheme(runtime)) { await this.removeThemeStyles(runtime); return }
        runtime.themeCss = css
        traceAcceptanceRuntime('theme-applied', { featureId: runtime.featureId, generation: runtime.generation, scheme: theme.scheme })
        await this.removeThemeStyles(runtime, key)
      } catch { console.warn('[plugin-theme] Theme stylesheet unavailable; plugin fallback or previous style remains active.') }
    })
    runtime.themeWork = work
    return work
  }

  private async prepareTheme(runtime: RuntimeInstance): Promise<void> {
    runtime.removeThemeListener = this.themeSource?.subscribe(() => { void this.updateTheme(runtime) })
    let pending = this.updateTheme(runtime)
    // A settings change during insertion must settle before the first visible frame.
    while (this.acceptsTheme(runtime)) {
      await pending
      if (pending === runtime.themeWork) return
      pending = runtime.themeWork!
    }
  }

  private bindNavigationPolicy(runtime: RuntimeInstance): void {
    const contents = runtime.view.webContents
    const allowed = (url: string): boolean => this.active === runtime
      && runtime.generation === this.generation
      && runtime.state !== 'CLOSING' && runtime.state !== 'CLOSED'
      && Boolean(runtime.snapshot.getResource(parseRuntimePackageUrl(url, runtime.host) ?? ''))
    const denyNavigation = (event: Electron.Event, url: string): void => {
      if (allowed(url)) return
      event.preventDefault()
      if (isAcceptanceRuntime()) {
        let scheme = 'unknown'
        try { scheme = new URL(url).protocol.slice(0, -1).toLowerCase() } catch {}
        console.log(`[plugin-runtime-acceptance] navigation-denied scheme=${scheme}`)
      }
    }
    contents.on('will-navigate', denyNavigation)
    contents.on('will-frame-navigate', details => {
      if (!details.isMainFrame || !allowed(details.url)) denyNavigation(details, details.url)
    })
    contents.on('will-redirect', denyNavigation)
    contents.on('login', event => event.preventDefault())
    contents.on('select-client-certificate', event => event.preventDefault())
    contents.on('certificate-error', (event, _url, _error, _certificate, callback) => {
      event.preventDefault()
      callback(false)
    })
    contents.on('will-attach-webview', event => event.preventDefault())
    contents.on('did-start-navigation', details => {
      traceAcceptanceRuntime('navigation-start', {
        url: details.url, isMainFrame: details.isMainFrame, isSameDocument: details.isSameDocument,
        initialNavigationStarted: runtime.initialNavigationStarted, documentLoaded: runtime.documentLoaded,
        expectedUrl: runtime.entryUrl, state: runtime.state,
      })
      if (!details.isMainFrame || details.isSameDocument) return
      if (runtime.initialNavigationStarted || runtime.documentLoaded || details.url !== runtime.entryUrl) {
        void this.closeRuntime(runtime)
      } else runtime.initialNavigationStarted = true
    })
    contents.on('unresponsive', () => {
      traceAcceptanceRuntime('web-contents-unresponsive', { state: runtime.state, featureId: runtime.featureId })
      this.fault(runtime, 'runtime', 'PLUGIN_RENDERER_UNRESPONSIVE', new Error('Plugin renderer stopped responding.'))
      void this.closeRuntime(runtime)
    })
    contents.on('destroyed', () => {
      traceAcceptanceRuntime('web-contents-destroyed', { state: runtime.state, featureId: runtime.featureId })
      if (runtime.state !== 'CLOSING' && runtime.state !== 'CLOSED') void this.closeRuntime(runtime)
    })
    contents.on('render-process-gone', (_event, details) => {
      traceAcceptanceRuntime('render-process-gone', { state: runtime.state, featureId: runtime.featureId, ...details })
      if (this.active !== runtime || runtime.state === 'CLOSING' || runtime.state === 'CLOSED') return
      this.fault(runtime, 'runtime', 'PLUGIN_RENDERER_CRASHED', new Error(`Plugin renderer exited (${details.reason}, ${details.exitCode}).`))
      runtime.state = 'FAULTED'
      this.publish(runtime)
      void this.closeRuntime(runtime)
    })
  }

  private async load(runtime: RuntimeInstance, url: string): Promise<void> {
    const contents = runtime.view.webContents
    const result = new Promise<void>((resolve, reject) => {
      const cleanup = () => {
        clearTimeout(runtime.timeout)
        contents.removeListener('did-finish-load', finish)
        contents.removeListener('did-fail-load', failed)
        contents.removeListener('render-process-gone', crashed)
      }
      const finish = () => {
        traceAcceptanceRuntime('document-finished', { url: contents.getURL(), state: runtime.state })
        runtime.traceStage?.('webview-did-finish-load')
        runtime.documentLoaded = true
        const ready = () => {
          if (this.active !== runtime || !['LOADING', 'READY'].includes(runtime.state)) return
          cleanup()
          runtime.traceStage?.('plugin-theme-css-done')
          runtime.bridge?.documentLoaded()
          resolve()
        }
        if (!this.themeSource) ready()
        else void this.prepareTheme(runtime).then(ready).catch(error => runtime.rejectLoad?.(error))
      }
      const failed = (_event: Electron.Event, code: number, description: string, _url: string, isMainFrame: boolean) => {
        traceAcceptanceRuntime('did-fail-load', { code, description, url: _url, isMainFrame, state: runtime.state })
        if (!isMainFrame || code === -3) return
        cleanup(); reject(new Error(`Web Plugin document failed to load (${code}): ${description}`))
      }
      const crashed = (_event: Electron.Event, details: Electron.RenderProcessGoneDetails) => {
        traceAcceptanceRuntime('renderer-exited-during-load', { ...details, state: runtime.state })
        cleanup(); reject(new Error('Web Plugin renderer process exited during load'))
      }
      runtime.rejectLoad = error => {
        traceAcceptanceRuntime('load-rejected', { message: error.message, state: runtime.state, featureId: runtime.featureId })
        cleanup(); reject(error)
      }
      contents.once('did-finish-load', finish)
      contents.on('did-fail-load', failed)
      contents.once('render-process-gone', crashed)
      runtime.timeout = setTimeout(() => runtime.rejectLoad?.(new Error('Web Plugin load timed out')), LOAD_TIMEOUT_MS)
      runtime.timeout.unref?.()
    })
    void contents.loadURL(url).catch(error => {
      traceAcceptanceRuntime('loadURL-rejected', { message: error instanceof Error ? error.message : String(error), url })
      runtime.rejectLoad?.(error instanceof Error ? error : new Error('Web Plugin navigation failed'))
    })
    await result
  }

  private assertCurrentRequest(requestGeneration: number): void {
    if (requestGeneration !== this.requestGeneration) throw new Error('Stale Web Plugin runtime request')
  }

  private authenticateBridge(runtime: RuntimeInstance, value: unknown): 'current' | 'invalid' | 'unrelated' {
    const event = value as Electron.IpcMainEvent
    const contents = runtime.view.webContents
    if (event.sender !== contents) return 'unrelated'
    let reason: string | undefined
    if (this.active !== runtime) reason = 'not-active'
    else if (runtime.generation !== this.generation) reason = 'generation-mismatch'
    else if (!['LOADING', 'READY', 'POOLED'].includes(runtime.state)) reason = 'state'
    else if (contents.isDestroyed()) reason = 'contents-destroyed'
    else if (!event.senderFrame) reason = 'no-sender-frame'
    else if (event.senderFrame !== contents.mainFrame) reason = 'frame-not-main'
    else if (event.senderFrame.detached) reason = 'frame-detached'
    else {
      const frameUrl = event.senderFrame.url
      const contentsUrl = contents.getURL()
      const allowBlankInitialUrl = runtime.state === 'LOADING' && runtime.initialNavigationStarted && !runtime.documentLoaded
      if (frameUrl === '') {
        if (!allowBlankInitialUrl) reason = 'frame-url'
      } else if (frameUrl.split(/[?#]/, 1)[0] !== runtime.entryUrl) reason = 'frame-url'
      if (!reason && contentsUrl === '') {
        if (!allowBlankInitialUrl) reason = 'contents-url'
      } else if (!reason && contentsUrl.split(/[?#]/, 1)[0] !== runtime.entryUrl) reason = 'contents-url'
    }
    if (!reason) {
      if (!isValidatedPluginRuntimeSnapshot(runtime.snapshot)) reason = 'snapshot-invalid'
      else if (runtime.feature.id !== runtime.featureId || !runtime.snapshot.manifest.features.some(feature => feature === runtime.feature)) reason = 'feature-invalid'
      else if (runtime.authority && !runtime.authority.isCurrent()) reason = 'authority-revoked'
    }
    if (reason) {
      traceAcceptanceRuntime('bridge-authentication-invalid', { state: runtime.state, featureId: runtime.featureId, reason,
        senderFrameUrl: event.senderFrame?.url, contentsUrl: contents.isDestroyed() ? null : contents.getURL(), expectedUrl: runtime.entryUrl })
      return 'invalid'
    }
    return 'current'
  }

  private closeRuntime(runtime: RuntimeInstance): Promise<void> {
    if (runtime.closePromise) return runtime.closePromise
    if (this.active === runtime) { this.scheduledWork?.reject(new Error('Scheduled runtime cancelled')); this.taskSubscribed = false }
    traceAcceptanceRuntime('close-requested', { state: runtime.state, featureId: runtime.featureId, stack: new Error().stack })
    runtime.closePromise = this.performCloseRuntime(runtime)
    this.pendingTeardown = runtime.closePromise
    return runtime.closePromise
  }

  private async performCloseRuntime(runtime: RuntimeInstance): Promise<void> {
    if (runtime.state === 'CLOSED') return
    runtime.state = 'CLOSING'
    this.settlePendingPrepareShow(runtime, 'aborted')
    if (this.active === runtime) this.active = null // Revoke generation and protocol access before touching WebContents.
    runtime.removeThemeListener?.(); runtime.removeThemeListener = undefined
    void this.removeThemeStyles(runtime)
    runtime.gesture = undefined
    if (runtime.clipboardSubscribed) {
      runtime.clipboardSubscribed = false
      void this.clipboardSubscription?.unsubscribe(runtime.generation).catch(() => {})
    }
    runtime.removeAuthorityListener?.(); runtime.removeAuthorityListener = undefined
    runtime.capabilities?.dispose(); runtime.capabilities = undefined
    void this.captureResources?.releaseForRuntime(runtime.snapshot.manifest.id, runtime.generation).catch(() => {})
    if (runtime.ownsAuthority !== false) runtime.authority?.revoke()
    const bridgeClosed = runtime.bridge?.revoke()
    runtime.removeBridgeListener?.()
    runtime.removeBridgeListener = undefined
    runtime.removePreloadErrorListener?.()
    runtime.removePreloadErrorListener = undefined
    runtime.rejectLoad?.(new Error('Web Plugin runtime closed'))
    clearTimeout(runtime.timeout)
    this.publish(runtime)
    await bridgeClosed // At most the frozen two-second cooperative grace; authority is already gone.
    const window = this.getWindow()
    try {
      if (runtime.removeView && window && !window.isDestroyed() && window.contentView.children.includes(runtime.view)) window.contentView.removeChildView(runtime.view)
    } catch { /* Continue fail-closed teardown even if the Manager is already being destroyed. */ }
    try { if (!runtime.view.webContents.isDestroyed()) runtime.view.webContents.close({ waitForBeforeUnload: false }) } catch { /* Contents may already be gone after a renderer crash. */ }
    try {
      if (runtime.releaseSession) {
        let cleanupTimer: NodeJS.Timeout | undefined
        try {
          await Promise.race([
            runtime.releaseSession(),
            new Promise<never>((_, reject) => { cleanupTimer = setTimeout(() => reject(new Error('Web Plugin Session cleanup timed out')), CLEANUP_TIMEOUT_MS); cleanupTimer.unref?.() }),
          ])
        } finally { clearTimeout(cleanupTimer) }
      }
    } catch (error) {
      this.unavailable = true
      if (isAcceptanceRuntime()) console.error(`[plugin-runtime-acceptance] storage-cleanup=failed reason=${error instanceof Error ? error.message : 'unknown'}`)
    }
    runtime.state = 'CLOSED'
    runtime.releaseSession = undefined
    this.generation = nextRuntimeGeneration()
    this.publish(runtime)
  }
}

function isAcceptanceRuntime(): boolean {
  return process.argv.includes('--plugin-runtime-acceptance') && process.env.WEBTOOLS_PLUGIN_RUNTIME_ACCEPTANCE === '1'
}

function traceAcceptanceRuntime(event: string, details: Record<string, unknown>): void {
  if (!isAcceptanceRuntime()) return
  const record = { at: new Date().toISOString(), event, details }
  console.log(`[plugin-runtime-trace] ${JSON.stringify(record)}`)
  const isolatedProfile = process.env.WEBTOOLS_PLUGIN_RUNTIME_TEST_PROFILE
  if (!isolatedProfile || !isAbsolute(isolatedProfile)) return
  try { appendFileSync(join(isolatedProfile, 'plugin-runtime-trace.jsonl'), `${JSON.stringify(record)}\n`, 'utf8') } catch { /* Acceptance diagnostics cannot affect runtime behavior. */ }
}
