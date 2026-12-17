import { computed, ref, toRaw, type ComputedRef, type Ref } from 'vue'
import { isAIProviderId } from '@/shared/ai-config.ts'
import type { Translation2Bootstrap } from '@/shared/translation2-ipc.ts'
import type {
  Translation2ServiceSelection,
  Translation2TabSelection,
  Translation2WebsiteProviderId,
  Translation2WorkspaceSettings,
} from '@/shared/translation2-contracts.ts'
import type { Translation2TabItem, Translation2ViewState } from './translation2-view-model.ts'

export interface UseTranslationWorkspaceOptions {
  bootstrap: Ref<Translation2Bootstrap | null>
  workspace: ComputedRef<Translation2WorkspaceSettings | undefined>
  activeTab: ComputedRef<Translation2TabSelection>
  state: Translation2ViewState
  selectTab: (tab: Translation2TabSelection, force?: boolean) => Promise<void>
  scheduleAutoTranslate: (reuseCompleted?: boolean) => void
}

/** 管理工作区设置串行持久化、翻译服务切换以及网站提供商显隐与拖拽排序。 */
export function useTranslationWorkspace(options: UseTranslationWorkspaceOptions) {
  const {
    bootstrap,
    workspace,
    activeTab,
    state,
    selectTab,
    scheduleAutoTranslate,
  } = options

  const draggingWebsiteId = ref<Translation2WebsiteProviderId | null>(null)
  const dropTargetWebsiteId = ref<Translation2WebsiteProviderId | null>(null)
  const dropAfterWebsite = ref(false)
  let settingsWrite: Promise<void> = Promise.resolve()

  const orderedWebsites = computed(() => workspace.value?.websiteOrder.flatMap(id => bootstrap.value?.websites.find(provider => provider.id === id) ?? []) ?? [])
  const visibleWebsiteCount = computed(() => workspace.value?.visibleWebsiteIds.length ?? 0)
  const selectedServiceValue = computed({
    get: () => {
      const selected = workspace.value?.selectedService
      return selected ? (selected.kind === 'ai' ? `ai:${selected.providerId}` : `machine:${selected.instanceId}`) : ''
    },
    set: value => { void selectService(value) },
  })
  const selectedCatalogService = computed(() => {
    const selected = workspace.value?.selectedService
    if (!selected) return ''
    if (selected.kind === 'ai') return `ai:${selected.providerId}`
    const service = workspace.value?.machineServices.find(item => item.id === selected.instanceId)
    return service?.adapterId === 'deepl' ? 'deepl' : ''
  })

  function applyWorkspace(settings: Translation2WorkspaceSettings, configured?: Record<string, boolean>): void {
    if (!bootstrap.value) return
    bootstrap.value = {
      ...bootstrap.value,
      settings,
      machineConfigured: configured ?? bootstrap.value.machineConfigured,
    }
  }

  function updateWorkspace(change: (settings: Translation2WorkspaceSettings) => void): Promise<void> {
    const operation = settingsWrite.then(async () => {
      if (!workspace.value) return
      const next = structuredClone(toRaw(workspace.value))
      change(next)
      const result = await window.translation2.updateSettings(next)
      if (!result.ok) {
        state.error = result.error.message
        return
      }
      applyWorkspace(result.data)
    }).catch(() => {
      state.error = '设置未能保存，请重试。'
    })
    settingsWrite = operation
    return operation
  }

  async function selectService(value: string): Promise<void> {
    if (value === selectedServiceValue.value) return
    let selected: Translation2ServiceSelection | null = null
    if (value.startsWith('machine:')) selected = { kind: 'machine', instanceId: value.slice('machine:'.length) }
    if (value.startsWith('ai:')) {
      const providerId = value.slice('ai:'.length)
      if (isAIProviderId(providerId)) selected = { kind: 'ai', providerId }
    }
    if (!selected) return
    await updateWorkspace(next => { next.selectedService = selected! })
    scheduleAutoTranslate()
  }

  async function toggleWebsite(providerId: Translation2WebsiteProviderId, visible: boolean): Promise<void> {
    if (!visible && activeTab.value.kind === 'website' && activeTab.value.providerId === providerId) {
      await selectTab({ kind: 'webtools' })
    }
    return updateWorkspace(next => {
      next.visibleWebsiteIds = visible
        ? [...new Set([...next.visibleWebsiteIds, providerId])].sort((a, b) => next.websiteOrder.indexOf(a) - next.websiteOrder.indexOf(b))
        : next.visibleWebsiteIds.filter(id => id !== providerId)
    })
  }

  function startWebsiteDrag(event: DragEvent, providerId: Translation2WebsiteProviderId): void {
    draggingWebsiteId.value = providerId
    dropTargetWebsiteId.value = null
    if (!event.dataTransfer) return
    event.dataTransfer.effectAllowed = 'move'
    event.dataTransfer.setData('text/plain', providerId)
  }

  function dragOverWebsite(event: DragEvent, providerId: Translation2WebsiteProviderId): void {
    if (!draggingWebsiteId.value) return
    if (draggingWebsiteId.value === providerId) {
      dropTargetWebsiteId.value = null
      dropAfterWebsite.value = false
      return
    }
    event.preventDefault()
    if (event.dataTransfer) event.dataTransfer.dropEffect = 'move'
    dropTargetWebsiteId.value = providerId
    const target = event.currentTarget
    if (!(target instanceof HTMLElement)) return
    const bounds = target.getBoundingClientRect()
    dropAfterWebsite.value = target.classList.contains('provider-tab')
      ? event.clientX >= bounds.left + bounds.width / 2
      : event.clientY >= bounds.top + bounds.height / 2
  }

  function dropWebsite(event: DragEvent, targetId: Translation2WebsiteProviderId, visibleOnly: boolean): void {
    event.preventDefault()
    const requestedId = event.dataTransfer?.getData('text/plain') ?? ''
    const sourceId = workspace.value?.websiteOrder.find(id => id === requestedId) ?? draggingWebsiteId.value
    const target = event.currentTarget
    const bounds = target instanceof HTMLElement ? target.getBoundingClientRect() : null
    const horizontal = target instanceof HTMLElement && target.classList.contains('provider-tab')
    const after = bounds
      ? (horizontal ? event.clientX >= bounds.left + bounds.width / 2 : event.clientY >= bounds.top + bounds.height / 2)
      : false
    if (sourceId) void reorderWebsite(sourceId, targetId, after, visibleOnly)
    endWebsiteDrag()
  }

  function endWebsiteDrag(): void {
    draggingWebsiteId.value = null
    dropTargetWebsiteId.value = null
    dropAfterWebsite.value = false
  }

  function reorderWebsite(
    sourceId: Translation2WebsiteProviderId,
    targetId: Translation2WebsiteProviderId,
    after: boolean,
    visibleOnly: boolean,
  ): Promise<void> {
    if (sourceId === targetId) return Promise.resolve()
    return updateWorkspace(next => {
      const order = visibleOnly
        ? next.websiteOrder.filter(id => next.visibleWebsiteIds.includes(id))
        : [...next.websiteOrder]
      const sourceIndex = order.indexOf(sourceId)
      if (sourceIndex < 0 || !order.includes(targetId)) return
      order.splice(sourceIndex, 1)
      const targetIndex = order.indexOf(targetId)
      order.splice(targetIndex + Number(after), 0, sourceId)
      if (visibleOnly) {
        let visibleIndex = 0
        next.websiteOrder = next.websiteOrder.map(id => (next.visibleWebsiteIds.includes(id) ? order[visibleIndex++] : id))
      } else {
        next.websiteOrder = order
      }
      next.visibleWebsiteIds.sort((left, right) => next.websiteOrder.indexOf(left) - next.websiteOrder.indexOf(right))
    })
  }

  function moveWebsiteByKeyboard(event: KeyboardEvent, providerId: Translation2WebsiteProviderId, visibleOnly: boolean): void {
    if (event.target !== event.currentTarget || !event.ctrlKey || !event.shiftKey || !['ArrowLeft', 'ArrowRight'].includes(event.key)) return
    event.preventDefault()
    const settings = workspace.value
    if (!settings) return
    const order = visibleOnly
      ? settings.websiteOrder.filter(id => settings.visibleWebsiteIds.includes(id))
      : settings.websiteOrder
    const index = order.indexOf(providerId)
    const direction = event.key === 'ArrowLeft' ? -1 : 1
    const targetId = order[index + direction]
    if (targetId) void reorderWebsite(providerId, targetId, direction > 0, visibleOnly)
  }

  function handleProviderTabKeydown(event: KeyboardEvent, tab: Translation2TabItem): void {
    if (tab.kind === 'website' && event.ctrlKey && event.shiftKey && ['ArrowLeft', 'ArrowRight'].includes(event.key)) {
      moveWebsiteByKeyboard(event, tab.id as Translation2WebsiteProviderId, true)
      return
    }
    if (!['ArrowLeft', 'ArrowRight'].includes(event.key) || event.altKey || event.ctrlKey || event.metaKey) return
    const tablist = event.currentTarget instanceof HTMLElement ? event.currentTarget.parentElement : null
    const elements = Array.from(tablist?.querySelectorAll<HTMLButtonElement>('[role="tab"]') ?? [])
    const index = elements.indexOf(event.currentTarget as HTMLButtonElement)
    if (index < 0 || elements.length < 2) return
    event.preventDefault()
    const direction = event.key === 'ArrowLeft' ? -1 : 1
    elements[(index + direction + elements.length) % elements.length]?.focus()
  }

  async function restoreDefaults(): Promise<void> {
    await settingsWrite
    if (activeTab.value.kind === 'website') await selectTab({ kind: 'webtools' })
    const result = await window.translation2.restoreDefaults()
    if (!result.ok) {
      state.error = result.error.message
      return
    }
    applyWorkspace(result.data)
    scheduleAutoTranslate()
  }

  return {
    draggingWebsiteId,
    dropTargetWebsiteId,
    dropAfterWebsite,
    orderedWebsites,
    visibleWebsiteCount,
    selectedServiceValue,
    selectedCatalogService,
    applyWorkspace,
    updateWorkspace,
    selectService,
    toggleWebsite,
    startWebsiteDrag,
    dragOverWebsite,
    dropWebsite,
    endWebsiteDrag,
    reorderWebsite,
    moveWebsiteByKeyboard,
    handleProviderTabKeydown,
    restoreDefaults,
  }
}
