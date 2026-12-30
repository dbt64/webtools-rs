import { clearPluginBrowserData } from './plugins/plugin-workflow-effects.ts'
import { McpToolExecution } from './plugins/mcp-tool-execution.ts'
import { NativeMcpGateway } from './services/native-mcp-gateway.ts'
import { registerPluginMcpIpc } from './ipc/plugin-mcp-handlers.ts'
import { McpAgentConfig } from './plugins/mcp-agent-config.ts'
import { app, BrowserWindow, dialog, ipcMain, nativeImage, nativeTheme, protocol, session, utilityProcess, WebContentsView, type WebContents } from 'electron'
import { randomUUID } from 'node:crypto'
import type { ClipboardHistoryEntry, JsonValue } from 'webtools-plugin-sdk/internal/web/protocol.mjs'
import type { ClipboardHistoryPage, CursorPoint, PixelColorInfo } from 'webtools-plugin-sdk/internal/web/capability-methods.mjs'
import { V3_CAPABILITIES } from './plugins/plugin-registry.ts'
import type { InvocationTextContext } from './plugins/web-host-capabilities.ts'
import { ScheduledTaskExecution } from './plugins/scheduled-task-execution.ts'
import { ClipboardSubscriptionManager } from './services/clipboard-subscription-manager.ts'
import { registerScheduledTasksIpc } from './ipc/scheduled-tasks-handlers.ts'
import type { ManagedScheduledTask } from '../src/shared/ipc.ts'
import { grantNativeHostForegroundPermission } from './services/native-focus-permission.ts'
import { realpathSync } from 'node:fs'
import { basename, dirname, join } from 'node:path'
import { IPC_CHANNELS } from '../src/shared/ipc'
import { DataStore } from './services/data-store'
import { SecretStore } from './services/secret-store'
import { AIProviderCredentialStore } from './services/ai-credentials'
import { OpenAICompatibleAdapter } from './services/openai-compatible-adapter'
import { AnthropicMessagesAdapter } from './services/anthropic-messages-adapter'
import { MyMemoryAdapter } from './services/mymemory-adapter'
import { QwenMtAdapter } from './services/qwen-mt-adapter'
import { SharedAIService } from './services/shared-ai-service'
import { TranslationService } from './services/translation-service'
import { Translation2SettingsService } from './services/translation2-settings.ts'
import { Translation2AIConfiguration } from './services/translation2-ai-configuration.ts'
import { Translation2ImportedApiExecutor } from './services/translation2-imported-api.ts'
import { Translation2ImportedServiceManager } from './services/translation2-imported-services.ts'
import { BuiltinTranslationPreview } from './services/builtin-translation-preview'
import { BuiltinPluginStateStore } from './plugins/builtin-plugin-state'
import { BuiltinTranslationLifecycle } from './plugins/builtin-translation-lifecycle'
import { openExternalUrl } from './services/external-opener'
import { isAllowedRendererNavigation } from './services/renderer-navigation.ts'
import { BookmarkService } from './services/bookmark-service'
import { WebsiteService } from './services/website-service'
import { WebsiteMetadataService } from './services/website-metadata'
import { EverythingClient } from './services/everything-client'
import { isValidTranslationText } from './services/translation-prefill'
import { bindWindowStartupTrace, currentWindowRequest, loadWindowShell, presentWindow, traceWindowStartup, withWindowRequest } from './services/window-startup.ts'
import { registerWindowIpcHandlers } from './ipc/window-handlers'
import { DEFAULT_HOST_HEIGHT, DEFAULT_HOST_WIDTH } from './services/host-window-geometry'
import { registerWebsiteIpcHandlers } from './ipc/website-handlers'
import { registerSettingsIpcHandlers } from './ipc/settings-handlers'
import { registerTranslationIpcHandlers } from './ipc/translation-handlers'
import { registerEverythingIpcHandlers } from './ipc/everything-handlers'
import { isCurrentWindowMainFrame, registerManagerEventHandlers, registerManagerInvokeHandlers } from './ipc/window-security.ts'
import { isNativeManagerOnly } from './services/native-manager-mode'
import { NativeManagerClient, nativeManagerReply, parseNativeLauncherState, type NativeLauncherSettingsUpdate, type NativeLauncherState } from './services/native-manager-client'
import { NativeManagerRequestError, type NativeManagerEnvelope } from './services/native-manager-protocol'
import { ElectronHostOwnership, type HostOwnershipSnapshot } from './services/electron-host-ownership.ts'
import { IdleQuitController, parseIdleGraceMs } from './services/idle-quit-controller.ts'
import { parseNativeManagerCommand, readSafeClipboardHistoryImageBytes } from './services/native-manager-commands'
import { FeatureInvocationService } from './services/feature-invocation-service'
import { createInteractiveInvokeDeferHandler } from './services/interactive-invoke-defer'
import { overlayNativeLauncherSettings, projectWebsitesForNative } from './services/native-launcher-settings'
import { resolveManagerTestProfile } from './services/manager-test-options'
import { createElectronPluginHost } from './plugins/electron-plugin-host'
import { registerPluginIpcHandlers } from './ipc/plugin-handlers'
import { registerPluginCatalogIpcHandlers } from './ipc/plugin-catalog-handlers'
import { PluginCatalog } from './plugins/plugin-catalog'
import { FeatureRegistry } from './plugins/feature-registry'
import { NativePluginProjectionPublisher } from './services/native-plugin-projection-publisher'
import { NativeFeatureProjectionPublisher } from './services/native-feature-projection-publisher'
import type { PluginRef } from '../src/shared/plugin-catalog-contracts'
import type { PluginManager } from './plugins/plugin-manager'
import type { DeclarativeCompatibilityFeature } from './plugins/feature-contracts'
import type { FeatureRef, FeatureProjectionV2 } from '../src/shared/feature-contracts'
import type { FeatureActivationOutcome } from './services/feature-activation.ts'
import { FeatureQuickResultConsent } from './services/feature-quick-result-consent.ts'
import { WebPluginRuntime } from './plugins/web-plugin-runtime.ts'
import type { WebCapabilityEffects } from './plugins/web-host-capabilities.ts'
import { createPluginRuntimeAcceptanceHostOverrides } from './services/plugin-runtime-acceptance.ts'
import { resolvePluginRuntimeAcceptanceOptions } from './services/plugin-runtime-acceptance-options.ts'
import { PluginDevelopment } from './plugins/plugin-development.ts'
import { PluginRuntimeDiagnostics } from './plugins/plugin-runtime-diagnostics.ts'
import { registerPluginDevelopmentHandlers } from './ipc/plugin-development-handlers.ts'
import { PluginWindowManager } from './plugins/plugin-window-manager.ts'
import { PLUGIN_WINDOW_CHROME_CHANNELS } from './plugins/plugin-window-chrome-contract.ts'
import { pluginRuntimeSession } from './plugins/plugin-runtime-session.ts'
import { BuiltinTranslationWindow } from './plugins/builtin-translation-window.ts'
import { Translation2WebsiteHost, isAllowedTranslationWebsiteUrl } from './plugins/translation2-website-host.ts'
import { TRANSLATION2_IPC_CHANNELS } from '../src/shared/translation2-ipc.ts'
import type { Translation2WebsiteProviderId } from '../src/shared/translation2-contracts.ts'
import { PluginThemeController } from './plugins/plugin-theme-controller.ts'
import { FeatureActivationService, FeaturePresentationRouter } from './services/feature-activation.ts'
import { createFeatureRedirectHandler } from './services/feature-redirect.ts'
import { NodeCommandExecutionAdapter } from './plugins/node-command-execution.ts'
import { CaptureResourceRegistry } from './plugins/capture-resource-registry.ts'
import { RegionCaptureRateLimiter } from './plugins/region-capture-rate-limiter.ts'
import { registerTranslation2Handlers } from './ipc/translation2-handlers.ts'
import { parseSuperPanelSettingsStatus, type SuperPanelSettings } from '../src/shared/super-panel-settings.ts'

traceWindowStartup('electron-main-entry')
protocol.registerSchemesAsPrivileged([{
  scheme: 'webtools-plugin',
  privileges: { standard: true, secure: true, supportFetchAPI: true, allowServiceWorkers: true, corsEnabled: true, stream: true },
}])

const isDevelopment = !app.isPackaged
const pluginRuntimeAcceptanceRequested = process.argv.includes('--plugin-runtime-acceptance')
  && process.env.WEBTOOLS_PLUGIN_RUNTIME_ACCEPTANCE === '1'
const pluginRuntimeAcceptanceStandalone = pluginRuntimeAcceptanceRequested
  && process.env.WEBTOOLS_PLUGIN_RUNTIME_STANDALONE === '1'
if (pluginRuntimeAcceptanceRequested) {
  const debugPort = Number(process.env.WEBTOOLS_PLUGIN_RUNTIME_TEST_DEBUG_PORT)
  if (Number.isInteger(debugPort) && debugPort >= 1024 && debugPort <= 65535) app.commandLine.appendSwitch('remote-debugging-port', String(debugPort))
}
const nativeManaged = !pluginRuntimeAcceptanceStandalone
  && (app.isPackaged || isNativeManagerOnly(process.argv, process.env))
const hostOwnership = new ElectronHostOwnership()
const nativeHostProcessId = Number(process.env.WEBTOOLS_NATIVE_HOST_PID)
const nativeHostExecutable = process.env.WEBTOOLS_NATIVE_HOST_EXE
const nativePipeName = process.env.WEBTOOLS_NATIVE_PIPE ?? 'WebTools.NativeHost.Manager.v1'
const nativePipeAuthenticationToken = process.env.WEBTOOLS_NATIVE_PIPE_TOKEN
const idleGraceMs = parseIdleGraceMs(process.env.WEBTOOLS_IDLE_GRACE_MS)
const managerDirectory = dirname(process.execPath)
const managerTestInstallRoot = app.isPackaged
  ? basename(managerDirectory).toLowerCase() === 'manager' ? dirname(managerDirectory) : managerDirectory
  : undefined
const pluginRuntimeAcceptanceOptions = resolvePluginRuntimeAcceptanceOptions(process.argv, process.env, {
  packaged: app.isPackaged, executable: process.execPath,
  userProfilePath: join(app.getPath('appData'), 'Nook'), installRoot: managerTestInstallRoot,
})
if (isDevelopment) app.setName('webtools-desktop-dev')

// The privileged windows may only keep their own renderer entry loaded; a dropped local
// HTML file must not inherit the preload and its Manager/Translation IPC surface.
const managerRendererEntry = join(__dirname, '../renderer/index.html')
const translationRendererEntry = join(__dirname, '../renderer/translation.html')
function allowsManagerNavigation(url: string): boolean {
  return isAllowedRendererNavigation(url, managerRendererEntry, isDevelopment ? process.env.ELECTRON_RENDERER_URL : undefined)
}
function allowsTranslationNavigation(url: string): boolean {
  const developmentUrl = isDevelopment && process.env.ELECTRON_RENDERER_URL
    ? `${process.env.ELECTRON_RENDERER_URL.replace(/\/+$/, '')}/translation.html`
    : undefined
  return isAllowedRendererNavigation(url, translationRendererEntry, developmentUrl)
}

// Keep the established profile path: the Native Host migration and Manager share it.
const appDataPath = app.getPath('appData')
app.setPath('userData', resolveManagerTestProfile(process.argv, process.env, {
  userProfilePath: join(appDataPath, 'Nook'),
  installRoot: managerTestInstallRoot,
}) ?? pluginRuntimeAcceptanceOptions?.profilePath ?? join(appDataPath, isDevelopment ? 'WebTools-Dev' : 'Nook'))
if (pluginRuntimeAcceptanceOptions
  && realpathSync.native(app.getPath('userData')).toLowerCase() !== pluginRuntimeAcceptanceOptions.profilePath.toLowerCase()) {
  throw new Error('Plugin Runtime acceptance failed to isolate Electron userData.')
}
delete process.env.WEBTOOLS_NATIVE_PIPE
delete process.env.WEBTOOLS_NATIVE_PIPE_TOKEN
delete process.env.WEBTOOLS_NATIVE_HOST_EXE
delete process.env.WEBTOOLS_IDLE_GRACE_MS

let dataStore: DataStore
let secretStore: SecretStore
let managerWindow: BrowserWindow | null = null
let translationService: TranslationService | null = null
let translation2Settings: Translation2SettingsService | null = null
let translationWindow: BuiltinTranslationWindow | null = null
let translationWebsiteHost: Translation2WebsiteHost | null = null
let translationPreview: BuiltinTranslationPreview | null = null
let builtinTranslationLifecycle: BuiltinTranslationLifecycle | null = null
let cancelAIConnectionTests: () => void = () => undefined
let nativeManagerClient: NativeManagerClient | null = null
let nativeLauncherState: NativeLauncherState | null = null
let managerRendererReady = false
let managerRendererReadyNotifiedToNative = false
let awaitingInitialNativeManagerIntent = false
let quitting = false
let pluginManager: PluginManager | null = null
let pluginCatalog: PluginCatalog | null = null
let featureRegistry: FeatureRegistry | null = null
let featureInvocationService: FeatureInvocationService | null = null
let nativePluginProjectionPublisher: NativePluginProjectionPublisher | null = null
let nativeFeatureProjectionPublisher: NativeFeatureProjectionPublisher | null = null
let webPluginRuntime: WebPluginRuntime | null = null
let pluginWindows: PluginWindowManager | null = null
let pluginTheme: PluginThemeController | null = null
let featureActivation: FeatureActivationService | null = null
let pluginCommands: NodeCommandExecutionAdapter | null = null
let executeScheduledPluginTask: ((payload: unknown) => Promise<void>) | null = null
const scheduledTaskExecution = new ScheduledTaskExecution()
let nativeMcpGateway: NativeMcpGateway | null = null
let mcpGatewayClient: NativeManagerClient | null = null
let mcpDisabledPlugins = new Set<string>()
async function syncNativeClipboardSubscription(enabled: boolean): Promise<void> {
  const client = nativeManagerClient
  if (!client?.supportsClipboardHistoryV1) {
    if (enabled) throw Object.assign(new Error('Native clipboard history service unavailable'), { code: 'NOT_AVAILABLE' })
    return
  }
  await client.request('plugin-clipboard-subscribe-v1', { enabled }, 5000)
}

const clipboardSubscriptions = new ClipboardSubscriptionManager(syncNativeClipboardSubscription)

async function subscribeClipboardHistory(generation: number, listener: (entry: ClipboardHistoryEntry) => void): Promise<void> {
  await clipboardSubscriptions.subscribe(generation, listener)
}

async function unsubscribeClipboardHistory(generation: number): Promise<void> {
  await clipboardSubscriptions.unsubscribe(generation)
}
async function readMcpPreferences(): Promise<void> {
  if (!nativeManagerClient?.supportsMcpGateway) throw new Error('无法连接本地 MCP 服务，请确认 WebTools 托盘仍在运行。')
  const preferences = await nativeManagerClient.request<{ disabledPlugins: string[] }>('mcp-admin-preferences-v1', {})
  mcpDisabledPlugins = new Set(preferences.disabledPlugins)
}
async function syncNativeMcpTools(): Promise<void> {
  const client = nativeManagerClient
  if (!client?.supportsMcpGateway || !pluginManager || !pluginCommands) return
  await pluginManager.ensureHydrated()
  if (client !== nativeManagerClient || quitting) return
  if (mcpGatewayClient !== client) {
    nativeMcpGateway?.close()
    nativeMcpGateway = new NativeMcpGateway(client, new McpToolExecution(pluginManager, pluginCommands, id => !mcpDisabledPlugins.has(id)))
    mcpGatewayClient = client
  }
  await readMcpPreferences()
  await nativeMcpGateway!.publishTools(pluginManager.listMcpTools())
}
async function dispatchScheduledTaskOperation(method: 'request' | 'list' | 'remove', pluginId: string, featureId: string, payload: JsonValue): Promise<JsonValue> {
  if (!nativeManagerClient?.isConnected) throw new Error('Scheduled tasks require the running Rust tray host')
  return nativeManagerClient.request<JsonValue>(`plugin-tasks-${method}`, { pluginId, featureId,
    ...(method === 'request' ? { request: payload } : method === 'remove' ? payload as { code: string } : {}) }, 10_000)
}
let commandCapabilityEffects: Omit<WebCapabilityEffects, 'hasForegroundGesture'> | null = null
let captureResources: CaptureResourceRegistry | null = null
let effectsForWindow: ((getWindow: () => BrowserWindow | null) => Omit<WebCapabilityEffects, 'hasForegroundGesture'>) | null = null
let electronHostReady = false
let activationInFlight = 0
let hasPresentedTarget = false
let startupBackgroundWorkStarted = false
let startupBackgroundFallbackTimer: NodeJS.Timeout | null = null
let reconnectingNativeHost: Promise<void> | null = null
let pluginDevelopment: PluginDevelopment | null = null
let lastDevelopmentProjection: FeatureProjectionV2 | null = null
let lastDevelopmentProjectionKey = ''
let featureQuickResultConsent: FeatureQuickResultConsent | null = null
let disposePluginDevelopmentHandlers = () => {}
let disposePluginDevelopmentSubscriptions = () => {}
let webCapabilityEffects: Omit<WebCapabilityEffects, 'hasForegroundGesture'> | null = null
let managerClosing: Promise<void> | null = null
let runtimeQuitPrepared = false
let disposeCatalogHandlers = () => {}
let disposePluginHandlers: () => void = () => undefined
let disposeVersionIpcHandlers: () => void = () => undefined
let disposeWebRuntimeIpcHandlers: () => void = () => undefined
let disposeTranslation2Handlers: () => void = () => undefined
let disposeFeatureManagerSubscription: () => void = () => undefined
let disposeBuiltinFeatureSubscription: () => void = () => undefined

interface PendingNativeIntent {
  requestId: string
  intent: { kind: 'open-page'; section: 'favorites' | 'entries' | 'settings'; settingsSection?: 'super-panel' }
    | { kind: 'open-plugin'; ref: PluginRef }
    | { kind: 'select-plugin'; ref: PluginRef; section?: 'about' | 'settings' }
    | { kind: 'open-feature'; ref: FeatureRef }
  resolve: () => void
  reject: (error: Error) => void
  timer: NodeJS.Timeout
}

let pendingNativeIntent: PendingNativeIntent | null = null

function cancelActiveAIRequests(revokeDisplayedPreview = false): void {
  translationPreview?.invalidate()
  // Normal Host idle exit leaves accepted inert Native text intact.
  // Configuration changes additionally revoke the already displayed preview.
  if (revokeDisplayedPreview) void featureInvocationService?.revalidateDisplayedResult().catch(() => {})
  translationService?.cancelAll()
  cancelAIConnectionTests()
}

function currentSettings() {
  const stored = dataStore.snapshot().settings
  return nativeLauncherState ? overlayNativeLauncherSettings(stored, nativeLauncherState) : stored
}

async function syncNativeWebsiteProjection(): Promise<void> {
  if (!nativeManaged) return
  if (!nativeManagerClient?.isConnected) throw new Error('Native Host is not connected; website changes were not synchronized.')
  await nativeManagerClient.request('websites-update', projectWebsitesForNative(dataStore.snapshot().webEntries))
}

async function syncNativePluginProjection(): Promise<void> {
  // This is a recoverable derived presentation cache, not the plugin authority.
  // Retry on the next explicit catalog read/mutation or Manager startup.
  await nativePluginProjectionPublisher?.trySync(() => console.warn('[native-plugins] Launcher cache synchronization failed; catalog remains available.'))
}

async function syncNativeFeatureProjection(): Promise<void> {
  if (!nativeManagerClient?.supportsFeatureProjectionV2) return
  await nativeFeatureProjectionPublisher?.trySync(() => console.warn('[native-features] Feature Projection v2 synchronization failed; Native keeps its last-known-good cache.'))
}

async function syncNativeDevelopmentProjection(): Promise<void> {
  if (quitting || !nativeManagerClient?.supportsQuickResult) return
  const projection = pluginDevelopment?.nativeProjection(nativeManagerClient.supportsSelectedTextMatching) ?? null
  const key = projection ? `${projection.hostSessionId}:${projection.revision}` : 'none'
  if (key === lastDevelopmentProjectionKey) return
  lastDevelopmentProjectionKey = key
  const outgoing = projection ?? (lastDevelopmentProjection ? { ...lastDevelopmentProjection, revision: lastDevelopmentProjection.revision + 1, features: [] } : null)
  const sourceId = lastDevelopmentProjection?.features[0]?.ref.pluginId ?? projection?.features[0]?.ref.pluginId
  lastDevelopmentProjection = projection
  if (sourceId) void nativeManagerClient.clearAcceptedQuickResultForSource(sourceId).catch(() => console.warn('[quick-result] Development source clear was not acknowledged.'))
  await featureInvocationService?.revalidateDisplayedResult()
  if (lastDevelopmentProjectionKey !== key) return
  if (outgoing) {
    try { await nativeManagerClient.request('feature-development-overlay-v1', outgoing, 5000) }
    catch { lastDevelopmentProjectionKey = ''; console.warn('[quick-result] Development overlay synchronization failed.') }
  }
}

async function refreshFeatureRegistry(): Promise<void> {
  try {
    await featureRegistry?.refresh()
    await syncNativeFeatureProjection()
    await syncNativeMcpTools()
  }
  catch (error) { console.warn('[native-features] derived Feature projection refresh failed.', error) }
}

async function updateNativeLauncherSettings(update: NativeLauncherSettingsUpdate) {
  if (!nativeManagerClient?.isConnected) throw new Error('Native Host is not connected; Launcher settings were not saved.')
  const result = await nativeManagerClient.request<unknown>('launcher-settings-update', update)
  nativeLauncherState = parseNativeLauncherState(result)
  return currentSettings()
}

async function requestSuperPanelSettings(type: 'super-panel-settings-get' | 'super-panel-settings-update', payload: SuperPanelSettings | Record<string, never>) {
  if (!nativeManagerClient?.supportsSuperPanelSettings) throw new NativeManagerRequestError('SUPER_PANEL_UNAVAILABLE', 'NativeHost 尚未连接或不支持 Super Panel 设置。')
  const status = parseSuperPanelSettingsStatus(await nativeManagerClient.request(type, payload, 10_000))
  if (!status) throw new NativeManagerRequestError('INVALID_SUPER_PANEL_STATE', 'NativeHost 返回了无效的 Super Panel 状态。')
  return status
}

function deliverPendingNativeIntent(): void {
  const window = managerWindow
  if (managerClosing || !managerRendererReady || !window || window.isDestroyed() || window.webContents.isDestroyed()) return
  const pending = pendingNativeIntent
  if (!pending) return
  if (pending) window.webContents.send(IPC_CHANNELS.nativeManagerIntent, { requestId: pending.requestId, ...pending.intent })
}

function waitForNativeIntentAcknowledgement(
  requestId: string,
  intent: PendingNativeIntent['intent'],
): Promise<void> {
  cancelPendingNativeIntent('INTENT_SUPERSEDED', 'A newer Manager request replaced this one.')
  return new Promise<void>((resolve, reject) => {
    const timer = setTimeout(() => {
      if (pendingNativeIntent?.requestId !== requestId) return
      cancelPendingNativeIntent('INTENT_TIMEOUT', 'Manager did not complete the requested navigation in time.')
      // Discard only a failed initial presentation, never a user's visible window.
      const window = managerWindow
      if (window && !window.isDestroyed() && !window.isVisible()
        && (!managerRendererReady || (intent.kind === 'open-page' && window.getOpacity() === 0))) {
        retireFailedManager(window)
      }
    }, intent.kind === 'open-page' ? 15_000 : 40_000)
    timer.unref?.()
    pendingNativeIntent = { requestId, intent, resolve, reject, timer }
    deliverPendingNativeIntent()
  })
}

function cancelPendingNativeIntent(code: string, message: string): void {
  const pending = pendingNativeIntent
  if (!pending) return
  pendingNativeIntent = null
  clearTimeout(pending.timer)
  pending.reject(new NativeManagerRequestError(code, message))
}

async function beginNativeFeaturePageIntent(requestId: string, ref: FeatureRef): Promise<void> {
  const presented = waitForNativeIntentAcknowledgement(requestId, { kind: 'open-feature', ref: { ...ref } })
  showManager()
  await presented
  if (managerWindow) await presentPluginWindow(managerWindow)
}

async function openPluginManagerSection(ref: PluginRef, section: 'about' | 'settings'): Promise<void> {
  const requestId = randomUUID()
  const presented = waitForNativeIntentAcknowledgement(requestId, { kind: 'select-plugin', ref: { ...ref }, section })
  showManager()
  await presented
  if (managerWindow) await presentPluginWindow(managerWindow)
}

async function returnToNativeLauncher(): Promise<boolean> {
  const client = nativeManagerClient
  if (!client?.isConnected || !client.supportsLauncherFeatures || quitting) return false
  try { return (await client.request<{ shown: boolean }>('launcher-show-empty', {}, 5000)).shown === true }
  catch { console.warn('[plugin-window] Returning to Launcher was not acknowledged.'); return false }
}

async function refocusNativeLauncher(): Promise<boolean> {
  const client = nativeManagerClient
  if (!client?.isConnected || !client.supportsLauncherFeatures || quitting) return false
  try { return (await client.request<{ focused: boolean }>('launcher-refocus', {}, 5000)).focused === true }
  catch { console.warn('[plugin-window] Launcher focus handoff was not acknowledged.'); return false }
}

async function prepareNativeLauncherFocus(): Promise<boolean> {
  if (!nativeManaged || !nativeHostExecutable) return false
  return grantNativeHostForegroundPermission(nativeHostExecutable, nativeHostProcessId)
}

function bindTranslationEscape(contents: WebContents): void {
  contents.on('before-input-event', (event, input) => {
    if (input.type === 'keyDown' && input.key === 'Escape' && !input.isAutoRepeat
      && !input.control && !input.meta && !input.alt && !input.shift) {
      event.preventDefault(); closeTranslationSurface()
    }
  })
}

function closeTranslationSurface(): Promise<void> {
  builtinTranslationLifecycle?.closeWindow()
  return translationWindow?.close() ?? Promise.resolve()
}

async function handleNativeManagerCommand(message: NativeManagerEnvelope): Promise<void | (() => void) | ReturnType<typeof nativeManagerReply>> {
  if (message.type === 'mcp-sync-v1') {
    await syncNativeMcpTools()
    return nativeManagerReply({ synchronized: true })
  }
  if (message.type === 'mcp-call-v1') {
    if (!quitting && !nativeMcpGateway) await syncNativeMcpTools().catch(() => {})
    if (quitting || !nativeMcpGateway || !message.payload || typeof message.payload !== 'object' || !('callId' in message.payload) || typeof message.payload.callId !== 'string') throw new NativeManagerRequestError('MCP_UNAVAILABLE', 'MCP 执行引擎不可用。')
    const gateway = nativeMcpGateway
    return hostOwnership.execute(message.payload.callId, async () => {
      activationInFlight++
      try { return await gateway.handleCommand(message) }
      finally { activationInFlight--; maybeQuitIdleElectronHost() }
    })
  }
  if (message.type === 'mcp-call-cancel-v1') return nativeMcpGateway?.handleCommand(message)
  if (message.type === 'plugin-task-trigger') {
    if (quitting || !executeScheduledPluginTask) throw new NativeManagerRequestError('HOST_CLOSING', 'Scheduled execution unavailable.')
    activationInFlight++
    try { await executeScheduledPluginTask(message.payload); return nativeManagerReply({ success: true }) }
    catch (error) {
      const code = error && typeof error === 'object' && 'code' in error ? String(error.code) : ''
      const suspended = ['PLUGIN_DISABLED', 'NOT_INSTALLED', 'PERMISSION_DENIED', 'ACTION_NOT_DECLARED', 'INCOMPATIBLE_PLUGIN', 'INTEGRITY_FAILED'].includes(code)
      return nativeManagerReply({ success: false, suspended, error: error instanceof Error ? error.message.slice(0, 1024) : 'Scheduled execution failed' })
    }
    finally { activationInFlight--; maybeQuitIdleElectronHost() }
  }
  if (message.type === 'host-ownership-sync') {
    if (quitting) throw new NativeManagerRequestError('HOST_CLOSING', 'Electron Host is closing.')
    hostOwnership.replace(message.payload)
    if (hostOwnership.hasOwnership) idleQuitController.cancel()
    traceWindowStartup('ownership-snapshot-synchronized')
    return nativeManagerReply({ exiting: idleQuitController.shouldQuitImmediately() }, maybeQuitIdleElectronHost)
  }
  if (['open-page', 'open-plugin', 'translation-prefill', 'feature-invoke'].includes(message.type)) {
    const command = parseNativeManagerCommand(message)
    const requestId = command.kind === 'feature-invoke' ? command.request.requestId : 'requestId' in command ? command.requestId : ''
    if (quitting) throw new NativeManagerRequestError('HOST_CLOSING', 'Electron Host is closing.')
    let executed = false
    const context: NonNullable<ReturnType<typeof currentWindowRequest>> = { requestId,
      entry: command.kind === 'feature-invoke' ? command.request.source : 'launcher',
      pluginId: command.kind === 'feature-invoke' ? command.request.ref.pluginId : message.type === 'translation-prefill' ? 'webtools.translation' : 'manager',
      startup: hasPresentedTarget ? 'warm' : 'cold' }
    const outcome = await hostOwnership.execute(requestId, async () => {
      executed = true
      activationInFlight++
      idleQuitController.cancel()
      // 收到真实首窗指令后取消纯预热兜底定时器，避免在首窗呈窗黄金期半路抢跑后台水合。
      if (startupBackgroundFallbackTimer) {
        clearTimeout(startupBackgroundFallbackTimer)
        startupBackgroundFallbackTimer = null
      }
      try {
        const reply = await withWindowRequest(context, () => { traceWindowStartup('target-request-received'); return executeNativeManagerCommand(message) })
        return { reply, presented: context.presented }
      } finally {
        hasPresentedTarget = true
        activationInFlight--
        maybeQuitIdleElectronHost()
        if (nativeManaged && electronHostReady && !quitting) schedulePostStartupBackgroundWork('presented')
      }
    })
    if (!executed && outcome.presented && !outcome.presented.isDestroyed())
      await withWindowRequest(context, () => presentPluginWindow(outcome.presented!))
    return outcome.reply
  }
  return executeNativeManagerCommand(message)
}

function discardUnusedPrebuiltManagerWindow(): void {
  if (!awaitingInitialNativeManagerIntent) return
  awaitingInitialNativeManagerIntent = false
  if (managerWindow && !managerWindow.isDestroyed() && !managerWindow.isVisible() && !pendingNativeIntent) {
    void closeManagerWindow(managerWindow).catch(() => {})
  }
}

function notifyNativeManagerRendererReady(): void {
  if (!nativeManaged || !managerRendererReady || managerRendererReadyNotifiedToNative) return
  if (!managerWindow || managerWindow.isDestroyed() || !nativeManagerClient?.isConnected) return
  managerRendererReadyNotifiedToNative = true
  void nativeManagerClient.request('manager-renderer-ready', {}).catch((error) => {
    console.error('[native-manager] renderer-ready acknowledgement failed', error)
    app.quit()
  })
}

async function executeNativeManagerCommand(message: NativeManagerEnvelope): Promise<void | (() => void) | ReturnType<typeof nativeManagerReply>> {
  if (message.type === 'feature-ai-decision-v1') {
    if (!nativeManagerClient?.supportsQuickResult || !featureQuickResultConsent?.decide(message.payload)) throw new NativeManagerRequestError('INVALID_NATIVE_COMMAND', 'The confirmation is no longer current.')
    return nativeManagerReply(null)
  }
  if (message.type === 'super-panel-settings-changed') {
    if (!nativeManagerClient?.supportsSuperPanelSettings || quitting) throw new NativeManagerRequestError('CAPABILITY_REQUIRED', 'Super Panel settings are unavailable.')
    const status = parseSuperPanelSettingsStatus(message.payload)
    if (!status) throw new NativeManagerRequestError('INVALID_SUPER_PANEL_STATE', 'Native Host returned invalid Super Panel settings.')
    translationPreview?.invalidate()
    void featureInvocationService?.revalidateDisplayedResult().catch(() => {})
    managerWindow?.webContents.send(IPC_CHANNELS.superPanelChanged, status)
    return
  }
  const command = parseNativeManagerCommand(message)
  if (command.kind === 'native-clipboard-changed') {
    clipboardSubscriptions.dispatch(command.entry)
    return
  }
  if (command.kind === 'feature-result-cancel') {
    if (!nativeManagerClient?.supportsQuickResult) throw new NativeManagerRequestError('CAPABILITY_REQUIRED', 'Quick Result is unavailable.')
    featureInvocationService?.cancel(command.binding.requestId, command.binding.ref)
    return nativeManagerReply(null)
  }
  if (quitting && command.kind !== 'shutdown-manager') throw new NativeManagerRequestError('HOST_CLOSING', 'Electron Host is closing before accepting this request.')
  if (command.kind === 'focus-current-temporary-window') {
    if (!nativeManagerClient?.supportsLauncherFeatures) throw new NativeManagerRequestError('CAPABILITY_REQUIRED', 'Launcher Features were not negotiated.')
    return nativeManagerReply({ focused: await pluginWindows?.focusCurrentTemporaryWindowAndWait() ?? false })
  }
  if (command.kind === 'toggle-current-temporary-window') {
    if (!nativeManagerClient?.supportsLauncherFeatures) throw new NativeManagerRequestError('CAPABILITY_REQUIRED', 'Launcher Features were not negotiated.')
    return nativeManagerReply({ handled: await pluginWindows?.toggleCurrentTemporaryWindowAndWait() ?? false })
  }
  if (command.kind === 'feature-queue-ownership') {
    throw new NativeManagerRequestError('UNSUPPORTED_COMMAND', 'Use the complete Host ownership snapshot.')
  }
  if (command.kind === 'shutdown-manager') {
    discardUnusedPrebuiltManagerWindow()
    return () => {
      idleQuitController.cancel()
      quitting = true
      app.quit()
    }
  }
  if (command.kind === 'open-page') {
    if (command.section === 'translate') {
      discardUnusedPrebuiltManagerWindow()
      await openTranslation2Window(command.requestId, null)
      return
    }
    awaitingInitialNativeManagerIntent = false
    const presented = waitForNativeIntentAcknowledgement(command.requestId, { kind: 'open-page', section: command.section,
      ...(command.settingsSection ? { settingsSection: command.settingsSection } : {}) })
    showManager()
    await presented
    if (managerWindow) await presentPluginWindow(managerWindow)
    return
  }
  if (command.kind === 'open-plugin') {
    const catalog = pluginCatalog
    if (!catalog) throw new NativeManagerRequestError('MANAGER_NOT_READY', 'Plugin catalog is unavailable.')
    const opened = await catalog.open(command.ref, catalog.session) // Cached Native shortcuts never authorize opening a plugin.
    if (command.ref.kind === 'builtin') {
      discardUnusedPrebuiltManagerWindow()
      if (opened.kind === 'builtin' && opened.presentation === 'window') return
      await openTranslation2Window(command.requestId, null)
      return
    }
    awaitingInitialNativeManagerIntent = false
    const presented = waitForNativeIntentAcknowledgement(command.requestId, { kind: 'open-plugin', ref: command.ref })
    showManager()
    await presented
    if (managerWindow) await presentPluginWindow(managerWindow)
    return
  }
  if (command.kind === 'feature-invoke') {
    discardUnusedPrebuiltManagerWindow()
    if (command.request.source === 'super-panel' && !nativeManagerClient?.supportsSuperPanel)
      return nativeManagerReply({ requestId: command.request.requestId, status: 'rejected', reasonCode: 'unsupported-feature-kind' })
    const service = featureInvocationService
    if (!service) return nativeManagerReply({ requestId: command.request.requestId, status: 'failed', reasonCode: 'dispatch-failed' })
    traceWindowStartup('plugin-request-received')
    const result = await service.invoke(command.request)
      .catch(() => ({ requestId: command.request.requestId, status: 'failed', reasonCode: 'dispatch-failed' }))
    if (result.status === 'rejected') await refreshFeatureRegistry()
    return nativeManagerReply(result)
  }
  discardUnusedPrebuiltManagerWindow()
  if (!isValidTranslationText(command.text)) throw new NativeManagerRequestError('INVALID_TRANSLATION_TEXT', '翻译内容为空或超过 20,000 个字符。')
  await openTranslation2Window(command.requestId, command.text, command.source ?? 'launcher', command.handoffRequestId)
}

async function presentPluginWindow(window: BrowserWindow, afterSwap?: () => void, canActivate?: () => boolean): Promise<void> {
  if (window === managerWindow) traceWindowStartup('manager-page-usable')
  await presentWindow(window, async (requestId, target) => {
    const client = nativeManagerClient
    if (client?.isConnected && client.supportsLauncherFeatures) {
      try {
        return (await client.request<{ handedOff: boolean }>('feature-window-presented',
          { requestId, windowHandle: target.getNativeWindowHandle().readBigUInt64LE().toString() }, 5000)).handedOff
      } catch (error) { if (client.isConnected) throw error }
    }
    return false
  }, afterSwap, canActivate)
}

async function openTranslation2Window(requestId: string, text: string | null, entry = 'manager', handoffRequestId = requestId): Promise<void> {
  if (!currentWindowRequest()) return withWindowRequest({ requestId: handoffRequestId, entry, pluginId: 'webtools.translation',
    startup: hasPresentedTarget ? 'warm' : 'cold' }, () => {
    traceWindowStartup('plugin-request-received')
    return openTranslation2Window(requestId, text, entry)
  })
  cancelPendingNativeIntent('INTENT_SUPERSEDED', 'A newer Manager request replaced this one.')
  translationPreview?.invalidate()
  translationService?.cancelAll()
  if (!translationWindow) throw new NativeManagerRequestError('TRANSLATION_UNAVAILABLE', '翻译窗口尚未就绪。')
  await translationWindow.open(text)
}

function acknowledgeNativeManagerIntent(context: { sender: object; senderFrame: object | null }, requestId: unknown, outcome: unknown): void {
  if (!isCurrentWindowMainFrame(context, managerWindow) || typeof requestId !== 'string'
    || outcome !== undefined && outcome !== 'accepted' && outcome !== 'rejected') return
  const pending = pendingNativeIntent
  if (!pending || pending.requestId !== requestId) return
  pendingNativeIntent = null
  clearTimeout(pending.timer)
  if (outcome === 'rejected') pending.reject(new NativeManagerRequestError('FEATURE_UNAVAILABLE', 'The requested feature is no longer available.'))
  else pending.resolve()
}

function brandResourcePath(fileName: string): string {
  return app.isPackaged
    ? join(process.resourcesPath, 'brand-assets', fileName)
    : join(__dirname, '../../resources', fileName)
}

function canQuitIdleElectronHost(): boolean {
  return electronHostReady && !quitting && !(nativeManaged && hostOwnership.hasOwnership) && activationInFlight === 0
    && !pluginWindows?.hasSurfaces && !translationWindow?.hasSurface && !pluginCommands?.hasActiveWork
    && (!managerWindow || managerWindow.isDestroyed())
}
const idleQuitController = new IdleQuitController({
  gracePeriodMs: idleGraceMs,
  canQuit: canQuitIdleElectronHost,
  onQuit: () => app.quit(),
})
function maybeQuitIdleElectronHost(): void { idleQuitController.evaluate() }

async function synchronizeNativeOwnership(client: NativeManagerClient): Promise<void> {
  hostOwnership.replace(await client.request('electron-host-ownership-get', {}))
  while (!quitting && client === nativeManagerClient) {
    const result = await client.request<{ synchronized: boolean; snapshot: HostOwnershipSnapshot }>('electron-host-ready',
      { ownershipRevision: hostOwnership.snapshotRevision })
    if (!client.isConnected || client !== nativeManagerClient) throw new Error('Ownership synchronization lost its connection.')
    hostOwnership.replace(result.snapshot)
    if (result.synchronized) {
      hostOwnership.connected()
      traceWindowStartup('ownership-snapshot-synchronized')
      traceWindowStartup('electron-host-ready')
      return
    }
  }
}

async function connectNativeHost(): Promise<NativeManagerClient> {
  managerRendererReadyNotifiedToNative = false
  const client = new NativeManagerClient(nativePipeName, nativePipeAuthenticationToken, true, true, true)
  nativeManagerClient = client
  client.onCommand(handleNativeManagerCommand)
  client.onDisconnect(error => {
    if (client !== nativeManagerClient || quitting) return
    nativeMcpGateway?.close()
    nativeMcpGateway = null
    mcpGatewayClient = null
    hostOwnership.disconnected()
    traceWindowStartup('named-pipe-disconnected')
    featureQuickResultConsent?.close()
    if (electronHostReady && !reconnectingNativeHost) {
      startNativeReconnect()
    }
    console.warn('[native-manager] Pipe disconnected; retaining current ownership until synchronization.', error?.message ?? '')
  })
  nativeLauncherState = parseNativeLauncherState(await client.connect())
  traceWindowStartup('named-pipe-connected')
  return client
}

function startNativeReconnect(): void {
  if (reconnectingNativeHost || quitting) return
  reconnectingNativeHost = reconnectNativeHost().finally(() => {
    reconnectingNativeHost = null
    if (!quitting && !nativeManagerClient?.isConnected) startNativeReconnect()
  })
}

async function reconnectNativeHost(): Promise<void> {
  while (!quitting) {
    try { if (!Number.isSafeInteger(nativeHostProcessId) || nativeHostProcessId <= 0) break; process.kill(nativeHostProcessId, 0) }
    catch { break }
    try {
      const client = await connectNativeHost()
      await synchronizeNativeOwnership(client)
      await syncNativeWebsiteProjection()
      await syncNativePluginProjection()
      await syncNativeFeatureProjection()
      await syncNativeMcpTools().catch(() => console.warn('[mcp] Tool catalog synchronization unavailable.'))
      if (clipboardSubscriptions.size > 0) {
        const resubscribed = await clipboardSubscriptions.resubscribeAfterReconnect(2)
        if (!resubscribed) console.warn('[clipboard-history] Re-subscribe failed after reconnect; marked degraded.')
      }
      lastDevelopmentProjectionKey = ''
      await syncNativeDevelopmentProjection()
      deliverPendingNativeIntent()
      maybeQuitIdleElectronHost()
      return
    } catch {
      // Retry only the transport. This delay is not a Host ownership timeout.
      await new Promise(resolve => setTimeout(resolve, 100))
    }
  }
  if (!quitting) app.quit()
}

function retireFailedManager(window: BrowserWindow): void {
  if (quitting || window !== managerWindow || window.isDestroyed() || managerClosing) return
  managerRendererReady = false
  traceWindowStartup('manager-renderer-failed')
  cancelPendingNativeIntent('MANAGER_LOAD_FAILED', 'Manager failed to load its renderer.')
  void closeManagerWindow(window).catch(() => console.warn('[native-manager] Renderer cleanup failed.'))
}

function createWindow(): void {
  idleQuitController.cancel()
  if (managerWindow && !managerWindow.isDestroyed()) {
    managerWindow.show()
    managerWindow.focus()
    return
  }

  managerRendererReady = false
  managerRendererReadyNotifiedToNative = false
  managerClosing = null
  const window = new BrowserWindow({
    width: DEFAULT_HOST_WIDTH,
    height: DEFAULT_HOST_HEIGHT,
    minWidth: 520,
    minHeight: 600,
    backgroundColor: '#171717',
    title: 'WebTools',
    icon: brandResourcePath('app.ico'),
    show: false,
    frame: false,
    skipTaskbar: true,
    autoHideMenuBar: true,
    webPreferences: {
      preload: join(__dirname, '../preload/index.js'),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: true,
    },
  })
  managerWindow = window
  traceWindowStartup('manager-window-created')
  const sendMaximizedState = () => {
    if (!window.webContents.isDestroyed()) window.webContents.send(IPC_CHANNELS.managerWindowMaximized, window.isMaximized())
  }
  window.on('maximize', sendMaximizedState)
  window.on('unmaximize', sendMaximizedState)
  if (nativeManaged) window.setOpacity(0)
  window.setMenu(null)
  const detachManagerDialogs = pluginRuntimeSession.registerManagerWindow(window)
  window.once('closed', detachManagerDialogs)
  pluginWindows?.registerManagerWindow(window, () => closeManagerWindow(window))
  window.webContents.setWindowOpenHandler(() => ({ action: 'deny' }))
  window.webContents.on('will-navigate', (event, url) => { if (!allowsManagerNavigation(url)) event.preventDefault() })
  window.webContents.on('will-redirect', (event, url) => { if (!allowsManagerNavigation(url)) event.preventDefault() })
  window.webContents.on('did-start-navigation', (_event, _url, isInPlace, isMainFrame) => {
    if (!isMainFrame || isInPlace) return
    managerRendererReady = false
    managerRendererReadyNotifiedToNative = false
    void webPluginRuntime?.close()
    cancelAIConnectionTests()
    pluginManager?.beginSession()
    pluginCatalog?.beginSession()
    void pluginManager?.restoreSession().catch(error => console.warn('[plugins] Manager session restore failed.', error))
    if (nativeManaged && nativeManagerClient?.isConnected) {
      void nativeManagerClient.request('manager-renderer-not-ready', {}).catch((error) => console.error('[native-manager] renderer-not-ready failed', error))
    }
  })
  window.on('closed', () => {
    if (managerWindow !== window) return
    cancelAIConnectionTests()
    pluginManager?.beginSession()
    pluginCatalog?.beginSession()
    managerWindow = null
    managerRendererReady = false
    managerRendererReadyNotifiedToNative = false
    awaitingInitialNativeManagerIntent = false
    // During asynchronous cleanup a new request may already be waiting
    // for the replacement window. Only unexpected closes cancel it here.
    if (!managerClosing) cancelPendingNativeIntent('MANAGER_CLOSED', 'Manager window closed before acknowledging the current request.')
    if (nativeManagerClient?.isConnected) void nativeManagerClient.request('manager-renderer-not-ready', {}).catch(() => {})
    maybeQuitIdleElectronHost()
  })
  window.on('close', (event) => {
    if (quitting) return
    event.preventDefault()
    void closeManagerWindow(window).catch(() => console.warn('[plugin-window] Manager runtime cleanup failed.'))
  })

  // Capture this at creation. A late ready-to-show after a timeout or an
  // acknowledgement must never reveal a staged window by itself.
  const staged = awaitingInitialNativeManagerIntent || !!pendingNativeIntent
  window.once('ready-to-show', () => {
    if (!staged && !managerClosing && !pendingNativeIntent && !awaitingInitialNativeManagerIntent) {
      window.setOpacity(1)
      window.show()
    }
  })
  const failed = () => retireFailedManager(window)
  window.webContents.once('render-process-gone', failed)
  window.webContents.once('preload-error', failed)

  const initialVisual = currentSettings()
  const initialQuery = { initialTheme: initialVisual.theme, initialPalette: initialVisual.palette ?? 'minimal' }
  if (isDevelopment && process.env.ELECTRON_RENDERER_URL) {
    const url = new URL(process.env.ELECTRON_RENDERER_URL)
    url.searchParams.set('initialTheme', initialQuery.initialTheme)
    url.searchParams.set('initialPalette', initialQuery.initialPalette)
    void window.loadURL(url.toString()).catch(failed)
  } else {
    void window.loadFile(join(__dirname, '../renderer/index.html'), { query: initialQuery }).catch(failed)
  }
}

function closeManagerWindow(window: BrowserWindow): Promise<void> {
  if (window.isDestroyed()) return Promise.resolve()
  if (managerClosing) return managerClosing
  cancelPendingNativeIntent('MANAGER_CLOSED', 'Manager window closed before acknowledging the current request.')
  return managerClosing = (async () => {
    try { await webPluginRuntime?.close() }
    finally { if (!window.isDestroyed()) window.destroy() }
  })().finally(() => { managerClosing = null })
}

function showManager(): void {
  if (managerClosing) {
    const waiting = pendingNativeIntent
    const reopen = () => { if (!quitting && waiting === pendingNativeIntent) showManager() }
    void managerClosing.then(reopen, reopen)
    return
  }
  if (!managerWindow || managerWindow.isDestroyed()) createWindow()
  else {
    if (!pendingNativeIntent && !awaitingInitialNativeManagerIntent) { managerWindow.show(); managerWindow.focus() }
  }
}

function markManagerRendererReady(sender: WebContents): void {
  const window = managerWindow
  if (!window || window.isDestroyed() || window.webContents.isDestroyed() || sender !== window.webContents) return
  managerRendererReady = true
  traceWindowStartup('manager-renderer-mounted')
  // 渲染进程挂载后立即派发权威意图，与 manager-renderer-ready 通知并行，避免一轮多余的 Pipe 往返等待。
  deliverPendingNativeIntent()
  notifyNativeManagerRendererReady()
}

/**
 * 幂等调度首窗呈现后的后台插件水合与 4 项全量投影同步：
 * - 正常打开首窗时等到 target-window-presented 之后的下一轮事件循环再启动；
 * - 纯预热无首窗会话时在 400ms 空闲兜底后启动（timer 已 unref，不阻塞空闲退出）。
 */
function schedulePostStartupBackgroundWork(trigger: 'presented' | 'idle-fallback'): void {
  if (!nativeManaged || quitting || startupBackgroundWorkStarted) return
  if (trigger === 'idle-fallback') {
    if (hasPresentedTarget) { schedulePostStartupBackgroundWork('presented'); return }
    if (startupBackgroundFallbackTimer || activationInFlight > 0) return
    startupBackgroundFallbackTimer = setTimeout(() => {
      startupBackgroundFallbackTimer = null
      if (!quitting && activationInFlight === 0) schedulePostStartupBackgroundWork('presented')
    }, 400)
    startupBackgroundFallbackTimer.unref?.()
    return
  }
  if (startupBackgroundFallbackTimer) {
    clearTimeout(startupBackgroundFallbackTimer)
    startupBackgroundFallbackTimer = null
  }
  startupBackgroundWorkStarted = true
  const timer = setTimeout(() => {
    if (quitting) return
    void syncNativeWebsiteProjection().catch(() => console.warn('[native-websites] Startup projection sync unavailable.'))
    void (async () => {
      await pluginManager?.hydrateInstalledPackages().catch(() => console.warn('[plugins] Background package hydration failed.'))
      if (quitting) return
      await Promise.all([
        syncNativeMcpTools().catch(() => console.warn('[mcp] Tool catalog synchronization unavailable.')),
        syncNativePluginProjection(),
        refreshFeatureRegistry().catch(() => console.warn('[native-features] Startup feature refresh unavailable.')),
      ])
    })()
  }, 0)
  timer.unref?.()
}

const hasSingleInstanceLock = nativeManaged || app.requestSingleInstanceLock()
if (!hasSingleInstanceLock) app.quit()
else if (!nativeManaged) app.on('second-instance', () => showManager())

disposeVersionIpcHandlers = registerManagerInvokeHandlers(ipcMain, context => isCurrentWindowMainFrame(context, managerWindow), {
  [IPC_CHANNELS.getVersion]: () => app.getVersion(),
})

app.whenReady().then(async () => {
  traceWindowStartup('electron-app-ready')
  if (!hasSingleInstanceLock) return
  app.setAppUserModelId('dev.nook.launcher')
  dataStore = new DataStore(join(app.getPath('userData'), 'nook-data.json'))
  secretStore = new SecretStore(join(app.getPath('userData'), 'secrets.json'))
  builtinTranslationLifecycle = new BuiltinTranslationLifecycle(
    new BuiltinPluginStateStore(app.getPath('userData')),
    () => { translationPreview?.invalidate(); translationService?.cancelAll(); void translationWindow?.close() },
  )
  // 并行启动互不依赖的数据加载、内置翻译状态与 Named Pipe 建链，减少冷启动串行阻塞。
  const dataStoreLoad = dataStore.load()
  const translationLifecycleLoad = builtinTranslationLifecycle.initialize()
  const nativeConnectTask = nativeManaged ? connectNativeHost().catch(error => ({ error })) : Promise.resolve(null)
  try {
    await dataStoreLoad
    traceWindowStartup('data-store-loaded')
  } catch (error) {
    dialog.showErrorBox('WebTools 本地数据无法读取', error instanceof Error ? error.message : '请检查本机数据文件和权限。')
    app.quit()
    return
  }
  const recoveryMessage = dataStore.getRecoveryMessage()
  if (recoveryMessage) await dialog.showMessageBox({ type: 'info', title: 'WebTools 本地数据', message: '本机数据已完成升级或恢复。', detail: recoveryMessage, buttons: ['确定'] })

  let resolvePluginCatalogReady: () => void = () => {}
  const pluginCatalogReady = new Promise<void>(resolve => { resolvePluginCatalogReady = resolve })
  const bookmarkService = new BookmarkService(dataStore)
  const websiteService = new WebsiteService(dataStore)
  const websiteMetadata = new WebsiteMetadataService()

  // 在 dataStore 就绪后提前注册首屏渲染所需 IPC，支持“直开 Manager”路径与 Pipe/插件初始化并行预建隐藏窗口。
  disposeCatalogHandlers = registerPluginCatalogIpcHandlers(ipcMain, {
    getCatalog: () => pluginCatalog,
    waitUntilReady: () => pluginCatalog ? Promise.resolve() : pluginCatalogReady,
    onCatalogChanged: syncNativePluginProjection,
    preferFastList: () => nativeManaged && !hasPresentedTarget && (!pendingNativeIntent || pendingNativeIntent.intent.kind === 'open-page'),
    isManagerMainFrame: context => isCurrentWindowMainFrame(context, managerWindow),
    confirmBuiltinStateRecovery: async () => {
      const window = managerWindow
      if (!window || window.isDestroyed()) return false
      const result = await pluginRuntimeSession.withHostDialog(window, () => dialog.showMessageBox(window, {
        type: 'warning',
        title: '恢复内置翻译状态',
        message: 'WebTools 将先备份无法读取的状态文件，再恢复翻译为启用状态。',
        detail: '原文件会保留在内置插件状态目录中。此操作不会修改翻译设置、AI 密钥或第三方插件数据。',
        buttons: ['备份并恢复', '取消'],
        defaultId: 1,
        cancelId: 1,
        noLink: true,
      }))
      return result.response === 0
    },
  })
  registerWindowIpcHandlers(ipcMain, {
    isManagerMainFrame: context => isCurrentWindowMainFrame(context, managerWindow),
    markManagerRendererReady,
    acknowledgeNativeManagerIntent,
    performManagerWindowAction: async action => {
      const window = managerWindow
      if (!window || window.isDestroyed()) return { ok: false, error: { code: 'MANAGER_WINDOW_UNAVAILABLE', message: 'Manager 窗口当前不可用。' } }
      if (action === 'escape') {
        pluginWindows?.handleEscape(window)
        return { ok: true, data: { maximized: !window.isDestroyed() && window.isMaximized() } }
      }
      if (action === 'toggle-detach') {
        return pluginWindows?.toggleManagerDetached(window)
          ? { ok: true, data: { maximized: window.isMaximized(), pinned: window.isAlwaysOnTop() } }
          : { ok: false, error: { code: 'MANAGER_WINDOW_MODE_FAILED', message: 'Manager 窗口模式切换失败。' } }
      }
      if (action === 'toggle-pin') {
        window.setAlwaysOnTop(!window.isAlwaysOnTop())
        return { ok: true, data: { maximized: window.isMaximized(), pinned: window.isAlwaysOnTop() } }
      }
      if (action === 'exit-background') {
        const exited = await pluginWindows?.exitManagerToBackground(window) ?? false
        return exited
          ? { ok: true, data: { maximized: window.isMaximized() } }
          : { ok: false, error: { code: 'MANAGER_BACKGROUND_FAILED', message: 'Manager 暂时无法退出到后台。' } }
      }
      if (action === 'end-run') {
        const ended = await pluginWindows?.endManagerRun(window) ?? false
        return ended
          ? { ok: true, data: { maximized: false } }
          : { ok: false, error: { code: 'MANAGER_CLOSE_FAILED', message: 'Manager 暂时无法结束运行。' } }
      }
      if (action === 'minimize') window.minimize()
      else if (action === 'toggle-maximize') {
        if (window.isMaximized()) window.unmaximize()
        else window.maximize()
      } else window.close()
      return { ok: true, data: { maximized: !window.isDestroyed() && window.isMaximized() } }
    },
  })
  registerWebsiteIpcHandlers(ipcMain, { isManagerMainFrame: context => isCurrentWindowMainFrame(context, managerWindow), websiteService, websiteMetadata, bookmarkService, onWebsitesChanged: syncNativeWebsiteProjection })
  registerSettingsIpcHandlers(ipcMain, {
    dataStore,
    isManagerMainFrame: (context) => isCurrentWindowMainFrame(context, managerWindow),
    cancelTranslations: () => cancelActiveAIRequests(true),
    getSettings: currentSettings,
    updateNativeLauncherSettings: nativeManaged ? updateNativeLauncherSettings : undefined,
    onThemePreferenceChanged: () => pluginTheme?.refresh(),
    getSuperPanelSettings: () => requestSuperPanelSettings('super-panel-settings-get', {}),
    updateSuperPanelSettings: settings => requestSuperPanelSettings('super-panel-settings-update', settings),
  })

  if (nativeManaged && process.env.WEBTOOLS_INITIAL_SURFACE === 'manager') {
    awaitingInitialNativeManagerIntent = true
    createWindow()
  }

  if (nativeManaged) {
    const connectOutcome = await nativeConnectTask
    if (connectOutcome && 'error' in connectOutcome) {
      if (!nativeLauncherState) {
        resolvePluginCatalogReady()
        dialog.showErrorBox('WebTools Native Host 连接失败', connectOutcome.error instanceof Error ? connectOutcome.error.message : '无法连接常驻启动器。')
        app.quit()
        return
      }
      console.warn('[native-manager] Startup transport disconnected; synchronizing again after service initialization.')
    } else if (connectOutcome?.shouldPrepareManagerWindow && !managerWindow) {
      // The click arrived after hover prewarm spawned Electron. Prepare only:
      // open-page and its matching acknowledgement still control presentation.
      awaitingInitialNativeManagerIntent = true
      createWindow()
    }
  }

  pluginTheme = new PluginThemeController(() => currentSettings().theme, nativeTheme, () => currentSettings().palette ?? 'minimal')
  const runtimeDiagnostics = new PluginRuntimeDiagnostics(
    [app.getPath('userData'), process.env.USERPROFILE ?? '', __dirname, dirname(process.execPath)],
    [nativePipeAuthenticationToken ?? '', ...Object.entries(process.env).filter(([name]) => /TOKEN|SECRET|PASSWORD|API_KEY/i.test(name)).map(([, value]) => value ?? '')],
  )
  captureResources = new CaptureResourceRegistry()
  const activeCaptureResources = captureResources
  const regionCaptureRateLimiter = new RegionCaptureRateLimiter()
  const createFeatureRuntime = (getWindow: () => BrowserWindow | null) => new WebPluginRuntime(getWindow, {},
    (authority, owner) => {
      const store = authority?.development ? pluginDevelopment?.capabilityStore(authority) : pluginManager?.store
      const effects = owner && effectsForWindow ? effectsForWindow(() => owner.isDestroyed() ? null : owner) : webCapabilityEffects
      return store && effects ? { store, effects: { ...effects, scheduledTasks: dispatchScheduledTaskOperation } } : null
    },
    authority => authority.development
      ? pluginDevelopment?.resolveNodeRuntimePaths(authority) ?? Promise.reject(new Error('Development session unavailable'))
      : pluginManager ? pluginManager.resolveNodeRuntimePaths(authority) : Promise.reject(new Error('Plugin Manager is unavailable')),
    runtimeDiagnostics, pluginTheme ?? undefined, (window, input) => pluginWindows?.handleInput(window, input) ?? false,
    (window, point) => pluginWindows?.handlePluginMouseDown(window, point), traceWindowStartup,
    (window, action) => pluginWindows?.applySearchUi(window, action),
    (window, id, request) => pluginWindows ? pluginWindows.dispatchPluginWindow(window, id, request) : Promise.reject(new Error('Window manager unavailable')),
    { subscribe: subscribeClipboardHistory, unsubscribe: unsubscribeClipboardHistory }, bindWindowStartupTrace, activeCaptureResources, regionCaptureRateLimiter)
  executeScheduledPluginTask = async payload => {
    if (!payload || typeof payload !== 'object' || Array.isArray(payload)) throw new Error('Invalid scheduled execution')
    const task = payload as Record<string, unknown>
    if (!['pluginId', 'featureId', 'code', 'executionId'].every(k => typeof task[k] === 'string' && (task[k] as string).length > 0 && (task[k] as string).length <= 128)
      || !Number.isSafeInteger(task.scheduledAtMs)) throw new Error('Invalid scheduled execution')
    const manager = pluginManager
    if (!manager) throw new Error('Plugin manager unavailable')
    // Resolve the installed package and current grants on every tick. Cached task
    // records do not authorize a disabled, removed or updated plugin.
    await scheduledTaskExecution.execute(`${task.pluginId}\0${task.code}`,
      dispatch => manager.authorizeWebFeature({ pluginId: task.pluginId as string, featureId: task.featureId as string }, null, dispatch), async (authority, signal) => {
      let window: BrowserWindow | undefined
      let runtime: WebPluginRuntime | undefined
      const abort = () => { authority.revoke(); void runtime?.close().catch(() => {}) }
      signal.addEventListener('abort', abort, { once: true })
      try {
        if (signal.aborted) throw new Error('Scheduled execution cancelled before dispatch')
        if (!authority.isCurrent('plugin.tasks')) throw Object.assign(new Error('Scheduled task permission revoked'), { code: 'PERMISSION_DENIED' })
        const event = { code: task.code as string, executionId: task.executionId as string, scheduledAtMs: task.scheduledAtMs as number }
        const feature = authority.snapshot.manifest.features.find(f => f.id === authority.featureId)!
        if (feature.entry.kind === 'node-command') {
          const result = await pluginCommands!.execute(authority, undefined, { task: event, signal })
          if (result.status !== 'completed') throw new Error('Scheduled command cancelled')
        } else {
          // Separate execution-owned surface: never reuse or replace a visible
          // plugin window; never emit launcher enter/show lifecycle events.
          window = new BrowserWindow({ show: false, skipTaskbar: true, focusable: false, width: 640, height: 480,
            webPreferences: { sandbox: true, contextIsolation: true, nodeIntegration: false, backgroundThrottling: false } })
          runtime = createFeatureRuntime(() => window && !window.isDestroyed() ? window : null)
          await runtime.openAuthority(authority)
          if (signal.aborted) throw new Error('Scheduled execution cancelled during load')
          await runtime.runScheduledTask(event)
        }
      } finally {
        signal.removeEventListener('abort', abort)
        try { await runtime?.close() } finally { if (window && !window.isDestroyed()) window.destroy(); authority.revoke() }
      }
    })
  }
  webPluginRuntime = createFeatureRuntime(() => managerWindow)
  pluginWindows = new PluginWindowManager({ createRuntime: createFeatureRuntime, theme: pluginTheme,
    defaultIcon: brandResourcePath('app.ico'), chromePreload: join(__dirname, '../preload/plugin-window-chrome.js'), onSurfacesChanged: maybeQuitIdleElectronHost,
    warmPoolTtlMs: Math.min(20_000, idleGraceMs),
    hasPendingHostDialogs: window => pluginRuntimeSession.hasPendingHostDialogs(window), returnToLauncher: returnToNativeLauncher, focusLauncher: refocusNativeLauncher,
    prepareLauncherFocus: prepareNativeLauncherFocus,
    presentWindow: presentPluginWindow, startupStage: traceWindowStartup,
    captureStartupContext: () => {
      const context = currentWindowRequest()
      return action => context ? withWindowRequest(context, action) : action()
    },
    loadChrome: window => {
      const currentTheme = pluginTheme?.current
      const themeQuery = currentTheme ? { initialTheme: currentTheme.scheme, initialPalette: currentTheme.palette } : undefined
      return loadWindowShell(window, () => isDevelopment && process.env.ELECTRON_RENDERER_URL
        ? window.loadURL(`${process.env.ELECTRON_RENDERER_URL}/plugin-window.html${themeQuery ? `?${new URLSearchParams(themeQuery).toString()}` : ''}`).then(() => undefined)
        : window.loadFile(join(__dirname, '../renderer/plugin-window.html'), themeQuery ? { query: themeQuery } : undefined).then(() => undefined))
    },
    loadMenuOverlay: view => isDevelopment && process.env.ELECTRON_RENDERER_URL
      ? view.webContents.loadURL(`${process.env.ELECTRON_RENDERER_URL}/plugin-window-menu.html`).then(() => undefined)
      : view.webContents.loadFile(join(__dirname, '../renderer/plugin-window-menu.html')).then(() => undefined),
    openPluginManager: openPluginManagerSection })
  ipcMain.handle(PLUGIN_WINDOW_CHROME_CHANNELS.getState, event => {
    const owner = pluginWindows?.chromeOwnerFor(event.sender, event.senderFrame)
    if (!owner) return null
    return pluginWindows?.getChromeState(owner) ?? null
  })
  ipcMain.handle(PLUGIN_WINDOW_CHROME_CHANNELS.action, async (event, action: unknown) => {
    const owner = pluginWindows?.chromeOwnerFor(event.sender, event.senderFrame)
    if (!owner) return false
    return pluginWindows?.performChromeAction(owner, action) ?? false
  })
  ipcMain.handle(PLUGIN_WINDOW_CHROME_CHANNELS.input, (event, value: unknown) => {
    const owner = pluginWindows?.chromeOwnerFor(event.sender, event.senderFrame)
    if (!owner) return false
    return pluginWindows?.searchInputChanged(owner, value) ?? false
  })
  ipcMain.handle(PLUGIN_WINDOW_CHROME_CHANNELS.selectResult, (event, id: unknown) => {
    const owner = pluginWindows?.chromeOwnerFor(event.sender, event.senderFrame)
    if (!owner) return false
    return pluginWindows?.selectSearchResult(owner, id) ?? false
  })
  pluginRuntimeSession.onHostDialogsClosed = window => pluginWindows?.hostDialogsClosed(window)
  pluginCommands = new NodeCommandExecutionAdapter({
    fork: (file, options) => utilityProcess.fork(file, [], options),
    resolve: authority => authority.development
      ? pluginDevelopment?.resolveNodeRuntimePaths(authority, true) ?? Promise.reject(new Error('Development session unavailable'))
      : pluginManager?.resolveNodeRuntimePaths(authority, true) ?? Promise.reject(new Error('Plugin manager unavailable')),
    capabilities: authority => {
      const store = authority.development ? pluginDevelopment?.capabilityStore(authority) : pluginManager?.store
      if (!store || !commandCapabilityEffects) throw new Error('Command Host capabilities unavailable.')
      return { store, effects: { ...commandCapabilityEffects, scheduledTasks: dispatchScheduledTaskOperation } }
    }, diagnostics: runtimeDiagnostics, captureResources: activeCaptureResources, regionCaptureRateLimiter, onOwnershipChanged: maybeQuitIdleElectronHost,
    onCleanupFailed: () => { console.error('[plugins] Command cleanup failed; exiting this Electron Host.'); app.quit() },
  })
  featureActivation = new FeatureActivationService(async (ref, dispatch) => {
    const manager = pluginManager
    if (!manager) throw new NativeManagerRequestError('FEATURE_UNAVAILABLE', 'Plugin manager unavailable')
    const pooled = pluginWindows?.warmPoolCandidate(ref)
    if (!pooled) return manager.authorizeWebFeature(ref, null, dispatch)
    let fellBack = false
    const ticket = await manager.authorizeWebFeature(ref, null, async (authority, isSourceCurrent) => {
      // 授权队列等待 .wtplugin SHA-256 期间若暖池恰好被 TTL 回收、驱逐或版本变更，禁止拿着跳过 materialize 的 authority 进入冷重建。
      if (pluginWindows?.warmPoolCandidate(ref)?.packageHash !== authority.snapshot.packageHash) {
        fellBack = true
        authority.revoke()
        return
      }
      await dispatch(authority, isSourceCurrent)
    }, { reuseVerifiedRuntime: true })
    if (fellBack) {
      await ticket.completion.catch(() => undefined)
      return manager.authorizeWebFeature(ref, null, dispatch)
    }
    return {
      completion: ticket.completion.then(async () => {
        if (fellBack) {
          const fallbackTicket = await manager.authorizeWebFeature(ref, null, dispatch)
          await fallbackTicket.completion
        }
      }),
    }
  }, new FeaturePresentationRouter(pluginWindows, pluginCommands), delta => { activationInFlight += delta; maybeQuitIdleElectronHost() })
  webPluginRuntime.subscribe(status => {
    if (pluginRuntimeAcceptanceRequested) console.log(`[plugin-runtime-acceptance] state=${status.state} generation=${status.generation} feature=${status.featureId ?? ''}`)
    const window = managerWindow
    if (window && !window.isDestroyed() && !window.webContents.isDestroyed()) {
      window.webContents.send(IPC_CHANNELS.webRuntimeState, status)
    }
  })
  disposeWebRuntimeIpcHandlers = registerManagerEventHandlers(ipcMain, context => isCurrentWindowMainFrame(context, managerWindow), {
    [IPC_CHANNELS.webRuntimeSetBounds]: (_event, value: unknown) => {
    if (!value || typeof value !== 'object') return
    const bounds = value as Record<string, unknown>
    if (![bounds.x, bounds.y, bounds.width, bounds.height].every(item => typeof item === 'number' && Number.isFinite(item))) return
    const rect = { x: bounds.x as number, y: bounds.y as number, width: bounds.width as number, height: bounds.height as number }
    if (rect.x < 0 || rect.y < 0 || rect.x > 4000 || rect.y > 4000 || rect.width < 1 || rect.height < 1 || rect.width > 8000 || rect.height > 8000) return
    webPluginRuntime?.setBounds(rect)
    },
    [IPC_CHANNELS.webRuntimeClose]: (_event, generation: unknown) => {
    if (typeof generation !== 'number' || !Number.isSafeInteger(generation)
      || webPluginRuntime?.status.generation !== generation) return
    void webPluginRuntime?.close()
    },
  })

  const aiCredentials = new AIProviderCredentialStore(secretStore)
  const sharedAIService = new SharedAIService({
    dataStore,
    credentials: aiCredentials,
    openAICompatibleAdapter: new OpenAICompatibleAdapter(),
    anthropicAdapter: new AnthropicMessagesAdapter(),
  })
  await translationLifecycleLoad
  translation2Settings = new Translation2SettingsService(dataStore)
  const translation2ImportedServices = new Translation2ImportedServiceManager({
    settings: translation2Settings,
    secrets: secretStore,
    executor: new Translation2ImportedApiExecutor(),
  })
  translationService = new TranslationService({
    dataStore,
    sharedAI: sharedAIService,
    aiCredentials,
    myMemoryAdapter: new MyMemoryAdapter(),
    qwenMtAdapter: new QwenMtAdapter(),
    importedServices: translation2ImportedServices,
    translationAdmission: {
      captureGeneration: () => builtinTranslationLifecycle?.isEnabled() ? builtinTranslationLifecycle.generation : null,
      isGenerationCurrent: generation => builtinTranslationLifecycle?.isGenerationCurrent(generation) ?? false,
    },
  })
  translationWindow = new BuiltinTranslationWindow({
    createWindow: () => {
      const window = new BrowserWindow({
        width: 1040,
        height: 720,
        minWidth: 720,
        minHeight: 520,
        backgroundColor: '#10151c',
        title: 'WebTools 翻译',
        icon: brandResourcePath('app.ico'),
        show: false,
        frame: false,
        autoHideMenuBar: true,
        webPreferences: {
          preload: join(__dirname, '../preload/translation.js'),
          contextIsolation: true,
          nodeIntegration: false,
          sandbox: true,
        },
      })
      traceWindowStartup('browser-window-created')
      const trace = bindWindowStartupTrace()
      window.on('closed', () => trace('translation-window-closed'))
      window.webContents.setWindowOpenHandler(() => ({ action: 'deny' }))
      window.setMenu(null)
      pluginWindows?.registerTranslationWindow(window, closeTranslationSurface)
      bindTranslationEscape(window.webContents)
      window.on('close', event => { event.preventDefault(); closeTranslationSurface() })
      window.webContents.on('will-navigate', (event, url) => { if (!allowsTranslationNavigation(url)) event.preventDefault() })
      window.webContents.on('will-redirect', (event, url) => { if (!allowsTranslationNavigation(url)) event.preventDefault() })
      return window
    },
    loadWindow: async handle => {
      const window = handle as BrowserWindow
      await loadWindowShell(window, () => isDevelopment && process.env.ELECTRON_RENDERER_URL
        ? window.loadURL(`${process.env.ELECTRON_RENDERER_URL}/translation.html`)
        : window.loadFile(join(__dirname, '../renderer/translation.html')))
      await window.webContents.executeJavaScript(`new Promise(resolve => {
        if (document.documentElement.dataset.translationReady === 'true') { resolve(); return }
        document.addEventListener('webtools-translation-ready', () => resolve(), { once: true })
      })`)
      traceWindowStartup('translation-page-usable')
    },
    presentWindow: window => presentPluginWindow(window as BrowserWindow),
    isEnabled: () => builtinTranslationLifecycle?.isEnabled() ?? false,
    onFocused: () => pluginWindows?.activateBackgroundWindow(),
    onSurfacesChanged: active => {
      if (!active) {
        translationService?.cancelAll()
        void translationWebsiteHost?.closeAll()
      }
      maybeQuitIdleElectronHost()
    },
  })
  const websiteSessions = new Map<Translation2WebsiteProviderId, Electron.Session>()
  const websiteSession = (id: Translation2WebsiteProviderId) => {
    const existing = websiteSessions.get(id)
    if (existing) return existing
    const value = session.fromPartition(`webtools-translation-${id}`)
    value.setPermissionRequestHandler((_contents, _permission, callback) => callback(false))
    value.setPermissionCheckHandler(() => false)
    value.on('will-download', (_event, item) => item.cancel())
    websiteSessions.set(id, value)
    return value
  }
  translationWebsiteHost = new Translation2WebsiteHost({
    getWindow: () => {
      const surface = translationWindow?.getSurface() as BrowserWindow | null
      return surface ? { contentView: {
        addChildView: view => surface.contentView.addChildView(view as WebContentsView),
        removeChildView: view => surface.contentView.removeChildView(view as WebContentsView),
      } } : null
    },
    createView: providerId => {
      const view = new WebContentsView({ webPreferences: {
        session: websiteSession(providerId),
        sandbox: true,
        contextIsolation: true,
        nodeIntegration: false,
        webSecurity: true,
        webviewTag: false,
        allowRunningInsecureContent: false,
        devTools: false,
      } })
      view.webContents.setWebRTCIPHandlingPolicy('disable_non_proxied_udp')
      bindTranslationEscape(view.webContents)
      view.webContents.setWindowOpenHandler(() => ({ action: 'deny' }))
      view.webContents.on('will-navigate', (event, url) => { if (!isAllowedTranslationWebsiteUrl(providerId, url)) event.preventDefault() })
      view.webContents.on('will-redirect', (event, url) => { if (!isAllowedTranslationWebsiteUrl(providerId, url)) event.preventDefault() })
      return view
    },
    clearSession: async id => {
      const value = websiteSessions.get(id)
      if (!value) return
      await value.clearStorageData()
      await value.closeAllConnections()
    },
    onStateChanged: state => {
      const surface = translationWindow?.getSurface() as BrowserWindow | null
      if (surface && !surface.webContents.isDestroyed()) surface.webContents.send(TRANSLATION2_IPC_CHANNELS.websiteState, state)
    },
  })
  disposeTranslation2Handlers = registerTranslation2Handlers(ipcMain, {
    isTranslationMainFrame: context => translationWindow?.ownsMainFrame(context) ?? false,
    window: {
      snapshot: () => translationWindow!.snapshot(),
      isPinned: () => translationWindow!.isPinned(),
      setPinned: pinned => translationWindow!.setPinned(pinned),
      minimize: () => translationWindow!.minimize(),
      close: async () => { closeTranslationSurface() },
    },
    settings: translation2Settings,
    translation: translationService,
    importedServices: translation2ImportedServices,
    websites: translationWebsiteHost,
    aiConfiguration: new Translation2AIConfiguration({ store: dataStore, credentials: aiCredentials, sharedAI: sharedAIService }),
    sharedAI: sharedAIService,
    languageDefaults: () => {
      const value = dataStore.snapshot().settings.translation
      return { sourceLanguage: value.sourceLanguage, targetLanguage: value.targetLanguage }
    },
    theme: () => currentSettings().theme,
    palette: () => currentSettings().palette ?? 'minimal',
  })
  translationPreview = new BuiltinTranslationPreview({
    service: translationService,
    settings: () => { const settings = dataStore.snapshot().settings; return { translation: settings.translation, translation2: translation2Settings!.get(), sharedAI: settings.sharedAI } },
    enabled: async () => { const status = await requestSuperPanelSettings('super-panel-settings-get', {}); return status.settings.enabled && status.settings.autoTranslationPreview },
  })
  const runtimeAcceptanceHostOverrides = pluginRuntimeAcceptanceOptions
    ? createPluginRuntimeAcceptanceHostOverrides(pluginRuntimeAcceptanceOptions) : undefined
  const pluginHost = createElectronPluginHost({ userData: app.getPath('userData'), hostVersion: app.getVersion(), sharedAI: sharedAIService, dataStore, nativeHostExecutable, getWindow: () => managerWindow,
    getFeatureShortcut: (pluginId, featureId) => currentSettings().pluginFeatureShortcuts.find(item => item.pluginId === pluginId && item.featureId === featureId)?.shortcut ?? null,
    pasteText: async (text, mode) => {
      if (!nativeManagerClient?.isConnected) throw new Error('Native focus handoff unavailable')
      const hidPluginWindow = pluginWindows?.hideFocusedWindowForPaste() ?? false
      if (nativeManagerClient.supportsPasteV1) {
        const result = await nativeManagerClient.request<{ pasted: boolean }>('plugin-paste-v1', {
          kind: 'text',
          text,
          ...(mode === 'fire-and-forget' ? { fireAndForget: true } : {}),
        }, 5000)
        if (!result.pasted) throw new Error('Original application unavailable')
        return
      }
      // 旧宿主回退路径：沿用 @deprecated plugin-paste-text-v1
      if (!await prepareNativeLauncherFocus()) throw new Error('Native focus handoff unavailable')
      if (hidPluginWindow) await new Promise(resolve => setTimeout(resolve, 25))
      const result = await nativeManagerClient.request<{ pasted: boolean }>('plugin-paste-text-v1', { text }, 5000)
      if (!result.pasted) throw new Error('Original application unavailable')
    },
    pasteFiles: async (paths, mode) => {
      if (!nativeManagerClient?.isConnected) throw new Error('Native focus handoff unavailable')
      if (nativeManagerClient.supportsPasteV1) {
        pluginWindows?.hideFocusedWindowForPaste()
        const result = await nativeManagerClient.request<{ pasted: boolean }>('plugin-paste-v1', {
          kind: 'files',
          paths,
          ...(mode === 'fire-and-forget' ? { fireAndForget: true } : {}),
        }, 5000)
        if (!result.pasted) throw new Error('Original application unavailable')
        return
      }
      // 未协商 plugin-paste-v1 时交由调用方回退到 writeFiles + pasteClipboard
      throw Object.assign(new Error('Unified paste unavailable'), { code: 'NOT_AVAILABLE' })
    },
    pasteClipboard: async mode => {
      if (!nativeManagerClient?.isConnected) throw new Error('Native focus handoff unavailable')
      const hidPluginWindow = pluginWindows?.hideFocusedWindowForPaste() ?? false
      if (nativeManagerClient.supportsPasteV1) {
        const result = await nativeManagerClient.request<{ pasted: boolean }>('plugin-paste-v1', {
          kind: 'clipboard',
          ...(mode === 'fire-and-forget' ? { fireAndForget: true } : {}),
        }, 5000)
        if (!result.pasted) throw new Error('Original application unavailable')
        return
      }
      // 旧宿主回退路径：沿用 @deprecated plugin-paste-clipboard-v1
      if (!await prepareNativeLauncherFocus()) throw new Error('Native focus handoff unavailable')
      if (hidPluginWindow) await new Promise(resolve => setTimeout(resolve, 40))
      const result = await nativeManagerClient.request<{ pasted: boolean }>('plugin-paste-clipboard-v1', {}, 5000)
      if (!result.pasted) throw new Error('Original application unavailable')
    },
    keyboardTap: async (key, modifiers) => {
      if (!nativeManagerClient?.supportsInputSimV1) {
        throw Object.assign(new Error('Native input simulation unavailable'), { code: 'NOT_AVAILABLE' })
      }
      await nativeManagerClient.request('plugin-input-keyboard-tap-v1', {
        key,
        ...(modifiers ? { modifiers } : {}),
      }, 5000)
    },
    typeText: async text => {
      if (!nativeManagerClient?.supportsInputSimV1) {
        throw Object.assign(new Error('Native input simulation unavailable'), { code: 'NOT_AVAILABLE' })
      }
      await nativeManagerClient.request('plugin-input-type-text-v1', { text }, 10_000)
    },
    mouseMove: async (x, y) => {
      if (!nativeManagerClient?.supportsInputSimV1) {
        throw Object.assign(new Error('Native input simulation unavailable'), { code: 'NOT_AVAILABLE' })
      }
      await nativeManagerClient.request('plugin-input-mouse-move-v1', { x, y }, 5000)
    },
    mouseClick: async (button, double) => {
      if (!nativeManagerClient?.supportsInputSimV1) {
        throw Object.assign(new Error('Native input simulation unavailable'), { code: 'NOT_AVAILABLE' })
      }
      await nativeManagerClient.request('plugin-input-mouse-click-v1', {
        ...(button !== undefined ? { button } : {}),
        ...(double !== undefined ? { double } : {}),
      }, 5000)
    },
    getCursorPoint: async () => {
      if (!nativeManagerClient?.supportsInputSimV1) {
        throw Object.assign(new Error('Native input simulation unavailable'), { code: 'NOT_AVAILABLE' })
      }
      return await nativeManagerClient.request<CursorPoint>('plugin-input-cursor-point-v1', {}, 5000)
    },
    getPixelColor: async (x, y) => {
      if (!nativeManagerClient?.supportsScreenPixelV1) {
        throw Object.assign(new Error('Native screen pixel color unavailable'), { code: 'NOT_AVAILABLE' })
      }
      return await nativeManagerClient.request<PixelColorInfo>('plugin-screen-pixel-color-v1', { x, y }, 5000)
    },
    getHostInfo: () => ({
      appName: 'WebTools',
      appVersion: app.getVersion(),
      protocolMajor: 1,
      platform: process.platform,
      arch: process.arch,
      supportedCapabilities: [...V3_CAPABILITIES],
      isDarkColors: pluginTheme ? pluginTheme.current.scheme === 'dark' : nativeTheme.shouldUseDarkColors,
    }),
    hideWindow: async target => {
      if (target && !target.isDestroyed()) target.hide()
    },
    returnToLauncher: async target => {
      // 走 PluginWindowManager 受管退出路径，不直接绕过管理器调用 target.hide()
      if (pluginWindows) {
        await pluginWindows.returnWindowToLauncher(target)
        return
      }
      await returnToNativeLauncher()
    },
    redirectFeature: createFeatureRedirectHandler({
      resolveFeature: ref => featureRegistry?.resolve(ref) ?? null,
      isTranslationEnabled: () => builtinTranslationLifecycle?.isEnabled() ?? false,
      isTranslationWindowReady: () => Boolean(translationWindow),
      openTranslation: (requestId, text) => openTranslation2Window(requestId, text, 'plugin-redirect'),
      activateFeature: request => {
        if (!featureActivation) throw Object.assign(new Error('Feature activation unavailable'), { code: 'NOT_AVAILABLE' })
        return featureActivation.activate(request)
      },
    }),
    readClipboardFiles: async () => {
      if (!nativeManagerClient?.supportsClipboardFilesV1) {
        throw Object.assign(new Error('Native clipboard files pipe unavailable'), { code: 'NOT_AVAILABLE' })
      }
      const result = await nativeManagerClient.request<{ paths: string[] }>('plugin-clipboard-files-read-v1', {}, 5000)
      return Array.isArray(result.paths) ? result.paths : []
    },
    writeClipboardFiles: async paths => {
      if (!nativeManagerClient?.supportsClipboardFilesV1) {
        throw Object.assign(new Error('Native clipboard files pipe unavailable'), { code: 'NOT_AVAILABLE' })
      }
      const result = await nativeManagerClient.request<{ written: boolean }>('plugin-clipboard-files-write-v1', { paths }, 5000)
      if (!result.written) throw Object.assign(new Error('Clipboard write failed'), { code: 'CLIPBOARD_ERROR' })
    },
    queryClipboardHistory: async query => {
      if (!nativeManagerClient?.supportsClipboardHistoryV1) {
        throw Object.assign(new Error('Native clipboard history service unavailable'), { code: 'NOT_AVAILABLE' })
      }
      return await nativeManagerClient.request<ClipboardHistoryPage>('plugin-clipboard-history-v1', {
        ...(query.limit !== undefined ? { limit: query.limit } : {}),
        ...(query.sinceSeq !== undefined ? { sinceSeq: query.sinceSeq } : {}),
        ...(query.types ? { types: query.types } : {}),
      }, 5000)
    },
    readClipboardHistoryImage: async (seq, thumbnail) => {
      if (!nativeManagerClient?.supportsClipboardHistoryV1) {
        throw Object.assign(new Error('Native clipboard history service unavailable'), { code: 'NOT_AVAILABLE' })
      }
      const meta = await nativeManagerClient.request<{ fileName: string | null; thumbFileName?: string | null; imagesDir?: string | null }>('plugin-clipboard-history-image-file-v1', { seq }, 5000)
      const userDataDir = app.getPath('userData')
      // 缩略图请求优先零解码直读 Rust 宿主预生成的 280px `.thumb.png`（严格走同一 5 重文件安全校验）
      if (thumbnail && typeof meta.thumbFileName === 'string' && meta.thumbFileName) {
        const thumbBytes = await readSafeClipboardHistoryImageBytes(
          { fileName: meta.thumbFileName, imagesDir: meta.imagesDir },
          userDataDir,
        )
        if (thumbBytes) {
          const thumbDataUrl = `data:image/png;base64,${thumbBytes.toString('base64')}`
          if (thumbDataUrl.length <= 14_500_000) return thumbDataUrl
        }
      }
      // 严守纯数字 PNG 文件名、lstat 非符号链接、realpath 目录归属、12MB 体积上限与 PNG 8 字节魔数校验
      const bytes = await readSafeClipboardHistoryImageBytes(meta, userDataDir)
      if (!bytes) return null
      if (thumbnail) {
        const image = nativeImage.createFromBuffer(bytes)
        if (image.isEmpty()) return null
        const { width, height } = image.getSize()
        const maxSide = 280
        const resized = width > maxSide || height > maxSide
          ? (width >= height ? image.resize({ width: maxSide }) : image.resize({ height: maxSide }))
          : image
        return resized.toDataURL()
      }
      const dataUrl = `data:image/png;base64,${bytes.toString('base64')}`
      if (dataUrl.length > 14_500_000) throw Object.assign(new Error('Clipboard history image exceeds bridge limit'), { code: 'LIMIT_EXCEEDED' })
      return dataUrl
    },
    deleteRuntimeData: async pluginId => { await webPluginRuntime?.clearPluginData(pluginId); await clearPluginBrowserData(pluginId) },
    clearTemporaryWindowTarget: pluginId => pluginWindows?.clearInstalledTemporaryTarget(pluginId),
    closeFeatureWindows: async pluginId => { await Promise.all([pluginWindows?.closePlugin(pluginId), pluginCommands?.cancelPlugin(pluginId), activeCaptureResources.releaseForPlugin(pluginId)]) } }, runtimeAcceptanceHostOverrides)
  webCapabilityEffects = pluginHost.webEffects
  effectsForWindow = pluginHost.webEffectsForWindow
  commandCapabilityEffects = pluginHost.commandEffects
  featureQuickResultConsent = new FeatureQuickResultConsent({
    provider: async () => {
      const info = await sharedAIService.getDefaultProviderInfo()
      return { identity: JSON.stringify([info.providerId, info.model, dataStore.snapshot().settings.sharedAI]), label: info.providerName }
    },
    send: async value => {
      if (!nativeManagerClient?.supportsQuickResult) throw new Error('Native confirmation is unavailable.')
      await nativeManagerClient.request('feature-ai-confirm-v1', value, 5000)
    },
  })
  pluginDevelopment = new PluginDevelopment({ runtime: {
    clearWindowTarget: sessionId => pluginWindows?.clearDevelopmentTemporaryTarget(sessionId),
    activate: async (authority, invocation) => { await featureActivation!.activateAuthorized(authority, invocation?.surface ?? 'manager',
      invocation?.context ? { ...invocation.context, ageMs: 0 } : undefined) },
    beginReload: sessionId => {
      const reload = pluginWindows!.beginDevelopmentReload(sessionId)
      return { get featureIds() { return reload.featureIds },
        ready: Promise.all([reload.ready, pluginCommands!.cancelDevelopmentSession(sessionId)]).then(() => undefined),
        finish: () => reload.finish() }
    },
    closeSession: async sessionId => { await Promise.all([pluginWindows!.closeDevelopmentSession(sessionId), pluginCommands!.cancelDevelopmentSession(sessionId)]) },
  }, diagnostics: runtimeDiagnostics,
    userData: app.getPath('userData'), hostVersion: app.getVersion(),
    confirmProject: async (projectName, pkg, signal) => {
      if (runtimeAcceptanceHostOverrides) return !signal.aborted && runtimeAcceptanceHostOverrides.confirmDevelopmentProject(pkg)
      const window = managerWindow
      if (!window || window.isDestroyed()) return false
      const result = await pluginRuntimeSession.withHostDialog(window, () => dialog.showMessageBox(window, {
        type: 'warning', title: '授权开发项目',
        message: pkg.manifest.runtime.kind === 'node'
          ? '连接此 Node 开发插件？它将以当前 Windows 用户身份执行本地代码。'
          : '连接此 Web 开发插件？成功构建后将自动重载它的 Feature。',
        detail: `项目：${projectName}\n插件：${pkg.manifest.name} (${pkg.manifest.id})\n宿主能力：${pkg.manifest.requestedCapabilities.join(', ') || '无'}\n\n仅连接你信任的项目。开发数据与已安装插件隔离；关闭开发者模式将断开连接。`,
        buttons: ['取消', '授权并连接'], defaultId: 0, cancelId: 0, noLink: true, signal,
      }))
      return result.response === 1 && managerWindow === window && !window.isDestroyed()
    },
  })
  const publishDevelopment = () => {
    const window = managerWindow
    if (window && !window.isDestroyed() && !window.webContents.isDestroyed()) window.webContents.send(IPC_CHANNELS.pluginDevelopmentChanged, pluginDevelopment?.status)
    void syncNativeDevelopmentProjection().catch(() => console.warn('[quick-result] Development source invalidation failed.'))
  }
  const removeDevelopmentObserver = pluginDevelopment.subscribe(publishDevelopment)
  const removeDiagnosticObserver = runtimeDiagnostics.subscribe(publishDevelopment)
  disposePluginDevelopmentSubscriptions = () => { removeDevelopmentObserver(); removeDiagnosticObserver() }
  disposePluginDevelopmentHandlers = registerPluginDevelopmentHandlers(ipcMain, {
    development: pluginDevelopment, diagnostics: runtimeDiagnostics,
    isManagerMainFrame: context => isCurrentWindowMainFrame(context, managerWindow),
    chooseProject: async () => {
      if (runtimeAcceptanceHostOverrides) return runtimeAcceptanceHostOverrides.chooseDevelopmentProject()
      const window = managerWindow
      if (!window || window.isDestroyed()) return null
      const result = await pluginRuntimeSession.withHostDialog(window, () => dialog.showOpenDialog(window, { title: '连接正在运行 pnpm dev 的插件项目', properties: ['openDirectory'] }))
      if (managerWindow !== window || window.isDestroyed() || result.canceled) return null
      return result.filePaths[0] ?? null
    },
  })
  traceWindowStartup('plugin-manager-init-start')
  try { await pluginHost.manager.initialize({ deferPackageValidation: true }); pluginManager = pluginHost.manager }
  catch { pluginHost.manager.close() } // Fail closed without preventing existing Manager pages from opening.
  traceWindowStartup('plugin-manager-init-done')
  const mcpAgents = new McpAgentConfig()
  featureRegistry = new FeatureRegistry({
    listDeclarativeFeatures: () => pluginManager?.listFeatureCandidates() ?? Promise.resolve([]),
    listRuntimeFeatures: () => pluginManager?.listRuntimeFeatureCandidates() ?? Promise.resolve([]),
    isTranslationEnabled: () => builtinTranslationLifecycle?.isEnabled() ?? false,
  })
  if (pluginManager) {
    disposeFeatureManagerSubscription = pluginManager.subscribeFeatureAuthorityChanged(pluginId => {
      if (pluginId) void pluginManager?.list().then(rows => {
        const plugin = rows.find(p => p.id === pluginId)
        if (!plugin?.enabled || !plugin.granted.includes('plugin.tasks'))
          void nativeManagerClient?.request('plugin-tasks-suspend', { pluginId }, 5000).catch(() => {})
      })
      if (pluginId && !quitting) void nativeManagerClient?.clearAcceptedQuickResultForSource(pluginId).catch(() => console.warn('[quick-result] Source clear was not acknowledged.'))
      void refreshFeatureRegistry()
      void featureInvocationService?.revalidateDisplayedResult().catch(() => {})
    })
  }
  if (builtinTranslationLifecycle) {
    disposeBuiltinFeatureSubscription = builtinTranslationLifecycle.subscribeFeatureStateChanged(() => {
      translationPreview?.invalidate()
      void featureInvocationService?.revalidateDisplayedResult().catch(() => {})
      void refreshFeatureRegistry()
    })
  }
  pluginCatalog = new PluginCatalog(app.getVersion(), () => pluginManager, builtinTranslationLifecycle, undefined, async ref => {
    if (!featureActivation) throw new Error('Feature activation unavailable')
    await featureActivation.activate({ ref, surface: 'manager' })
  }, async () => { await translationWindow!.open(null) })
  resolvePluginCatalogReady()
  if (managerWindow && !managerWindow.isDestroyed()) {
    const prebuiltWindow = managerWindow
    pluginWindows?.registerManagerWindow(prebuiltWindow, () => closeManagerWindow(prebuiltWindow))
  }
  featureInvocationService = new FeatureInvocationService({
    isConnected: () => nativeManagerClient?.isConnected === true,
    isTranslationEnabled: () => builtinTranslationLifecycle?.isEnabled() ?? false,
    authorizeDeclarative: (ref, dispatch) => {
      const manager = pluginManager
      if (!manager) {
        const error = new NativeManagerRequestError('FEATURE_UNAVAILABLE', 'The Plugin manager is unavailable.')
        return Promise.reject(error)
      }
      return manager.authorizeAndDispatchFeature(ref, manager.session, dispatch)
    },
    openDeclarative: (requestId, feature: DeclarativeCompatibilityFeature) => beginNativeFeaturePageIntent(requestId, feature.ref),
    openTranslation: (requestId, text) => openTranslation2Window(requestId, text ?? null),
    translatePreview: (requestId, text, signal) => translationPreview!.run(requestId, text, signal),
    isWebFeature: ref => pluginDevelopment?.ownsPlugin(ref.pluginId) || (pluginManager?.isWebPackage(ref.pluginId) ?? false),
    activateWebFeature: async (ref, context, surface = 'launcher', quickResult, activeWindow) => {
      if (!featureActivation) throw new Error('Feature activation unavailable')
      if (quickResult?.resultTarget && pluginDevelopment?.ownsPlugin(ref.pluginId)) {
        let outcome: FeatureActivationOutcome | undefined
        const ticket = await pluginDevelopment.authorizeFeature(ref, async (authority, current) => {
          outcome = await featureActivation!.activateAuthorized(authority, surface, context, quickResult, current, activeWindow)
        })
        await ticket.completion
        if (!outcome) throw new Error('Development Feature did not complete.')
        return outcome
      }
      return featureActivation.activate({ ref, surface, context, quickResult, activeWindow })
    },
    onInteractiveCaptureStart: createInteractiveInvokeDeferHandler(() => nativeManagerClient),
    supportsQuickResult: () => nativeManagerClient?.supportsQuickResult ?? false,
    publishQuickResult: async payload => { await nativeManagerClient!.request('feature-result-v1', payload, 5000) },
    clearQuickResult: async binding => { await nativeManagerClient!.request('feature-result-clear-v1', binding, 5000) },
    quickResultEffects: (binding, signal) => ({
      confirm: (request, inputSignal) => request.kind === 'ai'
        ? featureQuickResultConsent!.confirm(binding.requestId, binding.ref, request, AbortSignal.any([signal, ...(inputSignal ? [inputSignal] : [])]))
        : commandCapabilityEffects!.confirm(request, inputSignal),
      completeAI: (prompt, inputSignal) => featureQuickResultConsent!.runApproved(binding, inputSignal, () => commandCapabilityEffects!.completeAI(prompt, inputSignal)),
    }),
  })
  if (nativeManaged) {
    nativePluginProjectionPublisher = new NativePluginProjectionPublisher(async () => {
      const catalog = pluginCatalog
      if (!catalog) throw new Error('Plugin catalog is unavailable.')
      return catalog.launcherProjection(catalog.session)
    }, async projection => {
      if (!nativeManagerClient?.isConnected) throw new Error('Native Host is disconnected.')
      return nativeManagerClient.request('plugins-update', projection)
    })
    nativeFeatureProjectionPublisher = new NativeFeatureProjectionPublisher(
      async () => {
        const registry = featureRegistry
        if (!registry) throw new Error('Feature registry is unavailable.')
        return registry.snapshot(nativeManagerClient?.supportsLauncherFeatures ?? false, nativeManagerClient?.supportsSuperPanel ?? false,
          nativeManagerClient?.supportsSelectedTextMatching ?? false, nativeManagerClient?.supportsActiveWindowContext ?? false)
      },
      async (_projection, serialized) => {
        const client = nativeManagerClient
        if (!client?.supportsFeatureProjectionV2) throw new Error('Native Host did not negotiate Feature Projection v2.')
        return client.request('features-update', JSON.parse(serialized) as unknown)
      },
    )
  }
  disposePluginHandlers = registerPluginIpcHandlers(ipcMain, {
    getManager: () => pluginManager,
    onCatalogChanged: syncNativePluginProjection,
    isManagerMainFrame: context => isCurrentWindowMainFrame(context, managerWindow),
    choosePackage: pluginHost.choosePackage,
  })
  registerPluginMcpIpc(ipcMain, {
    isManagerMainFrame: context => isCurrentWindowMainFrame(context, managerWindow),
    listTools: async () => {
      await pluginManager?.ensureHydrated()
      return (pluginManager?.listMcpTools() ?? []).map(({ pluginId, featureId, title, description }) => ({ pluginId, featureId, title, description }))
    },
    agents: mcpAgents,
    request: async (type, payload) => {
      if (!nativeManagerClient?.supportsMcpGateway) throw new Error('无法连接本地 MCP 服务，请确认 WebTools 托盘仍在运行。')
      const result = await nativeManagerClient.request(type, payload)
      if (type === 'mcp-admin-set-plugin-enabled-v1') await readMcpPreferences()
      return result
    },
  })
  const everything = new EverythingClient(() => currentSettings().everythingEsPath)
  registerScheduledTasksIpc(ipcMain, {
    isManagerMainFrame: context => isCurrentWindowMainFrame(context, managerWindow),
    list: async () => {
      if (!nativeManagerClient?.isConnected) throw new Error('定时任务服务未连接，请通过 WebTools 托盘打开设置。')
      const tasks: ManagedScheduledTask[] = []
      for (let offset = 0; ; offset += 16) {
        const page = await nativeManagerClient.request<ManagedScheduledTask[]>('plugin-tasks-admin-list', { offset }, 10_000)
        tasks.push(...page)
        if (page.length < 16) break
      }
      const plugins = new Map((await pluginManager?.list() ?? []).map(p => [p.id, p.name]))
      return tasks.map(task => ({ ...task, pluginName: plugins.get(task.pluginId) ?? task.pluginId }))
    },
    remove: async (pluginId, code) => {
      if (!nativeManagerClient?.isConnected) throw new Error('定时任务服务未连接，未删除任务。')
      return nativeManagerClient.request<boolean>('plugin-tasks-admin-remove', { pluginId, code }, 10_000)
    },
  })
  cancelAIConnectionTests = registerTranslationIpcHandlers(ipcMain, {
    sharedAIService,
    aiCredentials,
    isManagerMainFrame: (context) => isCurrentWindowMainFrame(context, managerWindow),
  })
  registerEverythingIpcHandlers(ipcMain, {
    isManagerMainFrame: context => isCurrentWindowMainFrame(context, managerWindow),
    everything,
    dataStore,
    getManagerWindow: () => managerWindow,
    showOpenDialog: (window, options) => window ? pluginRuntimeSession.withHostDialog(window, () => dialog.showOpenDialog(window, options)) : dialog.showOpenDialog(options),
    getSettings: currentSettings,
  })
  electronHostReady = true
  const hostOnly = nativeManaged && process.env.WEBTOOLS_ELECTRON_HOST_ONLY === '1'
  if (nativeManaged) {
    try {
      if (!nativeManagerClient?.isConnected) throw new Error('Startup pipe disconnected.')
      await synchronizeNativeOwnership(nativeManagerClient)
    } catch {
      hostOwnership.disconnected()
      startNativeReconnect()
      await reconnectingNativeHost
    }
    notifyNativeManagerRendererReady()
    deliverPendingNativeIntent()
    // 4 项全量投影与插件包水合延后至首窗呈现完成后执行（纯预热会话 400ms 兜底），避免与首窗渲染抢占 CPU/I/O。
    if (!quitting) {
      schedulePostStartupBackgroundWork('idle-fallback')
    }
  } else {
    void refreshFeatureRegistry().catch(() => {})
  }
  if (quitting) return
  if (!hostOnly) createWindow()
  maybeQuitIdleElectronHost()

  app.on('activate', () => {
    showManager()
  })
})

app.on('window-all-closed', maybeQuitIdleElectronHost)

app.on('before-quit', event => {
  idleQuitController.cancel()
  if (startupBackgroundFallbackTimer) {
    clearTimeout(startupBackgroundFallbackTimer)
    startupBackgroundFallbackTimer = null
  }
  nativeMcpGateway?.close()
  if (webPluginRuntime && !runtimeQuitPrepared) {
    event.preventDefault()
    runtimeQuitPrepared = true
    quitting = true
    void (async () => {
      if (nativeManagerClient?.supportsLauncherFeatures) await nativeManagerClient.request('electron-host-closing', {}).catch(() => {})
      await pluginDevelopment?.close().catch(() => console.warn('[plugin-development] Development session cleanup failed.'))
      await translationWindow?.close()
      await pluginWindows?.closeAll()
      await pluginCommands?.closeAll()
      const captureCleanup = await Promise.race([
        captureResources?.releaseAll().catch(() => null) ?? Promise.resolve(null),
        new Promise<null>(resolve => { const t = setTimeout(() => resolve(null), 5_000); t.unref?.() }),
      ])
      if (captureCleanup && captureCleanup.pending > 0) {
        const codes = [...new Set(captureResources?.listPending().map(item => item.lastErrorCode) ?? [])]
        console.warn(`[capture] ${captureCleanup.pending} temporary capture(s) still pending cleanup on exit (codes: ${codes.join(',') || 'UNKNOWN'}); deferred to next startup sweep.`)
      }
      await webPluginRuntime?.close()
    })().finally(() => app.quit())
    return
  }
  quitting = true
  featureQuickResultConsent?.close()
  cancelActiveAIRequests()
  disposeFeatureManagerSubscription()
  pluginTheme?.dispose()
  pluginTheme = null
  disposeBuiltinFeatureSubscription()
  featureRegistry?.close()
  featureRegistry = null
  builtinTranslationLifecycle?.close()
  pluginManager?.close()
  disposePluginHandlers()
  disposeVersionIpcHandlers()
  disposeWebRuntimeIpcHandlers()
  disposeTranslation2Handlers()
  disposePluginDevelopmentHandlers()
  disposePluginDevelopmentSubscriptions()
  pluginCatalog?.close()
  disposeCatalogHandlers()
  nativeManagerClient?.close()
  nativePluginProjectionPublisher?.close()
  nativeFeatureProjectionPublisher?.close()
  webPluginRuntime = null
  nativeManagerClient = null
})
