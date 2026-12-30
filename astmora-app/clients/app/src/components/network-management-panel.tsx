import { Link } from '@tanstack/react-router'
import { Select } from '@/components/ui/select'
import {
  Activity,
  AlertTriangle,
  ArrowRight,
  Check,
  CheckCircle2,
  Copy,
  Globe,
  Loader2,
  Monitor,
  Network,
  Plus,
  Power,
  RefreshCw,
  Router,
  Shield,
  ShieldCheck,
  Terminal,
  Trash2,
  Wifi,
  WifiOff,
  Zap,
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'

import { formatTunBytes } from '@/lib/mesh-addr-utils'
import {
  ApiHttpError,
  createMeshJumpRule,
  deleteMeshJumpRule,
  fetchMeshNetworkStatus,
  fetchMeshStatus,
  isDeviceControlAllowedInContext,
  pingMeshNode,
  probeMeshNetworkTarget,
  setMeshNodeDomain,
  setMeshTunEnabled,
  updateMeshExitNetwork,
  updateMeshJumpRule,
  writeDesktopClipboardText,
  type ExitNetworkPatch,
  type JumpRuleKind,
  type MeshNetworkStatusView,
  type MeshPingReport,
  type MeshStatusView,
} from '@/server-base'

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B'
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`
}

function formatPingBadge(report: MeshPingReport): { direct: boolean; label: string } {
  if (typeof report.path_kind === 'object' && 'Direct' in report.path_kind) {
    return { direct: true, label: `直连 ${report.rtt_ms}ms` }
  }
  return { direct: false, label: `中继 ${report.rtt_ms}ms` }
}

function displayProxyHost(boundAddr: string): string {
  return boundAddr.startsWith('0.0.0.0:') ? `127.0.0.1:${boundAddr.slice('0.0.0.0:'.length)}` : boundAddr
}

function formatHostBadge(status: MeshNetworkStatusView | null): string | null {
  const hostOs = (status?.host_os || '').trim().toLowerCase()
  if (!hostOs) return null
  if (hostOs === 'linux') {
    if (status?.is_root) return 'Linux Root'
    return status?.is_desktop_host === false ? 'Linux 主机' : 'Linux 桌面'
  }
  if (hostOs === 'windows') return 'Windows 桌面'
  if (hostOs === 'macos') return 'macOS 桌面'
  if (hostOs === 'android') return status?.is_root ? 'Android Root' : 'Android'
  if (hostOs === 'harmonyos') return 'HarmonyOS'
  return hostOs
}

function formatSystemProxyBackend(backend?: string | null): string {
  switch ((backend || '').trim().toLowerCase()) {
    case 'gnome':
      return 'GNOME / dconf'
    case 'kde':
      return 'KDE Plasma'
    case 'kde+gnome':
      return 'KDE + GNOME'
    case 'windows':
      return 'Windows WinINet'
    case 'macos':
      return 'macOS networksetup'
    default:
      return backend || '系统代理'
  }
}

const TCP_PRESETS: ReadonlyArray<{ label: string; port: number }> = [
  { label: 'RDP 3389', port: 3389 },
  { label: 'SSH 22', port: 22 },
  { label: 'HTTP 80', port: 80 },
  { label: 'HTTPS 443', port: 443 },
  { label: 'MySQL 3306', port: 3306 },
]

export function NetworkManagementPanel() {
  const controlAllowed = isDeviceControlAllowedInContext()
  const [forbiddenByServer, setForbiddenByServer] = useState(false)
  const [status, setStatus] = useState<MeshNetworkStatusView | null>(null)
  const [meshStatus, setMeshStatus] = useState<MeshStatusView | null>(null)
  const [loading, setLoading] = useState(true)
  const [saving, setSaving] = useState(false)
  const [tunBusy, setTunBusy] = useState(false)
  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')
  const [pollError, setPollError] = useState('')
  const [copiedKey, setCopiedKey] = useState('')

  // Proxy port / bind draft
  const [proxyPortDraft, setProxyPortDraft] = useState('10890')
  const [proxyLanShare, setProxyLanShare] = useState(false)
  const proxyDirtyRef = useRef(false)

  // HubNet private domain draft
  const [domainDraft, setDomainDraft] = useState('')
  const domainDirtyRef = useRef(false)
  const [domainSaving, setDomainSaving] = useState(false)

  // Advertised subnet input
  const [manualSubnetInput, setManualSubnetInput] = useState('')

  // Custom bypass rules editor
  const [excludeText, setExcludeText] = useState('')
  const [excludeDirty, setExcludeDirty] = useState(false)
  const excludeDirtyRef = useRef(false)

  // Per-node live ping readings
  const [pings, setPings] = useState<Record<string, MeshPingReport>>({})
  const [pingingNodeId, setPingingNodeId] = useState('')

  // Jump rule creation form
  const [jumpFormOpen, setJumpFormOpen] = useState(false)
  const [jumpKind, setJumpKind] = useState<JumpRuleKind>('tcp_forward')
  const [jumpNodeId, setJumpNodeId] = useState('')
  const jumpNodeIdRef = useRef('')
  const [jumpName, setJumpName] = useState('')
  const [jumpLocalPort, setJumpLocalPort] = useState('')
  const [jumpLanShare, setJumpLanShare] = useState(false)
  const [jumpRemoteHost, setJumpRemoteHost] = useState('127.0.0.1')
  const [jumpRemotePort, setJumpRemotePort] = useState('3389')
  const [probingJump, setProbingJump] = useState(false)
  const [probeSummary, setProbeSummary] = useState('')
  const [busyJumpId, setBusyJumpId] = useState('')

  // Monotonic request sequence & in-flight mutation count prevent stale 8s polls from reverting mutations.
  const reqSeqRef = useRef(0)
  const mutationInFlightRef = useRef(0)

  const showNotice = useCallback((msg: string) => {
    setNotice(msg)
    setError('')
    window.setTimeout(() => {
      setNotice((cur) => (cur === msg ? '' : cur))
    }, 3200)
  }, [])

  const copyValue = useCallback(
    async (key: string, value: string, label?: string) => {
      const ok = await writeDesktopClipboardText(value)
      if (ok) {
        setCopiedKey(key)
        window.setTimeout(() => {
          setCopiedKey((cur) => (cur === key ? '' : cur))
        }, 1600)
        if (label) showNotice(`已复制 ${label}`)
      }
    },
    [showNotice],
  )

  const syncFormFromStatus = useCallback(
    (
      next: MeshNetworkStatusView,
      opts?: { forceResetText?: boolean; forceResetProxy?: boolean },
    ) => {
      setStatus(next)
      if (opts?.forceResetProxy || !proxyDirtyRef.current) {
        setProxyPortDraft(String(next.config.exit_proxy_port ?? 10890))
        setProxyLanShare(next.config.exit_proxy_bind === '0.0.0.0')
        proxyDirtyRef.current = false
      }
      if (opts?.forceResetText || !excludeDirtyRef.current) {
        setExcludeText((next.config.exclude_routes ?? []).join('\n'))
        excludeDirtyRef.current = false
        setExcludeDirty(false)
      }
      if (!jumpNodeIdRef.current && next.available_exit_nodes.length > 0) {
        const preferred =
          next.available_exit_nodes.find((n) => n.online) ?? next.available_exit_nodes[0]
        if (preferred) {
          jumpNodeIdRef.current = preferred.node_id
          setJumpNodeId(preferred.node_id)
        }
      }
    },
    [],
  )

  const refreshStatus = useCallback(
    async (silent = false) => {
      if (!controlAllowed) {
        setLoading(false)
        return
      }
      const seq = ++reqSeqRef.current
      if (!silent) setLoading(true)
      try {
        const [next, nextMesh] = await Promise.all([
          fetchMeshNetworkStatus(),
          fetchMeshStatus().catch(() => null),
        ])
        if (seq !== reqSeqRef.current || mutationInFlightRef.current > 0) return
        setForbiddenByServer(false)
        setPollError('')
        if (!silent) setError('')
        syncFormFromStatus(next)
        if (nextMesh) {
          setMeshStatus(nextMesh)
          if (!domainDirtyRef.current) {
            setDomainDraft(nextMesh.mesh_domain ?? '')
          }
        }
      } catch (caught) {
        if (seq !== reqSeqRef.current) return
        if (caught instanceof ApiHttpError && caught.status === 403) {
          setForbiddenByServer(true)
        } else {
          const msg = caught instanceof Error ? caught.message : String(caught)
          if (silent) {
            setPollError(msg)
          } else {
            setError(msg)
          }
        }
      } finally {
        if (!silent) setLoading(false)
      }
    },
    [controlAllowed, syncFormFromStatus],
  )

  useEffect(() => {
    void refreshStatus(false)
    const timer = window.setInterval(() => {
      void refreshStatus(true)
    }, 8000)
    return () => window.clearInterval(timer)
  }, [refreshStatus])

  const applyExitPatch = useCallback(
    async (
      patch: ExitNetworkPatch,
      successMsg: string,
      opts?: { forceResetText?: boolean; forceResetProxy?: boolean },
    ) => {
      setSaving(true)
      setError('')
      mutationInFlightRef.current += 1
      try {
        const next = await updateMeshExitNetwork(patch)
        reqSeqRef.current += 1
        setPollError('')
        syncFormFromStatus(next, opts)
        showNotice(successMsg)
      } catch (caught) {
        setError(caught instanceof Error ? caught.message : String(caught))
      } finally {
        mutationInFlightRef.current = Math.max(0, mutationInFlightRef.current - 1)
        setSaving(false)
      }
    },
    [showNotice, syncFormFromStatus],
  )

  const handleToggleTun = async () => {
    const nextEnabled = !(meshStatus?.tun?.running ?? false)
    setTunBusy(true)
    setError('')
    mutationInFlightRef.current += 1
    let ok = false
    try {
      const snap = await setMeshTunEnabled(nextEnabled)
      reqSeqRef.current += 1
      setMeshStatus((prev) => (prev ? { ...prev, tun: snap } : prev))
      showNotice(
        snap.running
          ? `已开启虚拟网卡 ${snap.interface_name}（${snap.mesh_ip || meshStatus?.mesh_ip || ''}/24），同组设备现可通过 10.123.45.x 直接互访。`
          : '已关闭虚拟网卡 (TUN)，恢复免权限用户态组网模式。',
      )
      ok = true
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      mutationInFlightRef.current = Math.max(0, mutationInFlightRef.current - 1)
      setTunBusy(false)
    }
    if (ok) {
      void refreshStatus(true)
    }
  }

  const handleSaveMeshDomain = async (clear = false) => {
    const selfId = (meshStatus?.node_id || status?.self_node_id || '').trim()
    if (!selfId) return
    const value = clear ? null : domainDraft.trim().toLowerCase() || null
    setDomainSaving(true)
    setError('')
    mutationInFlightRef.current += 1
    let ok = false
    try {
      const updated = await setMeshNodeDomain(selfId, value)
      reqSeqRef.current += 1
      const saved = updated.mesh_domain ?? ''
      domainDirtyRef.current = false
      setDomainDraft(saved)
      setMeshStatus((prev) => (prev ? { ...prev, mesh_domain: updated.mesh_domain ?? null } : prev))
      const suffix = (meshStatus?.hubnet?.domain_suffix || 'mora').trim()
      showNotice(
        saved
          ? `已绑定私网域名 ${saved}.${suffix}（支持 *.${saved}.${suffix} 泛解析）`
          : '已解绑本机全局私网域名',
      )
      ok = true
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      mutationInFlightRef.current = Math.max(0, mutationInFlightRef.current - 1)
      setDomainSaving(false)
    }
    if (ok) {
      void refreshStatus(true)
    }
  }

  const handleToggleAdvertiseSubnet = async (cidr: string) => {
    if (!status) return
    const cur = status.config.advertise_routes ?? []
    const exists = cur.includes(cidr)
    const nextRoutes = exists ? cur.filter((item) => item !== cidr) : [...cur, cidr]
    await applyExitPatch(
      { advertise_routes: nextRoutes },
      exists ? `已停止宣告子网 ${cidr}` : `已宣告本机子网 ${cidr}`,
    )
  }

  const handleAddManualSubnet = async () => {
    if (!status) return
    const trimmed = manualSubnetInput.trim()
    if (!trimmed) return
    const cur = status.config.advertise_routes ?? []
    if (cur.includes(trimmed)) {
      setManualSubnetInput('')
      return
    }
    setSaving(true)
    setError('')
    mutationInFlightRef.current += 1
    try {
      const next = await updateMeshExitNetwork({ advertise_routes: [...cur, trimmed] })
      reqSeqRef.current += 1
      setPollError('')
      syncFormFromStatus(next)
      setManualSubnetInput('')
      showNotice(`已宣告本机子网 ${trimmed}`)
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      mutationInFlightRef.current = Math.max(0, mutationInFlightRef.current - 1)
      setSaving(false)
    }
  }

  const handleSaveProxyEndpoint = async () => {
    const parsedPort = Number.parseInt(proxyPortDraft.trim(), 10)
    const port = Number.isFinite(parsedPort) && parsedPort >= 0 && parsedPort <= 65535 ? parsedPort : 10890
    await applyExitPatch(
      {
        exit_proxy_port: port,
        exit_proxy_bind: proxyLanShare ? '0.0.0.0' : '127.0.0.1',
      },
      `已更新本地代理监听配置（${proxyLanShare ? '0.0.0.0' : '127.0.0.1'}:${port || '自动'}）`,
      { forceResetProxy: true },
    )
  }

  const handleSaveExcludeRules = async () => {
    const lines = excludeText
      .split('\n')
      .map((l) => l.trim())
      .filter((l) => l.length > 0)
    await applyExitPatch({ exclude_routes: lines }, '已保存并应用自定义直连分流规则', {
      forceResetText: true,
    })
  }

  const handlePingNode = async (nodeId: string) => {
    setPingingNodeId(nodeId)
    try {
      const report = await pingMeshNode(nodeId)
      setPings((prev) => ({ ...prev, [nodeId]: report }))
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : '测速失败')
    } finally {
      setPingingNodeId('')
    }
  }

  const handleProbeJumpTarget = async () => {
    if (!jumpNodeId) {
      setError('请先选择跳板节点')
      return
    }
    const port = Number.parseInt(jumpRemotePort.trim(), 10)
    if (!jumpRemoteHost.trim() || !Number.isFinite(port) || port < 1 || port > 65535) {
      setError('请填写有效的远端目标地址与端口（1~65535）')
      return
    }
    setProbingJump(true)
    setProbeSummary('')
    setError('')
    try {
      const res = await probeMeshNetworkTarget({
        jump_node_id: jumpNodeId,
        host: jumpRemoteHost.trim(),
        port,
        purpose: 'jump',
      })
      setProbeSummary(
        `连通成功 · ${res.rtt_ms} ms${res.resolved_addr ? `（${res.resolved_addr}）` : ''}`,
      )
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : '连通性探测失败')
    } finally {
      setProbingJump(false)
    }
  }

  const handleCreateJumpRule = async () => {
    if (!jumpNodeId) {
      setError('请选择一个跳板节点')
      return
    }
    const localPortNum = jumpLocalPort.trim()
      ? Number.parseInt(jumpLocalPort.trim(), 10)
      : 0
    if (!Number.isFinite(localPortNum) || localPortNum < 0 || localPortNum > 65535) {
      setError('本地端口需为 0~65535（留空或 0 表示自动分配）')
      return
    }
    let remotePortNum: number | undefined
    if (jumpKind === 'tcp_forward') {
      const p = Number.parseInt(jumpRemotePort.trim(), 10)
      if (!jumpRemoteHost.trim() || !Number.isFinite(p) || p < 1 || p > 65535) {
        setError('TCP 端口转发必须填写有效的远端地址与端口（1~65535）')
        return
      }
      remotePortNum = p
    }
    setSaving(true)
    setError('')
    mutationInFlightRef.current += 1
    try {
      const matched = status?.available_exit_nodes.find((n) => n.node_id === jumpNodeId)
      const next = await createMeshJumpRule({
        name: jumpName.trim() || undefined,
        kind: jumpKind,
        jump_node_id: jumpNodeId,
        jump_node_name: matched?.name,
        local_bind: jumpLanShare ? '0.0.0.0' : '127.0.0.1',
        local_port: localPortNum,
        remote_host: jumpKind === 'tcp_forward' ? jumpRemoteHost.trim() : undefined,
        remote_port: remotePortNum,
        enabled: true,
      })
      reqSeqRef.current += 1
      setPollError('')
      syncFormFromStatus(next)
      setJumpFormOpen(false)
      setJumpName('')
      setJumpLocalPort('')
      setProbeSummary('')
      showNotice(jumpKind === 'tcp_forward' ? '已创建并启动 TCP 端口转发' : '已创建并启动定向跳板代理')
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      mutationInFlightRef.current = Math.max(0, mutationInFlightRef.current - 1)
      setSaving(false)
    }
  }

  const handleToggleJumpRule = async (id: string, enabled: boolean) => {
    setBusyJumpId(id)
    setError('')
    mutationInFlightRef.current += 1
    try {
      const next = await updateMeshJumpRule(id, { enabled })
      reqSeqRef.current += 1
      setPollError('')
      syncFormFromStatus(next)
      showNotice(enabled ? '已启动跳板规则' : '已暂停跳板规则')
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      mutationInFlightRef.current = Math.max(0, mutationInFlightRef.current - 1)
      setBusyJumpId('')
    }
  }

  const handleDeleteJumpRule = async (id: string) => {
    setBusyJumpId(id)
    setError('')
    mutationInFlightRef.current += 1
    try {
      const next = await deleteMeshJumpRule(id)
      reqSeqRef.current += 1
      setPollError('')
      syncFormFromStatus(next)
      showNotice('已删除跳板规则')
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      mutationInFlightRef.current = Math.max(0, mutationInFlightRef.current - 1)
      setBusyJumpId('')
    }
  }

  const cfg = status?.config
  const onlineCandidates = useMemo(
    () => (status?.available_exit_nodes ?? []).filter((n) => n.online),
    [status?.available_exit_nodes],
  )
  const onlineExitServers = useMemo(
    () => onlineCandidates.filter((n) => n.advertise_exit),
    [onlineCandidates],
  )
  const activeRemoteSubnets = useMemo(
    () => (status?.active_subnet_routes ?? []).filter((r) => r.active),
    [status?.active_subnet_routes],
  )
  const exitHealth = status?.exit_health
  const exitHealthByNode = useMemo(() => {
    const map: Record<string, NonNullable<MeshNetworkStatusView['exit_health']>['nodes'][number]> = {}
    for (const node of exitHealth?.nodes ?? []) {
      map[node.node_id] = node
    }
    return map
  }, [exitHealth?.nodes])
  const pinnedMismatch = Boolean(
    cfg?.exit_node_id &&
      status?.effective_exit_node_id &&
      cfg.exit_node_id !== status.effective_exit_node_id,
  )
  const advertisedRoutes = cfg?.advertise_routes ?? []
  const proxyHostPort = status?.proxy_addr ? displayProxyHost(status.proxy_addr) : null
  const socksUrl = proxyHostPort ? `socks5h://${proxyHostPort}` : ''
  const httpUrl = proxyHostPort ? `http://${proxyHostPort}` : ''
  const exportCmd = proxyHostPort
    ? `export HTTP_PROXY=http://${proxyHostPort} HTTPS_PROXY=http://${proxyHostPort} ALL_PROXY=socks5h://${proxyHostPort}`
    : ''
  const hostBadge = formatHostBadge(status)
  const isAndroidHost = status?.host_os === 'android' || status?.host_os === 'harmonyos'
  const showSystemProxyButton = Boolean(status?.system_proxy_supported || status?.system_proxy_active)
  const showTunExitButton = Boolean(
    status?.tun_exit_supported || status?.tun_exit_active || cfg?.tun_exit_enabled,
  )
  const meshReady = Boolean(status?.mesh_ready || meshStatus?.status === 'ready')
  const tun = meshStatus?.tun ?? null
  const tunRunning = Boolean(tun?.running)
  const selfMeshIp = (tun?.mesh_ip || meshStatus?.mesh_ip || '').trim()
  const hubnet = meshStatus?.hubnet
  const hubnetEnabled = Boolean(hubnet?.enabled)
  const hubnetSuffix = (hubnet?.domain_suffix || 'mora').trim()
  const hubnetAllowSelfClaim = Boolean(hubnet?.allow_self_claim_domain)
  const selfMeshDomain = (meshStatus?.mesh_domain || '').trim()
  const selfDeviceSlug = (meshStatus?.device_name || '')
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9-]+/g, '-')
    .replace(/^-+|-+$/g, '')
  const hubnetInboundAllowed = Boolean(cfg?.hubnet_allow_inbound ?? meshStatus?.hubnet_allow_inbound)
  const bannerActive = Boolean(status?.proxy_active || status?.tun_exit_active || tunRunning)
  const errorMessages = Array.from(
    new Set(
      [
        error,
        pollError,
        status?.last_error,
        status?.system_proxy_error,
        status?.tun_exit_error,
        ...(status?.bypass_rule_errors ?? []).map((msg) => `分流规则无效：${msg}`),
      ]
        .map((msg) => (msg || '').trim())
        .filter(Boolean),
    ),
  )

  if (!controlAllowed || forbiddenByServer) {
    return (
      <div className="flex items-start gap-2.5 rounded-xl border border-border bg-muted/30 px-4 py-3 text-xs text-muted-foreground">
        <Shield size={15} className="mt-0.5 shrink-0 text-amber-500" />
        <div className="space-y-0.5">
          <p className="font-medium text-foreground">当前浏览器上下文无权管理网络出口与跳板</p>
          <p>请在本机原生桌面端，或通过局域网同源 / 已登录 Web 访问口令的页面进行网络管理。</p>
        </div>
      </div>
    )
  }

  return (
    <div className="space-y-5">
      {/* Top Status Banner */}
      <section
        className={`rounded-xl border p-4 transition-colors ${
          bannerActive
            ? 'border-emerald-500/35 bg-emerald-500/[0.04]'
            : 'border-border bg-card'
        }`}
      >
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="flex min-w-0 items-start gap-3">
            <div
              className={`flex h-10 w-10 shrink-0 items-center justify-center rounded-xl border ${
                bannerActive
                  ? 'border-emerald-500/40 bg-emerald-500/15 text-emerald-500'
                  : 'border-border bg-muted/50 text-muted-foreground'
              }`}
            >
              <Router size={18} />
            </div>
            <div className="min-w-0 space-y-1">
              <div className="flex flex-wrap items-center gap-2">
                <h2 className="text-sm font-semibold text-foreground">
                  {status?.tun_exit_active && status.effective_exit_node_name
                    ? `Root 透明出口运行中 · 当前出口：${status.effective_exit_node_name}`
                    : status?.system_proxy_active && status.effective_exit_node_name
                      ? `桌面系统代理在线 · 当前出口：${status.effective_exit_node_name}`
                      : status?.proxy_active && status.effective_exit_node_name
                        ? `出口代理在线 · 当前出口：${status.effective_exit_node_name}`
                        : status?.proxy_active
                          ? '本地混合代理在线（内网子网跳板就绪）'
                          : status?.tun_exit_active
                            ? 'Root 透明出口运行中（智能分流就绪）'
                            : tunRunning
                              ? `虚拟网卡运行中（${tun?.interface_name || 'astmora0'}）· 出口代理未启用`
                              : '虚拟网卡与出口代理未启用'}
                </h2>
                {hostBadge && (
                  <span className="rounded-full border border-border bg-muted/60 px-2 py-0.5 text-[10.5px] font-medium text-muted-foreground">
                    {hostBadge}
                  </span>
                )}
                {status?.mesh_ready ? (
                  <span className="inline-flex items-center gap-1 rounded-full bg-emerald-500/15 px-2 py-0.5 text-[10.5px] font-medium text-emerald-600 dark:text-emerald-400">
                    <span className="h-1.5 w-1.5 rounded-full bg-emerald-500" />
                    Mesh 已就绪
                  </span>
                ) : (
                  <span className="inline-flex items-center gap-1 rounded-full bg-amber-500/15 px-2 py-0.5 text-[10.5px] font-medium text-amber-600 dark:text-amber-400">
                    Mesh 未连接
                  </span>
                )}
                {tunRunning && (
                  <span className="rounded-full bg-emerald-500/15 px-2 py-0.5 text-[10.5px] font-medium text-emerald-600 dark:text-emerald-400">
                    虚拟网卡 · {tun?.interface_name || 'astmora0'}
                  </span>
                )}
                {status?.system_proxy_active && (
                  <span className="rounded-full bg-emerald-500/15 px-2 py-0.5 text-[10.5px] font-medium text-emerald-600 dark:text-emerald-400">
                    系统代理接管中
                  </span>
                )}
                {status?.tun_exit_active && (
                  <span className="rounded-full bg-emerald-500/15 px-2 py-0.5 text-[10.5px] font-medium text-emerald-600 dark:text-emerald-400">
                    Root 透明出口
                  </span>
                )}
                {cfg?.advertise_exit && (
                  <span className="rounded-full bg-violet-500/15 px-2 py-0.5 text-[10.5px] font-medium text-violet-600 dark:text-violet-300">
                    本机正在提供出口
                  </span>
                )}
                {activeRemoteSubnets.length > 0 && (
                  <span className="rounded-full bg-sky-500/15 px-2 py-0.5 text-[10.5px] font-medium text-sky-600 dark:text-sky-300">
                    已接入 {activeRemoteSubnets.length} 条远端子网
                  </span>
                )}
              </div>

              <div className="flex flex-wrap items-center gap-3 text-[11px] text-muted-foreground">
                <span>
                  {status?.tun_exit_active
                    ? '已接管系统级出网流量与防污染 DNS，国内与局域网自动直连绕行'
                    : status?.system_proxy_active
                      ? `桌面系统代理已接管（${formatSystemProxyBackend(status.system_proxy_backend)}），浏览器与桌面应用自动走智能分流`
                      : '免 root / 免 TUN，单端口同时支持 SOCKS5（远端防污染解析）与 HTTP/HTTPS 代理'}
                </span>
                {status?.tun_exit_active && status.tun_exit_traffic ? (
                  <span className="font-mono text-foreground/80">
                    TUN 活跃 {status.tun_exit_traffic.active_connections} · ↑
                    {formatBytes(status.tun_exit_traffic.bytes_tx)} / ↓
                    {formatBytes(status.tun_exit_traffic.bytes_rx)}
                  </span>
                ) : (
                  status?.proxy_active && (
                    <span className="font-mono text-foreground/80">
                      活跃 {status.proxy_traffic.active_connections} · ↑
                      {formatBytes(status.proxy_traffic.bytes_tx)} / ↓
                      {formatBytes(status.proxy_traffic.bytes_rx)}
                    </span>
                  )
                )}
              </div>
            </div>
          </div>

          <button
            type="button"
            disabled={loading || saving}
            onClick={() => void refreshStatus(false)}
            className="inline-flex h-8 shrink-0 items-center gap-1.5 rounded-lg border border-border bg-background px-2.5 text-xs font-medium text-foreground transition-colors hover:bg-muted disabled:opacity-50"
          >
            <RefreshCw size={13} className={loading ? 'animate-spin' : ''} />
            刷新状态
          </button>
        </div>

        {status?.proxy_active && proxyHostPort && (
          <div className="mt-3 flex flex-wrap items-center gap-2 border-t border-border/60 pt-3">
            <span className="text-[11px] text-muted-foreground">本地代理地址：</span>
            <button
              type="button"
              onClick={() => void copyValue('socks', socksUrl, 'SOCKS5 地址')}
              className="inline-flex h-7 items-center gap-1.5 rounded-lg border border-border bg-background px-2.5 font-mono text-[11px] text-foreground transition-colors hover:bg-muted"
            >
              {copiedKey === 'socks' ? (
                <Check size={12} className="text-emerald-500" />
              ) : (
                <Copy size={12} className="text-muted-foreground" />
              )}
              {socksUrl}
            </button>
            <button
              type="button"
              onClick={() => void copyValue('http', httpUrl, 'HTTP 代理地址')}
              className="inline-flex h-7 items-center gap-1.5 rounded-lg border border-border bg-background px-2.5 font-mono text-[11px] text-foreground transition-colors hover:bg-muted"
            >
              {copiedKey === 'http' ? (
                <Check size={12} className="text-emerald-500" />
              ) : (
                <Copy size={12} className="text-muted-foreground" />
              )}
              {httpUrl}
            </button>
            <button
              type="button"
              onClick={() => void copyValue('env', exportCmd, '终端环境变量命令')}
              className="inline-flex h-7 items-center gap-1.5 rounded-lg border border-border bg-background px-2.5 text-[11px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
            >
              {copiedKey === 'env' ? (
                <Check size={12} className="text-emerald-500" />
              ) : (
                <Terminal size={12} />
              )}
              复制终端 export 命令
            </button>
          </div>
        )}
      </section>

      {notice && (
        <div className="flex items-center gap-2 rounded-lg border border-emerald-500/35 bg-emerald-500/10 px-3 py-2 text-xs text-emerald-700 dark:text-emerald-300">
          <CheckCircle2 size={14} className="shrink-0" />
          <span>{notice}</span>
        </div>
      )}

      {errorMessages.length > 0 && (
        <div className="flex items-start gap-2 rounded-lg border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-xs text-amber-700 dark:text-amber-300">
          <AlertTriangle size={14} className="mt-0.5 shrink-0" />
          <span>{errorMessages.join(' · ')}</span>
        </div>
      )}

      {/* Card 0: Optional Virtual NIC (TUN) */}
      <section className="space-y-3 rounded-xl border border-border bg-card p-4" aria-label="虚拟网卡 (TUN)">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="flex min-w-0 flex-1 items-start gap-2.5">
            <span
              className={`mt-0.5 inline-flex size-8 shrink-0 items-center justify-center rounded-lg border ${
                tunRunning
                  ? 'border-emerald-500/35 bg-emerald-500/12 text-emerald-600 dark:text-emerald-400'
                  : 'border-border bg-muted/50 text-muted-foreground'
              }`}
            >
              <Globe size={15} />
            </span>
            <div className="min-w-0 space-y-1">
              <div className="flex flex-wrap items-center gap-2">
                <h3 className="text-sm font-semibold text-foreground">虚拟网卡 (TUN)</h3>
                {selfMeshIp && (
                  <button
                    type="button"
                    onClick={() => void copyValue('self-mesh-ip', selfMeshIp, '本机虚拟组网 IP')}
                    title="点击复制本机虚拟组网 IP"
                    className="inline-flex items-center gap-1 rounded bg-brand/12 px-1.5 py-0.5 font-mono text-[11px] font-medium text-brand hover:bg-brand/20 dark:text-brand-bright"
                  >
                    <span>{selfMeshIp}</span>
                    {copiedKey === 'self-mesh-ip' ? <Check size={10} /> : <Copy size={10} />}
                  </button>
                )}
                {tunRunning ? (
                  <span className="rounded-full bg-emerald-500/12 px-2 py-0.5 text-[10.5px] font-medium text-emerald-600 dark:text-emerald-400">
                    运行中 · {tun?.interface_name || 'astmora0'}
                  </span>
                ) : (
                  <span className="rounded-full bg-muted px-2 py-0.5 text-[10.5px] text-muted-foreground">
                    未开启（默认免权限）
                  </span>
                )}
              </div>
              <p className="text-xs text-muted-foreground">
                {tunRunning
                  ? `已绑定 ${selfMeshIp}/24 · 已同步 ${tun?.peer_count ?? 0} 台同组路由 · 发送 ${formatTunBytes(tun?.tx_bytes ?? 0)} / 接收 ${formatTunBytes(tun?.rx_bytes ?? 0)}`
                  : meshReady && selfMeshIp
                    ? '可选功能（需管理员 / root 权限）：开启后可直接使用 10.123.45.x 虚拟组网 IP 进行 SSH / Ping / HTTP 互访，重启不断线。'
                    : '需先在「设备管理」登录账号并开启 Mesh 组网，分配 10.123.45.x 虚拟组网 IP 后即可开启虚拟网卡。'}
              </p>
              {tun?.last_error && !tunRunning && (
                <p
                  className="truncate text-[11px] text-amber-600 dark:text-amber-400"
                  title={tun.last_error}
                >
                  上次启动提示：{tun.last_error}
                </p>
              )}
            </div>
          </div>

          <div className="flex shrink-0 items-center gap-2">
            {(!meshReady || !selfMeshIp) && (
              <Link
                to="/settings"
                search={{ tab: 'devices' }}
                className="inline-flex h-8 items-center rounded-lg border border-border bg-background px-2.5 text-xs font-medium text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
              >
                去设备管理登录组网
              </Link>
            )}
            <button
              type="button"
              disabled={tunBusy || !meshReady || !selfMeshIp}
              onClick={() => void handleToggleTun()}
              className={`inline-flex h-8 shrink-0 items-center gap-1.5 rounded-lg px-3 text-xs font-medium transition-colors disabled:opacity-50 ${
                tunRunning
                  ? 'border border-destructive/35 bg-destructive/10 text-destructive hover:bg-destructive/15'
                  : 'border border-border bg-background text-foreground hover:bg-muted'
              }`}
            >
              {tunBusy ? <Loader2 size={13} className="animate-spin" /> : <Power size={13} />}
              <span>{tunRunning ? '关闭虚拟网卡' : '开启虚拟网卡'}</span>
            </button>
          </div>
        </div>
      </section>

      {/* Card 0.5: HubNet & Private Wildcard Domains */}
      <section className="space-y-3 rounded-xl border border-border bg-card p-4" aria-label="全局私网与私网泛域名">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="space-y-0.5">
            <div className="flex flex-wrap items-center gap-2">
              <h3 className="flex items-center gap-2 text-sm font-semibold text-foreground">
                <Globe size={15} className="text-brand" />
                组网域名与访问权限
              </h3>
              <span
                className={`rounded-full px-2 py-0.5 text-[10.5px] font-medium ${
                  hubnetEnabled
                    ? 'bg-emerald-500/12 text-emerald-600 dark:text-emerald-400'
                    : 'bg-muted text-muted-foreground'
                }`}
              >
                {hubnetEnabled ? `已启用 · *.${hubnetSuffix}` : 'Hub 未启用'}
              </span>
            </div>
            <p className="text-xs text-muted-foreground">
              开启虚拟网卡或本地 Split-DNS 后，全系统浏览器/SSH/服务均可直连个人私网（<code className="font-mono">*.astmora</code>）与全局私网（<code className="font-mono">*.{hubnetSuffix}</code>）多级泛域名，永不泄露到公网 DNS。
            </p>
          </div>

          {selfDeviceSlug && (
            <button
              type="button"
              onClick={() =>
                void copyValue('personal-domain', `${selfDeviceSlug}.astmora`, '个人私网域名')
              }
              title="点击复制个人私网域名（同账号/同组支持 *.多级泛解析）"
              className="inline-flex h-7 items-center gap-1 rounded-lg border border-border bg-muted/40 px-2 font-mono text-[11px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
            >
              <span>*.{selfDeviceSlug}.astmora</span>
              {copiedKey === 'personal-domain' ? (
                <Check size={11} className="text-emerald-500" />
              ) : (
                <Copy size={11} />
              )}
            </button>
          )}
        </div>

        {/* My HubNet Private Domain */}
        <div className="space-y-2 rounded-lg border border-border/70 bg-muted/20 p-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="text-xs font-medium text-foreground">本机全局私网域名</div>
            {selfMeshDomain && (
              <button
                type="button"
                onClick={() =>
                  void copyValue(
                    'hubnet-domain',
                    `${selfMeshDomain}.${hubnetSuffix}`,
                    '全局私网域名',
                  )
                }
                className="inline-flex items-center gap-1 rounded bg-brand/12 px-2 py-0.5 font-mono text-[11px] font-medium text-brand hover:bg-brand/20 dark:text-brand-bright"
              >
                <span>
                  {selfMeshDomain}.{hubnetSuffix} · *.{selfMeshDomain}.{hubnetSuffix}
                </span>
                {copiedKey === 'hubnet-domain' ? <Check size={10} /> : <Copy size={10} />}
              </button>
            )}
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <div className="flex min-w-[200px] flex-1 items-center overflow-hidden rounded-lg border border-border bg-background focus-within:border-brand">
              <input
                type="text"
                value={domainDraft}
                disabled={domainSaving || !meshReady || !hubnetEnabled || !hubnetAllowSelfClaim}
                onChange={(e) => {
                  domainDirtyRef.current = true
                  setDomainDraft(e.target.value)
                }}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') {
                    e.preventDefault()
                    void handleSaveMeshDomain(false)
                  }
                }}
                placeholder="例如：home-server（3~32 位小写字母/数字/-）"
                className="h-8 w-full bg-transparent px-2.5 font-mono text-xs text-foreground outline-none placeholder:font-sans placeholder:text-muted-foreground/70 disabled:opacity-50"
              />
              <span className="shrink-0 border-l border-border bg-muted/40 px-2.5 py-1.5 font-mono text-xs text-muted-foreground">
                .{hubnetSuffix}
              </span>
            </div>

            <button
              type="button"
              disabled={
                domainSaving ||
                !meshReady ||
                !hubnetEnabled ||
                !hubnetAllowSelfClaim ||
                domainDraft.trim().toLowerCase() === selfMeshDomain
              }
              onClick={() => void handleSaveMeshDomain(false)}
              className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-brand px-3 text-xs font-medium text-brand-foreground transition-colors hover:bg-brand/90 disabled:opacity-50"
            >
              {domainSaving ? <Loader2 size={12} className="animate-spin" /> : <Check size={12} />}
              保存域名
            </button>

            {selfMeshDomain && hubnetAllowSelfClaim && (
              <button
                type="button"
                disabled={domainSaving || !meshReady || !hubnetEnabled}
                onClick={() => void handleSaveMeshDomain(true)}
                className="inline-flex h-8 items-center rounded-lg border border-border bg-background px-2.5 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-50"
              >
                解绑
              </button>
            )}
          </div>

          {!hubnetEnabled ? (
            <p className="text-[11px] text-muted-foreground">
              当前 Hub 尚未启用全局私网（HubNet），仅支持同账号/同组的个人私网 <code className="font-mono">*.astmora</code>。
            </p>
          ) : !hubnetAllowSelfClaim ? (
            <p className="text-[11px] text-muted-foreground">
              当前 Hub 已关闭设备自助认领域名，请由管理员在 Hub 控制台统一分配。
            </p>
          ) : (
            <p className="text-[11px] text-muted-foreground">
              全 Hub 唯一，支持任意级子域名（如 <code className="font-mono">api.v2.{selfMeshDomain || 'my-node'}.{hubnetSuffix}</code>）均指向本机虚拟 IP。
            </p>
          )}
        </div>

        {/* HubNet Inbound Privacy Toggle */}
        <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border/70 bg-muted/25 px-3 py-2 text-xs">
          <div className="min-w-0 flex-1">
            <div className="font-medium text-foreground">
              允许组网成员访问本机开放的应用
            </div>
            <div className="text-[11px] text-muted-foreground">
              {hubnetInboundAllowed
                ? '已开启：其他组网成员可通过本机域名访问你主动开放的在线应用（工作台、AI、本地文件与凭证库全程隔离）。'
                : '默认关闭（推荐个人设备）：本机可自由访问其他成员开放的在线应用；其他账号无法主动连入本机。'}
            </div>
          </div>
          <button
            type="button"
            disabled={saving || !cfg}
            onClick={() =>
              void applyExitPatch(
                { hubnet_allow_inbound: !hubnetInboundAllowed },
                !hubnetInboundAllowed
                  ? '已开启「允许组网成员访问本机开放的应用」'
                  : '已关闭其他成员入站访问（仅允许本机向外访问）',
              )
            }
            className={`h-7 shrink-0 rounded-lg px-2.5 text-[11px] font-medium transition-colors disabled:opacity-50 ${
              hubnetInboundAllowed
                ? 'bg-emerald-600 text-white hover:bg-emerald-500'
                : 'border border-border bg-background text-muted-foreground hover:text-foreground'
            }`}
          >
            {hubnetInboundAllowed ? '已允许访问' : '仅访问外部（已隐藏）'}
          </button>
        </div>
      </section>

      {/* Card 1: This Host as Exit Node & Subnet Router */}
      <section className="space-y-3.5 rounded-xl border border-border bg-card p-4">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="space-y-0.5">
            <h3 className="flex items-center gap-2 text-sm font-semibold text-foreground">
              <ShieldCheck size={15} className="text-brand" />
              本机作为出口节点与内网跳板（Exit &amp; Subnet Server）
            </h3>
            <p className="text-xs text-muted-foreground">
              开启后，同账号或同 Mesh 分组的可信设备可通过本机加密 QUIC 隧道出网，或访问本机宣告的局域网段。
            </p>
          </div>

          <button
            type="button"
            disabled={saving || !cfg}
            onClick={() =>
              void applyExitPatch(
                { advertise_exit: !cfg?.advertise_exit },
                !cfg?.advertise_exit ? '已开启本机出口服务并向 Mesh 全网通告' : '已关闭本机出口服务',
              )
            }
            className={`inline-flex h-8 items-center gap-1.5 rounded-lg px-3 text-xs font-medium transition-colors disabled:opacity-50 ${
              cfg?.advertise_exit
                ? 'bg-emerald-600 text-white hover:bg-emerald-500'
                : 'border border-border bg-background text-foreground hover:bg-muted'
            }`}
          >
            <Power size={13} />
            {cfg?.advertise_exit ? '出口服务已开启（点击关闭）' : '开启本机作为出口'}
          </button>
        </div>

        <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border/70 bg-muted/25 px-3 py-2 text-xs">
          <div>
            <div className="font-medium text-foreground">允许可信设备经本机跳板访问内网（Jump LAN）</div>
            <div className="text-[11px] text-muted-foreground">
              仅限同账号 / 同 Mesh 分组设备，允许其建立端口转发或定向代理访问本机及所在局域网。
            </div>
          </div>
          <button
            type="button"
            disabled={saving || !cfg}
            onClick={() =>
              void applyExitPatch(
                { allow_jump_lan: !cfg?.allow_jump_lan },
                !cfg?.allow_jump_lan ? '已允许可信设备经本机内网跳板' : '已关闭本机内网跳板转发',
              )
            }
            className={`h-7 rounded-lg px-2.5 text-[11px] font-medium transition-colors ${
              cfg?.allow_jump_lan
                ? 'bg-brand text-brand-foreground'
                : 'border border-border bg-background text-muted-foreground hover:text-foreground'
            }`}
          >
            {cfg?.allow_jump_lan ? '已允许' : '已关闭'}
          </button>
        </div>

        {/* Advertise Local Subnets */}
        <div className="space-y-2 rounded-lg border border-border/70 bg-muted/20 p-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <div className="text-xs font-medium text-foreground">宣告本机局域网网段（子网跳板）</div>
              <div className="text-[11px] text-muted-foreground">
                其他设备开启本地代理后，访问以下网段会自动经本机转发，无需逐个配置端口映射。
              </div>
            </div>
            {(status?.inbound_traffic.total_connections ?? 0) > 0 && (
              <span className="rounded-md bg-muted px-2 py-0.5 font-mono text-[10.5px] text-muted-foreground">
                入站服务：活跃 {status?.inbound_traffic.active_connections} · 累计{' '}
                {formatBytes(
                  (status?.inbound_traffic.bytes_tx ?? 0) +
                    (status?.inbound_traffic.bytes_rx ?? 0),
                )}
              </span>
            )}
          </div>

          {(status?.local_physical_subnets.length ?? 0) > 0 && (
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="text-[11px] text-muted-foreground">检测到本机网段：</span>
              {status!.local_physical_subnets.map((cidr) => {
                const active = advertisedRoutes.includes(cidr)
                return (
                  <button
                    key={cidr}
                    type="button"
                    disabled={saving}
                    onClick={() => void handleToggleAdvertiseSubnet(cidr)}
                    className={`inline-flex h-6 items-center gap-1 rounded-md border px-2 font-mono text-[11px] transition-colors ${
                      active
                        ? 'border-emerald-500/45 bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                        : 'border-border bg-background text-muted-foreground hover:border-brand/50 hover:text-foreground'
                    }`}
                  >
                    {active ? <Check size={11} /> : <Plus size={11} />}
                    {cidr}
                  </button>
                )
              })}
            </div>
          )}

          {advertisedRoutes.length > 0 && (
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="text-[11px] text-muted-foreground">已宣告：</span>
              {advertisedRoutes.map((cidr) => (
                <span
                  key={cidr}
                  className="inline-flex items-center gap-1 rounded-md border border-emerald-500/35 bg-emerald-500/10 px-2 py-0.5 font-mono text-[11px] text-emerald-700 dark:text-emerald-300"
                >
                  {cidr}
                  <button
                    type="button"
                    disabled={saving}
                    onClick={() => void handleToggleAdvertiseSubnet(cidr)}
                    className="ml-0.5 opacity-70 hover:opacity-100"
                    title="取消宣告"
                  >
                    ×
                  </button>
                </span>
              ))}
            </div>
          )}

          <div className="flex flex-wrap items-center gap-2 pt-0.5">
            <input
              type="text"
              value={manualSubnetInput}
              onChange={(e) => setManualSubnetInput(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') {
                  e.preventDefault()
                  void handleAddManualSubnet()
                }
              }}
              placeholder="手动输入 IPv4 网段，如 192.168.2.0/24"
              className="h-7 min-w-[220px] flex-1 rounded-lg border border-border bg-background px-2.5 font-mono text-xs text-foreground placeholder:text-muted-foreground focus:border-brand focus:outline-none"
            />
            <button
              type="button"
              disabled={saving || !manualSubnetInput.trim()}
              onClick={() => void handleAddManualSubnet()}
              className="inline-flex h-7 items-center gap-1 rounded-lg border border-border bg-background px-2.5 text-xs font-medium text-foreground hover:bg-muted disabled:opacity-40"
            >
              <Plus size={12} />
              宣告网段
            </button>
          </div>
        </div>
      </section>

      {/* Card 2: Exit Proxy Client & Target Exit Node Selection */}
      <section className="space-y-4 rounded-xl border border-border bg-card p-4">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="space-y-0.5">
            <h3 className="flex items-center gap-2 text-sm font-semibold text-foreground">
              <Zap size={15} className="text-brand" />
              出口代理与目标出口节点（Exit Client）
            </h3>
            <p className="text-xs text-muted-foreground">
              {status?.system_proxy_supported && !status?.tun_exit_supported
                ? '开启本机 SOCKS5 / HTTP 混合代理，支持桌面一键设置系统代理与掉线自动故障切换。'
                : status?.tun_exit_supported
                  ? '选择首选出口节点，支持 Root 透明接管与本地 SOCKS5 / HTTP 混合代理（支持掉线自动故障切换与远端子网直通）。'
                  : '开启本机 SOCKS5 / HTTP 混合代理，选择首选出口节点（支持掉线自动故障切换与远端子网直通）。'}
            </p>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            {showSystemProxyButton && (
              <button
                type="button"
                disabled={saving || !cfg}
                onClick={() =>
                  void applyExitPatch(
                    { system_proxy_enabled: !cfg?.system_proxy_enabled },
                    !cfg?.system_proxy_enabled
                      ? '已一键开启桌面系统代理（关闭或退出时自动还原）'
                      : '已关闭并还原桌面系统代理',
                  )
                }
                className={`inline-flex h-8 items-center gap-1.5 rounded-lg px-3 text-xs font-medium transition-colors disabled:opacity-50 ${
                  status?.system_proxy_active || cfg?.system_proxy_enabled
                    ? 'bg-emerald-600 text-white hover:bg-emerald-500'
                    : 'border border-border bg-background text-foreground hover:bg-muted'
                }`}
              >
                <Monitor size={13} />
                {status?.system_proxy_active
                  ? '系统代理已开启（点击关闭）'
                  : '一键开启系统代理'}
              </button>
            )}

            {showTunExitButton && (
              <button
                type="button"
                disabled={saving || !cfg}
                onClick={() =>
                  void applyExitPatch(
                    { tun_exit_enabled: !cfg?.tun_exit_enabled },
                    !cfg?.tun_exit_enabled
                      ? isAndroidHost
                        ? '已开启 Root 透明出口接管（免占 VPN 槽位）'
                        : '已开启 Linux Root 透明出口接管（全机智能分流）'
                      : '已关闭 Root 透明出口接管',
                  )
                }
                className={`inline-flex h-8 items-center gap-1.5 rounded-lg px-3 text-xs font-medium transition-colors disabled:opacity-50 ${
                  status?.tun_exit_active || cfg?.tun_exit_enabled
                    ? 'bg-emerald-600 text-white hover:bg-emerald-500'
                    : 'border border-border bg-background text-foreground hover:bg-muted'
                }`}
              >
                <Zap size={13} />
                {status?.tun_exit_active
                  ? 'Root 透明出口运行中（点击关闭）'
                  : '开启 Root 透明出口'}
              </button>
            )}

            <button
              type="button"
              disabled={saving || !cfg}
              onClick={() =>
                void applyExitPatch(
                  { exit_proxy_enabled: !cfg?.exit_proxy_enabled },
                  !cfg?.exit_proxy_enabled
                    ? '已启动本地出口/子网混合代理'
                    : cfg?.system_proxy_enabled
                      ? '已关闭本地混合代理并同步还原系统代理'
                      : '已关闭本地混合代理',
                )
              }
              className={`inline-flex h-8 items-center gap-1.5 rounded-lg px-3 text-xs font-medium transition-colors disabled:opacity-50 ${
                cfg?.exit_proxy_enabled
                  ? 'bg-emerald-600 text-white hover:bg-emerald-500'
                  : 'border border-border bg-background text-foreground hover:bg-muted'
              }`}
            >
              <Globe size={13} />
              {cfg?.exit_proxy_enabled ? '本地代理已开启（点击关闭）' : '开启本地混合代理'}
            </button>
          </div>
        </div>

        {(status?.system_proxy_active || status?.tun_exit_active) && (
          <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-emerald-500/30 bg-emerald-500/[0.06] px-3 py-2 text-[11px] text-emerald-700 dark:text-emerald-300">
            {status?.tun_exit_active ? (
              <>
                <span>
                  Root 透明出口已接管：内核策略路由 + 防污染 Split DNS，已自动绕行局域网与中国大陆 IP。
                </span>
                {status.tun_exit_traffic && (
                  <span className="font-mono">
                    活跃 {status.tun_exit_traffic.active_connections} · ↑
                    {formatBytes(status.tun_exit_traffic.bytes_tx)} / ↓
                    {formatBytes(status.tun_exit_traffic.bytes_rx)}
                  </span>
                )}
              </>
            ) : (
              <span>
                桌面系统代理已接管（{formatSystemProxyBackend(status?.system_proxy_backend)}
                {proxyHostPort ? ` → ${proxyHostPort}` : ''}），关闭开关或退出程序时将自动还原原系统设置。
              </span>
            )}
          </div>
        )}

        {/* Local Proxy Bind Settings */}
        <div className="grid gap-2.5 sm:grid-cols-2">
          <div className="flex flex-wrap items-center gap-2 rounded-lg border border-border/70 bg-muted/20 px-3 py-2 text-xs">
            <span className="text-muted-foreground">本地端口</span>
            <input
              type="number"
              min={0}
              max={65535}
              value={proxyPortDraft}
              onChange={(e) => {
                proxyDirtyRef.current = true
                setProxyPortDraft(e.target.value)
              }}
              className="h-7 w-24 rounded-md border border-border bg-background px-2 font-mono text-xs text-foreground focus:border-brand focus:outline-none"
            />
            <label className="inline-flex cursor-pointer items-center gap-1.5 text-[11px] text-muted-foreground">
              <input
                type="checkbox"
                checked={proxyLanShare}
                onChange={(e) => {
                  proxyDirtyRef.current = true
                  setProxyLanShare(e.target.checked)
                }}
                className="rounded border-border"
              />
              局域网共享 (0.0.0.0)
            </label>
            <button
              type="button"
              disabled={saving}
              onClick={() => void handleSaveProxyEndpoint()}
              className="ml-auto h-7 rounded-md border border-border bg-background px-2.5 text-[11px] font-medium text-foreground hover:bg-muted disabled:opacity-40"
            >
              应用
            </button>
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border/70 bg-muted/20 px-3 py-2 text-xs">
            <div className="flex items-center gap-3">
              <label className="inline-flex cursor-pointer items-center gap-1.5 text-foreground">
                <input
                  type="checkbox"
                  checked={Boolean(cfg?.auto_select_exit)}
                  disabled={saving || !cfg}
                  onChange={() =>
                    void applyExitPatch(
                      { auto_select_exit: !cfg?.auto_select_exit },
                      !cfg?.auto_select_exit ? '已开启自动故障切换' : '已关闭自动故障切换',
                    )
                  }
                />
                <span>自动故障切换</span>
              </label>
              <label className="inline-flex cursor-pointer items-center gap-1.5 text-foreground">
                <input
                  type="checkbox"
                  checked={Boolean(cfg?.exit_health_failover ?? true)}
                  disabled={saving || !cfg || !cfg?.auto_select_exit}
                  onChange={() =>
                    void applyExitPatch(
                      { exit_health_failover: !(cfg?.exit_health_failover ?? true) },
                      !(cfg?.exit_health_failover ?? true)
                        ? '已开启健康度故障转移'
                        : '已关闭健康度故障转移',
                    )
                  }
                />
                <span title="周期探测首选出口节点：连续失败或 RTT 持续超阈值才降级到其他在线出口节点，并带冷却防抖">
                  健康度故障转移
                </span>
              </label>
              <label className="inline-flex cursor-pointer items-center gap-1.5 text-foreground">
                <input
                  type="checkbox"
                  checked={Boolean(cfg?.accept_routes)}
                  disabled={saving || !cfg}
                  onChange={() =>
                    void applyExitPatch(
                      { accept_routes: !cfg?.accept_routes },
                      !cfg?.accept_routes ? '已启用远端子网自动接入' : '已关闭远端子网接入',
                    )
                  }
                />
                <span>接入远端子网</span>
              </label>
            </div>
            {cfg?.exit_node_id && (
              <button
                type="button"
                disabled={saving}
                onClick={() =>
                  void applyExitPatch({ exit_node_id: null }, '已清除固定首选出口，恢复自动选择')
                }
                className="text-[11px] text-muted-foreground hover:text-foreground"
              >
                清除固定出口
              </button>
            )}
          </div>
        </div>

        {/* Available Exit Nodes Grid */}
        <div className="space-y-2">
          <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
            <span className="font-medium text-foreground">
              Mesh 节点与出口状态（已开启出口 {onlineExitServers.length} / 在线{' '}
              {onlineCandidates.length} / 总计 {status?.available_exit_nodes.length ?? 0}）
            </span>
            {exitHealth && (
              <span className="text-[11px] text-muted-foreground">
                健康探测 {exitHealth.probe_interval_secs}s · RTT 阈值 {exitHealth.rtt_threshold_ms}ms
                {exitHealth.failover_enabled ? '' : ' · 故障转移已关闭'}
              </span>
            )}
          </div>

          {exitHealth?.degraded && (
            <div className="flex items-start gap-2 rounded-lg border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-[11px] text-amber-700 dark:text-amber-300">
              <AlertTriangle size={13} className="mt-0.5 shrink-0" />
              <div className="space-y-0.5">
                <div className="font-medium">
                  首选出口节点已降级，当前出口：{status?.effective_exit_node_name || '无'}
                </div>
                <div>{exitHealth.degraded_reason}</div>
                <div className="text-[10.5px] opacity-80">
                  冷却 {exitHealth.cooldown_secs}s 且连续 {exitHealth.recover_good_probes}{' '}
                  次探测正常后自动恢复首选节点
                </div>
              </div>
            </div>
          )}
          {!exitHealth?.degraded && pinnedMismatch && (
            <div className="flex items-start gap-2 rounded-lg border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-[11px] text-amber-700 dark:text-amber-300">
              <AlertTriangle size={13} className="mt-0.5 shrink-0" />
              <div>
                固定首选出口与当前生效出口不一致（当前：
                {status?.effective_exit_node_name || status?.effective_exit_node_id || '无'}）
              </div>
            </div>
          )}

          {!status || status.available_exit_nodes.length === 0 ? (
            <div className="rounded-lg border border-dashed border-border px-4 py-5 text-center text-xs text-muted-foreground">
              当前没有其他同账号或同分组的 Mesh 节点。请先在「设备管理」加入同一 Mesh 分组。
            </div>
          ) : (
            <div className="grid gap-2 sm:grid-cols-2">
              {status.available_exit_nodes.map((node) => {
                const isPinned = cfg?.exit_node_id === node.node_id
                const pingInfo = pings[node.node_id] ? formatPingBadge(pings[node.node_id]) : null
                return (
                  <div
                    key={node.node_id}
                    className={`flex items-center justify-between gap-2 rounded-lg border px-3 py-2.5 transition-all ${
                      node.active
                        ? 'border-emerald-500/55 bg-emerald-500/[0.08] ring-1 ring-emerald-500/25'
                        : isPinned
                          ? 'border-brand/55 bg-brand/[0.05]'
                          : 'border-border/80 bg-background hover:border-brand/40'
                    }`}
                  >
                    <button
                      type="button"
                      disabled={saving}
                      onClick={() =>
                        void applyExitPatch(
                          {
                            exit_node_id: node.node_id,
                            ...(node.advertise_exit &&
                            !cfg?.exit_proxy_enabled &&
                            !cfg?.tun_exit_enabled
                              ? { exit_proxy_enabled: true }
                              : {}),
                          },
                          node.advertise_exit
                            ? `已选择出口节点：${node.name}`
                            : `已设为首选节点：${node.name}（请先在该机开启「作为出口节点」）`,
                        )
                      }
                      className="min-w-0 flex-1 text-left"
                    >
                      <div className="flex items-center gap-1.5">
                        {node.online ? (
                          <Wifi size={13} className="shrink-0 text-emerald-500" />
                        ) : (
                          <WifiOff size={13} className="shrink-0 text-muted-foreground" />
                        )}
                        <span className="truncate text-xs font-semibold text-foreground">
                          {node.name}
                        </span>
                        <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
                          {node.os || 'mesh'}
                        </span>
                        {node.active && (
                          <span className="rounded-full bg-emerald-600 px-1.5 py-0.5 text-[10px] font-medium text-white">
                            出口使用中
                          </span>
                        )}
                        {!node.active && isPinned && (
                          <span className="rounded-full bg-muted px-1.5 py-0.5 text-[10px] text-foreground">
                            首选
                          </span>
                        )}
                      </div>

                      <div className="mt-1 flex flex-wrap items-center gap-1.5 text-[11px] text-muted-foreground">
                        <span
                          className={
                            node.advertise_exit
                              ? 'text-emerald-600 dark:text-emerald-400'
                              : 'text-muted-foreground'
                          }
                        >
                          {node.advertise_exit ? '出口就绪' : '未开启出口'}
                        </span>
                        {node.mesh_ip && (
                          <>
                            <span>·</span>
                            <span
                              className="font-mono text-[10.5px] text-foreground/80"
                              title="Hub 分配的组网虚拟 IP"
                            >
                              组网 IP {node.mesh_ip}
                            </span>
                          </>
                        )}
                        {node.advertise_routes.length > 0 && (
                          <>
                            <span>·</span>
                            <span className="font-mono text-[10.5px] text-sky-600 dark:text-sky-400">
                              子网 {node.advertise_routes.join(', ')}
                            </span>
                          </>
                        )}
                        {pingInfo && (
                          <>
                            <span>·</span>
                            <span
                              className={`font-mono text-[10.5px] ${
                                pingInfo.direct
                                  ? 'text-emerald-600 dark:text-emerald-400'
                                  : 'text-sky-600 dark:text-sky-400'
                              }`}
                            >
                              {pingInfo.label}
                            </span>
                          </>
                        )}
                        {exitHealthByNode[node.node_id] && (
                          <>
                            <span>·</span>
                            <span
                              className={`font-mono text-[10.5px] ${
                                exitHealthByNode[node.node_id].ok
                                  ? 'text-muted-foreground'
                                  : 'text-amber-600 dark:text-amber-400'
                              }`}
                              title={
                                exitHealthByNode[node.node_id].error ??
                                '后台出口健康探测（最近一次）'
                              }
                            >
                              {exitHealthByNode[node.node_id].ok
                                ? `探测 ${exitHealthByNode[node.node_id].rtt_ms ?? '-'}ms`
                                : '探测失败'}
                            </span>
                          </>
                        )}
                      </div>
                    </button>

                    {node.online && (
                      <button
                        type="button"
                        disabled={pingingNodeId === node.node_id}
                        onClick={() => void handlePingNode(node.node_id)}
                        title="探测当前直连/中继延迟"
                        className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md border border-border bg-muted/40 px-2 text-[10.5px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-50"
                      >
                        {pingingNodeId === node.node_id ? (
                          <Loader2 size={11} className="animate-spin" />
                        ) : (
                          <Activity size={11} />
                        )}
                        测速
                      </button>
                    )}
                  </div>
                )
              })}
            </div>
          )}
        </div>

        {/* Active Remote Subnet Routes */}
        {(status?.active_subnet_routes.length ?? 0) > 0 && (
          <div className="space-y-1.5 border-t border-border/60 pt-3">
            <div className="text-xs font-medium text-foreground">发现的远端内网子网（经本地代理自动路由）</div>
            <div className="flex flex-wrap gap-1.5">
              {status!.active_subnet_routes.map((route) => (
                <span
                  key={`${route.node_id}-${route.cidr}`}
                  className={`inline-flex items-center gap-1.5 rounded-md border px-2 py-1 font-mono text-[11px] ${
                    route.active
                      ? 'border-sky-500/35 bg-sky-500/10 text-sky-700 dark:text-sky-300'
                      : 'border-amber-500/35 bg-amber-500/10 text-amber-700 dark:text-amber-300'
                  }`}
                >
                  <span>{route.cidr}</span>
                  <ArrowRight size={10} className="opacity-60" />
                  <span className="font-sans">{route.node_name}</span>
                  {route.skipped_local_conflict && (
                    <span className="font-sans text-[10px]">（与本机网段冲突已跳过）</span>
                  )}
                </span>
              ))}
            </div>
          </div>
        )}
      </section>

      {/* Card 3: Split Routing & Bypass Policy */}
      <section className="space-y-3.5 rounded-xl border border-border bg-card p-4">
        <div className="space-y-0.5">
          <h3 className="flex items-center gap-2 text-sm font-semibold text-foreground">
            <Network size={15} className="text-brand" />
            智能分流与直连绕行策略（Bypass Policy）
          </h3>
          <p className="text-xs text-muted-foreground">
            智能分流规则：本地局域网、中国大陆 IP（6,217 条 geoip:cn）及自定义规则本地直连，海外域名交由出口节点远端解析防 DNS 污染。
          </p>
        </div>

        <div className="grid gap-2.5 sm:grid-cols-2">
          <div className="flex items-center justify-between gap-3 rounded-lg border border-border/70 bg-muted/20 px-3 py-2.5">
            <div>
              <div className="text-xs font-medium text-foreground">绕行本地局域网与私网</div>
              <div className="text-[11px] text-muted-foreground">
                192.168/16、10/8、172.16/12 本地直连（远端已宣告子网仍优先走跳板）
              </div>
            </div>
            <button
              type="button"
              disabled={saving || !cfg}
              onClick={() =>
                void applyExitPatch(
                  { bypass_lan: !cfg?.bypass_lan },
                  !cfg?.bypass_lan ? '已开启本地局域网直连绕行' : '已关闭本地局域网绕行',
                )
              }
              className={`h-7 shrink-0 rounded-lg px-2.5 text-[11px] font-medium transition-colors ${
                cfg?.bypass_lan
                  ? 'bg-brand text-brand-foreground'
                  : 'border border-border bg-background text-muted-foreground hover:text-foreground'
              }`}
            >
              {cfg?.bypass_lan ? '已开启' : '已关闭'}
            </button>
          </div>

          <div className="flex items-center justify-between gap-3 rounded-lg border border-border/70 bg-muted/20 px-3 py-2.5">
            <div>
              <div className="text-xs font-medium text-foreground">绕行中国大陆 IP（geoip:cn）</div>
              <div className="text-[11px] text-muted-foreground">
                国内网站与 IP 本地直连，海外域名自动交由出口节点解析出网
              </div>
            </div>
            <button
              type="button"
              disabled={saving || !cfg}
              onClick={() =>
                void applyExitPatch(
                  { bypass_china_ips: !cfg?.bypass_china_ips },
                  !cfg?.bypass_china_ips
                    ? '已开启中国大陆 IP 分流直连'
                    : '已关闭大陆分流（全部公网流量走出口）',
                )
              }
              className={`h-7 shrink-0 rounded-lg px-2.5 text-[11px] font-medium transition-colors ${
                cfg?.bypass_china_ips
                  ? 'bg-brand text-brand-foreground'
                  : 'border border-border bg-background text-muted-foreground hover:text-foreground'
              }`}
            >
              {cfg?.bypass_china_ips ? '已开启' : '已关闭'}
            </button>
          </div>
        </div>

        <div className="space-y-2">
          <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
            <label htmlFor="mesh-exit-exclude-rules" className="font-medium text-foreground">
              自定义直连排除规则（每行一条）
            </label>
            <span className="text-[11px] text-muted-foreground">
              支持 CIDR、<code className="font-mono">IP-CIDR,x,DIRECT</code>、
              <code className="font-mono">DOMAIN-SUFFIX,x,DIRECT</code>、<code className="font-mono">ip:x</code>
            </span>
          </div>
          <textarea
            id="mesh-exit-exclude-rules"
            rows={4}
            value={excludeText}
            onChange={(e) => {
              excludeDirtyRef.current = true
              setExcludeText(e.target.value)
              setExcludeDirty(true)
            }}
            placeholder={
              '# 示例（# 开头为注释）：\n203.0.114.0/24\nIP-CIDR,198.51.101.0/24,DIRECT\nDOMAIN-SUFFIX,corp.example.com,DIRECT'
            }
            className="w-full rounded-lg border border-border bg-background p-2.5 font-mono text-xs text-foreground placeholder:text-muted-foreground focus:border-brand focus:outline-none"
          />
          <div className="flex justify-end">
            <button
              type="button"
              disabled={saving || !excludeDirty}
              onClick={() => void handleSaveExcludeRules()}
              className="inline-flex h-7 items-center gap-1.5 rounded-lg bg-brand px-3 text-xs font-medium text-brand-foreground hover:opacity-90 disabled:opacity-40"
            >
              {saving && <Loader2 size={12} className="animate-spin" />}
              保存分流规则
            </button>
          </div>
        </div>
      </section>

      {/* Card 4: Dedicated Jump Rules & TCP Port Forwards */}
      <section className="space-y-3.5 rounded-xl border border-border bg-card p-4">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="space-y-0.5">
            <h3 className="flex items-center gap-2 text-sm font-semibold text-foreground">
              <ArrowRight size={15} className="text-brand" />
              内网跳板与端口转发（Jump Forwards）
            </h3>
            <p className="text-xs text-muted-foreground">
              经由任意在线 Mesh 节点将远端内网端口（RDP / SSH / 数据库 / 后台）映射到本地，或为指定节点开出独立内网 SOCKS5/HTTP 跳板代理。
            </p>
          </div>

          <button
            type="button"
            onClick={() => {
              setJumpFormOpen((v) => !v)
              setProbeSummary('')
            }}
            className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-brand px-3 text-xs font-medium text-brand-foreground transition-opacity hover:opacity-90"
          >
            <Plus size={13} />
            {jumpFormOpen ? '收起表单' : '新建跳板'}
          </button>
        </div>

        {/* Inline Creation Form */}
        {jumpFormOpen && (
          <div className="space-y-3 rounded-xl border border-border bg-muted/25 p-3.5 text-xs">
            <div className="grid grid-cols-2 gap-2">
              <button
                type="button"
                onClick={() => setJumpKind('tcp_forward')}
                className={`rounded-lg border px-3 py-2 text-left transition-colors ${
                  jumpKind === 'tcp_forward'
                    ? 'border-brand bg-brand/10 text-foreground'
                    : 'border-border bg-background text-muted-foreground hover:text-foreground'
                }`}
              >
                <div className="font-semibold">TCP 端口转发</div>
                <div className="mt-0.5 text-[11px] opacity-80">
                  映射指定内网 IP:Port 到本机端口（RDP/SSH/DB）
                </div>
              </button>
              <button
                type="button"
                onClick={() => setJumpKind('proxy')}
                className={`rounded-lg border px-3 py-2 text-left transition-colors ${
                  jumpKind === 'proxy'
                    ? 'border-brand bg-brand/10 text-foreground'
                    : 'border-border bg-background text-muted-foreground hover:text-foreground'
                }`}
              >
                <div className="font-semibold">定向节点 SOCKS5 / HTTP 代理</div>
                <div className="mt-0.5 text-[11px] opacity-80">
                  所有请求直通该节点局域网，不受全局出口分流限制
                </div>
              </button>
            </div>

            <div className="grid gap-2.5 sm:grid-cols-2">
              <div className="space-y-1">
                <label className="text-[11px] font-medium text-muted-foreground">跳板节点</label>
                <Select value={jumpNodeId}
                onChange={(e) => {
                  jumpNodeIdRef.current = e.target.value
                  setJumpNodeId(e.target.value)
                }}
                className="h-8 w-full rounded-lg border border-border bg-background px-2.5 text-xs text-foreground focus:border-brand focus:outline-none"><option value="">请选择跳板节点…</option>
                {(status?.available_exit_nodes ?? []).map((n) => (
                  <option key={n.node_id} value={n.node_id}>
                    {n.name}（{n.online ? '在线' : '离线'} · {n.os || 'mesh'}）
                  </option>
                ))}</Select>
              </div>

              <div className="space-y-1">
                <label className="text-[11px] font-medium text-muted-foreground">备注名称（可选）</label>
                <input
                  type="text"
                  value={jumpName}
                  onChange={(e) => setJumpName(e.target.value)}
                  placeholder={jumpKind === 'tcp_forward' ? '例如：公司 Windows RDP' : '例如：公司内网跳板代理'}
                  className="h-8 w-full rounded-lg border border-border bg-background px-2.5 text-xs text-foreground placeholder:text-muted-foreground focus:border-brand focus:outline-none"
                />
              </div>
            </div>

            {jumpKind === 'tcp_forward' && (
              <div className="space-y-2">
                <div className="grid gap-2.5 sm:grid-cols-[1fr_120px]">
                  <div className="space-y-1">
                    <label className="text-[11px] font-medium text-muted-foreground">
                      远端目标主机（跳板机视角，如 127.0.0.1 或 192.168.2.50）
                    </label>
                    <input
                      type="text"
                      value={jumpRemoteHost}
                      onChange={(e) => setJumpRemoteHost(e.target.value)}
                      placeholder="192.168.2.50"
                      className="h-8 w-full rounded-lg border border-border bg-background px-2.5 font-mono text-xs text-foreground focus:border-brand focus:outline-none"
                    />
                  </div>
                  <div className="space-y-1">
                    <label className="text-[11px] font-medium text-muted-foreground">远端端口</label>
                    <input
                      type="number"
                      min={1}
                      max={65535}
                      value={jumpRemotePort}
                      onChange={(e) => setJumpRemotePort(e.target.value)}
                      className="h-8 w-full rounded-lg border border-border bg-background px-2.5 font-mono text-xs text-foreground focus:border-brand focus:outline-none"
                    />
                  </div>
                </div>
                <div className="flex flex-wrap items-center gap-1.5">
                  <span className="text-[11px] text-muted-foreground">常用端口：</span>
                  {TCP_PRESETS.map((preset) => (
                    <button
                      key={preset.port}
                      type="button"
                      onClick={() => setJumpRemotePort(String(preset.port))}
                      className="h-6 rounded-md border border-border bg-background px-2 font-mono text-[10.5px] text-muted-foreground hover:border-brand/50 hover:text-foreground"
                    >
                      {preset.label}
                    </button>
                  ))}
                  <button
                    type="button"
                    disabled={probingJump || !jumpNodeId}
                    onClick={() => void handleProbeJumpTarget()}
                    className="ml-auto inline-flex h-6 items-center gap-1 rounded-md border border-border bg-background px-2 text-[11px] font-medium text-foreground hover:bg-muted disabled:opacity-40"
                  >
                    {probingJump ? <Loader2 size={11} className="animate-spin" /> : <Activity size={11} />}
                    测试连通性
                  </button>
                </div>
                {probeSummary && (
                  <div className="text-[11px] font-medium text-emerald-600 dark:text-emerald-400">
                    {probeSummary}
                  </div>
                )}
              </div>
            )}

            <div className="flex flex-wrap items-center justify-between gap-2 border-t border-border/60 pt-2.5">
              <div className="flex flex-wrap items-center gap-2.5">
                <span className="text-[11px] text-muted-foreground">本地监听端口</span>
                <input
                  type="number"
                  min={0}
                  max={65535}
                  value={jumpLocalPort}
                  onChange={(e) => setJumpLocalPort(e.target.value)}
                  placeholder="留空自动分配"
                  className="h-7 w-28 rounded-md border border-border bg-background px-2 font-mono text-xs text-foreground focus:border-brand focus:outline-none"
                />
                <label className="inline-flex cursor-pointer items-center gap-1.5 text-[11px] text-muted-foreground">
                  <input
                    type="checkbox"
                    checked={jumpLanShare}
                    onChange={(e) => setJumpLanShare(e.target.checked)}
                  />
                  局域网共享 (0.0.0.0)
                </label>
              </div>

              <div className="flex items-center gap-2">
                <button
                  type="button"
                  onClick={() => setJumpFormOpen(false)}
                  className="h-7 rounded-lg border border-border bg-background px-2.5 text-xs text-muted-foreground hover:text-foreground"
                >
                  取消
                </button>
                <button
                  type="button"
                  disabled={saving || !jumpNodeId}
                  onClick={() => void handleCreateJumpRule()}
                  className="inline-flex h-7 items-center gap-1 rounded-lg bg-brand px-3 text-xs font-medium text-brand-foreground hover:opacity-90 disabled:opacity-40"
                >
                  {saving && <Loader2 size={12} className="animate-spin" />}
                  创建并启动
                </button>
              </div>
            </div>
          </div>
        )}

        {/* Saved Jump Rules List */}
        {(status?.jump_rules.length ?? 0) === 0 ? (
          <div className="rounded-lg border border-dashed border-border px-4 py-5 text-center text-xs text-muted-foreground">
            暂未配置跳板转发规则。点击右上角「新建跳板」即可把任意在线节点的内网服务映射到本地端口，或创建专属内网代理。
          </div>
        ) : (
          <div className="space-y-2">
            {status!.jump_rules.map((rule) => {
              const displayLocal = rule.bound_addr
                ? displayProxyHost(rule.bound_addr)
                : `${rule.local_bind}:${rule.local_port || 'auto'}`
              const copyTarget =
                rule.kind === 'proxy' ? `socks5h://${displayLocal}` : displayLocal
              const busy = busyJumpId === rule.id
              return (
                <div
                  key={rule.id}
                  className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-border/80 bg-background px-3 py-2.5"
                >
                  <div className="min-w-0 flex-1 space-y-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <span
                        className={`rounded px-1.5 py-0.5 text-[10px] font-medium ${
                          rule.kind === 'proxy'
                            ? 'bg-violet-500/15 text-violet-600 dark:text-violet-300'
                            : 'bg-sky-500/15 text-sky-600 dark:text-sky-300'
                        }`}
                      >
                        {rule.kind === 'proxy' ? 'SOCKS5/HTTP' : 'TCP 转发'}
                      </span>
                      <span className="truncate text-xs font-semibold text-foreground">
                        {rule.name}
                      </span>
                      <span
                        className={`inline-flex items-center gap-1 text-[10.5px] ${
                          rule.active
                            ? 'text-emerald-600 dark:text-emerald-400'
                            : 'text-muted-foreground'
                        }`}
                      >
                        <span
                          className={`h-1.5 w-1.5 rounded-full ${
                            rule.active ? 'bg-emerald-500' : 'bg-muted-foreground/50'
                          }`}
                        />
                        {rule.active ? '监听中' : rule.enabled ? '等待 Mesh' : '已暂停'}
                      </span>
                    </div>

                    <div className="flex flex-wrap items-center gap-1.5 font-mono text-[11px] text-muted-foreground">
                      <span className="text-foreground">{displayLocal}</span>
                      <ArrowRight size={11} />
                      <span className={rule.jump_node_online ? 'text-emerald-600 dark:text-emerald-400' : ''}>
                        {rule.jump_node_name}
                      </span>
                      {rule.kind === 'tcp_forward' ? (
                        <>
                          <ArrowRight size={11} />
                          <span className="text-foreground">
                            {rule.remote_host}:{rule.remote_port}
                          </span>
                        </>
                      ) : (
                        <>
                          <ArrowRight size={11} />
                          <span className="font-sans">任意目标（跳板机内网/公网）</span>
                        </>
                      )}
                    </div>

                    <div className="flex flex-wrap items-center gap-3 text-[10.5px] text-muted-foreground">
                      <span className="font-mono">
                        活跃 {rule.traffic.active_connections} · 累计 {rule.traffic.total_connections} 次 · ↑
                        {formatBytes(rule.traffic.bytes_tx)} / ↓{formatBytes(rule.traffic.bytes_rx)}
                      </span>
                      {(rule.start_error || rule.traffic.last_error) && (
                        <span className="text-amber-600 dark:text-amber-400">
                          {rule.start_error || rule.traffic.last_error}
                        </span>
                      )}
                    </div>
                  </div>

                  <div className="flex shrink-0 items-center gap-1.5">
                    {rule.bound_addr && (
                      <button
                        type="button"
                        onClick={() => void copyValue(`jmp-${rule.id}`, copyTarget, '本地连接地址')}
                        className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-muted/40 px-2 text-[11px] text-foreground hover:bg-muted"
                        title={`复制 ${copyTarget}`}
                      >
                        {copiedKey === `jmp-${rule.id}` ? (
                          <Check size={12} className="text-emerald-500" />
                        ) : (
                          <Copy size={12} />
                        )}
                        复制
                      </button>
                    )}
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => void handleToggleJumpRule(rule.id, !rule.enabled)}
                      className={`h-7 rounded-md px-2.5 text-[11px] font-medium transition-colors disabled:opacity-40 ${
                        rule.enabled
                          ? 'border border-border bg-background text-foreground hover:bg-muted'
                          : 'bg-emerald-600 text-white hover:bg-emerald-500'
                      }`}
                    >
                      {rule.enabled ? '暂停' : '启动'}
                    </button>
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => void handleDeleteJumpRule(rule.id)}
                      title="删除规则"
                      className="inline-flex h-7 w-7 items-center justify-center rounded-md border border-border bg-background text-muted-foreground transition-colors hover:border-destructive/40 hover:bg-destructive/10 hover:text-destructive disabled:opacity-40"
                    >
                      <Trash2 size={12.5} />
                    </button>
                  </div>
                </div>
              )
            })}
          </div>
        )}
      </section>
    </div>
  )
}
