import { Buffer } from 'node:buffer'
import { lstat, readFile, realpath } from 'node:fs/promises'
import { basename, dirname, isAbsolute, join, normalize, relative } from 'node:path'
import { NativeManagerRequestError, type NativeManagerEnvelope } from './native-manager-protocol.ts'
import { isLauncherPluginRef } from '../../src/shared/launcher-plugin-contracts.ts'
import type { PluginRef } from '../../src/shared/plugin-catalog-contracts.ts'
import { FEATURE_INVOCATION_MAX_BYTES, parseFeatureInvocationRequest, type FeatureInvocationRequest } from '../../src/shared/feature-invocation-contracts.ts'
import { parseFeatureResultControl, type FeatureResultControl } from '../../src/shared/feature-quick-result-contracts.ts'
import type { ClipboardHistoryEntry } from 'webtools-plugin-sdk/internal/web/protocol.mjs'

export type NativeManagerCommand =
  | { kind: 'focus-current-temporary-window' }
  | { kind: 'toggle-current-temporary-window' }
  | { kind: 'open-page'; requestId: string; section: 'favorites' | 'entries' | 'settings' | 'translate'; settingsSection?: 'super-panel' }
  | { kind: 'translation-prefill'; requestId: string; handoffRequestId: string; text: string; source?: 'launcher' | 'super-panel' }
  | { kind: 'shutdown-manager' }
  | { kind: 'open-plugin'; requestId: string; ref: PluginRef }
  | { kind: 'feature-invoke'; request: FeatureInvocationRequest }
  | { kind: 'feature-result-cancel'; binding: FeatureResultControl }
  | { kind: 'feature-queue-ownership'; active: boolean }
  | { kind: 'native-clipboard-changed'; entry: ClipboardHistoryEntry }

export function parseNativeManagerCommand(message: NativeManagerEnvelope): NativeManagerCommand {
  const payload = isRecord(message.payload) ? message.payload : null
  if (!payload) throw new NativeManagerRequestError('INVALID_NATIVE_COMMAND', 'Native Host sent an invalid Manager command.')
  if (message.type === 'focus-current-temporary-window') {
    if (Object.keys(payload).length !== 0) throw new NativeManagerRequestError('INVALID_NATIVE_COMMAND', 'Window focus takes no identity or arguments.')
    return { kind: 'focus-current-temporary-window' }
  }
  if (message.type === 'toggle-current-temporary-window') {
    if (Object.keys(payload).length !== 0) throw new NativeManagerRequestError('INVALID_NATIVE_COMMAND', 'Window toggle takes no identity or arguments.')
    return { kind: 'toggle-current-temporary-window' }
  }
  if (message.type === 'feature-result-cancel-v1') {
    const binding = parseFeatureResultControl(payload)
    if (!binding) throw new NativeManagerRequestError('INVALID_NATIVE_COMMAND', 'Invalid result cancellation.')
    return { kind: 'feature-result-cancel', binding }
  }
  if (message.type === 'feature-queue-ownership') {
    if (Object.keys(payload).length !== 1 || typeof payload.active !== 'boolean') throw new NativeManagerRequestError('INVALID_NATIVE_COMMAND', 'Invalid Feature queue ownership.')
    return { kind: 'feature-queue-ownership', active: payload.active }
  }
  if (message.type === 'open-plugin') {
    if (Object.keys(payload).length !== 2 || typeof payload.requestId !== 'string' || !payload.requestId || payload.requestId.length > 128 || !isLauncherPluginRef(payload.ref))
      throw new NativeManagerRequestError('INVALID_NATIVE_COMMAND', 'Native Host sent an invalid plugin reference.')
    return { kind: 'open-plugin', requestId: payload.requestId, ref: payload.ref }
  }
  if (message.type === 'feature-invoke') {
    const request = parseFeatureInvocationRequest(payload)
    if (!request || Buffer.byteLength(JSON.stringify(payload), 'utf8') > FEATURE_INVOCATION_MAX_BYTES)
      throw new NativeManagerRequestError('INVALID_FEATURE_INVOCATION', 'Native Host sent an invalid Feature invocation.')
    return { kind: 'feature-invoke', request }
  }
  if (message.type === 'open-page') {
    if (typeof payload.requestId !== 'string' || payload.requestId.length === 0 || payload.requestId.length > 128
      || !['favorites', 'entries', 'settings', 'translate'].includes(String(payload.section))) {
      throw new NativeManagerRequestError('INVALID_NATIVE_COMMAND', 'Native Host sent an invalid page request.')
    }
    if (payload.settingsSection !== undefined && (payload.section !== 'settings' || payload.settingsSection !== 'super-panel')) {
      throw new NativeManagerRequestError('INVALID_NATIVE_COMMAND', 'Native Host sent an invalid settings target.')
    }
    return { kind: 'open-page', requestId: payload.requestId, section: payload.section as 'favorites' | 'entries' | 'settings' | 'translate',
      ...(payload.settingsSection === 'super-panel' ? { settingsSection: 'super-panel' as const } : {}) }
  }
  if (message.type === 'translation-prefill') {
    if (typeof payload.requestId !== 'string' || payload.requestId.length === 0 || payload.requestId.length > 128
      || typeof payload.text !== 'string' || payload.text.length === 0 || payload.text.length > 20_000) {
      throw new NativeManagerRequestError('INVALID_NATIVE_COMMAND', 'Native Host sent invalid translation input.')
    }
    if (payload.source !== undefined && payload.source !== 'launcher' && payload.source !== 'super-panel')
      throw new NativeManagerRequestError('INVALID_NATIVE_COMMAND', 'Invalid translation entry surface.')
    return { kind: 'translation-prefill', requestId: payload.requestId, handoffRequestId: payload.requestId, text: payload.text,
      ...(payload.source ? { source: payload.source as 'launcher' | 'super-panel' } : {}) }
  }
  if (message.type === 'native-clipboard-changed-v1') {
    const entry = parseClipboardHistoryEntry(payload)
    if (!entry) throw new NativeManagerRequestError('INVALID_NATIVE_COMMAND', 'Native Host sent an invalid clipboard history event.')
    return { kind: 'native-clipboard-changed', entry }
  }
  if (message.type === 'shutdown-manager') return { kind: 'shutdown-manager' }
  throw new NativeManagerRequestError('UNSUPPORTED_NATIVE_COMMAND', 'Native Host sent an unsupported Manager command.')
}

function parseClipboardHistoryEntry(value: Record<string, unknown>): ClipboardHistoryEntry | null {
  if (!Number.isSafeInteger(value.seq) || (value.seq as number) < 1) return null
  if (value.kind !== 'text' && value.kind !== 'image' && value.kind !== 'files') return null
  if (!Number.isSafeInteger(value.capturedAt) || (value.capturedAt as number) < 0) return null
  // 与 SDK protocol.mjs 统一为 256 UTF-8 字节上限
  if (value.sourceApp !== undefined && (typeof value.sourceApp !== 'string' || Buffer.byteLength(value.sourceApp, 'utf8') > 256)) return null
  if (value.kind === 'text') {
    // 与 Rust/SDK 统一为 800_000 UTF-8 字节上限
    if (typeof value.text !== 'string' || Buffer.byteLength(value.text, 'utf8') > 800_000) return null
    return {
      seq: value.seq as number,
      kind: 'text',
      capturedAt: value.capturedAt as number,
      ...(typeof value.sourceApp === 'string' && value.sourceApp ? { sourceApp: value.sourceApp } : {}),
      text: value.text,
    }
  }
  if (value.kind === 'files') {
    if (!Array.isArray(value.paths) || value.paths.length === 0 || value.paths.length > 256
      || value.paths.some(item => typeof item !== 'string' || item.length === 0 || item.length > 4096)) return null
    return {
      seq: value.seq as number,
      kind: 'files',
      capturedAt: value.capturedAt as number,
      ...(typeof value.sourceApp === 'string' && value.sourceApp ? { sourceApp: value.sourceApp } : {}),
      paths: [...(value.paths as string[])],
    }
  }
  if (!Number.isSafeInteger(value.width) || (value.width as number) <= 0
    || !Number.isSafeInteger(value.height) || (value.height as number) <= 0) return null
  return {
    seq: value.seq as number,
    kind: 'image',
    capturedAt: value.capturedAt as number,
    ...(typeof value.sourceApp === 'string' && value.sourceApp ? { sourceApp: value.sourceApp } : {}),
    width: value.width as number,
    height: value.height as number,
  }
}

/**
 * 解析并严格校验剪贴板历史托管图片路径：
 * 1. fileName 必须为纯数字 PNG 或预生成缩略图名（`<digits>.png` 或 `<digits>.thumb.png`，禁止路径分隔符与穿越）；
 * 2. 若 Rust 宿主返回了 imagesDir（用于隔离/开发 profile 与生产目录精准对齐），
 *    仅放行绝对路径、无控制字符、无 `..` 且以 `clipboard-history/images` 结尾的目录；
 * 3. 未返回 imagesDir（旧宿主）时回退至当前 Electron userData 下的 `clipboard-history/images`。
 */
export function resolveClipboardHistoryImagePath(
  meta: { fileName?: unknown; imagesDir?: unknown } | null | undefined,
  fallbackUserDataDir: string,
): string | null {
  if (!meta || typeof meta.fileName !== 'string') return null
  if (!/^\d{1,20}(?:\.thumb)?\.png$/.test(meta.fileName)) return null
  let imagesDir: string
  if (meta.imagesDir === undefined || meta.imagesDir === null) {
    if (!fallbackUserDataDir || !isAbsolute(fallbackUserDataDir)) return null
    imagesDir = join(fallbackUserDataDir, 'clipboard-history', 'images')
  } else {
    if (typeof meta.imagesDir !== 'string' || !meta.imagesDir || /[\u0000-\u001f\u007f]/.test(meta.imagesDir)) return null
    if (!isAbsolute(meta.imagesDir)) return null
    if (meta.imagesDir.split(/[\\/]+/).includes('..')) return null
    const cleaned = normalize(meta.imagesDir).replace(/[\\/]+$/, '')
    if (basename(cleaned).toLowerCase() !== 'images') return null
    if (basename(dirname(cleaned)).toLowerCase() !== 'clipboard-history') return null
    imagesDir = cleaned
  }
  return join(imagesDir, meta.fileName)
}

export const CLIPBOARD_HISTORY_IMAGE_MAX_BYTES = 12 * 1024 * 1024
const PNG_SIGNATURE = Buffer.from([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A])

/**
 * 安全读取剪贴板历史托管 PNG 图片字节：
 * 1. 先按规则解析并锁定受管 imagesDir 与纯数字文件名；
 * 2. 读盘前执行 lstat，必须为普通文件且非符号链接；
 * 3. 校验 realpath 仍严格位于受管 imagesDir 内；
 * 4. stat.size 为 0 或超过 12 MB 时直接返回 null（绝不读盘）；
 * 5. 读入后校验 PNG 8 字节魔数 `89 50 4E 47 0D 0A 1A 0A`。
 */
export async function readSafeClipboardHistoryImageBytes(
  meta: { fileName?: unknown; imagesDir?: unknown } | null | undefined,
  fallbackUserDataDir: string,
): Promise<Buffer | null> {
  const imagePath = resolveClipboardHistoryImagePath(meta, fallbackUserDataDir)
  if (!imagePath) return null
  const imagesDir = dirname(imagePath)
  let info: Awaited<ReturnType<typeof lstat>>
  try {
    info = await lstat(imagePath)
  } catch {
    return null
  }
  if (!info.isFile() || info.isSymbolicLink()) return null
  let realImagesDir: string
  let realImagePath: string
  try {
    ;[realImagesDir, realImagePath] = await Promise.all([realpath(imagesDir), realpath(imagePath)])
  } catch {
    return null
  }
  const rel = relative(realImagesDir, realImagePath)
  if (!rel || rel.startsWith('..') || isAbsolute(rel) || /[\\/]/.test(rel)) return null
  if (dirname(realImagePath).toLowerCase() !== realImagesDir.toLowerCase()) return null
  if (info.size === 0 || info.size > CLIPBOARD_HISTORY_IMAGE_MAX_BYTES) return null
  let bytes: Buffer
  try {
    bytes = await readFile(realImagePath)
  } catch {
    return null
  }
  if (bytes.length < PNG_SIGNATURE.length || bytes.length > CLIPBOARD_HISTORY_IMAGE_MAX_BYTES) return null
  if (!bytes.subarray(0, PNG_SIGNATURE.length).equals(PNG_SIGNATURE)) return null
  return bytes
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}
