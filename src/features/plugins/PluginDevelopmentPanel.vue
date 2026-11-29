<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { CircleAlert, CodeXml, Copy, Play } from '@lucide/vue'
import type { PluginDevelopmentStatus } from '../../shared/plugin-development-contracts.ts'
import { createDevelopmentSimulation, type DevelopmentSimulationMode } from './development-simulation.ts'

const status = ref<PluginDevelopmentStatus>({ enabled: false, connected: false, diagnostics: [] })
const busy = ref(false)
const feedback = ref('')
const simulationMode = ref<DevelopmentSimulationMode>('manager')
const simulationInput = ref('')
const pathsMode = computed(() => simulationMode.value === 'files' || simulationMode.value === 'directories')
const simulationOptions: { id: DevelopmentSimulationMode; label: string }[] = [
  { id: 'manager', label: 'Manager · 无上下文' },
  { id: 'launcher', label: 'Launcher · 输入文字' },
  { id: 'text', label: 'Super Panel · 选中文字' },
  { id: 'files', label: 'Super Panel · 选中文件' },
  { id: 'directories', label: 'Super Panel · 选中目录' },
]
let removeListener: (() => void) | undefined
let disposed = false

async function load(): Promise<void> {
  const result = await window.desktop.pluginDevelopment.get()
  if (!disposed && result.ok) status.value = result.data
}
async function perform(action: () => Promise<{ ok: boolean; error?: { message: string } }>): Promise<void> {
  if (busy.value) return
  busy.value = true; feedback.value = ''
  try {
    const result = await action()
    if (!result.ok) feedback.value = result.error?.message ?? '开发操作未完成。'
    if (!disposed) await load()
  } catch { if (!disposed) feedback.value = '开发连接不可用，请重新打开 Manager。' }
  finally { if (!disposed) busy.value = false }
}
function toggle(event: Event): void {
  const enabled = (event.target as HTMLInputElement).checked
  void perform(() => window.desktop.pluginDevelopment.setEnabled(enabled))
}
function connectProject(): void { void perform(() => window.desktop.pluginDevelopment.connectFromDialog()) }
function disconnectProject(): void { void perform(() => window.desktop.pluginDevelopment.disconnect()) }
function reconnectProject(): void { void perform(() => window.desktop.pluginDevelopment.reconnect()) }
function openFeature(featureId: string): void {
  if (busy.value || !status.value.connected) return
  try {
    const invocation = createDevelopmentSimulation(simulationMode.value, simulationInput.value)
    void perform(() => window.desktop.pluginDevelopment.openFeature(featureId, invocation))
  } catch (error) { feedback.value = error instanceof Error ? error.message : '模拟输入无效。' }
}
async function copy(pluginId: string, featureId?: string): Promise<void> {
  await perform(() => window.desktop.pluginDevelopment.copyDiagnostics(pluginId, featureId))
  if (!disposed && !feedback.value) feedback.value = '诊断已复制。'
}
onMounted(() => {
  removeListener = window.desktop.pluginDevelopment.onChanged(value => { if (!disposed) status.value = value })
  void load().catch(() => { if (!disposed) feedback.value = '无法读取开发者状态。' })
})
onBeforeUnmount(() => { disposed = true; removeListener?.() })
</script>

<template>
  <section class="plugin-development-panel dev-panel" aria-label="插件开发">
    <div class="developer-header flex-row">
      <div class="developer-header-copy row-copy">
        <div class="dev-title-row">
          <strong class="row-title">开发者模式</strong>
          <span v-if="status.enabled" class="developer-badge pill-tag" :class="status.connected ? 'task-pill-ok' : 'task-pill-warn'">{{ status.connected && status.project ? `● 已连接 · 构建 ${status.project.revision}` : '● 未连接' }}</span>
        </div>
        <small class="row-desc">仅在当前 Electron Host 会话启用；pnpm dev 构建成功自动重载正在运行的 Feature</small>
      </div>
      <div class="developer-actions row-ctrl">
        <button v-if="status.enabled" type="button" class="secondary-button wt-btn-sec" :disabled="busy" @click="connectProject">{{ status.project ? '切换项目…' : '连接开发项目…' }}</button>
        <button v-if="status.enabled && status.project" type="button" class="secondary-button wt-btn-sec" :disabled="busy" @click="disconnectProject">断开</button>
        <input class="developer-switch" type="checkbox" role="switch" aria-label="开发者模式" :checked="status.enabled" :disabled="busy" @change="toggle" />
      </div>
    </div>

    <template v-if="status.enabled">
      <div v-if="!status.connected" class="developer-empty flex-row">
        <p class="developer-help">在外部项目运行 <code class="wt-mono">pnpm dev</code> 后连接项目。构建成功后，宿主会重载正在运行的功能。</p>
        <button v-if="status.reconnectAvailable" type="button" class="secondary-button wt-btn-sec" :disabled="busy" @click="reconnectProject">重新连接上次项目</button>
      </div>

      <div v-if="status.project" class="developer-project">
        <div class="flex-row">
          <div class="developer-project-heading row-copy">
            <span class="developer-project-icon" aria-hidden="true"><CodeXml :size="17" /></span>
            <div>
              <div class="dev-title-row">
                <strong class="row-title">{{ status.project.name }}</strong>
                <code class="wt-mono">{{ status.project.pluginId }}</code>
              </div>
              <small class="row-desc">{{ status.project.projectName }} · 开发数据与正式安装版本隔离</small>
            </div>
          </div>
          <div class="developer-actions row-ctrl">
            <button v-for="feature in status.project.features" :key="feature.id" class="secondary-button wt-btn-sec" type="button" :disabled="busy || !status.connected || feature.available === false" @click="openFeature(feature.id)"><Play :size="13" />{{ feature.title }}</button>
          </div>
        </div>

        <fieldset class="simulation-fields" :disabled="busy || !status.connected">
          <div class="flex-row">
            <legend>入口与上下文模拟</legend>
            <span class="developer-help">不读取真实剪贴板；仍校验 Feature 声明与权限</span>
          </div>
          <div class="simulation-options dev-sim-bar" role="group" aria-label="模拟入口">
            <button v-for="option in simulationOptions" :key="option.id" type="button" class="dev-sim-opt" :class="{ 'is-active': simulationMode === option.id }" :aria-pressed="simulationMode === option.id" @click="simulationMode = option.id">{{ option.label }}</button>
          </div>
          <div v-if="simulationMode !== 'manager'" class="wt-field">
            <div class="wt-field-head">
              <label class="wt-field-label" for="development-simulation-input">{{ pathsMode ? '模拟路径（每行一个，最多 64 项）' : '模拟文字' }}</label>
              <span class="wt-field-hint wt-mono">{{ pathsMode ? '最多 64 行' : simulationMode === 'launcher' ? '最多 300 字符' : '最多 32,768 字符' }}</span>
            </div>
            <textarea id="development-simulation-input" v-model="simulationInput" class="wt-textarea wt-mono" rows="3" :placeholder="pathsMode ? 'C:\\example\\file.txt' : '输入需要传给插件的文字'" :maxlength="pathsMode ? 65536 : simulationMode === 'launcher' ? 300 : 32768" spellcheck="false" />
          </div>
        </fieldset>
      </div>

      <article v-for="diagnostic in status.diagnostics" :key="`${diagnostic.pluginId}:${diagnostic.featureId ?? ''}`" class="developer-diagnostic dev-diag-card">
        <div class="diagnostic-heading flex-row">
          <div class="dev-title-row">
            <strong><CircleAlert :size="14" />Plugin Runtime Error</strong>
            <span class="wt-mono diag-meta">{{ diagnostic.phase }} / {{ diagnostic.code }} · {{ diagnostic.pluginId }}</span>
          </div>
          <div class="row-ctrl">
            <button type="button" class="secondary-button wt-btn-sec" :disabled="busy" @click="copy(diagnostic.pluginId, diagnostic.featureId)"><Copy :size="12" />复制诊断</button>
          </div>
        </div>
        <pre class="diag-message">{{ diagnostic.message }}</pre>
        <details v-if="diagnostic.stack">
          <summary>查看调用堆栈 ▾</summary>
          <pre class="dev-stack-pre">{{ diagnostic.stack }}</pre>
        </details>
        <small class="wt-mono">{{ new Date(diagnostic.timestamp).toLocaleString() }}</small>
      </article>
    </template>
    <p v-if="feedback" role="status" class="developer-help">{{ feedback }}</p>
  </section>
</template>

<style scoped>
.dev-panel {
  background: var(--bg-card);
  border: 1px solid var(--card-border);
  border-radius: var(--r-card);
  padding: 16px 18px;
  display: flex;
  flex-direction: column;
  gap: 15px;
  min-width: 0;
}

.developer-header {
  padding-bottom: 12px;
  border-bottom: 1px solid var(--divider);
}

.dev-title-row {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 8px;
}

.developer-help {
  margin: 0;
  color: var(--text-secondary);
  font-size: 12px;
  line-height: 1.55;
}

.developer-switch {
  appearance: none;
  position: relative;
  width: 42px;
  height: 22px;
  flex: 0 0 42px;
  margin: 0;
  border: 1px solid var(--input-border);
  border-radius: 999px;
  background: var(--bg-pill);
  cursor: pointer;
  transition: background-color 140ms ease, border-color 140ms ease;
}

.developer-switch::before {
  content: '';
  position: absolute;
  top: 2px;
  left: 2px;
  width: 16px;
  height: 16px;
  border-radius: 50%;
  background: var(--knob-off);
  transition: left 140ms ease, background-color 140ms ease;
}

.developer-switch:checked {
  background: var(--accent);
  border-color: var(--accent);
}

.developer-switch:checked::before {
  left: 22px;
  background: var(--accent-ink);
}

.developer-switch:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}

.developer-project {
  display: flex;
  flex-direction: column;
  gap: 14px;
}

.developer-project-heading {
  display: flex;
  align-items: center;
  gap: 10px;
}

.developer-project-icon {
  display: flex;
  width: 34px;
  height: 34px;
  flex: 0 0 34px;
  align-items: center;
  justify-content: center;
  border-radius: 9px;
  background: var(--accent-soft);
  color: var(--accent-text);
}

.developer-project code {
  color: var(--text-muted);
  font-size: 11.5px;
}

.simulation-fields {
  padding: 12px 14px;
  margin: 0;
  border-radius: var(--r-ctrl);
  background: var(--bg-subcard);
  border: 1px solid var(--card-border);
  display: flex;
  flex-direction: column;
  gap: 10px;
  min-width: 0;
}

.simulation-fields legend {
  padding: 0;
  font-size: 13px;
  font-weight: 500;
  color: var(--text-primary);
}

.dev-sim-bar {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}

.dev-sim-opt {
  height: 28px;
  padding: 0 11px;
  border: 0;
  border-radius: 999px;
  background: var(--bg-pill);
  font-size: 12px;
  color: var(--text-secondary);
  display: inline-flex;
  align-items: center;
  cursor: pointer;
}

.dev-sim-opt:hover:not(:disabled) {
  background: var(--bg-hover);
  color: var(--text-primary);
}

.dev-sim-opt.is-active,
.dev-sim-opt[aria-pressed='true'] {
  background: var(--accent-soft);
  color: var(--accent-text);
  font-weight: 600;
}

.dev-diag-card {
  padding: 12px 14px;
  border-radius: var(--r-ctrl);
  background: rgba(239, 68, 68, 0.08);
  border: 1px solid rgba(239, 68, 68, 0.24);
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.diagnostic-heading strong {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 13px;
  color: var(--danger);
}

.diag-meta {
  font-size: 11.5px;
  color: var(--text-muted);
}

.diag-message {
  margin: 0;
  font-size: 12.5px;
  color: var(--text-primary);
  line-height: 1.5;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}

.dev-stack-pre {
  margin: 6px 0 0;
  padding: 10px 12px;
  border-radius: 8px;
  background: var(--bg-subcard);
  border: 1px solid var(--divider);
  font-family: var(--wt-mono);
  font-size: 11.5px;
  line-height: 1.55;
  color: var(--text-secondary);
  max-height: 160px;
  overflow: auto;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}

.dev-diag-card summary {
  width: fit-content;
  cursor: pointer;
  font-size: 12px;
  color: var(--text-secondary);
}

.dev-diag-card small {
  font-size: 11.5px;
  color: var(--text-muted);
}
</style>
