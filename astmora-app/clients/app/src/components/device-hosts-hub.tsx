import {
  Activity,
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  Laptop,
  Link2,
  Loader2,
  Plus,
  QrCode,
  RefreshCw,
  Server,
  Shield,
  Smartphone,
  Trash2,
  Wifi,
  X,
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'

import {
  activeSpaceSummary,
  connectMeshAnonymous,
  createMeshPairInvite,
  DEFAULT_MESH_HUB_URL,
  exchangePairingUri,
  fetchDaemonInfo,
  fetchDesktopConnectionState,
  fetchMeshStatus,
  HOSTS_UPDATED_EVENT,
  isWebBrowserContext,
  isTauriDesktop,
  listMeshGrants,
  listMeshNodes,
  listPairedDevices,
  listSavedHosts,
  localRuntimeBaseUrl,
  notifySpaceSwitched,
  pingMeshNode,
  probeBestEndpoint,
  redeemMeshPairInvite,
  removeSavedHost,
  revokeMeshGrant,
  revokePairedDevice,
  saveHostProfile,
  SPACE_SWITCHED_EVENT,
  switchDesktopConnectionMode,
  switchToLocalSpace,
  switchToMeshNode,
  switchToSavedHost,
  updateDaemonAuth,
  type ActiveSpaceSummary,
  type DaemonInfoView,
  type DesktopConnectionState,
  type MeshGrantView,
  type MeshNodeSummary,
  type MeshPairInviteView,
  type MeshStatusView,
  type PairedDeviceView,
  type SavedHostProfile,
} from '@/server-base'

type UnifiedRemoteDevice = {
  key: string
  name: string
  kind: 'mesh' | 'direct'
  online?: boolean
  os?: string
  nodeId?: string
  daemonId?: string
  url?: string
  latencyMs?: number
  pathLabel?: string
  meshNode?: MeshNodeSummary
  savedHost?: SavedHostProfile
}

function classifyAddInput(raw: string): 'empty' | 'mesh-uri' | 'pair-uri' | 'url' | 'mesh-code' {
  const value = raw.trim()
  if (!value) return 'empty'
  const lower = value.toLowerCase()
  if (lower.startsWith('astmora://mesh-pair?')) return 'mesh-uri'
  if (lower.startsWith('astmora://pair?')) return 'pair-uri'
  if (lower.startsWith('http://') || lower.startsWith('https://')) return 'url'
  // Bare host:port or IP:port
  if (/^(\d{1,3}\.){3}\d{1,3}(:\d+)?(\/.*)?$/.test(value) || /^[a-z0-9.-]+:\d+(\/.*)?$/i.test(value)) {
    return 'url'
  }
  return 'mesh-code'
}

function normalizeManualUrl(raw: string): string {
  const trimmed = raw.trim().replace(/\/+$/, '')
  if (/^https?:\/\//i.test(trimmed)) return trimmed
  return `http://${trimmed}`
}

function looksLikePhone(name?: string, os?: string): boolean {
  const text = `${name ?? ''} ${os ?? ''}`.toLowerCase()
  return text.includes('android') || text.includes('ios') || text.includes('iphone') || text.includes('pku') || text.includes('phone')
}

export function DeviceHostsHub() {
  const desktop = isTauriDesktop()
  // 纯浏览器 / 受限 Tauri 上下文：服务端对 /api/pair/devices 与 /api/mesh/*（除 status）
  // 一律 403（web_access.rs 有意设计），控制类列表请求全部短路，保持控制台零噪音。
  const browserContext = isWebBrowserContext()
  const [space, setSpace] = useState<ActiveSpaceSummary>(() => activeSpaceSummary())
  const [desktopState, setDesktopState] = useState<DesktopConnectionState | null>(null)
  const [localInfo, setLocalInfo] = useState<DaemonInfoView | null>(null)
  const [meshStatus, setMeshStatus] = useState<MeshStatusView | null>(null)
  const [meshNodes, setMeshNodes] = useState<MeshNodeSummary[]>([])
  const [meshGrants, setMeshGrants] = useState<MeshGrantView[]>([])
  const [savedHosts, setSavedHosts] = useState<SavedHostProfile[]>(() => listSavedHosts())
  const [pairedDevices, setPairedDevices] = useState<PairedDeviceView[]>([])

  const [loading, setLoading] = useState(false)
  const [expandedKey, setExpandedKey] = useState<string | null>(null)
  const [addOpen, setAddOpen] = useState(false)
  const [addInput, setAddInput] = useState('')
  const [addAlias, setAddAlias] = useState('')
  const [adding, setAdding] = useState(false)

  const [invite, setInvite] = useState<MeshPairInviteView | null>(null)
  const [inviteBusy, setInviteBusy] = useState(false)
  const [showLocalAdvanced, setShowLocalAdvanced] = useState(false)
  const [togglingAuth, setTogglingAuth] = useState(false)

  const [switchingKey, setSwitchingKey] = useState<string | null>(null)
  const [probingKey, setProbingKey] = useState<string | null>(null)
  const [pingMap, setPingMap] = useState<Record<string, { label: string; rttMs: number }>>({})
  const [copiedKey, setCopiedKey] = useState('')
  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')

  const autoMeshTriedRef = useRef(false)

  const copyText = (key: string, text: string) => {
    if (!text) return
    void navigator.clipboard?.writeText(text).then(() => {
      setCopiedKey(key)
      window.setTimeout(() => {
        setCopiedKey((prev) => (prev === key ? '' : prev))
      }, 1600)
    })
  }

  const refreshAll = useCallback(async (allowAutoConnect = false) => {
    setLoading(true)
    try {
      setSpace(activeSpaceSummary())
      setSavedHosts(listSavedHosts())

      const localBase = localRuntimeBaseUrl()
      const [infoRes, meshRes, connRes, pairedRes] = await Promise.all([
        fetchDaemonInfo(localBase || undefined).catch(() => null),
        fetchMeshStatus().catch(() => null),
        desktop ? fetchDesktopConnectionState().catch(() => null) : Promise.resolve(null),
        browserContext
          ? Promise.resolve(null)
          : listPairedDevices().catch(() => null),
      ])

      if (infoRes) setLocalInfo(infoRes)
      if (connRes) setDesktopState(connRes)
      if (pairedRes) setPairedDevices(pairedRes.devices ?? [])

      let activeMesh = meshRes
      // Auto-connect Mesh Hub only when a Hub URL is already configured on server or client.
      const configuredHubUrl = (activeMesh?.hub_url || DEFAULT_MESH_HUB_URL).trim()
      if (
        allowAutoConnect &&
        !autoMeshTriedRef.current &&
        activeMesh &&
        activeMesh.status !== 'ready' &&
        configuredHubUrl
      ) {
        autoMeshTriedRef.current = true
        try {
          activeMesh = await connectMeshAnonymous({ hub_url: configuredHubUrl })
        } catch {
          // Keep current status; user can retry with one click.
        }
      }

      if (activeMesh) {
        setMeshStatus(activeMesh)
        if (browserContext) {
          setMeshNodes([])
          setMeshGrants([])
        } else if (activeMesh.status === 'ready') {
          const [nodes, grants] = await Promise.all([
            listMeshNodes().catch(() => []),
            listMeshGrants().catch(() => []),
          ])
          setMeshNodes(nodes)
          setMeshGrants(grants)
        } else {
          setMeshNodes([])
          setMeshGrants([])
        }
      }
    } finally {
      setLoading(false)
    }
  }, [browserContext, desktop])

  useEffect(() => {
    void refreshAll(true)
    const onSync = () => {
      setSpace(activeSpaceSummary())
      setSavedHosts(listSavedHosts())
      void refreshAll(false)
    }
    window.addEventListener(SPACE_SWITCHED_EVENT, onSync)
    window.addEventListener(HOSTS_UPDATED_EVENT, onSync)
    return () => {
      window.removeEventListener(SPACE_SWITCHED_EVENT, onSync)
      window.removeEventListener(HOSTS_UPDATED_EVENT, onSync)
    }
  }, [refreshAll])

  // Merge Mesh peers + saved direct hosts into a single deduplicated remote device list
  const remoteDevices = useMemo<UnifiedRemoteDevice[]>(() => {
    const selfNodeId = meshStatus?.node_id || ''
    const selfDaemonId = localInfo?.daemon_id || ''
    const list: UnifiedRemoteDevice[] = []
    const consumedSavedIds = new Set<string>()

    for (const node of meshNodes) {
      if (selfNodeId && node.node_id === selfNodeId) continue
      const matchedSaved = savedHosts.find(
        (h) =>
          (h.nodeId && h.nodeId === node.node_id) ||
          (h.daemonId && h.daemonId === node.node_id),
      )
      if (matchedSaved) consumedSavedIds.add(matchedSaved.id)
      const ping = pingMap[node.node_id]
      list.push({
        key: `mesh:${node.node_id}`,
        name: matchedSaved?.name || node.name || `节点 ${node.node_id.slice(0, 8)}`,
        kind: 'mesh',
        online: node.online,
        os: [node.os, node.arch].filter(Boolean).join('/'),
        nodeId: node.node_id,
        daemonId: matchedSaved?.daemonId || node.node_id,
        url: matchedSaved?.activeUrl || undefined,
        latencyMs: ping?.rttMs ?? matchedSaved?.lastLatencyMs,
        pathLabel: ping?.label ?? (node.online ? 'Mesh 组网' : '离线'),
        meshNode: node,
        savedHost: matchedSaved,
      })
    }

    for (const host of savedHosts) {
      if (consumedSavedIds.has(host.id)) continue
      if (selfDaemonId && host.daemonId === selfDaemonId) continue
      if (selfNodeId && host.nodeId === selfNodeId) continue
      const ping = pingMap[host.id]
      list.push({
        key: `host:${host.id}`,
        name: host.name || host.activeUrl || host.daemonId,
        kind: host.transport === 'mesh' ? 'mesh' : 'direct',
        online: host.transport === 'mesh' ? false : undefined,
        nodeId: host.nodeId,
        daemonId: host.daemonId,
        url: host.activeUrl || host.endpoints[0]?.url,
        latencyMs: ping?.rttMs ?? host.lastLatencyMs,
        pathLabel:
          ping?.label ??
          (host.transport === 'mesh'
            ? 'Mesh 组网'
            : host.lastLatencyMs
              ? `直连 ${host.lastLatencyMs}ms`
              : '直连主机'),
        savedHost: host,
      })
    }

    return list
  }, [meshNodes, savedHosts, meshStatus?.node_id, localInfo?.daemon_id, pingMap])

  const isRemoteActive = (dev: UnifiedRemoteDevice): boolean => {
    if (!space.isRemote) return false
    const activeHostId = space.host?.id || space.daemonId
    const activeNodeId = space.host?.nodeId
    if (dev.nodeId && (activeNodeId === dev.nodeId || activeHostId === dev.nodeId)) return true
    if (dev.daemonId && (space.daemonId === dev.daemonId || activeHostId === dev.daemonId)) return true
    if (dev.savedHost && activeHostId === dev.savedHost.id) return true
    if (dev.url && space.url && dev.url.replace(/\/+$/, '') === space.url.replace(/\/+$/, '')) {
      return true
    }
    return false
  }

  const ensureMeshReady = async (): Promise<MeshStatusView> => {
    if (meshStatus?.status === 'ready') return meshStatus
    const hubUrl = (meshStatus?.hub_url || DEFAULT_MESH_HUB_URL).trim()
    const connected = await connectMeshAnonymous({ hub_url: hubUrl || undefined })
    setMeshStatus(connected)
    return connected
  }

  const handleGenerateLocalQr = async () => {
    setExpandedKey('local')
    setInviteBusy(true)
    setError('')
    setNotice('')
    try {
      await ensureMeshReady()
      const created = await createMeshPairInvite(['workbench', 'xfer'], 600, 'same_owner')
      setInvite(created)
      setNotice('已生成本机接入二维码与配对码（10 分钟内有效）')
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setInviteBusy(false)
    }
  }

  const handleSwitchToLocal = async () => {
    setSwitchingKey('local')
    setError('')
    setNotice('')
    try {
      await switchToLocalSpace()
      setSpace(activeSpaceSummary())
      setNotice('已切换为本地设备接入')
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setSwitchingKey(null)
    }
  }

  const handleSwitchToRemote = async (dev: UnifiedRemoteDevice) => {
    setSwitchingKey(dev.key)
    setError('')
    setNotice('')
    try {
      if (dev.kind === 'mesh' && dev.nodeId) {
        await ensureMeshReady()
        await switchToMeshNode({
          nodeId: dev.nodeId,
          name: dev.name,
          hubUrl: meshStatus?.hub_url || DEFAULT_MESH_HUB_URL,
          daemonId: dev.daemonId,
          lastLatencyMs: dev.latencyMs,
        })
      } else if (dev.savedHost) {
        await switchToSavedHost(dev.savedHost)
      } else if (dev.url) {
        await switchDesktopConnectionMode({
          mode: 'server',
          server_url: dev.url,
        })
        notifySpaceSwitched()
      }
      setSpace(activeSpaceSummary())
      setNotice(`已切换接入到「${dev.name}」`)
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setSwitchingKey(null)
    }
  }

  const handleAddDevice = async () => {
    const raw = addInput.trim()
    const kind = classifyAddInput(raw)
    if (kind === 'empty') {
      setError('请输入对端的配对码、接入链接，或服务器地址（如 http://192.168.1.100:8000）')
      return
    }
    setAdding(true)
    setError('')
    setNotice('')
    try {
      if (kind === 'mesh-uri' || kind === 'mesh-code') {
        await ensureMeshReady()
        await redeemMeshPairInvite(raw)
        setAddInput('')
        setAddAlias('')
        setAddOpen(false)
        await refreshAll(false)
        setNotice('匹配成功！新设备已加入列表，点击设备右侧「切换接入」即可连接。')
      } else if (kind === 'pair-uri') {
        const host = await exchangePairingUri(raw, { alias: addAlias.trim() || undefined })
        setSavedHosts(listSavedHosts())
        setAddInput('')
        setAddAlias('')
        setAddOpen(false)
        setNotice(`已添加设备「${host.name}」，点击右侧「切换接入」即可连接。`)
      } else {
        const url = normalizeManualUrl(raw)
        let detectedName = addAlias.trim()
        let daemonId = `manual-${url.replace(/[^a-zA-Z0-9]/g, '-').slice(0, 32)}`
        let endpoints = [{ url, kind: 'lan', label: '手动添加' }]
        try {
          const remoteInfo = await fetchDaemonInfo(url)
          if (!detectedName && remoteInfo.name) detectedName = remoteInfo.name
          if (remoteInfo.daemon_id) daemonId = remoteInfo.daemon_id
          if (remoteInfo.endpoints?.length) {
            endpoints = [
              { url, kind: 'lan', label: '手动添加' },
              ...remoteInfo.endpoints
                .filter((e) => e.url.replace(/\/+$/, '') !== url)
                .map((e) => ({ url: e.url, kind: e.kind, label: e.label || e.kind })),
            ]
          }
        } catch {
          // Allow adding even if currently unreachable or behind CORS/auth
          if (!detectedName) {
            try {
              detectedName = new URL(url).hostname
            } catch {
              detectedName = url
            }
          }
        }
        const now = new Date().toISOString()
        const existing = listSavedHosts().find(
          (h) => h.daemonId === daemonId || h.activeUrl.replace(/\/+$/, '') === url,
        )
        saveHostProfile({
          id: existing?.id || daemonId,
          daemonId,
          name: detectedName || url,
          activeUrl: url,
          endpoints,
          deviceId: existing?.deviceId,
          deviceToken: existing?.deviceToken,
          transport: 'direct_url',
          addedAt: existing?.addedAt || now,
          updatedAt: now,
        })
        setSavedHosts(listSavedHosts())
        setAddInput('')
        setAddAlias('')
        setAddOpen(false)
        setNotice(`已添加设备「${detectedName || url}」，点击右侧「切换接入」即可连接。`)
      }
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setAdding(false)
    }
  }

  const handleProbeDevice = async (dev: UnifiedRemoteDevice) => {
    setProbingKey(dev.key)
    setError('')
    try {
      if (dev.kind === 'mesh' && dev.nodeId) {
        const report = await pingMeshNode(dev.nodeId)
        const isDirect = typeof report.path_kind === 'object' && 'Direct' in report.path_kind
        setPingMap((prev) => ({
          ...prev,
          [dev.nodeId!]: {
            label: `${isDirect ? 'Mesh 直连' : 'Mesh 中继'} ${report.rtt_ms}ms`,
            rttMs: report.rtt_ms,
          },
        }))
      } else if (dev.savedHost) {
        const endpoints = dev.savedHost.endpoints.length
          ? dev.savedHost.endpoints
          : dev.url
            ? [{ url: dev.url, kind: 'lan', label: '直连地址' }]
            : []
        const probed = await probeBestEndpoint(endpoints, 2500, dev.savedHost.daemonId)
        if (probed.best) {
          saveHostProfile({
            ...dev.savedHost,
            activeUrl: probed.best.endpoint.url,
            lastLatencyMs: probed.best.latencyMs,
            updatedAt: new Date().toISOString(),
          })
          setSavedHosts(listSavedHosts())
          setPingMap((prev) => ({
            ...prev,
            [dev.savedHost!.id]: {
              label: `直连 ${probed.best!.latencyMs}ms`,
              rttMs: probed.best!.latencyMs,
            },
          }))
        } else {
          setError(`暂未连通「${dev.name}」，请确认目标服务已启动且网络可达`)
        }
      }
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setProbingKey(null)
    }
  }

  const handleRemoveDevice = async (dev: UnifiedRemoteDevice) => {
    setError('')
    setNotice('')
    try {
      if (isRemoteActive(dev)) {
        await switchToLocalSpace()
      }
      if (dev.savedHost) {
        removeSavedHost(dev.savedHost.daemonId || dev.savedHost.id)
        setSavedHosts(listSavedHosts())
      }
      if (dev.nodeId) {
        const relatedGrants = meshGrants.filter((g) => g.peer_node_id === dev.nodeId && !g.revoked_at)
        for (const g of relatedGrants) {
          await revokeMeshGrant(g.id).catch(() => undefined)
        }
      }
      setExpandedKey(null)
      await refreshAll(false)
      setNotice(`已移除设备「${dev.name}」`)
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    }
  }

  const handleToggleAuth = async () => {
    if (!localInfo) return
    setTogglingAuth(true)
    setError('')
    try {
      await updateDaemonAuth({ require_remote_auth: !localInfo.require_remote_auth })
      await refreshAll(false)
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setTogglingAuth(false)
    }
  }

  const localName = localInfo?.name || '本地设备'
  const localLanUrls = useMemo(() => {
    const eps = localInfo?.endpoints ?? []
    const nonLoopback = eps.filter((e) => e.kind !== 'loopback')
    return nonLoopback.length > 0 ? nonLoopback : eps.slice(0, 1)
  }, [localInfo])
  const availableAcpCount = (desktopState?.local_acp_agents ?? []).filter((a) => a.available).length
  const inputKind = classifyAddInput(addInput)
  const localActive = !space.isRemote
  const meshReady = meshStatus?.status === 'ready'

  return (
    <section className="space-y-3.5" aria-label="设备管理与接入">
      {/* Web 浏览器降级说明（服务端 web_access.rs 安全设计：控制类路由一律 403） */}
      {browserContext && (
        <div className="flex items-start gap-2.5 rounded-lg bg-muted/30 px-4 py-3 text-xs text-muted-foreground">
          <Shield size={14} className="mt-0.5 shrink-0 text-amber-500" />
          <div className="space-y-0.5">
            <p className="font-medium text-foreground">设备控制仅限宿主机器本机或原生桌面端</p>
            <p>
              当前通过浏览器访问，为遵循安全设计已自动跳过设备控制类请求；如需管理配对设备、Mesh
              节点与授权，请在宿主机器的桌面客户端或本机 CLI 操作，此处仍可浏览已保存的直连主机列表。
            </p>
          </div>
        </div>
      )}

      {/* Header row */}
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="min-w-0 space-y-0.5">
          <div className="flex items-center gap-2">
            <h2 className="text-sm font-medium text-foreground">多设备与主机接入</h2>
            <span
              className={`inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[11px] ${
                meshReady
                  ? 'bg-emerald-500/12 text-emerald-500'
                  : 'bg-muted text-muted-foreground'
              }`}
            >
              <span
                className={`size-1.5 rounded-full ${
                  meshReady ? 'bg-emerald-500' : 'bg-muted-foreground/60'
                }`}
              />
              {meshReady ? '内置组网在线' : '组网未连接'}
            </span>
          </div>
          <p className="text-xs text-muted-foreground">
            默认本地接入；可添加多台服务器或个人设备，点击设备可查看详情，点右侧按钮一键切换接入。
          </p>
        </div>

        <div className="flex shrink-0 items-center gap-2">
          <button
            type="button"
            disabled={loading}
            onClick={() => void refreshAll(true)}
            title="刷新设备状态"
            className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-background px-2.5 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-50"
          >
            <RefreshCw size={13} className={loading ? 'animate-spin' : ''} />
            <span>刷新</span>
          </button>
          <button
            type="button"
            onClick={() => {
              setAddOpen((v) => !v)
              setError('')
            }}
            className="inline-flex h-8 items-center gap-1.5 rounded-md bg-foreground px-3 text-xs font-medium text-background transition-opacity hover:opacity-90"
          >
            {addOpen ? <X size={13.5} /> : <Plus size={13.5} />}
            <span>{addOpen ? '取消添加' : '添加设备'}</span>
          </button>
        </div>
      </div>

      {/* Notices */}
      {error && (
        <div className="flex items-center justify-between gap-2 rounded-lg border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive">
          <span className="min-w-0 break-all">{error}</span>
          <button type="button" onClick={() => setError('')} className="shrink-0 opacity-75 hover:opacity-100">
            <X size={13} />
          </button>
        </div>
      )}
      {notice && (
        <div className="flex items-center justify-between gap-2 rounded-lg border border-emerald-500/30 bg-emerald-500/10 px-3 py-2 text-xs text-emerald-600 dark:text-emerald-400">
          <span className="min-w-0">{notice}</span>
          <button type="button" onClick={() => setNotice('')} className="shrink-0 opacity-75 hover:opacity-100">
            <X size={13} />
          </button>
        </div>
      )}

      {/* Add Device panel */}
      {addOpen && (
        <div className="space-y-3 rounded-lg border border-border bg-card p-4 shadow-sm">
          <div className="flex items-center justify-between gap-2">
            <div>
              <p className="text-sm font-medium text-foreground">通过匹配添加设备</p>
              <p className="text-xs text-muted-foreground">
                粘贴对方生成的配对码 / 接入链接，或直接填写服务器地址（支持添加多个设备）。
              </p>
            </div>
            {inputKind !== 'empty' && (
              <span className="shrink-0 rounded bg-muted px-2 py-0.5 text-[11px] font-medium text-foreground">
                {inputKind === 'mesh-code'
                  ? '识别为：组网配对码'
                  : inputKind === 'mesh-uri'
                    ? '识别为：组网接入链接'
                    : inputKind === 'pair-uri'
                      ? '识别为：主机配对链接'
                      : '识别为：服务器直连地址'}
              </span>
            )}
          </div>

          <div className="grid gap-2.5 sm:grid-cols-[minmax(0,1fr)_11rem_auto]">
            <input
              type="text"
              value={addInput}
              onChange={(e) => setAddInput(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') void handleAddDevice()
              }}
              placeholder="输入配对码、astmora:// 接入链接，或 http://192.168.1.100:8000"
              className="h-9 w-full rounded-md border border-border bg-background px-3 text-xs text-foreground outline-none focus:border-foreground/50"
            />
            <input
              type="text"
              value={addAlias}
              onChange={(e) => setAddAlias(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') void handleAddDevice()
              }}
              placeholder="设备备注名（可选）"
              className="h-9 w-full rounded-md border border-border bg-background px-3 text-xs text-foreground outline-none focus:border-foreground/50"
            />
            <button
              type="button"
              disabled={adding || !addInput.trim()}
              onClick={() => void handleAddDevice()}
              className="inline-flex h-9 items-center justify-center gap-1.5 rounded-md bg-foreground px-4 text-xs font-medium text-background transition-opacity hover:opacity-90 disabled:opacity-50"
            >
              {adding ? <Loader2 size={13} className="animate-spin" /> : <Link2 size={13} />}
              <span>{adding ? '匹配中…' : '匹配并添加'}</span>
            </button>
          </div>
        </div>
      )}

      {/* Unified Device List: Local Device first, followed by all added remote devices */}
      <div className="divide-y divide-border overflow-hidden rounded-lg border border-border bg-card">
        {/* 1. Local Device (Default) */}
        <div>
          <div
            role="button"
            tabIndex={0}
            onClick={() => setExpandedKey((k) => (k === 'local' ? null : 'local'))}
            onKeyDown={(e) => {
              if (e.key === 'Enter' || e.key === ' ') {
                e.preventDefault()
                setExpandedKey((k) => (k === 'local' ? null : 'local'))
              }
            }}
            className="flex cursor-pointer flex-wrap items-center justify-between gap-3 px-4 py-3.5 transition-colors hover:bg-muted/35"
          >
            <div className="flex min-w-0 items-center gap-3">
              <span
                className={`inline-flex size-9 shrink-0 items-center justify-center rounded-lg border ${
                  localActive
                    ? 'border-emerald-500/40 bg-emerald-500/10 text-emerald-500'
                    : 'border-border bg-background text-foreground'
                }`}
              >
                <Laptop size={17} strokeWidth={1.6} />
              </span>
              <div className="min-w-0">
                <div className="flex flex-wrap items-center gap-1.5">
                  <span className="truncate text-sm font-medium text-foreground">{localName}</span>
                  <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] font-medium text-muted-foreground">
                    本地设备
                  </span>
                  {localActive && (
                    <span className="inline-flex items-center gap-1 rounded bg-emerald-500/15 px-1.5 py-0.5 text-[10px] font-medium text-emerald-500">
                      <span className="size-1.5 rounded-full bg-emerald-500" />
                      默认本地接入
                    </span>
                  )}
                </div>
                <p className="truncate text-xs text-muted-foreground">
                  {[
                    localInfo ? `${localInfo.os}/${localInfo.arch}` : null,
                    availableAcpCount > 0 ? `${availableAcpCount} 个本地 ACP` : null,
                    localLanUrls[0]?.url || (desktop ? 'http://127.0.0.1:8000' : null),
                  ]
                    .filter(Boolean)
                    .join(' · ') || '当前本机工作空间'}
                </p>
              </div>
            </div>

            <div
              className="flex shrink-0 items-center gap-2"
              onClick={(e) => e.stopPropagation()}
            >
              <button
                type="button"
                disabled={inviteBusy}
                onClick={() => void handleGenerateLocalQr()}
                className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-background px-2.5 text-xs text-foreground transition-colors hover:bg-muted disabled:opacity-50"
              >
                {inviteBusy ? <Loader2 size={13} className="animate-spin" /> : <QrCode size={13} />}
                <span>接入地址与二维码</span>
              </button>

              {localActive ? (
                <span className="inline-flex h-8 items-center gap-1 rounded-md border border-emerald-500/30 bg-emerald-500/10 px-3 text-xs font-medium text-emerald-500">
                  <Check size={13} />
                  <span>当前已接入</span>
                </span>
              ) : (
                <button
                  type="button"
                  disabled={switchingKey !== null}
                  onClick={() => void handleSwitchToLocal()}
                  className="inline-flex h-8 items-center gap-1.5 rounded-md bg-foreground px-3 text-xs font-medium text-background transition-opacity hover:opacity-90 disabled:opacity-50"
                >
                  {switchingKey === 'local' ? (
                    <Loader2 size={12.5} className="animate-spin" />
                  ) : null}
                  <span>切换接入</span>
                </button>
              )}

              <span className="text-muted-foreground">
                {expandedKey === 'local' ? <ChevronDown size={15} /> : <ChevronRight size={15} />}
              </span>
            </div>
          </div>

          {/* Local Device expanded panel: Generate access address & QR code */}
          {expandedKey === 'local' && (
            <div className="space-y-4 border-t border-border bg-background/50 px-4 py-4">
              {/* Generate QR + Pairing code */}
              <div className="space-y-3 rounded-lg border border-border bg-card p-3.5">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div>
                    <p className="text-xs font-medium text-foreground">生成接入地址和二维码</p>
                    <p className="text-[11px] text-muted-foreground">
                      其他电脑或手机扫码 / 输入配对码即可接入本机（支持跨网自动直连或加密中继）。
                    </p>
                  </div>
                  <button
                    type="button"
                    disabled={inviteBusy}
                    onClick={() => void handleGenerateLocalQr()}
                    className="inline-flex h-7 items-center gap-1.5 rounded-md bg-foreground px-2.5 text-xs font-medium text-background transition-opacity hover:opacity-90 disabled:opacity-50"
                  >
                    {inviteBusy ? <Loader2 size={12} className="animate-spin" /> : <QrCode size={12} />}
                    <span>{invite ? '重新生成' : '生成接入二维码'}</span>
                  </button>
                </div>

                {invite && (
                  <div className="grid gap-3.5 rounded-md border border-border bg-background p-3 sm:grid-cols-[132px_minmax(0,1fr)]">
                    <div className="flex items-center justify-center rounded-md bg-white p-2">
                      <img
                        src={`data:image/svg+xml;utf8,${encodeURIComponent(invite.qr_svg)}`}
                        alt="本机接入二维码"
                        className="size-28"
                      />
                    </div>
                    <div className="min-w-0 space-y-2.5 text-xs">
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div>
                          <span className="text-muted-foreground">一次性配对码：</span>
                          <code className="rounded bg-muted px-2 py-0.5 font-mono text-sm font-semibold tracking-wider text-foreground">
                            {invite.code}
                          </code>
                        </div>
                        <button
                          type="button"
                          onClick={() => copyText('local-code', invite.code)}
                          className="inline-flex h-7 items-center gap-1 rounded border border-border bg-card px-2 text-[11px] text-foreground hover:bg-muted"
                        >
                          {copiedKey === 'local-code' ? <Check size={12} /> : <Copy size={12} />}
                          <span>{copiedKey === 'local-code' ? '已复制' : '复制配对码'}</span>
                        </button>
                      </div>

                      <div className="space-y-1">
                        <span className="text-[11px] text-muted-foreground">接入链接：</span>
                        <div className="flex items-center gap-1.5">
                          <input
                            type="text"
                            readOnly
                            value={invite.pair_uri}
                            className="h-7 min-w-0 flex-1 rounded border border-border bg-muted/40 px-2 font-mono text-[11px] text-foreground outline-none"
                          />
                          <button
                            type="button"
                            onClick={() => copyText('local-uri', invite.pair_uri)}
                            className="inline-flex h-7 shrink-0 items-center gap-1 rounded border border-border bg-card px-2 text-[11px] text-foreground hover:bg-muted"
                          >
                            {copiedKey === 'local-uri' ? <Check size={12} /> : <Copy size={12} />}
                            <span>{copiedKey === 'local-uri' ? '已复制' : '复制链接'}</span>
                          </button>
                        </div>
                      </div>
                    </div>
                  </div>
                )}

                {/* Direct LAN endpoints */}
                {localLanUrls.length > 0 && (
                  <div className="space-y-1.5 pt-1">
                    <p className="text-[11px] font-medium text-muted-foreground">本机局域网直连地址</p>
                    <div className="flex flex-wrap gap-2">
                      {localLanUrls.map((ep) => (
                        <button
                          key={ep.url}
                          type="button"
                          onClick={() => copyText(`ep-${ep.url}`, ep.url)}
                          className="inline-flex items-center gap-1.5 rounded-md border border-border bg-background px-2.5 py-1 font-mono text-[11px] text-foreground transition-colors hover:bg-muted"
                        >
                          <Wifi size={11.5} className="text-muted-foreground" />
                          <span>{ep.url}</span>
                          {copiedKey === `ep-${ep.url}` ? (
                            <Check size={11.5} className="text-emerald-500" />
                          ) : (
                            <Copy size={11.5} className="text-muted-foreground" />
                          )}
                        </button>
                      ))}
                    </div>
                  </div>
                )}
              </div>

              {/* Collapsible security options */}
              <div className="space-y-2">
                <button
                  type="button"
                  onClick={() => setShowLocalAdvanced((v) => !v)}
                  className="inline-flex items-center gap-1 text-[11px] text-muted-foreground hover:text-foreground"
                >
                  <Shield size={12} />
                  <span>高级安全与授权管理</span>
                  <ChevronDown
                    size={12}
                    className={`transition-transform ${showLocalAdvanced ? 'rotate-180' : ''}`}
                  />
                </button>

                {showLocalAdvanced && (
                  <div className="space-y-2.5 rounded-lg border border-border bg-card p-3 text-xs">
                    {localInfo && (
                      <div className="flex items-center justify-between gap-3">
                        <div>
                          <p className="font-medium text-foreground">远端访问强制配对鉴权</p>
                          <p className="text-[11px] text-muted-foreground">
                            开启后，非本机请求必须携带已配对设备令牌。
                          </p>
                        </div>
                        <button
                          type="button"
                          disabled={togglingAuth}
                          onClick={() => void handleToggleAuth()}
                          className={`inline-flex h-7 items-center rounded-md border px-2.5 text-[11px] font-medium transition-colors ${
                            localInfo.require_remote_auth
                              ? 'border-emerald-500/40 bg-emerald-500/15 text-emerald-500'
                              : 'border-border bg-background text-muted-foreground hover:text-foreground'
                          }`}
                        >
                          {localInfo.require_remote_auth ? '已开启' : '未开启'}
                        </button>
                      </div>
                    )}

                    {meshStatus?.node_id && (
                      <div className="flex items-center justify-between gap-2 border-t border-border pt-2 text-[11px] text-muted-foreground">
                        <span className="truncate font-mono">
                          节点 ID：{meshStatus.node_id}
                        </span>
                        <button
                          type="button"
                          onClick={() => copyText('self-node-id', meshStatus.node_id)}
                          className="shrink-0 text-foreground hover:underline"
                        >
                          {copiedKey === 'self-node-id' ? '已复制' : '复制'}
                        </button>
                      </div>
                    )}

                    {pairedDevices.length > 0 && (
                      <div className="space-y-1.5 border-t border-border pt-2">
                        <p className="text-[11px] font-medium text-muted-foreground">
                          已配对访问令牌（{pairedDevices.length}）
                        </p>
                        {pairedDevices.map((d) => (
                          <div
                            key={d.id}
                            className="flex items-center justify-between gap-2 rounded bg-background px-2.5 py-1.5"
                          >
                            <span className="truncate text-[11px] text-foreground">
                              {d.name} · {d.os}
                            </span>
                            <button
                              type="button"
                              onClick={() => {
                                void revokePairedDevice(d.id).then(() => refreshAll(false))
                              }}
                              className="text-[11px] text-destructive hover:underline"
                            >
                              吊销
                            </button>
                          </div>
                        ))}
                      </div>
                    )}
                  </div>
                )}
              </div>
            </div>
          )}
        </div>

        {/* 2..N Added Remote Devices */}
        {remoteDevices.map((dev) => {
          const active = isRemoteActive(dev)
          const expanded = expandedKey === dev.key
          const DeviceIcon = looksLikePhone(dev.name, dev.os) ? Smartphone : Server
          return (
            <div key={dev.key}>
              <div
                role="button"
                tabIndex={0}
                onClick={() => setExpandedKey((k) => (k === dev.key ? null : dev.key))}
                onKeyDown={(e) => {
                  if (e.key === 'Enter' || e.key === ' ') {
                    e.preventDefault()
                    setExpandedKey((k) => (k === dev.key ? null : dev.key))
                  }
                }}
                className="flex cursor-pointer flex-wrap items-center justify-between gap-3 px-4 py-3.5 transition-colors hover:bg-muted/35"
              >
                <div className="flex min-w-0 items-center gap-3">
                  <span
                    className={`inline-flex size-9 shrink-0 items-center justify-center rounded-lg border ${
                      active
                        ? 'border-emerald-500/40 bg-emerald-500/10 text-emerald-500'
                        : 'border-border bg-background text-foreground'
                    }`}
                  >
                    <DeviceIcon size={17} strokeWidth={1.6} />
                  </span>
                  <div className="min-w-0">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="truncate text-sm font-medium text-foreground">{dev.name}</span>
                      {dev.online !== undefined && (
                        <span
                          className={`size-1.5 rounded-full ${
                            dev.online ? 'bg-emerald-500' : 'bg-muted-foreground/45'
                          }`}
                          title={dev.online ? '在线' : '离线'}
                        />
                      )}
                      {dev.pathLabel && (
                        <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                          {dev.pathLabel}
                        </span>
                      )}
                    </div>
                    <p className="truncate text-xs text-muted-foreground">
                      {[
                        dev.os || null,
                        dev.url || (dev.nodeId ? `节点 ${dev.nodeId.slice(0, 12)}…` : null),
                      ]
                        .filter(Boolean)
                        .join(' · ')}
                    </p>
                  </div>
                </div>

                <div
                  className="flex shrink-0 items-center gap-2"
                  onClick={(e) => e.stopPropagation()}
                >
                  {active ? (
                    <>
                      <span className="inline-flex h-8 items-center gap-1 rounded-md border border-emerald-500/30 bg-emerald-500/10 px-3 text-xs font-medium text-emerald-500">
                        <Check size={13} />
                        <span>当前已接入</span>
                      </span>
                      <button
                        type="button"
                        disabled={switchingKey !== null}
                        onClick={() => void handleSwitchToLocal()}
                        className="inline-flex h-8 items-center rounded-md border border-border bg-background px-2.5 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-50"
                      >
                        切回本地
                      </button>
                    </>
                  ) : (
                    <button
                      type="button"
                      disabled={switchingKey !== null || (dev.kind === 'mesh' && dev.online === false)}
                      onClick={() => void handleSwitchToRemote(dev)}
                      className="inline-flex h-8 items-center gap-1.5 rounded-md bg-foreground px-3 text-xs font-medium text-background transition-opacity hover:opacity-90 disabled:opacity-45"
                    >
                      {switchingKey === dev.key ? (
                        <Loader2 size={12.5} className="animate-spin" />
                      ) : null}
                      <span>{switchingKey === dev.key ? '接入中…' : '切换接入'}</span>
                    </button>
                  )}

                  <span className="text-muted-foreground">
                    {expanded ? <ChevronDown size={15} /> : <ChevronRight size={15} />}
                  </span>
                </div>
              </div>

              {expanded && (
                <div className="flex flex-wrap items-center justify-between gap-3 border-t border-border bg-background/50 px-4 py-3 text-xs">
                  <div className="min-w-0 space-y-0.5 text-muted-foreground">
                    {dev.url && <p className="truncate font-mono text-[11px]">地址：{dev.url}</p>}
                    {dev.nodeId && (
                      <p className="truncate font-mono text-[11px]">节点：{dev.nodeId}</p>
                    )}
                  </div>
                  <div className="flex shrink-0 items-center gap-2">
                    <button
                      type="button"
                      disabled={probingKey === dev.key}
                      onClick={() => void handleProbeDevice(dev)}
                      className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-card px-2.5 text-[11px] text-foreground hover:bg-muted disabled:opacity-50"
                    >
                      {probingKey === dev.key ? (
                        <Loader2 size={11.5} className="animate-spin" />
                      ) : (
                        <Activity size={11.5} />
                      )}
                      <span>测试连通</span>
                    </button>
                    <button
                      type="button"
                      onClick={() => void handleRemoveDevice(dev)}
                      className="inline-flex h-7 items-center gap-1 rounded-md border border-destructive/30 bg-destructive/10 px-2.5 text-[11px] text-destructive hover:bg-destructive/20"
                    >
                      <Trash2 size={11.5} />
                      <span>移除设备</span>
                    </button>
                  </div>
                </div>
              )}
            </div>
          )
        })}

        {remoteDevices.length === 0 && (
          <div className="flex flex-wrap items-center justify-between gap-2 px-4 py-3 text-xs text-muted-foreground">
            <span>暂未添加其他服务器或设备。点击右上角「添加设备」即可通过配对码或地址接入多台设备。</span>
            <button
              type="button"
              onClick={() => setAddOpen(true)}
              className="shrink-0 font-medium text-foreground hover:underline"
            >
              立即添加
            </button>
          </div>
        )}
      </div>
    </section>
  )
}
