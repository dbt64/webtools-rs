import * as nodeModule from 'node:module'
import { join } from 'node:path'

export interface CompileCacheOptions {
  readonly appDataPath: string
  readonly isPackaged: boolean
  readonly appVersion: string
  readonly argv?: readonly string[]
  readonly env?: Record<string, string | undefined>
  readonly enable?: (cacheDir: string) => unknown
}

/**
 * 解析主进程持久化 V8 Compile Cache 目录；测试与隔离运行模式跳过以避免污染用户数据。
 */
export function resolveCompileCacheDir(options: CompileCacheOptions): string | null {
  const argv = options.argv ?? process.argv
  const env = options.env ?? process.env
  const isAcceptance = argv.includes('--plugin-runtime-acceptance') && env.WEBTOOLS_PLUGIN_RUNTIME_ACCEPTANCE === '1'
  const isPhase4g = argv.includes('--phase4g-manager-test') || Boolean(env.WEBTOOLS_MANAGER_TEST_PROFILE) || Boolean(env.WT_PROFILE_ROOT)
  if (isAcceptance || isPhase4g || !options.appDataPath) {
    return null
  }
  const safeVersion = (options.appVersion || '0.0.0').replace(/[^0-9A-Za-z._-]/g, '_')
  const profileName = options.isPackaged ? 'Nook' : 'WebTools-Dev'
  return join(options.appDataPath, profileName, 'v8-compile-cache', safeVersion)
}

/**
 * 在 Node 22.7+ / Electron 运行时安全启用跨进程持久化 V8 字节码编译缓存。
 */
export function enableHostCompileCache(options: CompileCacheOptions): boolean {
  const cacheDir = resolveCompileCacheDir(options)
  if (!cacheDir) return false
  const enable = options.enable
    ?? (nodeModule as unknown as { enableCompileCache?: (dir?: string) => unknown }).enableCompileCache
  if (typeof enable !== 'function') return false
  try {
    enable(cacheDir)
    return true
  } catch {
    return false
  }
}
