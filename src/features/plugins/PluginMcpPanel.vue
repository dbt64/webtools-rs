<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref } from 'vue'
import { Copy, Plug, RefreshCw, X } from '@lucide/vue'
import type { PluginMcpStatus } from '../../shared/ipc.ts'
import { toMcpPanelState } from './plugin-mcp-view-model.ts'
const props = defineProps<{ drawerTarget?: string }>()
const status = ref<PluginMcpStatus | null>(null)
const serviceBusy = ref(false)
const busy = ref(false)
const pendingEnable = ref(false)
const message = ref('')
const serviceError = ref('')
const catalogError = ref('')
const panel = computed(() => toMcpPanelState(status.value, serviceError.value))
const phase = computed(() => {
  if (pendingEnable.value || status.value?.phase === 'starting') return 'starting'
  if (serviceError.value && !status.value) return 'unavailable'
  if (!status.value) return 'loading'
  if (status.value.error || status.value.phase === 'error') return 'error'
  if (status.value.running) return 'running'
  return status.value.enabled ? 'stopped' : 'disabled'
})
const labels = { starting: '启动中', unavailable: '读取失败', loading: '正在读取状态…', error: '启动失败', running: '● 已监听', stopped: '⚠ 开关已开启 · 服务未启动', disabled: '○ 已关闭' }
const serviceAddress = computed(() => status.value?.running ? new URL(status.value.url).host : '')
const connectButton = ref<HTMLButtonElement | null>(null)
const connectDialog = ref<HTMLElement | null>(null)
let generation = 0
let drawerVisit = 0
let alive = true
const connecting = ref(false)
const loadingAgents = ref(false)
const agentsError = ref('')
const drawerMessage = ref('')
defineExpose({ busy: computed(() => serviceBusy.value || busy.value || connecting.value) })
const disabled = ref<string[]>([])
const tools = ref<Array<{ pluginId: string; featureId: string; title: string; description: string }>>([])
const plugins = ref<Array<{ id: string; name: string }>>([])
const agents = ref<Array<{ id: string; name: string; path: string; configured: boolean }>>([])
const groups = computed(() => [...new Set(tools.value.map(t => t.pluginId))].map(id => ({
  id, name: plugins.value.find(p => p.id === id)?.name ?? id, tools: tools.value.filter(t => t.pluginId === id),
})))
const enabledGroups = computed(() => groups.value.filter(p => !disabled.value.includes(p.id)))
const toolCount = computed(() => enabledGroups.value.reduce((count, group) => count + group.tools.length, 0))
const toolsReady = computed(() => !!status.value?.catalogReady && !catalogError.value && !serviceError.value)
const config = computed(() => status.value?.running ? JSON.stringify({ mcpServers: { webtools: {
  type: 'http', url: status.value.url, headers: { Authorization: `Bearer ${status.value.token}` },
} } }, null, 2) : '')
async function loadService(current: number) {
  serviceBusy.value = true
  try {
    const state = await window.desktop.pluginMcp.get()
    if (!alive || current !== generation) return
    if (state.ok) { status.value = state.data; serviceError.value = '' }
    else serviceError.value = state.error.message
  } catch {
    if (alive && current === generation) serviceError.value = '无法读取本地 MCP 服务状态。'
  } finally {
    if (alive && current === generation) serviceBusy.value = false
  }
}
async function loadCatalog(current: number) {
  busy.value = true
  try {
    const [availableRes, preferencesRes, installedRes] = await Promise.allSettled([
      window.desktop.pluginMcp.listTools(), window.desktop.pluginMcp.preferences(), window.desktop.plugins.list(),
    ])
    if (!alive || current !== generation) return
    catalogError.value = ''
    if (availableRes.status === 'fulfilled') {
      if (availableRes.value.ok) tools.value = availableRes.value.data
      else catalogError.value ||= availableRes.value.error.message
    } else {
      catalogError.value ||= '暂时无法读取插件工具列表。'
    }
    if (preferencesRes.status === 'fulfilled') {
      if (preferencesRes.value.ok) disabled.value = preferencesRes.value.data.disabledPlugins
      else catalogError.value ||= preferencesRes.value.error.message
    } else {
      catalogError.value ||= '暂时无法读取插件工具偏好。'
    }
    if (installedRes.status === 'fulfilled') {
      if (installedRes.value.ok) plugins.value = installedRes.value.data
      else catalogError.value ||= installedRes.value.error.message
    } else {
      catalogError.value ||= '暂时无法读取已安装插件列表。'
    }
  } finally { if (alive && current === generation) busy.value = false }
}
async function load() {
  const current = ++generation
  await Promise.all([loadService(current), loadCatalog(current)])
}
const refreshOnFocus = () => { if (!serviceBusy.value && !busy.value && !connecting.value) void load() }
onMounted(() => { void load(); window.addEventListener('focus', refreshOnFocus) })
onUnmounted(() => { alive = false; generation++; window.removeEventListener('focus', refreshOnFocus) })
async function toggle(enabled = !status.value?.enabled) {
  const current = ++generation
  serviceBusy.value = true
  pendingEnable.value = enabled
  try {
    const result = await window.desktop.pluginMcp.setEnabled(enabled)
    if (!alive || current !== generation) return
    if (result.ok) { status.value = result.data; message.value = ''; serviceError.value = '' }
    else { message.value = result.error.message; await load() }
  } catch { if (alive && current === generation) message.value = '无法连接本地 MCP 服务，请确认 WebTools 托盘仍在运行。' }
  finally {
    pendingEnable.value = false
    if (alive && current === generation) serviceBusy.value = false
  }
}
async function togglePlugin(id: string) {
  const current = ++generation
  busy.value = true
  try {
    const result = await window.desktop.pluginMcp.setPluginEnabled(id, disabled.value.includes(id))
    if (!alive || current !== generation) return
    if (result.ok) await load()
    else message.value = result.error.message
  } catch { if (alive && current === generation) message.value = '无法保存 MCP 插件开关。' }
  finally { if (alive && current === generation) busy.value = false }
}
function isCurrentDrawer(visit: number): boolean {
  return alive && connecting.value && visit === drawerVisit
}
async function loadAgents(visit: number) {
  if (!isCurrentDrawer(visit)) return
  loadingAgents.value = true
  agentsError.value = ''
  try {
    const result = await window.desktop.pluginMcp.agents()
    if (!isCurrentDrawer(visit)) return
    if (result.ok) agents.value = result.data
    else agentsError.value = result.error.message
  } catch { if (isCurrentDrawer(visit)) agentsError.value = '无法读取 Agent 配置。' }
  finally { if (isCurrentDrawer(visit)) loadingAgents.value = false }
}
async function connect() {
  if (connecting.value || busy.value || !panel.value.canConnect) return
  const visit = ++drawerVisit
  connecting.value = true
  agents.value = []
  drawerMessage.value = ''
  void loadAgents(visit)
  await nextTick()
  if (isCurrentDrawer(visit)) connectDialog.value?.querySelector<HTMLButtonElement>('button')?.focus()
}
function closeConnect() {
  const closed = ++drawerVisit
  connecting.value = false
  loadingAgents.value = false
  void nextTick(() => {
    if (alive && closed === drawerVisit) connectButton.value?.focus()
  })
}
function dialogKey(event: KeyboardEvent) {
  if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); closeConnect(); return }
  if (event.key !== 'Tab') return
  const items = [...(connectDialog.value?.querySelectorAll<HTMLElement>('button:not(:disabled), textarea, summary, a[href]') ?? [])].filter(item => item.getClientRects().length)
  const first = items[0], last = items.at(-1)
  if (event.shiftKey && document.activeElement === first) { event.preventDefault(); last?.focus() }
  else if (!event.shiftKey && document.activeElement === last) { event.preventDefault(); first?.focus() }
}
async function configure(id: string) {
  if (!connecting.value || busy.value) return
  const visit = drawerVisit
  busy.value = true
  try {
    const result = await window.desktop.pluginMcp.configureAgent(id)
    if (!alive) return
    message.value = result.ok ? '配置已写入，原文件已备份。请在 Agent 中重连 MCP，必要时重启 Agent。' : result.error.message
    if (isCurrentDrawer(visit)) {
      drawerMessage.value = message.value
      if (result.ok) await loadAgents(visit)
    }
  } catch {
    if (!alive) return
    message.value = '无法写入 Agent 配置，原配置未被替换。'
    if (isCurrentDrawer(visit)) drawerMessage.value = message.value
  }
  finally { if (alive) busy.value = false }
}
async function copyConfig() {
  const visit = drawerVisit
  try {
    await navigator.clipboard.writeText(config.value)
    if (isCurrentDrawer(visit)) drawerMessage.value = '连接配置已复制。'
  } catch {
    if (isCurrentDrawer(visit)) drawerMessage.value = '请从配置框手动复制连接配置。'
  }
}
</script>
<template>
  <section class="mcp-settings" aria-label="MCP 服务">
    <div class="service-card wt-card">
      <div class="flex-row">
        <div class="service-copy row-copy">
          <div class="service-title">
            <h2 class="sec-h2">本地 MCP 服务</h2>
            <span class="status-badge pill-tag" :class="phase" role="status">
              {{ labels[phase] }}
              <code v-if="serviceAddress && phase === 'running'" class="wt-mono">{{ serviceAddress }}</code>
            </span>
          </div>
          <p class="sec-sub">开启本地 MCP 服务，让 AI Agent 调用已安装插件提供的工具；关闭管理窗口后仍可调用，退出 WebTools 后停止。</p>
        </div>
        <div class="service-actions row-ctrl">
          <button ref="connectButton" type="button" class="wt-btn-soft secondary-button" :disabled="!panel.canConnect || serviceBusy" @click="connect"><Plug :size="14" aria-hidden="true" />连接 AI Agent</button>
          <button v-if="!serviceError || status" type="button" class="toggle-switch wt-toggle" :class="{ enabled: panel.enabled, 'is-on': panel.enabled }" role="switch" :aria-checked="panel.enabled" aria-label="本地 MCP 服务" :disabled="serviceBusy || !status" @click="toggle()"><span class="wt-toggle-knob" /></button>
        </div>
      </div>
      <div v-if="serviceError || phase === 'error' || phase === 'stopped'" class="service-notice" :class="Boolean(serviceError) || phase === 'error' ? 'wt-err-box is-error' : 'wt-warn-box'" :role="phase === 'stopped' ? 'status' : 'alert'">
        <p>{{ phase === 'stopped' ? '总开关已启用，但本地 MCP 服务尚未开始监听。' : panel.label }}</p>
        <div class="row-ctrl">
          <button v-if="serviceError" type="button" class="secondary-button wt-btn-sec" :disabled="serviceBusy" @click="load"><RefreshCw :size="13" aria-hidden="true" />重新读取</button>
          <button v-else type="button" class="primary-button wt-btn-pri" :disabled="serviceBusy" @click="toggle(true)">{{ phase === 'stopped' ? '启动服务' : '重试' }}</button>
        </div>
      </div>
    </div>

    <div class="tools-card wt-card">
      <div class="tools-heading flex-row">
        <div class="row-copy">
          <h2 class="sec-h2">插件工具</h2>
          <p v-if="toolsReady" class="sec-sub">已启用 <strong>{{ enabledGroups.length }}</strong> 个插件，共 <strong>{{ toolCount }}</strong> 个 AI Agent 可用工具</p>
        </div>
        <div class="row-ctrl">
          <button type="button" class="wt-btn-ghost secondary-button" :disabled="busy" @click="load"><RefreshCw :size="13" aria-hidden="true" />刷新</button>
        </div>
      </div>
      <p v-if="catalogError || serviceError" class="tools-empty" role="status">{{ catalogError || '暂时无法读取插件工具列表。' }}</p>
      <div v-else-if="!toolsReady" class="tools-empty" role="status">
        <span>{{ panel.catalogLabel || '正在读取插件工具…' }}</span>
        <div class="loading-line" aria-hidden="true" />
        <div class="loading-line" aria-hidden="true" />
      </div>
      <div v-else-if="!groups.length" class="tools-empty is-empty-block">
        <div class="empty-plug-icon" aria-hidden="true">🔌</div>
        <strong>暂无插件提供工具</strong>
        <p>安装提供 MCP 工具的插件后会显示在这里。</p>
      </div>
      <div v-else class="mcp-list">
        <div v-for="plugin in groups" :key="plugin.id" class="plugin-row mcp-item">
          <div class="plugin-icon" aria-hidden="true">{{ plugin.name.slice(0, 1) }}</div>
          <div class="plugin-info">
            <strong class="row-title">{{ plugin.name }}</strong>
            <details class="mcp-tools-details">
              <summary class="mcp-tools-trigger">{{ plugin.tools.length }} 个工具</summary>
              <ul class="mcp-tools-detail">
                <li v-for="tool in plugin.tools" :key="tool.featureId" class="mcp-tool-entry">
                  <strong class="wt-mono">{{ tool.title }}</strong>
                  <span v-if="tool.description"> · {{ tool.description }}</span>
                </li>
              </ul>
            </details>
          </div>
          <button type="button" class="toggle-switch wt-toggle" :class="{ enabled: !disabled.includes(plugin.id), 'is-on': !disabled.includes(plugin.id) }" role="switch" :aria-checked="!disabled.includes(plugin.id)" :aria-label="plugin.name + ' 工具'" :disabled="busy" @click="togglePlugin(plugin.id)"><span class="wt-toggle-knob" /></button>
        </div>
      </div>
    </div>

    <Teleport v-if="connecting" :to="props.drawerTarget ?? 'body'" :disabled="!props.drawerTarget">
      <div class="connect-overlay drawer-scrim" :class="{ 'in-manager': props.drawerTarget }" @click.self="closeConnect">
        <section ref="connectDialog" class="connect-dialog agent-drawer" role="dialog" aria-modal="true" aria-label="连接 AI Agent" @keydown="dialogKey">
          <header class="drawer-heading drawer-header">
            <div>
              <h2>连接 AI Agent</h2>
              <p>将本机 WebTools MCP 工具接入外部 AI 编程客户端</p>
            </div>
            <button type="button" class="icon-button drawer-close-btn" aria-label="关闭" @click="closeConnect"><X :size="16" aria-hidden="true" /></button>
          </header>
          <div class="drawer-body">
            <p v-if="!panel.canConnect" class="service-notice wt-warn-box is-error" role="status">本地服务尚未开始监听。请返回 MCP 设置检查服务状态。</p>
            <details v-if="config" :open="!loadingAgents && !agents.length" class="drawer-card mcp-config-card">
              <summary>MCP 配置 · 手动导入</summary>
              <div class="config-box code-box">
                <button type="button" class="copy-float-btn secondary-button" @click="copyConfig"><Copy :size="13" aria-hidden="true" />复制配置</button>
                <textarea readonly rows="8" class="wt-mono" :value="config" aria-label="MCP 连接配置" spellcheck="false" />
              </div>
              <p>手动配置：将上方 JSON 添加到支持 Streamable HTTP 的 AI Agent。</p>
            </details>
            <div class="drawer-card agent-list">
              <h3>已检测到的 AI Agent</h3>
              <p v-if="loadingAgents" role="status">正在读取本机 Agent 配置…</p>
              <p v-else-if="agentsError" role="alert">{{ agentsError }}</p>
              <p v-else-if="!agents.length">未检测到支持的本机 Agent 配置。你可以手动导入。</p>
              <template v-else>
                <p>支持一键写入 MCP 配置；写入前自动备份原配置，并保留其他配置值。</p>
                <div class="agent-cards">
                  <div v-for="agent in agents" :key="agent.id" class="agent-row agent-card">
                    <div class="agent-meta">
                      <span class="agent-logo" aria-hidden="true">{{ agent.name.slice(0, 1) }}</span>
                      <div class="agent-copy">
                        <strong class="row-title truncate">{{ agent.name }}</strong>
                        <p class="wt-mono truncate" :title="agent.path">{{ agent.path }}</p>
                      </div>
                    </div>
                    <button type="button" class="primary-button wt-btn-pri" :disabled="busy || !panel.canConnect || agent.configured" @click="configure(agent.id)">{{ agent.configured ? '已配置' : '一键配置' }}</button>
                  </div>
                </div>
              </template>
            </div>
            <p v-if="drawerMessage" class="drawer-feedback" role="status">{{ drawerMessage }}</p>
          </div>
        </section>
      </div>
    </Teleport>
    <p v-if="message && !connecting" class="drawer-feedback" role="status">{{ message }}</p>
  </section>
</template>
<style scoped>
.mcp-settings {
  display: flex;
  flex-direction: column;
  gap: 16px;
}

.service-card,
.tools-card {
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.service-title {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 8px;
}

.status-badge {
  background: var(--bg-pill);
  color: var(--text-muted);
}

.status-badge.running {
  background: rgba(74, 222, 128, 0.14);
  color: var(--good);
}

.status-badge.stopped {
  background: rgba(245, 158, 11, 0.16);
  color: var(--warn);
}

.status-badge.error,
.status-badge.unavailable {
  background: rgba(239, 68, 68, 0.14);
  color: var(--danger);
}

.service-notice {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
}

.service-notice p {
  margin: 0;
  color: inherit;
}

.tools-heading {
  padding-bottom: 10px;
  border-bottom: 1px solid var(--divider);
}

.tools-heading strong {
  color: var(--text-primary);
}

.tools-empty {
  margin: 0;
  padding: 12px 4px 4px;
  font-size: 12.5px;
  color: var(--text-secondary);
}

.tools-empty.is-empty-block {
  padding: 20px 16px 12px;
  display: flex;
  flex-direction: column;
  align-items: center;
  text-align: center;
  gap: 6px;
}

.empty-plug-icon {
  width: 38px;
  height: 38px;
  border-radius: 10px;
  background: var(--bg-subcard);
  border: 1px solid var(--card-border);
  display: flex;
  align-items: center;
  justify-content: center;
  font-size: 16px;
}

.loading-line {
  height: 11px;
  max-width: 220px;
  margin-top: 10px;
  border-radius: 6px;
  background: var(--bg-hover);
}

.loading-line:last-child {
  max-width: 145px;
}

.mcp-list {
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.plugin-row {
  padding: 10px 8px;
  border-radius: var(--r-ctrl);
  display: flex;
  align-items: center;
  gap: 12px;
}

.plugin-row:hover {
  background: var(--menu-hover);
}

.plugin-icon {
  width: 34px;
  height: 34px;
  flex: 0 0 34px;
  display: flex;
  align-items: center;
  justify-content: center;
  border-radius: 9px;
  background: var(--accent-soft);
  color: var(--accent-text);
  font-size: 14px;
  font-weight: 700;
}

.plugin-info {
  flex: 1;
  min-width: 0;
}

.mcp-tools-trigger {
  width: fit-content;
  margin-top: 3px;
  font-size: 12px;
  color: var(--text-secondary);
  cursor: pointer;
}

.mcp-tools-trigger:hover {
  color: var(--link-accent);
}

.mcp-tools-detail {
  margin: 8px 0 0;
  padding: 8px 12px;
  border-radius: 8px;
  background: var(--bg-subcard);
  border: 1px solid var(--divider);
  display: flex;
  flex-direction: column;
  gap: 6px;
  list-style: none;
}

.mcp-tool-entry {
  font-size: 12px;
  line-height: 1.5;
  color: var(--text-secondary);
  overflow-wrap: anywhere;
}

.mcp-tool-entry strong {
  color: var(--text-primary);
  font-size: 11.5px;
}

/* ==================== Connect AI Agent Drawer ==================== */
.connect-overlay {
  position: fixed;
  inset: 0;
  z-index: 100;
  display: flex;
  justify-content: flex-end;
  background: var(--scrim);
  backdrop-filter: blur(2px);
}

.connect-overlay.in-manager {
  position: absolute;
}

.connect-dialog {
  width: min(520px, 100%);
  height: 100%;
  background: var(--bg-drawer);
  border-left: 1px solid var(--card-border);
  box-shadow: -16px 0 48px rgba(0, 0, 0, 0.45);
  display: flex;
  flex-direction: column;
  min-width: 0;
  color: var(--text-primary);
}

.drawer-header {
  padding: 16px 20px;
  border-bottom: 1px solid var(--divider);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex-shrink: 0;
}

.drawer-header h2 {
  margin: 0;
  font-size: 16px;
  font-weight: 600;
}

.drawer-header p {
  margin: 3px 0 0;
  font-size: 12px;
  color: var(--text-secondary);
}

.drawer-close-btn {
  width: 30px;
  height: 30px;
  border-radius: 8px;
  background: var(--bg-pill);
}

.drawer-body {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  padding: 18px 20px 26px;
  display: flex;
  flex-direction: column;
  gap: 18px;
}

.mcp-config-card {
  background: var(--bg-card);
  border: 1px solid var(--card-border);
  border-radius: var(--r-card);
  padding: 14px 16px;
}

.mcp-config-card summary {
  color: var(--text-primary);
  font-size: 14px;
  font-weight: 600;
  cursor: pointer;
}

.mcp-config-card p {
  margin: 8px 0 0;
  font-size: 12px;
  color: var(--text-secondary);
  line-height: 1.5;
}

.code-box {
  position: relative;
  margin-top: 10px;
}

.code-box textarea {
  width: 100%;
  padding: 12px 92px 12px 14px;
  background: var(--bg-subcard);
  color: var(--text-primary);
  border: 1px solid var(--card-border);
  border-radius: var(--r-ctrl);
  font-size: 12px;
  line-height: 1.55;
  resize: vertical;
  outline: none;
}

.copy-float-btn {
  position: absolute;
  top: 9px;
  right: 9px;
  height: 28px;
  min-height: 28px;
  padding: 0 9px;
  border-radius: 7px;
  font-size: 11.5px;
}

.agent-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.agent-list h3 {
  margin: 0;
  font-size: 13.5px;
  font-weight: 600;
}

.agent-list > p {
  margin: 0;
  font-size: 12px;
  color: var(--text-secondary);
}

.agent-cards {
  display: flex;
  flex-direction: column;
  gap: 8px;
  margin-top: 4px;
}

.agent-card {
  background: var(--bg-card);
  border: 1px solid var(--card-border);
  border-radius: var(--r-card);
  padding: 12px 15px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
}

.agent-card:hover {
  background: var(--bg-hover);
}

.agent-meta {
  display: flex;
  align-items: center;
  gap: 12px;
  min-width: 0;
  flex: 1;
}

.agent-logo {
  width: 34px;
  height: 34px;
  border-radius: 9px;
  background: var(--bg-subcard);
  border: 1px solid var(--card-border);
  display: flex;
  align-items: center;
  justify-content: center;
  font-weight: 700;
  font-size: 13px;
  flex-shrink: 0;
}

.agent-copy {
  min-width: 0;
  flex: 1;
}

.agent-copy p {
  margin: 2px 0 0;
  font-size: 11.5px;
  color: var(--text-muted);
}

.drawer-feedback {
  margin: 0;
  font-size: 12.5px;
  color: var(--text-secondary);
}
</style>
