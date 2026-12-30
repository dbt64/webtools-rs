/**
 * 宿主主进程私有内存中的限定用途后续授权状态机（CaptureFollowUpGrant）。
 *
 * 安全不变量：
 * 1. 仅允许由可信用户主动触发的 Node Command 在真实完成原生区域截图（status === 'captured'）后签发；
 * 2. 强制绑定五元组（pluginId, featureId, runtimeGeneration, captureId, invocationId）与后置计算截止时间 expiresAt；
 * 3. 状态机严格原子迁移：
 *    GrantActive -> Consumed (clipboard.write)
 *    GrantActive -> TryingRedirect -> Consumed (redirect 成功)
 *                                  -> FallbackClipboardOnly -> Consumed (仅限宿主可信标记的前置业务拒绝)
 *                                  -> Revoked (结果不确定/超时/异常/取消，禁止自动复制兜底)
 *    任意活动态 -> Revoked (撤权/过期/取消/销毁)
 * 4. 仅限 clipboard.write 与 host.redirect 两个受限用途，严禁用于截图、读剪贴板、粘贴、外链或输入模拟。
 */

export type CaptureFollowUpGrantState =
  | 'GrantActive'
  | 'TryingRedirect'
  | 'FallbackClipboardOnly'
  | 'Consumed'
  | 'Revoked'

export interface CaptureFollowUpGrantBinding {
  readonly pluginId: string
  readonly featureId: string
  readonly runtimeGeneration: number
  readonly captureId: string
  readonly invocationId: string
}

export interface CaptureFollowUpGrantSnapshot extends CaptureFollowUpGrantBinding {
  readonly expiresAt: number
  readonly state: CaptureFollowUpGrantState
}

export interface RedirectGrantAttempt {
  commitSuccess(): void
  commitExplicitPreDispatchRejection(): void
  commitUncertainOrFailure(): void
}

/**
 * 宿主内部不可伪造符号：仅由宿主自身在确认尚未打开目标窗口/未产生任何导航副作用的前置拒绝处打标。
 * 插件字符串错误或跨进程异常绝无法伪造此符号。
 */
const PRE_DISPATCH_REDIRECT_REJECTION = Symbol('webtools.preDispatchRedirectRejection')

export function markPreDispatchRedirectRejection<T extends Error>(error: T): T {
  Object.defineProperty(error, PRE_DISPATCH_REDIRECT_REJECTION, {
    value: true,
    enumerable: false,
    configurable: false,
  })
  return error
}

export function isPreDispatchRedirectRejection(error: unknown): boolean {
  return Boolean(
    error
    && typeof error === 'object'
    && (error as Record<symbol, unknown>)[PRE_DISPATCH_REDIRECT_REJECTION] === true,
  )
}

export class CaptureFollowUpGrant {
  private readonly binding: CaptureFollowUpGrantBinding
  private readonly expiresAt: number
  private readonly now: () => number
  private state: CaptureFollowUpGrantState = 'GrantActive'

  constructor(
    binding: CaptureFollowUpGrantBinding,
    expiresAt: number,
    now: () => number = () => performance.now(),
  ) {
    if (
      !binding.pluginId
      || !binding.featureId
      || !Number.isSafeInteger(binding.runtimeGeneration)
      || binding.runtimeGeneration < 1
      || !binding.captureId
      || !binding.invocationId
      || !Number.isFinite(expiresAt)
    ) {
      throw new TypeError('Invalid CaptureFollowUpGrant binding')
    }
    this.binding = Object.freeze({ ...binding })
    this.expiresAt = expiresAt
    this.now = now
  }

  snapshot(): CaptureFollowUpGrantSnapshot {
    this.expireIfNeeded()
    return Object.freeze({
      ...this.binding,
      expiresAt: this.expiresAt,
      state: this.state,
    })
  }

  private expireIfNeeded(): void {
    if (this.state !== 'Consumed' && this.state !== 'Revoked' && this.now() >= this.expiresAt) {
      this.state = 'Revoked'
    }
  }

  private matchesScope(scope: Omit<CaptureFollowUpGrantBinding, 'captureId'> & { readonly captureId?: string }): boolean {
    if (scope.pluginId !== this.binding.pluginId) return false
    if (scope.featureId !== this.binding.featureId) return false
    if (scope.runtimeGeneration !== this.binding.runtimeGeneration) return false
    if (scope.invocationId !== this.binding.invocationId) return false
    if (scope.captureId !== undefined && scope.captureId !== this.binding.captureId) return false
    return true
  }

  /**
   * 原子消费一次剪贴板写入授权：
   * - 仅允许在 GrantActive 或 FallbackClipboardOnly 状态下消费；
   * - 一旦返回 true 立即置为 Consumed，即使后续写入失败也绝不恢复，防止重复副作用。
   */
  tryConsumeClipboard(scope: Omit<CaptureFollowUpGrantBinding, 'captureId'> & { readonly captureId?: string }): boolean {
    this.expireIfNeeded()
    if (!this.matchesScope(scope)) return false
    if (this.state !== 'GrantActive' && this.state !== 'FallbackClipboardOnly') return false
    this.state = 'Consumed'
    return true
  }

  /**
   * 原子进入 TryingRedirect 状态，阻断导航期间的一切并发副作用（例如并发写剪贴板）。
   */
  tryBeginRedirect(scope: Omit<CaptureFollowUpGrantBinding, 'captureId'> & { readonly captureId?: string }): RedirectGrantAttempt | null {
    this.expireIfNeeded()
    if (!this.matchesScope(scope)) return null
    if (this.state !== 'GrantActive') return null
    this.state = 'TryingRedirect'
    let settled = false

    return {
      commitSuccess: () => {
        if (settled) return
        settled = true
        if (this.state === 'TryingRedirect') {
          this.state = 'Consumed'
        }
      },
      commitExplicitPreDispatchRejection: () => {
        if (settled) return
        settled = true
        this.expireIfNeeded()
        if (this.state === 'TryingRedirect') {
          this.state = 'FallbackClipboardOnly'
        }
      },
      commitUncertainOrFailure: () => {
        if (settled) return
        settled = true
        if (this.state === 'TryingRedirect') {
          this.state = 'Revoked'
        }
      },
    }
  }

  revoke(): void {
    if (this.state !== 'Consumed') {
      this.state = 'Revoked'
    }
  }
}

export class CaptureFollowUpGrantSlot {
  private current: CaptureFollowUpGrant | null = null

  get activeGrant(): CaptureFollowUpGrant | null {
    return this.current
  }

  issue(binding: CaptureFollowUpGrantBinding, expiresAt: number, now?: () => number): CaptureFollowUpGrant {
    // 同一调用中若已有旧授权先立即撤销，避免积累多份授权
    this.current?.revoke()
    const grant = new CaptureFollowUpGrant(binding, expiresAt, now)
    this.current = grant
    return grant
  }

  tryConsumeClipboard(scope: Omit<CaptureFollowUpGrantBinding, 'captureId'> & { readonly captureId?: string }): boolean {
    return this.current ? this.current.tryConsumeClipboard(scope) : false
  }

  tryBeginRedirect(scope: Omit<CaptureFollowUpGrantBinding, 'captureId'> & { readonly captureId?: string }): RedirectGrantAttempt | null {
    return this.current ? this.current.tryBeginRedirect(scope) : null
  }

  revoke(): void {
    this.current?.revoke()
    this.current = null
  }
}
