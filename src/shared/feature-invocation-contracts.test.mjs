import assert from 'node:assert/strict'
import test from 'node:test'
import { parseFeatureInvocationRequest, parseFeatureInvocationResult } from './feature-invocation-contracts.ts'

const requestId = '6528d127-0182-4a60-9e4b-8c89070c50f0'
const ref = { pluginId: 'org.example.private-notes', featureId: 'legacy-manager-page' }
test('panel dismissal is an optional completed-only Host disposition with an exact true value', () => {
  const value = { requestId, status: 'completed', reasonCode: 'completed', dismissPanel: true }
  assert.deepEqual(parseFeatureInvocationResult(value), value)
  for (const bad of [{ ...value, dismissPanel: false }, { ...value, dismissPanel: 'true' },
    { ...value, status: 'accepted', reasonCode: 'accepted' }, { ...value, status: 'cancelled', reasonCode: 'cancelled' },
    { ...value, status: 'failed', reasonCode: 'command-failed' }, { ...value, text: 'must not leak selection' }]) {
    assert.equal(parseFeatureInvocationResult(bad), null)
  }
})
test('typed Launcher context preserves exact text, clipboard, selected-text and files while rejecting forged payload, excess and malformed timestamp', () => {
  const context = { type: 'text', source: 'launcher-input', text: ' 中文 exact 😀 ', capturedAtUnixMs: 123456 }
  const value = { requestId, ref, source: 'launcher', context }
  assert.deepEqual(parseFeatureInvocationRequest(value), value)
  assert.deepEqual(parseFeatureInvocationRequest({ ...value, context: { ...context, source: 'clipboard' } }), { ...value, context: { ...context, source: 'clipboard' } })
  assert.deepEqual(parseFeatureInvocationRequest({ ...value, context: { ...context, source: 'selected-text' } }), { ...value, context: { ...context, source: 'selected-text' } })
  const filesContext = { type: 'files', source: 'explorer-selection', items: [{ kind: 'file', path: 'D:\\demo.png' }], capturedAtUnixMs: 123456 }
  assert.deepEqual(parseFeatureInvocationRequest({ requestId, ref, source: 'launcher', context: filesContext }), { requestId, ref, source: 'launcher', context: filesContext })
  for (const bad of [{ ...context, pluginId: 'forged' }, { ...context, text: 'x'.repeat(301) },
    { ...context, capturedAtUnixMs: -1 }, { ...context, capturedAtUnixMs: Infinity }]) {
    assert.equal(parseFeatureInvocationRequest({ ...value, context: bad }), null)
  }
  assert.ok(parseFeatureInvocationRequest({ ...value, context: { ...context, text: 'x'.repeat(300) } }))
})

test('Feature invocation request accepts bounded closed launcher and Super Panel requests', () => {
  assert.deepEqual(parseFeatureInvocationRequest({ requestId, ref, source: 'launcher' }), { requestId, ref, source: 'launcher' })
  assert.deepEqual(parseFeatureInvocationRequest({ requestId, ref, source: 'super-panel' }), { requestId, ref, source: 'super-panel' })
  for (const value of [
    null,
    { requestId: 'not-a-uuid', ref, source: 'launcher' },
    { requestId, ref, source: 'unsupported' },
    { requestId, ref: { ...ref, pageId: 'home' }, source: 'launcher' },
    { requestId, ref, source: 'launcher', pageId: 'home' },
    { requestId, ref: { pluginId: 'webtools.translation', featureId: 'translate-text', path: 'C:\\secret' }, source: 'launcher' },
  ]) assert.equal(parseFeatureInvocationRequest(value), null)

  assert.equal(parseFeatureInvocationRequest({ requestId, ref: { pluginId: 'a'.repeat(5000), featureId: 'legacy-manager-page' }, source: 'launcher' }), null)
})

test('Feature invocation response has bounded status-specific reason codes and exact correlation', () => {
  assert.deepEqual(parseFeatureInvocationResult({ requestId, status: 'accepted', reasonCode: 'accepted' }), {
    requestId, status: 'accepted', reasonCode: 'accepted',
  })
  assert.deepEqual(parseFeatureInvocationResult({ requestId, status: 'rejected', reasonCode: 'plugin-disabled' }), {
    requestId, status: 'rejected', reasonCode: 'plugin-disabled',
  })
  assert.deepEqual(parseFeatureInvocationResult({ requestId, status: 'failed', reasonCode: 'manager-timeout' }), {
    requestId, status: 'failed', reasonCode: 'manager-timeout',
  })
  for (const value of [
    { requestId: 'bad', status: 'accepted', reasonCode: 'accepted' },
    { requestId, status: 'accepted', reasonCode: 'plugin-disabled' },
    { requestId, status: 'rejected', reasonCode: 'manager-timeout' },
    { requestId, status: 'failed', reasonCode: 'plugin-disabled' },
    { requestId, status: 'accepted', reasonCode: 'accepted', message: 'extra' },
  ]) assert.equal(parseFeatureInvocationResult(value), null)
})

test('activeWindow accepts optional currentFolder and currentBrowserUrl while rejecting malformed or forged fields', () => {
  const baseWindow = {
    processName: 'explorer.exe',
    className: 'CabinetWClass',
    title: '新建文件夹',
    pid: 4242,
    rect: { x: 100, y: 120, width: 1280, height: 800 },
  }
  const dirContext = {
    type: 'directories',
    source: 'explorer-selection',
    items: [{ kind: 'directory', path: 'D:\\SystemDefault\\Desktop\\新建文件夹' }],
    capturedAtUnixMs: 123456,
  }
  const filesContext = {
    type: 'files',
    source: 'explorer-selection',
    items: [
      { kind: 'file', path: 'D:\\SystemDefault\\Desktop\\新建文件夹\\1.txt' },
      { kind: 'file', path: 'D:\\SystemDefault\\Desktop\\新建文件夹\\1 - 副本.txt' },
    ],
    capturedAtUnixMs: 123456,
  }

  // 资源管理器空白处（目录上下文 + activeWindow.currentFolder）
  const explorerEmptyReq = {
    requestId,
    ref,
    source: 'super-panel',
    context: dirContext,
    activeWindow: { ...baseWindow, currentFolder: 'D:\\SystemDefault\\Desktop\\新建文件夹' },
  }
  assert.deepEqual(parseFeatureInvocationRequest(explorerEmptyReq), explorerEmptyReq)

  // 资源管理器多选文件（文件上下文 + activeWindow.currentFolder）
  const explorerFilesReq = {
    requestId,
    ref,
    source: 'super-panel',
    context: filesContext,
    activeWindow: { ...baseWindow, currentFolder: 'D:\\SystemDefault\\Desktop\\新建文件夹' },
  }
  assert.deepEqual(parseFeatureInvocationRequest(explorerFilesReq), explorerFilesReq)

  // 浏览器前景窗口（带已脱敏无 query/hash 的 currentBrowserUrl）
  const browserReq = {
    requestId,
    ref,
    source: 'super-panel',
    activeWindow: {
      ...baseWindow,
      processName: 'msedge.exe',
      className: 'Chrome_WidgetWin_1',
      title: 'Docs',
      currentBrowserUrl: 'https://example.com/docs/guide',
    },
  }
  assert.deepEqual(parseFeatureInvocationRequest(browserReq), browserReq)

  // 拒绝越界、带 query/hash、控制字符、未知字段
  for (const badWindow of [
    { ...baseWindow, currentFolder: 123 },
    { ...baseWindow, currentFolder: 'D:\\bad\npath' },
    { ...baseWindow, currentFolder: 'a'.repeat(1025) },
    { ...baseWindow, currentBrowserUrl: 'https://example.com/docs?token=secret' },
    { ...baseWindow, currentBrowserUrl: 'https://example.com/docs#section' },
    { ...baseWindow, currentBrowserUrl: 'https://example.com/' + 'a'.repeat(2040) },
    { ...baseWindow, unexpected: true },
  ]) {
    assert.equal(parseFeatureInvocationRequest({ requestId, ref, source: 'super-panel', activeWindow: badWindow }), null)
  }
})
