<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref } from 'vue'
import { ChevronRight, Clock, Copy, RefreshCw, Trash2, X } from '@lucide/vue'
import type { ManagedScheduledTask } from '../../shared/ipc.ts'
import DeleteConfirmationDialog from '../favorites/DeleteConfirmationDialog.vue'
import { scheduledTaskIsActive, scheduledTaskLogs, scheduledTaskRule, scheduledTaskState, scheduledTaskTime } from './scheduled-task-view-model.ts'
const props = defineProps<{ drawerTarget?: string }>()

const tasks = ref<ManagedScheduledTask[]>([])
const loading = ref(false)
const loaded = ref(false)
const error = ref('')
const message = ref('')
const pendingDelete = ref<ManagedScheduledTask[]>([])
const inspectedKey = ref('')
const drawer = ref<HTMLElement | null>(null)
const drawerTrigger = ref<HTMLElement | null>(null)
const filter = ref<'all' | 'active' | 'issues' | 'completed'>('all')
const deleting = ref(false)
defineExpose({ busy: deleting })
const deleteError = ref('')
const now = ref(Date.now())
const taskKey = (task: ManagedScheduledTask) => JSON.stringify([task.pluginId, task.code])
const inspectedTask = computed(() => tasks.value.find(task => taskKey(task) === inspectedKey.value))
const completed = computed(() => tasks.value.filter(task => ['已结束', '已到期'].includes(scheduledTaskState(task, now.value))))
const taskBucket = (task: ManagedScheduledTask) => {
  if (task.running) return 'active'
  if (task.lastError || scheduledTaskState(task, now.value) === '已暂停') return 'issues'
  return scheduledTaskIsActive(task, now.value) ? 'active' : 'completed'
}
const overview = computed(() => {
  const activeCount = tasks.value.filter(task => taskBucket(task) === 'active').length
  const issueCount = tasks.value.filter(task => taskBucket(task) === 'issues').length
  const completedCount = tasks.value.filter(task => taskBucket(task) === 'completed').length
  return [
    { id: 'active', name: '待执行与运行中', count: activeCount, sub: activeCount > 0 ? '正在后台等待调度' : '暂无活跃计划任务' },
    { id: 'issues', name: '异常与暂停', count: issueCount, sub: issueCount > 0 ? '点击过滤查看异常原因' : '全部调度正常' },
    { id: 'completed', name: '已结束', count: completedCount, sub: '保留近期统计结果' },
  ] as const
})
const visibleTasks = computed(() => filter.value === 'all' ? tasks.value : tasks.value.filter(task => taskBucket(task) === filter.value))
const deleteMessage = computed(() => {
  const [task] = pendingDelete.value
  return pendingDelete.value.length === 1 && task
    ? `将删除「${task.pluginName}」的「${task.description}」及其统计记录，并取消后续执行。已经开始执行的操作不会撤销。`
    : `将清除 ${pendingDelete.value.length} 条已结束任务及其执行记录。`
})
let mounted = false
let timer: number | undefined

async function refresh(): Promise<void> {
  if (!mounted || loading.value || deleting.value) return
  loading.value = true
  try {
    const result = await window.desktop.pluginTasks.list()
    if (!mounted) return
    if (result.ok) {
      tasks.value = result.data
      loaded.value = true
      error.value = ''
      now.value = Date.now()
      if (inspectedKey.value && !inspectedTask.value) closeDrawer()
    }
    else error.value = result.error.message
  } catch { if (mounted) error.value = '无法读取定时任务，请确认 WebTools 宿主正在运行后重试。' }
  finally { if (mounted) loading.value = false }
}

function visibilityChanged(): void {
  if (document.visibilityState === 'visible') void refresh()
}
onMounted(() => {
  mounted = true
  void refresh()
  timer = window.setInterval(() => {
    if (document.visibilityState === 'visible') void refresh()
  }, 5000)
  document.addEventListener('visibilitychange', visibilityChanged)
})
onBeforeUnmount(() => {
  mounted = false
  if (timer !== undefined) window.clearInterval(timer)
  document.removeEventListener('visibilitychange', visibilityChanged)
})

async function inspect(task: ManagedScheduledTask, event: MouseEvent): Promise<void> {
  inspectedKey.value = taskKey(task)
  drawerTrigger.value = event.currentTarget as HTMLElement
  await nextTick()
  drawer.value?.querySelector('button')?.focus()
}
function closeDrawer(): void {
  inspectedKey.value = ''
  void nextTick(() => drawerTrigger.value?.focus())
}
function drawerKey(event: KeyboardEvent): void {
  if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); closeDrawer(); return }
  if (event.key !== 'Tab') return
  const controls = [...(drawer.value?.querySelectorAll<HTMLElement>('button:not(:disabled), summary') ?? [])]
  if (event.shiftKey && document.activeElement === controls[0]) { event.preventDefault(); controls.at(-1)?.focus() }
  else if (!event.shiftKey && document.activeElement === controls.at(-1)) { event.preventDefault(); controls[0]?.focus() }
}
async function copyError(task: ManagedScheduledTask): Promise<void> {
  if (!task.lastError) return
  try { await navigator.clipboard.writeText(task.lastError); message.value = '错误详情已复制。' }
  catch { message.value = '无法复制错误详情。' }
}
function requestDelete(items: ManagedScheduledTask[]): void {
  if (loading.value || deleting.value) return
  pendingDelete.value = [...items]
  deleteError.value = ''
}
async function remove(): Promise<void> {
  const items = pendingDelete.value
  if (!items.length || deleting.value) return
  deleting.value = true
  deleteError.value = ''
  let removed = 0
  try {
    for (const task of items) {
      const key = taskKey(task)
      const result = await window.desktop.pluginTasks.remove(task.pluginId, task.code)
      if (!mounted) return
      if (!result.ok) { deleteError.value = result.error.message; return }
      tasks.value = tasks.value.filter(row => taskKey(row) !== key)
      pendingDelete.value = pendingDelete.value.filter(row => taskKey(row) !== key)
      if (inspectedKey.value === key) closeDrawer()
      if (result.data) removed++
    }
    message.value = removed ? `已删除 ${removed} 条任务记录。` : '任务已不存在，列表已更新。'
  } catch { if (mounted) deleteError.value = '删除失败，请重试。' }
  finally { if (mounted) deleting.value = false }
  await refresh()
}
</script>

<template>
  <section class="scheduled-tasks sec-stack" aria-label="插件定时任务">
    <header class="tasks-heading flex-row top">
      <div class="row-copy">
        <h1 class="page-h1">定时任务</h1>
        <p class="page-sub">查看插件的后台任务和执行结果。退出 WebTools 后停止调度。</p>
      </div>
      <div class="task-actions row-ctrl">
        <button type="button" class="wt-btn-ghost secondary-button" :disabled="loading || deleting || !completed.length" @click="requestDelete(completed)">清空已结束</button>
        <button type="button" class="secondary-button wt-btn-sec" :disabled="loading || deleting" @click="refresh"><RefreshCw :size="13" aria-hidden="true" />{{ loading ? '读取中…' : '刷新' }}</button>
      </div>
    </header>

    <p v-if="error" class="inline-error" role="alert">{{ error }}</p>
    <p v-if="message && !inspectedTask" class="task-feedback" role="status">{{ message }}</p>
    <p v-if="!loaded && loading" class="task-feedback" role="status">正在读取任务…</p>

    <template v-if="loaded">
      <div class="task-overview task-stat-grid" role="group" aria-label="按任务状态筛选">
        <button v-for="item in overview" :key="item.id" type="button" class="task-stat task-stat-card" :class="{ selected: filter === item.id, 'is-active': filter === item.id }" :aria-pressed="filter === item.id" @click="filter = filter === item.id ? 'all' : item.id">
          <div class="task-stat-top">
            <span>{{ item.name }}</span>
            <i class="status-dot" :class="[item.id, { 'is-zero': item.count === 0 }]" aria-hidden="true" />
          </div>
          <strong class="task-stat-num">{{ item.count }}</strong>
          <span class="task-stat-sub truncate">{{ item.sub }}</span>
        </button>
      </div>

      <div class="task-list-section">
        <div class="task-list-heading">
          <span>{{ filter === 'all' ? '全部任务（点击任一行在右侧查看详情与执行日志）' : `仅查看：${overview.find(item => item.id === filter)?.name}` }}</span>
          <button v-if="filter !== 'all'" type="button" class="link-action" @click="filter = 'all'">显示全部</button>
        </div>
        <div v-if="!visibleTasks.length" class="tasks-empty pd-empty-card">
          <Clock :size="22" aria-hidden="true" />
          <h2 class="row-title">{{ tasks.length ? '这个分类暂无记录' : '暂无定时任务' }}</h2>
          <p v-if="!tasks.length" class="sec-sub">从支持定时任务的插件创建任务，确认后会在这里显示。</p>
        </div>
        <ul v-else class="task-list pd-panel">
          <li v-for="task in visibleTasks" :key="taskKey(task)" class="task-row task-clean-row" :class="{ 'is-selected': inspectedKey === taskKey(task) }">
            <button type="button" class="task-inspect" @click="inspect(task, $event)">
              <span class="task-icon" aria-hidden="true">{{ task.pluginName.slice(0, 1) }}</span>
              <span class="task-row-name">
                <strong>{{ task.description }}</strong>
                <small>{{ task.pluginName }} · {{ task.schedule.kind === 'once' ? '一次性' : 'Cron' }}</small>
              </span>
              <span class="task-row-state">
                <span class="task-state" :class="taskBucket(task)"><i class="status-dot" aria-hidden="true" />{{ task.lastError && !task.running ? '执行异常' : scheduledTaskState(task, now) }}</span>
                <small class="wt-num">{{ scheduledTaskTime(task.enabled ? task.nextRunMs ?? task.lastRunMs : task.lastRunMs) }}</small>
              </span>
              <ChevronRight :size="15" aria-hidden="true" />
            </button>
            <button type="button" class="task-delete icon-button danger" :aria-label="`删除 ${task.description}`" title="删除任务" :disabled="loading || deleting" @click="requestDelete([task])"><Trash2 :size="14" aria-hidden="true" /></button>
          </li>
        </ul>
      </div>
    </template>

    <Teleport v-if="inspectedTask" :to="props.drawerTarget ?? 'body'" :disabled="!props.drawerTarget">
      <div class="task-drawer-overlay drawer-scrim" :class="{ 'in-manager': props.drawerTarget }" @click.self="closeDrawer">
        <section ref="drawer" class="task-drawer agent-drawer" role="dialog" aria-modal="true" aria-label="任务详情" @keydown="drawerKey">
          <header class="drawer-heading drawer-header">
            <div class="drawer-head-left">
              <span class="task-icon" aria-hidden="true">{{ inspectedTask.pluginName.slice(0, 1) }}</span>
              <div class="drawer-head-copy">
                <h2 class="truncate">{{ inspectedTask.description }}</h2>
                <p class="truncate">{{ inspectedTask.pluginName }} · {{ scheduledTaskState(inspectedTask, now) }}</p>
              </div>
            </div>
            <button type="button" class="icon-button drawer-close-btn" aria-label="关闭任务详情" @click="closeDrawer"><X :size="16" aria-hidden="true" /></button>
          </header>
          <div class="drawer-body">
            <div class="drawer-badges">
              <span class="pill-tag" :class="taskBucket(inspectedTask) === 'issues' ? 'task-pill-err' : 'task-pill-ok'">● {{ inspectedTask.lastError && !inspectedTask.running ? '执行异常' : scheduledTaskState(inspectedTask, now) }}</span>
              <span class="pill-tag wt-mono code-pill">{{ inspectedTask.code }}</span>
            </div>
            <div v-if="inspectedTask.lastError" class="task-error-box task-err-box">
              <div class="flex-row">
                <h3>最近错误</h3>
                <button type="button" class="wt-btn-ghost secondary-button" @click="copyError(inspectedTask)"><Copy :size="13" aria-hidden="true" />复制</button>
              </div>
              <p class="wt-mono">{{ inspectedTask.lastError }}</p>
            </div>
            <div class="task-detail-card wt-card">
              <h3 class="sec-h2">调度与统计</h3>
              <dl class="task-facts pd-kv-grid">
                <div><dt class="pd-kv-label">任务标识</dt><dd class="pd-kv-val wt-mono">{{ inspectedTask.code }}</dd></div>
                <div><dt class="pd-kv-label">调度规则</dt><dd class="pd-kv-val wt-mono">{{ scheduledTaskRule(inspectedTask) }}</dd></div>
                <div><dt class="pd-kv-label">下次与最近执行</dt><dd class="pd-kv-val wt-mono">{{ inspectedTask.enabled ? scheduledTaskTime(inspectedTask.nextRunMs) : '—' }}<br>{{ scheduledTaskTime(inspectedTask.lastRunMs) }}</dd></div>
                <div><dt class="pd-kv-label">完成次数</dt><dd class="pd-kv-val wt-num">成功 {{ inspectedTask.successes }} · 失败 {{ inspectedTask.failures }}</dd></div>
              </dl>
              <details class="task-identity">
                <summary>任务来源</summary>
                <p class="wt-mono">插件 ID：{{ inspectedTask.pluginId }}<br>功能 ID：{{ inspectedTask.featureId }}<br>创建于：{{ scheduledTaskTime(inspectedTask.createdAtMs) }}</p>
              </details>
            </div>
            <div class="task-detail-card wt-card">
              <h3 class="sec-h2">执行日志</h3>
              <p v-if="!inspectedTask.logs?.length" class="task-log-empty">暂无执行日志。</p>
              <ol v-else class="execution-list" aria-label="最近执行日志">
                <li v-for="(log, index) in scheduledTaskLogs(inspectedTask)" :key="`${log.executeAtMs}-${index}`">
                  <div class="execution-heading">
                    <time class="wt-mono" :datetime="new Date(log.executeAtMs).toISOString()">{{ scheduledTaskTime(log.executeAtMs) }}</time>
                    <strong :class="log.success ? 'task-ok' : 'task-error'">{{ log.success ? '成功' : '失败' }}</strong>
                    <span class="wt-num">耗时 {{ log.durationMs }} 毫秒</span>
                  </div>
                  <p v-if="log.error" class="task-error wt-mono">{{ log.error }}</p>
                </li>
              </ol>
            </div>
            <p v-if="message" class="task-feedback" role="status">{{ message }}</p>
          </div>
          <footer class="drawer-footer">
            <span>删除后将取消后续执行，并移除已保留的统计记录。</span>
            <button type="button" class="wt-btn-danger secondary-button" :disabled="loading || deleting" @click="requestDelete([inspectedTask])"><Trash2 :size="14" aria-hidden="true" />删除任务记录</button>
          </footer>
        </section>
      </div>
    </Teleport>
    <Teleport v-if="pendingDelete.length" to="body">
      <div class="tasks-confirmation"><DeleteConfirmationDialog :title="pendingDelete.length === 1 ? '删除定时任务？' : '清空已结束任务？'" :message="deleteMessage" :saving="deleting" :error="deleteError" @confirm="remove" @cancel="pendingDelete = []" /></div>
    </Teleport>
  </section>
</template>

<style scoped>
.scheduled-tasks {
  gap: 20px;
}

.task-feedback {
  margin: 0;
  font-size: 12.5px;
  color: var(--text-secondary);
}

/* ==================== Overview Stat Cards ==================== */
.task-stat-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(min(100%, 150px), 1fr));
  gap: 10px;
}

.task-stat-card {
  background: var(--bg-card);
  border: 1px solid var(--card-border);
  border-radius: var(--r-card);
  padding: 13px 15px;
  text-align: left;
  display: flex;
  flex-direction: column;
  gap: 6px;
  cursor: pointer;
  transition: background-color 140ms ease, border-color 140ms ease;
}

.task-stat-card:hover {
  background: var(--bg-hover);
}

.task-stat-card.selected,
.task-stat-card.is-active {
  border-color: var(--accent);
  background: var(--accent-soft);
}

.task-stat-top {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  width: 100%;
  font-size: 12px;
  color: var(--text-secondary);
}

.task-stat-num {
  font-size: 22px;
  font-weight: 700;
  line-height: 1.1;
  color: var(--text-primary);
  font-variant-numeric: tabular-nums;
}

.task-stat-sub {
  font-size: 11.5px;
  color: var(--text-muted);
}

.status-dot.active {
  background: var(--good);
}

.status-dot.issues {
  background: var(--danger);
}

.status-dot.completed {
  background: var(--good);
}

.status-dot.is-zero {
  background: var(--text-muted);
}

/* ==================== Task Main List ==================== */
.task-list-section {
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.task-list-heading {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  padding: 0 2px;
  font-size: 12px;
  color: var(--text-muted);
}

.task-list {
  padding: 0;
  margin: 0;
  list-style: none;
}

.task-clean-row {
  display: flex;
  align-items: center;
  min-width: 0;
  padding-right: 8px;
  border-bottom: 1px solid var(--divider);
  transition: background-color 120ms ease;
}

.task-clean-row:last-child {
  border-bottom: 0;
}

.task-clean-row:hover,
.task-clean-row:focus-within {
  background: var(--menu-hover);
}

.task-clean-row.is-selected {
  background: var(--accent-soft);
}

.task-inspect {
  flex: 1;
  display: flex;
  align-items: center;
  justify-content: flex-start;
  gap: 12px;
  min-width: 0;
  padding: 12px 8px 12px 16px;
  border: 0;
  background: none;
  color: var(--text-primary);
  text-align: left;
  cursor: pointer;
}

.task-icon {
  display: flex;
  width: 30px;
  height: 30px;
  flex: 0 0 30px;
  align-items: center;
  justify-content: center;
  border-radius: 8px;
  background: var(--accent-soft);
  color: var(--accent-text);
  font-size: 12.5px;
  font-weight: 700;
}

.task-row-name {
  flex: 1;
  min-width: 0;
}

.task-row-name strong,
.task-row-name small {
  display: block;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.task-row-name strong {
  font-size: 13.5px;
  font-weight: 500;
}

.task-row-name small {
  margin-top: 2px;
  color: var(--text-secondary);
  font-size: 12px;
}

.task-row-state {
  display: flex;
  flex-direction: column;
  align-items: flex-end;
  gap: 2px;
  text-align: right;
  flex-shrink: 0;
}

.task-state {
  display: inline-flex;
  gap: 6px;
  align-items: center;
  font-size: 12.5px;
  font-weight: 500;
  white-space: nowrap;
}

.task-state i {
  background: currentColor;
}

.task-state.active,
.task-state.completed {
  color: var(--good);
}

.task-state.issues {
  color: var(--danger);
}

.task-row-state small {
  color: var(--text-muted);
  font-size: 11.5px;
}

.task-delete {
  opacity: 0;
  transition: opacity 120ms ease;
}

.task-clean-row:hover .task-delete,
.task-clean-row:focus-within .task-delete {
  opacity: 1;
}

.tasks-empty h2 {
  margin: 4px 0 0;
}

.tasks-empty p {
  margin: 0;
}

/* ==================== Task Detail Drawer ==================== */
.task-drawer-overlay {
  position: fixed;
  inset: 0;
  z-index: 100;
  display: flex;
  justify-content: flex-end;
  background: var(--scrim);
  backdrop-filter: blur(2px);
}

.task-drawer-overlay.in-manager {
  position: absolute;
}

.task-drawer {
  width: min(470px, 100%);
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

.drawer-head-left {
  display: flex;
  align-items: center;
  gap: 12px;
  min-width: 0;
  flex: 1;
}

.drawer-head-left .task-icon {
  width: 36px;
  height: 36px;
  flex-basis: 36px;
  border-radius: 9px;
}

.drawer-head-copy {
  min-width: 0;
  flex: 1;
}

.drawer-head-copy h2 {
  margin: 0;
  font-size: 15.5px;
  font-weight: 600;
}

.drawer-head-copy p {
  margin: 2px 0 0;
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
  gap: 16px;
}

.drawer-badges {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 8px;
}

.code-pill {
  background: var(--bg-pill);
  color: var(--text-secondary);
}

.task-err-box {
  padding: 11px 13px;
  border-radius: var(--r-ctrl);
  background: rgba(239, 68, 68, 0.10);
  border: 1px solid rgba(239, 68, 68, 0.24);
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.task-err-box h3 {
  margin: 0;
  font-size: 12.5px;
  color: var(--danger);
}

.task-err-box p {
  margin: 0;
  font-size: 12px;
  color: var(--text-primary);
  overflow-wrap: anywhere;
}

.task-detail-card {
  padding: 15px 16px;
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.pd-kv-grid {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 12px 16px;
  margin: 0;
}

.pd-kv-label {
  font-size: 12px;
  color: var(--text-muted);
  margin-bottom: 3px;
}

.pd-kv-val {
  margin: 0;
  font-size: 12.5px;
  font-weight: 500;
  color: var(--text-primary);
  overflow-wrap: anywhere;
  line-height: 1.5;
}

.task-identity {
  padding-top: 10px;
  border-top: 1px solid var(--divider);
  font-size: 12px;
  color: var(--text-secondary);
}

.task-identity summary {
  width: fit-content;
  cursor: pointer;
}

.task-identity p {
  margin: 6px 0 0;
  line-height: 1.6;
  overflow-wrap: anywhere;
}

.task-log-empty {
  margin: 0;
  padding: 14px;
  border-radius: var(--r-ctrl);
  background: var(--bg-subcard);
  border: 1px solid var(--card-border);
  font-size: 12px;
  color: var(--text-muted);
  text-align: center;
}

.execution-list {
  list-style: none;
  padding: 0;
  margin: 0;
}

.execution-list li {
  padding-block: 8px;
  border-top: 1px solid var(--divider);
}

.execution-list li:first-child {
  border-top: 0;
  padding-top: 0;
}

.execution-heading {
  display: flex;
  flex-wrap: wrap;
  gap: 4px 10px;
  font-size: 12px;
  color: var(--text-secondary);
}

.task-ok {
  color: var(--good);
}

.task-error {
  margin: 4px 0 0;
  font-size: 12px;
  color: var(--danger);
  overflow-wrap: anywhere;
}

.drawer-footer {
  padding: 13px 20px;
  border-top: 1px solid var(--divider);
  background: var(--bg-drawer);
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-shrink: 0;
}

.drawer-footer span {
  font-size: 11.5px;
  color: var(--text-muted);
}

.tasks-confirmation :deep(.dialog-backdrop) {
  z-index: 110;
}

@media (max-width: 560px) {
  .task-row-state small {
    display: none;
  }
  .task-delete {
    opacity: 1;
  }
}
</style>
