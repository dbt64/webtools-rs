import { randomUUID } from 'node:crypto'
import { lstat, mkdir, open, readdir, realpath, rename, rm, rmdir } from 'node:fs/promises'
import { dirname, isAbsolute, join, parse, relative, resolve, sep } from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'
import { fail } from './errors.ts'
import { validateArchivePath } from './manifest.ts'

export class SerialQueue {
  private tail: Promise<unknown> = Promise.resolve()
  run<T>(operation: () => Promise<T>): Promise<T> {
    const result = this.tail.then(operation); this.tail = result.catch(() => undefined); return result
  }
}
function missing(error: unknown): boolean { return Boolean(error && typeof error === 'object' && 'code' in error && error.code === 'ENOENT') }
export function isMissing(error: unknown): boolean { return missing(error) }
function contained(root: string, target: string): boolean { const r = relative(root, target); return r === '' || (!isAbsolute(r) && r !== '..' && !r.startsWith(`..${sep}`)) }

const MAX_MANAGED_LOGICAL_PATH = 640
function validateManagedLogicalPath(value: string): void {
  if (value.length <= 240) { validateArchivePath(value); return }
  if (!value || value.length > MAX_MANAGED_LOGICAL_PATH || /[\\:\x00-\x1f\x7f<>"|?*]/.test(value) || value.startsWith('/')) fail('UNSAFE_PATH')
  const parts = value.replace(/\/$/, '').split('/')
  if (parts.some(part => !part || part.length > 240 || part === '.' || part === '..' || /[. ]$/.test(part)
    || /^(?:con|prn|aux|nul|com[1-9¹²³]|lpt[1-9¹²³])(?:\.|$)/i.test(part))) fail('UNSAFE_PATH')
}

/** Only host-derived paths. Fail closed on any symlink/junction ancestor. */
export class ManagedFs {
  readonly root: string
  private canonicalRoot = ''
  constructor(root: string) { if (!isAbsolute(root)) fail('UNSAFE_PATH'); this.root = resolve(root) }
  async initialize(): Promise<void> {
    const volume = parse(this.root).root; let cursor = volume
    for (const part of this.root.slice(volume.length).split(sep).filter(Boolean)) {
      cursor = join(cursor, part)
      try { const stat = await lstat(cursor); if (stat.isSymbolicLink() || !stat.isDirectory()) fail('UNSAFE_PATH') }
      catch (error) { if (!missing(error)) throw error; await mkdir(cursor) }
    }
    this.canonicalRoot = await realpath(this.root)
    for (const dir of ['packages', 'runtime', 'local-data', 'config', 'data', 'cache', 'logs', 'staging']) await this.mkdir(dir)
  }
  private async checkRoot(): Promise<void> {
    if (!this.canonicalRoot) fail('UNSAFE_PATH')
    const rootStat = await lstat(this.root)
    if (rootStat.isSymbolicLink() || !rootStat.isDirectory() || await realpath(this.root) !== this.canonicalRoot) fail('UNSAFE_PATH')
  }
  async assertSafe(target: string): Promise<void> {
    const absolute = resolve(target); if (!contained(this.root, absolute)) fail('UNSAFE_PATH')
    await this.checkRoot()
    let cursor = this.root
    for (const part of relative(this.root, absolute).split(sep).filter(Boolean)) {
      cursor = join(cursor, part)
      try {
        const stat = await lstat(cursor)
        if (stat.isSymbolicLink() || (!stat.isFile() && !stat.isDirectory()) || !contained(this.canonicalRoot, await realpath(cursor))) fail('UNSAFE_PATH')
        if (cursor !== absolute && !stat.isDirectory()) fail('UNSAFE_PATH')
      } catch (error) { if (!missing(error)) throw error; break }
    }
  }
  // Node entry points must exist. Only the independent local-data walk may
  // create directories, one level at a time under a checked parent.
  private async checkedDirectory(parent: string, part: string, create: boolean): Promise<string> {
    const path = join(parent, part)
    let stat
    try { stat = await lstat(path) }
    catch (error) {
      if (!create || !missing(error)) throw error
      try { await mkdir(path) }
      catch (cause) { if ((cause as NodeJS.ErrnoException).code !== 'EEXIST') throw cause }
      stat = await lstat(path)
    }
    if (stat.isSymbolicLink() || !stat.isDirectory()) fail('UNSAFE_PATH')
    const canonical = await realpath(path)
    if (!contained(parent, canonical) || canonical === parent) fail('UNSAFE_PATH')
    return canonical
  }
  async ensureDirectory(logical: string): Promise<string> {
    try {
      validateManagedLogicalPath(logical)
      if (logical.endsWith('/')) fail('UNSAFE_PATH')
      await this.checkRoot()
      let parent = this.canonicalRoot
      for (const part of logical.split('/')) parent = await this.checkedDirectory(parent, part, true)
      return join(this.root, logical)
    } catch { fail('UNSAFE_PATH') }
  }
  async resolveRuntimeFile(runtime: string, entry: string): Promise<{ canonicalRoot: string; canonicalPreload: string }> {
    try {
      validateManagedLogicalPath(runtime)
      validateManagedLogicalPath(entry)
      validateManagedLogicalPath(runtime + '/' + entry)
      if (entry.endsWith('/')) fail('UNSAFE_PATH')
      await this.checkRoot()
      let canonicalRoot = this.canonicalRoot
      for (const part of runtime.split('/')) canonicalRoot = await this.checkedDirectory(canonicalRoot, part, false)
      const parts = entry.split('/')
      const file = parts.pop()!
      let parent = canonicalRoot
      for (const part of parts) parent = await this.checkedDirectory(parent, part, false)
      const path = join(parent, file)
      const stat = await lstat(path)
      if (stat.isSymbolicLink() || !stat.isFile()) fail('UNSAFE_PATH')
      const canonicalPreload = await realpath(path)
      if (!contained(parent, canonicalPreload) || !contained(canonicalRoot, canonicalPreload)) fail('UNSAFE_PATH')
      return { canonicalRoot, canonicalPreload }
    } catch { fail('UNSAFE_PATH') }
  }
  async path(...parts: string[]): Promise<string> {
    const logical = parts.join('/'); validateManagedLogicalPath(logical)
    const target = resolve(this.root, ...parts); await this.assertSafe(target); return target
  }
  async mkdir(logical: string): Promise<void> {
    validateManagedLogicalPath(logical); const parts = logical.split('/'); let cursor = this.root
    for (const part of parts) {
      cursor = join(cursor, part); await this.assertSafe(cursor)
      try { await mkdir(cursor) } catch (error) { if (!error || typeof error !== 'object' || !('code' in error) || error.code !== 'EEXIST') throw error }
      const stat = await lstat(cursor); if (!stat.isDirectory() || stat.isSymbolicLink()) fail('UNSAFE_PATH')
    }
  }
  async read(logical: string, limit: number): Promise<Buffer> {
    const path = await this.path(logical); const file = await open(path, 'r')
    try {
      const stat = await file.stat(); if (!stat.isFile() || stat.size > limit) fail('STORAGE_LIMIT')
      const chunks: Buffer[] = []; let total = 0
      for (;;) { const chunk = Buffer.alloc(Math.min(65536, limit + 1 - total)); const read = await file.read(chunk); if (!read.bytesRead) break; total += read.bytesRead; if (total > limit) fail('STORAGE_LIMIT'); chunks.push(chunk.subarray(0, read.bytesRead)) }
      await this.assertSafe(path); return Buffer.concat(chunks)
    } finally { await file.close() }
  }
  async listFiles(logical: string): Promise<Array<{ path: string; size: number }>> {
    const root = await this.path(logical)
    try {
      const rootStat = await lstat(root)
      if (rootStat.isSymbolicLink() || !rootStat.isDirectory()) fail('UNSAFE_PATH')
    } catch (error) { if (missing(error)) return []; throw error }
    const files: Array<{ path: string; size: number }> = []
    const visit = async (directory: string, prefix: string): Promise<void> => {
      await this.assertSafe(directory)
      for (const name of await readdir(directory)) {
        const childPath = prefix ? `${prefix}/${name}` : name
        const childLogical = `${logical}/${childPath}`
        const child = await this.path(childLogical)
        const stat = await lstat(child)
        if (stat.isSymbolicLink()) fail('UNSAFE_PATH')
        if (stat.isDirectory()) await visit(child, childPath)
        else if (stat.isFile()) files.push({ path: childPath, size: stat.size })
        else fail('UNSAFE_PATH')
      }
    }
    await visit(root, '')
    return files.sort((left, right) => left.path.localeCompare(right.path))
  }
  async atomicBytes(logical: string, bytes: Uint8Array, mayCommit: () => boolean = () => true): Promise<void> {
    const target = await this.path(logical); const temporary = join(dirname(target), `.write-${randomUUID()}.tmp`)
    const content = Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength)
    await this.assertSafe(temporary)
    try {
      const file = await open(temporary, 'wx')
      try { await file.writeFile(content); await file.sync() } finally { await file.close() }
      const retryDelays = [10, 20, 40, 80, 100]
      for (let attempt = 0; ; attempt++) {
        await this.assertSafe(temporary); await this.assertSafe(target)
        if (!mayCommit()) fail('SESSION_EXPIRED')
        try { await rename(temporary, target); break }
        catch (error) {
          const code = error && typeof error === 'object' && 'code' in error ? error.code : undefined
          if (process.platform !== 'win32' || (code !== 'EPERM' && code !== 'EBUSY') || attempt >= retryDelays.length) throw error
          await delay(retryDelays[attempt])
        }
      }
    }
    finally { await this.assertSafe(temporary); await rm(temporary, { force: true }) }
  }
  async atomicJson(logical: string, value: unknown, mayCommit: () => boolean = () => true): Promise<void> {
    await this.atomicBytes(logical, Buffer.from(JSON.stringify(value)), mayCommit)
  }
  async remove(target: string): Promise<void> {
    const absolute = resolve(target)
    await this.assertSafe(absolute); if (absolute === this.root) fail('UNSAFE_PATH')
    try {
      const canonicalTarget = await realpath(absolute)
      if (!contained(this.canonicalRoot, canonicalTarget)) fail('UNSAFE_PATH')
      await this.removeEntry(absolute, canonicalTarget)
    } catch (error) { if (!missing(error)) throw error }
  }
  private async removeEntry(target: string, expectedCanonicalPath: string): Promise<void> {
    const stat = await lstat(target)
    if (stat.isSymbolicLink() || (!stat.isFile() && !stat.isDirectory())) fail('UNSAFE_PATH')
    const canonicalPath = await realpath(target)
    if (canonicalPath !== expectedCanonicalPath || !contained(this.canonicalRoot, canonicalPath)) fail('UNSAFE_PATH')

    if (stat.isDirectory()) {
      for (const child of await readdir(target)) {
        await this.removeEntry(join(target, child), join(canonicalPath, child))
      }
      const current = await lstat(target)
      if (current.isSymbolicLink() || !current.isDirectory() || await realpath(target) !== expectedCanonicalPath) fail('UNSAFE_PATH')
      await rmdir(target)
      return
    }

    const current = await lstat(target)
    if (current.isSymbolicLink() || !current.isFile() || await realpath(target) !== expectedCanonicalPath) fail('UNSAFE_PATH')
    await rm(target, { force: true })
  }
}
