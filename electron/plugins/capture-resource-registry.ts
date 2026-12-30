/**
 * 宿主主进程托管的截图临时资源所有权注册表（CaptureResourceRegistry）。
 *
 * 职责：
 * 1. 将每份 NativeRegionCapture 产出的受控临时 PNG 绑定至精确调用者身份
 *    （pluginId, featureId, runtimeGeneration, invocationId, captureId）；
 * 2. 严格区分“调用方已失去访问权（ownerRevoked）”与“物理文件已删除（从注册表移除）”：
 *    - 仅当底层删除成功或确认 ENOENT 时移除记录；
 *    - 清理失败（如 EBUSY / EPERM）绝不恢复原授权，也不向插件报告成功；
 * 3. 同一记录的并发释放共享同一个进行中的 Promise，杜绝重复并发删除；
 * 4. 对 EBUSY / EPERM 等可恢复错误执行有限退避重试；耗尽后清除进行中标记并保留仅供宿主后续重试的记录，
 *    同时输出不含路径/内容的脱敏诊断信息；
 * 5. 批量清理返回结构化汇总（attempted / released / pending / failedCaptureIds），支持命令退出、崩溃、
 *    窗口关闭、撤权、卸载与宿主退出时的可等待有界兜底。
 */

export interface CaptureResourceOwner {
  readonly pluginId: string
  readonly featureId: string
  readonly runtimeGeneration: number
  readonly invocationId: string
}

export interface OwnedCaptureRegistration extends CaptureResourceOwner {
  readonly captureId: string
  readonly filePath: string
  readonly release: () => Promise<void>
}

export interface CaptureCleanupDiagnostic {
  readonly captureId: string
  readonly pluginId: string
  readonly featureId: string
  readonly attempts: number
  readonly errorCode: string
  readonly recoverable: boolean
}

export interface PendingCaptureRecordSummary {
  readonly captureId: string
  readonly pluginId: string
  readonly featureId: string
  readonly attempts: number
  readonly lastErrorCode: string
}

export interface CaptureReleaseSummary {
  readonly attempted: number
  readonly released: number
  readonly pending: number
  readonly failedCaptureIds: readonly string[]
}

export interface CaptureResourceRegistryOptions {
  /** 针对可恢复文件系统错误（EBUSY/EPERM 等）的退避重试间隔（毫秒），数组长度即单轮重试次数。 */
  readonly retryDelaysMs?: readonly number[]
  readonly sleep?: (ms: number) => Promise<void>
  readonly onCleanupDiagnostic?: (diagnostic: CaptureCleanupDiagnostic) => void
}

const DEFAULT_RETRY_DELAYS_MS: readonly number[] = [50, 150, 350]
const RECOVERABLE_FS_CODES = new Set(['EBUSY', 'EPERM', 'EACCES', 'EMFILE', 'ENFILE'])

function extractErrorCode(error: unknown): string {
  if (error && typeof error === 'object' && 'code' in error && typeof error.code === 'string' && error.code.length > 0) {
    return error.code
  }
  return 'UNKNOWN'
}

interface InternalCaptureRecord extends OwnedCaptureRegistration {
  ownerRevoked: boolean
  pendingCleanup: boolean
  attempts: number
  lastErrorCode: string | null
  releasePromise?: Promise<boolean>
}

export class CaptureResourceRegistry {
  private readonly records = new Map<string, InternalCaptureRecord>()
  private readonly retryDelaysMs: readonly number[]
  private readonly sleep: (ms: number) => Promise<void>
  private readonly onCleanupDiagnostic?: (diagnostic: CaptureCleanupDiagnostic) => void

  constructor(options: CaptureResourceRegistryOptions = {}) {
    this.retryDelaysMs = options.retryDelaysMs ?? DEFAULT_RETRY_DELAYS_MS
    this.sleep = options.sleep ?? (ms => new Promise(resolve => {
      const timer = setTimeout(resolve, ms)
      timer.unref?.()
    }))
    this.onCleanupDiagnostic = options.onCleanupDiagnostic
  }

  /** 当前注册表中尚未确认物理删除的记录总数（含待重试清理项）。 */
  get size(): number {
    return this.records.size
  }

  /** 当前已撤销调用方访问权但物理删除尚未成功、等待宿主重试的记录数。 */
  get pendingCount(): number {
    let count = 0
    for (const record of this.records.values()) {
      if (record.pendingCleanup) count++
    }
    return count
  }

  /** 返回脱敏后的待清理记录列表（严禁暴露本地文件路径）。 */
  listPending(): readonly PendingCaptureRecordSummary[] {
    const pending: PendingCaptureRecordSummary[] = []
    for (const record of this.records.values()) {
      if (record.pendingCleanup) {
        pending.push(Object.freeze({
          captureId: record.captureId,
          pluginId: record.pluginId,
          featureId: record.featureId,
          attempts: record.attempts,
          lastErrorCode: record.lastErrorCode ?? 'UNKNOWN',
        }))
      }
    }
    return pending
  }

  register(input: OwnedCaptureRegistration): void {
    if (!input.captureId || !input.filePath || !input.pluginId || !input.featureId || !input.invocationId) {
      throw new TypeError('Invalid capture resource ownership record')
    }
    if (this.records.has(input.captureId)) {
      throw new Error(`Duplicate captureId registration: ${input.captureId}`)
    }
    this.records.set(input.captureId, {
      ...input,
      ownerRevoked: false,
      pendingCleanup: false,
      attempts: 0,
      lastErrorCode: null,
    })
  }

  hasOwned(captureId: string, owner: CaptureResourceOwner): boolean {
    const record = this.records.get(captureId)
    return Boolean(record && !record.ownerRevoked && this.matchesOwner(record, owner))
  }

  /**
   * 受控释放单份截图：
   * - 记录不存在 -> 'already-released'（幂等）
   * - 归属不匹配 -> 'forbidden'（拒绝跨插件/跨 Feature/跨 Generation/跨调用操作，即便记录处于待清理态）
   * - 物理删除成功或确认 ENOENT -> 移除记录并返回 'released'
   * - 物理删除失败 -> 调用方立即失去访问权（ownerRevoked = true），记录保留在注册表供宿主后续重试，返回 'failed'
   */
  async releaseOwned(
    captureId: string,
    owner: CaptureResourceOwner,
  ): Promise<'released' | 'already-released' | 'forbidden' | 'failed'> {
    const record = this.records.get(captureId)
    if (!record) return 'already-released'
    if (!this.matchesOwner(record, owner)) return 'forbidden'
    const deleted = await this.releaseRecord(record)
    return deleted ? 'released' : 'failed'
  }

  async releaseForInvocation(invocationId: string): Promise<CaptureReleaseSummary> {
    const targets = [...this.records.values()].filter(record => record.invocationId === invocationId)
    return this.releaseTargets(targets)
  }

  async releaseForRuntime(pluginId: string, runtimeGeneration: number): Promise<CaptureReleaseSummary> {
    const targets = [...this.records.values()].filter(
      record => record.pluginId === pluginId && record.runtimeGeneration === runtimeGeneration,
    )
    return this.releaseTargets(targets)
  }

  async releaseForPlugin(pluginId: string): Promise<CaptureReleaseSummary> {
    const targets = [...this.records.values()].filter(record => record.pluginId === pluginId)
    return this.releaseTargets(targets)
  }

  async releaseAll(): Promise<CaptureReleaseSummary> {
    const targets = [...this.records.values()]
    return this.releaseTargets(targets)
  }

  private async releaseTargets(targets: InternalCaptureRecord[]): Promise<CaptureReleaseSummary> {
    let released = 0
    const failedCaptureIds: string[] = []
    const outcomes = await Promise.all(targets.map(async record => ({
      captureId: record.captureId,
      ok: await this.releaseRecord(record),
    })))
    for (const item of outcomes) {
      if (item.ok) released++
      else failedCaptureIds.push(item.captureId)
    }
    return Object.freeze({
      attempted: targets.length,
      released,
      pending: failedCaptureIds.length,
      failedCaptureIds: Object.freeze(failedCaptureIds),
    })
  }

  private matchesOwner(record: InternalCaptureRecord, owner: CaptureResourceOwner): boolean {
    return record.pluginId === owner.pluginId
      && record.featureId === owner.featureId
      && record.runtimeGeneration === owner.runtimeGeneration
      && record.invocationId === owner.invocationId
  }

  private releaseRecord(record: InternalCaptureRecord): Promise<boolean> {
    // 并发释放同一记录共享单个进行中的 Promise，绝不并发重复启动删除
    if (record.releasePromise) return record.releasePromise
    // 调用方一旦发起或触发释放，立即永久失去访问权；物理删除失败绝不恢复授权
    record.ownerRevoked = true

    const task = (async (): Promise<boolean> => {
      let lastCode = 'UNKNOWN'
      let recoverable = false
      const maxTries = 1 + this.retryDelaysMs.length

      for (let attemptIdx = 0; attemptIdx < maxTries; attemptIdx++) {
        record.attempts++
        try {
          await record.release()
          if (this.records.get(record.captureId) === record) {
            this.records.delete(record.captureId)
          }
          record.pendingCleanup = false
          record.lastErrorCode = null
          return true
        } catch (error) {
          const code = extractErrorCode(error)
          if (code === 'ENOENT') {
            // 物理文件已确认不存在，视为清理完成并移除记录
            if (this.records.get(record.captureId) === record) {
              this.records.delete(record.captureId)
            }
            record.pendingCleanup = false
            record.lastErrorCode = null
            return true
          }
          lastCode = code
          recoverable = RECOVERABLE_FS_CODES.has(code)
          if (!recoverable || attemptIdx >= this.retryDelaysMs.length) {
            break
          }
          const delayMs = this.retryDelaysMs[attemptIdx]
          if (delayMs > 0) {
            await this.sleep(delayMs)
          }
        }
      }

      // 物理删除失败：保留记录在注册表中等待后续生命周期重试，并产出脱敏诊断
      record.pendingCleanup = true
      record.lastErrorCode = lastCode
      this.onCleanupDiagnostic?.({
        captureId: record.captureId,
        pluginId: record.pluginId,
        featureId: record.featureId,
        attempts: record.attempts,
        errorCode: lastCode,
        recoverable,
      })
      return false
    })().finally(() => {
      if (record.releasePromise === task) {
        record.releasePromise = undefined
      }
    })

    record.releasePromise = task
    return task
  }
}
