import { randomUUID } from 'node:crypto'
import type { Dirent } from 'node:fs'
import { lstat, open, readdir, realpath, rename } from 'node:fs/promises'
import { isAbsolute, join, relative, sep } from 'node:path'
import type { RuntimeFileV3 } from 'webtools-plugin-sdk/internal/runtime-v3/manifest-v3.mjs'
import type { ValidatedRuntimeResourceV3 } from 'webtools-plugin-sdk/internal/runtime-v3/package-v3.mjs'
import { ManagedFs } from './managed-fs.ts'
import { fail } from './errors.ts'
import { traceWindowStartup } from '../services/window-startup.ts'

const VERIFY_CONCURRENCY = 96

function notFound(error: unknown): boolean { return Boolean(error && typeof error === 'object' && 'code' in error && error.code === 'ENOENT') }
function contained(root: string, target: string): boolean {
  const path = relative(root, target)
  return path === '' || (!isAbsolute(path) && path !== '..' && !path.startsWith(`..${sep}`))
}

function mapVerifyFsError(error: unknown): never {
  if (notFound(error) || (error && typeof error === 'object' && 'code' in error && (error.code === 'ENOTDIR' || error.code === 'EISDIR'))) {
    fail('INTEGRITY_FAILED')
  }
  throw error
}

async function verifyResolvedRuntimePackage(root: string, inventory: readonly RuntimeFileV3[], resources: readonly ValidatedRuntimeResourceV3[]): Promise<void> {
  const expected = new Map(inventory.map(item => [item.path, item]))
  const bytesByPath = new Map(resources.map(resource => [resource.canonicalPath, resource.bytes]))
  if (expected.size !== inventory.length || bytesByPath.size !== resources.length || expected.size !== bytesByPath.size) fail('INTEGRITY_FAILED')
  const expectedDirectories = new Set<string>()
  for (const path of expected.keys()) {
    const parts = path.split('/')
    for (let index = 1; index < parts.length; index++) expectedDirectories.add(parts.slice(0, index).join('/'))
  }

  let rootStat: Awaited<ReturnType<typeof lstat>>
  let canonicalRoot: string
  try {
    [rootStat, canonicalRoot] = await Promise.all([lstat(root), realpath(root)])
  } catch (error) { mapVerifyFsError(error) }
  if (rootStat.isSymbolicLink() || !rootStat.isDirectory()) fail('UNSAFE_PATH')

  const seenFiles = new Set<string>()
  const seenDirectories = new Set<string>()
  const fileTasks: Array<{ logical: string; absolute: string; expectedBytes: Buffer }> = []

  // 单轮并行检验全部已知目录的符号链接逃逸与直属清单完整性，避免深层目录递归等待
  const allDirectories = ['', ...expectedDirectories]
  await Promise.all(allDirectories.map(async logical => {
    const absolute = logical ? join(root, logical) : root
    let dirStat: Awaited<ReturnType<typeof lstat>>
    let dirCanonical: string
    let entries: Dirent[]
    try {
      [dirStat, dirCanonical, entries] = await Promise.all([
        lstat(absolute),
        realpath(absolute),
        readdir(absolute, { withFileTypes: true }),
      ])
    } catch (error) { mapVerifyFsError(error) }
    if (dirStat.isSymbolicLink() || !dirStat.isDirectory() || !contained(canonicalRoot, dirCanonical)) fail('UNSAFE_PATH')
    if (logical) seenDirectories.add(logical)
    for (const entry of entries) {
      if (entry.isSymbolicLink()) fail('UNSAFE_PATH')
      const childLogical = logical ? `${logical}/${entry.name}` : entry.name
      const childAbsolute = join(absolute, entry.name)
      let isDir = entry.isDirectory()
      let isFile = entry.isFile()
      if (!isDir && !isFile) {
        let fallback: Awaited<ReturnType<typeof lstat>>
        try { fallback = await lstat(childAbsolute) } catch (error) { mapVerifyFsError(error) }
        if (fallback.isSymbolicLink() || (!fallback.isFile() && !fallback.isDirectory())) fail('UNSAFE_PATH')
        isDir = fallback.isDirectory()
        isFile = fallback.isFile()
      }
      if (isDir) {
        if (!expectedDirectories.has(childLogical)) fail('INTEGRITY_FAILED')
      } else {
        const expectedBytes = bytesByPath.get(childLogical)
        if (!expected.has(childLogical) || !expectedBytes) fail('INTEGRITY_FAILED')
        fileTasks.push({ logical: childLogical, absolute: childAbsolute, expectedBytes })
      }
    }
  }))

  if (fileTasks.length !== expected.size || seenDirectories.size !== expectedDirectories.size
    || [...expectedDirectories].some(path => !seenDirectories.has(path))) fail('INTEGRITY_FAILED')

  // 高并发、最小轮次文件句柄校验：open -> 并行 (fstat + 定长单次 read + lstat) -> close
  const workerCount = Math.min(VERIFY_CONCURRENCY, fileTasks.length)
  let nextIndex = 0
  await Promise.all(Array.from({ length: workerCount }, async () => {
    while (nextIndex < fileTasks.length) {
      const task = fileTasks[nextIndex++]!
      const expectedBytes = task.expectedBytes
      let file: Awaited<ReturnType<typeof open>>
      try { file = await open(task.absolute, 'r') } catch (error) { mapVerifyFsError(error) }
      try {
        const buffer = Buffer.allocUnsafe(expectedBytes.length + 1)
        const [fdStat, firstRead, afterRead] = await Promise.all([
          file.stat(),
          file.read(buffer, 0, expectedBytes.length + 1, 0),
          lstat(task.absolute),
        ])
        if (!fdStat.isFile() || afterRead.isSymbolicLink() || !afterRead.isFile()) fail('UNSAFE_PATH')
        if (fdStat.size !== expectedBytes.length || afterRead.size !== expectedBytes.length
          || afterRead.dev !== fdStat.dev || afterRead.ino !== fdStat.ino) fail('INTEGRITY_FAILED')
        let total = firstRead.bytesRead
        if (total > expectedBytes.length) fail('INTEGRITY_FAILED')
        if (total < expectedBytes.length && total > 0) {
          while (total < expectedBytes.length + 1) {
            const want = expectedBytes.length + 1 - total
            const result = await file.read(buffer, total, want, total)
            if (!result.bytesRead) break
            total += result.bytesRead
            if (total > expectedBytes.length) fail('INTEGRITY_FAILED')
            if (result.bytesRead < want) break
          }
        }
        if (total !== expectedBytes.length || !buffer.subarray(0, expectedBytes.length).equals(expectedBytes)) fail('INTEGRITY_FAILED')
        seenFiles.add(task.logical)
      } finally {
        await file.close()
      }
    }
  }))
  if (seenFiles.size !== expected.size || [...expected.keys()].some(path => !seenFiles.has(path))) fail('INTEGRITY_FAILED')
  traceWindowStartup('plugin-materialize-verify-done')
}

export async function verifyMaterializedRuntimePackage(fs: ManagedFs, logicalRoot: string, inventory: readonly RuntimeFileV3[], resources: readonly ValidatedRuntimeResourceV3[]): Promise<void> {
  const root = await fs.path(logicalRoot)
  await verifyResolvedRuntimePackage(root, inventory, resources)
}

export async function materializeRuntimePackage(
  fs: ManagedFs,
  logicalRoot: string,
  inventory: readonly RuntimeFileV3[],
  resources: readonly ValidatedRuntimeResourceV3[],
  mayCommit: () => boolean,
  verify: typeof verifyMaterializedRuntimePackage = verifyMaterializedRuntimePackage,
): Promise<{ created: boolean }> {
  const destination = await fs.path(logicalRoot)
  try {
    const stat = await lstat(destination)
    if (!stat.isDirectory() || stat.isSymbolicLink()) fail('UNSAFE_PATH')
    await verify(fs, logicalRoot, inventory, resources)
    return { created: false }
  } catch (error) { if (!notFound(error)) throw error }

  const stageLogical = `staging/${randomUUID()}-runtime`
  const stage = await fs.path(stageLogical)
  let created = false
  try {
    await fs.mkdir(stageLogical)
    const resourcesByPath = new Map(resources.map(resource => [resource.canonicalPath, resource]))
    if (resourcesByPath.size !== inventory.length || inventory.some(item => !resourcesByPath.has(item.path))) fail('INVENTORY_MISMATCH')
    const directories = new Set<string>()
    for (const item of inventory) {
      const parts = item.path.split('/')
      for (let index = 1; index < parts.length; index++) directories.add(parts.slice(0, index).join('/'))
    }
    for (const directory of [...directories].sort((left, right) => left.split('/').length - right.split('/').length || left.localeCompare(right))) {
      await fs.mkdir(`${stageLogical}/${directory}`)
    }
    for (const item of inventory) {
      if (!mayCommit()) fail('INTENT_SUPERSEDED')
      const resource = resourcesByPath.get(item.path)!
      const targetLogical = `${stageLogical}/${item.path}`
      const target = await fs.path(targetLogical)
      const file = await open(target, 'wx')
      try { await file.writeFile(resource.bytes); await file.sync() } finally { await file.close() }
    }
    if (!mayCommit()) fail('INTENT_SUPERSEDED')
    const parent = logicalRoot.split('/').slice(0, -1).join('/')
    await fs.mkdir(parent)
    await fs.assertSafe(destination)
    try { await lstat(destination); fail('INTEGRITY_FAILED') }
    catch (error) { if (!notFound(error)) throw error }
    await rename(stage, destination)
    created = true
    await verify(fs, logicalRoot, inventory, resources)
    return { created }
  } catch (error) {
    if (created) await fs.remove(destination)
    throw error
  } finally {
    await fs.remove(stage)
  }
}
