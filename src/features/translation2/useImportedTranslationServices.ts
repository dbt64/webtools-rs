import { computed, ref, toRaw, type ComputedRef, type Ref } from 'vue'
import type { AIProviderId } from '@/shared/ai-config.ts'
import type { Translation2Bootstrap } from '@/shared/translation2-ipc.ts'
import {
  parseTranslation2ImportedApiDefinition,
  type Translation2WorkspaceSettings,
} from '@/shared/translation2-contracts.ts'

export interface UseImportedTranslationServicesOptions {
  bootstrap: Ref<Translation2Bootstrap | null>
  workspace: ComputedRef<Translation2WorkspaceSettings | undefined>
  applyWorkspace: (settings: Translation2WorkspaceSettings, configured?: Record<string, boolean>) => void
  scheduleAutoTranslate: (reuseCompleted?: boolean) => void
  serviceSaved: (provider: AIProviderId | null) => Promise<void>
}

/** 管理自定义 JSON 翻译服务的导入、测试、保存、编辑、启停与删除。 */
export function useImportedTranslationServices(options: UseImportedTranslationServicesOptions) {
  const {
    bootstrap,
    workspace,
    applyWorkspace,
    scheduleAutoTranslate,
    serviceSaved,
  } = options

  const importPanelOpen = ref(false)
  const importFile = ref<HTMLInputElement | null>(null)
  const importedDefinition = ref<unknown | null>(null)
  const importedFileName = ref('')
  const importedName = ref('')
  const importedSecret = ref('')
  const importedSecretVisible = ref(false)
  const importedTested = ref(false)
  const importedBusy = ref(false)
  const importedMessage = ref('')
  const importedIsError = ref(false)
  const editingServiceId = ref('')
  const editingName = ref('')
  const editingSecret = ref('')
  const editingSecretVisible = ref(false)

  let importedDraftRevision = 0
  let importedTestedRevision = -1

  const importedServices = computed(() => workspace.value?.machineServices.filter(item => !item.builtIn) ?? [])
  const definitionSummary = computed(() => {
    if (!importedDefinition.value || typeof importedDefinition.value !== 'object') return null
    const value = importedDefinition.value as Record<string, unknown>
    return {
      name: typeof value.name === 'string' ? value.name : '',
      endpoint: typeof value.endpoint === 'string' ? value.endpoint : '',
      auth: value.auth && typeof value.auth === 'object' && 'kind' in value.auth ? String((value.auth as Record<string, unknown>).kind) : '',
    }
  })

  function invalidateImportedDraftTest(message?: string): void {
    importedDraftRevision++
    importedTestedRevision = -1
    importedTested.value = false
    if (message !== undefined) {
      importedIsError.value = false
      importedMessage.value = message
    }
  }

  async function chooseDefinition(event: Event): Promise<void> {
    importedMessage.value = ''
    importedIsError.value = false
    invalidateImportedDraftTest()
    const file = (event.target as HTMLInputElement).files?.[0]
    if (!file) return
    if (file.size > 64 * 1024) {
      importedIsError.value = true
      importedMessage.value = '定义文件超过 64 KiB。'
      return
    }
    try {
      const parsedDefinition = parseTranslation2ImportedApiDefinition(JSON.parse(await file.text()))
      invalidateImportedDraftTest()
      importedDefinition.value = parsedDefinition
      if (!importedDefinition.value) {
        importedIsError.value = true
        importedMessage.value = '定义格式不支持或包含明文凭据。请将 API Key 从定义中移除，并填写在独立密钥输入框。'
        return
      }
      importedFileName.value = file.name
      const value = importedDefinition.value as Record<string, unknown>
      importedName.value = typeof value.name === 'string' ? value.name : ''
      importPanelOpen.value = true
    } catch {
      invalidateImportedDraftTest()
      importedDefinition.value = null
      importedIsError.value = true
      importedMessage.value = '定义文件不是有效 JSON。'
    }
    ;(event.target as HTMLInputElement).value = ''
  }

  function importedSecretEdited(): void {
    const tested = importedTested.value || importedTestedRevision >= 0
    invalidateImportedDraftTest(tested ? '凭据已更改，请重新测试。' : undefined)
  }

  async function testImportedDraft(): Promise<void> {
    if (!importedDefinition.value || importedBusy.value) return
    const testedRevision = importedDraftRevision
    importedBusy.value = true
    importedIsError.value = false
    importedMessage.value = '正在使用无敏感测试文本测试服务…'
    try {
      const result = await window.translation2.testImportedDraft({
        definition: structuredClone(toRaw(importedDefinition.value)),
        secret: importedSecret.value,
      })
      if (testedRevision !== importedDraftRevision) {
        importedTested.value = false
        importedTestedRevision = -1
        importedIsError.value = true
        importedMessage.value = '服务配置已更改，请重新测试。'
        return
      }
      importedTested.value = result.ok
      importedTestedRevision = result.ok ? testedRevision : -1
      importedIsError.value = !result.ok
      importedMessage.value = result.ok ? '连接测试通过。' : result.error.message
    } catch {
      importedTested.value = false
      importedTestedRevision = -1
      importedIsError.value = true
      importedMessage.value = testedRevision === importedDraftRevision ? '测试请求未完成，请稍后重试。' : '服务配置已更改，请重新测试。'
    } finally {
      importedBusy.value = false
    }
  }

  async function saveImported(): Promise<void> {
    if (!importedDefinition.value || !importedTested.value || importedTestedRevision !== importedDraftRevision || importedBusy.value) return
    importedBusy.value = true
    try {
      const result = await window.translation2.saveImported({
        definition: structuredClone(toRaw(importedDefinition.value)),
        name: importedName.value,
        secret: importedSecret.value,
      })
      if (!result.ok) {
        importedIsError.value = true
        importedMessage.value = result.error.message
        return
      }
      const selected = result.data.selectedService
      const configured = { ...(bootstrap.value?.machineConfigured ?? {}) }
      if (selected.kind === 'machine') configured[selected.instanceId] = true
      applyWorkspace(result.data, configured)
      importedDefinition.value = null
      importedFileName.value = ''
      importedName.value = ''
      importedSecret.value = ''
      importedTested.value = false
      importedTestedRevision = -1
      importPanelOpen.value = false
      importedIsError.value = false
      importedMessage.value = '翻译服务已保存并选中。'
      scheduleAutoTranslate()
    } catch {
      importedIsError.value = true
      importedMessage.value = '保存请求未完成，请稍后重试。'
    } finally {
      importedBusy.value = false
    }
  }

  async function testImported(instanceId: string): Promise<void> {
    importedIsError.value = false
    importedMessage.value = '正在测试已保存的服务…'
    const result = await window.translation2.testImported(instanceId)
    if (!result.ok) {
      importedIsError.value = true
      importedMessage.value = result.error.message
      return
    }
    applyWorkspace(result.data.settings)
    importedIsError.value = false
    importedMessage.value = '连接测试通过。'
  }

  async function toggleImported(instanceId: string, enabled: boolean): Promise<void> {
    const result = await window.translation2.updateImported(instanceId, { enabled })
    if (!result.ok) {
      importedIsError.value = true
      importedMessage.value = result.error.message
      return
    }
    applyWorkspace(result.data)
    scheduleAutoTranslate()
  }

  function beginEditImported(instanceId: string, name: string): void {
    editingServiceId.value = instanceId
    editingName.value = name
    editingSecret.value = ''
    editingSecretVisible.value = false
  }

  async function saveImportedEdit(): Promise<void> {
    if (!editingServiceId.value || importedBusy.value) return
    importedBusy.value = true
    try {
      const input: { name: string; secret?: string } = { name: editingName.value }
      if (editingSecret.value) input.secret = editingSecret.value
      const result = await window.translation2.updateImported(editingServiceId.value, input)
      if (!result.ok) {
        importedIsError.value = true
        importedMessage.value = result.error.message
        return
      }
      applyWorkspace(result.data)
      editingServiceId.value = ''
      editingSecret.value = ''
      await serviceSaved(null)
      importedIsError.value = false
      importedMessage.value = '服务信息已更新，请重新测试。'
    } catch {
      importedIsError.value = true
      importedMessage.value = '保存请求未完成，请稍后重试。'
    } finally {
      importedBusy.value = false
    }
  }

  async function deleteImported(instanceId: string): Promise<void> {
    const result = await window.translation2.deleteImported(instanceId)
    if (!result.ok) {
      importedIsError.value = true
      importedMessage.value = result.error.message
      return
    }
    const configured = { ...(bootstrap.value?.machineConfigured ?? {}) }
    delete configured[instanceId]
    applyWorkspace(result.data, configured)
    importedIsError.value = false
    importedMessage.value = '翻译服务已删除。'
    scheduleAutoTranslate()
  }

  return {
    importPanelOpen,
    importFile,
    importedDefinition,
    importedFileName,
    importedName,
    importedSecret,
    importedSecretVisible,
    importedTested,
    importedBusy,
    importedMessage,
    importedIsError,
    editingServiceId,
    editingName,
    editingSecret,
    editingSecretVisible,
    importedServices,
    definitionSummary,
    chooseDefinition,
    invalidateImportedDraftTest,
    importedSecretEdited,
    testImportedDraft,
    saveImported,
    testImported,
    toggleImported,
    beginEditImported,
    saveImportedEdit,
    deleteImported,
  }
}
