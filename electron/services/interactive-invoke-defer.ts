/**
 * 生产可复用的交互式 Feature 调用管道延期接线模块（R1-01）。
 *
 * 供 `electron/main.ts` 与真实跨进程命名管道集成测试共用，确保：
 * 1. 向 NativeHost 申请剩余总墙钟预算（不再截断在 180s），并与对端核准的 `grantedRemainingMs` 收敛；
 * 2. 明确处理能力不支持、返回 false、拒绝、超时、断连等全部失败分支，绝不吞错放行长交互；
 * 3. 若对端核准的剩余期限不足以覆盖后置计算与清理预留，在旧期限内安全拒绝，禁止无限等待。
 */

import { EXECUTION_BUDGET_LIMITS } from '../plugins/execution-budget.ts'

export interface InteractiveInvokeDeferClient {
  readonly isConnected: boolean
  readonly supportsInteractiveInvokeDefer: boolean
  deferInteractiveFeatureInvoke(
    requestId: string,
    remainingBudgetMs: number,
  ): Promise<
    | { readonly ok: true; readonly grantedRemainingMs: number; readonly protocol: 'v2' | 'v1' }
    | { readonly ok: false; readonly reason: string }
  >
}

export interface InteractiveInvokeDeferRequest {
  readonly interactionBudgetMs: number
  readonly remainingHardWallMs: number
}

export function createInteractiveInvokeDeferHandler(
  getClient: () => InteractiveInvokeDeferClient | null | undefined,
  options?: { readonly minRequiredRemainingMs?: number },
): (requestId: string, request: InteractiveInvokeDeferRequest) => Promise<number> {
  const minRequiredRemainingMs = options?.minRequiredRemainingMs ?? (EXECUTION_BUDGET_LIMITS.postCaptureReserveMs + 1_000)

  return async (requestId: string, request: InteractiveInvokeDeferRequest): Promise<number> => {
    const client = getClient()
    if (!client || !client.isConnected) {
      throw Object.assign(new Error('Native Host pipe is disconnected; cannot defer interactive capture.'), {
        code: 'NOT_AVAILABLE',
      })
    }
    if (!client.supportsInteractiveInvokeDefer) {
      throw Object.assign(new Error('Native Host did not negotiate interactive invoke defer capability.'), {
        code: 'NOT_AVAILABLE',
      })
    }
    const requestedRemainingMs = Math.max(1, Math.min(EXECUTION_BUDGET_LIMITS.hardWallBudgetMs, Math.floor(request.remainingHardWallMs)))
    const outcome = await client.deferInteractiveFeatureInvoke(requestId, requestedRemainingMs)
    if (!outcome.ok) {
      const code = outcome.reason === 'TIMEOUT' || outcome.reason === 'STALE_REQUEST'
        ? 'TIMEOUT'
        : 'NOT_AVAILABLE'
      throw Object.assign(new Error(`Interactive invoke defer rejected (${outcome.reason}).`), { code })
    }
    if (outcome.grantedRemainingMs < minRequiredRemainingMs) {
      throw Object.assign(
        new Error(`Granted remaining deadline (${outcome.grantedRemainingMs}ms) is insufficient for interactive capture.`),
        { code: 'TIMEOUT' },
      )
    }
    return outcome.grantedRemainingMs
  }
}
