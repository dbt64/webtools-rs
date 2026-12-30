/**
 * 统一绝对截止时间与多层预算协调器（ExecutionBudget）。
 *
 * 严格遵循正式计划的预算公式（单进程单调时钟）：
 * - 总墙钟硬上限（最高优先级）：hardWallDeadline = invokeStartAt + 210_000
 * - 普通非截图命令：维持原有 30_000 ms 执行期限（不全局放宽）
 * - 交互前准备与延期协商不无条件暂停普通计算计时；
 * - 收到可信原生 INTERACTION_STARTED 帧后进入交互态：
 *     interactionBudget = Math.min(165_000, hardWallDeadline - startedAt - 35_000)
 *     暂停普通计算计时，保持 210s 硬墙钟与交互护栏计时
 * - 用户真实确认选区（由 NativeHost 控制帧触发，早于 PNG 编码落盘）：
 *     主动比较 confirmedAt 与 interactionDeadline 及 hardWallDeadline；
 *     过期立即拒绝并触发超时；合法时计算：
 *     postCaptureDeadline = Math.min(confirmedAt + 25_000, hardWallDeadline - 6_000)
 *     恢复计算计时并将 CaptureFollowUpGrant 有效期对齐到此截止时间
 * - 用户取消/失败：恢复原剩余计算时间（且不突破 hardWallDeadline - 6_000），不白赚额外时间
 * - 定时器只负责唤醒；所有关键边界均主动比较绝对截止时间，到达或超过立即失效。
 */

export const EXECUTION_BUDGET_LIMITS = Object.freeze({
  hardWallBudgetMs: 210_000,
  normalCommandBudgetMs: 30_000,
  maxInteractionBudgetMs: 165_000,
  postCaptureReserveMs: 35_000,
  postCaptureComputeBudgetMs: 25_000,
  finalCleanupReserveMs: 6_000,
})

export type ExecutionTimeoutReason = 'normal-compute' | 'interaction' | 'post-capture-compute' | 'hard-wall'

export interface ExecutionBudgetOptions {
  readonly normalBudgetMs?: number
  readonly hardWallBudgetMs?: number
  readonly maxInteractionBudgetMs?: number
  readonly postCaptureReserveMs?: number
  readonly postCaptureComputeBudgetMs?: number
  readonly finalCleanupReserveMs?: number
  readonly now?: () => number
  readonly onTimeout: (reason: ExecutionTimeoutReason) => void
}

export interface ConfirmedSelectionBudget {
  readonly postCaptureDeadline: number
  readonly remainingComputeMs: number
  readonly interactiveMs: number
  readonly confirmedAt: number
}

export interface InteractiveCaptureLease {
  readonly interactionBudgetMs: number
  readonly interactionDeadline: number
  readonly hardWallDeadline: number
  /** 由 NativeHost 选区确认控制帧触发（仅首次有效；若交互或硬截止已过期，返回 null 并立即触发超时）。 */
  confirmSelection(): ConfirmedSelectionBudget | null
  /** 截图取消或失败时调用，恢复原本剩余计算预算而不延长。 */
  cancelOrFail(): { readonly remainingComputeMs: number; readonly interactiveMs: number }
}

export class ExecutionBudget {
  private readonly now: () => number
  private readonly normalBudgetMs: number
  private readonly hardWallBudgetMs: number
  private readonly maxInteractionBudgetMs: number
  private readonly postCaptureReserveMs: number
  private readonly postCaptureComputeBudgetMs: number
  private readonly finalCleanupReserveMs: number
  private readonly onTimeout: ExecutionBudgetOptions['onTimeout']

  readonly invokeStartAt: number
  private hardWallDeadlineValue: number

  private computeDeadline: number
  private computePausedRemainingMs: number | null = null
  private inInteractiveCapture = false
  private activeInteractionDeadline: number | null = null
  private captureUsed = false
  private postCaptureDeadlineValue: number | null = null
  private confirmedAtValue: number | null = null
  private interactiveDurationMs = 0
  private timedOut = false
  private closed = false

  private computeTimer?: ReturnType<typeof setTimeout>
  private interactionTimer?: ReturnType<typeof setTimeout>
  private hardWallTimer?: ReturnType<typeof setTimeout>

  constructor(options: ExecutionBudgetOptions) {
    this.now = options.now ?? (() => performance.now())
    this.normalBudgetMs = options.normalBudgetMs ?? EXECUTION_BUDGET_LIMITS.normalCommandBudgetMs
    this.hardWallBudgetMs = options.hardWallBudgetMs ?? EXECUTION_BUDGET_LIMITS.hardWallBudgetMs
    this.maxInteractionBudgetMs = options.maxInteractionBudgetMs ?? EXECUTION_BUDGET_LIMITS.maxInteractionBudgetMs
    this.postCaptureReserveMs = options.postCaptureReserveMs ?? EXECUTION_BUDGET_LIMITS.postCaptureReserveMs
    this.postCaptureComputeBudgetMs = options.postCaptureComputeBudgetMs ?? EXECUTION_BUDGET_LIMITS.postCaptureComputeBudgetMs
    this.finalCleanupReserveMs = options.finalCleanupReserveMs ?? EXECUTION_BUDGET_LIMITS.finalCleanupReserveMs
    this.onTimeout = options.onTimeout

    this.invokeStartAt = this.now()
    this.hardWallDeadlineValue = this.invokeStartAt + this.hardWallBudgetMs
    this.computeDeadline = Math.min(this.invokeStartAt + this.normalBudgetMs, this.hardWallDeadlineValue)

    this.armHardWallTimer()
    this.armComputeTimer('normal-compute')
  }

  get hardWallDeadline(): number {
    return this.hardWallDeadlineValue
  }

  get isTimedOut(): boolean {
    this.checkExpired()
    return this.timedOut
  }

  get isInteractiveCaptureActive(): boolean {
    this.checkExpired()
    return this.inInteractiveCapture
  }

  get postCaptureDeadline(): number | null {
    return this.postCaptureDeadlineValue
  }

  get confirmedAt(): number | null {
    return this.confirmedAtValue
  }

  get interactiveMs(): number {
    return this.interactiveDurationMs
  }

  /**
   * 主动检查所有当前生效的绝对截止时间（不依赖 setTimeout 是否已经唤醒回调）。
   * 一旦当前单调时钟到达或超过截止时间，立即触发对应超时并标记 timedOut。
   */
  checkExpired(): boolean {
    if (this.timedOut) return true
    if (this.closed) return false
    const now = this.now()
    if (now >= this.hardWallDeadlineValue) {
      this.triggerTimeout('hard-wall')
      return true
    }
    if (this.inInteractiveCapture) {
      if (this.activeInteractionDeadline !== null && now >= this.activeInteractionDeadline) {
        this.triggerTimeout('interaction')
        return true
      }
      return false
    }
    if (now >= this.computeDeadline) {
      this.triggerTimeout(this.postCaptureDeadlineValue !== null ? 'post-capture-compute' : 'normal-compute')
      return true
    }
    return false
  }

  /** 返回当前距离硬墙钟截止的剩余毫秒数（供跨进程 IPC 延期请求传递相对剩余量）。 */
  getRemainingHardWallMs(): number {
    if (this.closed || this.checkExpired()) return 0
    return Math.max(0, Math.floor(this.hardWallDeadlineValue - this.now()))
  }

  /**
   * 以本地发起延期的时刻为基准，保守扣除整段往返耗时。
   * Rust 的剩余量在回包前已开始递减，不能从收到回复时重新起算。
   */
  clampHardWallRemainingMs(grantedRemainingMs: number, requestedAt: number): void {
    if (this.closed || this.checkExpired()) return
    const clampedDeadline = requestedAt + Math.max(0, Math.floor(grantedRemainingMs))
    if (clampedDeadline < this.hardWallDeadlineValue) {
      this.hardWallDeadlineValue = clampedDeadline
      this.computeDeadline = Math.min(this.computeDeadline, this.hardWallDeadlineValue)
      if (this.postCaptureDeadlineValue !== null) {
        this.postCaptureDeadlineValue = Math.min(
          this.postCaptureDeadlineValue,
          this.hardWallDeadlineValue - this.finalCleanupReserveMs,
        )
      }
      clearTimeout(this.hardWallTimer)
      this.armHardWallTimer()
      this.checkExpired()
    }
  }

  /**
   * 预估当前允许申请的最大交互框选时长（不暂停普通计算计时）。
   * 若当前普通预算/硬截止已过期或剩余不足 35s 后置预留，返回 null。
   */
  getPlannedInteractionBudgetMs(): number | null {
    if (this.closed || this.checkExpired() || this.inInteractiveCapture || this.captureUsed) {
      return null
    }
    const now = this.now()
    const planned = Math.min(
      this.maxInteractionBudgetMs,
      Math.floor(this.hardWallDeadlineValue - now - this.postCaptureReserveMs),
    )
    return planned > 0 ? planned : null
  }

  /** 返回当前剩余有效计算毫秒数（可用于向子进程下发本地剩余预算，绝不透传跨进程绝对单调时间戳）。 */
  getRemainingComputeMs(): number {
    if (this.closed || this.checkExpired()) return 0
    const now = this.now()
    const wallLeft = Math.max(0, this.hardWallDeadlineValue - now)
    if (this.computePausedRemainingMs !== null) {
      return Math.min(this.computePausedRemainingMs, wallLeft)
    }
    return Math.max(0, Math.min(this.computeDeadline - now, wallLeft))
  }

  /**
   * 进入可信原生区域截图交互（应在收到可信 INTERACTION_STARTED 帧时调用）：
   * - 主动校验普通计算与硬墙钟截止时间，到达或超过立即失效返回 null；
   * - 拒绝重入（同一调用不得重复暂停以无限延长预算）；
   * - 若剩余墙钟减去 35s 后置预留已不足，拒绝开始新截图。
   */
  beginInteractiveCapture(): InteractiveCaptureLease | null {
    if (this.closed || this.checkExpired() || this.inInteractiveCapture || this.captureUsed) {
      return null
    }
    const startedAt = this.now()
    const interactionBudgetMs = Math.min(
      this.maxInteractionBudgetMs,
      Math.floor(this.hardWallDeadlineValue - startedAt - this.postCaptureReserveMs),
    )
    if (interactionBudgetMs <= 0) {
      return null
    }

    // 暂停普通计算计时并记录暂停前剩余预算
    this.computePausedRemainingMs = Math.max(0, this.computeDeadline - startedAt)
    clearTimeout(this.computeTimer)
    this.computeTimer = undefined
    this.inInteractiveCapture = true
    this.captureUsed = true

    const interactionDeadline = startedAt + interactionBudgetMs
    this.activeInteractionDeadline = interactionDeadline
    this.interactionTimer = setTimeout(() => {
      this.triggerTimeout('interaction')
    }, interactionBudgetMs)
    this.interactionTimer.unref?.()

    let settled = false
    let confirmedCache: ConfirmedSelectionBudget | null = null
    return {
      interactionBudgetMs,
      interactionDeadline,
      hardWallDeadline: this.hardWallDeadlineValue,
      confirmSelection: () => {
        if (settled) {
          return confirmedCache
        }
        settled = true
        this.inInteractiveCapture = false
        this.activeInteractionDeadline = null
        clearTimeout(this.interactionTimer)
        this.interactionTimer = undefined

        const confirmedAt = this.now()
        this.interactiveDurationMs = Math.max(0, Math.round(confirmedAt - startedAt))
        this.computePausedRemainingMs = null

        if (this.closed || this.timedOut) {
          return null
        }
        // 主动核对绝对截止时间：不依赖定时器回调，过期后迟到确认严禁换取新的后置预算
        if (confirmedAt >= this.hardWallDeadlineValue) {
          this.triggerTimeout('hard-wall')
          return null
        }
        if (confirmedAt >= interactionDeadline) {
          this.triggerTimeout('interaction')
          return null
        }

        const postDeadline = Math.min(
          confirmedAt + this.postCaptureComputeBudgetMs,
          this.hardWallDeadlineValue - this.finalCleanupReserveMs,
        )
        const remaining = postDeadline - confirmedAt
        if (remaining <= 0) {
          this.triggerTimeout('post-capture-compute')
          return null
        }

        this.confirmedAtValue = confirmedAt
        this.postCaptureDeadlineValue = postDeadline
        this.computeDeadline = postDeadline
        this.armComputeTimer('post-capture-compute')

        confirmedCache = {
          postCaptureDeadline: postDeadline,
          remainingComputeMs: Math.max(0, Math.floor(remaining)),
          interactiveMs: this.interactiveDurationMs,
          confirmedAt,
        }
        return confirmedCache
      },
      cancelOrFail: () => {
        if (settled) {
          return {
            remainingComputeMs: this.getRemainingComputeMs(),
            interactiveMs: this.interactiveDurationMs,
          }
        }
        settled = true
        // 原生取消可能先于已到期的定时器到达。清除交互状态前检查两条截止线。
        const endedAt = this.now()
        this.checkExpired()
        this.inInteractiveCapture = false
        this.activeInteractionDeadline = null
        clearTimeout(this.interactionTimer)
        this.interactionTimer = undefined

        this.interactiveDurationMs = Math.max(0, Math.round(endedAt - startedAt))
        const pausedRemaining = this.computePausedRemainingMs ?? 0
        this.computePausedRemainingMs = null

        if (this.closed || this.timedOut) {
          return { remainingComputeMs: 0, interactiveMs: this.interactiveDurationMs }
        }
        const maxSafeDeadline = this.hardWallDeadlineValue - this.finalCleanupReserveMs
        this.computeDeadline = Math.min(endedAt + pausedRemaining, maxSafeDeadline)
        const remaining = Math.max(0, this.computeDeadline - endedAt)
        if (remaining <= 0) {
          this.triggerTimeout('normal-compute')
        } else {
          this.armComputeTimer('normal-compute')
        }
        return {
          remainingComputeMs: Math.max(0, Math.floor(remaining)),
          interactiveMs: this.interactiveDurationMs,
        }
      },
    }
  }

  dispose(): void {
    if (this.closed) return
    this.closed = true
    this.inInteractiveCapture = false
    this.activeInteractionDeadline = null
    clearTimeout(this.computeTimer)
    clearTimeout(this.interactionTimer)
    clearTimeout(this.hardWallTimer)
    this.computeTimer = undefined
    this.interactionTimer = undefined
    this.hardWallTimer = undefined
  }

  private armHardWallTimer(): void {
    const remaining = Math.max(0, this.hardWallDeadlineValue - this.now())
    this.hardWallTimer = setTimeout(() => {
      this.triggerTimeout('hard-wall')
    }, remaining)
    this.hardWallTimer.unref?.()
  }

  private armComputeTimer(reason: 'normal-compute' | 'post-capture-compute'): void {
    clearTimeout(this.computeTimer)
    const remaining = Math.max(0, this.computeDeadline - this.now())
    this.computeTimer = setTimeout(() => {
      this.triggerTimeout(reason)
    }, remaining)
    this.computeTimer.unref?.()
  }

  private triggerTimeout(reason: ExecutionTimeoutReason): void {
    if (this.closed || this.timedOut) return
    this.timedOut = true
    this.inInteractiveCapture = false
    this.activeInteractionDeadline = null
    clearTimeout(this.computeTimer)
    clearTimeout(this.interactionTimer)
    clearTimeout(this.hardWallTimer)
    this.onTimeout(reason)
  }
}
