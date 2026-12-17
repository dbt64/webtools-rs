import type { Translation2Bootstrap } from '@/shared/translation2-ipc.ts'
import type { Translation2ServiceGroup } from './translation2-view-model.ts'

export interface Translation2ProviderCard {
  id: string
  editTarget: string
  badge: string
  name: string
  model: string
  configured: boolean
  note: string
}

/** 将 AI 与机器翻译服务列表投影为设置页展示卡片模型。 */
export function buildTranslation2ProviderCards(
  bootstrap: Translation2Bootstrap | null,
  serviceGroups: Translation2ServiceGroup[],
): Translation2ProviderCard[] {
  if (!bootstrap) return []
  const aiCards = bootstrap.aiProviders.map(p => ({
    id: `ai:${p.id}`,
    editTarget: p.id,
    badge: p.id === 'custom' ? 'API' : p.name.slice(0, 2).toUpperCase(),
    name: p.name,
    model: p.model || '未设置模型',
    configured: p.configured,
    note: p.id === 'custom' ? '自定义 OpenAI 兼容地址' : '共享 AI 凭据互通',
  }))
  const machineItems = serviceGroups.find(g => g.kind === 'machine')?.items ?? []
  const machineCards = machineItems.map(item => {
    const rawId = item.id.slice('machine:'.length)
    const svc = bootstrap.settings.machineServices.find(m => m.id === rawId)
    const isDeepL = svc?.adapterId === 'deepl'
    const isBuiltin = svc?.builtIn ?? false
    return {
      id: item.id,
      editTarget: isDeepL ? `deepl:${rawId}` : '',
      badge: isBuiltin ? 'MM' : isDeepL ? 'DL' : 'API',
      name: item.label,
      model: isBuiltin ? '免配置内置' : isDeepL ? 'DeepL API' : '自定义 JSON',
      configured: item.configured,
      note: isBuiltin ? '零配置内置 · 每次 <= 500 字节' : isDeepL ? '机器翻译实例' : '自定义接口映射',
    }
  })
  return [...aiCards, ...machineCards]
}
