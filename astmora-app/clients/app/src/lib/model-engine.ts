import type { AcpAgentOption, ApiModelMeta, ApiProviderGroup } from '../api.ts'
import type { WorkClient } from '../client.ts'

export const AUTO_MODEL_ID = 'auto'

export function isAutoModelId(model?: string | null): boolean {
  const v = (model || '').trim().toLowerCase()
  return v === AUTO_MODEL_ID || v.startsWith('auto:')
}

export function isRemoteAcpDevice(id: string): boolean {
  return Boolean(id && id !== 'local' && id !== 'server')
}

export function acpProviderOptions(
  acpAgent: string,
  acpAgents: AcpAgentOption[],
): Array<[string, string]> {
  const options: Array<[string, string]> = []
  for (const item of acpAgents) {
    if (!item.available && item.id !== acpAgent) continue
    options.push([item.id, item.available ? item.name : `${item.name}（未安装）`])
  }
  if (acpAgent && !options.some(([value]) => value === acpAgent)) {
    options.push([acpAgent, acpAgent])
  }
  return options
}

export function acpDefaultModeValue(acpAgent: string, acpAgents: AcpAgentOption[]): string {
  const spec = acpAgents.find((item) => item.id === acpAgent)
  if (spec?.currentMode) return spec.currentMode
  if (spec?.modes.some((m) => m.id === 'default')) return 'default'
  if (spec?.modes.some((m) => m.id === 'auto')) return 'auto'
  return spec?.modes[0]?.id || 'auto'
}

export function acpPermissionOptions(
  acpAgent: string,
  acpAgents: AcpAgentOption[],
): Array<[string, string]> {
  const spec = acpAgents.find((item) => item.id === acpAgent)
  if (spec && spec.modes.length > 0) {
    return spec.modes.map((m) => [m.id, m.name])
  }
  return [
    ['read-only', '只读'],
    ['auto', '默认'],
    ['full-access', '完全访问'],
  ]
}

export function acpActiveModelSummary(
  acpModel: string,
  acpAgent: string,
  acpAgents: AcpAgentOption[],
  probing = false,
): string {
  const spec = acpAgents.find((item) => item.id === acpAgent)
  const providerName = spec?.name || acpAgent || 'ACP'
  if (acpModel && acpModel !== 'default') {
    return spec?.models.find((m) => m.id === acpModel)?.name || acpModel
  }
  if (spec?.currentModel) {
    return spec.models.find((m) => m.id === spec.currentModel)?.name || spec.currentModel
  }
  if (probing) return `${providerName} · 加载中…`
  return providerName
}

export function acpModelOptions(
  acpModel: string,
  acpAgent: string,
  acpAgents: AcpAgentOption[],
): Array<[string, string]> {
  const spec = acpAgents.find((item) => item.id === acpAgent)
  const current = spec?.currentModel
  const currentLabel = current
    ? `默认 (${spec?.models.find((m) => m.id === current)?.name || current})`
    : '默认模型'
  const options: Array<[string, string]> = [['default', currentLabel]]
  for (const item of spec?.models ?? []) {
    options.push([item.id, item.name])
  }
  if (acpModel && !options.some(([value]) => value === acpModel)) {
    options.push([acpModel, acpModel])
  }
  return options
}

export function formatModelEngineButtonSummary(params: {
  model: string
  apiModels?: ApiModelMeta[]
  apiProviders: ApiProviderGroup[]
  acpAgent: string
  acpModel: string
  acpDevice: string
  acpAgents: AcpAgentOption[]
  acpProbing?: boolean
  acpDisabled?: boolean
  agentDevice?: string
  clients: WorkClient[]
}): { label: string; title: string; isAcp: boolean; isSharedOrRemote: boolean } {
  const {
    model,
    apiModels,
    apiProviders,
    acpAgent,
    acpModel,
    acpDevice,
    acpAgents,
    acpProbing = false,
    acpDisabled = false,
    agentDevice = '',
    clients,
  } = params

  const isAcp = Boolean(acpAgent && !acpDisabled)
  if (isAcp) {
    const summary = acpActiveModelSummary(acpModel, acpAgent, acpAgents, acpProbing)
    const effectiveBrain = isRemoteAcpDevice(acpDevice) ? acpDevice : ''
    const effectiveHands = agentDevice || ''
    const computeName = effectiveBrain
      ? clients.find((c) => c.id === effectiveBrain)?.name || effectiveBrain
      : '本机'
    const handsName = effectiveHands
      ? clients.find((c) => c.id === effectiveHands)?.name || effectiveHands
      : '本机'
    const label =
      effectiveBrain !== effectiveHands
        ? `${summary} · ${computeName} → ${handsName}`
        : effectiveBrain
          ? `${summary} · ${computeName}`
          : summary
    const title =
      effectiveBrain !== effectiveHands
        ? `ACP 跨机算力共享：${computeName} 推理 → ${handsName} 执行`
        : effectiveBrain
          ? `ACP 算力共享 · ${computeName}`
          : `选择模型与引擎 · ${summary}`
    return {
      label,
      title,
      isAcp: true,
      isSharedOrRemote: Boolean(effectiveBrain || effectiveHands),
    }
  }

  if (!model) {
    return {
      label: '默认模型',
      title: '选择模型与引擎',
      isAcp: false,
      isSharedOrRemote: false,
    }
  }

  if (isAutoModelId(model)) {
    return {
      label: '自动',
      title: '自动选择模型（有 JEV 时由 JEV 智能决策档位，自动避开额度耗尽与异常模型）',
      isAcp: false,
      isSharedOrRemote: false,
    }
  }

  const activeMeta = apiModels?.find((m) => m.id === model)
  const isShared = Boolean(activeMeta?.providerId.startsWith('share.') || model.startsWith('share~'))
  if (isShared) {
    const owner = apiProviders.find((g) => g.models.includes(model))
    const peerShort = owner?.name.split(' · ')[0] || ''
    const upstream =
      activeMeta?.upstreamModel ||
      (() => {
        const part = model.split('~')[3]
        if (!part) return model
        try {
          return decodeURIComponent(part)
        } catch {
          return part
        }
      })()
    return {
      label: peerShort ? `${upstream} · ${peerShort}` : upstream,
      title: owner ? `算力共享 API · ${owner.name} / ${upstream}` : `算力共享 API · ${upstream}`,
      isAcp: false,
      isSharedOrRemote: true,
    }
  }

  return {
    label: model,
    title: `模型与引擎 · ${model}`,
    isAcp: false,
    isSharedOrRemote: false,
  }
}
