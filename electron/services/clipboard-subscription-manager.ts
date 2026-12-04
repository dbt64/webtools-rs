import type { ClipboardHistoryEntry } from 'webtools-plugin-sdk/internal/web/protocol.mjs'

/**
 * 剪贴板历史订阅三端状态机（Electron 主进程侧）。
 *
 * 状态不变量：
 * I1. 只要 subscribers 非空，Rust 端必须处于已订阅状态（仅在重连重订失败时置 degraded，并在下次订阅/恢复时重同步）；
 * I2. 只要 subscribers 为空，Rust 端必须处于已退订状态；
 * I3. 任一订阅者的 subscribe/unsubscribe 失败，状态必须回滚到调用前，绝不残留“Map 非空但 Rust 未订阅”。
 */
export class ClipboardSubscriptionManager {
  private readonly subscribers = new Map<number, (entry: ClipboardHistoryEntry) => void>()
  private readonly pendingJoin = new Map<number, (entry: ClipboardHistoryEntry) => void>()
  private readonly syncNative: (enabled: boolean) => Promise<void>
  private nativeSubscribed = false
  private degraded = false
  private inFlightSubscribe: Promise<void> | null = null
  private transitionChain: Promise<void> = Promise.resolve()

  constructor(syncNative: (enabled: boolean) => Promise<void>) {
    this.syncNative = syncNative
  }

  get size(): number {
    return this.subscribers.size
  }

  get isNativeSubscribed(): boolean {
    return this.nativeSubscribed
  }

  get isDegraded(): boolean {
    return this.degraded
  }

  dispatch(entry: ClipboardHistoryEntry): void {
    for (const listener of [...this.subscribers.values()]) {
      try {
        listener(entry)
      } catch {
        // 单个订阅回调异常不得阻断其他订阅者接收事件
      }
    }
  }

  async subscribe(generation: number, listener: (entry: ClipboardHistoryEntry) => void): Promise<void> {
    if (this.nativeSubscribed && !this.degraded && !this.inFlightSubscribe) {
      this.subscribers.set(generation, listener)
      return
    }

    // 并发首订或降级恢复期间，所有进入者共享同一个 in-flight sync(true) 操作
    this.pendingJoin.set(generation, listener)
    if (!this.inFlightSubscribe) {
      const syncOp = this.transitionChain
        .catch(() => {})
        .then(async () => {
          // 若等待在途退订期间所有待加入者已撤回，则无需向 Rust 发起订阅
          if (this.pendingJoin.size === 0 && this.subscribers.size === 0) {
            return
          }
          if (!this.nativeSubscribed || this.degraded) {
            await this.syncNative(true)
            this.nativeSubscribed = true
            this.degraded = false
          }
        })
        .then(async () => {
          for (const [gen, cb] of this.pendingJoin.entries()) {
            this.subscribers.set(gen, cb)
          }
          this.pendingJoin.clear()
          // 若所有订阅者在同步落定前均已退订，立即补偿退订以守住 I2
          if (this.subscribers.size === 0 && this.nativeSubscribed) {
            this.nativeSubscribed = false
            await this.syncNative(false).catch(() => {})
          }
        }, error => {
          // I3：首订失败时整体移除本批待加入订阅者，不残留“Map 非空但未订阅”
          this.pendingJoin.clear()
          if (this.subscribers.size === 0) {
            this.nativeSubscribed = false
          }
          throw error
        })
        .finally(() => {
          if (this.inFlightSubscribe === syncOp) {
            this.inFlightSubscribe = null
          }
        })

      this.inFlightSubscribe = syncOp
      this.transitionChain = syncOp.catch(() => {})
    }

    await this.inFlightSubscribe
  }

  async unsubscribe(generation: number): Promise<void> {
    const removedPending = this.pendingJoin.delete(generation)
    const removedActive = this.subscribers.delete(generation)
    if (!removedPending && !removedActive) return

    // 若当前有在途订阅，等它 settle 完毕后再决定是否向 Rust 退订，避免乱序覆盖
    if (this.inFlightSubscribe) {
      await this.inFlightSubscribe.catch(() => {})
    }

    if (this.subscribers.size > 0 || this.pendingJoin.size > 0) return

    const unsubOp = this.transitionChain
      .catch(() => {})
      .then(async () => {
        if (this.subscribers.size > 0 || this.pendingJoin.size > 0) return
        if (!this.nativeSubscribed && !this.degraded) return
        this.nativeSubscribed = false
        this.degraded = false
        await this.syncNative(false).catch(() => {})
      })
    this.transitionChain = unsubOp
    await unsubOp
  }

  /**
   * NativeHost 断线重连后重同步订阅状态；若失败则置 degraded 标记以便后续重试或新订阅触发恢复。
   */
  async resubscribeAfterReconnect(maxAttempts = 2): Promise<boolean> {
    this.nativeSubscribed = false
    if (this.subscribers.size === 0 && this.pendingJoin.size === 0) {
      this.degraded = false
      return true
    }
    let lastOk = false
    const attempts = Math.max(1, maxAttempts)
    for (let i = 0; i < attempts; i++) {
      if (this.subscribers.size === 0 && this.pendingJoin.size === 0) {
        this.degraded = false
        return true
      }
      try {
        await this.syncNative(true)
        this.nativeSubscribed = true
        this.degraded = false
        lastOk = true
        break
      } catch {
        this.nativeSubscribed = false
        this.degraded = true
      }
    }
    if (lastOk && this.subscribers.size === 0 && this.pendingJoin.size === 0) {
      this.nativeSubscribed = false
      await this.syncNative(false).catch(() => {})
    }
    return lastOk
  }
}
