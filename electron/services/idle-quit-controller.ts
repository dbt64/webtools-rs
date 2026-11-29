/**
 * Electron 空闲宽限期退出控制器。
 * 当所有窗口、会话与任务释放后，延迟指定宽限期再触发退出；
 * 期间若有新活动进入，则取消倒计时直接复用主进程。
 */
export interface IdleQuitControllerOptions {
  readonly gracePeriodMs: number
  readonly canQuit: () => boolean
  readonly onQuit: () => void
  readonly setTimer?: (callback: () => void, delayMs: number) => ReturnType<typeof setTimeout>
  readonly clearTimer?: (timer: ReturnType<typeof setTimeout>) => void
}

export class IdleQuitController {
  private readonly gracePeriodMs: number
  private readonly canQuit: () => boolean
  private readonly onQuit: () => void
  private readonly setTimer: (callback: () => void, delayMs: number) => ReturnType<typeof setTimeout>
  private readonly clearTimer: (timer: ReturnType<typeof setTimeout>) => void
  private timer: ReturnType<typeof setTimeout> | null = null

  constructor(options: IdleQuitControllerOptions) {
    this.gracePeriodMs = Number.isFinite(options.gracePeriodMs) && options.gracePeriodMs > 0
      ? Math.floor(options.gracePeriodMs)
      : 0
    this.canQuit = options.canQuit
    this.onQuit = options.onQuit
    this.setTimer = options.setTimer ?? ((callback, delayMs) => setTimeout(callback, delayMs))
    this.clearTimer = options.clearTimer ?? (timer => clearTimeout(timer))
  }

  /** 是否在当前同步点立刻退出（仅宽限期为 0 且已满足空闲条件时返回 true）。 */
  shouldQuitImmediately(): boolean {
    return this.gracePeriodMs <= 0 && this.canQuit()
  }

  /** 取消正在倒计时的空闲退出定时器。 */
  cancel(): void {
    if (!this.timer) return
    this.clearTimer(this.timer)
    this.timer = null
  }

  /** 根据当前空闲状态触发立即退出、开启宽限期倒计时或取消倒计时。 */
  evaluate(): void {
    if (!this.canQuit()) {
      this.cancel()
      return
    }
    if (this.gracePeriodMs <= 0) {
      this.cancel()
      this.onQuit()
      return
    }
    if (this.timer) return
    this.timer = this.setTimer(() => {
      this.timer = null
      if (this.canQuit()) this.onQuit()
    }, this.gracePeriodMs)
  }
}

export function parseIdleGraceMs(raw: string | undefined): number {
  if (!raw) return 0
  const parsed = Number(raw.trim())
  return Number.isFinite(parsed) && parsed > 0 ? Math.floor(parsed) : 0
}
