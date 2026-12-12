import assert from 'node:assert/strict'
import test from 'node:test'
import { summarize } from './summarize-plugin-startup.mjs'

test('separates first plugin open, pool resume and process restarts without mixing clocks', () => {
  const activation = (requestId, unixMs) => ({ stage: 'activation', requestId, unixMs, monotonicMs: 99999 })
  const rows = []
  const request = (id, start, time, path, outcome = 'opened') => {
    for (const [stage, ms] of [[path, 0], ['plugin-prepare-show-start', 1], ['plugin-prepare-show-done', 11],
      ['target-window-presented', 12], ['plugin-window-' + outcome, 15]]) {
      rows.push({ requestId: id, processId: 3, processStartedUnixMs: start, pluginId: 'example',
        entry: 'launcher', stage, unixMs: time + ms, monotonicMs: time - start + ms })
    }
  }
  request('a', 110, 210, 'browser-window-create-start')
  request('b', 110, 320, 'plugin-warm-pool-resumed')
  request('c', 450, 500, 'browser-window-create-start', 'cancelled')
  request('d', 450, 600, 'browser-window-create-start')
  const groups = summarize([activation('a', 100), activation('b', 300), activation('c', 480), activation('d', 640)], rows)
  const cold = groups.find(g => g.process === 'cold')
  assert.equal(cold.firstPluginOpen, true)
  assert.equal(cold.visibleMs.median, 122)
  assert.equal(cold.prepareMs.p95, 10)
  const pool = groups.find(g => g.path === 'pool')
  assert.equal(pool.process, 'running')
  assert.equal(pool.firstPluginOpen, false)
  assert.equal(pool.opened, 1)
  const fresh = groups.find(g => g.process === 'running' && g.path === 'new')
  assert.equal(fresh.cancelled, 1)
  assert.equal(fresh.firstPluginOpen, true)
  assert.equal(fresh.clockErrors, 1)
  assert.equal(fresh.visibleMs.count, 0)
})

test('reports median and nearest-rank p95 for 30 successful samples', () => {
  const rows = Array.from({ length: 30 }, (_, i) => [
    { stage: 'plugin-warm-pool-resumed', monotonicMs: 0 },
    { stage: 'plugin-prepare-show-start', monotonicMs: 10 },
    { stage: 'plugin-prepare-show-done', monotonicMs: 11 + i },
    { stage: 'plugin-window-opened', monotonicMs: 42 },
  ].map(row => ({ ...row, processId: 1, processStartedUnixMs: 100, pluginId: 'sample', requestId: String(i) }))).flat()
  const [group] = summarize([], rows)
  assert.deepEqual(group.prepareMs, { count: 30, median: 15.5, p95: 29 })
  assert.equal(group.process, 'unknown')
})
