import { spawn } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { mkdir, open, readdir, stat, unlink } from 'node:fs/promises'
import { join } from 'node:path'
import type { BrowserWindow } from 'electron'

const maxBytes = 20 * 1024 * 1024
const maxAge = 30 * 60_000
const captureName = /^region-[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}\.png$/
type Owner = Pick<BrowserWindow, 'isVisible' | 'isFocused' | 'isDestroyed' | 'hide' | 'show' | 'showInactive' | 'focus'>
export interface RegionSelectOptions {
  readonly interactionBudgetMs?: number
  readonly onInteractionStarted?: () => void
  readonly onSelectionConfirmed?: () => void
  readonly onCancelled?: () => void
  /** 仅当显式兼容无 V2 控制帧的旧版 NativeHost 时允许走 V1 路径；收到任何 V2 控制帧后永不降级。 */
  readonly allowLegacyV1?: boolean
  /** 仅限宿主内部测试覆盖子进程参数，默认固定为 ['--capture-region']。 */
  readonly args?: readonly string[]
}
type Select = (signal?: AbortSignal, options?: RegionSelectOptions) => Promise<Buffer | null>

function dimensions(png: Buffer) {
  if (png.length < 57 || png.length > maxBytes || png.readBigUInt64BE() !== 0x89504e470d0a1a0an
    || png.readUInt32BE(8) !== 13 || png.toString('ascii',12,16) !== 'IHDR'
    || png.subarray(-12).toString('hex') !== '0000000049454e44ae426082') throw new Error('INVALID_CAPTURE')
  const width = png.readUInt32BE(16)
  const height = png.readUInt32BE(20)
  if (!width || !height || Math.max(width, height) > 16_384 || width * height > 67_108_864) {
    throw new Error('INVALID_CAPTURE_SIZE')
  }
  return { width, height }
}

async function removeOwned(file: string) {
  try { await unlink(file) }
  catch (error) { if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error }
}

// Host-internal. Call only after foreground gesture and capability checks.
// No path, coordinates or command-line arguments originate in a plugin.
export class NativeRegionCapture {
  private busy = false
  constructor(private readonly directory: string, private readonly select: Select) {}

  async sweep() {
    const entries = await readdir(this.directory, { withFileTypes: true }).catch(error => {
      if (error.code === 'ENOENT') return []
      throw error
    })
    for (const entry of entries) {
      if (!entry.isFile() || !captureName.test(entry.name)) continue
      const file = join(this.directory, entry.name)
      const info = await stat(file).catch(() => null)
      if (info && Date.now() - info.mtimeMs > maxAge) await removeOwned(file)
    }
  }

  async capture({
    signal,
    hideWindow: owner,
    interactionBudgetMs,
    onInteractionStarted,
    onSelectionConfirmed,
    onCancelled,
  }: {
    signal?: AbortSignal
    hideWindow?: Owner
    interactionBudgetMs?: number
    onInteractionStarted?: () => void
    onSelectionConfirmed?: () => void
    onCancelled?: () => void
  }) {
    if (this.busy) throw new Error('CAPTURE_BUSY')
    const cancelled = { status: 'cancelled' } as const
    if (signal?.aborted) return cancelled
    this.busy = true
    try {
      const hide = owner && !owner.isDestroyed() && owner.isVisible()
      const focus = hide && owner.isFocused()
      let png: Buffer | null
      let cancelledByEvent = false
      try {
        if (hide) owner.hide()
        png = await this.select(signal, {
          interactionBudgetMs,
          onInteractionStarted,
          onSelectionConfirmed: () => {
            if (cancelledByEvent) return
            onSelectionConfirmed?.()
          },
          onCancelled: () => {
            if (cancelledByEvent) return
            cancelledByEvent = true
            onCancelled?.()
          },
        })
      } finally {
        if (hide && !owner.isDestroyed()) {
          if (focus) { owner.show(); owner.focus() }
          else owner.showInactive()
        }
      }
      if (cancelledByEvent && png !== null) {
        throw new Error('CAPTURE_PROTOCOL_ERROR')
      }
      if (signal?.aborted || png === null) return cancelled
      const size = dimensions(png)
      const captureId = randomUUID()
      await mkdir(this.directory, { recursive: true })
      const filePath = join(this.directory, 'region-' + captureId + '.png')
      const handle = await open(filePath, 'wx', 0o600)
      try {
        try { await handle.writeFile(png) } finally { await handle.close() }
      } catch (error) {
        await removeOwned(filePath)
        throw error
      }
      if (signal?.aborted) {
        await removeOwned(filePath)
        return cancelled
      }
      const expiry = setTimeout(() => { void removeOwned(filePath).catch(() => {}) }, maxAge)
      expiry.unref()
      return { status: 'captured', captureId, filePath, ...size, async release() {
        await removeOwned(filePath)
        clearTimeout(expiry)
      } } as const
    } finally {
      this.busy = false
    }
  }
}

const CONTROL_EVENT_PREFIX = 'WT_REGION_EVT_V2:'

export function selectNativeRegion(
  executable: string,
  signal?: AbortSignal,
  options?: RegionSelectOptions,
): Promise<Buffer | null> {
  if (signal?.aborted) return Promise.resolve(null)
  const interactionBudgetMs = options?.interactionBudgetMs !== undefined
    ? Math.max(1_000, Math.min(165_000, Math.floor(options.interactionBudgetMs)))
    : 165_000
  const hardChildTimeoutMs = Math.min(175_000, interactionBudgetMs + 10_000)

  return new Promise((resolve, reject) => {
    // stdout 仅用于传输纯净 PNG 字节；stderr 专用于严格结构化控制帧，二者绝不混杂。
    const child = spawn(executable, options?.args ? [...options.args] : ['--capture-region'], { windowsHide: true, stdio: ['pipe', 'pipe', 'pipe'] })
    const chunks: Buffer[] = []
    let bytes = 0
    let failure: Error | undefined
    let protocolMode: 'unknown' | 'v2' = 'unknown'
    let controlPhase: 'idle' | 'started' | 'confirmed' | 'completed' | 'cancelled' = 'idle'
    let protocolViolation = false
    let stderrBuf = ''
    const stop = () => { child.kill() }
    const fail = (err: Error) => { failure ??= err; stop() }
    const markProtocolViolation = () => {
      protocolViolation = true
      stop()
    }
    const handleControlLine = (rawLine: string) => {
      const line = rawLine.trim()
      if (!line.startsWith(CONTROL_EVENT_PREFIX)) return
      protocolMode = 'v2'
      if (protocolViolation) return
      const evt = line.slice(CONTROL_EVENT_PREFIX.length)
      if (evt === 'INTERACTION_STARTED') {
        if (controlPhase === 'idle') {
          controlPhase = 'started'
          options?.onInteractionStarted?.()
        } else if (controlPhase === 'started') {
          // 同阶段重复事件幂等去重，不重复触发回调
        } else {
          markProtocolViolation()
        }
      } else if (evt === 'SELECTION_CONFIRMED') {
        if (controlPhase === 'started') {
          controlPhase = 'confirmed'
          options?.onSelectionConfirmed?.()
        } else if (controlPhase === 'confirmed') {
          // 同阶段重复事件幂等去重
        } else {
          // idle 跳步、cancelled 后确认或 completed 后重发均属非法序列
          markProtocolViolation()
        }
      } else if (evt === 'CAPTURE_COMPLETED') {
        if (controlPhase === 'confirmed') {
          controlPhase = 'completed'
        } else if (controlPhase === 'completed') {
          // 同阶段重复事件幂等去重
        } else {
          markProtocolViolation()
        }
      } else if (evt === 'CANCELLED') {
        if (controlPhase === 'idle' || controlPhase === 'started') {
          controlPhase = 'cancelled'
          options?.onCancelled?.()
        } else if (controlPhase === 'cancelled') {
          // 同阶段重复事件幂等去重
        } else {
          markProtocolViolation()
        }
      } else {
        // 拒绝任何未知协议事件
        markProtocolViolation()
      }
    }
    const timeout = setTimeout(() => fail(new Error('CAPTURE_TIMEOUT')), hardChildTimeoutMs)
    signal?.addEventListener('abort', stop, { once: true })
    child.once('error', err => { failure ??= err })
    child.stdin.on('error', fail)
    child.stdout.on('error', fail)
    child.stderr.on('error', () => {})
    child.stderr.setEncoding('utf8')
    child.stderr.on('data', (chunk: string) => {
      stderrBuf += chunk
      if (stderrBuf.length > 8192) stderrBuf = stderrBuf.slice(-8192)
      let newlineIdx = stderrBuf.indexOf('\n')
      while (newlineIdx !== -1) {
        const line = stderrBuf.slice(0, newlineIdx)
        stderrBuf = stderrBuf.slice(newlineIdx + 1)
        handleControlLine(line)
        newlineIdx = stderrBuf.indexOf('\n')
      }
    })
    child.stdout.on('data', (chunk: Buffer) => {
      bytes += chunk.length
      if (bytes > maxBytes) fail(new Error('CAPTURE_TOO_LARGE'))
      else chunks.push(chunk)
    })
    child.once('close', code => {
      clearTimeout(timeout)
      signal?.removeEventListener('abort', stop)
      // 流关闭后处理 stderr 尾部未带换行的残留帧，再统一核对状态、退出码和 stdout 字节
      if (stderrBuf.trim().length > 0) {
        handleControlLine(stderrBuf)
        stderrBuf = ''
      }
      if (signal?.aborted) {
        resolve(null)
        return
      }
      if (protocolViolation) {
        reject(new Error('CAPTURE_PROTOCOL_ERROR'))
        return
      }
      if (failure || code !== 0) {
        reject(failure ?? new Error('CAPTURE_FAILED'))
        return
      }
      if (protocolMode === 'v2') {
        if (controlPhase === 'cancelled') {
          // 取消是不可逆终态：若取消后 stdout 仍出现任何字节，直接判定协议违例，绝不返回图片
          if (bytes > 0) reject(new Error('CAPTURE_PROTOCOL_ERROR'))
          else resolve(null)
          return
        }
        if (controlPhase === 'completed' && bytes > 0) {
          resolve(Buffer.concat(chunks, bytes))
          return
        }
        // 缺少必要帧（如缺 SELECTION_CONFIRMED 或缺 CAPTURE_COMPLETED 或缺图），严禁降级为旧协议
        reject(new Error('CAPTURE_PROTOCOL_ERROR'))
        return
      }
      // 完全未收到任何 V2 控制帧时的明确边界：空输出视为取消；非空仅在显式允许 legacy V1 时放行
      if (bytes === 0) {
        resolve(null)
        return
      }
      if (options?.allowLegacyV1) {
        options.onSelectionConfirmed?.()
        resolve(Buffer.concat(chunks, bytes))
        return
      }
      reject(new Error('CAPTURE_PROTOCOL_ERROR'))
    })
    // Keep the pipe open so the overlay observes a host crash.
    child.stdin.write(`WT_REGION_V2:${interactionBudgetMs}\n`)
  })
}
