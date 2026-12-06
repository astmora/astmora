import {
  Activity,
  Check,
  ChevronDown,
  Copy,
  KeyRound,
  Link2,
  QrCode,
  RefreshCw,
  Server,
  Shield,
  Trash2,
} from 'lucide-react'
import { useCallback, useEffect, useState } from 'react'

import {
  activeRuntimeBaseUrl,
  activeSpaceSummary,
  ApiHttpError,
  authenticateMeshHub,
  connectMeshAnonymous,
  createMeshPairInvite,
  createPairingTicket,
  DEFAULT_MESH_HUB_URL,
  exchangePairingUri,
  fetchDaemonInfo,
  fetchMeshStatus,
  HOSTS_UPDATED_EVENT,
  listMeshGrants,
  listMeshNodes,
  listPairedDevices,
  listSavedHosts,
  logoutMeshHub,
  pingMeshNode,
  probeBestEndpoint,
  redeemMeshPairInvite,
  removeSavedHost,
  revokeMeshGrant,
  revokePairedDevice,
  saveHostProfile,
  SPACE_SWITCHED_EVENT,
  switchToMeshNode,
  switchToSavedHost,
  updateDaemonAuth,
  type DaemonInfoView,
  type MeshGrantView,
  type MeshNodeSummary,
  type MeshPairInviteView,
  type MeshPingReport,
  type MeshStatusView,
  type PairedDeviceView,
  type PairingTicketView,
  type SavedHostProfile,
} from '@/server-base'

function endpointKindBadge(kind: string): { text: string; cls: string } {
  switch (kind) {
    case 'loopback':
      return { text: '本机', cls: 'border-border bg-muted text-muted-foreground' }
    case 'lan':
      return { text: '局域网', cls: 'border-brand/30 bg-brand/10 text-brand' }
    case 'mesh':
      return { text: 'Astmora Mesh', cls: 'border-emerald-500/30 bg-emerald-500/10 text-emerald-500' }
    case 'mesh-direct':
      return { text: 'Mesh 直连', cls: 'border-emerald-500/30 bg-emerald-500/10 text-emerald-500' }
    case 'mesh-relay':
      return { text: 'Mesh 中继', cls: 'border-sky-500/30 bg-sky-500/10 text-sky-500' }
    case 'public':
      return { text: '公网', cls: 'border-amber-500/30 bg-amber-500/10 text-amber-500' }
    default:
      return { text: kind || '其他', cls: 'border-border bg-muted text-muted-foreground' }
  }
}

function formatPingReport(report: MeshPingReport): {
  kind: 'direct' | 'relay'
  label: string
  rttMs: number
} {
  if (typeof report.path_kind === 'object' && 'Direct' in report.path_kind) {
    return { kind: 'direct', label: `Mesh 直连 ${report.rtt_ms}ms`, rttMs: report.rtt_ms }
  }
  return { kind: 'relay', label: `Mesh 中继 ${report.rtt_ms}ms`, rttMs: report.rtt_ms }
}

export function DaemonPairingCard() {
  const [innerTab, setInnerTab] = useState<'this-host' | 'remote-hosts'>('this-host')
  const [info, setInfo] = useState<DaemonInfoView | null>(null)
  const [devices, setDevices] = useState<PairedDeviceView[]>([])
  const [requireRemoteAuth, setRequireRemoteAuth] = useState(false)
  const [localControlRestricted, setLocalControlRestricted] = useState(false)
  const [loadingInfo, setLoadingInfo] = useState(false)
  const [togglingAuth, setTogglingAuth] = useState(false)
  const [creatingTicket, setCreatingTicket] = useState(false)
  const [revokingId, setRevokingId] = useState('')
  const [ticket, setTicket] = useState<PairingTicketView | null>(null)
  const [showRoutes, setShowRoutes] = useState(false)

  const [savedHosts, setSavedHosts] = useState<SavedHostProfile[]>(() => listSavedHosts())
  const [pairUriInput, setPairUriInput] = useState('')
  const [aliasInput, setAliasInput] = useState('')
  const [pairing, setPairing] = useState(false)
  const [probingHostId, setProbingHostId] = useState('')
  const [switchingHostId, setSwitchingHostId] = useState('')

  const [copiedKey, setCopiedKey] = useState('')
  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')

  const [meshStatus, setMeshStatus] = useState<MeshStatusView | null>(null)
  const [meshHubUrl, setMeshHubUrl] = useState(DEFAULT_MESH_HUB_URL)
  const [meshDeviceName, setMeshDeviceName] = useState('')
  const [meshAccessKey, setMeshAccessKey] = useState('')
  const [meshHandle, setMeshHandle] = useState('')
  const [meshPassword, setMeshPassword] = useState('')
  const [meshAuthBusy, setMeshAuthBusy] = useState(false)
  const [meshNodes, setMeshNodes] = useState<MeshNodeSummary[]>([])
  const [meshGrants, setMeshGrants] = useState<MeshGrantView[]>([])
  const [meshInvite, setMeshInvite] = useState<MeshPairInviteView | null>(null)
  const [meshInviteBusy, setMeshInviteBusy] = useState(false)
  const [meshPairCodeInput, setMeshPairCodeInput] = useState('')
  const [meshRedeemBusy, setMeshRedeemBusy] = useState(false)
  const [meshPingById, setMeshPingById] = useState<
    Record<string, { kind: 'direct' | 'relay'; label: string; rttMs: number }>
  >({})
  const [pingingMeshId, setPingingMeshId] = useState('')
  const [switchingMeshId, setSwitchingMeshId] = useState('')

  const refreshMeshState = useCallback(async () => {
    try {
      const status = await fetchMeshStatus()
      setMeshStatus(status)
      if (status.hub_url) {
        setMeshHubUrl(status.hub_url)
      }
      if (status.status === 'ready') {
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
    } catch {
      // Ignore mesh polling errors on legacy/remote daemons without mesh endpoints
    }
  }, [])

  const refreshDaemonState = useCallback(async () => {
    setLoadingInfo(true)
    setError('')
    try {
      const daemonInfo = await fetchDaemonInfo()
      setInfo(daemonInfo)
      setRequireRemoteAuth(daemonInfo.require_remote_auth)
      void refreshMeshState()
      try {
        const listed = await listPairedDevices()
        setDevices(listed.devices.filter((d) => !d.revoked))
        setRequireRemoteAuth(listed.require_remote_auth)
        setLocalControlRestricted(false)
      } catch (caught) {
        if (caught instanceof ApiHttpError && caught.status === 403) {
          setLocalControlRestricted(true)
          setDevices([])
        } else {
          throw caught
        }
      }
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setLoadingInfo(false)
    }
  }, [refreshMeshState])

  useEffect(() => {
    void refreshDaemonState()
    const syncHosts = () => setSavedHosts(listSavedHosts())
    const syncAll = () => {
      syncHosts()
      void refreshDaemonState()
    }
    window.addEventListener(HOSTS_UPDATED_EVENT, syncHosts)
    window.addEventListener(SPACE_SWITCHED_EVENT, syncAll)
    return () => {
      window.removeEventListener(HOSTS_UPDATED_EVENT, syncHosts)
      window.removeEventListener(SPACE_SWITCHED_EVENT, syncAll)
    }
  }, [refreshDaemonState])

  const copyText = async (key: string, value: string) => {
    try {
      await navigator.clipboard.writeText(value)
      setCopiedKey(key)
      window.setTimeout(() => setCopiedKey((prev) => (prev === key ? '' : prev)), 1600)
    } catch {
      setError('复制失败，请手动选中复制')
    }
  }

  const handleCreateTicket = async () => {
    setCreatingTicket(true)
    setError('')
    setNotice('')
    try {
      const next = await createPairingTicket(300)
      setTicket(next)
      setNotice('已生成一次性配对二维码（5 分钟有效，兑换即失效）')
    } catch (caught) {
      if (caught instanceof ApiHttpError && caught.status === 403) {
        setLocalControlRestricted(true)
      }
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setCreatingTicket(false)
    }
  }

  const handleToggleRemoteAuth = async () => {
    setTogglingAuth(true)
    setError('')
    setNotice('')
    try {
      const nextVal = !requireRemoteAuth
      const updated = await updateDaemonAuth({ require_remote_auth: nextVal })
      setRequireRemoteAuth(updated.require_remote_auth)
      setInfo((prev) =>
        prev ? { ...prev, require_remote_auth: updated.require_remote_auth } : prev,
      )
      setNotice(
        updated.require_remote_auth
          ? '已开启远端访问配对鉴权（127.0.0.1 本机访问依然免密）'
          : '已关闭远端访问强制鉴权',
      )
    } catch (caught) {
      if (caught instanceof ApiHttpError && caught.status === 403) {
        setLocalControlRestricted(true)
      }
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setTogglingAuth(false)
    }
  }

  const handleRevokeDevice = async (device: PairedDeviceView) => {
    setRevokingId(device.id)
    setError('')
    setNotice('')
    try {
      await revokePairedDevice(device.id)
      setDevices((prev) => prev.filter((item) => item.id !== device.id))
      setNotice(`已吊销配对设备「${device.name}」`)
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setRevokingId('')
    }
  }

  const handleExchangePairUri = async () => {
    const raw = pairUriInput.trim()
    if (!raw) return
    setPairing(true)
    setError('')
    setNotice('')
    try {
      const saved = await exchangePairingUri(raw, { alias: aliasInput })
      setSavedHosts(listSavedHosts())
      setPairUriInput('')
      setAliasInput('')
      setNotice(`已配对并保存主机「${saved.name}」（首选路由：${saved.activeUrl}）`)
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setPairing(false)
    }
  }

  const handleProbeHost = async (host: SavedHostProfile) => {
    setProbingHostId(host.id)
    setError('')
    setNotice('')
    try {
      const probed = await probeBestEndpoint(host.endpoints, 2500, host.daemonId)
      if (!probed.best) {
        setNotice(`主机「${host.name}」当前没有可达的地址`)
        return
      }
      const next: SavedHostProfile = {
        ...host,
        activeUrl: probed.best.endpoint.url,
        lastLatencyMs: probed.best.latencyMs,
        updatedAt: new Date().toISOString(),
      }
      saveHostProfile(next)
      setSavedHosts(listSavedHosts())
      setNotice(
        `主机「${host.name}」最优路由 ${probed.best.endpoint.url}（${probed.best.latencyMs} ms）`,
      )
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setProbingHostId('')
    }
  }

  const handleSwitchHost = async (host: SavedHostProfile) => {
    setSwitchingHostId(host.id)
    setError('')
    setNotice('')
    try {
      const targetUrl = await switchToSavedHost(host)
      setSavedHosts(listSavedHosts())
      setNotice(`已切换接入主机「${host.name}」（${targetUrl}）`)
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setSwitchingHostId('')
    }
  }

  const handleRemoveHost = (host: SavedHostProfile) => {
    setSavedHosts(removeSavedHost(host.daemonId))
    setNotice(`已移除保存的主机「${host.name}」`)
  }

  const handleMeshConnectAnonymous = async () => {
    setMeshAuthBusy(true)
    setError('')
    setNotice('')
    try {
      const view = await connectMeshAnonymous({
        hub_url: meshHubUrl,
        device_name: meshDeviceName,
        access_key: meshAccessKey,
      })
      setMeshStatus(view)
      setMeshAccessKey('')
      await refreshMeshState()
      setNotice(`已免账号接入 Astmora Hub（节点：${view.node_id.slice(0, 12)}…）`)
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setMeshAuthBusy(false)
    }
  }

  const handleMeshAuth = async (register: boolean) => {
    if (!meshHandle.trim() || meshPassword.length < 6) {
      setError('请输入 Hub 账号名与至少 6 位密码')
      return
    }
    setMeshAuthBusy(true)
    setError('')
    setNotice('')
    try {
      const view = await authenticateMeshHub({
        register,
        hub_url: meshHubUrl,
        handle: meshHandle,
        password: meshPassword,
      })
      setMeshStatus(view)
      setMeshPassword('')
      await refreshMeshState()
      setNotice(
        register
          ? `已注册并连入 Astmora Hub（节点：${view.node_id.slice(0, 12)}…）`
          : `已登录 Astmora Hub（节点：${view.node_id.slice(0, 12)}…）`,
      )
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setMeshAuthBusy(false)
    }
  }

  const handleMeshLogout = async () => {
    setMeshAuthBusy(true)
    setError('')
    setNotice('')
    try {
      const view = await logoutMeshHub()
      setMeshStatus(view)
      setMeshNodes([])
      setMeshGrants([])
      setMeshInvite(null)
      setNotice('已断开 Astmora Mesh 连接')
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setMeshAuthBusy(false)
    }
  }

  const handleCreateMeshInvite = async (mode: 'same_owner' | 'peer_grant' = 'same_owner') => {
    setMeshInviteBusy(true)
    setError('')
    setNotice('')
    try {
      const scopes =
        mode === 'same_owner' ? ['workbench', 'xfer', 'group'] : ['workbench', 'xfer']
      const invite = await createMeshPairInvite(scopes, 300, mode)
      setMeshInvite(invite)
      setNotice(
        mode === 'same_owner'
          ? '已生成「添加我的设备」配对码（5 分钟有效）'
          : '已生成一次性跨端授权配对码（5 分钟有效）',
      )
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setMeshInviteBusy(false)
    }
  }

  const handleRedeemMeshPair = async () => {
    const raw = meshPairCodeInput.trim()
    if (!raw) {
      setError('请粘贴配对链接（astmora://mesh-pair?...）或配对码')
      return
    }
    setMeshRedeemBusy(true)
    setError('')
    setNotice('')
    try {
      const grant = await redeemMeshPairInvite(raw)
      setMeshPairCodeInput('')
      await refreshMeshState()
      setNotice(
        grant.mode === 'same_owner'
          ? '已加入同主人设备信任环，互相可见且可直接互通'
          : '已建立单次跨端 Mesh 授权连接',
      )
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setMeshRedeemBusy(false)
    }
  }

  const handleRevokeMeshGrant = async (grantId: string) => {
    setError('')
    setNotice('')
    try {
      await revokeMeshGrant(grantId)
      setMeshGrants((prev) => prev.filter((g) => g.id !== grantId))
      await refreshMeshState()
      setNotice('已吊销跨账号 Mesh 授权')
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    }
  }

  const handlePingMeshNode = async (node: MeshNodeSummary) => {
    setPingingMeshId(node.node_id)
    setError('')
    try {
      const report = await pingMeshNode(node.node_id)
      const parsed = formatPingReport(report)
      setMeshPingById((prev) => ({ ...prev, [node.node_id]: parsed }))
      setNotice(`主机「${node.name}」连通性正常：${parsed.label}`)
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setPingingMeshId('')
    }
  }

  const handleSwitchMeshNode = async (node: MeshNodeSummary) => {
    setSwitchingMeshId(node.node_id)
    setError('')
    setNotice('')
    try {
      const pingInfo = meshPingById[node.node_id]
      const tunnelUrl = await switchToMeshNode({
        nodeId: node.node_id,
        name: node.name,
        hubUrl: meshStatus?.hub_url || meshHubUrl,
        meshPathKind: pingInfo?.kind,
        lastLatencyMs: pingInfo?.rttMs,
      })
      setSavedHosts(listSavedHosts())
      setNotice(`已通过 Astmora Mesh 接入主机「${node.name}」（隧道 ${tunnelUrl}）`)
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setSwitchingMeshId('')
    }
  }

  const currentBase = activeRuntimeBaseUrl()
  const currentSpace = activeSpaceSummary()
  const remoteMeshNodes = meshNodes.filter(
    (n) =>
      n.node_id !== meshStatus?.node_id &&
      (n.relation === 'self' || n.scopes.includes('workbench')),
  )

  return (
    <section className="space-y-3" aria-label="主机身份与多端配对">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-col gap-1">
          <h2 className="text-sm font-medium text-foreground">主机身份与多端配对</h2>
          <p className="text-xs text-muted-foreground">
            主机模式可生成配对码让其他设备接入；接入模式可直接粘贴目标主机配对码并多路由切换。
          </p>
        </div>
        <div className="inline-grid grid-cols-2 gap-0.5 rounded-lg border border-border bg-background p-0.5">
          <button
            type="button"
            onClick={() => setInnerTab('this-host')}
            className={`inline-flex h-7 items-center justify-center rounded-md px-2.5 text-xs transition-colors ${
              innerTab === 'this-host'
                ? 'bg-muted font-medium text-foreground'
                : 'text-muted-foreground hover:text-foreground'
            }`}
          >
            本机主机与配对
          </button>
          <button
            type="button"
            onClick={() => setInnerTab('remote-hosts')}
            className={`inline-flex h-7 items-center justify-center gap-1 rounded-md px-2.5 text-xs transition-colors ${
              innerTab === 'remote-hosts'
                ? 'bg-muted font-medium text-foreground'
                : 'text-muted-foreground hover:text-foreground'
            }`}
          >
            <span>接入远程主机</span>
            <span className="rounded bg-card px-1 text-[10px] tabular-nums text-muted-foreground">
              {savedHosts.length}
            </span>
          </button>
        </div>
      </div>

      {innerTab === 'this-host' ? (
        <div className="divide-y divide-border overflow-hidden rounded-lg border border-border bg-card">
          {/* Identity header */}
          <div className="flex items-center justify-between gap-3 px-4 py-3">
            <div className="flex min-w-0 items-center gap-2.5">
              <span className="inline-flex size-7 shrink-0 items-center justify-center rounded-md border border-border bg-background text-foreground">
                <Server size={14} strokeWidth={1.7} />
              </span>
              <div className="min-w-0">
                <p className="truncate text-sm font-normal text-foreground">
                  {info ? info.name : '当前 Daemon'}
                </p>
                <p className="truncate text-xs tabular-nums text-muted-foreground">
                  {info
                    ? `${info.daemon_id} · ${info.os}/${info.arch} · v${info.version} · ${info.acp_agents.length} 个本地 ACP`
                    : '正在读取当前连接的 Daemon 身份…'}
                </p>
              </div>
            </div>
            <button
              type="button"
              disabled={loadingInfo}
              onClick={() => void refreshDaemonState()}
              className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md border border-border bg-background px-2.5 text-xs text-foreground transition-colors hover:bg-muted disabled:opacity-50"
            >
              <RefreshCw size={11} className={loadingInfo ? 'animate-spin' : ''} />
              <span>刷新</span>
            </button>
          </div>

          {localControlRestricted && (
            <div className="flex items-start gap-2.5 bg-muted/30 px-4 py-3 text-xs text-muted-foreground">
              <Shield size={14} className="mt-0.5 shrink-0 text-amber-500" />
              <div className="space-y-0.5">
                <p className="font-medium text-foreground">配对生成与设备管理仅限本机原生端</p>
                <p>
                  当前通过远端或 Web 访问，请在宿主机器的 CLI（<span className="font-mono">astmora pair</span>）/ 桌面端操作；也可切换至「接入远程主机」粘贴其他主机的配对码。
                </p>
              </div>
            </div>
          )}

          {/* Astmora Mesh (TUN-less QUIC P2P + Hub Directory & Relay) */}
          <div className="space-y-3 px-4 py-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="min-w-0 space-y-0.5">
                <div className="flex items-center gap-2">
                  <p className="text-xs font-medium text-foreground">Astmora Mesh 跨网组网</p>
                  <span
                    className={`rounded border px-1.5 py-0.5 text-[10px] font-medium ${
                      meshStatus?.status === 'ready'
                        ? 'border-emerald-500/30 bg-emerald-500/10 text-emerald-500'
                        : meshStatus?.status === 'error'
                          ? 'border-destructive/40 bg-destructive/10 text-destructive'
                          : 'border-border bg-muted text-muted-foreground'
                    }`}
                  >
                    {meshStatus?.status === 'ready'
                      ? '已就绪'
                      : meshStatus?.status === 'connecting'
                        ? '连接中'
                        : meshStatus?.status === 'error'
                          ? '异常'
                          : '未连接'}
                  </span>
                </div>
                <p className="truncate font-mono text-[11px] text-muted-foreground">
                  {meshStatus?.node_id
                    ? `节点公钥：${meshStatus.node_id.slice(0, 18)}…`
                    : 'Ed25519 设备公钥加载中…'}
                </p>
              </div>
              {meshStatus?.node_id && (
                <button
                  type="button"
                  onClick={() => void copyText('mesh-node-id', meshStatus.node_id)}
                  className="inline-flex h-7 items-center gap-1 rounded border border-border bg-background px-2 text-[11px] text-muted-foreground hover:bg-muted hover:text-foreground"
                >
                  {copiedKey === 'mesh-node-id' ? (
                    <Check size={11} className="text-status-online" />
                  ) : (
                    <Copy size={11} />
                  )}
                  <span>复制节点 ID</span>
                </button>
              )}
            </div>

            {meshStatus?.status === 'ready' ? (
              <div className="space-y-2.5 rounded-md border border-border bg-background p-3 text-xs">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="min-w-0 space-y-0.5">
                    <p className="text-foreground">
                      身份：
                      <span className="font-medium">
                        {meshStatus.auth_mode === 'anonymous'
                          ? '免账号设备密钥'
                          : meshStatus.account_handle || meshStatus.account_id}
                      </span>
                      {' · '}发现 {remoteMeshNodes.length} 台关联节点
                    </p>
                    <p className="truncate font-mono text-[11px] text-muted-foreground">
                      Hub: {meshStatus.hub_url}
                      {meshStatus.relay_url ? ` · Relay: ${meshStatus.relay_url}` : ''}
                    </p>
                  </div>
                  <div className="flex flex-wrap items-center gap-1.5">
                    <button
                      type="button"
                      disabled={meshInviteBusy || localControlRestricted}
                      onClick={() => void handleCreateMeshInvite('same_owner')}
                      className="inline-flex h-7 items-center gap-1 rounded border border-brand/40 bg-brand/10 px-2.5 text-[11px] font-medium text-brand hover:bg-brand/15 disabled:opacity-50"
                    >
                      <QrCode size={11} />
                      <span>{meshInviteBusy ? '生成中…' : '添加我的设备'}</span>
                    </button>
                    <button
                      type="button"
                      disabled={meshInviteBusy || localControlRestricted}
                      onClick={() => void handleCreateMeshInvite('peer_grant')}
                      className="inline-flex h-7 items-center gap-1 rounded border border-border bg-card px-2.5 text-[11px] text-foreground hover:bg-muted disabled:opacity-50"
                    >
                      <span>跨端临时授权码</span>
                    </button>
                    <button
                      type="button"
                      disabled={meshAuthBusy || localControlRestricted}
                      onClick={() => void handleMeshLogout()}
                      className="inline-flex h-7 items-center rounded border border-border bg-card px-2.5 text-[11px] text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-50"
                    >
                      断开 Hub
                    </button>
                  </div>
                </div>

                <div className="flex flex-wrap gap-1.5 border-t border-border pt-2">
                  <input
                    type="text"
                    value={meshPairCodeInput}
                    onChange={(e) => setMeshPairCodeInput(e.target.value)}
                    placeholder="粘贴对端配对链接 astmora://mesh-pair?... 或配对码"
                    disabled={localControlRestricted}
                    className="h-7 min-w-[220px] flex-1 rounded border border-border bg-card px-2 font-mono text-[11px] text-foreground outline-none focus:border-brand disabled:opacity-50"
                  />
                  <button
                    type="button"
                    disabled={meshRedeemBusy || localControlRestricted || !meshPairCodeInput.trim()}
                    onClick={() => void handleRedeemMeshPair()}
                    className="inline-flex h-7 items-center rounded border border-border bg-card px-2.5 text-[11px] text-foreground hover:bg-muted disabled:opacity-50"
                  >
                    {meshRedeemBusy ? '配对中…' : '兑换加入'}
                  </button>
                </div>

                {meshInvite && (
                  <div className="grid gap-3 rounded border border-border bg-card p-2.5 sm:grid-cols-[120px_minmax(0,1fr)]">
                    <div className="flex items-center justify-center rounded bg-white p-1.5">
                      <img
                        src={`data:image/svg+xml;utf8,${encodeURIComponent(meshInvite.qr_svg)}`}
                        alt="Mesh Pairing QR"
                        className="size-24"
                      />
                    </div>
                    <div className="min-w-0 space-y-1.5">
                      <p className="text-[11px] text-muted-foreground">
                        {meshInvite.mode === 'same_owner'
                          ? '添加我的设备链接（加入后自动互通，权限：'
                          : '单次跨端授权链接（权限：'}
                        {meshInvite.scopes.join(', ')}）
                      </p>
                      <div className="break-all rounded border border-border bg-background px-2 py-1 font-mono text-[11px] text-muted-foreground">
                        {meshInvite.pair_uri}
                      </div>
                      <button
                        type="button"
                        onClick={() => void copyText('mesh-pair-uri', meshInvite.pair_uri)}
                        className="inline-flex h-6 items-center gap-1 rounded border border-border bg-background px-2 text-[11px] text-foreground hover:bg-muted"
                      >
                        {copiedKey === 'mesh-pair-uri' ? (
                          <Check size={10} className="text-status-online" />
                        ) : (
                          <Copy size={10} />
                        )}
                        <span>复制 Mesh 配对链接</span>
                      </button>
                    </div>
                  </div>
                )}

                {meshGrants.length > 0 && (
                  <div className="space-y-1 border-t border-border pt-2">
                    <p className="text-[11px] text-muted-foreground">
                      跨端临时授权（{meshGrants.length} 条）
                    </p>
                    {meshGrants.map((grant) => (
                      <div
                        key={grant.id}
                        className="flex items-center justify-between gap-2 rounded border border-border bg-card px-2 py-1.5 text-[11px]"
                      >
                        <div className="min-w-0 truncate">
                          <span className="font-mono text-foreground">
                            {grant.owner_node_id === meshStatus.node_id
                              ? `→ ${grant.peer_node_id.slice(0, 14)}…`
                              : `← ${grant.owner_node_id.slice(0, 14)}…`}
                          </span>
                          <span className="ml-2 text-muted-foreground">
                            [{grant.scopes.join(', ')}]
                          </span>
                        </div>
                        <button
                          type="button"
                          disabled={localControlRestricted}
                          onClick={() => void handleRevokeMeshGrant(grant.id)}
                          className="shrink-0 rounded border border-destructive/40 px-2 py-0.5 text-[10px] text-destructive hover:bg-destructive/10 disabled:opacity-50"
                        >
                          吊销
                        </button>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            ) : (
              <div className="space-y-2.5 rounded-md border border-border bg-background p-3 text-xs">
                <p className="text-[11px] text-muted-foreground">
                  无 TUN 用户态 P2P 组网（直连优先，自动回落自托管中继）。使用本机 Ed25519 设备私钥即可免账号接入，再通过扫码或配对链接互联设备。
                </p>
                {meshStatus?.last_error && (
                  <p className="text-[11px] text-destructive">{meshStatus.last_error}</p>
                )}
                <div className="grid gap-2 sm:grid-cols-3">
                  <input
                    type="text"
                    value={meshHubUrl}
                    onChange={(e) => setMeshHubUrl(e.target.value)}
                    placeholder={DEFAULT_MESH_HUB_URL || 'https://hub.example.com'}
                    disabled={localControlRestricted}
                    className="h-8 rounded border border-border bg-card px-2 font-mono text-[11px] text-foreground outline-none focus:border-brand disabled:opacity-50"
                  />
                  <input
                    type="text"
                    value={meshDeviceName}
                    onChange={(e) => setMeshDeviceName(e.target.value)}
                    placeholder="设备名称（可选）"
                    disabled={localControlRestricted}
                    className="h-8 rounded border border-border bg-card px-2 text-xs text-foreground outline-none focus:border-brand disabled:opacity-50"
                  />
                  <input
                    type="password"
                    value={meshAccessKey}
                    onChange={(e) => setMeshAccessKey(e.target.value)}
                    placeholder="Hub 接入密钥（若 Hub 开启则填写）"
                    disabled={localControlRestricted}
                    className="h-8 rounded border border-border bg-card px-2 text-xs text-foreground outline-none focus:border-brand disabled:opacity-50"
                  />
                </div>
                <div className="flex flex-wrap items-center gap-2">
                  <button
                    type="button"
                    disabled={meshAuthBusy || localControlRestricted}
                    onClick={() => void handleMeshConnectAnonymous()}
                    className="inline-flex h-7 items-center gap-1 rounded bg-brand px-3 text-[11px] font-medium text-white hover:bg-brand/90 disabled:opacity-50"
                  >
                    {meshAuthBusy && <RefreshCw size={11} className="animate-spin" />}
                    <span>免账号一键接入 Mesh</span>
                  </button>
                </div>
                <details className="rounded border border-border/70 bg-card/50 px-2.5 py-2">
                  <summary className="cursor-pointer select-none text-[11px] text-muted-foreground hover:text-foreground">
                    可选：使用账号密码登录/注册
                  </summary>
                  <div className="mt-2 space-y-2">
                    <div className="grid gap-2 sm:grid-cols-2">
                      <input
                        type="text"
                        value={meshHandle}
                        onChange={(e) => setMeshHandle(e.target.value)}
                        placeholder="Hub 账号名"
                        disabled={localControlRestricted}
                        className="h-8 rounded border border-border bg-card px-2 text-xs text-foreground outline-none focus:border-brand disabled:opacity-50"
                      />
                      <input
                        type="password"
                        value={meshPassword}
                        onChange={(e) => setMeshPassword(e.target.value)}
                        placeholder="密码（至少 6 位）"
                        disabled={localControlRestricted}
                        className="h-8 rounded border border-border bg-card px-2 text-xs text-foreground outline-none focus:border-brand disabled:opacity-50"
                      />
                    </div>
                    <div className="flex flex-wrap gap-2">
                      <button
                        type="button"
                        disabled={meshAuthBusy || localControlRestricted}
                        onClick={() => void handleMeshAuth(false)}
                        className="inline-flex h-7 items-center gap-1 rounded border border-border bg-card px-3 text-[11px] text-foreground hover:bg-muted disabled:opacity-50"
                      >
                        <span>账号登录</span>
                      </button>
                      <button
                        type="button"
                        disabled={meshAuthBusy || localControlRestricted}
                        onClick={() => void handleMeshAuth(true)}
                        className="inline-flex h-7 items-center rounded border border-border bg-card px-3 text-[11px] text-foreground hover:bg-muted disabled:opacity-50"
                      >
                        注册账号
                      </button>
                    </div>
                  </div>
                </details>
              </div>
            )}
          </div>

          {/* QR pairing block */}
          <div className="space-y-3 px-4 py-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="space-y-0.5">
                <p className="text-xs font-medium text-foreground">生成客户端配对二维码</p>
                <p className="text-[11px] text-muted-foreground">
                  另一台电脑扫码或执行 <span className="font-mono">astmora join</span> 即可全盘接入本机。
                </p>
              </div>
              <button
                type="button"
                disabled={creatingTicket || localControlRestricted}
                onClick={() => void handleCreateTicket()}
                className="inline-flex h-8 shrink-0 items-center gap-1.5 rounded-md border border-brand/50 bg-brand px-3 text-xs font-medium text-white transition-colors hover:bg-brand/90 disabled:opacity-50"
              >
                {creatingTicket ? (
                  <RefreshCw size={12} className="animate-spin" />
                ) : (
                  <QrCode size={12} strokeWidth={1.7} />
                )}
                <span>{ticket ? '重新生成二维码' : '生成配对二维码'}</span>
              </button>
            </div>

            {ticket && (
              <div className="grid gap-3 rounded-md border border-border bg-background p-3 sm:grid-cols-[148px_minmax(0,1fr)]">
                <div className="flex flex-col items-center justify-center rounded-md bg-white p-2">
                  <img
                    src={`data:image/svg+xml;utf8,${encodeURIComponent(ticket.qr_svg)}`}
                    alt="Daemon Pairing QR"
                    className="size-32"
                  />
                </div>
                <div className="min-w-0 space-y-2 text-xs">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div>
                      <span className="text-muted-foreground">一次性配对码：</span>
                      <span className="font-mono text-sm font-semibold tracking-wider text-foreground">
                        {ticket.code}
                      </span>
                    </div>
                    <span className="text-[11px] text-muted-foreground">
                      有效期至 {new Date(ticket.expires_at).toLocaleTimeString()}
                    </span>
                  </div>
                  <div className="break-all rounded border border-border bg-card px-2 py-1.5 font-mono text-[11px] text-muted-foreground">
                    {ticket.pair_uri}
                  </div>
                  <div className="flex flex-wrap gap-2">
                    <button
                      type="button"
                      onClick={() => void copyText('pair-uri', ticket.pair_uri)}
                      className="inline-flex h-7 items-center gap-1 rounded border border-border bg-card px-2.5 text-[11px] text-foreground hover:bg-muted"
                    >
                      {copiedKey === 'pair-uri' ? (
                        <Check size={11} className="text-status-online" />
                      ) : (
                        <Copy size={11} />
                      )}
                      <span>复制配对链接</span>
                    </button>
                    <button
                      type="button"
                      onClick={() => void copyText('pair-cmd', `astmora join "${ticket.pair_uri}"`)}
                      className="inline-flex h-7 items-center gap-1 rounded border border-border bg-card px-2.5 text-[11px] text-foreground hover:bg-muted"
                    >
                      {copiedKey === 'pair-cmd' ? (
                        <Check size={11} className="text-status-online" />
                      ) : (
                        <Copy size={11} />
                      )}
                      <span>复制 CLI 接入命令</span>
                    </button>
                  </div>
                </div>
              </div>
            )}
          </div>

          {/* Collapsible multi-route endpoints */}
          {info && (
            <div className="px-4 py-2.5">
              <button
                type="button"
                aria-expanded={showRoutes}
                onClick={() => setShowRoutes((v) => !v)}
                className="flex w-full items-center justify-between gap-2 text-xs text-muted-foreground transition-colors hover:text-foreground"
              >
                <span className="tabular-nums">
                  多路由候选地址（{info.endpoints.length} 条 · 监听 {info.bind_addr}）
                </span>
                <ChevronDown
                  size={13}
                  className={`shrink-0 transition-transform ${showRoutes ? 'rotate-180' : ''}`}
                />
              </button>
              {showRoutes && (
                <div className="mt-2.5 space-y-1.5">
                  {info.endpoints.map((ep) => {
                    const badge = endpointKindBadge(ep.kind)
                    const copyId = `ep-${ep.url}`
                    return (
                      <div
                        key={`${ep.kind}:${ep.url}`}
                        className="flex items-center justify-between gap-2 rounded-md border border-border bg-background px-2.5 py-1.5 text-xs"
                      >
                        <div className="flex min-w-0 items-center gap-2">
                          <span
                            className={`shrink-0 rounded border px-1.5 py-0.5 text-[10px] font-medium ${badge.cls}`}
                          >
                            {badge.text}
                          </span>
                          <span className="truncate font-mono text-foreground">{ep.url}</span>
                        </div>
                        <button
                          type="button"
                          onClick={() => void copyText(copyId, ep.url)}
                          className="inline-flex shrink-0 items-center gap-1 rounded border border-border px-2 py-0.5 text-[11px] text-muted-foreground hover:bg-muted hover:text-foreground"
                        >
                          {copiedKey === copyId ? (
                            <>
                              <Check size={11} className="text-status-online" />
                              <span>已复制</span>
                            </>
                          ) : (
                            <>
                              <Copy size={11} />
                              <span>复制</span>
                            </>
                          )}
                        </button>
                      </div>
                    )
                  })}
                </div>
              )}
            </div>
          )}

          {/* Remote Auth + Paired Devices compact section */}
          <div className="space-y-3 px-4 py-3">
            <div className="flex items-center justify-between gap-3">
              <div className="min-w-0 space-y-0.5">
                <div className="flex items-center gap-1.5 text-xs font-medium text-foreground">
                  <KeyRound size={12} />
                  <span>远端访问强制配对鉴权</span>
                </div>
                <p className="text-[11px] text-muted-foreground">
                  开启后，非 <span className="font-mono">127.0.0.1</span> 请求必须携带已配对设备的 <span className="font-mono">device_token</span>；本机始终免密。
                </p>
              </div>
              <button
                type="button"
                disabled={togglingAuth || localControlRestricted}
                onClick={() => void handleToggleRemoteAuth()}
                className={`inline-flex h-7 shrink-0 items-center rounded-md border px-2.5 text-xs font-medium transition-colors disabled:opacity-50 ${
                  requireRemoteAuth
                    ? 'border-brand/40 bg-brand/15 text-brand'
                    : 'border-border bg-background text-foreground hover:bg-muted'
                }`}
              >
                {togglingAuth ? '更新中…' : requireRemoteAuth ? '已开启' : '未开启'}
              </button>
            </div>

            {!localControlRestricted && (
              <div className="space-y-1.5">
                <div className="flex items-center justify-between text-xs text-muted-foreground">
                  <span>已配对设备（{devices.length} 台）</span>
                  {devices.length === 0 && <span>暂无已配对的远端设备</span>}
                </div>
                {devices.length > 0 && (
                  <div className="space-y-1.5">
                    {devices.map((dev) => (
                      <div
                        key={dev.id}
                        className="flex items-center justify-between gap-2 rounded-md border border-border bg-background px-2.5 py-2 text-xs"
                      >
                        <div className="min-w-0 space-y-0.5">
                          <p className="truncate font-medium text-foreground">{dev.name}</p>
                          <p className="truncate text-[11px] tabular-nums text-muted-foreground">
                            {dev.client_type}/{dev.os} · 最近活跃{' '}
                            {new Date(dev.last_seen_at).toLocaleString()}
                          </p>
                        </div>
                        <button
                          type="button"
                          disabled={revokingId === dev.id}
                          onClick={() => void handleRevokeDevice(dev)}
                          className="inline-flex h-7 shrink-0 items-center gap-1 rounded border border-destructive/40 bg-destructive/10 px-2 text-[11px] text-destructive hover:bg-destructive/15 disabled:opacity-50"
                        >
                          <Trash2 size={11} />
                          <span>{revokingId === dev.id ? '吊销中' : '吊销'}</span>
                        </button>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            )}
          </div>
        </div>
      ) : (
        <div className="divide-y divide-border overflow-hidden rounded-lg border border-border bg-card">
          {meshStatus?.status === 'ready' && (
            <div className="space-y-2.5 px-4 py-3">
              <div className="flex items-center justify-between text-xs text-muted-foreground">
                <span>Astmora Mesh 在线发现（{remoteMeshNodes.length} 台）</span>
                <button
                  type="button"
                  onClick={() => void refreshMeshState()}
                  className="inline-flex items-center gap-1 rounded border border-border px-2 py-0.5 text-[11px] text-foreground hover:bg-muted"
                >
                  <RefreshCw size={10} />
                  <span>同步节点</span>
                </button>
              </div>
              {remoteMeshNodes.length === 0 ? (
                <p className="py-1 text-xs text-muted-foreground">
                  当前 Hub 账号下暂无其他在线设备；在另一台电脑或手机登录同一账号即可自动发现。
                </p>
              ) : (
                <div className="space-y-2">
                  {remoteMeshNodes.map((node) => {
                    const pingInfo = meshPingById[node.node_id]
                    const isCurrentMesh = currentSpace.host?.nodeId === node.node_id
                    return (
                      <div
                        key={node.node_id}
                        className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border bg-background p-2.5 text-xs"
                      >
                        <div className="min-w-0 space-y-0.5">
                          <div className="flex flex-wrap items-center gap-1.5">
                            <span
                              className={`size-1.5 rounded-full ${
                                node.online ? 'bg-status-online' : 'bg-muted-foreground/50'
                              }`}
                            />
                            <p className="truncate font-medium text-foreground">{node.name}</p>
                            <span className="rounded border border-emerald-500/30 bg-emerald-500/10 px-1.5 py-0.5 text-[10px] text-emerald-500">
                              {node.relation === 'self'
                                ? '同账号 Mesh'
                                : node.relation === 'group_peer'
                                  ? '协作群成员'
                                  : '已授权 Mesh'}
                            </span>
                            {isCurrentMesh && (
                              <span className="rounded bg-brand/15 px-1.5 py-0.5 text-[10px] font-medium text-brand">
                                当前接入
                              </span>
                            )}
                            {pingInfo && (
                              <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] tabular-nums text-muted-foreground">
                                {pingInfo.label}
                              </span>
                            )}
                          </div>
                          <p className="truncate font-mono text-[11px] text-muted-foreground">
                            {node.node_id.slice(0, 20)}… · {node.os}/{node.arch}
                          </p>
                        </div>
                        <div className="flex items-center gap-1.5">
                          <button
                            type="button"
                            disabled={pingingMeshId === node.node_id}
                            onClick={() => void handlePingMeshNode(node)}
                            className="inline-flex h-7 items-center gap-1 rounded border border-border bg-card px-2 text-[11px] text-foreground hover:bg-muted disabled:opacity-50"
                          >
                            <Activity size={11} />
                            <span>{pingingMeshId === node.node_id ? '探测中' : 'Ping'}</span>
                          </button>
                          <button
                            type="button"
                            disabled={switchingMeshId === node.node_id}
                            onClick={() => void handleSwitchMeshNode(node)}
                            className="inline-flex h-7 items-center gap-1 rounded border border-brand/40 bg-brand/10 px-2.5 text-[11px] font-medium text-brand hover:bg-brand/15 disabled:opacity-50"
                          >
                            <span>{switchingMeshId === node.node_id ? '接入中…' : 'Mesh 接入'}</span>
                          </button>
                        </div>
                      </div>
                    )
                  })}
                </div>
              )}
            </div>
          )}

          <div className="space-y-2.5 px-4 py-3">
            <div className="flex items-center gap-2">
              <span className="inline-flex size-7 shrink-0 items-center justify-center rounded-md border border-border bg-background text-foreground">
                <Link2 size={14} strokeWidth={1.7} />
              </span>
              <div>
                <p className="text-sm font-normal text-foreground">添加并配对远程主机</p>
                <p className="text-xs text-muted-foreground">
                  粘贴主机电脑生成的 <span className="font-mono">astmora://mesh-pair?...</span>（跨账号）或 <span className="font-mono">astmora://pair?...</span> 链接
                </p>
              </div>
            </div>

            <div className="space-y-2">
              <textarea
                rows={2}
                value={pairUriInput}
                onChange={(e) => setPairUriInput(e.target.value)}
                placeholder="astmora://mesh-pair?hub=...&node=...&code=... 或 astmora://pair?..."
                className="w-full rounded-md border border-border bg-background px-2.5 py-1.5 font-mono text-xs text-foreground outline-none focus:border-brand"
              />
              <div className="flex flex-col gap-2 sm:flex-row">
                <input
                  type="text"
                  value={aliasInput}
                  onChange={(e) => setAliasInput(e.target.value)}
                  placeholder="可选别名（如：家里主机 / 工作室台式机）"
                  className="h-8 min-w-0 flex-1 rounded-md border border-border bg-background px-2.5 text-xs text-foreground outline-none focus:border-brand"
                />
                <button
                  type="button"
                  disabled={pairing || !pairUriInput.trim()}
                  onClick={() => void handleExchangePairUri()}
                  className="inline-flex h-8 shrink-0 items-center justify-center gap-1.5 rounded-md border border-brand/50 bg-brand px-3 text-xs font-medium text-white transition-colors hover:bg-brand/90 disabled:opacity-50"
                >
                  {pairing && <RefreshCw size={12} className="animate-spin" />}
                  <span>{pairing ? '配对中…' : '配对并保存'}</span>
                </button>
              </div>
            </div>
          </div>

          {meshStatus?.status === 'ready' && (
            <div className="space-y-2.5 px-4 py-3">
              <div className="flex items-center justify-between text-xs text-muted-foreground">
                <span>Astmora Mesh 在线发现（{remoteMeshNodes.length} 台）</span>
                <button
                  type="button"
                  onClick={() => void refreshMeshState()}
                  className="inline-flex items-center gap-1 rounded border border-border px-2 py-0.5 text-[11px] text-foreground hover:bg-muted"
                >
                  <RefreshCw size={10} />
                  <span>同步节点</span>
                </button>
              </div>
              {remoteMeshNodes.length === 0 ? (
                <p className="py-1 text-xs text-muted-foreground">
                  当前 Hub 账号下暂无其他在线设备；在另一台电脑或手机登录同一账号即可自动发现。
                </p>
              ) : (
                <div className="space-y-2">
                  {remoteMeshNodes.map((node) => {
                    const pingInfo = meshPingById[node.node_id]
                    const isCurrentMesh = currentSpace.host?.nodeId === node.node_id
                    return (
                      <div
                        key={node.node_id}
                        className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border bg-background p-2.5 text-xs"
                      >
                        <div className="min-w-0 space-y-0.5">
                          <div className="flex flex-wrap items-center gap-1.5">
                            <span
                              className={`size-1.5 rounded-full ${
                                node.online ? 'bg-status-online' : 'bg-muted-foreground/50'
                              }`}
                            />
                            <p className="truncate font-medium text-foreground">{node.name}</p>
                            <span className="rounded border border-emerald-500/30 bg-emerald-500/10 px-1.5 py-0.5 text-[10px] text-emerald-500">
                              {node.relation === 'self'
                                ? '同账号 Mesh'
                                : node.relation === 'group_peer'
                                  ? '协作群成员'
                                  : '已授权 Mesh'}
                            </span>
                            {isCurrentMesh && (
                              <span className="rounded bg-brand/15 px-1.5 py-0.5 text-[10px] font-medium text-brand">
                                当前接入
                              </span>
                            )}
                            {pingInfo && (
                              <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] tabular-nums text-muted-foreground">
                                {pingInfo.label}
                              </span>
                            )}
                          </div>
                          <p className="truncate font-mono text-[11px] text-muted-foreground">
                            {node.node_id.slice(0, 20)}… · {node.os}/{node.arch}
                          </p>
                        </div>
                        <div className="flex items-center gap-1.5">
                          <button
                            type="button"
                            disabled={pingingMeshId === node.node_id}
                            onClick={() => void handlePingMeshNode(node)}
                            className="inline-flex h-7 items-center gap-1 rounded border border-border bg-card px-2 text-[11px] text-foreground hover:bg-muted disabled:opacity-50"
                          >
                            <Activity size={11} />
                            <span>{pingingMeshId === node.node_id ? '探测中' : 'Ping'}</span>
                          </button>
                          <button
                            type="button"
                            disabled={switchingMeshId === node.node_id}
                            onClick={() => void handleSwitchMeshNode(node)}
                            className="inline-flex h-7 items-center gap-1 rounded border border-brand/40 bg-brand/10 px-2.5 text-[11px] font-medium text-brand hover:bg-brand/15 disabled:opacity-50"
                          >
                            <span>{switchingMeshId === node.node_id ? '接入中…' : 'Mesh 接入'}</span>
                          </button>
                        </div>
                      </div>
                    )
                  })}
                </div>
              )}
            </div>
          )}

          <div className="space-y-2.5 px-4 py-3">
            <div className="flex items-center justify-between text-xs text-muted-foreground">
              <span>已保存的远程主机（{savedHosts.length} 台）</span>
              {currentBase && <span className="truncate font-mono">当前：{currentBase}</span>}
            </div>

            {savedHosts.length === 0 ? (
              <p className="py-2 text-xs text-muted-foreground">
                暂无保存的远程主机；在上方粘贴 <span className="font-mono">astmora://pair?...</span> 即可配对并测速接入。
              </p>
            ) : (
              <div className="space-y-2">
                {savedHosts.map((host) => {
                  const isCurrent =
                    currentSpace.isRemote &&
                    Boolean(currentBase) &&
                    (currentSpace.daemonId === host.daemonId ||
                      host.activeUrl === currentBase ||
                      host.endpoints.some((ep) => ep.url === currentBase))
                  return (
                    <div
                      key={host.daemonId}
                      className="space-y-2 rounded-md border border-border bg-background p-3 text-xs"
                    >
                      <div className="min-w-0 space-y-0.5">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <p className="truncate text-sm font-medium text-foreground">{host.name}</p>
                          {isCurrent && (
                            <span className="rounded bg-brand/15 px-1.5 py-0.5 text-[10px] font-medium text-brand">
                              当前接入
                            </span>
                          )}
                          {typeof host.lastLatencyMs === 'number' && (
                            <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] tabular-nums text-muted-foreground">
                              {host.lastLatencyMs} ms
                            </span>
                          )}
                        </div>
                        <p className="truncate font-mono text-[11px] text-muted-foreground">
                          {host.daemonId} · 首选 {host.activeUrl}
                        </p>
                        <p className="truncate text-[11px] text-muted-foreground">
                          候选路由 ({host.endpoints.length})：
                          {host.endpoints.map((ep) => ep.url).join(' · ')}
                        </p>
                      </div>

                      <div className="flex flex-wrap items-center gap-2">
                        <button
                          type="button"
                          disabled={probingHostId === host.id}
                          onClick={() => void handleProbeHost(host)}
                          className="inline-flex h-7 items-center gap-1 rounded border border-border bg-card px-2.5 text-[11px] text-foreground hover:bg-muted disabled:opacity-50"
                        >
                          <Activity size={11} />
                          <span>{probingHostId === host.id ? '测速中…' : '测速'}</span>
                        </button>
                        <button
                          type="button"
                          disabled={switchingHostId === host.id}
                          onClick={() => void handleSwitchHost(host)}
                          className="inline-flex h-7 items-center gap-1 rounded border border-brand/40 bg-brand/10 px-2.5 text-[11px] font-medium text-brand hover:bg-brand/15 disabled:opacity-50"
                        >
                          <span>{switchingHostId === host.id ? '接入中…' : '接入切换'}</span>
                        </button>
                        <button
                          type="button"
                          onClick={() => handleRemoveHost(host)}
                          className="inline-flex h-7 items-center gap-1 rounded border border-destructive/40 bg-destructive/10 px-2.5 text-[11px] text-destructive hover:bg-destructive/15"
                        >
                          <Trash2 size={11} />
                          <span>移除</span>
                        </button>
                      </div>
                    </div>
                  )
                })}
              </div>
            )}
          </div>
        </div>
      )}

      {notice && <p className="text-xs text-status-online">{notice}</p>}
      {error && <p className="text-xs text-destructive">{error}</p>}
    </section>
  )
}
