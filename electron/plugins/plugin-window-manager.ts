import { BrowserWindow, nativeImage, screen, WebContentsView, type NativeImage, type WebContents, type WebFrameMain } from 'electron'
import { Buffer } from 'node:buffer'
import { randomUUID } from 'node:crypto'
import { BridgeWireError, type JsonValue } from 'webtools-plugin-sdk/internal/web/protocol.mjs'
import type { CapabilityRequest, WindowContextInfo } from 'webtools-plugin-sdk/internal/web/capability-methods.mjs'
import type { FeatureRef, FeaturePresentation } from '../../src/shared/feature-contracts.ts'
import { isWebFeatureAuthority, type WebFeatureAuthority } from './web-feature-authority.ts'
import { WebPluginRuntime } from './web-plugin-runtime.ts'
import type { InvocationTextContext } from './web-host-capabilities.ts'
import type { PluginThemeSource } from './plugin-window-theme.ts'
import { PLUGIN_WINDOW_CHROME_CHANNELS, type PluginSearchUiAction, type PluginWindowAction, type PluginWindowChromeState, type PluginWindowMode } from './plugin-window-chrome-contract.ts'
import { DEFAULT_HOST_HEIGHT, DEFAULT_HOST_WIDTH } from '../services/host-window-geometry.ts'

const TITLEBAR_HEIGHT = 42
interface WindowEntry {
  kind: 'feature'
  key: string
  ref: FeatureRef
  developmentSessionId?: string
  window: BrowserWindow
  runtime: WebPluginRuntime
  opening?: Promise<void>
  closing?: Promise<void>
  restarting: boolean
  retiringForReload?: boolean
  packageHash: string
  blurBehavior: 'temporary-hide' | 'background'
  presentationMode: PluginWindowMode
  title: string
  iconDataUrl: string
  loading: boolean
  previousTemporaryTarget?: TemporaryTarget
  warmPooled?: boolean
  pendingResume?: WebFeatureAuthority
  warmPoolTimer?: ReturnType<typeof setTimeout>
  chromeReady: Promise<void>
  menuOverlay?: WebContentsView
  menuOverlayReady?: Promise<void>
  menuOpen: boolean
  alwaysOnTop: boolean
  raisedForFocus?: boolean
  activation?: symbol
  floatingDirect?: boolean
  frameless?: boolean
  focusable?: boolean
  lastActiveWindow?: WindowContextInfo | null
  search: { visible: boolean; placeholder: string; value: string; loading: boolean; error: string; items: PluginWindowChromeState['search']['items']; focusToken: number; valueToken: number; revision: number }
  returning?: Promise<void>
}
interface ManagerEntry {
  kind: 'manager'
  detached: boolean
  window: BrowserWindow
  close(): Promise<void>
  closing?: Promise<void>
  returning?: Promise<void>
}
interface BusinessWindowEntry { id: string; owner: WindowEntry; window: BrowserWindow; runtime: WebPluginRuntime; title: string; chrome: 'host' | 'frameless' | 'native'; alwaysOnTop: boolean; detached: boolean; focusable: boolean; closing?: Promise<void> }
interface TranslationEntry {
  kind: 'translation'
  window: BrowserWindow
  close(): Promise<void>
  closing?: Promise<void>
}
type TemporaryTarget = WindowEntry | ManagerEntry | TranslationEntry
function key(authority: WebFeatureAuthority): string {
  return `${authority.development?.sessionId ?? 'installed'}\0${authority.snapshot.manifest.id}\0${authority.featureId}`
}

/** Owns presentation windows; package authority and execution stay in Runtime 2.0. */
export class PluginWindowManager {
  private readonly windows = new Map<string, WindowEntry>()
  private readonly warmPool = new Map<string, WindowEntry>()
  private readonly businessWindows = new Map<string, BusinessWindowEntry>()
  private readonly closing = new Map<WindowEntry, Promise<void>>()
  private pendingReloads = 0
  private currentTemporaryTarget: TemporaryTarget | null = null
  private managerEntry: ManagerEntry | null = null
  private translationEntry: TranslationEntry | null = null
  private shuttingDown = false
  private readonly unsubscribeTheme: () => void
  constructor(private readonly deps: {
    createRuntime(getWindow: () => BrowserWindow | null): WebPluginRuntime
    defaultIcon: string
    chromePreload?: string
    onSurfacesChanged(): void
    theme: PluginThemeSource
    hasPendingHostDialogs?(window: BrowserWindow): boolean
    returnToLauncher?(): Promise<boolean>
    prepareLauncherFocus?(): Promise<boolean>
    focusLauncher?(): Promise<boolean>
    loadChrome?(window: BrowserWindow): Promise<void>
    presentWindow?(window: BrowserWindow, afterSwap?: () => void, canActivate?: () => boolean): Promise<void>
    startupStage?(stage: string): void
    captureStartupContext?(): <T>(action: () => T) => T
    loadMenuOverlay?(view: WebContentsView): Promise<void>
    openPluginManager?(ref: { kind: 'web'; id: string; featureId: string }, section: 'about' | 'settings'): Promise<void>
    warmPoolTtlMs?: number
    setPoolTimer?(handler: () => void, ms: number): ReturnType<typeof setTimeout>
    clearPoolTimer?(handle: ReturnType<typeof setTimeout>): void
  }) {
    this.unsubscribeTheme = deps.theme.subscribe(theme => {
      for (const entry of [...this.windows.values(), ...this.warmPool.values()]) {
        try {
          if (!entry.window.isDestroyed()) entry.window.setBackgroundColor(theme.backgroundColor)
          this.publishChromeState(entry)
        }
        catch { console.warn('[plugin-theme] Could not update a closing Plugin Window background.') }
      }
      for (const child of this.businessWindows.values()) this.publishBusinessChrome(child)
    })
  }
  private get warmPoolTtlMs(): number { return Math.max(0, Math.floor(this.deps.warmPoolTtlMs ?? 0)) }
  get hasSurfaces(): boolean { return this.managerEntry !== null || this.windows.size > 0 || this.warmPool.size > 0 || this.businessWindows.size > 0 || this.closing.size > 0 || this.pendingReloads > 0 }
  /** 返回当前可安全复用的暖池条目包哈希（仅限已安装 Feature，用于授权前判定是否可跳过重复落盘校验）。 */
  warmPoolCandidate(ref: FeatureRef): { packageHash: string } | null {
    if (this.shuttingDown) return null
    const entry = this.warmPool.get(`installed\0${ref.pluginId}\0${ref.featureId}`)
    if (!entry || !entry.warmPooled || entry.closing || entry.window.isDestroyed()) return null
    const candidate = entry.runtime.pooledCandidate(ref.featureId)
    if (!candidate || candidate.packageHash !== entry.packageHash) return null
    return candidate
  }

  async dispatchPluginWindow(source: BrowserWindow, sourceId: string, request: CapabilityRequest): Promise<JsonValue> {
    const sourceChild = [...this.businessWindows.values()].find(item => item.window === source && item.id === sourceId)
    const owner = sourceChild?.owner ?? [...this.windows.values()].find(item => item.window === source && sourceId === 'main')
    if (!owner || owner.closing) throw new BridgeWireError('RUNTIME_CLOSED')
    if (request.method === 'window.create') {
      if (owner.retiringForReload || sourceChild?.closing) throw new BridgeWireError('RUNTIME_CLOSED')
      const authority = owner.runtime.authorityForWindow()
      if (!authority?.isCurrent('plugin.window.manage')) throw new BridgeWireError('PERMISSION_DENIED')
      if (request.payload.document && !authority.snapshot.inventory.some(item => item.canonicalPath === request.payload.document && item.mimeType === 'text/html')) throw new BridgeWireError('INVALID_REQUEST')
      const id = randomUUID()
      const chrome = request.payload.chrome ?? 'host'
      const title = request.payload.title ?? owner.title
      const detached = request.payload.detached === true
      const focusable = request.payload.focusable ?? true
      const alwaysOnTop = request.payload.alwaysOnTop === true
      const resizable = request.payload.resizable ?? true
      const showInactive = request.payload.showInactive ?? !focusable
      let width = request.payload.width ?? (request.payload.dock === 'right' ? 360 : 640)
      let height = request.payload.height ?? 480
      let x = request.payload.x
      let y = request.payload.y
      if (request.payload.dock === 'right') {
        const workArea = screen.getDisplayNearestPoint(screen.getCursorScreenPoint()).workArea
        if (request.payload.height === undefined) {
          height = Math.max(request.payload.minHeight ?? 320, Math.round(workArea.height * 0.65))
        }
        width = Math.min(width, Math.max(1, workArea.width - 40))
        height = Math.min(height, Math.max(1, workArea.height - 24))
        if (x === undefined) x = workArea.x + workArea.width - width - 20
        if (y === undefined) y = workArea.y + workArea.height - height - 20
      }
      const window = new BrowserWindow({
        ...(detached ? {} : { parent: owner.window }),
        ...(detached && typeof process !== 'undefined' && process.platform === 'win32' ? { type: 'toolbar' } : {}),
        title,
        width,
        height,
        ...(x !== undefined ? { x } : {}),
        ...(y !== undefined ? { y } : {}),
        ...(request.payload.minWidth !== undefined ? { minWidth: request.payload.minWidth } : {}),
        ...(request.payload.maxWidth !== undefined ? { maxWidth: request.payload.maxWidth } : {}),
        ...(request.payload.minHeight !== undefined ? { minHeight: request.payload.minHeight } : {}),
        ...(request.payload.maxHeight !== undefined ? { maxHeight: request.payload.maxHeight } : {}),
        focusable,
        resizable,
        alwaysOnTop,
        show: false,
        skipTaskbar: true,
        autoHideMenuBar: true,
        frame: chrome === 'native',
        backgroundColor: this.deps.theme.current.backgroundColor,
        ...(chrome === 'host' ? { webPreferences: { ...(this.deps.chromePreload ? { preload: this.deps.chromePreload } : {}), sandbox: true, nodeIntegration: false, contextIsolation: true, webviewTag: false } } : {}) })
      if (alwaysOnTop) window.setAlwaysOnTop(true, 'pop-up-menu')
      if (chrome === 'host') {
        window.webContents.setWindowOpenHandler(() => ({ action: 'deny' }))
        window.webContents.on('will-navigate', event => event.preventDefault())
      }
      const runtime = this.deps.createRuntime(() => window.isDestroyed() ? null : window)
      const child: BusinessWindowEntry = { id, owner, window, runtime, title, chrome, alwaysOnTop, detached, focusable }
      this.businessWindows.set(id, child)
      const bounds = () => { if (!window.isDestroyed()) { const [width, height] = window.getContentSize(); const top = chrome === 'host' ? TITLEBAR_HEIGHT : 0; runtime.setBounds({ x: 0, y: top, width, height: height - top }) } }
      window.on('resize', bounds)
      window.on('maximize', () => this.publishBusinessChrome(child))
      window.on('unmaximize', () => this.publishBusinessChrome(child))
      window.on('close', event => { event.preventDefault(); void this.closeBusinessWindow(child) })
      window.on('closed', () => { void this.closeBusinessWindow(child) })
      try {
        await Promise.all([runtime.openAuthority(authority, undefined, { windowId: id, ownsAuthority: false, document: request.payload.document, activeWindow: owner.lastActiveWindow ?? null }),
          chrome === 'host' ? this.deps.loadChrome?.(window) : undefined])
        if (owner.closing || owner.retiringForReload || child.closing || window.isDestroyed()) throw new Error('Owner closed')
        bounds(); runtime.setVisible(true); this.publishBusinessChrome(child)
        if (chrome === 'host') window.setOpacity(1)
        if (showInactive || !focusable) window.showInactive(); else window.show()
        this.deps.onSurfacesChanged()
        return { id }
      } catch (error) { await this.closeBusinessWindow(child); throw error }
    }
    if (!request.method.startsWith('window.')) throw new BridgeWireError('INVALID_REQUEST')
    const payload = request.payload as { id?: string; targetId?: string; data?: JsonValue; x?: number; y?: number; width?: number; height?: number; enabled?: boolean }
    const targetId = request.method === 'window.postMessage' ? payload.targetId : payload.id
    const child = targetId === 'main' ? undefined : this.businessWindows.get(targetId ?? '')
    if (targetId !== 'main' && (!child || child.owner !== owner || child.closing)) throw new BridgeWireError('INVALID_REQUEST')
    const window = child?.window ?? owner.window
    const runtime = child?.runtime ?? owner.runtime
    if (request.method === 'window.show') {
      if (child && !child.focusable) window.showInactive(); else { window.show(); window.focus() }
    }
    else if (request.method === 'window.hide') window.hide()
    else if (request.method === 'window.setBounds') window.setBounds({ x: payload.x!, y: payload.y!, width: payload.width!, height: payload.height! })
    else if (request.method === 'window.setAlwaysOnTop') {
      if (payload.enabled && child && (child.detached || !child.focusable)) window.setAlwaysOnTop(true, 'pop-up-menu')
      else window.setAlwaysOnTop(payload.enabled!)
      if (child) { child.alwaysOnTop = payload.enabled!; this.publishBusinessChrome(child) }
      else {
        owner.raisedForFocus = false
        owner.alwaysOnTop = payload.enabled!
        if (!owner.frameless) this.publishChromeState(owner)
      }
    }
    else if (request.method === 'window.postMessage') runtime.publishWindowMessage(sourceId, payload.data ?? null)
    else if (request.method === 'window.close') setImmediate(() => { if (child) void this.closeBusinessWindow(child); else void this.closeEntry(owner) })
    else throw new BridgeWireError('INVALID_REQUEST')
    return null
  }

  private closeBusinessWindow(child: BusinessWindowEntry): Promise<void> {
    if (child.closing) return child.closing
    child.closing = (async () => {
      try { await child.runtime.close() } finally {
        if (!child.window.isDestroyed()) child.window.destroy()
        this.businessWindows.delete(child.id)
        child.owner.runtime.publishWindowClosed(child.id)
        for (const other of this.businessWindows.values()) if (other.owner === child.owner) other.runtime.publishWindowClosed(child.id)
        this.deps.onSurfacesChanged()
      }
    })()
    return child.closing
  }
  private businessChromeState(child: BusinessWindowEntry): PluginWindowChromeState {
    return { title: child.title, iconDataUrl: child.owner.iconDataUrl, mode: 'detached', customWindow: true, alwaysOnTop: child.alwaysOnTop,
      maximized: child.window.isMaximized(), loading: false, themeCss: this.deps.theme.current.css, search: { ...child.owner.search, visible: false, items: [] } }
  }
  private publishBusinessChrome(child: BusinessWindowEntry): void {
    if (child.chrome === 'host' && !child.window.isDestroyed() && !child.window.webContents.isDestroyed()) child.window.webContents.send(PLUGIN_WINDOW_CHROME_CHANNELS.state, this.businessChromeState(child))
  }
  clearTemporaryTarget(): void { this.currentTemporaryTarget = null }
  registerManagerWindow(window: BrowserWindow, close: () => Promise<void>): void {
    const entry: ManagerEntry = { kind: 'manager', window, close, detached: false }
    this.managerEntry = entry
    window.on('focus', () => this.rememberFocused(entry))
    window.on('blur', () => this.settleBlur(entry))
    window.on('closed', () => {
      if (this.currentTemporaryTarget === entry) this.clearTemporaryTarget()
      if (this.managerEntry === entry) this.managerEntry = null
      this.deps.onSurfacesChanged()
    })
  }
  toggleManagerDetached(window: BrowserWindow): boolean {
    const entry = this.managerEntry
    if (!entry || entry.window !== window || entry.closing || window.isDestroyed()) return false
    entry.detached = !entry.detached
    window.setSkipTaskbar(!entry.detached)
    if (!entry.detached && window.isAlwaysOnTop()) window.setAlwaysOnTop(false)
    if (entry.detached && this.currentTemporaryTarget === entry) this.clearTemporaryTarget()
    if (!entry.detached) this.rememberFocused(entry)
    return true
  }
  async exitManagerToBackground(window: BrowserWindow): Promise<boolean> {
    const entry = this.managerEntry
    if (!entry || entry.window !== window || window.isDestroyed() || entry.closing) return false
    if (entry.returning) {
      await entry.returning
      return window.isDestroyed() || !window.isVisible()
    }
    if (!this.deps.returnToLauncher) return false
    let exited = false
    entry.returning = (async () => {
      const shown = await this.deps.returnToLauncher?.() ?? false
      if (!shown || this.managerEntry !== entry || window.isDestroyed()) return
      await this.prepareLauncherFocus()
      if (this.managerEntry !== entry || window.isDestroyed()) return
      if (this.currentTemporaryTarget === entry) this.clearTemporaryTarget()
      window.hide()
      exited = true
      await this.focusReturnedLauncher()
    })().catch(() => console.warn('[plugin-window] Returning Manager to the Launcher failed.')).finally(() => { entry.returning = undefined })
    await entry.returning
    return exited
  }
  async endManagerRun(window: BrowserWindow): Promise<boolean> {
    const entry = this.managerEntry
    if (!entry || entry.window !== window || window.isDestroyed()) return false
    if (entry.returning) {
      await entry.returning
      if (window.isDestroyed()) return true
    }
    let ended = false
    const ending = (async () => {
      let launcherShown = false
      try { launcherShown = await this.deps.returnToLauncher?.() ?? false }
      catch { console.warn('[plugin-window] Returning to the Launcher before ending Manager failed.') }
      if (launcherShown) await this.prepareLauncherFocus()
      await this.closeTemporaryTarget(entry)
      ended = window.isDestroyed()
      if (launcherShown && ended) await this.focusReturnedLauncher()
    })()
    entry.returning = ending
    try {
      await ending
      return ended
    } finally {
      if (entry.returning === ending) entry.returning = undefined
    }
  }
  registerTranslationWindow(window: BrowserWindow, close: () => Promise<void>): void {
    const entry: TranslationEntry = { kind: 'translation', window, close }
    this.translationEntry = entry
    window.on('focus', () => this.rememberFocused(entry))
    window.on('blur', () => this.settleBlur(entry))
    window.on('closed', () => {
      if (this.currentTemporaryTarget === entry) this.clearTemporaryTarget()
      if (this.translationEntry === entry) this.translationEntry = null
    })
  }
  activateBackgroundWindow(): void {
    const previous = this.currentTemporaryTarget
    if (previous?.kind === 'feature' && previous.presentationMode === 'detached') return
    this.clearTemporaryTarget()
    if (previous && this.shouldCloseWhenSwitched(previous)) this.closeSwitchedTarget(previous)
  }
  /** 供 system.pasteText 在粘贴前先隐藏当前插件窗以交还前台焦点（不关闭窗口以便继续保活与校验权限）。 */
  hideFocusedWindowForPaste(): boolean {
    const child = [...this.businessWindows.values()].find(item => !item.closing && !item.window.isDestroyed() && item.window.isFocused())
    if (child) {
      child.window.hide()
      return true
    }
    const target = this.currentTemporaryTarget
    const featureEntry = [...this.windows.values()].find(item => !item.closing && !item.window.isDestroyed() && item.window.isFocused())
      ?? (target?.kind === 'feature' && !target.closing && !target.window.isDestroyed() && target.window.isVisible() ? target : undefined)
    if (!featureEntry) return false
    this.closeMenuOverlay(featureEntry)
    featureEntry.window.hide()
    return true
  }
  private shouldCloseWhenSwitched(entry: TemporaryTarget): boolean {
    return entry.kind === 'manager' ? !entry.detached
      : entry.kind === 'translation' ? !entry.window.isAlwaysOnTop?.()
      : entry.presentationMode === 'attached' && entry.blurBehavior === 'temporary-hide'
  }
  private closeSwitchedTarget(entry: TemporaryTarget): void {
    void this.closeTemporaryTarget(entry).catch(() => console.warn('[plugin-window] Previous temporary interface could not be closed.'))
  }
  private async focusReturnedLauncher(): Promise<void> {
    try { await this.deps.focusLauncher?.() }
    catch { console.warn('[plugin-window] Refocusing Launcher after closing the temporary window failed.') }
  }
  private async prepareLauncherFocus(): Promise<void> {
    try {
      if (await this.deps.prepareLauncherFocus?.() === false) console.warn('[plugin-window] Windows did not grant foreground permission to the Launcher.')
    } catch { console.warn('[plugin-window] Preparing the Launcher foreground handoff failed.') }
  }
  private async closeAndRefocusLauncher(entry: TemporaryTarget): Promise<void> {
    try { await this.closeTemporaryTarget(entry) }
    finally { if (entry.window.isDestroyed() || (entry.kind === 'feature' && entry.warmPooled)) await this.focusReturnedLauncher() }
  }
  private closeTemporaryTarget(entry: TemporaryTarget): Promise<void> {
    if (entry.kind === 'feature') {
      return this.canEnterWarmPool(entry) ? this.parkInWarmPool(entry) : this.closeEntry(entry)
    }
    if (this.currentTemporaryTarget === entry) this.clearTemporaryTarget()
    return entry.closing ??= Promise.resolve().then(() => entry.close())
  }
  private canEnterWarmPool(entry: WindowEntry): boolean {
    if (this.shuttingDown || this.warmPoolTtlMs <= 0) return false
    if (entry.closing || entry.window.isDestroyed() || entry.developmentSessionId) return false
    if (entry.presentationMode !== 'attached' || entry.blurBehavior !== 'temporary-hide' || entry.floatingDirect) return false
    if (entry.loading || entry.restarting || entry.runtime.status.state !== 'READY') return false
    return ![...this.businessWindows.values()].some(child => child.owner === entry && !child.closing && !child.window.isDestroyed())
  }
  private clearWarmPoolEntry(entry: WindowEntry): void {
    if (entry.warmPoolTimer !== undefined) {
      ;(this.deps.clearPoolTimer ?? clearTimeout)(entry.warmPoolTimer)
      entry.warmPoolTimer = undefined
    }
    entry.warmPooled = false
    if (this.warmPool.get(entry.key) === entry) this.warmPool.delete(entry.key)
  }
  private parkInWarmPool(entry: WindowEntry): Promise<void> {
    if (!this.canEnterWarmPool(entry)) return this.closeEntry(entry)
    if (entry.warmPooled) return Promise.resolve()
    if (this.currentTemporaryTarget === entry) this.clearTemporaryTarget()
    for (const existing of [...this.warmPool.values()]) {
      if (existing !== entry) void this.closeEntry(existing)
    }
    this.windows.delete(entry.key)
    entry.pendingResume = undefined
    entry.warmPooled = true
    this.warmPool.set(entry.key, entry)
    this.closeMenuOverlay(entry)
    if (entry.search.visible) {
      entry.search = { ...entry.search, visible: false, value: '', loading: false, error: '', items: [], revision: entry.search.revision + 1 }
      this.publishChromeState(entry)
    }
    if (!entry.window.isDestroyed()) entry.window.hide()
    if (!entry.runtime.suspendToPool()) {
      return this.closeEntry(entry)
    }
    entry.runtime.setVisible(false)
    const schedule = this.deps.setPoolTimer ?? setTimeout
    const timer = schedule(() => {
      if (entry.warmPoolTimer === timer) entry.warmPoolTimer = undefined
      if (!entry.warmPooled || entry.closing) return
      void this.closeEntry(entry)
    }, this.warmPoolTtlMs)
    ;(timer as { unref?: () => void }).unref?.()
    entry.warmPoolTimer = timer
    this.deps.onSurfacesChanged()
    return Promise.resolve()
  }
  clearInstalledTemporaryTarget(pluginId: string): void {
    const entry = this.currentTemporaryTarget
    if (entry?.kind === 'feature' && entry.ref.pluginId === pluginId && !entry.developmentSessionId) this.clearTemporaryTarget()
  }
  clearDevelopmentTemporaryTarget(sessionId: string): void {
    const entry = this.currentTemporaryTarget
    if (entry?.kind === 'feature' && entry.developmentSessionId === sessionId) this.clearTemporaryTarget()
  }
  focusCurrentTemporaryWindow(): boolean {
    const entry = this.currentTemporaryTarget
    if (!entry) return false
    if (!this.isCurrentTemporaryTarget(entry)) { this.clearTemporaryTarget(); return false }
    return this.focus(entry)
  }
  async focusCurrentTemporaryWindowAndWait(): Promise<boolean> {
    const entry = this.currentTemporaryTarget
    if (!entry || !this.isCurrentTemporaryTarget(entry)) {
      this.clearTemporaryTarget()
      return false
    }
    if (entry.kind === 'feature' && entry.runtime.status.state === 'READY' && entry.window.isVisible?.() === false) {
      await entry.runtime.prepareForShow()
      if (this.currentTemporaryTarget !== entry || !this.isCurrentTemporaryTarget(entry) || entry.window.isDestroyed()) {
        return false
      }
    }
    if (this.focus(entry)) return true
    const window = entry.window
    return await new Promise<boolean>(resolve => {
      let settled = false
      let timer: NodeJS.Timeout | undefined
      const cleanup = () => {
        if (timer) clearTimeout(timer)
        window.removeListener('focus', focusContents)
        window.removeListener('closed', onClosed)
      }
      const finish = (focused: boolean) => {
        if (settled) return
        settled = true
        cleanup()
        resolve(focused)
      }
      const checkFocus = () => {
        if (window.isDestroyed()) finish(false)
        else if (this.hasWindowFocus(entry)) finish(true)
      }
      let contentFocusRetried = false
      const focusContents = () => {
        if (window.isDestroyed()) {
          finish(false)
          return
        }
        // Windows 可能尚未确认前台焦点。focus() 已聚焦一次内容区，首帧与 focus 事件共用一次补试。
        if (entry.kind === 'feature' && !settled && !contentFocusRetried) {
          contentFocusRetried = true
          this.focusFeatureContent(entry)
        }
        checkFocus()
      }
      const onClosed = () => finish(false)
      timer = setTimeout(() => finish(this.hasWindowFocus(entry)), 180)
      window.on('focus', focusContents)
      window.on('closed', onClosed)
      setImmediate(focusContents)
    })
  }
  async toggleCurrentTemporaryWindowAndWait(): Promise<boolean> {
    const entry = this.currentTemporaryTarget
    if (!entry || !this.isCurrentTemporaryTarget(entry)) {
      this.clearTemporaryTarget()
      return false
    }
    const hideOnToggle = entry.kind !== 'feature'
      || entry.presentationMode === 'attached' && entry.blurBehavior === 'temporary-hide'
    if (hideOnToggle && entry.window.isVisible() && entry.window.isFocused()) {
      if (entry.kind === 'feature') this.closeMenuOverlay(entry)
      // Keep the current target so the next hotkey restores the same surface.
      entry.window.hide()
      return true
    }
    return await this.focusCurrentTemporaryWindowAndWait()
  }
  private isCurrentTemporaryTarget(entry: TemporaryTarget): boolean {
    if (entry.window.isDestroyed() || entry.closing) return false
    if (entry.kind === 'manager') return this.managerEntry === entry
    if (entry.kind === 'translation') return this.translationEntry === entry
    return this.windows.get(entry.key) === entry && (entry.loading || (!entry.restarting && entry.runtime.status.state === 'READY'))
  }
  private hasWindowFocus(entry: TemporaryTarget): boolean {
    return !entry.window.isDestroyed() && entry.window.isFocused()
  }
  private rememberFocused(entry: TemporaryTarget): void {
    if (entry.kind === 'manager' && entry.detached) return
    if (entry.closing || !entry.window.isFocused() || entry.kind === 'feature'
      && !entry.loading && (entry.restarting || entry.runtime.status.state !== 'READY')) return
    const previous = this.currentTemporaryTarget
    this.currentTemporaryTarget = entry.kind !== 'feature' || entry.presentationMode === 'detached' || entry.blurBehavior === 'temporary-hide' ? entry : null
    if (previous && previous !== entry && this.shouldCloseWhenSwitched(previous)) {
      if (entry.kind === 'feature' && entry.loading) entry.previousTemporaryTarget ??= previous
      else this.closeSwitchedTarget(previous)
    }
  }
  private settleBlur(entry: TemporaryTarget): void {
    // Recheck after native focus/minimize events have settled; this is not an expiry timer.
    // Guard active cold-start / opening handoff windows (`loading` or `opening`) so transient
    // blur events from WS_EX_NOACTIVATE Super Panel or topmost overlays (e.g. Snipaste) cannot
    // prematurely hide a window whose plugin runtime has not finished initializing.
    setImmediate(() => {
      const noLongerOwned = entry.kind === 'manager' ? this.managerEntry !== entry
        : entry.kind === 'translation' ? this.translationEntry !== entry
          : this.windows.get(entry.key) !== entry || entry.restarting || entry.loading || Boolean(entry.opening)
      if (noLongerOwned || entry.window.isDestroyed() || entry.closing
        || entry.window.isMinimized() || entry.window.isFocused() || !entry.window.isEnabled() || entry.kind === 'feature' && [...this.businessWindows.values()].some(child => child.owner === entry && child.window.isFocused()) || this.deps.hasPendingHostDialogs?.(entry.window)) return
      if (entry.kind === 'manager' && entry.detached) return
      if (entry.kind === 'translation' && entry.window.isAlwaysOnTop?.()) return
      if (entry.kind === 'feature') this.closeMenuOverlay(entry)
      if (entry.kind !== 'feature' || entry.presentationMode === 'attached' && entry.blurBehavior === 'temporary-hide') entry.window.hide()
    })
  }
  hostDialogsClosed(window: BrowserWindow): void {
    const entry = this.managerEntry?.window === window ? this.managerEntry : [...this.windows.values()].find(item => item.window === window)
    if (entry) this.settleBlur(entry)
  }
  handleEscape(window: BrowserWindow): boolean {
    const entry = this.managerEntry?.window === window ? this.managerEntry : [...this.windows.values()].find(item => item.window === window)
    if (entry?.kind === 'feature' && entry.search.visible) {
      this.hideSearch(entry, true)
      return true
    }
    if (!entry || entry.closing || entry.kind === 'feature'
      && !entry.loading && (entry.restarting || entry.runtime.status.state !== 'READY')
      || this.deps.hasPendingHostDialogs?.(window)) return false
    if (entry.kind === 'feature' && entry.presentationMode === 'detached') {
      void this.endPluginRun(entry).catch(() => console.warn('[plugin-window] Ending the detached Feature failed.'))
      return true
    }
    if (entry.kind === 'manager' && entry.detached) {
      void this.closeTemporaryTarget(entry)
      return true
    }
    if (entry.returning) return true
    if (!this.deps.returnToLauncher) return false
    entry.returning = this.deps.returnToLauncher().then(async shown => {
      if (!shown) return
      await this.prepareLauncherFocus()
      const closeAfterReturn = entry.kind !== 'feature' || entry.blurBehavior === 'temporary-hide'
      if (closeAfterReturn) await this.closeAndRefocusLauncher(entry)
      else await this.focusReturnedLauncher()
    }).catch(() => console.warn('[plugin-window] Returning to Launcher failed.')).finally(() => { entry.returning = undefined })
    return true
  }
  handleInput(window: BrowserWindow, input: { key: string; type: string; isAutoRepeat?: boolean; isComposing?: boolean; control?: boolean; meta?: boolean; alt?: boolean; shift?: boolean }): boolean {
    if (input.type !== 'keyDown' || input.isAutoRepeat) return false
    if (input.key === 'Escape' && !input.isComposing && !input.control && !input.meta && !input.alt && !input.shift) return this.handleEscape(window)
    if (input.key.toLowerCase() === 'd' && input.control && !input.isComposing && !input.meta && !input.alt && !input.shift) {
      const entry = [...this.windows.values()].find(item => item.window === window)
      if (!entry || entry.closing || entry.restarting || entry.runtime.status.state !== 'READY') return false
      this.toggleDetached(entry)
      return true
    }
    return false
  }
  private bindFeatureInput(window: BrowserWindow): void {
    window.webContents.on('before-input-event', (event, input) => {
      if (this.handleInput(window, input)) event.preventDefault()
    })
  }
  // A handoff reply can arrive after the user has already left the visible shell.
  private beginActivation(entry: WindowEntry): () => boolean {
    const token = entry.activation = Symbol()
    return () => entry.activation === token && !entry.closing && !entry.warmPooled && !entry.window.isDestroyed()
  }
  private raiseActiveFeature(entry: WindowEntry): void {
    // Windows foreground activation alone doesn't outrank an external topmost image.
    // Leave the persistent pin (including its chrome state) entirely user-controlled.
    if (typeof process === 'undefined' || process.platform !== 'win32' || entry.presentationMode !== 'attached'
      || entry.floatingDirect || entry.focusable === false || entry.alwaysOnTop || entry.raisedForFocus
      || entry.closing || entry.warmPooled || entry.window.isDestroyed() || !entry.window.isFocused()) return
    entry.raisedForFocus = true
    entry.window.setAlwaysOnTop(true, 'pop-up-menu')
  }
  private yieldFeature(entry: WindowEntry): void {
    entry.activation = undefined
    if (!entry.raisedForFocus) return
    entry.raisedForFocus = false
    if (!entry.alwaysOnTop && !entry.window.isDestroyed()) entry.window.setAlwaysOnTop(false)
  }
  private focus(entry: TemporaryTarget): boolean {
    if (entry.window.isDestroyed()) return false
    if (entry.window.isMinimized()) entry.window.restore()
    entry.window.show(); entry.window.moveTop(); entry.window.focus()
    if (entry.kind === 'feature') this.focusFeatureContent(entry)
    this.rememberFocused(entry)
    return entry.window.isFocused()
  }
  private async presentWarmWindow(entry: WindowEntry, authority: WebFeatureAuthority, canActivate: () => boolean): Promise<void> {
    const { window } = entry
    if (entry.focusable === false || entry.floatingDirect || entry.search.visible) {
      return this.deps.presentWindow!(window, undefined, canActivate)
    }
    // WM_SETFOCUS 可能把已聚焦的插件切回外壳。Chromium 在外壳 focus 回调内
    // 尚未完成切换，退出回调后或收到原生交接回执时，先到的一方恢复内容焦点。
    let pending = false
    const restore = () => {
      if (!pending) return
      if (!canActivate() || this.windows.get(entry.key) !== entry || !authority.isCurrent()
        || entry.search.visible || window.isDestroyed()) {
        pending = false
        return
      }
      if (!window.isFocused()) return
      pending = false
      entry.runtime.focus()
    }
    const shellFocus = () => { pending = true; setImmediate(restore) }
    const shell = window.webContents
    shell.once('focus', shellFocus)
    try { await this.deps.presentWindow!(window, restore, canActivate) }
    finally { pending = false; shell.removeListener('focus', shellFocus) }
  }
  private focusFeatureContent(entry: WindowEntry): void {
    if (entry.search.visible) {
      entry.search = { ...entry.search, focusToken: entry.search.focusToken + 1 }
      entry.window.webContents.focus()
      this.publishChromeState(entry)
      return
    }
    entry.runtime.focus()
  }
  private icon(authority: WebFeatureAuthority): string | NativeImage {
    const manifest = authority.snapshot.manifest
    const target = manifest.features.find(feature => feature.id === authority.featureId)
    const icon = target?.icon?.kind === 'asset' ? target.icon : manifest.features.find(feature => feature.icon?.kind === 'asset')?.icon
    if (icon?.kind === 'asset') {
      const bytes = authority.snapshot.getResource(icon.path)?.bytes
      if (bytes) { const image = nativeImage.createFromBuffer(bytes); if (!image.isEmpty()) return image }
    }
    return this.deps.defaultIcon
  }
  private iconDataUrl(authority: WebFeatureAuthority): string {
    const icon = this.icon(authority)
    const image = typeof icon === 'string' ? nativeImage.createFromPath(icon) : icon
    return image.isEmpty() ? '' : image.toDataURL()
  }
  private chromeState(entry: WindowEntry): PluginWindowChromeState {
    return { title: entry.title, iconDataUrl: entry.iconDataUrl, mode: entry.presentationMode,
      alwaysOnTop: entry.alwaysOnTop, maximized: entry.window.isMaximized(), loading: entry.loading, themeCss: this.deps.theme.current.css,
      search: { ...entry.search, items: entry.search.items.map(item => ({ ...item })) } }
  }
  private publishChromeState(entry: WindowEntry): void {
    if (entry.window.isDestroyed() || entry.window.webContents.isDestroyed()) return
    const state = this.chromeState(entry)
    entry.window.webContents.send(PLUGIN_WINDOW_CHROME_CHANNELS.state, state)
    if (entry.menuOverlay && !entry.menuOverlay.webContents.isDestroyed()) entry.menuOverlay.webContents.send(PLUGIN_WINDOW_CHROME_CHANNELS.state, state)
  }
  windowGeometryChanged(window: BrowserWindow): void {
    const entry = [...this.windows.values()].find(item => item.window === window)
    if (entry) this.positionMenuOverlay(entry)
  }
  getChromeState(window: BrowserWindow): PluginWindowChromeState | null {
    const entry = [...this.windows.values()].find(item => item.window === window)
    if (entry && !entry.closing) return this.chromeState(entry)
    const child = [...this.businessWindows.values()].find(item => item.window === window && item.chrome === 'host' && !item.closing)
    return child ? this.businessChromeState(child) : null
  }
  applySearchUi(window: BrowserWindow, action: PluginSearchUiAction): string | null | undefined {
    const entry = [...this.windows.values()].find(item => item.window === window)
    if (!entry || entry.closing || entry.restarting || entry.runtime.status.state !== 'READY') return undefined
    switch (action.type) {
      case 'show':
        entry.search = { ...entry.search, visible: true, placeholder: action.placeholder, value: '', loading: false, error: '', items: [], revision: entry.search.revision + 1, focusToken: entry.search.focusToken + 1, valueToken: entry.search.valueToken + 1 }
        entry.menuOpen = false; this.closeMenuOverlay(entry)
        entry.runtime.setVisible(false); entry.window.webContents.focus(); this.publishChromeState(entry)
        return null
      case 'hide':
        this.hideSearch(entry, true); return null
      case 'get-text':
        return entry.search.value
      case 'set-text':
        if (!entry.search.visible) return null
        entry.search = { ...entry.search, valueToken: entry.search.valueToken + 1 }
        if (!this.updateSearchInput(entry, action.text)) this.publishChromeState(entry)
        return null
      case 'focus':
        if (entry.search.visible) { entry.search.focusToken++; entry.window.webContents.focus(); this.publishChromeState(entry) }
        return null
      case 'release-focus':
        this.hideSearch(entry, true); return null
      case 'results-update':
        if (!entry.search.visible || action.query !== entry.search.value || action.revision !== entry.search.revision) return null
        entry.search = { ...entry.search, loading: action.loading, error: action.error ?? '', items: action.items.map(item => ({
          id: item.id, title: item.title, description: item.description ?? '', icon: item.icon ?? '',
        })) }
        this.publishChromeState(entry); return null
      case 'results-clear':
        if (!entry.search.visible || action.query !== entry.search.value || action.revision !== entry.search.revision) return null
        entry.search = { ...entry.search, loading: false, error: '', items: [] }
        this.publishChromeState(entry); return null
    }
  }
  searchInputChanged(window: BrowserWindow, value: unknown): boolean {
    const entry = [...this.windows.values()].find(item => item.window === window)
    if (!entry || entry.closing || !entry.search.visible || typeof value !== 'string' || Buffer.byteLength(value, 'utf8') > 1024) return false
    return this.updateSearchInput(entry, value)
  }
  selectSearchResult(window: BrowserWindow, id: unknown): boolean {
    const entry = [...this.windows.values()].find(item => item.window === window)
    if (!entry || entry.closing || !entry.search.visible || typeof id !== 'string') return false
    const item = entry.search.items.find(candidate => candidate.id === id)
    if (!item) return false
    entry.runtime.publishSearchSelection({ id: item.id, query: entry.search.value, revision: entry.search.revision, item })
    return true
  }
  private updateSearchInput(entry: WindowEntry, value: string): boolean {
    if (!entry.search.visible || entry.search.value === value) return false
    entry.search = { ...entry.search, value, loading: value.length > 0, error: '', items: [], revision: entry.search.revision + 1 }
    this.publishChromeState(entry)
    entry.runtime.publishSearchInput(value, entry.search.revision)
    return true
  }
  private hideSearch(entry: WindowEntry, focusRuntime: boolean): void {
    if (!entry.search.visible) return
    entry.search = { ...entry.search, visible: false, value: '', loading: false, error: '', items: [], revision: entry.search.revision + 1 }
    entry.window.webContents.focus()
    entry.runtime.setVisible(!entry.loading)
    this.publishChromeState(entry)
    if (focusRuntime && !entry.loading) entry.runtime.focus()
  }
  chromeOwnerFor(sender: WebContents, senderFrame: WebFrameMain | null): BrowserWindow | null {
    if (!senderFrame || senderFrame !== sender.mainFrame) return null
    const entry = [...this.windows.values()].find(item => !item.closing
      && (item.window.webContents === sender || item.menuOverlay?.webContents === sender))
    return entry?.window ?? [...this.businessWindows.values()].find(item => !item.closing && item.chrome === 'host' && item.window.webContents === sender)?.window ?? null
  }
  async performChromeAction(window: BrowserWindow, action: unknown): Promise<boolean> {
    const child = [...this.businessWindows.values()].find(item => item.window === window && item.chrome === 'host' && !item.closing)
    if (child) {
      if (action === 'close') { await this.closeBusinessWindow(child); return true }
      if (action === 'minimize') { window.minimize(); return true }
      if (action === 'toggle-maximize') { if (window.isMaximized()) window.unmaximize(); else window.maximize(); this.publishBusinessChrome(child); return true }
      if (action === 'pin') { child.alwaysOnTop = !child.alwaysOnTop; window.setAlwaysOnTop(child.alwaysOnTop); this.publishBusinessChrome(child); return true }
      return action === 'close-menu'
    }
    const entry = [...this.windows.values()].find(item => item.window === window)
    const actions: readonly PluginWindowAction[] = ['toggle-menu', 'close-menu', 'toggle-detach', 'about', 'settings', 'exit-background', 'end-run', 'pin', 'minimize', 'toggle-maximize', 'close']
    if (!entry || entry.closing || !actions.includes(action as PluginWindowAction)) return false
    switch (action as PluginWindowAction) {
      case 'toggle-menu':
        if (entry.menuOpen) { this.closeMenuOverlay(entry); return true }
        try {
          const overlay = await this.ensureMenuOverlay(entry)
          this.positionMenuOverlay(entry)
          entry.menuOpen = true
          overlay.setVisible(true)
          this.publishChromeState(entry)
          return true
        } catch {
          return false
        }
      case 'close-menu':
        this.closeMenuOverlay(entry); return true
      case 'toggle-detach':
        if (entry.restarting || entry.runtime.status.state !== 'READY') return false
        this.toggleDetached(entry); this.closeMenuOverlay(entry); return true
      case 'about':
      case 'settings':
        await this.deps.openPluginManager?.({ kind: 'web', id: entry.ref.pluginId, featureId: entry.ref.featureId }, action as 'about' | 'settings')
        this.closeMenuOverlay(entry)
        return true
      case 'exit-background':
        return this.exitToBackground(entry)
      case 'end-run':
        return this.endPluginRun(entry)
      case 'pin':
        entry.raisedForFocus = false
        entry.alwaysOnTop = !entry.alwaysOnTop
        entry.window.setAlwaysOnTop(entry.alwaysOnTop)
        this.publishChromeState(entry); this.closeMenuOverlay(entry); return true
      case 'minimize':
        this.closeMenuOverlay(entry); entry.window.minimize(); return true
      case 'toggle-maximize':
        if (entry.window.isMaximized()) entry.window.unmaximize(); else entry.window.maximize()
        this.publishChromeState(entry); this.closeMenuOverlay(entry); return true
      case 'close':
        if (entry.presentationMode === 'detached') return this.endPluginRun(entry)
        return this.closeAttached(entry)
    }
  }
  handlePluginMouseDown(window: BrowserWindow, point: { x: number; y: number }): void {
    const entry = [...this.windows.values()].find(item => item.window === window)
    if (!entry?.menuOpen || !entry.menuOverlay) return
    const bounds = entry.menuOverlay.getBounds()
    if (point.x < bounds.x || point.x >= bounds.x + bounds.width || point.y < bounds.y || point.y >= bounds.y + bounds.height) {
      this.closeMenuOverlay(entry)
    }
  }
  private async ensureMenuOverlay(entry: WindowEntry): Promise<WebContentsView> {
    let overlay = entry.menuOverlay
    if (!overlay || overlay.webContents.isDestroyed()) {
      overlay = new WebContentsView({ webPreferences: {
        ...(this.deps.chromePreload ? { preload: this.deps.chromePreload } : {}),
        sandbox: true, nodeIntegration: false, contextIsolation: true, webviewTag: false,
      } })
      overlay.setBackgroundColor('#00000000')
      overlay.setVisible(false)
      overlay.webContents.setWindowOpenHandler(() => ({ action: 'deny' }))
      overlay.webContents.on('will-navigate', event => event.preventDefault())
      overlay.webContents.on('before-input-event', (event, input) => {
        if (input.type === 'keyDown' && this.handleInput(entry.window, input)) event.preventDefault()
      })
      entry.menuOverlay = overlay
      const ready = (async () => {
        if (!this.deps.loadMenuOverlay) throw new Error('Plugin menu overlay loader unavailable.')
        await this.deps.loadMenuOverlay(overlay!)
        if (entry.closing || entry.window.isDestroyed() || overlay!.webContents.isDestroyed()) throw new Error('Plugin menu overlay closed during initialization.')
        entry.window.contentView.addChildView(overlay!)
        this.positionMenuOverlay(entry)
        this.publishChromeState(entry)
      })()
      entry.menuOverlayReady = ready
      try { await ready }
      catch (error) {
        entry.window.contentView.removeChildView(overlay)
        if (entry.menuOverlay === overlay) { entry.menuOverlay = undefined; entry.menuOverlayReady = undefined }
        if (!overlay.webContents.isDestroyed()) overlay.webContents.close()
        throw error
      }
    } else if (entry.menuOverlayReady) {
      await entry.menuOverlayReady
      // A development reload adds a replacement plugin view after this overlay.
      // Re-adding the existing view keeps it topmost without changing the WindowEntry.
      entry.window.contentView.addChildView(overlay)
    }
    this.positionMenuOverlay(entry)
    return overlay
  }
  private positionMenuOverlay(entry: WindowEntry): void {
    const overlay = entry.menuOverlay
    if (!overlay || overlay.webContents.isDestroyed() || entry.window.isDestroyed()) return
    const [width, height] = entry.window.getContentSize()
    const overlayWidth = Math.min(224, width)
    const overlayHeight = Math.min(222, Math.max(1, height - 38))
    overlay.setBounds({ x: Math.max(0, width - overlayWidth - 9), y: 38, width: overlayWidth, height: overlayHeight })
  }
  private closeMenuOverlay(entry: WindowEntry): void {
    entry.menuOpen = false
    if (entry.menuOverlay && !entry.menuOverlay.webContents.isDestroyed()) entry.menuOverlay.setVisible(false)
  }
  private toggleDetached(entry: WindowEntry): void {
    entry.raisedForFocus = false
    entry.presentationMode = entry.presentationMode === 'attached' ? 'detached' : 'attached'
    entry.window.setSkipTaskbar(entry.presentationMode === 'attached')
    entry.window.setAlwaysOnTop(entry.alwaysOnTop)
    this.publishChromeState(entry)
    this.closeMenuOverlay(entry)
    this.focus(entry)
  }
  private hideToBackground(entry: WindowEntry): void {
    if (this.currentTemporaryTarget === entry) this.clearTemporaryTarget()
    this.closeMenuOverlay(entry)
    if (!entry.window.isDestroyed()) entry.window.hide()
  }
  private async exitToBackground(entry: WindowEntry): Promise<boolean> {
    if (entry.returning) {
      await entry.returning
      if (entry.window.isDestroyed() || !entry.window.isVisible()) return true
    }
    if (!this.deps.returnToLauncher) return false
    let exited = false
    entry.returning = this.deps.returnToLauncher().then(async shown => {
      if (shown) { await this.prepareLauncherFocus(); this.hideToBackground(entry); exited = true }
    })
      .then(async () => { if (exited) await this.focusReturnedLauncher() })
      .catch(() => console.warn('[plugin-window] Returning to Launcher failed.')).finally(() => { entry.returning = undefined })
    await entry.returning
    return exited
  }
  private async closeAttached(entry: WindowEntry): Promise<boolean> {
    if (entry.returning) {
      await entry.returning
      if (entry.closing || entry.window.isDestroyed()) return true
    }
    if (!this.deps.returnToLauncher) return false
    entry.returning = this.deps.returnToLauncher().then(async shown => {
      if (shown) {
        await this.prepareLauncherFocus()
        await this.closeAndRefocusLauncher(entry)
      }
    })
      .catch(() => console.warn('[plugin-window] Closing the Feature window failed.')).finally(() => { entry.returning = undefined })
    await entry.returning
    return Boolean(entry.closing)
  }
  private async endPluginRun(entry: WindowEntry): Promise<boolean> {
    if (entry.closing || entry.window.isDestroyed()) return true
    if (entry.returning) {
      await entry.returning
      if (entry.closing || entry.window.isDestroyed()) return true
    }
    if (!this.windows.has(entry.key) && !this.closing.has(entry)) return true
    const ending = (async () => {
      let launcherShown = false
      try { launcherShown = await this.deps.returnToLauncher?.() ?? false }
      catch { console.warn('[plugin-window] Returning to Launcher before ending the Feature failed.') }
      if (launcherShown) await this.prepareLauncherFocus()
      try { await this.closePluginIdentity(entry) }
      finally { if (launcherShown && entry.window.isDestroyed()) await this.focusReturnedLauncher() }
    })()
    entry.returning = ending
    try {
      await ending
      return true
    } finally {
      if (entry.returning === ending) entry.returning = undefined
    }
  }
  private closePluginIdentity(entry: WindowEntry): Promise<void> {
    const entries = new Set([...this.windows.values(), ...this.warmPool.values(), ...this.closing.keys()])
    return Promise.all([...entries].filter(candidate => candidate.ref.pluginId === entry.ref.pluginId
      && candidate.developmentSessionId === entry.developmentSessionId).map(candidate => this.closeEntry(candidate))).then(() => undefined)
  }
  async returnWindowToLauncher(target: BrowserWindow | null): Promise<boolean> {
    if (target) {
      for (const entry of this.windows.values()) {
        if (entry.window === target) return this.exitToBackground(entry)
      }
      for (const child of this.businessWindows.values()) {
        if (child.window === target) {
          if (!child.window.isDestroyed()) child.window.hide()
          return this.exitToBackground(child.owner)
        }
      }
    }
    return Boolean(await this.deps.returnToLauncher?.())
  }
  async open(authority: WebFeatureAuthority, context?: InvocationTextContext, activeWindow?: WindowContextInfo | null, options?: { targetWindowId?: string; redirectDepth?: number }): Promise<'opened' | 'cancelled'> {
    try {
      const status = await this.openWindow(authority, context, activeWindow, options)
      this.deps.startupStage?.(`plugin-window-${status}`)
      return status
    } catch (error) {
      this.deps.startupStage?.('plugin-window-failed')
      throw error
    }
  }

  private async openWindow(authority: WebFeatureAuthority, context?: InvocationTextContext, activeWindow?: WindowContextInfo | null, options?: { targetWindowId?: string; redirectDepth?: number }): Promise<'opened' | 'cancelled'> {
    const runInStartupContext = this.deps.captureStartupContext?.() ?? (<T>(action: () => T) => action())
    const traceStage = (stage: string): void => runInStartupContext(() => this.deps.startupStage?.(stage))
    const receivedAt = Date.now()
    const currentContext = () => context ? { ...context, ageMs: context.ageMs + Math.max(0, Date.now() - receivedAt) } : undefined
    if (this.shuttingDown || !isWebFeatureAuthority(authority) || !authority.isCurrent()) throw new Error('Feature authority unavailable.')
    const manifest = authority.snapshot.manifest
    if (manifest.manifestVersion !== 3) throw new Error('Independent Feature windows require Manifest v3.')
    const identity = key(authority)
    const feature = manifest.features.find(item => item.id === authority.featureId)!
    const preferences: Extract<FeaturePresentation, { type: 'window' }> = feature.presentation?.type === 'window' ? feature.presentation : { type: 'window' }
    let entry = this.windows.get(identity)
    if (entry?.closing) { await entry.closing; entry = this.windows.get(identity) }
    if (entry?.opening) { await entry.opening.catch(() => {}); entry = this.windows.get(identity) }
    if (!authority.isCurrent()) throw new Error('Feature authority revoked during activation.')
    let pooled = !entry ? this.warmPool.get(identity) : undefined
    if (pooled?.closing) { await pooled.closing; pooled = this.warmPool.get(identity) }
    if (!entry && pooled) {
      const canReusePool = pooled.packageHash === authority.snapshot.packageHash
        && !pooled.window.isDestroyed()
        && pooled.runtime.canResumeFromPool(authority)
      if (canReusePool) {
        this.clearWarmPoolEntry(pooled)
        this.windows.set(identity, pooled)
        pooled.pendingResume = authority
        try {
          const pooledFeatures = manifest.features.find(item => item.id === authority.featureId)!
          const pooledPrefs: Extract<FeaturePresentation, { type: 'window' }> = pooledFeatures.presentation?.type === 'window' ? pooledFeatures.presentation : { type: 'window' }
          pooled.blurBehavior = pooledPrefs.blurBehavior ?? (pooled.floatingDirect ? 'background' : 'temporary-hide')
          pooled.title = pooledFeatures.title || manifest.name
          const [initialWidth, initialHeight] = pooled.window.getContentSize()
          const contentTop = pooled.frameless ? 0 : TITLEBAR_HEIGHT
          pooled.runtime.setBounds({ x: 0, y: contentTop, width: initialWidth, height: Math.max(1, initialHeight - contentTop) })
          pooled.runtime.setVisible(!pooled.search.visible)
          if (pooled.window.getTitle() !== pooled.title) pooled.window.setTitle(pooled.title)
          // 同一功能、相同包哈希复用原窗口，已加载的图标仍然有效。首次解码失败时允许重试。
          if (!pooled.iconDataUrl) {
            pooled.iconDataUrl = this.iconDataUrl(authority)
            pooled.window.setIcon(this.icon(authority))
          }
          if (!pooled.frameless) this.publishChromeState(pooled)
          if (activeWindow !== undefined) pooled.lastActiveWindow = activeWindow
          pooled.runtime.resumeFromPool(authority, currentContext(), pooled.lastActiveWindow ?? null, options?.redirectDepth ?? 0)
          traceStage('plugin-warm-pool-resumed')
          pooled.runtime.notifyEnter()
          traceStage('plugin-prepare-show-start')
          const prepared = await pooled.runtime.prepareForShow()
          traceStage('plugin-prepare-show-done')
          traceStage(`plugin-prepare-show-${prepared}`)
          if (pooled.pendingResume !== authority) return 'cancelled'
          if (prepared === 'aborted' || pooled.closing || pooled.window.isDestroyed() || this.windows.get(identity) !== pooled || !authority.isCurrent()) {
            if (!pooled.retiringForReload) await this.closeEntry(pooled)
            return 'cancelled'
          }
          // 原生窗口交接期间就可能绘制首帧，先为复用的内容区设置焦点。
          if (pooled.focusable !== false) this.focusFeatureContent(pooled)
          const canActivate = this.beginActivation(pooled)
          if (this.deps.presentWindow) await runInStartupContext(() => this.presentWarmWindow(pooled!, authority, canActivate))
          if (pooled.pendingResume !== authority) return 'cancelled'
          if (pooled.closing || pooled.window.isDestroyed() || this.windows.get(identity) !== pooled || !authority.isCurrent()) {
            if (!pooled.retiringForReload) await this.closeEntry(pooled)
            return 'cancelled'
          }
          if (canActivate()) this.focus(pooled)
          if (pooled.window.isVisible?.() !== false && !pooled.window.isMinimized()) pooled.runtime.notifyVisibility(true)
          this.deps.onSurfacesChanged()
          return 'opened'
        } catch (error) {
          if (pooled.pendingResume !== authority) return 'cancelled'
          if (authority.isCurrent() && pooled.runtime.status.state !== 'READY') authority.revoke()
          await this.closeEntry(pooled)
          throw error
        } finally {
          if (pooled.pendingResume === authority) pooled.pendingResume = undefined
        }
      }
      await this.closeEntry(pooled)
    }
    // 仅显式声明 windowStyle === 'floating' 启用悬浮直开形态；
    // chrome: 'frameless'、focusable 与 dock 各自独立生效，不再隐式绑定置顶与靠右停靠。
    const floatingDirect = preferences.windowStyle === 'floating'
    const frameless = preferences.chrome === 'frameless' || (preferences.chrome === undefined && floatingDirect)
    const focusable = preferences.focusable ?? !floatingDirect
    const alwaysOnTop = preferences.alwaysOnTop ?? floatingDirect
    const dockRight = preferences.dock === 'right'
    if (entry && entry.packageHash === authority.snapshot.packageHash && entry.runtime.status.state === 'READY') {
      traceStage('plugin-existing-window')
      // A second activation can abort the pending prepare barrier. Its predecessor
      // must not close the same runtime out from under the new presentation.
      entry.pendingResume = undefined
      try {
        // 仅在收到新的 activeWindow 时刷新，避免从 Manager 再次激活把已有外部窗口快照误清空为 null
        if (activeWindow !== undefined) entry.lastActiveWindow = activeWindow
        entry.runtime.updateContext(currentContext(), entry.lastActiveWindow ?? null, options?.redirectDepth ?? 0)
        entry.runtime.notifyEnter()
        if (entry.window.isVisible?.() === false) {
          traceStage('plugin-prepare-show-start')
          const prepared = await entry.runtime.prepareForShow()
          traceStage('plugin-prepare-show-done')
          traceStage(`plugin-prepare-show-${prepared}`)
          if (prepared === 'aborted' || entry.closing || entry.window.isDestroyed() || this.windows.get(identity) !== entry || entry.runtime.status.state !== 'READY') {
            return 'cancelled'
          }
        }
        if (entry.floatingDirect) {
          if (entry.alwaysOnTop) entry.window.setAlwaysOnTop(true, 'pop-up-menu')
          if (this.deps.presentWindow) await runInStartupContext(() => this.deps.presentWindow!(entry!.window))
          else if (entry.focusable === false) entry.window.showInactive()
          else this.focus(entry)
        } else {
          // 仅当本次激活明确指向指定 detached 子窗时才优先显示子窗；普通主 Feature 激活始终先显示主窗
          const requestedWindowId = options?.targetWindowId
          const detachedChild = requestedWindowId
            ? [...this.businessWindows.values()].find(c => c.owner === entry && c.detached && c.id === requestedWindowId && !c.closing && !c.window.isDestroyed())
            : undefined
          if (detachedChild && !entry.window.isVisible()) {
            detachedChild.window.setAlwaysOnTop(true, 'pop-up-menu')
            if (this.deps.presentWindow) await runInStartupContext(() => this.deps.presentWindow!(detachedChild.window))
            else detachedChild.window.showInactive()
          } else {
            const canActivate = this.beginActivation(entry)
            if (this.deps.presentWindow) await runInStartupContext(() => this.deps.presentWindow!(entry!.window, undefined, canActivate))
            if (canActivate()) this.focus(entry)
          }
        }
      } finally { authority.revoke() }
      return entry.closing || entry.window.isDestroyed() || this.windows.get(identity) !== entry ? 'cancelled' : 'opened'
    }
    if (!entry) {
      const area = screen.getDisplayNearestPoint(screen.getCursorScreenPoint()).workArea
      const minWidth = Math.min(area.width, Math.max(240, preferences.minWidth ?? (floatingDirect ? 320 : 360)))
      const minHeight = Math.min(area.height, Math.max(160, preferences.minHeight ?? (floatingDirect ? 240 : 260)))
      const maxWidth = preferences.maxWidth ?? (floatingDirect ? 600 : undefined)
      const maxHeight = preferences.maxHeight
      const width = Math.min(area.width, Math.max(minWidth, preferences.defaultWidth ?? (floatingDirect ? 360 : DEFAULT_HOST_WIDTH)))
      const height = floatingDirect && preferences.defaultHeight === undefined
        ? Math.min(Math.max(1, area.height - 24), Math.max(minHeight, Math.round(area.height * 0.65)))
        : Math.min(area.height, Math.max(minHeight, preferences.defaultHeight ?? DEFAULT_HOST_HEIGHT))
      const x = dockRight ? Math.round(area.x + area.width - width - 20) : Math.round(area.x + (area.width - width) / 2)
      const y = dockRight ? Math.round(area.y + area.height - height - 20) : Math.round(area.y + (area.height - height) / 2)
      traceStage('browser-window-create-start')
      const window = new BrowserWindow({ title: feature.title || manifest.name, icon: this.icon(authority),
        width, height, minWidth, minHeight,
        ...(maxWidth !== undefined ? { maxWidth } : {}),
        ...(maxHeight !== undefined ? { maxHeight } : {}),
        focusable,
        alwaysOnTop,
        ...(floatingDirect ? { fullscreenable: false, minimizable: false, maximizable: false, ...(typeof process !== 'undefined' && process.platform === 'win32' ? { type: 'toolbar' as const } : {}) } : {}),
        x, y,
        resizable: preferences.resizable ?? true, show: false, frame: false, skipTaskbar: true, autoHideMenuBar: true, backgroundColor: this.deps.theme.current.backgroundColor,
        // The shell gets only the fixed Host chrome API. The child Runtime owns
        // the plugin document and its separate Web/Node bootstrap preferences.
        ...(frameless ? {} : { webPreferences: { ...(this.deps.chromePreload ? { preload: this.deps.chromePreload } : {}), sandbox: true, nodeIntegration: false, contextIsolation: true, webviewTag: false } }),
      })
      if (floatingDirect) window.setOpacity(0)
      if (alwaysOnTop) window.setAlwaysOnTop(true, 'pop-up-menu')
      traceStage('browser-window-created')
      if (!frameless) {
        window.webContents.setWindowOpenHandler(() => ({ action: 'deny' }))
        window.setMenu(null)
        window.webContents.on('will-navigate', event => event.preventDefault())
      }
      const runtime = this.deps.createRuntime(() => window.isDestroyed() ? null : window)
      const title = feature.title || manifest.name
      entry = { kind: 'feature', key: identity, ref: { pluginId: authority.snapshot.manifest.id, featureId: authority.featureId },
        developmentSessionId: authority.development?.sessionId, window, runtime, restarting: false, packageHash: authority.snapshot.packageHash,
        blurBehavior: preferences.blurBehavior ?? (floatingDirect ? 'background' : 'temporary-hide'), presentationMode: floatingDirect ? 'detached' : 'attached', title,
        iconDataUrl: this.iconDataUrl(authority), loading: true,
        chromeReady: frameless ? Promise.resolve() : (this.deps.loadChrome?.(window) ?? Promise.resolve()), menuOpen: false, alwaysOnTop, floatingDirect, frameless, focusable,
        lastActiveWindow: activeWindow ?? null,
        search: { visible: false, placeholder: '搜索', value: '', loading: false, error: '', items: [], focusToken: 0, valueToken: 0, revision: 0 } }
      this.windows.set(identity, entry)
      const owned = entry
      if (!frameless) this.bindFeatureInput(window)
      const bounds = () => { if (!window.isDestroyed()) { const [width, height] = window.getContentSize(); const top = owned.frameless ? 0 : TITLEBAR_HEIGHT; runtime.setBounds({ x: 0, y: top, width, height: Math.max(1, height - top) }); if (!owned.warmPooled) runtime.setVisible(!owned.loading && !owned.search.visible); this.windowGeometryChanged(window) } }
      const unsubscribe = runtime.subscribe(status => {
        bounds()
        if (status.state === 'FAULTED' || status.state === 'CLOSED' && !owned.restarting && !owned.closing) void this.closeEntry(owned)
      })
      window.on('show', () => { if (!owned.loading && !owned.warmPooled) runtime.notifyVisibility(true) })
      const concealed = () => {
        this.yieldFeature(owned)
        if (!owned.loading && !owned.warmPooled) runtime.notifyVisibility(false)
      }
      window.on('hide', concealed)
      window.on('minimize', concealed)
      window.on('restore', () => { if (!owned.loading && !owned.warmPooled) runtime.notifyVisibility(window.isVisible()) })
      window.on('resize', bounds)
      window.on('maximize', () => this.publishChromeState(owned))
      window.on('unmaximize', () => this.publishChromeState(owned))
      window.on('focus', () => { this.raiseActiveFeature(owned); this.rememberFocused(owned) })
      window.on('blur', () => { this.yieldFeature(owned); this.settleBlur(owned) })
      window.on('close', event => { event.preventDefault(); void this.closeEntry(owned) })
      window.on('closed', () => { unsubscribe(); window.removeListener('resize', bounds); void this.closeEntry(owned) })
      this.deps.onSurfacesChanged()
    }
    const owned = entry
    owned.retiringForReload = false
    owned.restarting = true
    // 悬浮直开窗口未显式声明 blurBehavior 时默认保持后台，避免失焦误隐藏
    owned.blurBehavior = preferences.blurBehavior ?? (owned.floatingDirect ? 'background' : 'temporary-hide')
    if (activeWindow !== undefined) owned.lastActiveWindow = activeWindow
    owned.packageHash = authority.snapshot.packageHash
    owned.title = manifest.features.find(feature => feature.id === authority.featureId)?.title || manifest.name
    owned.iconDataUrl = this.iconDataUrl(authority)
    owned.loading = true
    const [initialWidth, initialHeight] = owned.window.getContentSize()
    const contentTop = owned.frameless ? 0 : TITLEBAR_HEIGHT
    owned.runtime.setBounds({ x: 0, y: contentTop, width: initialWidth, height: Math.max(1, initialHeight - contentTop) })
    owned.runtime.setVisible(false)
    if (!owned.frameless) this.publishChromeState(owned)
    owned.window.setTitle(owned.title)
    owned.window.setIcon(this.icon(authority))
    const runtimeOpening = runInStartupContext(() => owned.runtime.openAuthority(authority, currentContext(), { activeWindow: owned.lastActiveWindow ?? null, redirectDepth: options?.redirectDepth ?? 0 }))
    let runtimeFailed = false
    runtimeOpening.catch(() => { runtimeFailed = true })
    let shellPresented = false
    // 外壳 chrome 就绪后先呈现窗口与 Loading 骨架，与插件渲染视图并行加载；
    // 声明式悬浮窗同样立刻通过 presentWindow 通知 Rust 关闭搜索框并静默显现，避免误报打开失败和等待感。
    const shellPresentation = owned.floatingDirect
      ? (async () => {
          if (runtimeFailed || owned.closing || owned.window.isDestroyed()) return
          if (owned.alwaysOnTop) owned.window.setAlwaysOnTop(true, 'pop-up-menu')
          if (this.deps.presentWindow) await runInStartupContext(() => this.deps.presentWindow!(owned.window))
          else if (owned.focusable === false) owned.window.showInactive()
          else this.focus(owned)
          shellPresented = true
        })()
      : owned.chromeReady.then(async () => {
          if (runtimeFailed || owned.closing || owned.window.isDestroyed() || !owned.loading) return
          traceStage('plugin-chrome-ready')
          this.publishChromeState(owned)
          const canActivate = this.beginActivation(owned)
          if (this.deps.presentWindow) await runInStartupContext(() => this.deps.presentWindow!(owned.window, undefined, canActivate))
          if (runtimeFailed || owned.closing || owned.window.isDestroyed()) return
          if (canActivate()) this.focus(owned)
          shellPresented = true
        })
    let cancelled = false
    const opening = Promise.all([shellPresentation, runtimeOpening]).then(async () => {
      if (owned.closing || owned.window.isDestroyed()) { cancelled = true; return }
      owned.runtime.notifyEnter()
      traceStage('plugin-prepare-show-start')
      // 冷启路径给 V8 与插件挂载留足订阅缓冲（一旦插件注册 prepareSubscribe 立即派发不白等），防止误判 skipped 提前露出未对齐旧帧
      const prepared = await owned.runtime.prepareForShow(260, { waitForSubscribeMs: 120 })
      traceStage('plugin-prepare-show-done')
      traceStage(`plugin-prepare-show-${prepared}`)
      if (prepared === 'aborted' || owned.closing || owned.window.isDestroyed() || !authority.isCurrent()) {
        cancelled = true
        if (!owned.retiringForReload) await this.closeEntry(owned)
        return
      }
      owned.loading = false
      const [width, height] = owned.window.getContentSize()
      const top = owned.frameless ? 0 : TITLEBAR_HEIGHT
      owned.runtime.setBounds({ x: 0, y: top, width, height: Math.max(1, height - top) })
      owned.runtime.setVisible(!owned.search.visible)
      owned.restarting = false
      if (!owned.frameless) this.publishChromeState(owned)
      if (owned.floatingDirect) {
        if (owned.alwaysOnTop) owned.window.setAlwaysOnTop(true, 'pop-up-menu')
        if (!shellPresented) {
          if (this.deps.presentWindow) await this.deps.presentWindow(owned.window)
          else if (owned.focusable === false) owned.window.showInactive()
          else this.focus(owned)
        } else {
          if (owned.window.isVisible?.() !== false && !owned.window.isMinimized()) owned.runtime.notifyVisibility(true)
          if (owned.focusable !== false && owned.window.isFocused()) this.focusFeatureContent(owned)
        }
      } else if (owned.window.isVisible?.() !== false && !owned.window.isMinimized()) {
        // READY only replaces the loading view. It isn't another request to open the window.
        if (owned.window.isFocused()) this.focusFeatureContent(owned)
        owned.runtime.notifyVisibility(true)
      }
      const previous = owned.previousTemporaryTarget
      owned.previousTemporaryTarget = undefined
      if (previous && (this.currentTemporaryTarget === owned || this.currentTemporaryTarget === null)
        && this.shouldCloseWhenSwitched(previous)) this.closeSwitchedTarget(previous)
    })
    owned.opening = opening
    try {
      await opening
      return cancelled || owned.closing || owned.window.isDestroyed() ? 'cancelled' : 'opened'
    }
    catch (error) {
      const previous = owned.previousTemporaryTarget
      await this.closeEntry(owned)
      if (previous && !previous.window.isDestroyed() && !previous.closing && !this.currentTemporaryTarget) this.currentTemporaryTarget = previous
      throw error
    }
    finally { if (owned.opening === opening) owned.opening = undefined; owned.restarting = false }
  }
  private closeEntry(entry: WindowEntry): Promise<void> {
    if (entry.closing) return entry.closing
    this.clearWarmPoolEntry(entry)
    if (this.currentTemporaryTarget === entry) this.clearTemporaryTarget()
    entry.closing = (async () => {
      await Promise.all([...this.businessWindows.values()].filter(child => child.owner === entry).map(child => this.closeBusinessWindow(child)))
      this.closeMenuOverlay(entry)
      const menuOverlay = entry.menuOverlay
      entry.menuOverlay = undefined
      entry.menuOverlayReady = undefined
      if (menuOverlay) {
        try { if (!entry.window.isDestroyed()) entry.window.contentView.removeChildView(menuOverlay) } catch { /* The owner may already be closing. */ }
        if (!menuOverlay.webContents.isDestroyed()) menuOverlay.webContents.close()
      }
      try { await entry.runtime.close() }
      finally {
        if (!entry.window.isDestroyed()) entry.window.destroy()
        if (this.windows.get(entry.key) === entry) this.windows.delete(entry.key)
        this.closing.delete(entry); this.deps.onSurfacesChanged()
      }
    })()
    this.closing.set(entry, entry.closing)
    return entry.closing
  }
  async closePlugin(pluginId: string): Promise<void> {
    await Promise.all([...this.windows.values(), ...this.warmPool.values()].filter(entry => entry.ref.pluginId === pluginId && !entry.developmentSessionId).map(entry => this.closeEntry(entry)))
  }
  async closeDevelopmentSession(sessionId: string): Promise<void> {
    this.clearDevelopmentTemporaryTarget(sessionId)
    const entries = new Set([...this.windows.values(), ...this.warmPool.values(), ...this.closing.keys()])
    await Promise.all([...entries].filter(entry => entry.developmentSessionId === sessionId).map(entry => this.closeEntry(entry)))
  }
  beginDevelopmentReload(sessionId: string): { featureIds: readonly string[]; ready: Promise<void>; finish(): Promise<void> } {
    this.clearDevelopmentTemporaryTarget(sessionId)
    const entries = [...this.windows.values()].filter(entry => entry.developmentSessionId === sessionId && !entry.closing)
    this.pendingReloads++
    for (const entry of entries) { entry.retiringForReload = true; entry.restarting = true; this.closeMenuOverlay(entry) }
    let finished = false
    // All old Feature contexts must be destroyed before the shared origin can
    // serve a new snapshot. Keep the OS windows and a Host surface lease alive.
    const children = [...this.businessWindows.values()].filter(child => child.owner.developmentSessionId === sessionId)
    const ready = Promise.all([
      ...children.map(child => this.closeBusinessWindow(child)),
      ...entries.map(entry => entry.runtime.close()),
    ]).then(() => undefined)
    return { get featureIds() { return entries.filter(entry => !entry.closing && !entry.window.isDestroyed()).map(entry => entry.ref.featureId) }, ready, finish: async () => {
      if (finished) return
      finished = true
      try {
        await Promise.all(entries.map(async entry => {
          entry.restarting = false
          if (entry.runtime.status.state !== 'READY') await this.closeEntry(entry)
        }))
      } finally { this.pendingReloads--; this.deps.onSurfacesChanged() }
    } }
  }
  async closeAll(): Promise<void> { this.shuttingDown = true; this.unsubscribeTheme(); await Promise.all([
    ...[...this.windows.values(), ...this.warmPool.values()].map(entry => this.closeEntry(entry)), ...(this.managerEntry ? [this.closeTemporaryTarget(this.managerEntry)] : []),
  ]) }
}
