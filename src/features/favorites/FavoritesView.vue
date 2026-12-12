<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { ChevronDown, ChevronRight, FolderInput, LayoutGrid, List, MoreVertical, Pencil, Plus, RefreshCw, Trash2 } from '@lucide/vue'
import type { BookmarkFolder, WebsiteCollection, WebsiteEntry, WebsiteOrderByCollection, WebsiteSaveInput } from '@/shared/domain'
import BookmarkDialog from '../bookmarks/BookmarkDialog.vue'
import Favicon from '../bookmarks/Favicon.vue'
import { resolveFaviconDataUrl } from '../bookmarks/favicon-rasterizer'
import EntryEditor from '../entries/EntryEditor.vue'
import DeleteConfirmationDialog from './DeleteConfirmationDialog.vue'
import FolderNameDialog from './FolderNameDialog.vue'
import { buildFavoriteSections, moveFavoriteRelativeTo } from './favorites-model'

const emit = defineEmits<{ countChange: [count: number] }>()
const page = ref<HTMLElement | null>(null)
const websites = ref<WebsiteEntry[]>([])
const folders = ref<BookmarkFolder[]>([])
const websiteOrder = ref<WebsiteOrderByCollection>({ unclassified: [], folders: {} })
const collapsed = ref(new Set<string>())
const activeCollection = ref('all')
const websiteLayout = ref<'grid' | 'list'>('grid')
const savingLayout = ref(false)
const loading = ref(true)
let initialized = false
const errorMessage = ref('')
const sections = computed(() => {
  const groups = buildFavoriteSections(folders.value, websites.value, websiteOrder.value)
  if (!groups.some(group => group.id === 'uncategorized')) groups.push({ id: 'uncategorized', name: '未分类', websites: [] })
  return groups
})
const displaySections = computed(() => {
  if (activeCollection.value !== 'all') return sections.value.filter(section => section.id === activeCollection.value)
  const seen = new Set<string>()
  return sections.value.filter(section => section.id !== 'uncategorized' || section.websites.length > 0).map(section => ({
    ...section,
    websites: section.websites.filter(website => {
      if (seen.has(website.id)) return false
      seen.add(website.id)
      return true
    }),
  }))
})

const folderDialogOpen = ref(false)
const editingFolder = ref<BookmarkFolder | null>(null)
const savingFolder = ref(false)
const folderError = ref('')
const websiteEditorOpen = ref(false)
const editingWebsite = ref<WebsiteEntry | null>(null)
const savingWebsite = ref(false)
const websiteError = ref('')
const refreshingWebsiteId = ref<string | null>(null)
const moving = ref<{ website: WebsiteEntry; collection: string } | null>(null)
const savingMove = ref(false)
const moveError = ref('')
let createdMoveFolder: BookmarkFolder | null = null
const deletionTarget = ref<{ kind: 'folder'; folder: BookmarkFolder } | { kind: 'website'; website: WebsiteEntry } | null>(null)
const deleting = ref(false)
const deletionError = ref('')

type DropTarget = { kind: 'website'; id: string; after: boolean } | { kind: 'folder'; id: string }
type DragStart = { id: string; collection: string; pointerId: number; x: number; y: number; moved: boolean }
let dragStart: DragStart | null = null
let suppressOpen = false
const draggedId = ref('')
const dropTarget = ref<DropTarget | null>(null)
const savingOrder = ref(false)

function websiteDomain(website: WebsiteEntry): string {
  try { return new URL(website.url).hostname.replace(/^www\./i, '') } catch { return website.url }
}

async function refresh(): Promise<boolean> {
  loading.value = true
  errorMessage.value = ''
  try {
    const [loadedFolders, loadedWebsites, loadedOrder, settings] = await Promise.all([
      window.desktop.listBookmarkFolders(),
      window.desktop.listWebsites(),
      window.desktop.getWebsiteOrder(),
      initialized ? Promise.resolve(null) : window.desktop.getSettings(),
    ])
    folders.value = loadedFolders
    websites.value = loadedWebsites
    websiteOrder.value = loadedOrder
    if (settings) websiteLayout.value = settings.websiteLayout
    initialized = true
    emit('countChange', loadedWebsites.length)
    if (!['all', 'uncategorized'].includes(activeCollection.value) && !loadedFolders.some(folder => folder.id === activeCollection.value)) {
      activeCollection.value = 'all'
    }
    return true
  } catch {
    errorMessage.value = '网址暂时无法加载，请稍后重试。'
    return false
  } finally {
    loading.value = false
  }
}

function selectCollection(id: string): void {
  clearDrag()
  activeCollection.value = id
  collapsed.value.delete(id)
}

function toggleFolder(id: string): void {
  if (collapsed.value.has(id)) collapsed.value.delete(id)
  else collapsed.value.add(id)
}

async function changeLayout(layout: 'grid' | 'list'): Promise<void> {
  if (savingLayout.value || layout === websiteLayout.value) return
  const previous = websiteLayout.value
  clearDrag()
  websiteLayout.value = layout
  savingLayout.value = true
  errorMessage.value = ''
  try {
    const result = await window.desktop.updateSettings({ websiteLayout: layout })
    if (!result.ok) {
      websiteLayout.value = previous
      errorMessage.value = result.error.message
    }
  } catch {
    websiteLayout.value = previous
    errorMessage.value = '保存显示方式失败，请重试。'
  } finally {
    savingLayout.value = false
  }
}

function openFolderDialog(folder: BookmarkFolder | null = null): void {
  editingFolder.value = folder
  folderError.value = ''
  folderDialogOpen.value = true
}

async function saveFolder(name: string): Promise<void> {
  if (savingFolder.value) return
  savingFolder.value = true
  folderError.value = ''
  try {
    const result = await window.desktop.saveBookmarkFolder({ id: editingFolder.value?.id, name })
    if (!result.ok) {
      folderError.value = result.error.message
      return
    }
    const created = !editingFolder.value
    folderDialogOpen.value = false
    if (await refresh() && created) selectCollection(result.data.id)
  } catch {
    folderError.value = '保存收藏夹失败，请重试。'
  } finally {
    savingFolder.value = false
  }
}

function showWebsiteEditor(website: WebsiteEntry | null = null): void {
  editingWebsite.value = website
  websiteError.value = ''
  websiteEditorOpen.value = true
}

async function saveWebsite(value: WebsiteSaveInput): Promise<void> {
  if (savingWebsite.value) return
  savingWebsite.value = true
  websiteError.value = ''
  try {
    const result = await window.desktop.saveWebsite({ ...value, folderIds: [...value.folderIds] })
    if (!result.ok) {
      websiteError.value = result.error.message
      return
    }
    websiteEditorOpen.value = false
    await refresh()
  } catch {
    websiteError.value = '保存网址失败，请重试。'
  } finally {
    savingWebsite.value = false
  }
}

function closeWebsiteMenu(event: MouseEvent | KeyboardEvent): void {
  const menu = (event.currentTarget as HTMLElement | null)?.closest('details')
  const wasOpen = menu?.open
  if (menu) menu.open = false
  if (wasOpen) menu?.querySelector('summary')?.focus()
}

function closeOutsideMenu(event: PointerEvent): void {
  page.value?.querySelectorAll<HTMLDetailsElement>('.favorite-site-menu[open]').forEach(menu => {
    if (event.target instanceof Node && !menu.contains(event.target)) menu.open = false
  })
}

async function openWebsite(website: WebsiteEntry, event: MouseEvent): Promise<void> {
  if (event.detail && suppressOpen) return
  errorMessage.value = ''
  try {
    const result = await window.desktop.openWebsite(website.id)
    if (!result.ok) errorMessage.value = result.error.message
  } catch {
    errorMessage.value = '打开网址失败，请重试。'
  }
}

async function refreshWebsiteFavicon(website: WebsiteEntry): Promise<void> {
  if (refreshingWebsiteId.value) return
  const { id, url } = website
  refreshingWebsiteId.value = id
  errorMessage.value = ''
  try {
    const metadata = await window.desktop.fetchWebsiteMetadata(url)
    if (!metadata.ok) {
      errorMessage.value = metadata.error.message
      return
    }
    const favicon = await resolveFaviconDataUrl(metadata.data)
    if (!favicon) {
      errorMessage.value = `未能获取「${website.name}」的网站图标，请确认网络或代理状态后重试。`
      return
    }
    const saved = await window.desktop.cacheWebsiteMetadata(id, { url, favicon })
    if (!saved.ok) {
      errorMessage.value = saved.error.message
      return
    }
    await refresh()
  } catch {
    errorMessage.value = '重新获取网站图标失败，请重试。'
  } finally {
    refreshingWebsiteId.value = null
  }
}

function openMoveDialog(website: WebsiteEntry, collection: string): void {
  moving.value = { website, collection }
  moveError.value = ''
  createdMoveFolder = null
}

async function moveWebsite(destination: { folderId?: string; newFolderName?: string }): Promise<void> {
  const target = moving.value
  if (!target || savingMove.value) return
  savingMove.value = true
  moveError.value = ''
  try {
    let folderId = destination.folderId
    const folderName = destination.newFolderName
    if (folderName) {
      if (createdMoveFolder?.name !== folderName) {
        const result = await window.desktop.saveBookmarkFolder({ name: folderName })
        if (!result.ok) {
          moveError.value = result.error.message
          return
        }
        createdMoveFolder = result.data
        folders.value = [...folders.value, result.data]
      }
      folderId = createdMoveFolder.id
    }
    const folderIds = folderId ? [...new Set([...target.website.folderIds.filter(id => id !== target.collection), folderId])] : []
    const result = await window.desktop.addWebsiteToFolders(target.website.id, folderIds)
    if (!result.ok) {
      moveError.value = result.error.message
      return
    }
    moving.value = null
    await refresh()
  } catch {
    moveError.value = '移动网址失败，请重试。'
  } finally {
    savingMove.value = false
  }
}

function prepareDeletion(target: NonNullable<typeof deletionTarget.value>): void {
  clearDrag()
  deletionError.value = ''
  deletionTarget.value = target
}

async function confirmDeletion(): Promise<void> {
  const target = deletionTarget.value
  if (!target || deleting.value) return
  deleting.value = true
  deletionError.value = ''
  try {
    const result = target.kind === 'folder'
      ? await window.desktop.deleteBookmarkFolder(target.folder.id)
      : await window.desktop.deleteWebsite(target.website.id)
    if (!result.ok) {
      deletionError.value = result.error.message
      return
    }
    deletionTarget.value = null
    await refresh()
  } catch {
    deletionError.value = '删除失败，请重试。'
  } finally {
    deleting.value = false
  }
}

function beginDrag(website: WebsiteEntry, collection: string, event: PointerEvent): void {
  suppressOpen = false
  if (!event.isPrimary || event.button !== 0 || event.pointerType === 'touch' || savingOrder.value) return
  dragStart = { id: website.id, collection, pointerId: event.pointerId, x: event.clientX, y: event.clientY, moved: false }
}

function dragPointer(event: PointerEvent): void {
  const source = dragStart
  if (!source || source.pointerId !== event.pointerId) return
  if (!source.moved && Math.hypot(event.clientX - source.x, event.clientY - source.y) < 5) return
  source.moved = true
  draggedId.value = source.id

  const hit = document.elementFromPoint(event.clientX, event.clientY)
  const card = hit?.closest<HTMLElement>('[data-website-id]')
  const folder = hit?.closest<HTMLElement>('[data-website-folder]')?.dataset.websiteFolder
    ?? card?.dataset.websiteCollection
  const targetId = card?.dataset.websiteId
  if (!hit || !page.value?.contains(hit)) {
    dropTarget.value = null
  } else if (card && targetId && targetId !== source.id && card.dataset.websiteCollection === source.collection) {
    const bounds = card.getBoundingClientRect()
    const after = websiteLayout.value === 'grid'
      ? event.clientX >= bounds.left + bounds.width / 2
      : event.clientY >= bounds.top + bounds.height / 2
    dropTarget.value = { kind: 'website', id: targetId, after }
  } else if (folder && folder !== source.collection && folder !== 'uncategorized' && source.collection === 'uncategorized') {
    dropTarget.value = { kind: 'folder', id: folder }
  } else {
    dropTarget.value = null
  }
}

function clearDrag(): void {
  dragStart = null
  draggedId.value = ''
  dropTarget.value = null
}

function releaseDrag(event: PointerEvent): void {
  const source = dragStart
  if (!source || source.pointerId !== event.pointerId) return
  if (source.moved) dragPointer(event)
  const target = dropTarget.value
  clearDrag()
  if (!source.moved) return
  suppressOpen = true
  if (target) void persistDrop(source, target)
}

async function persistDrop(source: DragStart, target: DropTarget): Promise<void> {
  savingOrder.value = true
  errorMessage.value = ''
  try {
    if (target.kind === 'folder') {
      const result = await window.desktop.addWebsiteToFolders(source.id, [target.id])
      if (!result.ok) errorMessage.value = result.error.message
      else await refresh()
      return
    }
    const group = sections.value.find(section => section.id === source.collection)
    if (!group) return
    const order = moveFavoriteRelativeTo(group.websites.map(website => website.id), source.id, target.id, target.after)
    if (!order) return
    const collection: WebsiteCollection = source.collection === 'uncategorized'
      ? { kind: 'unclassified' }
      : { kind: 'folder', folderId: source.collection }
    const result = await window.desktop.reorderWebsites(collection, order)
    if (!result.ok) errorMessage.value = result.error.message
    else websiteOrder.value = result.data
  } catch {
    errorMessage.value = '保存网址顺序失败，请重试。'
  } finally {
    savingOrder.value = false
  }
}

onMounted(() => {
  void refresh()
  window.addEventListener('pointerdown', closeOutsideMenu)
  window.addEventListener('pointermove', dragPointer)
  window.addEventListener('pointerup', releaseDrag)
  window.addEventListener('pointercancel', clearDrag)
  window.addEventListener('blur', clearDrag)
})
onBeforeUnmount(() => {
  window.removeEventListener('pointerdown', closeOutsideMenu)
  window.removeEventListener('pointermove', dragPointer)
  window.removeEventListener('pointerup', releaseDrag)
  window.removeEventListener('pointercancel', clearDrag)
  window.removeEventListener('blur', clearDrag)
})
</script>

<template>
  <section ref="page" class="content-page favorites-page manager-grid-page" :class="{ 'favorites-dragging': draggedId }">
    <header class="favorite-page-header flex-row">
      <div class="row-copy"><h1 class="page-h1">网址收藏</h1></div>
      <div class="favorites-page-actions row-ctrl">
        <button class="primary-button wt-btn-pri" type="button" @click="showWebsiteEditor()"><Plus :size="14" />添加网址</button>
      </div>
    </header>

    <div class="favorites-toolbar fav-sub-bar">
      <nav class="favorite-filters fav-tab-bar" aria-label="网址分类">
        <button type="button" :aria-pressed="activeCollection === 'all'" @click="selectCollection('all')"><span>全部</span><span class="fav-tab-count">{{ websites.length }}</span></button>
        <button
          v-for="category in sections"
          :key="category.id"
          type="button"
          :data-website-folder="category.id"
          :class="{ 'is-drop-target': dropTarget?.kind === 'folder' && dropTarget.id === category.id }"
          :aria-pressed="activeCollection === category.id"
          :title="category.name"
          @click="selectCollection(category.id)"
        ><span class="favorite-filter-name">{{ category.name }}</span><span class="fav-tab-count">{{ category.websites.length }}</span></button>
        <button class="favorite-add-category" type="button" @click="openFolderDialog()"><Plus :size="13" />新建分类</button>
      </nav>
      <div class="favorite-layout-switch seg-ctrl" role="group" aria-label="网址显示方式">
        <button type="button" class="seg-opt" :aria-pressed="websiteLayout === 'grid'" :disabled="savingLayout" @click="changeLayout('grid')"><LayoutGrid :size="13" />网格</button>
        <button type="button" class="seg-opt" :aria-pressed="websiteLayout === 'list'" :disabled="savingLayout" @click="changeLayout('list')"><List :size="13" />列表</button>
      </div>
    </div>

    <p v-if="errorMessage" class="inline-error" role="alert">{{ errorMessage }}</p>
    <div v-if="loading" class="favorites-empty" role="status">正在加载网址…</div>
    <div v-else-if="!initialized" class="favorites-empty">
      <button class="secondary-button" type="button" @click="refresh()">重新加载</button>
    </div>
    <div v-else-if="!displaySections.length" class="favorite-collection-empty">
      <p>暂无收藏网址</p>
      <button type="button" class="text-button" @click="showWebsiteEditor()"><Plus :size="14" />添加网址</button>
    </div>
    <div v-else class="favorites-folders">
      <section v-for="group in displaySections" :key="group.id" class="favorite-folder">
        <header
          class="favorite-group-header fav-folder-head"
          :data-website-folder="group.id"
          :class="{ 'is-drop-target': dropTarget?.kind === 'folder' && dropTarget.id === group.id }"
        >
          <button type="button" class="favorite-folder-toggle fav-folder-btn" :aria-expanded="!collapsed.has(group.id)" @click="toggleFolder(group.id)">
            <ChevronRight v-if="collapsed.has(group.id)" :size="14" />
            <ChevronDown v-else :size="14" />
            <span>{{ group.name }}</span><small>({{ group.websites.length }})</small>
          </button>
          <div v-if="group.id !== 'uncategorized'" class="favorite-folder-actions">
            <button class="icon-button" type="button" :aria-label="'重命名' + group.name" title="重命名收藏夹" @click="openFolderDialog(folders.find(folder => folder.id === group.id))"><Pencil :size="14" /></button>
            <button class="icon-button favorite-danger" type="button" :aria-label="'删除' + group.name" title="删除收藏夹" @click="prepareDeletion({ kind: 'folder', folder: folders.find(folder => folder.id === group.id)! })"><Trash2 :size="14" /></button>
          </div>
        </header>
        <div v-if="!collapsed.has(group.id)" class="favorite-folder-content">
          <div v-if="group.websites.length" class="favorite-sites" :class="{ 'is-list': websiteLayout === 'list' }">
            <div
              v-for="website in group.websites" :key="website.id"
              class="favorite-site"
              :class="{
                'is-dragging': draggedId === website.id,
                'is-drop-before': dropTarget?.kind === 'website' && dropTarget.id === website.id && !dropTarget.after,
                'is-drop-after': dropTarget?.kind === 'website' && dropTarget.id === website.id && dropTarget.after,
              }"
              :data-website-id="website.id"
              :data-website-collection="group.id"
            >
              <button
                class="favorite-site-main" type="button" :title="website.name" :aria-label="'打开' + website.name"
                @pointerdown="beginDrag(website, group.id, $event)" @dragstart.prevent
                @click="openWebsite(website, $event)"
              >
                <span class="favorite-site-icon"><Favicon :url="website.url" :favicon="website.favicon" /></span>
                <span class="favorite-site-name">{{ website.name }}</span>
                <span v-if="websiteLayout === 'list'" class="favorite-site-description" :title="website.description">{{ website.description }}</span>
                <span v-if="websiteLayout === 'list'" class="favorite-site-domain" :title="website.url">{{ websiteDomain(website) }}</span>
              </button>
              <details class="favorite-site-menu" name="favorite-site-actions" @keydown.esc.stop.prevent="closeWebsiteMenu">
                <summary :aria-label="'更多' + website.name + '的操作'" title="更多操作"><MoreVertical :size="15" /></summary>
                <div class="favorite-site-menu-pop">
                  <button type="button" :disabled="refreshingWebsiteId === website.id" @click="closeWebsiteMenu($event); refreshWebsiteFavicon(website)"><RefreshCw :size="13" />{{ refreshingWebsiteId === website.id ? '获取图标中…' : '重新获取图标' }}</button>
                  <button type="button" @click="closeWebsiteMenu($event); showWebsiteEditor(website)"><Pencil :size="13" />编辑网址</button>
                  <button type="button" @click="closeWebsiteMenu($event); openMoveDialog(website, group.id)"><FolderInput :size="13" />移至收藏夹</button>
                  <button class="favorite-danger" type="button" @click="closeWebsiteMenu($event); prepareDeletion({ kind: 'website', website })"><Trash2 :size="13" />删除网址</button>
                </div>
              </details>
            </div>
          </div>
          <div v-else class="favorite-collection-empty">
            <p>暂无收藏网址</p>
            <button type="button" class="text-button" @click="selectCollection(group.id); showWebsiteEditor()"><Plus :size="14" />添加网址</button>
          </div>
        </div>
      </section>
    </div>

    <DeleteConfirmationDialog
      v-if="deletionTarget"
      :title="deletionTarget.kind === 'folder' ? '删除收藏夹' : '删除网址'"
      :message="deletionTarget.kind === 'folder'
        ? '确定删除收藏夹「' + deletionTarget.folder.name + '」吗？'
        : '确定删除「' + deletionTarget.website.name + '」吗？删除后无法恢复。'"
      :note="deletionTarget.kind === 'folder' ? '提示：该收藏夹内的网址不会丢失，将自动移入「未分类」。' : undefined"
      :saving="deleting" :error="deletionError" @confirm="confirmDeletion" @cancel="deletionTarget = null"
    />
    <FolderNameDialog
      v-if="folderDialogOpen"
      :saving="savingFolder" :error="folderError" :initial-name="editingFolder?.name"
      :dialog-title="editingFolder ? '重命名收藏夹' : '新建收藏夹'"
      :submit-label="editingFolder ? '保存名称' : '创建收藏夹'"
      @save="saveFolder" @cancel="folderDialogOpen = false"
    />
    <EntryEditor
      v-if="websiteEditorOpen"
      :entry="editingWebsite ?? undefined" :folders="folders"
      :initial-folder-ids="['all', 'uncategorized'].includes(activeCollection) ? [] : [activeCollection]"
      :saving="savingWebsite" :error="websiteError" @save="saveWebsite" @cancel="websiteEditorOpen = false"
    />
    <BookmarkDialog
      v-if="moving"
      :folders="folders.filter(folder => folder.id !== moving?.collection)"
      :website-name="moving.website.name" :allow-unclassified="moving.website.folderIds.length > 0"
      :saving="savingMove" :error="moveError" @save="moveWebsite" @cancel="moving = null"
    />
  </section>
</template>

<style scoped>
.favorites-page {
  display: flex;
  flex-direction: column;
  gap: 20px;
  min-width: 0;
}

.favorite-page-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
}

.favorites-toolbar {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 10px 16px;
  margin: 0;
  border-bottom: 1px solid var(--divider);
}

.favorite-filters {
  display: flex;
  min-width: 0;
  flex: 1 1 auto;
  flex-wrap: wrap;
  align-items: center;
  gap: 0 18px;
}

.favorite-filters button {
  position: relative;
  display: inline-flex;
  align-items: center;
  gap: 6px;
  min-width: 0;
  max-width: 100%;
  height: 34px;
  padding: 0 2px;
  border: 0;
  color: var(--text-secondary);
  background: transparent;
  font-size: 13.5px;
  font-weight: 500;
  white-space: nowrap;
  cursor: pointer;
  transition: color 120ms ease;
}

.favorite-filters button:hover,
.favorite-filters button[aria-pressed='true'] {
  color: var(--text-primary);
}

.favorite-filters button[aria-pressed='true'] {
  font-weight: 600;
}

.favorite-filters button[aria-pressed='true']::after {
  position: absolute;
  right: 0;
  bottom: -1px;
  left: 0;
  height: 2px;
  border-radius: 99px;
  background: var(--accent);
  content: '';
}

.favorite-filters button > .fav-tab-count {
  padding: 1px 6px;
  border-radius: 999px;
  color: var(--text-muted);
  background: var(--bg-pill);
  font-size: 11px;
  font-variant-numeric: tabular-nums;
}

.favorite-filters button[aria-pressed='true'] > .fav-tab-count {
  color: var(--accent-text);
  background: var(--accent-soft);
}

.favorite-filter-name,
.favorite-site-name,
.favorite-site-domain,
.favorite-site-description {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.favorite-filters .favorite-add-category {
  color: var(--link-accent);
}

.favorite-layout-switch {
  flex: none;
  align-self: flex-start;
  margin-bottom: 6px;
}

.favorites-folders {
  display: flex;
  flex-direction: column;
  gap: 22px;
}

.favorite-group-header {
  display: flex;
  min-height: 28px;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  border-radius: 8px;
}

.favorite-group-header .favorite-folder-toggle {
  width: fit-content;
  flex: 0 1 auto;
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 0;
  border: 0;
  background: transparent;
  color: var(--text-secondary);
  font-size: 12.5px;
  font-weight: 600;
  cursor: pointer;
}

.favorite-group-header .favorite-folder-toggle:hover {
  color: var(--text-primary);
}

.favorite-group-header .favorite-folder-toggle small {
  margin: 0;
  color: var(--text-muted);
  font-size: 12px;
  font-weight: 400;
  font-variant-numeric: tabular-nums;
}

.favorite-folder-actions {
  display: flex;
  align-items: center;
  gap: 2px;
  margin-left: auto;
  opacity: 0;
  transition: opacity 120ms ease;
}

.favorite-group-header:is(:hover, :focus-within) .favorite-folder-actions {
  opacity: 1;
}

.favorite-group-header.is-drop-target,
.favorite-filters .is-drop-target {
  background: var(--bg-active-nav);
}

.favorite-folder-content {
  padding-top: 10px;
}

/* ==================== Grid Mode (1:1 Centered Square Tiles) ==================== */
.favorite-sites {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(min(100%, 108px), 1fr));
  gap: 11px;
}

.favorite-site {
  position: relative;
  aspect-ratio: 1;
  min-width: 0;
  min-height: 0;
  border: 1px solid var(--card-border);
  border-radius: var(--r-card);
  background: var(--bg-card);
  transition: background-color 140ms ease, border-color 140ms ease, opacity 120ms ease;
}

.favorite-site:hover {
  background: var(--bg-hover);
}

.favorite-site.is-dragging {
  opacity: 0.42;
}

.favorites-dragging {
  user-select: none;
}

.favorite-site.is-drop-before::after,
.favorite-site.is-drop-after::after {
  position: absolute;
  inset-block: 8px;
  width: 2px;
  border-radius: 2px;
  background: var(--accent);
  content: '';
  pointer-events: none;
}

.favorite-site.is-drop-before::after {
  left: -7px;
}

.favorite-site.is-drop-after::after {
  right: -7px;
}

.favorite-site-main {
  display: flex;
  width: 100%;
  height: 100%;
  min-width: 0;
  flex-direction: column;
  justify-content: center;
  align-items: center;
  gap: 8px;
  padding: 12px 8px 10px;
  border: 0;
  border-radius: inherit;
  color: inherit;
  background: transparent;
  cursor: grab;
  user-select: none;
  -webkit-user-drag: none;
}

.favorite-site-main:active,
.favorites-dragging .favorite-site-main {
  cursor: grabbing;
}

.favorite-site-main:focus-visible {
  outline-offset: -2px;
}

.favorite-site-icon {
  display: flex;
  width: 34px;
  height: 34px;
  flex: none;
  overflow: hidden;
  align-items: center;
  justify-content: center;
  border-radius: 9px;
  color: var(--accent-text);
  background: var(--accent-soft);
  font-size: 13.5px;
  font-weight: 700;
  pointer-events: none;
}

.favorite-site-icon :deep(.favicon-image),
.favorite-site-icon :deep(.favicon-fallback) {
  width: 100%;
  height: 100%;
  border: 0;
  border-radius: inherit;
  background: transparent;
  color: inherit;
  font-size: inherit;
  font-weight: inherit;
  display: flex;
  align-items: center;
  justify-content: center;
  object-fit: contain;
}

.favorite-site-name {
  max-width: 100%;
  font-size: 12.5px;
  font-weight: 500;
  color: var(--text-primary);
  line-height: 1.35;
  text-align: center;
}

.favorite-site-menu {
  position: absolute;
  top: 6px;
  right: 6px;
  opacity: 0;
  transition: opacity 120ms ease;
}

.favorite-site:is(:hover, :focus-within) .favorite-site-menu,
.favorite-site-menu[open] {
  opacity: 1;
}

.favorite-site:has(.favorite-site-menu[open]) {
  z-index: 20;
}

.favorite-site-menu summary {
  display: flex;
  width: 24px;
  height: 24px;
  align-items: center;
  justify-content: center;
  border-radius: 999px;
  color: var(--text-secondary);
  cursor: pointer;
  list-style: none;
}

.favorite-site-menu summary::-webkit-details-marker {
  display: none;
}

.favorite-site-menu summary:hover,
.favorite-site-menu[open] summary {
  color: var(--text-primary);
  background: var(--menu-hover);
}

.favorite-site-menu-pop {
  position: absolute;
  top: calc(100% + 4px);
  right: 0;
  z-index: 60;
  display: flex;
  flex-direction: column;
  gap: 2px;
  width: 126px;
  padding: 4px;
  border: 1px solid var(--card-border);
  border-radius: var(--r-ctrl);
  background: var(--bg-card);
  box-shadow: var(--pop-shadow), 0 0 0 1px var(--divider);
}

.favorite-site-menu-pop button {
  display: flex;
  height: 30px;
  align-items: center;
  gap: 6px;
  padding: 0 9px;
  border: 0;
  border-radius: 6px;
  color: var(--text-primary);
  background: transparent;
  font-size: 12px;
  text-align: left;
  cursor: pointer;
}

.favorite-site-menu-pop button:hover {
  background: var(--bg-hover);
}

.favorite-site-menu-pop .favorite-danger,
.favorite-folder-actions .favorite-danger {
  color: var(--danger);
}

/* ==================== List Mode (Single Directory Panel) ==================== */
.favorite-sites.is-list {
  display: flex;
  flex-direction: column;
  gap: 0;
  border: 1px solid var(--card-border);
  border-radius: var(--r-card);
  background: var(--bg-card);
}

.is-list .favorite-site {
  display: flex;
  align-items: center;
  padding-right: 10px;
  aspect-ratio: auto;
  border: 0;
  border-bottom: 1px solid var(--divider);
  border-radius: 0;
  background: transparent;
}

.is-list .favorite-site:first-child {
  border-top-left-radius: var(--r-card);
  border-top-right-radius: var(--r-card);
}

.is-list .favorite-site:last-child {
  border-bottom: 0;
  border-bottom-left-radius: var(--r-card);
  border-bottom-right-radius: var(--r-card);
}

.is-list .favorite-site:hover {
  background: var(--menu-hover);
}

.is-list .favorite-site-main {
  flex: 1;
  min-height: 46px;
  flex-direction: row;
  justify-content: flex-start;
  align-items: center;
  gap: 14px;
  text-align: left;
  padding: 8px 6px 8px 14px;
}

.is-list .favorite-site-icon {
  width: 24px;
  height: 24px;
  border-radius: 6px;
  font-size: 11px;
}

.is-list .favorite-site-name {
  flex: 0 0 148px;
  font-size: 13.5px;
  text-align: left;
}

.favorite-site-description {
  flex: 1 1 120px;
  min-width: 0;
  color: var(--text-muted);
  font-size: 12px;
  text-align: left;
}

.favorite-site-domain {
  flex: 0 0 auto;
  margin-left: auto;
  max-width: 200px;
  color: var(--text-secondary);
  font-size: 11.5px;
  font-family: var(--wt-mono);
  font-variant-numeric: tabular-nums;
}

.is-list .favorite-site-menu {
  position: relative;
  top: auto;
  right: auto;
  flex: 0 0 auto;
  opacity: 0.72;
}

.is-list .favorite-site-menu summary {
  width: 28px;
  height: 28px;
}

.is-list .favorite-site-menu[open],
.is-list .favorite-site:hover .favorite-site-menu {
  opacity: 1;
}

.is-list .favorite-site:is(.is-drop-before, .is-drop-after)::after {
  inset-inline: 12px;
  inset-block: auto;
  width: auto;
  height: 2px;
}

.is-list .favorite-site.is-drop-before::after {
  top: -1px;
}

.is-list .favorite-site.is-drop-after::after {
  bottom: -1px;
}

.favorite-collection-empty {
  display: flex;
  min-height: 92px;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding: 14px 18px;
  border: 1px dashed var(--input-border);
  border-radius: var(--r-card);
  background: var(--bg-card);
  color: var(--text-secondary);
  font-size: 13px;
}

.favorite-collection-empty p {
  margin: 0;
}

@media (max-width: 720px) {
  .favorite-site-description {
    display: none;
  }
  .is-list .favorite-site-name {
    flex: 1 1 100px;
  }
}

@media (max-width: 425px) {
  .favorite-site-domain {
    display: none;
  }
}

@media (hover: none) {
  .favorite-site-menu,
  .favorite-folder-actions {
    opacity: 1;
  }
}

@media (prefers-reduced-motion: reduce) {
  .favorite-site,
  .favorite-site-menu {
    transition: none;
  }
}
</style>
