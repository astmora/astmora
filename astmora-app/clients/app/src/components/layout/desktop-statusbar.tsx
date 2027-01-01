import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import {
  Activity,
  ArrowUpCircle,
  BookOpen,
  BrainCircuit,
  Command,
  Cpu,
  Folder,
  KeyRound,
  Laptop,
  LayoutGrid,
  MapPin,
  Maximize2,
  MessageSquare,
  MonitorPlay,
  Network,
  PanelRight,
  Plus,
  Puzzle,
  RefreshCw,
  Server,
  ShieldAlert,
  Smartphone,
  Sparkles,
  X,
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'

import {
  fetchRuntimeOverview,
  getAutonomyOverview,
  getComputeShare,
  listAgents,
  listChoices,
  listCredentialRequests,
  listPendingApprovals,
} from '@/api'
import { hubDisplayName } from '@/people'
import {
  APPS_QUERY_KEY,
  fetchAppsState,
  openExternalUrl,
} from '@/components/apps/api'
import { AppTileIcon } from '@/components/apps/app-icon'
import { openCommandMenu } from '@/components/command-menu'
import { openCredentialPromptModal } from '@/components/credential-prompt-modal'
import { openDecisionModal } from '@/components/decision-modal'
import { openHubConsole } from '@/components/home/hub-gatekeeper-dialog'
import { HostSpaceSwitcher } from '@/components/host-space-switcher'
import { fetchPlugins } from '@/components/plugins/api'
import {
  triggerUpdateCheckDialog,
  UPDATE_AVAILABLE_EVENT,
  type DesktopUpdateCheck,
} from '@/components/update-manager'
import { fetchControlDevices } from '@/components/workbench-virtual-screen-pane'
import {
  setGlobalCopilotDrawerOpen,
  setUiLauncherOpen,
  toggleGlobalCopilotDrawer,
  toggleUiLauncher,
  useGlobalUiDockState,
} from '@/lib/global-ui-dock'
import { useActivePageContext } from '@/lib/page-context'
import { isAppRoutePath } from '@/lib/route-search'
import {
  buildSidebarNavItems,
  entryKeyFromAppRouteSearch,
  toAppRouteSearch,
  useSidebarEmbedPoolState,
  type SidebarAppNavItem,
} from '@/lib/sidebar-nav'
import {
  DESKTOP_STATUSBAR_HEIGHT_PX,
  summarizeStatusBarMesh,
  summarizeStatusBarRuntime,
  useStatusBarItems,
  useStatusBarVisible,
  type StatusBarContribution,
  type StatusBarTone,
} from '@/lib/status-bar'
import {
  closeVirtualScreenPip,
  dockVirtualScreenToWorkbench,
  isPhoneAsset,
  openVirtualScreenPip,
  setVirtualScreenPipMinimized,
  useVirtualScreenState,
  type ControlScreenAsset,
} from '@/lib/virtual-screen-store'
import {
  activeSpaceSummary,
  fetchMeshStatus,
  healActiveMeshTunnelIfStale,
  listMeshNodes,
  listSavedHosts,
  pingMeshNode,
  resolveActiveMeshTarget,
  SPACE_SWITCHED_EVENT,
  switchToLocalSpace,
  switchToMeshNode,
  switchToSavedHost,
  type MeshNodeSummary,
  type SavedHostProfile,
} from '@/server-base'

type StatusBarDeviceItem = {
  key: string
  name: string
  isLocal: boolean
  isAttached: boolean
  isPhone: boolean
  online: boolean
  platform: string
  h264: boolean
  meshIp?: string
  controlAsset?: ControlScreenAsset
  meshNode?: MeshNodeSummary
  savedHost?: SavedHostProfile
}

function normStatusDeviceName(raw: string): string {
  return raw
    .trim()
    .toLowerCase()
    .replace(/\(mesh\)$/i, '')
    .replace(/-dev$/i, '')
    .replace(/[\s._-]+/g, '')
}

function formatPlatformLabel(raw?: string | null, phone?: boolean): string {
  const s = (raw || '').trim().toLowerCase()
  if (s.includes('win')) return 'Windows'
  if (s.includes('mac') || s.includes('darwin')) return 'macOS'
  if (s.includes('android') || phone) return 'Android'
  if (s.includes('harmony')) return 'HarmonyOS'
  if (s.includes('linux')) return 'Linux'
  return ''
}

function toneClass(tone?: StatusBarTone): string {
  switch (tone) {
    case 'brand':
      return 'bg-brand/15 text-brand hover:bg-brand/25'
    case 'ok':
      return 'text-foreground hover:bg-sidebar-accent'
    case 'warn':
      return 'bg-amber-500/15 text-amber-600 dark:text-amber-400 hover:bg-amber-500/25'
    case 'danger':
      return 'bg-destructive/15 text-destructive hover:bg-destructive/25'
    default:
      return 'text-muted-foreground hover:bg-sidebar-accent hover:text-foreground'
  }
}

function dotClass(tone?: StatusBarTone): string {
  switch (tone) {
    case 'brand':
      return 'bg-brand'
    case 'ok':
      return 'bg-status-online'
    case 'warn':
      return 'bg-amber-400'
    case 'danger':
      return 'bg-destructive'
    default:
      return 'bg-muted-foreground/50'
  }
}

function ContributionButton({ item }: { item: StatusBarContribution }) {
  return (
    <button
      type="button"
      title={item.title || item.label}
      onClick={item.onClick}
      disabled={!item.onClick}
      className={`inline-flex h-5 max-w-[180px] items-center gap-1.5 rounded px-1.5 text-[11px] leading-none transition-colors disabled:cursor-default ${toneClass(item.tone)}`}
    >
      {item.pulse ? (
        <span
          className={`size-1.5 shrink-0 animate-pulse rounded-full ${dotClass(item.tone)}`}
          aria-hidden
        />
      ) : null}
      <span className="truncate">{item.label}</span>
      {item.badge ? (
        <span className="shrink-0 rounded bg-muted/80 px-1 py-0.5 font-mono text-[10px] tabular-nums text-foreground">
          {item.badge}
        </span>
      ) : null}
    </button>
  )
}

export function DesktopStatusBar() {
  const visible = useStatusBarVisible()
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const [availableUpdate, setAvailableUpdate] = useState<DesktopUpdateCheck | null>(null)
  const [devicesOpen, setDevicesOpen] = useState(false)
  const [activeSpace, setActiveSpace] = useState(() => activeSpaceSummary())
  const [devicesLoading, setDevicesLoading] = useState(false)
  const [devicesError, setDevicesError] = useState('')
  const [controlDevices, setControlDevices] = useState<ControlScreenAsset[]>([])
  const [meshNodes, setMeshNodes] = useState<MeshNodeSummary[]>([])
  const [savedHosts, setSavedHosts] = useState<SavedHostProfile[]>(() => listSavedHosts())
  const [pingMap, setPingMap] = useState<Record<string, { label: string; rttMs: number }>>({})
  const [pingingNodeId, setPingingNodeId] = useState('')
  const [switchingKey, setSwitchingKey] = useState('')
  const [runsOpen, setRunsOpen] = useState(false)
  const devicesRef = useRef<HTMLDivElement | null>(null)
  const runsRef = useRef<HTMLDivElement | null>(null)
  const launcherRef = useRef<HTMLDivElement | null>(null)
  const virtualScreen = useVirtualScreenState()
  const { copilotOpen, uiLauncherOpen } = useGlobalUiDockState()
  const pageCtx = useActivePageContext()
  const embedPool = useSidebarEmbedPoolState()
  const leftSlots = useStatusBarItems('left')
  const rightSlots = useStatusBarItems('right')

  const isMac = useMemo(
    () => typeof navigator !== 'undefined' && /Mac|iPhone|iPad|iPod/i.test(navigator.platform || ''),
    [],
  )

  useEffect(() => {
    const onUpdate = (ev: Event) => {
      const detail = (ev as CustomEvent<DesktopUpdateCheck | null>).detail ?? null
      setAvailableUpdate(detail && detail.available ? detail : null)
    }
    window.addEventListener(UPDATE_AVAILABLE_EVENT, onUpdate)
    return () => window.removeEventListener(UPDATE_AVAILABLE_EVENT, onUpdate)
  }, [])

  useEffect(() => {
    const onSpace = () => setActiveSpace(activeSpaceSummary())
    window.addEventListener(SPACE_SWITCHED_EVENT, onSpace)
    return () => window.removeEventListener(SPACE_SWITCHED_EVENT, onSpace)
  }, [])

  const refreshStatusBarDevices = useCallback(async (forceRefresh = false) => {
    setDevicesLoading(true)
    setDevicesError('')
    try {
      setActiveSpace(activeSpaceSummary())
      setSavedHosts(listSavedHosts())
      const [ctrlRes, nodesRes] = await Promise.all([
        fetchControlDevices(forceRefresh).catch(() => [] as ControlScreenAsset[]),
        listMeshNodes().catch(() => [] as MeshNodeSummary[]),
      ])
      setControlDevices(ctrlRes)
      setMeshNodes(nodesRes)
    } catch (err) {
      setDevicesError(err instanceof Error ? err.message : '加载设备列表失败')
    } finally {
      setDevicesLoading(false)
    }
  }, [])

  useEffect(() => {
    if (!devicesOpen) return
    void refreshStatusBarDevices(false)
    const onPointerDown = (ev: PointerEvent) => {
      if (devicesRef.current && !devicesRef.current.contains(ev.target as Node)) {
        setDevicesOpen(false)
      }
    }
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === 'Escape') setDevicesOpen(false)
    }
    document.addEventListener('pointerdown', onPointerDown)
    document.addEventListener('keydown', onKeyDown)
    return () => {
      document.removeEventListener('pointerdown', onPointerDown)
      document.removeEventListener('keydown', onKeyDown)
    }
  }, [devicesOpen, refreshStatusBarDevices])

  useEffect(() => {
    if (!runsOpen) return
    const onPointerDown = (ev: PointerEvent) => {
      if (runsRef.current && !runsRef.current.contains(ev.target as Node)) {
        setRunsOpen(false)
      }
    }
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === 'Escape') setRunsOpen(false)
    }
    document.addEventListener('pointerdown', onPointerDown)
    document.addEventListener('keydown', onKeyDown)
    return () => {
      document.removeEventListener('pointerdown', onPointerDown)
      document.removeEventListener('keydown', onKeyDown)
    }
  }, [runsOpen])

  useEffect(() => {
    if (!uiLauncherOpen) return
    const onPointerDown = (ev: PointerEvent) => {
      if (launcherRef.current && !launcherRef.current.contains(ev.target as Node)) {
        setUiLauncherOpen(false)
      }
    }
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === 'Escape') setUiLauncherOpen(false)
    }
    document.addEventListener('pointerdown', onPointerDown)
    document.addEventListener('keydown', onKeyDown)
    return () => {
      document.removeEventListener('pointerdown', onPointerDown)
      document.removeEventListener('keydown', onKeyDown)
    }
  }, [uiLauncherOpen])

  // Reuse existing TanStack Query cache keys for zero duplicate network load
  const agentsQuery = useQuery({
    queryKey: ['agents'],
    queryFn: listAgents,
    enabled: visible,
    staleTime: 30_000,
    retry: false,
  })
  const hubName = hubDisplayName(agentsQuery.data)
  const pluginsQuery = useQuery({
    queryKey: ['plugins'],
    queryFn: fetchPlugins,
    enabled: visible,
    staleTime: 15_000,
    retry: false,
  })
  const appsQuery = useQuery({
    queryKey: APPS_QUERY_KEY,
    queryFn: fetchAppsState,
    enabled: visible,
    staleTime: 15_000,
    retry: false,
  })
  const approvalsQuery = useQuery({
    queryKey: ['approvals', 'global'],
    queryFn: () => listPendingApprovals(),
    enabled: visible,
    refetchInterval: 10_000,
    staleTime: 2_000,
  })
  const choicesQuery = useQuery({
    queryKey: ['choices', 'global'],
    queryFn: () => listChoices({ pending: true }),
    enabled: visible,
    refetchInterval: 10_000,
    staleTime: 2_000,
  })
  const credReqQuery = useQuery({
    queryKey: ['credential-requests'],
    queryFn: () => listCredentialRequests(),
    enabled: visible,
    refetchInterval: 4_000,
    staleTime: 1_500,
  })

  const meshQuery = useQuery({
    queryKey: ['statusbar-mesh'],
    queryFn: () => fetchMeshStatus().catch(() => null),
    enabled: visible,
    refetchInterval: (query) => (query.state.data?.status === 'ready' ? 30_000 : 2_000),
    staleTime: 2_000,
    retry: false,
  })
  const prevMeshReadyRef = useRef(false)
  useEffect(() => {
    const isReady = meshQuery.data?.status === 'ready'
    if (isReady && !prevMeshReadyRef.current) {
      prevMeshReadyRef.current = true
      void queryClient.invalidateQueries({ queryKey: ['statusbar-compute-share'] })
      void queryClient.invalidateQueries({ queryKey: ['mesh-agents'] })
      if (resolveActiveMeshTarget()) {
        void healActiveMeshTunnelIfStale({ probeTimeoutMs: 1500, notify: true })
      }
    } else if (!isReady) {
      prevMeshReadyRef.current = false
    }
  }, [meshQuery.data?.status, queryClient])
  const computeShareQuery = useQuery({
    queryKey: ['statusbar-compute-share'],
    queryFn: () => getComputeShare().catch(() => null),
    enabled: visible && meshQuery.isFetched,
    refetchInterval: 30_000,
    staleTime: 20_000,
    retry: false,
  })
  const runtimeQuery = useQuery({
    queryKey: ['runtime-overview'],
    queryFn: () => fetchRuntimeOverview().catch(() => null),
    enabled: visible,
    refetchInterval: 8_000,
    staleTime: 4_000,
    retry: false,
  })
  const autonomyOverviewQuery = useQuery({
    queryKey: ['autonomy-overview'],
    queryFn: () => getAutonomyOverview().catch(() => null),
    enabled: visible,
    refetchInterval: 60_000,
    staleTime: 30_000,
    retry: false,
  })

  const evolutionAttentionCount = useMemo(() => {
    const ov = autonomyOverviewQuery.data
    if (!ov) return 0
    return (
      (ov.pending_proposals?.length ?? 0) +
      (ov.recently_executed_proposals?.length ?? 0)
    )
  }, [autonomyOverviewQuery.data])

  const evolutionActiveGenesCount = autonomyOverviewQuery.data?.active_genes?.length ?? 0

  const decisionCount = useMemo(() => {
    const approvals = (approvalsQuery.data?.items ?? []).filter(
      (req) => req.gatekeeper_state !== 'hub_reviewing',
    ).length
    const choices = (choicesQuery.data?.items ?? []).length
    return approvals + choices
  }, [approvalsQuery.data?.items, choicesQuery.data?.items])

  const pendingCredCount = (credReqQuery.data?.items ?? []).length

  const runtimeSummary = useMemo(
    () => summarizeStatusBarRuntime(runtimeQuery.data),
    [runtimeQuery.data],
  )
  const meshSummary = useMemo(
    () => summarizeStatusBarMesh(meshQuery.data, computeShareQuery.data),
    [meshQuery.data, computeShareQuery.data],
  )

  const unifiedDevices = useMemo<StatusBarDeviceItem[]>(() => {
    const selfNodeId = meshQuery.data?.node_id || ''
    const items: StatusBarDeviceItem[] = []
    const usedNodeIds = new Set<string>()
    const usedSavedIds = new Set<string>()
    const onlineMeshNames = new Set(
      meshNodes.filter((n) => n.online).map((n) => normStatusDeviceName(n.name || '')),
    )

    // Hub 对 group_peer 节点不下发 mesh_ip（隐私），同一台设备可能同时出现在
    // group_peer 与 self/mesh_group 两条记录里；这里按 node_id / 归一化名称兜底取一次。
    const selfMeshIp = (meshQuery.data?.mesh_ip || '').trim() || undefined
    const ipByNodeId = new Map<string, string>()
    const ipByNormName = new Map<string, string>()
    for (const n of meshNodes) {
      const ip = (n.mesh_ip || '').trim()
      if (!ip) continue
      if (!ipByNodeId.has(n.node_id)) ipByNodeId.set(n.node_id, ip)
      const norm = normStatusDeviceName(n.name || '')
      if (norm && !ipByNormName.has(norm)) ipByNormName.set(norm, ip)
    }
    const resolveMeshIp = (
      node: MeshNodeSummary | undefined,
      displayName: string,
      ids: Array<string | undefined>,
      isLocal: boolean,
    ): string | undefined => {
      const direct = (node?.mesh_ip || '').trim()
      if (direct) return direct
      for (const id of ids) {
        if (id && ipByNodeId.has(id)) return ipByNodeId.get(id)
      }
      const norm = normStatusDeviceName(displayName || node?.name || '')
      if (norm && ipByNormName.has(norm)) return ipByNormName.get(norm)
      return isLocal ? selfMeshIp : undefined
    }

    const matchesActiveRemote = (
      nodeId?: string,
      daemonId?: string,
      savedId?: string,
      url?: string,
    ): boolean => {
      if (!activeSpace.isRemote) return false
      const activeHostId = activeSpace.host?.id || activeSpace.daemonId
      const activeNodeId = activeSpace.host?.nodeId
      if (nodeId && (activeNodeId === nodeId || activeHostId === nodeId)) return true
      if (daemonId && (activeSpace.daemonId === daemonId || activeHostId === daemonId)) return true
      if (savedId && activeHostId === savedId) return true
      if (url && activeSpace.url && url.replace(/\/+$/, '') === activeSpace.url.replace(/\/+$/, '')) {
        return true
      }
      return false
    }

    for (const ctrl of controlDevices) {
      const isPhone = isPhoneAsset(ctrl)
      const isLocal = Boolean(ctrl.is_local || ctrl.id === 'local' || (selfNodeId && ctrl.id === selfNodeId))
      const ctrlNorm = normStatusDeviceName(ctrl.name || ctrl.alias || '')
      const matchedNode = meshNodes.find(
        (n) =>
          !usedNodeIds.has(n.node_id) &&
          (n.node_id === ctrl.id ||
            (ctrlNorm && normStatusDeviceName(n.name || '') === ctrlNorm && (n.online || !onlineMeshNames.has(ctrlNorm)))),
      )
      if (matchedNode) usedNodeIds.add(matchedNode.node_id)

      const matchedSaved = savedHosts.find(
        (h) =>
          !usedSavedIds.has(h.id) &&
          (h.nodeId === ctrl.id ||
            h.daemonId === ctrl.id ||
            (matchedNode && (h.nodeId === matchedNode.node_id || h.daemonId === matchedNode.node_id)) ||
            (ctrlNorm && normStatusDeviceName(h.name || '') === ctrlNorm)),
      )
      if (matchedSaved) usedSavedIds.add(matchedSaved.id)

      const isAttached =
        (isLocal && activeSpace.isRemote) ||
        matchesActiveRemote(
          matchedNode?.node_id || ctrl.id,
          matchedSaved?.daemonId,
          matchedSaved?.id,
          matchedSaved?.activeUrl || matchedSaved?.endpoints[0]?.url,
        )

      items.push({
        key: `ctrl:${ctrl.id}`,
        name: (ctrl.name || ctrl.alias || ctrl.id).trim(),
        isLocal,
        isAttached,
        isPhone,
        online: Boolean(ctrl.online),
        platform: formatPlatformLabel(ctrl.host_platform || matchedNode?.os, isPhone),
        h264: Boolean(ctrl.h264_supported),
        meshIp: resolveMeshIp(matchedNode, ctrl.name || ctrl.alias || '', [matchedNode?.node_id, ctrl.id], isLocal),
        controlAsset: ctrl,
        meshNode: matchedNode,
        savedHost: matchedSaved,
      })
    }

    const shownOnlineNames = new Set(
      items.filter((it) => it.online).map((it) => normStatusDeviceName(it.name)),
    )
    for (const node of meshNodes) {
      if (usedNodeIds.has(node.node_id)) continue
      if (selfNodeId && node.node_id === selfNodeId) continue
      const norm = normStatusDeviceName(node.name || '')
      if (!node.online && norm && (shownOnlineNames.has(norm) || onlineMeshNames.has(norm))) continue
      usedNodeIds.add(node.node_id)
      const matchedSaved = savedHosts.find(
        (h) => !usedSavedIds.has(h.id) && (h.nodeId === node.node_id || h.daemonId === node.node_id),
      )
      if (matchedSaved) usedSavedIds.add(matchedSaved.id)
      const isPhone = /android|ios|iphone|pku|phone/i.test(`${node.name || ''} ${node.os || ''}`)
      items.push({
        key: `mesh:${node.node_id}`,
        name: (node.name || node.node_id.slice(0, 12)).trim(),
        isLocal: false,
        isAttached: matchesActiveRemote(
          node.node_id,
          matchedSaved?.daemonId,
          matchedSaved?.id,
          matchedSaved?.activeUrl || matchedSaved?.endpoints[0]?.url,
        ),
        isPhone,
        online: Boolean(node.online),
        platform: formatPlatformLabel(node.os, isPhone),
        h264: !isPhone,
        meshIp: resolveMeshIp(node, node.name || '', [node.node_id], false),
        meshNode: node,
        savedHost: matchedSaved,
      })
    }

    for (const host of savedHosts) {
      if (usedSavedIds.has(host.id)) continue
      const norm = normStatusDeviceName(host.name || '')
      if (norm && shownOnlineNames.has(norm)) continue
      usedSavedIds.add(host.id)
      const primaryUrl = host.activeUrl || host.endpoints[0]?.url || ''
      items.push({
        key: `saved:${host.id}`,
        name: host.name || primaryUrl || host.id,
        isLocal: false,
        isAttached: matchesActiveRemote(host.nodeId, host.daemonId, host.id, primaryUrl),
        isPhone: false,
        online: true,
        platform: '主机',
        h264: true,
        meshIp: resolveMeshIp(undefined, host.name || '', [host.nodeId, host.daemonId], false),
        savedHost: host,
      })
    }

    return items.sort((a, b) => {
      if (a.isAttached !== b.isAttached) return a.isAttached ? -1 : 1
      if (a.isLocal !== b.isLocal) return a.isLocal ? -1 : 1
      if (a.online !== b.online) return a.online ? -1 : 1
      if (Boolean(a.controlAsset) !== Boolean(b.controlAsset)) return a.controlAsset ? -1 : 1
      return a.name.localeCompare(b.name)
    })
  }, [activeSpace, controlDevices, meshNodes, meshQuery.data?.mesh_ip, meshQuery.data?.node_id, savedHosts])

  const onlineDeviceCount = useMemo(
    () => unifiedDevices.filter((d) => d.online).length,
    [unifiedDevices],
  )

  const handleOpenRemoteDevice = (asset: ControlScreenAsset) => {
    const phone = isPhoneAsset(asset)
    setDevicesOpen(false)
    openVirtualScreenPip({
      assetId: asset.id,
      name: asset.name || asset.alias,
      platform: asset.host_platform ?? undefined,
      source: asset.source,
      display: phone ? undefined : 'auto',
      displayId: phone ? 0 : undefined,
      isPhone: phone,
    })
  }

  const handlePingDevice = async (node: MeshNodeSummary) => {
    setPingingNodeId(node.node_id)
    try {
      const report = await pingMeshNode(node.node_id)
      const label =
        typeof report.path_kind === 'object' && report.path_kind && 'Direct' in report.path_kind
          ? '直连'
          : typeof report.path_kind === 'object' && report.path_kind && 'Relay' in report.path_kind
            ? '中继'
            : '组网'
      setPingMap((prev) => ({
        ...prev,
        [node.node_id]: { label, rttMs: Math.round(report.rtt_ms) },
      }))
    } catch (err) {
      setDevicesError(err instanceof Error ? err.message : `Ping ${node.name} 失败`)
    } finally {
      setPingingNodeId('')
    }
  }

  const handleSwitchBackToLocal = async () => {
    setSwitchingKey('__local__')
    setDevicesError('')
    try {
      await switchToLocalSpace()
      setActiveSpace(activeSpaceSummary())
      setDevicesOpen(false)
    } catch (err) {
      setDevicesError(err instanceof Error ? err.message : '切回本地主机失败')
    } finally {
      setSwitchingKey('')
    }
  }

  const handleSwitchDeviceHost = async (item: StatusBarDeviceItem) => {
    setSwitchingKey(item.key)
    setDevicesError('')
    try {
      if (item.meshNode) {
        await switchToMeshNode({
          nodeId: item.meshNode.node_id,
          name: item.meshNode.name || item.name,
        })
      } else if (item.savedHost) {
        await switchToSavedHost(item.savedHost)
      }
      setActiveSpace(activeSpaceSummary())
      setDevicesOpen(false)
    } catch (err) {
      setDevicesError(err instanceof Error ? err.message : `切换主机失败`)
    } finally {
      setSwitchingKey('')
    }
  }
  const quickNavItems = useMemo(
    () => buildSidebarNavItems(pluginsQuery.data?.plugins ?? [], appsQuery.data?.items ?? []),
    [appsQuery.data?.items, pluginsQuery.data?.plugins],
  )
  const runningEmbedKeys = useMemo(
    () => new Set(embedPool.instances.map((i) => i.entryKey)),
    [embedPool.instances],
  )

  const handleOpenQuickNavItem = (item: SidebarAppNavItem) => {
    setUiLauncherOpen(false)
    if (item.openMode === 'external') {
      void openExternalUrl(item.lanUrl || item.url).catch(() => {})
      return
    }
    void navigate({ to: '/app', search: toAppRouteSearch(item.source, item.sourceId) })
  }

  const urgentRightSlots = useMemo(
    () =>
      rightSlots.filter(
        (item) => item.tone === 'warn' || item.tone === 'danger' || item.pulse,
      ),
    [rightSlots],
  )
  const foldedRightSlots = useMemo(
    () =>
      rightSlots.filter(
        (item) => !(item.tone === 'warn' || item.tone === 'danger' || item.pulse),
      ),
    [rightSlots],
  )

  if (!visible) return null

  const showDockedPip = virtualScreen.pipOpen && virtualScreen.pipMinimized
  const pipTargetLabel =
    virtualScreen.displayId > 0
      ? `#${virtualScreen.displayId}`
      : virtualScreen.display && virtualScreen.display !== 'auto'
        ? virtualScreen.display === '@virtual' ||
          virtualScreen.display.toUpperCase() === 'ISO-X11' ||
          virtualScreen.display.toUpperCase() === 'ISO-WIN'
          ? '隔离屏'
          : virtualScreen.display.replace(/^\\\\\.\\/, '')
        : '主屏'

  return (
    <footer
      className="relative z-30 hidden w-full shrink-0 select-none items-center justify-between gap-2 bg-sidebar px-3 text-[11px] text-muted-foreground/85 md:flex"
      style={{ height: `${DESKTOP_STATUSBAR_HEIGHT_PX}px` }}
      role="contentinfo"
      aria-label="系统底栏"
    >
      {/* Left: Host space, Mesh / compute share, default model, active background runs, custom left slots */}
      <div className="flex min-w-0 items-center gap-1">
        <HostSpaceSwitcher variant="statusbar" />

        <span className="h-3 w-px shrink-0 bg-border/80" aria-hidden />

        <div ref={devicesRef} className="relative flex items-center">
          <button
            type="button"
            aria-expanded={devicesOpen}
            title={`${meshSummary.title}（点击拉起设备列表）`}
            onClick={() => setDevicesOpen((v) => !v)}
            className={`inline-flex h-5 max-w-[170px] items-center gap-1.5 rounded px-1.5 text-[11px] leading-none transition-colors ${toneClass(meshSummary.tone)} ${devicesOpen ? 'bg-sidebar-accent text-foreground' : ''}`}
          >
            <span
              className={`size-1.5 shrink-0 rounded-full ${
                meshSummary.online
                  ? 'bg-status-online'
                  : meshSummary.tone === 'warn'
                    ? 'animate-pulse bg-amber-400'
                    : 'bg-muted-foreground/40'
              }`}
              aria-hidden
            />
            <Network size={11} strokeWidth={1.7} className="shrink-0 opacity-80" />
            <span className="truncate">{meshSummary.label}</span>
          </button>

          {devicesOpen ? (
            <div
              data-native-overlay="menu"
              onContextMenu={(ev) => ev.preventDefault()}
              className="absolute bottom-full left-0 z-50 mb-1.5 w-[356px] overflow-hidden rounded-xl border border-border-accent/90 bg-popover text-popover-foreground shadow-[var(--shadow-popover)]"
              role="region"
              aria-label="设备与远程操控列表"
            >
              <div className="flex items-center justify-between border-b border-border px-3 py-2">
                <div className="flex min-w-0 items-center gap-1.5">
                  <Network size={12} className="shrink-0 text-muted-foreground" />
                  <span className="truncate text-xs font-medium text-foreground">
                    设备与远程操控（{onlineDeviceCount} 在线）
                  </span>
                </div>
                <div className="flex shrink-0 items-center gap-2">
                  <button
                    type="button"
                    disabled={devicesLoading}
                    title="刷新设备列表"
                    onClick={() => void refreshStatusBarDevices(true)}
                    className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground disabled:opacity-50"
                  >
                    <RefreshCw size={11} className={devicesLoading ? 'animate-spin' : ''} />
                    <span>刷新</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      setDevicesOpen(false)
                      void navigate({ to: '/settings', search: { tab: 'models' } })
                    }}
                    className="text-[11px] text-muted-foreground transition-colors hover:text-foreground"
                  >
                    算力分享
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      setDevicesOpen(false)
                      void navigate({ to: '/settings', search: { tab: 'devices' } })
                    }}
                    className="text-[11px] text-muted-foreground transition-colors hover:text-foreground"
                  >
                    设备管理
                  </button>
                </div>
              </div>

              {devicesError ? (
                <div className="border-b border-border bg-destructive/10 px-3 py-1.5 text-[11px] text-destructive">
                  {devicesError}
                </div>
              ) : null}

              {devicesLoading && unifiedDevices.length === 0 ? (
                <p className="px-3 py-4 text-center text-xs text-muted-foreground">正在加载设备列表…</p>
              ) : unifiedDevices.length === 0 ? (
                <div className="flex flex-col items-center gap-2 px-3 py-4 text-center">
                  <p className="text-xs text-muted-foreground">暂无在线组网或可远控设备</p>
                  <button
                    type="button"
                    onClick={() => {
                      setDevicesOpen(false)
                      void navigate({ to: '/settings', search: { tab: 'devices' } })
                    }}
                    className="rounded border border-border px-2.5 py-1 text-[11px] text-foreground transition-colors hover:bg-accent"
                  >
                    前往配对与组网设置
                  </button>
                </div>
              ) : (
                <ul className="max-h-72 divide-y divide-border overflow-y-auto">
                  {unifiedDevices.map((item) => {
                    const ping = item.meshNode ? pingMap[item.meshNode.node_id] : undefined
                    const canRemote = Boolean(item.controlAsset && item.controlAsset.online)
                    const canSwitch = !item.isLocal && Boolean((item.meshNode && item.meshNode.online) || item.savedHost)
                    const canPing = Boolean(item.meshNode && item.meshNode.online && !item.isLocal)
                    const metaParts = [
                      item.platform,
                      item.h264 && item.controlAsset ? 'H.264' : item.isPhone ? '手机远控' : '',
                      item.meshNode ? 'Mesh' : '',
                      ping ? `${ping.label} ${ping.rttMs}ms` : '',
                    ].filter(Boolean)

                    return (
                      <li
                        key={item.key}
                        className="flex items-center justify-between gap-2 px-3 py-2 transition-colors hover:bg-accent/40"
                      >
                        <div className="flex min-w-0 flex-1 items-center gap-2">
                          <span
                            className={`size-1.5 shrink-0 rounded-full ${
                              item.online ? 'bg-status-online' : 'bg-muted-foreground/40'
                            }`}
                            aria-hidden
                          />
                          {item.isPhone ? (
                            <Smartphone size={13} className="shrink-0 text-muted-foreground" />
                          ) : item.isLocal ? (
                            <Server size={13} className="shrink-0 text-brand" />
                          ) : (
                            <Laptop size={13} className="shrink-0 text-muted-foreground" />
                          )}
                          <div className="min-w-0 flex-1">
                            <div className="flex items-center gap-1.5">
                              <span className="truncate text-xs font-medium text-foreground">
                                {item.name}
                              </span>
                              {item.isAttached ? (
                                <span className="shrink-0 rounded bg-emerald-500/15 px-1.5 py-0.5 text-[10px] font-medium leading-none text-emerald-500">
                                  已接入
                                </span>
                              ) : item.isLocal ? (
                                <span className="shrink-0 rounded bg-brand/15 px-1 py-0.5 text-[10px] font-medium leading-none text-brand">
                                  本机
                                </span>
                              ) : !item.online ? (
                                <span className="shrink-0 rounded bg-muted px-1 py-0.5 text-[10px] leading-none text-muted-foreground">
                                  离线
                                </span>
                              ) : null}
                            </div>
                            {metaParts.length > 0 || item.meshIp ? (
                              <p className="text-[10.5px] leading-[1.4] text-muted-foreground">
                                {metaParts.length > 0 ? <span>{metaParts.join(' · ')}</span> : null}
                                {item.meshIp ? (
                                  <span
                                    className="ml-1 inline-block rounded bg-muted/80 px-1 font-mono text-[10px] text-foreground/80"
                                    title="Hub 分配的组网虚拟 IP（10.123.45.0/24）"
                                  >
                                    {item.meshIp}
                                  </span>
                                ) : null}
                              </p>
                            ) : null}
                          </div>
                        </div>

                        <div className="flex shrink-0 items-center gap-1">
                          {canPing && item.meshNode ? (
                            <button
                              type="button"
                              title="Ping 测速"
                              disabled={pingingNodeId === item.meshNode.node_id}
                              onClick={() => void handlePingDevice(item.meshNode!)}
                              className="inline-flex h-6 items-center rounded border border-border/80 px-1.5 text-[10.5px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground disabled:opacity-50"
                            >
                              <Activity
                                size={11}
                                className={pingingNodeId === item.meshNode.node_id ? 'animate-pulse' : ''}
                              />
                            </button>
                          ) : null}
                          {canRemote && item.controlAsset ? (
                            <button
                              type="button"
                              onClick={() => handleOpenRemoteDevice(item.controlAsset!)}
                              className={
                                item.isLocal && !activeSpace.isRemote
                                  ? 'inline-flex h-6 items-center gap-1 rounded border border-border px-2 text-[11px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground'
                                  : 'inline-flex h-6 items-center gap-1 rounded bg-foreground px-2 text-[11px] font-medium text-background transition-opacity hover:opacity-90'
                              }
                            >
                              <MonitorPlay size={11} />
                              <span>远控</span>
                            </button>
                          ) : null}
                          {item.isAttached && activeSpace.isRemote ? (
                            <button
                              type="button"
                              disabled={switchingKey !== ''}
                              onClick={() => void handleSwitchBackToLocal()}
                              className="inline-flex h-6 items-center rounded border border-border px-2 text-[11px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground disabled:opacity-50"
                            >
                              {switchingKey === '__local__' ? '切换中…' : '切回本地'}
                            </button>
                          ) : canSwitch ? (
                            <button
                              type="button"
                              disabled={switchingKey === item.key}
                              onClick={() => void handleSwitchDeviceHost(item)}
                              className="inline-flex h-6 items-center rounded border border-border px-2 text-[11px] text-foreground transition-colors hover:bg-accent disabled:opacity-50"
                            >
                              {switchingKey === item.key ? '接入中…' : '接入'}
                            </button>
                          ) : null}
                        </div>
                      </li>
                    )
                  })}
                </ul>
              )}
            </div>
          ) : null}
        </div>

        {runtimeSummary.defaultModel &&
        pageCtx.pathname !== '/' &&
        pageCtx.pathname !== '' ? (
          <>
            <span className="hidden h-3 w-px shrink-0 bg-border/80 lg:inline-block" aria-hidden />
            <button
              type="button"
              title={`默认模型：${runtimeSummary.defaultModel}（点击管理模型、渠道与算力分享）`}
              onClick={() => {
                void navigate({ to: '/settings', search: { tab: 'models' } })
              }}
              className="hidden h-5 max-w-[160px] items-center gap-1 rounded px-1.5 text-[11px] leading-none text-muted-foreground transition-colors hover:bg-sidebar-accent hover:text-foreground lg:inline-flex"
            >
              <Cpu size={11} strokeWidth={1.7} className="shrink-0 opacity-75" />
              <span className="truncate font-mono text-[10.5px]">{runtimeSummary.defaultModel}</span>
            </button>
          </>
        ) : null}

        {runtimeSummary.label ? (
          <>
            <span className="h-3 w-px shrink-0 bg-border/80" aria-hidden />
            <div ref={runsRef} className="relative flex items-center">
              <button
                type="button"
                aria-expanded={runsOpen}
                title="查看跨窗口活跃智能体与后台任务"
                onClick={() => setRunsOpen((v) => !v)}
                className={`inline-flex h-5 items-center gap-1.5 rounded px-1.5 text-[11px] font-medium leading-none transition-colors ${toneClass(runtimeSummary.tone)}`}
              >
                <span
                  className={`size-1.5 shrink-0 animate-pulse rounded-full ${dotClass(runtimeSummary.tone)}`}
                  aria-hidden
                />
                <Activity size={11} strokeWidth={1.7} className="shrink-0" />
                <span className="tabular-nums">{runtimeSummary.label}</span>
              </button>

              {runsOpen ? (
                <div
                  data-native-overlay="menu"
                  onContextMenu={(ev) => ev.preventDefault()}
                  className="absolute bottom-full left-0 z-50 mb-1.5 w-80 overflow-hidden rounded-xl border border-border-accent/90 bg-popover text-popover-foreground shadow-[var(--shadow-popover)]"
                  role="region"
                  aria-label="跨窗口运行中的任务"
                >
                  <div className="flex items-center justify-between border-b border-border px-3 py-2">
                    <span className="text-xs font-medium text-foreground">
                      运行中任务（{runtimeSummary.activeCount}）
                    </span>
                  </div>
                  {runtimeSummary.activeRuns.length === 0 ? (
                    <p className="px-3 py-3 text-xs text-muted-foreground">
                      {runtimeSummary.draining
                        ? '系统正在排空等待升级/重启。'
                        : '当前为后台系统任务运行中。'}
                    </p>
                  ) : (
                    <ul className="max-h-64 divide-y divide-border overflow-y-auto">
                      {runtimeSummary.activeRuns.map((run) => (
                        <li key={run.id}>
                          <button
                            type="button"
                            onClick={() => {
                              setRunsOpen(false)
                              if (run.agentId) {
                                void navigate({
                                  to: '/',
                                  search: {
                                    agent: run.agentId,
                                    window:
                                      run.sessionId && run.sessionId !== 'main'
                                        ? run.sessionId
                                        : '',
                                  },
                                })
                              }
                            }}
                            className="flex w-full flex-col gap-0.5 px-3 py-2 text-left transition-colors hover:bg-accent/60"
                          >
                            <div className="flex items-center justify-between gap-2">
                              <span className="truncate text-xs font-medium text-foreground">
                                {run.agentName}
                              </span>
                              {run.model ? (
                                <span className="shrink-0 truncate font-mono text-[10px] text-muted-foreground">
                                  {run.model}
                                </span>
                              ) : null}
                            </div>
                            <p className="truncate text-[11px] text-muted-foreground">
                              {run.lastTool ? `工具：${run.lastTool} · ${run.title}` : run.title}
                            </p>
                          </button>
                        </li>
                      ))}
                    </ul>
                  )}
                </div>
              ) : null}
            </div>
          </>
        ) : null}

        {leftSlots.map((item) => (
          <ContributionButton key={item.id} item={item} />
        ))}
      </div>

      {/* Right: Urgent slots, pending credentials/decisions, docked virtual screen PiP, update badge, quick UI launcher, command menu */}
      <div className="flex shrink-0 items-center gap-1.5">
        {urgentRightSlots.map((item) => (
          <ContributionButton key={item.id} item={item} />
        ))}

        {pendingCredCount > 0 ? (
          <button
            type="button"
            title={`有 ${pendingCredCount} 项待填写凭证请求，点击打开`}
            onClick={() => openCredentialPromptModal()}
            className="inline-flex h-5 items-center gap-1.5 rounded bg-sky-500/15 px-1.5 text-[11px] font-medium leading-none text-sky-600 transition-colors hover:bg-sky-500/25 dark:text-sky-400"
          >
            <span className="size-1.5 animate-pulse rounded-full bg-sky-400" aria-hidden />
            <KeyRound size={11} strokeWidth={1.7} />
            <span className="tabular-nums">待填凭证 {pendingCredCount}</span>
          </button>
        ) : null}

        {decisionCount > 0 ? (
          <button
            type="button"
            title={`有 ${decisionCount} 项跨窗口待审批或待决策，点击处理`}
            onClick={() => openDecisionModal()}
            className="inline-flex h-5 items-center gap-1.5 rounded bg-amber-500/15 px-1.5 text-[11px] font-medium leading-none text-amber-600 transition-colors hover:bg-amber-500/25 dark:text-amber-400"
          >
            <span className="size-1.5 animate-pulse rounded-full bg-amber-400" aria-hidden />
            <ShieldAlert size={11} strokeWidth={1.7} />
            <span className="tabular-nums">待决策 {decisionCount}</span>
          </button>
        ) : null}

        <button
          type="button"
          title={
            evolutionAttentionCount > 0
              ? `打开${hubName} · 自动优化（${evolutionAttentionCount} 条建议待确认）`
              : `打开${hubName} · 自动优化（已生效 ${evolutionActiveGenesCount} 条规则）`
          }
          onClick={() => openHubConsole('evolution')}
          className={`inline-flex h-5 items-center gap-1 rounded px-1.5 text-[11px] leading-none transition-colors ${
            evolutionAttentionCount > 0
              ? 'bg-brand/14 font-medium text-brand hover:bg-brand/22 dark:text-brand-bright'
              : 'text-muted-foreground hover:bg-sidebar-accent hover:text-foreground'
          }`}
        >
          <BrainCircuit size={11} strokeWidth={1.7} className="shrink-0" />
          <span className="shrink-0">自动优化</span>
          {evolutionAttentionCount > 0 ? (
            <span className="rounded bg-brand/20 px-1 py-0.5 font-mono text-[9.5px] tabular-nums text-brand dark:text-brand-bright">
              {evolutionAttentionCount}
            </span>
          ) : null}
        </button>

        {showDockedPip ? (
          <div
            className="inline-flex h-5 items-center gap-1 rounded border border-border/80 bg-background/80 pl-1.5 pr-0.5 text-[11px] leading-none text-foreground"
            aria-label="底栏停靠的隔离屏"
          >
            <span className="size-1.5 shrink-0 rounded-full bg-emerald-500" aria-hidden />
            {virtualScreen.displayId > 0 ? (
              <Smartphone size={11} className="shrink-0 text-muted-foreground" />
            ) : (
              <Laptop size={11} className="shrink-0 text-muted-foreground" />
            )}
            <span className="max-w-[90px] truncate">隔离屏</span>
            <span className="rounded bg-muted px-1 py-0.5 font-mono text-[9.5px] text-muted-foreground">
              {pipTargetLabel}
            </span>
            <button
              type="button"
              title="展开隔离屏小窗"
              onClick={() => setVirtualScreenPipMinimized(false)}
              className="inline-flex size-4 items-center justify-center rounded text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              <Maximize2 size={10} />
            </button>
            <button
              type="button"
              title="收回至右侧工作台"
              onClick={() => dockVirtualScreenToWorkbench()}
              className="inline-flex size-4 items-center justify-center rounded text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              <PanelRight size={10} />
            </button>
            <button
              type="button"
              title="关闭隔离屏小窗"
              onClick={() => closeVirtualScreenPip()}
              className="inline-flex size-4 items-center justify-center rounded text-muted-foreground hover:bg-destructive/15 hover:text-destructive"
            >
              <X size={10} />
            </button>
          </div>
        ) : null}

        {availableUpdate ? (
          <button
            type="button"
            title={`发现新版本 v${availableUpdate.latest_version}，点击查看更新`}
            onClick={() => triggerUpdateCheckDialog()}
            className="inline-flex h-5 items-center gap-1 rounded bg-brand/15 px-1.5 text-[11px] font-medium leading-none text-brand transition-colors hover:bg-brand/25"
          >
            <ArrowUpCircle size={11} strokeWidth={1.8} />
            <span>v{availableUpdate.latest_version}</span>
          </button>
        ) : null}

        {/* Quick UI Panel Launcher */}
        <div ref={launcherRef} className="relative flex items-center">
          <button
            type="button"
            aria-expanded={uiLauncherOpen}
            title={`快捷视图与已固定应用（当前：${pageCtx.title}）`}
            onClick={() => toggleUiLauncher()}
            className={`inline-flex h-5 items-center gap-1 rounded px-1.5 text-[11px] leading-none transition-colors ${
              uiLauncherOpen
                ? 'bg-sidebar-accent font-medium text-foreground'
                : 'text-muted-foreground hover:bg-sidebar-accent hover:text-foreground'
            }`}
          >
            <LayoutGrid size={11} strokeWidth={1.7} className="shrink-0" />
            <span>快捷视图</span>
            {quickNavItems.length > 0 ? (
              <span className="rounded bg-muted/80 px-1 py-0.5 font-mono text-[9.5px] tabular-nums text-foreground">
                {quickNavItems.length}
              </span>
            ) : null}
          </button>

          {uiLauncherOpen ? (
            <div
              role="region"
              aria-label="快速唤起 UI 面板"
              data-native-overlay="menu"
              onContextMenu={(ev) => ev.preventDefault()}
              className="absolute bottom-full right-0 z-50 mb-1.5 w-80 overflow-hidden rounded-xl border border-border-accent/90 bg-popover text-popover-foreground shadow-[var(--shadow-popover)]"
            >
              {/* Live Current Page Banner */}
              <div className="flex items-center justify-between gap-2 border-b border-border bg-muted/30 px-3 py-2">
                <div className="flex min-w-0 items-center gap-1.5">
                  <MapPin size={12} className="shrink-0 text-brand dark:text-brand-bright" />
                  <div className="min-w-0">
                    <p className="truncate text-[11.5px] font-medium text-foreground">
                      {pageCtx.title}
                    </p>
                    <p className="truncate font-mono text-[10px] text-muted-foreground">
                      {pageCtx.embedded?.url || pageCtx.pathname}
                    </p>
                  </div>
                </div>
                <button
                  type="button"
                  onClick={() => {
                    setUiLauncherOpen(false)
                    setGlobalCopilotDrawerOpen(true)
                  }}
                  className="inline-flex h-6 shrink-0 items-center gap-1 rounded-md bg-brand/14 px-2 text-[10.5px] font-medium text-brand transition-colors hover:bg-brand/22 dark:bg-brand/20 dark:text-brand-bright"
                >
                  <Sparkles size={10.5} />
                  <span>问 AI</span>
                </button>
              </div>

              {/* Embedded / Workbench Apps */}
              <div className="border-b border-border/80 px-3 py-2">
                <div className="mb-1.5 flex items-center justify-between">
                  <span className="text-[10.5px] font-medium text-muted-foreground">
                    已固定工作台应用
                  </span>
                  <button
                    type="button"
                    onClick={() => {
                      setUiLauncherOpen(false)
                      void navigate({ to: '/apps', search: { view: 'store' } })
                    }}
                    className="inline-flex items-center gap-0.5 rounded px-1.5 py-0.5 text-[10.5px] text-muted-foreground hover:bg-accent hover:text-foreground"
                  >
                    <Plus size={10.5} />
                    <span>应用商店</span>
                  </button>
                </div>
                {quickNavItems.length === 0 ? (
                  <p className="py-1 text-[11px] text-muted-foreground">
                    暂无已固定应用，点击右上角「应用商店」安装或前往应用中心固定。
                  </p>
                ) : (
                  <div className="max-h-56 space-y-1 overflow-y-auto">
                    {quickNavItems.map((item) => {
                      const isActive =
                        isAppRoutePath(pageCtx.pathname) &&
                        entryKeyFromAppRouteSearch(pageCtx.search) === item.entryKey
                      const isRunning = runningEmbedKeys.has(item.entryKey)
                      return (
                        <button
                          key={item.entryKey}
                          type="button"
                          onClick={() => handleOpenQuickNavItem(item)}
                          className={`flex w-full items-center justify-between gap-2 rounded-md px-2 py-1.5 text-left transition-colors ${
                            isActive
                              ? 'bg-accent text-foreground'
                              : 'hover:bg-accent/60 text-foreground'
                          }`}
                        >
                          <div className="flex min-w-0 items-center gap-2">
                            <AppTileIcon
                              size="sm"
                              item={{
                                title: item.title,
                                kind: 'web',
                                target: item.url,
                                lan_url: item.lanUrl,
                                icon_kind: item.iconKind,
                                icon_value: item.iconValue,
                                accent_color: item.accentColor,
                              }}
                            />
                            <div className="min-w-0">
                              <p className="truncate text-xs font-medium">{item.title}</p>
                              <p className="truncate font-mono text-[10px] text-muted-foreground">
                                {item.lanUrl || item.url}
                              </p>
                            </div>
                          </div>
                          <div className="flex shrink-0 items-center gap-1">
                            {isActive ? (
                              <span className="rounded-md bg-brand/15 px-1.5 py-0.5 text-[10px] font-medium text-brand dark:text-brand-bright">
                                当前
                              </span>
                            ) : isRunning ? (
                              <span
                                className="size-1.5 rounded-full bg-status-online"
                                title="后台保活运行中"
                              />
                            ) : null}
                          </div>
                        </button>
                      )
                    })}
                  </div>
                )}
              </div>

              {foldedRightSlots.length > 0 && (
                <div className="border-b border-border/80 px-3 py-2">
                  <p className="mb-1.5 text-[10.5px] font-medium text-muted-foreground">
                    扩展状态项
                  </p>
                  <div className="flex flex-wrap gap-1.5">
                    {foldedRightSlots.map((slot) => (
                      <ContributionButton key={slot.id} item={slot} />
                    ))}
                  </div>
                </div>
              )}

              {/* Built-in Workbench Panels */}
              <div className="px-3 py-2">
                <p className="mb-1.5 text-[10.5px] font-medium text-muted-foreground">
                  工作台常用视图
                </p>
                <div className="grid grid-cols-3 gap-1.5">
                  {[
                    { label: '对话协作', to: '/' as const, icon: MessageSquare, active: pageCtx.pathname === '/' || pageCtx.routeKind === 'home' || pageCtx.routeKind === 'chat' },
                    { label: '远程控制', to: '/remote-control' as const, icon: MonitorPlay, active: pageCtx.pathname.startsWith('/remote-control') },
                    { label: '资料库', to: '/library' as const, icon: BookOpen, active: pageCtx.routeKind === 'library' },
                    { label: '文件', to: '/files' as const, icon: Folder, active: pageCtx.routeKind === 'files' },
                    { label: '应用中心', to: '/apps' as const, icon: LayoutGrid, active: pageCtx.routeKind === 'apps' },
                    { label: '能力中心', to: '/plugins' as const, icon: Puzzle, active: pageCtx.routeKind === 'plugins' },
                  ].map((entry) => {
                    const Icon = entry.icon
                    return (
                      <button
                        key={entry.to}
                        type="button"
                        onClick={() => {
                          setUiLauncherOpen(false)
                          if (entry.to === '/') {
                            void navigate({ to: '/', search: { agent: '', window: '' } })
                          } else {
                            void navigate({ to: entry.to })
                          }
                        }}
                        className={`flex items-center gap-1.5 rounded-lg border px-2 py-1.5 text-[11px] transition-colors ${
                          entry.active
                            ? 'border-brand/35 bg-brand/12 font-medium text-brand dark:border-brand-bright/30 dark:text-brand-bright'
                            : 'border-border/70 bg-background/60 text-muted-foreground hover:bg-accent hover:text-foreground'
                        }`}
                      >
                        <Icon size={11.5} className="shrink-0" />
                        <span className="truncate">{entry.label}</span>
                      </button>
                    )
                  })}
                </div>
              </div>
            </div>
          ) : null}
        </div>

        {/* Global AI Copilot Drawer Trigger: shown on non-chat workbench screens (or when already open) */}
        {(copilotOpen || (pageCtx.pathname !== '/' && pageCtx.pathname !== '')) && (
        <button
          type="button"
          aria-pressed={copilotOpen}
          title={`唤起 AI 副驾驶 · 当前页面：${pageCtx.title} (${isMac ? '⌘J' : 'Ctrl+J'})`}
          onClick={() => toggleGlobalCopilotDrawer()}
          className={`inline-flex h-5 items-center gap-1 rounded-md px-1.5 text-[11px] leading-none transition-colors ${
            copilotOpen || pageCtx.embedded?.activeLease
              ? 'bg-brand/15 font-medium text-brand hover:bg-brand/22 dark:text-brand-bright'
              : 'text-muted-foreground hover:bg-sidebar-accent hover:text-foreground'
          }`}
        >
          {pageCtx.embedded?.activeLease ? (
            <span className="size-1.5 shrink-0 animate-pulse rounded-full bg-brand dark:bg-brand-bright" aria-hidden />
          ) : (
            <Sparkles size={11} strokeWidth={1.8} className="shrink-0" />
          )}
          <span className="shrink-0">副驾驶</span>
          <span className="hidden shrink-0 font-mono text-[9.5px] opacity-60 lg:inline">
            {isMac ? '⌘J' : '^J'}
          </span>
        </button>
        )}

        <button
          type="button"
          title={`打开命令面板 (${isMac ? '⌘K' : 'Ctrl+K'})`}
          onClick={() => openCommandMenu()}
          className="inline-flex h-5 items-center gap-1 rounded px-1.5 text-[11px] leading-none text-muted-foreground transition-colors hover:bg-sidebar-accent hover:text-foreground"
        >
          <Command size={11} strokeWidth={1.7} />
          <span className="font-mono text-[10px]">{isMac ? '⌘K' : 'Ctrl+K'}</span>
        </button>
      </div>
    </footer>
  )
}
