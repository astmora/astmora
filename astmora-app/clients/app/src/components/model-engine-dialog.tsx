import { useQuery, useQueryClient } from '@tanstack/react-query'
import {
  Check,
  ChevronDown,
  ChevronRight,
  Globe,
  Laptop,
  Loader2,
  RefreshCw,
  Search,
  Settings,
  SquareTerminal,
  Zap,
} from 'lucide-react'
import { useEffect, useMemo, useRef, useState } from 'react'

import {
  listDeviceAcpAgents,
  type AcpAgentOption,
  type ApiModelMeta,
  type ApiProviderGroup,
} from '@/api'
import { formatProtocolLabel } from '@/lib/runtime-stream'
import {
  dedupePeerClients,
  isRemotePeerClient,
  peerClientHasAcp,
  type WorkClient,
} from '@/client'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { groupModelsByPrefix } from '@/lib/model-groups'
import {
  AUTO_MODEL_ID,
  acpActiveModelSummary,
  acpDefaultModeValue,
  acpModelOptions,
  acpPermissionOptions,
  acpProviderOptions,
  formatModelEngineButtonSummary,
  isAutoModelId,
  isRemoteAcpDevice,
} from '@/lib/model-engine'

export {
  acpActiveModelSummary,
  acpDefaultModeValue,
  acpModelOptions,
  acpPermissionOptions,
  acpProviderOptions,
  formatModelEngineButtonSummary,
  isRemoteAcpDevice,
}

export type ModelEngineDialogProps = {
  open: boolean
  onOpenChange: (open: boolean) => void
  title?: string
  description?: string
  busy?: boolean
  model: string
  defaultModel?: string
  models: string[]
  apiModels?: ApiModelMeta[]
  apiProviders: ApiProviderGroup[]
  apiRefreshing?: boolean
  onRefreshApi?: () => void
  onOpenSettings?: () => void
  agentDevice?: string
  clients: WorkClient[]
  onRefreshPeers?: () => void
  onOpenDevices?: () => void
  acpDevice: string
  acpAgent: string
  acpModel: string
  localAcpAgents: AcpAgentOption[]
  acpProbing?: boolean
  onRefreshAcp?: (provider: string, deviceId?: string) => void
  lastAcpProvider?: string
  acpDisabled?: boolean
  onAcpAgent: (value: string, deviceId?: string) => void
  onAcpModel: (value: string) => void
  onModel: (value: string) => void
}

export function ModelEngineDialog({
  open,
  onOpenChange,
  title = '模型与引擎',
  description = '按当前窗口选择 API 或 ACP 引擎及对应模型。',
  busy = false,
  model,
  defaultModel,
  models,
  apiModels,
  apiProviders,
  apiRefreshing = false,
  onRefreshApi,
  onOpenSettings,
  agentDevice = '',
  clients,
  onRefreshPeers,
  onOpenDevices,
  acpDevice,
  acpAgent,
  acpModel,
  localAcpAgents,
  acpProbing = false,
  onRefreshAcp,
  lastAcpProvider = '',
  acpDisabled = false,
  onAcpAgent,
  onAcpModel,
  onModel,
}: ModelEngineDialogProps) {
  const queryClient = useQueryClient()
  const [modalEngineTab, setModalEngineTab] = useState<'api' | 'acp'>('api')
  const [acpScope, setAcpScope] = useState<'local' | 'remote'>('local')
  const [draftRemoteDevice, setDraftRemoteDevice] = useState('')
  const [rescanningRemote, setRescanningRemote] = useState(false)
  const [selectedApiProvider, setSelectedApiProvider] = useState('all')
  const [selectedModelPrefix, setSelectedModelPrefix] = useState('all')
  const [expandedPrefixGroups, setExpandedPrefixGroups] = useState<Record<string, boolean>>({})
  const [modelSearch, setModelSearch] = useState('')
  const prevOpenRef = useRef(false)

  const localAcpTarget = agentDevice ? 'local' : ''
  const acpPeerDevices = useMemo(() => {
    const filtered = clients.filter((item) => {
      if (!isRemotePeerClient(item)) return false
      if (isRemoteAcpDevice(acpDevice) && item.id === acpDevice) return true
      return item.online && peerClientHasAcp(item)
    })
    const deduped = dedupePeerClients(filtered, [
      isRemoteAcpDevice(acpDevice) ? acpDevice : '',
      agentDevice || '',
    ])
    return [...deduped].sort((a, b) => {
      if (agentDevice && a.id === agentDevice && b.id !== agentDevice) return -1
      if (agentDevice && b.id === agentDevice && a.id !== agentDevice) return 1
      if (a.online !== b.online) return a.online ? -1 : 1
      const aCount = a.acpAgents.filter((x) => x.available).length
      const bCount = b.acpAgents.filter((x) => x.available).length
      if (aCount !== bCount) return bCount - aCount
      return (a.name || a.id).localeCompare(b.name || b.id, 'zh')
    })
  }, [acpDevice, agentDevice, clients])

  const hasRemotePeers = acpPeerDevices.length > 0 || isRemoteAcpDevice(acpDevice)
  const onlineAcpPeers = useMemo(
    () => acpPeerDevices.filter((item) => item.online && peerClientHasAcp(item)),
    [acpPeerDevices],
  )
  const activeModalRemoteDevice =
    acpScope === 'remote'
      ? draftRemoteDevice ||
        (isRemoteAcpDevice(acpDevice) ? acpDevice : '') ||
        onlineAcpPeers[0]?.id ||
        ''
      : ''

  const modalRemoteAgentsQuery = useQuery({
    queryKey: ['device-acp-agents', activeModalRemoteDevice],
    queryFn: () => listDeviceAcpAgents(activeModalRemoteDevice),
    enabled: open && acpScope === 'remote' && Boolean(activeModalRemoteDevice),
    staleTime: 15_000,
  })

  const modalAcpAgents = useMemo<AcpAgentOption[]>(() => {
    if (acpScope === 'local') return localAcpAgents
    if (!activeModalRemoteDevice) return []
    const fetched = modalRemoteAgentsQuery.data ?? []
    if (fetched.length > 0) return fetched
    const peer = clients.find((c) => c.id === activeModalRemoteDevice)
    if (!peer) return []
    return peer.acpAgents.map((a) => ({
      id: a.id,
      name: a.name,
      available: a.available,
      modes: [],
      models: [],
      currentMode: '',
      currentModel: '',
    }))
  }, [acpScope, activeModalRemoteDevice, clients, localAcpAgents, modalRemoteAgentsQuery.data])

  useEffect(() => {
    const justOpened = open && !prevOpenRef.current
    prevOpenRef.current = open
    if (!justOpened) return
    setModelSearch('')
    setSelectedModelPrefix('all')
    setExpandedPrefixGroups({})
    setModalEngineTab(acpAgent && !acpDisabled ? 'acp' : 'api')
    const hasLocal = localAcpAgents.some((item) => item.available)
    if (isRemoteAcpDevice(acpDevice)) {
      setAcpScope('remote')
      setDraftRemoteDevice(acpDevice)
    } else if (acpDevice === 'local' || hasLocal || onlineAcpPeers.length === 0) {
      setAcpScope('local')
      setDraftRemoteDevice(onlineAcpPeers[0]?.id ?? '')
    } else {
      setAcpScope('remote')
      setDraftRemoteDevice(onlineAcpPeers[0].id)
    }
    const owner = apiProviders.find((group) => group.models.includes(model))
    setSelectedApiProvider(owner?.id ?? (apiProviders.length === 1 ? apiProviders[0].id : 'all'))
  }, [acpAgent, acpDevice, acpDisabled, apiProviders, localAcpAgents, model, onlineAcpPeers, open])

  const hasLocalAcp = localAcpAgents.some((item) => item.available)
  const hasAcp =
    !acpDisabled &&
    (hasLocalAcp || onlineAcpPeers.length > 0 || hasRemotePeers || Boolean(acpAgent))
  const isAcp = !acpDisabled && (Boolean(acpAgent) || modalEngineTab === 'acp')
  const modalMatchesLiveHost =
    (acpScope === 'local' && !isRemoteAcpDevice(acpDevice)) ||
    (acpScope === 'remote' &&
      Boolean(activeModalRemoteDevice) &&
      acpDevice === activeModalRemoteDevice)
  const activeProviderInModal = modalMatchesLiveHost ? acpAgent : ''
  const acpProviders = acpProviderOptions(activeProviderInModal, modalAcpAgents)
  const rawAcpModels = acpModelOptions(
    modalMatchesLiveHost ? acpModel : '',
    activeProviderInModal,
    modalAcpAgents,
  )
  const acpDefaultRow = rawAcpModels.find(([id]) => id === 'default') ?? null
  const acpNamedRows = rawAcpModels.filter(([id]) => id !== 'default')
  const allAcpPrefixGroups = groupModelsByPrefix(
    acpNamedRows,
    ([id]) => id,
    ([, label]) => label,
  )
  const activeAcpPrefix =
    selectedModelPrefix !== 'all' &&
    allAcpPrefixGroups.some((g) => g.key === selectedModelPrefix)
      ? selectedModelPrefix
      : 'all'
  const needle = modelSearch.trim().toLowerCase()
  const scopedAcpGroups =
    activeAcpPrefix === 'all'
      ? allAcpPrefixGroups
      : allAcpPrefixGroups.filter((g) => g.key === activeAcpPrefix)
  const filteredAcpGroups = needle
    ? scopedAcpGroups
        .map((g) => ({
          ...g,
          entries: g.entries.filter(
            (e) =>
              e.id.toLowerCase().includes(needle) ||
              e.fullLabel.toLowerCase().includes(needle) ||
              g.label.toLowerCase().includes(needle),
          ),
        }))
        .filter((g) => g.entries.length > 0)
    : scopedAcpGroups
  const acpMatchedCount = filteredAcpGroups.reduce((acc, g) => acc + g.entries.length, 0)
  const activeAcpModelId = acpModel || 'default'
  const defaultExpandedAcpKey =
    allAcpPrefixGroups.find((g) => g.entries.some((e) => e.id === activeAcpModelId))?.key ??
    allAcpPrefixGroups[0]?.key ??
    ''
  const collapseAcpByDefault =
    !needle &&
    activeAcpPrefix === 'all' &&
    allAcpPrefixGroups.length > 1 &&
    acpNamedRows.length > 18

  const activeApiGroup =
    selectedApiProvider !== 'all'
      ? apiProviders.find((group) => group.id === selectedApiProvider) ?? null
      : null
  const scopedApiModels = activeApiGroup ? activeApiGroup.models : models
  const allApiPrefixGroups = groupModelsByPrefix(
    scopedApiModels,
    (item) => item,
    (item) => apiModels?.find((meta) => meta.id === item)?.upstreamModel || item,
  )
  const activeApiPrefix =
    selectedModelPrefix !== 'all' &&
    allApiPrefixGroups.some((g) => g.key === selectedModelPrefix)
      ? selectedModelPrefix
      : 'all'
  const scopedApiPrefixGroups =
    activeApiPrefix === 'all'
      ? allApiPrefixGroups
      : allApiPrefixGroups.filter((g) => g.key === activeApiPrefix)
  const filteredApiGroups = needle
    ? scopedApiPrefixGroups
        .map((g) => ({
          ...g,
          entries: g.entries.filter((e) => {
            const ownerName = apiProviders.find((p) => p.models.includes(e.id))?.name ?? ''
            return (
              e.id.toLowerCase().includes(needle) ||
              e.fullLabel.toLowerCase().includes(needle) ||
              ownerName.toLowerCase().includes(needle) ||
              g.label.toLowerCase().includes(needle)
            )
          }),
        }))
        .filter((g) => g.entries.length > 0)
    : scopedApiPrefixGroups
  const apiMatchedCount = filteredApiGroups.reduce((acc, g) => acc + g.entries.length, 0)
  const defaultExpandedApiKey =
    allApiPrefixGroups.find((g) => g.entries.some((e) => e.id === model))?.key ??
    allApiPrefixGroups[0]?.key ??
    ''
  const collapseApiByDefault =
    !needle &&
    activeApiPrefix === 'all' &&
    allApiPrefixGroups.length > 1 &&
    scopedApiModels.length > 18

  const isGroupExpanded = (
    scope: 'api' | 'acp',
    key: string,
    defaultKey: string,
    collapseDefault: boolean,
  ) => {
    if (needle || (scope === 'api' ? activeApiPrefix : activeAcpPrefix) !== 'all') return true
    const mapKey = `${scope}:${key}`
    if (mapKey in expandedPrefixGroups) return expandedPrefixGroups[mapKey]
    return collapseDefault ? key === defaultKey : true
  }

  const toggleGroupExpanded = (scope: 'api' | 'acp', key: string, current: boolean) => {
    const mapKey = `${scope}:${key}`
    setExpandedPrefixGroups((prev) => ({ ...prev, [mapKey]: !current }))
  }

  const resetPrefixFilter = () => {
    setModelSearch('')
    setSelectedModelPrefix('all')
    setExpandedPrefixGroups({})
  }

  return (
    <Dialog
      open={open}
      onOpenChange={(nextOpen) => {
        onOpenChange(nextOpen)
        if (!nextOpen) setModelSearch('')
      }}
    >
      <DialogContent
        className="sm:max-w-lg"
        onOpenAutoFocus={(event) => event.preventDefault()}
      >
        <DialogHeader>
          <DialogTitle>{title}</DialogTitle>
          <DialogDescription>{description}</DialogDescription>
        </DialogHeader>
        <div className="min-w-0 space-y-4">
          {hasAcp ? (
            <div className="space-y-1.5">
              <div className="text-xs font-medium text-muted-foreground">引擎类型</div>
              <div className="grid grid-cols-2 gap-1.5 rounded-lg bg-muted/60 p-1">
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => {
                    setModalEngineTab('api')
                    if (acpAgent) {
                      resetPrefixFilter()
                      onAcpAgent('api')
                    }
                  }}
                  className={`inline-flex h-8 items-center justify-center gap-1.5 rounded-md text-xs font-medium transition-colors disabled:opacity-40 ${
                    !isAcp
                      ? 'bg-background text-foreground shadow-xs'
                      : 'text-muted-foreground hover:text-foreground'
                  }`}
                >
                  <Zap size={13} strokeWidth={1.6} />
                  API
                </button>
                <button
                  type="button"
                  disabled={busy}
                  onClick={() => {
                    setModalEngineTab('acp')
                    if (!acpAgent) {
                      resetPrefixFilter()
                      const preferredLocal =
                        (lastAcpProvider &&
                          localAcpAgents.find(
                            (item) => item.id === lastAcpProvider && item.available,
                          )?.id) ||
                        localAcpAgents.find((item) => item.available)?.id ||
                        ''
                      if (preferredLocal) {
                        setAcpScope('local')
                        onAcpAgent(preferredLocal, localAcpTarget)
                        return
                      }
                      const firstPeer = onlineAcpPeers[0]
                      const firstPeerProvider =
                        (lastAcpProvider &&
                          firstPeer?.acpAgents.find(
                            (a) => a.id === lastAcpProvider && a.available,
                          )?.id) ||
                        firstPeer?.acpAgents.find((a) => a.available)?.id ||
                        ''
                      if (firstPeer && firstPeerProvider) {
                        setAcpScope('remote')
                        setDraftRemoteDevice(firstPeer.id)
                        onAcpAgent(firstPeerProvider, firstPeer.id)
                      } else if (hasRemotePeers) {
                        setAcpScope('remote')
                      }
                    }
                  }}
                  className={`inline-flex h-8 items-center justify-center gap-1.5 rounded-md text-xs font-medium transition-colors disabled:opacity-40 ${
                    isAcp
                      ? 'bg-brand/15 text-brand-bright shadow-xs ring-1 ring-brand/30'
                      : 'text-muted-foreground hover:text-foreground'
                  }`}
                >
                  <SquareTerminal size={13} strokeWidth={1.6} />
                  ACP
                </button>
              </div>
            </div>
          ) : null}

          {isAcp ? (
            <>
              <div className="space-y-1.5">
                <div className="flex items-center justify-between text-xs font-medium text-muted-foreground">
                  <span>算力节点</span>
                  <span className="text-[11px] font-normal opacity-80">已接入设备算力共享</span>
                </div>
                <div className="grid grid-cols-2 gap-1.5 rounded-lg bg-muted/60 p-1">
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => {
                      setAcpScope('local')
                      resetPrefixFilter()
                      if (isRemoteAcpDevice(acpDevice)) {
                        const preferredLocal =
                          (acpAgent &&
                            localAcpAgents.find(
                              (item) => item.id === acpAgent && item.available,
                            )?.id) ||
                          (lastAcpProvider &&
                            localAcpAgents.find(
                              (item) => item.id === lastAcpProvider && item.available,
                            )?.id) ||
                          localAcpAgents.find((item) => item.available)?.id ||
                          ''
                        if (preferredLocal) {
                          onAcpAgent(preferredLocal, localAcpTarget)
                        }
                      }
                    }}
                    className={`inline-flex h-8 items-center justify-center gap-1.5 rounded-md text-xs font-medium transition-colors disabled:opacity-40 ${
                      acpScope === 'local'
                        ? 'bg-background text-foreground shadow-xs'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    <Laptop size={13} strokeWidth={1.6} />
                    <span className="truncate">Local · 本机</span>
                  </button>
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => {
                      setAcpScope('remote')
                      resetPrefixFilter()
                      const targetPeer =
                        (acpDevice && acpPeerDevices.find((p) => p.id === acpDevice)) ||
                        onlineAcpPeers[0] ||
                        null
                      if (targetPeer) {
                        setDraftRemoteDevice(targetPeer.id)
                        if (acpDevice !== targetPeer.id) {
                          const nextProvider =
                            (acpAgent &&
                              targetPeer.acpAgents.find(
                                (a) => a.id === acpAgent && a.available,
                              )?.id) ||
                            (lastAcpProvider &&
                              targetPeer.acpAgents.find(
                                (a) => a.id === lastAcpProvider && a.available,
                              )?.id) ||
                            targetPeer.acpAgents.find((a) => a.available)?.id ||
                            ''
                          if (nextProvider) {
                            onAcpAgent(nextProvider, targetPeer.id)
                          }
                        }
                      }
                    }}
                    className={`inline-flex h-8 items-center justify-center gap-1.5 rounded-md text-xs font-medium transition-colors disabled:opacity-40 ${
                      acpScope === 'remote'
                        ? 'bg-brand/15 text-brand-bright shadow-xs ring-1 ring-brand/30'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    <Globe size={13} strokeWidth={1.6} />
                    <span>已接入设备</span>
                    {onlineAcpPeers.length > 0 && (
                      <span className="rounded bg-background/70 px-1 font-mono text-[10px] tabular-nums opacity-85">
                        {onlineAcpPeers.length}
                      </span>
                    )}
                  </button>
                </div>
              </div>

              {(() => {
                const modalBrain = acpScope === 'remote' ? activeModalRemoteDevice : ''
                const effectiveHands = agentDevice || ''
                if (!modalBrain && !effectiveHands) return null
                if (modalBrain === effectiveHands) return null
                const computeLabel = modalBrain
                  ? clients.find((c) => c.id === modalBrain)?.name || modalBrain
                  : '本机'
                const handsLabel = effectiveHands
                  ? clients.find((c) => c.id === effectiveHands)?.name || effectiveHands
                  : '本机'
                return (
                  <div className="rounded-lg border border-brand/30 bg-brand/8 px-3 py-2 text-[11px] leading-relaxed text-brand-bright">
                    跨机算力共享已启用：ACP 在「{computeLabel}」推理，文件与终端工具自动通过 MCP
                    路由到「{handsLabel}」执行。
                  </div>
                )
              })()}

              {acpScope === 'remote' ? (
                <div className="space-y-1.5">
                  <div className="flex items-center justify-between text-xs font-medium text-muted-foreground">
                    <span>远程设备（含可用 ACP）</span>
                    <button
                      type="button"
                      disabled={busy || rescanningRemote}
                      onClick={() => {
                        setRescanningRemote(true)
                        onRefreshPeers?.()
                        const target = activeModalRemoteDevice
                        if (target) {
                          void listDeviceAcpAgents(target, true)
                            .then((fresh) => {
                              queryClient.setQueryData(['device-acp-agents', target], fresh)
                            })
                            .finally(() => setRescanningRemote(false))
                        } else {
                          window.setTimeout(() => setRescanningRemote(false), 350)
                        }
                      }}
                      className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] font-normal text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-40"
                    >
                      <RefreshCw
                        size={10.5}
                        strokeWidth={1.7}
                        className={rescanningRemote ? 'animate-spin' : ''}
                      />
                      <span>刷新设备</span>
                    </button>
                  </div>
                  {acpPeerDevices.length > 0 ? (
                    <div className="max-h-36 space-y-1 overflow-y-auto rounded-lg border border-border-accent p-1">
                      {acpPeerDevices.map((peer) => {
                        const selectedPeer = peer.id === activeModalRemoteDevice
                        const availNames = peer.acpAgents
                          .filter((a) => a.available)
                          .map((a) => a.name || a.id)
                        const isAgentBound = Boolean(agentDevice && peer.id === agentDevice)
                        return (
                          <button
                            key={peer.id}
                            type="button"
                            disabled={busy || (!peer.online && !selectedPeer)}
                            onClick={() => {
                              setDraftRemoteDevice(peer.id)
                              resetPrefixFilter()
                              if (!peer.online) return
                              const nextProvider =
                                (acpAgent &&
                                  peer.acpAgents.find(
                                    (a) => a.id === acpAgent && a.available,
                                  )?.id) ||
                                (lastAcpProvider &&
                                  peer.acpAgents.find(
                                    (a) => a.id === lastAcpProvider && a.available,
                                  )?.id) ||
                                peer.acpAgents.find((a) => a.available)?.id ||
                                ''
                              if (nextProvider) {
                                onAcpAgent(nextProvider, peer.id)
                              }
                            }}
                            className={`flex w-full items-center justify-between gap-2 rounded-md px-2.5 py-1.5 text-left text-xs transition-colors disabled:opacity-45 ${
                              selectedPeer
                                ? 'bg-brand/15 font-medium text-brand-bright'
                                : 'text-foreground hover:bg-muted/70'
                            }`}
                          >
                            <div className="flex min-w-0 flex-1 items-center gap-2">
                              <span
                                className={`size-1.5 shrink-0 rounded-full ${
                                  peer.online ? 'bg-emerald-500' : 'bg-muted-foreground/45'
                                }`}
                              />
                              <span className="truncate">{peer.name || peer.id}</span>
                              {peer.os ? (
                                <span className="shrink-0 rounded bg-muted px-1 py-0.5 text-[10px] font-normal text-muted-foreground">
                                  {peer.os}
                                </span>
                              ) : null}
                              {isAgentBound ? (
                                <span className="shrink-0 rounded bg-brand/15 px-1 py-0.5 text-[10px] font-normal text-brand-bright">
                                  绑定设备
                                </span>
                              ) : null}
                              {!peer.online ? (
                                <span className="shrink-0 text-[10px] font-normal text-muted-foreground">
                                  离线
                                </span>
                              ) : null}
                            </div>
                            <div className="flex shrink-0 items-center gap-1.5">
                              {availNames.length > 0 && (
                                <span className="max-w-36 truncate text-[11px] font-normal text-muted-foreground">
                                  {availNames.join(' · ')}
                                </span>
                              )}
                              {selectedPeer && (
                                <Check
                                  size={13}
                                  strokeWidth={2}
                                  className="shrink-0 text-brand-bright"
                                />
                              )}
                            </div>
                          </button>
                        )
                      })}
                    </div>
                  ) : (
                    <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-dashed border-border-accent px-3 py-2.5 text-xs text-muted-foreground">
                      <span className="min-w-0 flex-1">
                        暂无其他在线设备的可用 ACP；可在「模型与引擎 →
                        算力分享」接入他人算力密钥，或在「设备管理」组网连入其他电脑。
                      </span>
                      <div className="flex shrink-0 items-center gap-1.5">
                        {onOpenSettings ? (
                          <button
                            type="button"
                            onClick={() => {
                              onOpenChange(false)
                              onOpenSettings()
                            }}
                            className="shrink-0 rounded-md border border-border bg-background px-2 py-1 text-[11px] text-foreground hover:bg-muted"
                          >
                            去算力分享
                          </button>
                        ) : null}
                        {onOpenDevices ? (
                          <button
                            type="button"
                            onClick={() => {
                              onOpenChange(false)
                              onOpenDevices()
                            }}
                            className="shrink-0 rounded-md border border-border bg-background px-2 py-1 text-[11px] text-foreground hover:bg-muted"
                          >
                            去设备管理
                          </button>
                        ) : null}
                      </div>
                    </div>
                  )}
                </div>
              ) : null}

              <div className="space-y-1.5">
                <div className="text-xs font-medium text-muted-foreground">ACP 提供商</div>
                {acpProviders.length > 0 ? (
                  <div className="flex flex-wrap gap-1.5">
                    {acpProviders.map(([id, label]) => {
                      const active = modalMatchesLiveHost && id === acpAgent
                      return (
                        <button
                          key={id}
                          type="button"
                          disabled={busy || (acpScope === 'remote' && !activeModalRemoteDevice)}
                          onClick={() => {
                            if (!active) {
                              resetPrefixFilter()
                              onAcpAgent(
                                id,
                                acpScope === 'remote' ? activeModalRemoteDevice : localAcpTarget,
                              )
                            }
                          }}
                          className={`inline-flex h-7 items-center gap-1 rounded-md border px-2.5 text-xs transition-colors disabled:opacity-40 ${
                            active
                              ? 'border-brand/45 bg-brand/15 font-medium text-brand-bright'
                              : 'border-border-accent bg-transparent text-muted-foreground hover:bg-muted hover:text-foreground'
                          }`}
                        >
                          {label}
                        </button>
                      )
                    })}
                  </div>
                ) : (
                  <div className="rounded-lg border border-dashed border-border-accent px-3 py-2 text-xs text-muted-foreground">
                    {acpScope === 'local'
                      ? '本机暂未检测到可用 ACP，可切换到 Remote 共享其他设备算力。'
                      : '请先选择上方一台在线且含 ACP 的设备。'}
                  </div>
                )}
              </div>

              <div className="min-w-0 space-y-1.5">
                <div className="flex items-center justify-between text-xs font-medium text-muted-foreground">
                  <span>模型</span>
                  {acpProbing ? (
                    <span className="inline-flex items-center gap-1 text-[11px] font-normal">
                      <Loader2 size={11} className="animate-spin" />
                      正在探测模型列表…
                    </span>
                  ) : onRefreshAcp && activeProviderInModal ? (
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() =>
                        onRefreshAcp(
                          activeProviderInModal,
                          acpScope === 'remote' ? activeModalRemoteDevice : '',
                        )
                      }
                      className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] font-normal text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-40"
                    >
                      <RefreshCw size={10.5} strokeWidth={1.7} />
                      <span>重新探测</span>
                    </button>
                  ) : null}
                </div>
                {rawAcpModels.length > 6 ? (
                  <div className="relative">
                    <Search
                      size={13}
                      className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-muted-foreground"
                    />
                    <Input
                      value={modelSearch}
                      onChange={(e) => setModelSearch(e.target.value)}
                      placeholder="搜索模型…"
                      className="h-8 pl-8 text-xs"
                    />
                  </div>
                ) : null}
                {allAcpPrefixGroups.length > 1 ? (
                  <div className="flex max-h-24 flex-wrap items-center gap-1 overflow-y-auto">
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => setSelectedModelPrefix('all')}
                      className={`inline-flex h-6 shrink-0 items-center gap-1 rounded-md border px-2 text-[11px] transition-colors disabled:opacity-40 ${
                        activeAcpPrefix === 'all'
                          ? 'border-brand/45 bg-brand/15 font-medium text-brand-bright'
                          : 'border-border-accent bg-transparent text-muted-foreground hover:bg-muted/60 hover:text-foreground'
                      }`}
                    >
                      <span>全部</span>
                      <span className="font-mono text-[10px] opacity-70 tabular-nums">
                        {acpNamedRows.length}
                      </span>
                    </button>
                    {allAcpPrefixGroups.map((group) => {
                      const active = activeAcpPrefix === group.key
                      return (
                        <button
                          key={group.key}
                          type="button"
                          disabled={busy}
                          onClick={() => setSelectedModelPrefix(group.key)}
                          className={`inline-flex h-6 shrink-0 items-center gap-1 rounded-md border px-2 text-[11px] transition-colors disabled:opacity-40 ${
                            active
                              ? 'border-brand/45 bg-brand/15 font-medium text-brand-bright'
                              : 'border-border-accent bg-transparent text-muted-foreground hover:bg-muted/60 hover:text-foreground'
                          }`}
                        >
                          <span>{group.label}</span>
                          <span className="font-mono text-[10px] opacity-70 tabular-nums">
                            {group.entries.length}
                          </span>
                        </button>
                      )
                    })}
                  </div>
                ) : null}
                <div className="max-h-60 space-y-0.5 overflow-x-hidden overflow-y-auto rounded-lg border border-border-accent p-1">
                  {acpDefaultRow &&
                  (!needle || acpDefaultRow[1].toLowerCase().includes(needle)) ? (
                    <button
                      key={acpDefaultRow[0]}
                      type="button"
                      disabled={busy}
                      onClick={() => {
                        onAcpModel(acpDefaultRow[0])
                        onOpenChange(false)
                      }}
                      className={`flex w-full items-center justify-between gap-2 rounded-md px-2.5 py-1.5 text-left text-xs transition-colors disabled:opacity-40 ${
                        activeAcpModelId === 'default'
                          ? 'bg-brand/12 font-medium text-brand-bright'
                          : 'text-foreground hover:bg-muted'
                      }`}
                    >
                      <span className="min-w-0 flex-1 truncate">{acpDefaultRow[1]}</span>
                      {activeAcpModelId === 'default' ? (
                        <Check size={13} strokeWidth={2} className="shrink-0" />
                      ) : null}
                    </button>
                  ) : null}
                  {filteredAcpGroups.map((group) => {
                    const showHeader = allAcpPrefixGroups.length > 1
                    const expanded = showHeader
                      ? isGroupExpanded(
                          'acp',
                          group.key,
                          defaultExpandedAcpKey,
                          collapseAcpByDefault,
                        )
                      : true
                    const hasSelected = group.entries.some((e) => e.id === activeAcpModelId)
                    return (
                      <div key={group.key} className="space-y-0.5">
                        {showHeader ? (
                          <button
                            type="button"
                            disabled={busy}
                            onClick={() => toggleGroupExpanded('acp', group.key, expanded)}
                            className="flex w-full items-center justify-between gap-2 rounded-md px-2 py-1 text-left text-[11px] font-medium text-muted-foreground transition-colors hover:bg-muted/60 hover:text-foreground"
                          >
                            <span className="inline-flex min-w-0 items-center gap-1">
                              {expanded ? (
                                <ChevronDown size={11} className="shrink-0 opacity-75" />
                              ) : (
                                <ChevronRight size={11} className="shrink-0 opacity-75" />
                              )}
                              <span className="truncate">{group.label}</span>
                              {hasSelected && !expanded ? (
                                <span className="size-1.5 shrink-0 rounded-full bg-brand-bright" />
                              ) : null}
                            </span>
                            <span className="shrink-0 rounded bg-muted px-1.5 py-0.2 font-mono text-[10px] text-muted-foreground tabular-nums">
                              {group.entries.length}
                            </span>
                          </button>
                        ) : null}
                        {expanded
                          ? group.entries.map((entry) => {
                              const active = activeAcpModelId === entry.id
                              return (
                                <button
                                  key={entry.id}
                                  type="button"
                                  title={entry.fullLabel}
                                  disabled={busy}
                                  onClick={() => {
                                    onAcpModel(entry.id)
                                    onOpenChange(false)
                                  }}
                                  className={`flex w-full items-center justify-between gap-2 rounded-md py-1.5 text-left text-xs transition-colors disabled:opacity-40 ${
                                    showHeader ? 'ps-5 pe-2.5' : 'px-2.5'
                                  } ${
                                    active
                                      ? 'bg-brand/12 font-medium text-brand-bright'
                                      : 'text-foreground hover:bg-muted'
                                  }`}
                                >
                                  <span className="min-w-0 flex-1 truncate">
                                    {entry.displayLabel}
                                  </span>
                                  {active ? (
                                    <Check size={13} strokeWidth={2} className="shrink-0" />
                                  ) : null}
                                </button>
                              )
                            })
                          : null}
                      </div>
                    )
                  })}
                  {acpMatchedCount === 0 && (!acpDefaultRow || Boolean(needle)) ? (
                    <div className="px-2.5 py-3 text-center text-xs text-muted-foreground">
                      没有匹配的模型
                    </div>
                  ) : null}
                </div>
              </div>
            </>
          ) : (
            <>
              {apiProviders.length > 0 ? (
                <div className="space-y-1.5">
                  <div className="flex items-center justify-between text-xs font-medium text-muted-foreground">
                    <span>API 渠道</span>
                    {onRefreshApi ? (
                      <button
                        type="button"
                        disabled={busy || apiRefreshing}
                        onClick={onRefreshApi}
                        className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] font-normal text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-40"
                      >
                        <RefreshCw
                          size={10.5}
                          strokeWidth={1.7}
                          className={apiRefreshing ? 'animate-spin' : ''}
                        />
                        <span>{apiRefreshing ? '扫描中…' : '扫描模型'}</span>
                      </button>
                    ) : null}
                  </div>
                  <div className="flex flex-wrap gap-1.5">
                    {apiProviders.length > 1 ? (
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => {
                          resetPrefixFilter()
                          setSelectedApiProvider('all')
                        }}
                        className={`inline-flex h-7 max-w-full shrink-0 items-center gap-1 rounded-md border px-2.5 text-xs transition-colors disabled:opacity-40 ${
                          selectedApiProvider === 'all' || !activeApiGroup
                            ? 'border-foreground/30 bg-muted font-medium text-foreground'
                            : 'border-border-accent bg-transparent text-muted-foreground hover:bg-muted/60 hover:text-foreground'
                        }`}
                      >
                        <span>全部</span>
                        <span className="font-mono text-[10px] opacity-65 tabular-nums">
                          {models.length}
                        </span>
                      </button>
                    ) : null}
                    {apiProviders.map((group) => {
                      const active = activeApiGroup?.id === group.id
                      const isShared = group.id.startsWith('share.')
                      const displayName =
                        group.id === 'astmora-official'
                          ? '官方渠道'
                          : group.id === 'env-default' && group.name === 'env-default'
                            ? '默认渠道'
                            : group.name
                      return (
                        <button
                          key={group.id}
                          type="button"
                          title={`${displayName} (${group.models.length} 个模型)`}
                          disabled={busy}
                          onClick={() => {
                            resetPrefixFilter()
                            setSelectedApiProvider(group.id)
                          }}
                          className={`inline-flex h-7 max-w-full min-w-0 items-center gap-1.5 rounded-md border px-2.5 text-xs transition-colors disabled:opacity-40 ${
                            active
                              ? 'border-foreground/30 bg-muted font-medium text-foreground'
                              : 'border-border-accent bg-transparent text-muted-foreground hover:bg-muted/60 hover:text-foreground'
                          }`}
                        >
                          {isShared ? (
                            <Globe size={11.5} strokeWidth={1.6} className="shrink-0 opacity-75" />
                          ) : null}
                          <span className="min-w-0 truncate">{displayName}</span>
                          <span className="shrink-0 font-mono text-[10px] opacity-65 tabular-nums">
                            {group.models.length}
                          </span>
                        </button>
                      )
                    })}
                  </div>
                </div>
              ) : null}

              <div className="min-w-0 space-y-1.5">
                <div className="flex items-center justify-between text-xs font-medium text-muted-foreground">
                  <span>模型</span>
                  {apiProviders.length === 0 && onRefreshApi ? (
                    <button
                      type="button"
                      disabled={busy || apiRefreshing}
                      onClick={onRefreshApi}
                      className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] font-normal text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-40"
                    >
                      <RefreshCw
                        size={10.5}
                        strokeWidth={1.7}
                        className={apiRefreshing ? 'animate-spin' : ''}
                      />
                      <span>{apiRefreshing ? '扫描中…' : '刷新'}</span>
                    </button>
                  ) : null}
                </div>
                {scopedApiModels.length > 6 ? (
                  <div className="relative">
                    <Search
                      size={13}
                      className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-muted-foreground"
                    />
                    <Input
                      value={modelSearch}
                      onChange={(e) => setModelSearch(e.target.value)}
                      placeholder="搜索模型…"
                      className="h-8 pl-8 text-xs"
                    />
                  </div>
                ) : null}
                {allApiPrefixGroups.length > 1 ? (
                  <div className="flex max-h-24 flex-wrap items-center gap-1 overflow-y-auto">
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => setSelectedModelPrefix('all')}
                      className={`inline-flex h-6 shrink-0 items-center gap-1 rounded-md border px-2 text-[11px] transition-colors disabled:opacity-40 ${
                        activeApiPrefix === 'all'
                          ? 'border-foreground/30 bg-muted font-medium text-foreground'
                          : 'border-border-accent bg-transparent text-muted-foreground hover:bg-muted/60 hover:text-foreground'
                      }`}
                    >
                      <span>全部</span>
                      <span className="font-mono text-[10px] opacity-70 tabular-nums">
                        {scopedApiModels.length}
                      </span>
                    </button>
                    {allApiPrefixGroups.map((group) => {
                      const active = activeApiPrefix === group.key
                      return (
                        <button
                          key={group.key}
                          type="button"
                          disabled={busy}
                          onClick={() => setSelectedModelPrefix(group.key)}
                          className={`inline-flex h-6 shrink-0 items-center gap-1 rounded-md border px-2 text-[11px] transition-colors disabled:opacity-40 ${
                            active
                              ? 'border-foreground/30 bg-muted font-medium text-foreground'
                              : 'border-border-accent bg-transparent text-muted-foreground hover:bg-muted/60 hover:text-foreground'
                          }`}
                        >
                          <span>{group.label}</span>
                          <span className="font-mono text-[10px] opacity-70 tabular-nums">
                            {group.entries.length}
                          </span>
                        </button>
                      )
                    })}
                  </div>
                ) : null}
                <div className="max-h-60 space-y-0.5 overflow-x-hidden overflow-y-auto rounded-lg border border-border-accent p-1">
                  {(!needle ||
                    'auto 自动 智能选路 jev 推荐'.includes(needle) ||
                    needle.includes('auto') ||
                    needle.includes('自动')) ? (
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => {
                        onModel(AUTO_MODEL_ID)
                        onOpenChange(false)
                      }}
                      className={`mb-1 flex w-full items-center justify-between gap-2 rounded-md border px-2.5 py-2 text-left text-xs transition-colors disabled:opacity-40 ${
                        isAutoModelId(model)
                          ? 'border-brand/40 bg-brand/12 font-medium text-brand-bright'
                          : 'border-border/70 bg-muted/30 text-foreground hover:bg-muted/70'
                      }`}
                    >
                      <span className="min-w-0 flex-1 space-y-0.5">
                        <span className="flex items-center gap-1.5">
                          <Zap size={12} strokeWidth={2} className="shrink-0 text-amber-500" />
                          <span className="truncate font-medium">自动（Auto）</span>
                          <span className="rounded bg-amber-500/15 px-1.5 py-0.2 text-[10px] font-medium text-amber-600 dark:text-amber-400">
                            推荐
                          </span>
                        </span>
                        <span className="block truncate text-[10.5px] font-normal text-muted-foreground">
                          有 JEV 时由 JEV 智能决策档位，自动避开额度耗尽与异常模型
                        </span>
                      </span>
                      {isAutoModelId(model) ? (
                        <Check size={13} strokeWidth={2} className="shrink-0" />
                      ) : null}
                    </button>
                  ) : null}
                  {filteredApiGroups.map((group) => {
                    const showHeader = allApiPrefixGroups.length > 1
                    const expanded = showHeader
                      ? isGroupExpanded(
                          'api',
                          group.key,
                          defaultExpandedApiKey,
                          collapseApiByDefault,
                        )
                      : true
                    const hasSelected = group.entries.some((e) => e.id === model)
                    return (
                      <div key={group.key} className="space-y-0.5">
                        {showHeader ? (
                          <button
                            type="button"
                            disabled={busy}
                            onClick={() => toggleGroupExpanded('api', group.key, expanded)}
                            className="flex w-full items-center justify-between gap-2 rounded-md px-2 py-1 text-left text-[11px] font-medium text-muted-foreground transition-colors hover:bg-muted/60 hover:text-foreground"
                          >
                            <span className="inline-flex min-w-0 items-center gap-1">
                              {expanded ? (
                                <ChevronDown size={11} className="shrink-0 opacity-75" />
                              ) : (
                                <ChevronRight size={11} className="shrink-0 opacity-75" />
                              )}
                              <span className="truncate">{group.label}</span>
                              {hasSelected && !expanded ? (
                                <span className="size-1.5 shrink-0 rounded-full bg-foreground" />
                              ) : null}
                            </span>
                            <span className="shrink-0 rounded bg-muted px-1.5 py-0.2 font-mono text-[10px] text-muted-foreground tabular-nums">
                              {group.entries.length}
                            </span>
                          </button>
                        ) : null}
                        {expanded
                          ? group.entries.map((entry) => {
                              const item = entry.id
                              const active = item === model
                              const meta = apiModels?.find((m) => m.id === item)
                              const ctxLabel =
                                meta && meta.contextTokens > 0
                                  ? meta.contextTokens >= 1_000_000
                                    ? `${(meta.contextTokens / 1_000_000).toFixed(
                                        meta.contextTokens % 1_000_000 === 0 ? 0 : 1,
                                      )}M`
                                    : `${Math.round(meta.contextTokens / 1000)}k`
                                  : ''
                              const protoLabel = formatProtocolLabel(meta?.protocol)
                              const isSharedModel =
                                meta?.providerId.startsWith('share.') ||
                                item.startsWith('share~')
                              const sharedOwner = isSharedModel
                                ? apiProviders.find((p) => p.models.includes(item))
                                : undefined
                              const sharedBadge =
                                isSharedModel && !activeApiGroup
                                  ? sharedOwner?.name.split(' · ')[0] || '共享'
                                  : ''
                              return (
                                <button
                                  key={item}
                                  type="button"
                                  title={
                                    sharedOwner
                                      ? `${sharedOwner.name} / ${entry.displayLabel}`
                                      : item
                                  }
                                  disabled={busy}
                                  onClick={() => {
                                    onModel(item)
                                    onOpenChange(false)
                                  }}
                                  className={`flex w-full items-center justify-between gap-2 rounded-md py-1.5 text-left text-xs transition-colors disabled:opacity-40 ${
                                    showHeader ? 'ps-5 pe-2.5' : 'px-2.5'
                                  } ${
                                    active
                                      ? 'bg-muted font-medium text-foreground'
                                      : 'text-foreground hover:bg-muted/70'
                                  }`}
                                >
                                  <span className="flex min-w-0 flex-1 items-center gap-1.5">
                                    <span className="truncate">{entry.displayLabel}</span>
                                    {sharedBadge ? (
                                      <span className="inline-flex shrink-0 items-center gap-0.5 rounded bg-muted px-1.5 py-0.5 text-[10px] font-normal text-muted-foreground">
                                        <Globe
                                          size={9.5}
                                          strokeWidth={1.6}
                                          className="opacity-75"
                                        />
                                        <span className="max-w-28 truncate">{sharedBadge}</span>
                                      </span>
                                    ) : null}
                                    {defaultModel && item === defaultModel ? (
                                      <span className="shrink-0 text-[10.5px] font-normal text-muted-foreground">
                                        默认
                                      </span>
                                    ) : null}
                                  </span>
                                  <span className="flex shrink-0 items-center gap-1.5">
                                    {ctxLabel ? (
                                      <span className="rounded bg-background/80 px-1 py-0.5 font-mono text-[10px] text-muted-foreground tabular-nums">
                                        {ctxLabel}
                                      </span>
                                    ) : null}
                                    {protoLabel ? (
                                      <span className="rounded bg-background/80 px-1 py-0.5 text-[10px] text-muted-foreground">
                                        {protoLabel}
                                      </span>
                                    ) : null}
                                    {active ? (
                                      <Check size={13} strokeWidth={2} className="shrink-0" />
                                    ) : null}
                                  </span>
                                </button>
                              )
                            })
                          : null}
                      </div>
                    )
                  })}
                  {apiMatchedCount === 0 ? (
                    <div className="space-y-2 px-2.5 py-4 text-center text-xs text-muted-foreground">
                      <p>{models.length === 0 ? '尚未配置 API 模型渠道' : '没有匹配的模型'}</p>
                      {models.length === 0 && onOpenSettings ? (
                        <button
                          type="button"
                          onClick={() => {
                            onOpenChange(false)
                            onOpenSettings()
                          }}
                          className="inline-flex h-7 items-center gap-1.5 rounded-md border border-border-accent bg-background px-2.5 text-xs text-foreground transition-colors hover:bg-muted"
                        >
                          <Settings size={12} strokeWidth={1.6} />
                          <span>前往设置配置 API 渠道</span>
                        </button>
                      ) : null}
                    </div>
                  ) : null}
                </div>
              </div>
            </>
          )}
        </div>
      </DialogContent>
    </Dialog>
  )
}
