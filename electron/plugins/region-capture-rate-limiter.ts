/**
 * 宿主进程级共享区域截图防抖与滚动限流器（RegionCaptureRateLimiter）。
 *
 * 设计约束：
 * 1. 仅共享频率与并发占位状态，不共享手势、后续授权、执行预算或临时文件所有权；
 * 2. 以可信稳定身份（pluginId + featureId）分桶，绝不按每次调用都会变化的 invocationId 或 runtimeGeneration 分桶；
 * 3. 调用方必须先完成权限、来源与真实前台手势校验，再调用 tryAcquire()，防止未授权请求耗尽合法配额；
 * 4. 保留 150ms 短窗口防抖与 45 次 / 60s 滚动限流；并发忙碌拒绝不消耗配额、不刷新 lastStartAt；
 *    已进入底层截图后即便用户立即取消，依然保留 150ms 防抖与窗口记录；
 * 5. 惰性回收 60s 滑出且无进行中任务的过期桶，避免长期运行内存增长。
 */

export const REGION_CAPTURE_RATE_LIMITS = Object.freeze({
  debounceMs: 150,
  maxPerWindow: 45,
  windowMs: 60_000,
})

export interface RegionCaptureRateIdentity {
  readonly pluginId: string
  readonly featureId: string
}

export type RegionCaptureAcquireResult =
  | { readonly ok: true; readonly releaseInFlight: () => void }
  | { readonly ok: false; readonly reason: 'busy' | 'debounce' | 'rate-limit' }

interface IdentityBucket {
  inFlight: boolean
  lastStartAt: number
  timestamps: number[]
}

export class RegionCaptureRateLimiter {
  private readonly buckets = new Map<string, IdentityBucket>()
  private readonly debounceMs: number
  private readonly maxPerWindow: number
  private readonly windowMs: number

  constructor(options?: {
    readonly debounceMs?: number
    readonly maxPerWindow?: number
    readonly windowMs?: number
  }) {
    this.debounceMs = options?.debounceMs ?? REGION_CAPTURE_RATE_LIMITS.debounceMs
    this.maxPerWindow = options?.maxPerWindow ?? REGION_CAPTURE_RATE_LIMITS.maxPerWindow
    this.windowMs = options?.windowMs ?? REGION_CAPTURE_RATE_LIMITS.windowMs
  }

  get activeBucketCount(): number {
    return this.buckets.size
  }

  /**
   * 在权限、来源与手势校验全部通过后，于异步启动底层截图前原子完成防抖、滚动限流检查与并发占位。
   */
  tryAcquire(identity: RegionCaptureRateIdentity, now: number): RegionCaptureAcquireResult {
    this.pruneExpiredBuckets(now)
    const key = `${identity.pluginId}\0${identity.featureId}`
    let bucket = this.buckets.get(key)
    if (!bucket) {
      bucket = { inFlight: false, lastStartAt: -Infinity, timestamps: [] }
      this.buckets.set(key, bucket)
    }

    // 滑动 60 秒窗口：移除已滑出窗口的历史记录
    bucket.timestamps = bucket.timestamps.filter(ts => now - ts < this.windowMs)

    if (bucket.inFlight) {
      return { ok: false, reason: 'busy' }
    }
    if (now - bucket.lastStartAt < this.debounceMs) {
      return { ok: false, reason: 'debounce' }
    }
    if (bucket.timestamps.length >= this.maxPerWindow) {
      return { ok: false, reason: 'rate-limit' }
    }

    bucket.inFlight = true
    bucket.lastStartAt = now
    bucket.timestamps.push(now)

    let released = false
    return {
      ok: true,
      releaseInFlight: () => {
        if (released) return
        released = true
        bucket!.inFlight = false
      },
    }
  }

  private pruneExpiredBuckets(now: number): void {
    for (const [key, bucket] of this.buckets) {
      if (bucket.inFlight) continue
      const stillInWindow = bucket.timestamps.some(ts => now - ts < this.windowMs)
      const stillInDebounce = now - bucket.lastStartAt < this.debounceMs
      if (!stillInWindow && !stillInDebounce) {
        this.buckets.delete(key)
      }
    }
  }
}
