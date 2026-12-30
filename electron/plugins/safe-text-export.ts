import { createHash, randomUUID } from 'node:crypto'
import { link, lstat, open, readFile, rename, unlink } from 'node:fs/promises'
import { basename, dirname, join } from 'node:path'
import { SAVE_TEXT_MAX_BYTES, validateSuggestedTextFilename, type SaveTextFailureCode, type SaveTextResult } from 'webtools-plugin-sdk/internal/web/capability-methods.mjs'

const LOCAL_DRIVE_PATH = /^[a-z]:[\\/]/i
const MAX_HASH_FINGERPRINT_BYTES = 64 * 1024 * 1024
const MAX_TEMP_CLEANUP_ATTEMPTS = 3
const TEMP_CLEANUP_RETRY_DELAYS_MS = [20, 60] as const

export type TempCleanupPhase = 'post-commit' | 'pre-commit-abort' | 'pre-commit-error'

export type SanitizedCleanupErrorCode =
  | 'EBUSY'
  | 'EPERM'
  | 'EACCES'
  | 'EROFS'
  | 'EAGAIN'
  | 'EMFILE'
  | 'ENFILE'
  | 'EISDIR'
  | 'ENOTDIR'
  | 'EINVAL'
  | 'UNEXPECTED_TYPE'
  | 'IDENTITY_MISMATCH'
  | 'IDENTITY_UNAVAILABLE'
  | 'UNKNOWN'

export interface TempCleanupDiagnostic {
  readonly phase: TempCleanupPhase
  readonly code: SanitizedCleanupErrorCode
  readonly attempts: number
  readonly maxAttempts: number
  readonly tempFileMayRemain: true
}

interface TempFileIdentity {
  readonly dev: bigint
  readonly ino: bigint
}

const SANITIZED_CLEANUP_CODES = new Set<SanitizedCleanupErrorCode>([
  'EBUSY',
  'EPERM',
  'EACCES',
  'EROFS',
  'EAGAIN',
  'EMFILE',
  'ENFILE',
  'EISDIR',
  'ENOTDIR',
  'EINVAL',
  'UNEXPECTED_TYPE',
  'IDENTITY_MISMATCH',
  'IDENTITY_UNAVAILABLE',
  'UNKNOWN',
])

function extractReliableFileIdentity(st: unknown): TempFileIdentity | null {
  if (!st || typeof st !== 'object') return null
  const rec = st as {
    dev?: unknown
    ino?: unknown
    isFile?: () => boolean
    isSymbolicLink?: () => boolean
  }
  if (typeof rec.isSymbolicLink === 'function' && rec.isSymbolicLink()) return null
  if (typeof rec.isFile === 'function' && !rec.isFile()) return null
  const dev = typeof rec.dev === 'bigint'
    ? rec.dev
    : typeof rec.dev === 'number' && Number.isSafeInteger(rec.dev)
      ? BigInt(rec.dev)
      : null
  const ino = typeof rec.ino === 'bigint'
    ? rec.ino
    : typeof rec.ino === 'number' && Number.isSafeInteger(rec.ino)
      ? BigInt(rec.ino)
      : null
  if (dev === null || ino === null || ino <= 0n) return null
  return { dev, ino }
}

export function formatSanitizedCleanupWarning(diagnostic: TempCleanupDiagnostic): string {
  const phase = diagnostic.phase === 'post-commit'
    || diagnostic.phase === 'pre-commit-abort'
    || diagnostic.phase === 'pre-commit-error'
    ? diagnostic.phase
    : 'pre-commit-error'
  const code = SANITIZED_CLEANUP_CODES.has(diagnostic.code) ? diagnostic.code : 'UNKNOWN'
  const attempts = Number.isInteger(diagnostic.attempts) && diagnostic.attempts >= 0 ? diagnostic.attempts : 0
  const maxAttempts = Number.isInteger(diagnostic.maxAttempts) && diagnostic.maxAttempts > 0 ? diagnostic.maxAttempts : MAX_TEMP_CLEANUP_ATTEMPTS
  return `[plugin-save-text] temporary file cleanup failed (phase=${phase}, code=${code}, attempts=${attempts}/${maxAttempts})`
}

function sanitizeCleanupErrorCode(code: string): SanitizedCleanupErrorCode {
  if (SANITIZED_CLEANUP_CODES.has(code as SanitizedCleanupErrorCode)) {
    return code as SanitizedCleanupErrorCode
  }
  return 'UNKNOWN'
}

function isRetryableCleanupCode(code: string): boolean {
  if (code === 'EBUSY' || code === 'EAGAIN' || code === 'EMFILE' || code === 'ENFILE') {
    return true
  }
  if (process.platform === 'win32' && (code === 'EPERM' || code === 'EACCES')) {
    return true
  }
  return false
}

export type SaveTargetSelection =
  | { readonly status: 'cancelled' }
  | { readonly status: 'selected'; readonly filePath: string; readonly overwriteConfirmed: boolean }

export interface ExistingTargetInfo {
  readonly fileName: string
  readonly size: number
  readonly mtimeMs: number
}

export interface SaveTextFsOps {
  lstat?: typeof lstat
  open?: typeof open
  link?: typeof link
  readFile?: typeof readFile
  rename?: typeof rename
  unlink?: typeof unlink
  writeFile?: (handle: Awaited<ReturnType<typeof open>>, bytes: Buffer) => Promise<void>
  sleep?: (ms: number) => Promise<void>
}

export interface SaveControlledTextOptions {
  readonly text: string
  readonly suggestedName?: string
  readonly chooseTarget: (safeSuggestedName: string) => Promise<SaveTargetSelection>
  readonly confirmOverwrite?: (targetPath: string, info: ExistingTargetInfo) => Promise<boolean>
  readonly mayCommit: () => boolean
  readonly signal?: AbortSignal
  readonly fsOps?: SaveTextFsOps
  readonly onTempCleanupError?: (diagnostic: TempCleanupDiagnostic) => void | Promise<void>
}

export interface HostSaveDialogResult {
  readonly canceled: boolean
  readonly filePath?: string
}

export interface SaveControlledTextWithHostDialogsOptions {
  readonly text: string
  readonly suggestedName?: string
  readonly mayCommit: () => boolean
  readonly signal?: AbortSignal
  readonly showSaveDialog: (safeSuggestedName: string) => Promise<HostSaveDialogResult>
  readonly showOverwriteDialog: (info: ExistingTargetInfo) => Promise<boolean>
  readonly fsOps?: SaveTextFsOps
  readonly onTempCleanupError?: (diagnostic: TempCleanupDiagnostic) => void | Promise<void>
}

interface TargetFingerprint {
  readonly dev: string
  readonly ino: string
  readonly size: number
  readonly mtimeKey: string
  readonly ctimeKey: string
  readonly contentSha256: string | null
  readonly mtimeMs: number
}

function isSafeLocalTxtPath(filePath: unknown): filePath is string {
  if (typeof filePath !== 'string' || filePath.length === 0 || filePath.length > 4096) return false
  if (/[\u0000-\u001f\u007f]/.test(filePath)) return false
  if (!LOCAL_DRIVE_PATH.test(filePath)) return false
  if (filePath.slice(2).includes(':')) return false
  if (filePath.slice(3).split(/[\\/]+/).includes('..')) return false
  return /\.txt$/iu.test(filePath)
}

function readFsErrorCode(error: unknown): string {
  return error && typeof error === 'object' && 'code' in error && typeof error.code === 'string'
    ? error.code
    : ''
}

function mapFsErrorCode(error: unknown, phase: 'write' | 'replace'): SaveTextFailureCode {
  const code = readFsErrorCode(error)
  if (code === 'ENOSPC' || code === 'EDQUOT') return 'DISK_FULL'
  if (code === 'EACCES' || code === 'EPERM' || code === 'EROFS') {
    return phase === 'replace' ? 'REPLACE_FAILED' : 'ACCESS_DENIED'
  }
  if (code === 'EISDIR' || code === 'ENOTDIR' || code === 'ENOENT' || code === 'EINVAL' || code === 'ENAMETOOLONG') {
    return phase === 'replace' ? 'REPLACE_FAILED' : 'INVALID_TARGET'
  }
  if (code === 'EEXIST') return 'TARGET_CONFLICT'
  if (code === 'EBUSY' || code === 'EXDEV' || code === 'ENOTSUP' || code === 'ENOSYS') {
    return phase === 'replace' ? 'REPLACE_FAILED' : 'TARGET_CONFLICT'
  }
  return phase === 'replace' ? 'REPLACE_FAILED' : 'WRITE_FAILED'
}

function buildFingerprintFromStats(
  info: Awaited<ReturnType<typeof lstat>>,
  contentSha256: string | null,
): TargetFingerprint {
  const rec = info as unknown as {
    dev: number | bigint
    ino: number | bigint
    size: number | bigint
    mtimeMs: number
    ctimeMs: number
    mtimeNs?: bigint
    ctimeNs?: bigint
  }
  return {
    dev: String(rec.dev),
    ino: String(rec.ino),
    size: Number(rec.size),
    mtimeKey: typeof rec.mtimeNs === 'bigint' ? rec.mtimeNs.toString() : String(rec.mtimeMs),
    ctimeKey: typeof rec.ctimeNs === 'bigint' ? rec.ctimeNs.toString() : String(rec.ctimeMs),
    contentSha256,
    mtimeMs: Number(rec.mtimeMs),
  }
}

function isSameTargetFingerprint(a: TargetFingerprint, b: TargetFingerprint): boolean {
  if (a.dev !== b.dev || a.ino !== b.ino || a.size !== b.size) return false
  if (a.mtimeKey !== b.mtimeKey || a.ctimeKey !== b.ctimeKey) return false
  if (a.contentSha256 !== null || b.contentSha256 !== null) {
    return a.contentSha256 === b.contentSha256
  }
  return true
}

async function computeContentHashIfBounded(
  targetPath: string,
  size: number,
  fsReadFile: typeof readFile,
): Promise<string | null> {
  if (!Number.isFinite(size) || size < 0 || size > MAX_HASH_FINGERPRINT_BYTES) return null
  const raw = await fsReadFile(targetPath)
  return createHash('sha256').update(raw).digest('hex')
}

/**
 * 宿主受控 TXT 安全导出实现（D2 / Phase 1E-R1）：
 * 1. 页面仅提供正文与建议名，目标目录与覆盖意愿由宿主系统对话框与原生确认决定；
 * 2. 原样 UTF-8 落盘，绝不增删 BOM、换行符、空格或 emoji；
 * 3. 严格区分“新建目标”与“已确认覆盖的既有目标”：
 *    - 新建目标：同目录独占临时文件（wx）写盘 + sync + close，随后使用目标存在即失败的同卷硬链接（link）原子发布并清理临时名；
 *      若文件系统不支持硬链接则安全报错（REPLACE_FAILED），绝不降级为无条件覆盖或删除原文件；
 *    - 覆盖既有目标：绑定确认时刻的目标身份（dev/ino/size/mtime/ctime 及内容 SHA-256），最后检查发现目标消失、类型变化、
 *      同名替换或内容变更时立即中止并返回 TARGET_CONFLICT / INVALID_TARGET；
 *      边界说明：Node.js/Win32 常规文件 API 的 rename 覆盖既有文件不提供 OS 级原子 CAS，最后检查通过至 rename 之间
 *      无任何 JS 异步间隙，但极小 OS 级竞争窗口仍属系统边界；
 * 4. 新建与覆盖的最后一次异步检查完成后、调用提交原语前均同步复核取消、撤权与上下文归属（零 await 间隙）；
 * 5. 任何提交前失败、取消或撤权均清理临时文件且不破坏原文件；提交已成功而清理临时名失败时单独上报清理错误，不误导重写。
 */
export async function saveControlledTextFile(options: SaveControlledTextOptions): Promise<SaveTextResult> {
  const safeSuggestedName = options.suggestedName ?? 'ocr-result.txt'
  validateSuggestedTextFilename(safeSuggestedName)
  const bytes = Buffer.from(options.text, 'utf8')
  if (bytes.byteLength > SAVE_TEXT_MAX_BYTES) {
    return { status: 'failed', code: 'WRITE_FAILED' }
  }

  const checkAllowed = (): boolean => !options.signal?.aborted && options.mayCommit()
  if (!checkAllowed()) return { status: 'failed', code: 'ABORTED' }

  const selection = await options.chooseTarget(safeSuggestedName)
  if (selection.status === 'cancelled') return { status: 'cancelled' }
  if (!checkAllowed()) return { status: 'failed', code: 'ABORTED' }

  const targetPath = selection.filePath
  if (!isSafeLocalTxtPath(targetPath)) {
    return { status: 'failed', code: 'INVALID_TARGET' }
  }

  const fsLstat = options.fsOps?.lstat ?? lstat
  const fsOpen = options.fsOps?.open ?? open
  const fsLink = options.fsOps?.link ?? link
  const fsReadFile = options.fsOps?.readFile ?? readFile
  const fsRename = options.fsOps?.rename ?? rename
  const fsUnlink = options.fsOps?.unlink ?? unlink
  const fsSleep = options.fsOps?.sleep ?? ((ms: number) => new Promise<void>(resolve => setTimeout(resolve, ms)))

  let mode: 'create' | 'overwrite' = 'create'
  let confirmedFingerprint: TargetFingerprint | null = null

  try {
    const info = await fsLstat(targetPath, { bigint: true })
    if (info.isSymbolicLink() || !info.isFile()) {
      return { status: 'failed', code: 'INVALID_TARGET' }
    }
    const initialSize = Number(info.size)
    let initialHash: string | null = null
    try {
      initialHash = await computeContentHashIfBounded(targetPath, initialSize, fsReadFile)
    } catch (error) {
      const code = readFsErrorCode(error)
      return { status: 'failed', code: code === 'ENOENT' ? 'TARGET_CONFLICT' : mapFsErrorCode(error, 'write') }
    }
    confirmedFingerprint = buildFingerprintFromStats(info, initialHash)
    mode = 'overwrite'
  } catch (error) {
    const code = readFsErrorCode(error)
    if (code !== 'ENOENT') {
      return { status: 'failed', code: mapFsErrorCode(error, 'write') }
    }
    // 最初目标不存在 -> 强制新建模式，即使选择结果携带 overwriteConfirmed=true 也不得覆盖后续中途出现的新文件
    mode = 'create'
  }

  if (mode === 'overwrite' && !selection.overwriteConfirmed) {
    if (!options.confirmOverwrite) return { status: 'failed', code: 'TARGET_CONFLICT' }
    const approved = await options.confirmOverwrite(targetPath, {
      fileName: basename(targetPath),
      size: confirmedFingerprint!.size,
      mtimeMs: confirmedFingerprint!.mtimeMs,
    })
    if (!approved) return { status: 'cancelled' }
  }

  if (!checkAllowed()) return { status: 'failed', code: 'ABORTED' }

  const tempPath = join(dirname(targetPath), `.wt-export-${randomUUID()}.tmp`)
  let tempCreated = false
  let tempIdentity: TempFileIdentity | null = null
  let cleanupRounds = 0
  let cleanupUnlinkCalls = 0
  let cleanupExhausted = false
  let cleanupDiagnosticReported = false
  let handle: Awaited<ReturnType<typeof open>> | null = null

  const emitCleanupDiagnostic = (phase: TempCleanupPhase, code: SanitizedCleanupErrorCode): void => {
    if (cleanupDiagnosticReported) return
    cleanupDiagnosticReported = true
    const callback = options.onTempCleanupError
    if (!callback) return
    const diagnostic: TempCleanupDiagnostic = Object.freeze({
      phase,
      code,
      attempts: cleanupRounds,
      maxAttempts: MAX_TEMP_CLEANUP_ATTEMPTS,
      tempFileMayRemain: true,
    })
    try {
      const maybePromise = callback(diagnostic)
      if (maybePromise && typeof (maybePromise as Promise<unknown>).then === 'function') {
        void (maybePromise as Promise<unknown>).then(() => {}, () => {})
      }
    } catch {
      // 清理诊断回调自身异常绝不得覆盖业务保存结果或产生未处理拒绝
    }
  }

  /**
   * 仅清理当前保存操作以独占方式创建且句柄身份核验一致的本次临时名：
   * - 原始凭据严格来自 fsOpen('wx') 成功后、写入前的 handle.stat({ bigint: true })（dev + ino）；
   *   原始身份缺失或不可靠时禁止按路径认领或盲删；
   * - 首次及每轮清理前均执行不跟随链接的 lstat 核验：非普通文件、身份失配立即停止，ENOENT 视为已清理；
   *   核验暂时失败时本轮零删除并消耗 1 轮预算，仅在共享 3 轮总预算内（退避 20/60ms）重试；
   * - 核验通过至 unlink 之间零其他异步工作（常规按路径复核与删除之间仍存在系统级竞态窗口，不宣称 OS 原子化）；
   * - 持续失败或无法安全清理时至多上报一次脱敏诊断，不含任何路径、正文、错误原文、堆栈或文件标识。
   */
  const cleanupTemp = async (phase: TempCleanupPhase): Promise<void> => {
    if (!tempCreated || cleanupExhausted) return

    if (!tempIdentity) {
      cleanupExhausted = true
      emitCleanupDiagnostic(phase, 'IDENTITY_UNAVAILABLE')
      return
    }

    let lastCode: SanitizedCleanupErrorCode = 'UNKNOWN'
    while (tempCreated && cleanupRounds < MAX_TEMP_CLEANUP_ATTEMPTS) {
      if (cleanupRounds > 0) {
        const delayMs = TEMP_CLEANUP_RETRY_DELAYS_MS[Math.min(cleanupRounds - 1, TEMP_CLEANUP_RETRY_DELAYS_MS.length - 1)]
        try {
          await fsSleep(delayMs)
        } catch {
          // 等待中断仍按受控状态继续完成身份核验与清理判断
        }
      }

      cleanupRounds += 1

      let currentStat: Awaited<ReturnType<typeof lstat>>
      try {
        currentStat = await fsLstat(tempPath, { bigint: true })
      } catch (statError) {
        const statCode = readFsErrorCode(statError)
        if (statCode === 'ENOENT') {
          tempCreated = false
          return
        }
        lastCode = sanitizeCleanupErrorCode(statCode)
        if (!isRetryableCleanupCode(statCode)) {
          cleanupExhausted = true
          emitCleanupDiagnostic(phase, lastCode)
          return
        }
        // 可重试的核验失败：本轮零删除，消耗本轮预算并在剩余预算内重试核验
        continue
      }

      if (currentStat.isSymbolicLink() || !currentStat.isFile()) {
        cleanupExhausted = true
        emitCleanupDiagnostic(phase, 'UNEXPECTED_TYPE')
        return
      }

      const currentIdentity = extractReliableFileIdentity(currentStat)
      if (!currentIdentity) {
        cleanupExhausted = true
        emitCleanupDiagnostic(phase, 'IDENTITY_UNAVAILABLE')
        return
      }
      if (currentIdentity.dev !== tempIdentity.dev || currentIdentity.ino !== tempIdentity.ino) {
        cleanupExhausted = true
        emitCleanupDiagnostic(phase, 'IDENTITY_MISMATCH')
        return
      }

      // 核验一致后直接删除本次临时名，核验与删除之间无其他异步工作
      cleanupUnlinkCalls += 1
      try {
        await fsUnlink(tempPath)
        tempCreated = false
        return
      } catch (cleanupError) {
        const rawCode = readFsErrorCode(cleanupError)
        if (rawCode === 'ENOENT') {
          tempCreated = false
          return
        }
        lastCode = sanitizeCleanupErrorCode(rawCode)
        if (!isRetryableCleanupCode(rawCode)) {
          cleanupExhausted = true
          emitCleanupDiagnostic(phase, lastCode)
          return
        }
      }
    }

    void cleanupUnlinkCalls
    if (tempCreated) {
      cleanupExhausted = true
      emitCleanupDiagnostic(phase, lastCode)
    }
  }

  try {
    try {
      handle = await fsOpen(tempPath, 'wx', 0o600)
      tempCreated = true
      // 在独占创建成功后、写入之前，从已打开句柄取得可靠身份（绝不退回按路径认领）
      try {
        const handleStat = await handle.stat({ bigint: true })
        tempIdentity = extractReliableFileIdentity(handleStat)
      } catch {
        tempIdentity = null
      }
      if (options.fsOps?.writeFile) {
        await options.fsOps.writeFile(handle, bytes)
      } else {
        await handle.writeFile(bytes)
      }
      await handle.sync()
      await handle.close()
      handle = null
    } catch (error) {
      if (handle) {
        try { await handle.close() } catch {}
        handle = null
      }
      await cleanupTemp('pre-commit-error')
      return { status: 'failed', code: mapFsErrorCode(error, 'write') }
    }

    if (!checkAllowed()) {
      await cleanupTemp('pre-commit-abort')
      return { status: 'failed', code: 'ABORTED' }
    }

    if (mode === 'create') {
      // 新建发布前预检目标仍不存在（同时确保所有异步检查在同步复核前结束）
      try {
        const existingNow = await fsLstat(targetPath, { bigint: true })
        await cleanupTemp('pre-commit-abort')
        if (existingNow.isSymbolicLink() || !existingNow.isFile()) {
          return { status: 'failed', code: 'INVALID_TARGET' }
        }
        return { status: 'failed', code: 'TARGET_CONFLICT' }
      } catch (error) {
        const code = readFsErrorCode(error)
        if (code !== 'ENOENT') {
          await cleanupTemp('pre-commit-error')
          return { status: 'failed', code: mapFsErrorCode(error, 'replace') }
        }
      }

      // 最后一个异步检查完成后、发起提交原语前同步复核取消/撤权/归属，之间零 await
      if (!checkAllowed()) {
        await cleanupTemp('pre-commit-abort')
        return { status: 'failed', code: 'ABORTED' }
      }

      // 使用目标已存在即返回 EEXIST 的同卷硬链接原子发布；绝不降级为无条件覆盖 rename
      try {
        await fsLink(tempPath, targetPath)
      } catch (error) {
        const code = readFsErrorCode(error)
        await cleanupTemp(code === 'EEXIST' ? 'pre-commit-abort' : 'pre-commit-error')
        if (code === 'EEXIST') return { status: 'failed', code: 'TARGET_CONFLICT' }
        return { status: 'failed', code: 'REPLACE_FAILED' }
      }

      // 目标文件已原子发布落盘；随后清理临时链接名，若持续失败仅上报脱敏诊断而不撤销或误导重写目标
      await cleanupTemp('post-commit')
      return { status: 'saved', bytesWritten: bytes.byteLength }
    }

    // 覆盖既有目标：复核目标仍存在、仍为常规文件，且身份与内容指纹与用户确认时刻一致
    let latestFingerprint: TargetFingerprint
    try {
      const latest = await fsLstat(targetPath, { bigint: true })
      if (latest.isSymbolicLink() || !latest.isFile()) {
        await cleanupTemp('pre-commit-abort')
        return { status: 'failed', code: 'INVALID_TARGET' }
      }
      const latestSize = Number(latest.size)
      if (latestSize !== confirmedFingerprint!.size) {
        await cleanupTemp('pre-commit-abort')
        return { status: 'failed', code: 'TARGET_CONFLICT' }
      }
      const latestHash = await computeContentHashIfBounded(targetPath, latestSize, fsReadFile)
      latestFingerprint = buildFingerprintFromStats(latest, latestHash)
    } catch (error) {
      const code = readFsErrorCode(error)
      await cleanupTemp(code === 'ENOENT' ? 'pre-commit-abort' : 'pre-commit-error')
      if (code === 'ENOENT') return { status: 'failed', code: 'TARGET_CONFLICT' }
      return { status: 'failed', code: mapFsErrorCode(error, 'replace') }
    }

    if (!isSameTargetFingerprint(confirmedFingerprint!, latestFingerprint)) {
      await cleanupTemp('pre-commit-abort')
      return { status: 'failed', code: 'TARGET_CONFLICT' }
    }

    // 最后一个异步检查完成后、真正调用 rename 前同步复核取消/撤权/归属，之间零 await
    if (!checkAllowed()) {
      await cleanupTemp('pre-commit-abort')
      return { status: 'failed', code: 'ABORTED' }
    }

    try {
      await fsRename(tempPath, targetPath)
      tempCreated = false
    } catch (error) {
      await cleanupTemp('pre-commit-error')
      return { status: 'failed', code: mapFsErrorCode(error, 'replace') }
    }

    return { status: 'saved', bytesWritten: bytes.byteLength }
  } finally {
    await cleanupTemp('pre-commit-error')
  }
}

/**
 * 宿主对话框到受控保存函数的统一适配器：
 * - 不把 showSaveDialog 选中路径直接视为无条件覆盖许可（overwriteConfirmed 恒为 false）；
 * - 目标不存在时直接走新建原子发布路径，零多余弹窗；
 * - 目标已存在时由宿主原生确认对话框针对当前版本取得明确确认。
 */
export async function saveControlledTextWithHostDialogs(
  options: SaveControlledTextWithHostDialogsOptions,
): Promise<SaveTextResult> {
  const isAllowed = () => !options.signal?.aborted && options.mayCommit()
  return saveControlledTextFile({
    text: options.text,
    suggestedName: options.suggestedName,
    mayCommit: options.mayCommit,
    signal: options.signal,
    fsOps: options.fsOps,
    onTempCleanupError: options.onTempCleanupError,
    chooseTarget: async safeSuggestedName => {
      if (!isAllowed()) return { status: 'cancelled' }
      const result = await options.showSaveDialog(safeSuggestedName)
      if (result.canceled || !result.filePath) return { status: 'cancelled' }
      return { status: 'selected', filePath: result.filePath, overwriteConfirmed: false }
    },
    confirmOverwrite: async (_targetPath, info) => {
      if (!isAllowed()) return false
      const approved = await options.showOverwriteDialog(info)
      return approved && isAllowed()
    },
  })
}
