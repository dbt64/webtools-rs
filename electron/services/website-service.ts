import { randomUUID } from 'node:crypto'
import type { WebsiteCollection, WebsiteEntry, WebsiteOrderByCollection, WebsiteSaveInput } from '../../src/shared/domain.ts'
import type { IpcResult } from '../../src/shared/ipc'
import { openExternalUrl, validateExternalUrl } from './external-opener.ts'
import { DataStore } from './data-store.ts'
import { normalizeWebsiteOrderByCollection, reorderWebsiteCollectionOrder } from './website-order.ts'

function fail<T>(code: string, message: string): IpcResult<T> { return { ok: false, error: { code, message } } }

function validIcon(icon: unknown): icon is string {
  return typeof icon === 'string' && icon.length <= 500_000 && /^data:image\/(?:png|jpeg|gif|webp|x-icon|vnd\.microsoft\.icon);base64,/i.test(icon)
}

export class WebsiteService {
  private readonly store: DataStore

  constructor(store: DataStore) {
    this.store = store
  }

  list(folderId?: string): WebsiteEntry[] {
    const entries = this.store.snapshot().webEntries
    return folderId ? entries.filter((entry) => entry.folderIds.includes(folderId)) : entries
  }

  getOrderByCollection(): WebsiteOrderByCollection {
    const data = this.store.snapshot()
    return normalizeWebsiteOrderByCollection(data.websiteOrderByCollection, data.webEntries, data.bookmarkFolders)
  }

  async reorder(collection: WebsiteCollection, orderedIds: string[]): Promise<IpcResult<WebsiteOrderByCollection>> {
    let updatedOrder: WebsiteOrderByCollection | undefined
    await this.store.update((data) => {
      const nextOrder = reorderWebsiteCollectionOrder(
        data.websiteOrderByCollection,
        collection,
        orderedIds,
        data.webEntries,
        data.bookmarkFolders,
      )
      if (!nextOrder) return data
      updatedOrder = nextOrder
      return { ...data, websiteOrderByCollection: nextOrder }
    })
    return updatedOrder
      ? { ok: true, data: updatedOrder }
      : fail('INVALID_ORDER', '网址顺序与当前收藏夹内容不匹配，请刷新后重试。')
  }

  async save(input: WebsiteSaveInput): Promise<IpcResult<WebsiteEntry>> {
    const name = input.name.trim()
    if (!name || name.length > 120) return fail('INVALID_ENTRY', '请填写 1 到 120 个字符的网址名称。')
    let url: string
    try { url = validateExternalUrl(input.url.trim()).toString() } catch (error) { return fail('INVALID_URL', error instanceof Error ? error.message : '网址格式不正确。') }
    if (input.description !== undefined && (typeof input.description !== 'string' || input.description.length > 1000)) return fail('INVALID_ENTRY', '网址备注不能超过 1000 个字符。')
    if (!Array.isArray(input.folderIds) || input.folderIds.some((folderId) => typeof folderId !== 'string')) return fail('INVALID_FOLDER', '收藏夹编号无效。')
    if (input.favicon != null && !validIcon(input.favicon)) return fail('INVALID_METADATA', '网站图标无效。')
    const folderIds = [...new Set(input.folderIds)]
    try {
      let website!: WebsiteEntry
      let mutationFailure: 'INVALID_FOLDER' | 'NOT_FOUND' | undefined
      await this.store.update((data) => {
        if (folderIds.some((folderId) => !data.bookmarkFolders.some((folder) => folder.id === folderId))) {
          mutationFailure = 'INVALID_FOLDER'
          return data
        }
        const current = input.id ? data.webEntries.find((entry) => entry.id === input.id) : data.webEntries.find((entry) => entry.url === url)
        if (input.id && !current) {
          mutationFailure = 'NOT_FOUND'
          return data
        }
        const favicon = input.favicon === undefined && current && URL.parse(current.url)?.href === url
          ? current.favicon : input.favicon
        website = {
          id: current?.id ?? input.id ?? randomUUID(), name, url,
          description: input.description === undefined ? current?.description : input.description.trim() || undefined,
          ...(favicon ? { favicon } : {}),
          folderIds,
          createdAt: current?.createdAt ?? Date.now(),
        }
        const webEntries = current ? data.webEntries.map((entry) => entry.id === website.id ? website : entry) : [...data.webEntries, website]
        return {
          ...data,
          webEntries,
          websiteOrderByCollection: normalizeWebsiteOrderByCollection(data.websiteOrderByCollection, webEntries, data.bookmarkFolders),
        }
      })
      if (mutationFailure === 'INVALID_FOLDER') return fail('INVALID_FOLDER', '一个或多个收藏夹不存在。')
      if (mutationFailure === 'NOT_FOUND') return fail('NOT_FOUND', '找不到要编辑的网址。')
      return { ok: true, data: website }
    } catch (error) {
      console.warn('[website:save] persistence failed', error)
      return fail('SAVE_ENTRY_FAILED', '无法保存网址，请检查本机数据文件和磁盘空间。')
    }
  }

  async delete(id: string): Promise<IpcResult<void>> {
    let found = false
    try {
      await this.store.update((data) => {
        const webEntries = data.webEntries.filter((entry) => entry.id !== id)
        found = webEntries.length !== data.webEntries.length
        if (!found) return data
        return {
          ...data,
          webEntries,
          websiteOrderByCollection: normalizeWebsiteOrderByCollection(data.websiteOrderByCollection, webEntries, data.bookmarkFolders),
        }
      })
      if (!found) return fail('NOT_FOUND', '找不到要删除的网址。')
      return { ok: true, data: undefined }
    }
    catch (error) { return fail('DELETE_ENTRY_FAILED', error instanceof Error ? error.message : '无法删除网址。') }
  }

  async addWebsiteToFolders(id: string, folderIds: string[]): Promise<IpcResult<WebsiteEntry>> {
    const validIds = [...new Set(folderIds)]
    let updated!: WebsiteEntry
    let mutationFailure: 'NOT_FOUND' | 'INVALID_FOLDER' | undefined
    try {
      await this.store.update((current) => {
        const entry = current.webEntries.find((item) => item.id === id)
        if (!entry) {
          mutationFailure = 'NOT_FOUND'
          return current
        }
        if (validIds.some((folderId) => !current.bookmarkFolders.some((folder) => folder.id === folderId))) {
          mutationFailure = 'INVALID_FOLDER'
          return current
        }
        updated = { ...entry, folderIds: validIds }
        const webEntries = current.webEntries.map((item) => item.id === id ? updated : item)
        return {
          ...current,
          webEntries,
          websiteOrderByCollection: normalizeWebsiteOrderByCollection(current.websiteOrderByCollection, webEntries, current.bookmarkFolders),
        }
      })
      if (mutationFailure === 'NOT_FOUND') return fail('NOT_FOUND', '找不到这个网址。')
      if (mutationFailure === 'INVALID_FOLDER') return fail('INVALID_FOLDER', '一个或多个收藏夹不存在。')
      return { ok: true, data: updated }
    }
    catch (error) { return fail('SAVE_ENTRY_FAILED', error instanceof Error ? error.message : '无法更新网址收藏夹。') }
  }

  async cacheMetadata(id: string, { url, favicon }: { url: string; favicon: string }): Promise<IpcResult<WebsiteEntry>> {
    if (!validIcon(favicon)) return fail('INVALID_METADATA', '网站图标无效。')
    const expected = URL.parse(url)
    if (!expected) return fail('INVALID_URL', '网址格式不正确。')
    let result: IpcResult<WebsiteEntry> = fail('NOT_FOUND', '找不到这个网址。')
    try {
      await this.store.update(data => {
        const entry = data.webEntries.find(item => item.id === id)
        if (!entry) return data
        if (entry.url !== url && URL.parse(entry.url)?.href !== expected.href) {
          result = fail('STALE_URL', '网址已更改，请重新获取图标。')
          return data
        }
        const updated = { ...entry, favicon }
        result = { ok: true, data: updated }
        return { ...data, webEntries: data.webEntries.map(item => item.id === id ? updated : item) }
      })
      return result
    }
    catch (error) { return fail('SAVE_ENTRY_FAILED', error instanceof Error ? error.message : '无法保存网站图标。') }
  }

  async open(id: string): Promise<IpcResult<void>> {
    const entry = this.store.snapshot().webEntries.find((item) => item.id === id)
    if (!entry) return fail('NOT_FOUND', '找不到这个网址。')
    try { await openExternalUrl(entry.url); return { ok: true, data: undefined } }
    catch (error) { return fail('OPEN_URL_FAILED', error instanceof Error ? error.message : '无法打开这个网址。') }
  }
}
