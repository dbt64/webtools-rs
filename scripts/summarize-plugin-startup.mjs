import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { pathToFileURL } from 'node:url'

function stats(values) {
  values.sort((a, b) => a - b)
  const count = values.length
  if (!count) return { count }
  const median = (values[Math.floor((count - 1) / 2)] + values[Math.floor(count / 2)]) / 2
  return { count, median, p95: values[Math.ceil(count * 0.95) - 1] }
}

// Use the Electron clock for local stages. Only compare wall time across processes.
export function summarize(launcher, electron) {
  const activations = new Map(launcher.filter(row => row.stage === 'activation').map(row => [row.requestId, row]))
  const requests = new Map()
  const opened = new Set()
  for (const row of electron) {
    if (!row.requestId || !row.pluginId) continue
    const plugin = JSON.stringify([row.processId, row.processStartedUnixMs, row.pluginId])
    const key = JSON.stringify([plugin, row.requestId])
    if (!requests.has(key)) requests.set(key, { first: !opened.has(plugin), stages: new Map() })
    const sample = requests.get(key)
    sample.stages.set(row.stage, row)
    if (row.stage === 'plugin-window-opened') opened.add(plugin)
  }
  const groups = new Map()
  for (const { first, stages } of requests.values()) {
    const row = stages.values().next().value
    const path = stages.has('plugin-warm-pool-resumed') ? 'pool' : stages.has('plugin-existing-window') ? 'existing'
      : stages.has('browser-window-create-start') ? 'new' : undefined
    const status = ['opened', 'cancelled', 'failed'].find(s => stages.has('plugin-window-' + s))
    if (!path && !status) continue
    const activation = activations.get(row.requestId)
    const process = !activation || !Number.isFinite(row.processStartedUnixMs) ? 'unknown'
      : row.processStartedUnixMs > activation.unixMs ? 'cold' : 'running'
    const dimensions = { pluginId: row.pluginId, entry: row.entry, process, path: path ?? 'unknown',
      firstPluginOpen: path === 'existing' || path === 'pool' ? false : first }
    const key = JSON.stringify(dimensions)
    if (!groups.has(key)) groups.set(key, { ...dimensions, opened: 0, cancelled: 0, failed: 0, incomplete: 0,
      clockErrors: 0, visibleMs: [], openedMs: [], prepareMs: [], shellMs: [] })
    const group = groups.get(key)
    group[status ?? 'incomplete']++
    if (status !== 'opened') continue
    const duration = (start, end, values) => {
      const ms = stages.get(end)?.monotonicMs - stages.get(start)?.monotonicMs
      if (Number.isFinite(ms) && ms >= 0) values.push(ms)
    }
    duration('plugin-prepare-show-start', 'plugin-prepare-show-done', group.prepareMs)
    duration('browser-window-create-start', 'browser-window-created', group.shellMs)
    if (!activation) continue
    const visible = stages.get('target-window-presented')?.unixMs - activation.unixMs
    const end = stages.get('plugin-window-opened').unixMs - activation.unixMs
    if (visible < 0 || end < 0 || visible > end) { group.clockErrors++; continue }
    if (Number.isFinite(visible)) group.visibleMs.push(visible)
    if (Number.isFinite(end)) group.openedMs.push(end)
  }
  return [...groups.values()].map(group => ({ ...group, visibleMs: stats(group.visibleMs),
    openedMs: stats(group.openedMs), prepareMs: stats(group.prepareMs), shellMs: stats(group.shellMs) }))
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const directory = process.argv[2]
  if (!directory) throw new Error('Usage: node scripts/summarize-plugin-startup.mjs <trace-directory>')
  const read = name => readFileSync(join(directory, name), 'utf8').split(/\r?\n/).filter(Boolean).map(line => JSON.parse(line))
  console.log(JSON.stringify(summarize(read('launcher-startup.jsonl'), read('electron-startup.jsonl')), null, 2))
}
