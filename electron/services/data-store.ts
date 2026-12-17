import { randomUUID } from 'node:crypto'
import { readFile, writeFile } from 'node:fs/promises'
import { replaceLocalFile } from './atomic-file.ts'
import { createDefaultAppData, DEFAULT_SEARCH_ENGINES, type AppData, type AppSettings, type BookmarkFolder, type WebsiteEntry } from '../../src/shared/domain.ts'
import { sanitizeAppSearchMemory } from '../../src/shared/app-search-memory.ts'
import { normalizeSharedAISettings } from '../../src/shared/ai-config.ts'
import { normalizeTranslationSettings } from '../../src/shared/translation-contracts.ts'
import { normalizeTranslation2WorkspaceSettings } from '../../src/shared/translation2-contracts.ts'
import { normalizeWebsiteOrderByCollection } from './website-order.ts'

type LegacyV2AppData = Omit<AppData, 'settings' | 'appSearchMemory' | 'websiteOrderByCollection'> & { appSearchMemory?: unknown; websiteOrderByCollection?: unknown } & {
  settings: Omit<AppSettings, 'theme' | 'palette' | 'launcherDisplayMode' | 'sharedAI' | 'translation' | 'translation2' | 'pluginFeatureShortcuts'>
    & Partial<Pick<AppSettings, 'theme' | 'palette' | 'launcherDisplayMode' | 'sharedAI' | 'translation' | 'translation2' | 'pluginFeatureShortcuts'>>
}

function isRecord(value: unknown): value is Record<string, unknown> { return typeof value === 'object' && value !== null && !Array.isArray(value) }
const isString = (value: unknown): value is string => typeof value === 'string'

function validV1(value: unknown): value is Record<string, any> {
  return isRecord(value) && value.version === 1 && Array.isArray(value.webEntries) && Array.isArray(value.tools)
    && Array.isArray(value.bookmarkFolders) && Array.isArray(value.bookmarks) && isRecord(value.settings)
    && (value.settings.defaultSearchProvider === undefined || ['google', 'baidu', 'bilibili'].includes(String(value.settings.defaultSearchProvider)))
    && (value.settings.aiBaseUrl === undefined || isString(value.settings.aiBaseUrl))
    && (value.settings.aiModel === undefined || isString(value.settings.aiModel))
    && value.webEntries.every((x: unknown) => isRecord(x) && isString(x.id) && isString(x.name) && isString(x.url))
    && value.bookmarkFolders.every((x: unknown) => isRecord(x) && isString(x.id) && isString(x.name) && typeof x.createdAt === 'number')
    && value.bookmarks.every((x: unknown) => isRecord(x) && isString(x.id) && isString(x.folderId) && isString(x.title) && isString(x.url) && typeof x.createdAt === 'number')
}

function validV2(value: unknown): value is LegacyV2AppData {
  if (!isRecord(value) || value.version !== 2 || !Array.isArray(value.webEntries) || !Array.isArray(value.bookmarkFolders) || !isRecord(value.settings)) return false
  const s = value.settings
  return Array.isArray(s.searchEngines) && s.searchEngines.every((x: unknown) => isRecord(x) && isString(x.id) && isString(x.name) && isString(x.template) && typeof x.enabled === 'boolean' && typeof x.builtIn === 'boolean' && typeof x.order === 'number')
    && isString(s.defaultSearchEngineId) && isString(s.quickSearchShortcut) && typeof s.launchOnStartup === 'boolean'
    && ['grid', 'list'].includes(String(s.websiteLayout)) && typeof s.everythingEnabled === 'boolean' && isString(s.everythingEsPath)
    && isString(s.aiBaseUrl) && isString(s.aiModel)
    && (s.pluginFeatureShortcuts === undefined || Array.isArray(s.pluginFeatureShortcuts) && s.pluginFeatureShortcuts.every((item: unknown) => isRecord(item) && isString(item.pluginId) && isString(item.featureId) && isString(item.shortcut)))
    && (s.theme === undefined || s.theme === 'light' || s.theme === 'dark' || s.theme === 'system')
    && (s.palette === undefined || s.palette === 'minimal' || s.palette === 'fluenzy')
    && (s.launcherDisplayMode === undefined || s.launcherDisplayMode === 'compact' || s.launcherDisplayMode === 'expanded')
    && value.webEntries.every((x: unknown) => isRecord(x) && isString(x.id) && isString(x.name) && isString(x.url) && Array.isArray(x.folderIds) && x.folderIds.every(isString) && typeof x.createdAt === 'number')
    && value.bookmarkFolders.every((x: unknown) => isRecord(x) && isString(x.id) && isString(x.name) && typeof x.createdAt === 'number')
}

function normalizeV2(input: LegacyV2AppData): AppData {
  return {
    ...input,
    websiteOrderByCollection: normalizeWebsiteOrderByCollection(input.websiteOrderByCollection, input.webEntries, input.bookmarkFolders),
    appSearchMemory: sanitizeAppSearchMemory(input.appSearchMemory),
    settings: {
      ...input.settings,
      theme: input.settings.theme ?? 'dark',
      palette: input.settings.palette ?? 'minimal',
      launcherDisplayMode: input.settings.launcherDisplayMode ?? 'compact',
      pluginFeatureShortcuts: input.settings.pluginFeatureShortcuts ?? [],
      sharedAI: normalizeSharedAISettings(input.settings.sharedAI, input.settings.aiBaseUrl, input.settings.aiModel),
      translation: normalizeTranslationSettings(input.settings.translation),
      translation2: normalizeTranslation2WorkspaceSettings(input.settings.translation2),
    },
  }
}

function canonicalUrl(raw: string): string {
  try { return new URL(raw).toString() } catch { return raw.trim() }
}

export function migrateV1ToV2(input: unknown): AppData {
  if (!validV1(input)) throw new Error('Invalid v1 local data format')
  const result = createDefaultAppData()
  const byUrl = new Map<string, WebsiteEntry>()
  const add = (url: string, incoming: Partial<WebsiteEntry>) => {
    const key = canonicalUrl(url)
    const current = byUrl.get(key)
    if (!current) {
      byUrl.set(key, { id: incoming.id ?? crypto.randomUUID(), name: incoming.name ?? key, url: key, description: incoming.description, favicon: incoming.favicon, folderIds: incoming.folderIds ?? [], createdAt: incoming.createdAt ?? Date.now() })
      return
    }
    byUrl.set(key, {
      ...current,
      name: current.name || incoming.name || key,
      description: incoming.description || current.description,
      favicon: current.favicon || incoming.favicon,
      folderIds: [...new Set([...current.folderIds, ...(incoming.folderIds ?? [])])],
      createdAt: Math.min(current.createdAt, incoming.createdAt ?? current.createdAt),
    })
  }

  for (const entry of input.webEntries) add(entry.url, { id: entry.id, name: entry.name, description: entry.description, folderIds: [], createdAt: entry.createdAt })
  for (const bookmark of input.bookmarks as { id: string; folderId: string; title: string; url: string; favicon?: string; createdAt: number }[]) add(bookmark.url, { id: bookmark.id, name: bookmark.title, favicon: bookmark.favicon, folderIds: [bookmark.folderId], createdAt: bookmark.createdAt })
  result.webEntries = [...byUrl.values()]
  result.bookmarkFolders = (input.bookmarkFolders as BookmarkFolder[]).map((f) => ({ ...f }))
  const provider = ['google', 'baidu', 'bilibili'].includes(String(input.settings.defaultSearchProvider)) ? String(input.settings.defaultSearchProvider) : 'google'
  result.settings = {
    ...result.settings,
    searchEngines: DEFAULT_SEARCH_ENGINES.map((engine) => ({ ...engine })),
    defaultSearchEngineId: provider,
    aiBaseUrl: typeof input.settings.aiBaseUrl === 'string' ? input.settings.aiBaseUrl : '',
    aiModel: typeof input.settings.aiModel === 'string' ? input.settings.aiModel : '',
  }
  return result
}

async function readOptional(path: string): Promise<Buffer | undefined> {
  try { return await readFile(path) }
  catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return undefined
    throw error
  }
}

function decode(bytes: Buffer): unknown {
  try { return JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(bytes)) }
  catch { return undefined }
}

export class DataStore {
  private readonly filePath: string
  private data: AppData = createDefaultAppData()
  private pending: Promise<void> = Promise.resolve()
  private loaded = false
  private recoveryMessage: string | null = null
  constructor(filePath: string) { this.filePath = filePath }

  private enqueue(operation: () => Promise<AppData>): Promise<AppData> {
    const result = this.pending.then(operation)
    this.pending = result.then(() => undefined, () => undefined)
    return result
  }

  load(): Promise<AppData> {
    return this.enqueue(async () => {
      this.loaded = false
      this.recoveryMessage = null
      this.data = await this.readOrRecover()
      this.loaded = true
      return this.snapshot()
    })
  }

  private async readOrRecover(): Promise<AppData> {
    const bytes = await readOptional(this.filePath)
    const parsed = bytes && decode(bytes)
    if (validV2(parsed)) return normalizeV2(parsed)
    if (isRecord(parsed) && typeof parsed.version === 'number' && parsed.version > 2) {
      throw new Error('本地数据版本较新，请使用新版 WebTools 打开。')
    }
    if (bytes && validV1(parsed)) {
      const backupPath = `${this.filePath}.v1.bak`
      try {
        const existingBackup = await readOptional(backupPath)
        if (!existingBackup) await writeFile(backupPath, bytes, { flag: 'wx', flush: true })
        else if (!existingBackup.equals(bytes)) throw new Error('旧版数据备份已存在且与当前数据不一致；为避免覆盖备份，迁移已停止。')
        const migrated = migrateV1ToV2(parsed)
        await this.persist(migrated)
        this.recoveryMessage = `旧版数据已迁移；原始数据备份位于 ${backupPath}`
        return migrated
      } catch (error) {
        this.recoveryMessage = `数据迁移失败，原始文件已保留：${error instanceof Error ? error.message : '未知错误'}`
        throw new Error(this.recoveryMessage)
      }
    }
    const backup = await readOptional(`${this.filePath}.bak`)
    let recovered: AppData
    if (backup) {
      const previous = decode(backup)
      if (!validV2(previous)) throw new Error('本地数据及备份均不可用，已停止写入并保留原文件。')
      recovered = normalizeV2(previous)
      this.recoveryMessage = '已从上一版备份恢复本地数据。'
    } else {
      recovered = createDefaultAppData()
    }
    if (bytes) {
      const copy = `${this.filePath}.corrupt-${randomUUID()}`
      await writeFile(copy, bytes, { flag: 'wx', flush: true })
      this.recoveryMessage = `${this.recoveryMessage ?? '已恢复默认设置。'}损坏的原文件保存在 ${copy}`
    }
    await this.persist(recovered)
    return recovered
  }

  getRecoveryMessage(): string | null { return this.recoveryMessage }
  snapshot(): AppData { return structuredClone(this.data) }
  async update(mutator: (current: AppData) => AppData): Promise<AppData> {
    const operation = this.enqueue(async () => {
      if (!this.loaded) throw new Error('本地数据尚未加载。')
      const next = structuredClone(mutator(this.snapshot()))
      if (!validV2(next)) throw new Error('本地数据格式无效。')
      await replaceLocalFile(`${this.filePath}.bak`, JSON.stringify(this.data))
      await this.persist(next)
      this.data = next
      return this.snapshot()
    })
    try { return await operation } catch { throw new Error('无法保存本机数据，请检查磁盘空间和文件权限。') }
  }
  private async persist(data: AppData): Promise<void> {
    await replaceLocalFile(this.filePath, JSON.stringify(data, null, 2))
  }
}
