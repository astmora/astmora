import { Link } from '@tanstack/react-router'
import {
  Activity,
  ArrowRightLeft,
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  KeyRound,
  Laptop,
  Loader2,
  LogIn,
  LogOut,
  MonitorPlay,
  Network,
  Pencil,
  QrCode,
  RefreshCw,
  ScanLine,
  Shield,
  Smartphone,
  UserMinus,
  UserPlus,
  Users,
  X,
} from 'lucide-react'
import { useCallback, useEffect, useRef, useState } from 'react'

import { summarizeMemberAddrs } from '@/lib/mesh-addr-utils'
import { openVirtualScreenPip } from '@/lib/virtual-screen-store'
import {
  authenticateMeshHub,
  controlEventsSseUrl,
  createMeshGroupInvite,
  joinMeshGroupByCode,
  listMeshGroups,
  pingMeshNode,
  removeMeshGroupMember,
  renameMeshNode,
  renameSelfDevice,
  setMeshNodeIp,
  switchToMeshNode,
  unbindMeshHubAccount,
  updateMeshGroupMemberRole,
  type MeshGroupMemberView,
  type MeshGroupRole,
  type MeshGroupView,
  type MeshPingReport,
  type MeshStatusView,
} from '@/server-base'

function roleLabel(role: MeshGroupRole): string {
  switch (role) {
    case 'owner':
      return '群主'
    case 'admin':
      return '管理员'
    default:
      return '成员'
  }
}

function memberDisplayName(member: MeshGroupMemberView): string {
  return member.device_name || member.name || member.node_id.slice(0, 12)
}

function isPhoneOs(os?: string | null): boolean {
  const lower = (os || '').trim().toLowerCase()
  return lower === 'android' || lower === 'harmonyos' || lower === 'ohos'
}

function extractHandleFromDefaultGroupName(name?: string | null): string {
  const trimmed = (name || '').trim()
  const match = trimmed.match(/[（(]@([^）)]+)[）)]/)
  const handle = match?.[1]?.trim() || ''
  return handle && !handle.startsWith('anon_') ? handle : ''
}

function isLikelyMobileDevice(): boolean {
  if (typeof navigator === 'undefined') return false
  return /Android|iPhone|iPad|iPod|HarmonyOS|Mobile/i.test(navigator.userAgent || '')
}

type BarcodeDetectorLike = {
  detect(source: HTMLVideoElement): Promise<Array<{ rawValue?: string }>>
}

type BarcodeDetectorCtor = new (opts?: { formats?: string[] }) => BarcodeDetectorLike

function getBarcodeDetectorCtor(): BarcodeDetectorCtor | null {
  if (typeof window === 'undefined') return null
  const ctor = (window as unknown as { BarcodeDetector?: BarcodeDetectorCtor }).BarcodeDetector
  return typeof ctor === 'function' ? ctor : null
}

export function MeshGroupsPanel({
  meshStatus,
  controlAllowed,
  localActive = true,
  refreshSignal = 0,
  onSwitchLocal,
  onAfterChange,
}: {
  meshStatus: MeshStatusView | null
  controlAllowed: boolean
  localActive?: boolean
  refreshSignal?: number
  onSwitchLocal?: () => Promise<void> | void
  onAfterChange: () => Promise<void> | void
}) {
  const [groups, setGroups] = useState<MeshGroupView[]>([])
  const [loadingGroups, setLoadingGroups] = useState(false)
  const [expandedGroupId, setExpandedGroupId] = useState<string | null>(null)
  const [qrOpenGroupId, setQrOpenGroupId] = useState<string | null>(null)

  // Account Login / Register (required to enable Mesh; standalone local use needs no login)
  const [authPanelOpen, setAuthPanelOpen] = useState(true)
  const [authTab, setAuthTab] = useState<'login' | 'register'>('login')
  const [authHandle, setAuthHandle] = useState('')
  const [authPassword, setAuthPassword] = useState('')
  const [authBusy, setAuthBusy] = useState(false)

  // Join Group drawer + live camera QR scanner (each registered account IS its own group)
  const [joinOpen, setJoinOpen] = useState(false)
  const [joinCode, setJoinCode] = useState('')
  const [joining, setJoining] = useState(false)
  const [qrScanActive, setQrScanActive] = useState(false)
  const [qrScanError, setQrScanError] = useState('')
  const qrVideoRef = useRef<HTMLVideoElement | null>(null)
  const qrStreamRef = useRef<MediaStream | null>(null)
  const qrTimerRef = useRef<number | null>(null)

  // Per-action busy states
  const [rotatingInviteGroupId, setRotatingInviteGroupId] = useState<string | null>(null)
  const [switchingNodeId, setSwitchingNodeId] = useState<string | null>(null)
  const [memberActionKey, setMemberActionKey] = useState<string | null>(null)
  const [pingingNodeId, setPingingNodeId] = useState<string | null>(null)
  const [pingMap, setPingMap] = useState<Record<string, { label: string; rttMs: number }>>({})
  const [renamingKey, setRenamingKey] = useState<string | null>(null)
  const [renameDraft, setRenameDraft] = useState('')
  const [renamingBusy, setRenamingBusy] = useState(false)

  const [copiedKey, setCopiedKey] = useState('')
  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')
  const [loadError, setLoadError] = useState('')
  const [expandedNetNodes, setExpandedNetNodes] = useState<Record<string, boolean>>({})
  const toggleMemberNetDetails = (nodeId: string) => {
    setExpandedNetNodes((prev) => ({ ...prev, [nodeId]: !prev[nodeId] }))
  }

  const meshReady = meshStatus?.status === 'ready'
  const selfNodeId = meshStatus?.node_id || ''
  const ownDefaultGroup = groups.find((g) => {
    if (!g.is_account_default || !g.owner_account_id) return false
    if (meshStatus?.account_id && meshStatus.account_id === g.owner_account_id) return true
    const selfMember = g.members.find((m) => m.node_id === selfNodeId)
    return Boolean(selfMember && selfMember.account_id === g.owner_account_id)
  })
  const effectiveAccountHandle =
    meshStatus?.account_handle?.trim() ||
    extractHandleFromDefaultGroupName(ownDefaultGroup?.name) ||
    ''
  const isAccountBound = Boolean(
    (meshStatus?.auth_mode === 'account' && effectiveAccountHandle) ||
      (meshReady && ownDefaultGroup && effectiveAccountHandle),
  )

  const copyText = (key: string, text?: string | null) => {
    if (!text) return
    void navigator.clipboard?.writeText(text).then(() => {
      setCopiedKey(key)
      window.setTimeout(() => {
        setCopiedKey((prev) => (prev === key ? '' : prev))
      }, 1600)
    })
  }

  const fetchGroups = useCallback(async () => {
    if (!meshReady || !controlAllowed) {
      setGroups([])
      setLoadError('')
      return
    }
    setLoadingGroups(true)
    try {
      const list = await listMeshGroups()
      setGroups(list)
      setLoadError('')
      setExpandedGroupId((prev) => {
        if (prev && list.some((g) => g.id === prev)) return prev
        return list[0]?.id ?? null
      })
    } catch (caught) {
      // Surface load errors while keeping any previously loaded list visible.
      setLoadError(
        caught instanceof Error && caught.message
          ? caught.message
          : '加载 Mesh 分组列表失败',
      )
    } finally {
      setLoadingGroups(false)
    }
  }, [controlAllowed, meshReady])

  useEffect(() => {
    void fetchGroups()
  }, [fetchGroups, refreshSignal])

  const stopCameraScan = useCallback(() => {
    if (qrTimerRef.current !== null) {
      window.clearInterval(qrTimerRef.current)
      qrTimerRef.current = null
    }
    if (qrStreamRef.current) {
      for (const track of qrStreamRef.current.getTracks()) {
        track.stop()
      }
      qrStreamRef.current = null
    }
    if (qrVideoRef.current) {
      qrVideoRef.current.srcObject = null
    }
    setQrScanActive(false)
  }, [])

  useEffect(() => {
    return () => {
      stopCameraScan()
    }
  }, [stopCameraScan])

  // Real-time refresh when Hub pushes `mesh_group_changed` over local SSE.
  useEffect(() => {
    if (!meshReady || !controlAllowed || typeof EventSource === 'undefined') return
    const es = new EventSource(controlEventsSseUrl())
    const onChanged = () => {
      void fetchGroups()
      void onAfterChange()
    }
    es.addEventListener('mesh_group_changed', onChanged as EventListener)
    return () => {
      es.close()
    }
  }, [controlAllowed, fetchGroups, meshReady, onAfterChange])

  const handleAccountSubmit = async () => {
    const cleanHandle = authHandle.trim()
    if (!cleanHandle || authPassword.length < 6) {
      setError('请输入账号名，且密码至少 6 位')
      return
    }
    setAuthBusy(true)
    setError('')
    setNotice('')
    try {
      await authenticateMeshHub({
        register: authTab === 'register',
        hub_url: meshStatus?.hub_url || undefined,
        handle: cleanHandle,
        password: authPassword,
      })
      setAuthHandle('')
      setAuthPassword('')
      setAuthPanelOpen(false)
      setNotice(
        authTab === 'register'
          ? `已注册并绑定账号 @${cleanHandle}，已自动生成你的专属账号分组与固定邀请码。`
          : `已登录账号 @${cleanHandle}，已自动加入你的专属账号分组。`,
      )
      await onAfterChange()
      await fetchGroups()
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setAuthBusy(false)
    }
  }

  const handleUnbindAccount = async () => {
    setAuthBusy(true)
    setError('')
    setNotice('')
    try {
      await unbindMeshHubAccount()
      setGroups([])
      setJoinOpen(false)
      setAuthPanelOpen(true)
      setNotice('已退出账号并断开组网，请重新登录以继续使用。')
      await onAfterChange()
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setAuthBusy(false)
    }
  }

  const handleJoinGroup = useCallback(
    async (overrideInput?: string) => {
      const clean = (overrideInput ?? joinCode).trim()
      if (!clean) {
        setError('请输入分组邀请码（MG-...）或扫描分组二维码')
        return
      }
      setJoining(true)
      setError('')
      setNotice('')
      try {
        const joined = await joinMeshGroupByCode(clean)
        stopCameraScan()
        setJoinCode('')
        setJoinOpen(false)
        setExpandedGroupId(joined.id)
        setNotice(`已加入 Mesh 分组「${joined.name}」，组内设备现可免授权互相控制与切换主机。`)
        await fetchGroups()
        await onAfterChange()
      } catch (caught) {
        setError(caught instanceof Error ? caught.message : String(caught))
      } finally {
        setJoining(false)
      }
    },
    [fetchGroups, joinCode, onAfterChange, stopCameraScan],
  )

  const startCameraScan = useCallback(async () => {
    setQrScanError('')
    setError('')
    if (typeof navigator === 'undefined' || !navigator.mediaDevices?.getUserMedia) {
      setQrScanError('当前环境不支持相机调用，请使用手机端 App 扫一扫或手动输入 MG-... 邀请码。')
      return
    }
    const DetectorCtor = getBarcodeDetectorCtor()
    if (!DetectorCtor) {
      setQrScanError('当前浏览器内核暂不支持内置二维码识别，请使用手机端 App 扫码或直接粘贴邀请码。')
      return
    }
    stopCameraScan()
    setQrScanActive(true)
    try {
      const stream = await navigator.mediaDevices.getUserMedia({
        video: { facingMode: { ideal: 'environment' } },
        audio: false,
      })
      qrStreamRef.current = stream
      const detector = new DetectorCtor({ formats: ['qr_code'] })
      window.setTimeout(() => {
        const video = qrVideoRef.current
        if (!video || !qrStreamRef.current) return
        video.srcObject = stream
        void video.play().catch(() => {})
        qrTimerRef.current = window.setInterval(() => {
          const v = qrVideoRef.current
          if (!v || v.readyState < 2) return
          void detector
            .detect(v)
            .then((codes) => {
              const raw = codes.find((c) => c.rawValue && c.rawValue.trim())?.rawValue?.trim()
              if (!raw) return
              stopCameraScan()
              setJoinCode(raw)
              void handleJoinGroup(raw)
            })
            .catch(() => {})
        }, 280)
      }, 60)
    } catch (caught) {
      stopCameraScan()
      setQrScanError(
        caught instanceof Error
          ? `无法开启相机：${caught.message}`
          : '无法开启相机，请检查摄像头权限或手动输入邀请码',
      )
    }
  }, [handleJoinGroup, stopCameraScan])

  const handleRotateGroupInvite = async (groupId: string) => {
    setRotatingInviteGroupId(groupId)
    setError('')
    setNotice('')
    try {
      const inv = await createMeshGroupInvite(groupId, { revoke_existing: true })
      setGroups((prev) =>
        prev.map((g) => (g.id === groupId ? { ...g, active_invite: inv } : g)),
      )
      setNotice('已刷新分组邀请码，旧邀请码立即失效。')
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setRotatingInviteGroupId(null)
    }
  }

  const handleSwitchMemberHost = async (member: MeshGroupMemberView) => {
    setSwitchingNodeId(member.node_id)
    setError('')
    try {
      await switchToMeshNode({
        nodeId: member.node_id,
        name: memberDisplayName(member),
        hubUrl: meshStatus?.hub_url,
      })
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setSwitchingNodeId(null)
    }
  }

  const handleControlMember = (member: MeshGroupMemberView) => {
    const phone = isPhoneOs(member.os)
    openVirtualScreenPip({
      assetId: member.node_id,
      name: memberDisplayName(member),
      platform: member.os || undefined,
      source: 'control',
      display: phone ? undefined : 'auto',
      displayId: phone ? 0 : undefined,
      isPhone: phone,
    })
  }

  const handlePingMember = async (member: MeshGroupMemberView) => {
    setPingingNodeId(member.node_id)
    setError('')
    try {
      const report: MeshPingReport = await pingMeshNode(member.node_id)
      let label = '已连通'
      if (typeof report.path_kind === 'object' && report.path_kind !== null) {
        if ('Direct' in report.path_kind) label = '直连'
        else if ('Relay' in report.path_kind) label = '中继'
      } else if (typeof report.path_kind === 'string') {
        const lower = report.path_kind.toLowerCase()
        if (lower.includes('direct')) label = '直连'
        else if (lower.includes('relay')) label = '中继'
      }
      setPingMap((prev) => ({
        ...prev,
        [member.node_id]: { label, rttMs: report.rtt_ms },
      }))
    } catch (caught) {
      setError(
        `Ping ${memberDisplayName(member)} 失败：${caught instanceof Error ? caught.message : String(caught)}`,
      )
    } finally {
      setPingingNodeId(null)
    }
  }

  const startRename = (key: string, currentName: string) => {
    setError('')
    setNotice('')
    setRenamingKey(key)
    setRenameDraft(currentName)
  }

  const cancelRename = () => {
    setRenamingKey(null)
    setRenameDraft('')
  }

  const submitSelfRename = async () => {
    const next = renameDraft.trim()
    if (!next) {
      setError('设备名称不能为空')
      return
    }
    setRenamingBusy(true)
    setError('')
    setNotice('')
    try {
      const res = await renameSelfDevice(next)
      setRenamingKey(null)
      setRenameDraft('')
      setNotice(
        res.synced_to_hub
          ? `已将本机设备名修改为「${res.name}」，并同步到组网节点。`
          : `已将本机设备名修改为「${res.name}」（登录组网后将自动同步）。`,
      )
      await Promise.all([fetchGroups(), onAfterChange()])
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setRenamingBusy(false)
    }
  }

  const submitMemberRename = async (member: MeshGroupMemberView) => {
    const next = renameDraft.trim()
    if (!next) {
      setError('设备名称不能为空')
      return
    }
    setRenamingBusy(true)
    setError('')
    setNotice('')
    try {
      const res = await renameMeshNode(member.node_id, next)
      setRenamingKey(null)
      setRenameDraft('')
      setNotice(`已将设备名修改为「${res.name}」。`)
      await Promise.all([fetchGroups(), onAfterChange()])
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setRenamingBusy(false)
    }
  }

  const handleEditMemberIp = async (member: MeshGroupMemberView) => {
    const input = window.prompt(
      `为设备「${memberDisplayName(member)}」设置固定 Mesh IP（填完整如 10.123.45.4 或直接填尾号如 4；若已被本账号其他设备占用将自动互换）：`,
      member.mesh_ip || '',
    )
    if (input === null || !input.trim()) return
    const key = `ip:${member.node_id}`
    setMemberActionKey(key)
    setError('')
    setNotice('')
    try {
      const res = await setMeshNodeIp(member.node_id, input.trim(), true)
      const nextIp = res.device?.mesh_ip || input.trim()
      setNotice(
        res.swapped_device
          ? `已将「${memberDisplayName(member)}」设为 ${nextIp}（已与「${res.swapped_device.name || res.swapped_device.node_id}」自动互换 IP）。`
          : `已将「${memberDisplayName(member)}」的固定组网 IP 设为 ${nextIp}。`,
      )
      await Promise.all([fetchGroups(), onAfterChange()])
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setMemberActionKey(null)
    }
  }

  const handleToggleMemberRole = async (group: MeshGroupView, member: MeshGroupMemberView) => {
    const nextRole: MeshGroupRole = member.role === 'admin' ? 'member' : 'admin'
    const key = `role:${group.id}:${member.node_id}`
    setMemberActionKey(key)
    setError('')
    try {
      await updateMeshGroupMemberRole(group.id, member.node_id, nextRole)
      await fetchGroups()
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setMemberActionKey(null)
    }
  }

  const handleRemoveMember = async (group: MeshGroupView, member: MeshGroupMemberView) => {
    const key = `rm:${group.id}:${member.node_id}`
    setMemberActionKey(key)
    setError('')
    setNotice('')
    try {
      await removeMeshGroupMember(group.id, member.node_id)
      const isSelf = member.node_id === selfNodeId
      setNotice(
        isSelf
          ? `已退出 Mesh 分组「${group.name}」`
          : `已将「${memberDisplayName(member)}」移出分组「${group.name}」`,
      )
      await fetchGroups()
      await onAfterChange()
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setMemberActionKey(null)
    }
  }

  if (!controlAllowed) return null

  return (
    <div className="space-y-3.5 rounded-2xl border border-border bg-card p-4 shadow-[var(--shadow-card)]">
      {/* Account Bar (Standalone local use requires no login; Mesh requires account login) */}
      <div className="flex flex-wrap items-center justify-between gap-2.5 rounded-xl border border-border/80 bg-background/70 px-3.5 py-2.5">
        <div className="flex min-w-0 flex-1 items-center gap-2.5">
          <span className="inline-flex size-7 shrink-0 items-center justify-center rounded-md bg-brand/12 text-brand dark:text-brand-bright">
            <Shield size={14} />
          </span>
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="text-xs font-medium text-foreground">
                {isAccountBound
                  ? `已登录账号：@${effectiveAccountHandle}${meshStatus?.account_email ? ` (${meshStatus.account_email})` : ''}`
                  : '未登录 Astmora 账号'}
              </span>
              {isAccountBound ? (
                <span className="rounded-full bg-emerald-500/12 px-2 py-0.5 text-[10px] font-medium text-emerald-600 dark:text-emerald-400">
                  账号专属分组
                </span>
              ) : (
                <span className="rounded-full bg-amber-500/12 px-2 py-0.5 text-[10px] text-amber-600 dark:text-amber-400">
                  需要登录
                </span>
              )}
              {meshReady && meshStatus?.mesh_ip && (
                <button
                  type="button"
                  onClick={() => copyText('self-mesh-ip', meshStatus.mesh_ip)}
                  title="点击复制本机虚拟组网 IP（虚拟网卡可在「网络管理」中开启）"
                  className="inline-flex items-center gap-1 rounded bg-brand/12 px-1.5 py-0.5 font-mono text-[11px] font-medium text-brand hover:bg-brand/20 dark:text-brand-bright"
                >
                  <span>{meshStatus.mesh_ip}</span>
                  {copiedKey === 'self-mesh-ip' ? <Check size={10} /> : <Copy size={10} />}
                </button>
              )}
              {meshStatus && (
                renamingKey === '__self__' ? (
                  <span className="inline-flex items-center gap-1">
                    <input
                      type="text"
                      value={renameDraft}
                      maxLength={64}
                      autoFocus
                      disabled={renamingBusy}
                      onChange={(e) => setRenameDraft(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === 'Enter') void submitSelfRename()
                        if (e.key === 'Escape') cancelRename()
                      }}
                      aria-label="本机设备名"
                      placeholder="输入设备名"
                      className="h-6 w-36 rounded border border-brand/50 bg-card px-2 text-[11px] text-foreground outline-none focus:border-brand"
                    />
                    <button
                      type="button"
                      disabled={renamingBusy || !renameDraft.trim()}
                      onClick={() => void submitSelfRename()}
                      title="保存设备名"
                      className="inline-flex size-6 items-center justify-center rounded bg-brand text-on-brand hover:bg-brand/90 disabled:opacity-40"
                    >
                      {renamingBusy ? <Loader2 size={11} className="animate-spin" /> : <Check size={11} />}
                    </button>
                    <button
                      type="button"
                      disabled={renamingBusy}
                      onClick={cancelRename}
                      title="取消"
                      className="inline-flex size-6 items-center justify-center rounded border border-border bg-card text-muted-foreground hover:bg-muted hover:text-foreground"
                    >
                      <X size={11} />
                    </button>
                  </span>
                ) : (
                  <span className="inline-flex items-center gap-1 rounded bg-muted/80 px-2 py-0.5 text-[11px] text-foreground">
                    <Laptop size={10.5} className="text-muted-foreground" />
                    <span className="max-w-[160px] truncate">{meshStatus.device_name || '本机设备'}</span>
                    <button
                      type="button"
                      onClick={() => startRename('__self__', meshStatus.device_name || '')}
                      title="修改本机设备名"
                      className="inline-flex size-4 items-center justify-center rounded text-muted-foreground transition-colors hover:bg-background hover:text-foreground"
                    >
                      <Pencil size={10} />
                    </button>
                  </span>
                )
              )}
            </div>
            <p className="text-[11px] text-muted-foreground">
              {isAccountBound
                ? '每个注册账号即一个专属组网分组；同账号设备自动入组，其他设备/服务器可通过下方固定邀请码加入。'
                : '本软件需要登录 Astmora 账号后才能使用；登录后自动加入你的专属多设备加密组网。'}
            </p>
            {!isAccountBound && meshStatus?.last_error && (
              <p className="truncate text-[11px] text-amber-600 dark:text-amber-400" title={meshStatus.last_error}>
                {meshStatus.last_error}
              </p>
            )}
          </div>
        </div>

        <div className="flex shrink-0 items-center gap-2">
          {isAccountBound ? (
            <button
              type="button"
              disabled={authBusy}
              onClick={() => void handleUnbindAccount()}
              className="inline-flex h-7 items-center gap-1.5 rounded-md border border-border bg-card px-2.5 text-[11px] font-medium text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-50"
            >
              {authBusy ? <Loader2 size={12} className="animate-spin" /> : <LogOut size={12} />}
              <span>退出账号</span>
            </button>
          ) : (
            <button
              type="button"
              onClick={() => {
                setAuthPanelOpen((v) => !v)
                setError('')
              }}
              className="inline-flex h-7 items-center gap-1.5 rounded-md border border-border bg-card px-2.5 text-[11px] font-medium text-foreground transition-colors hover:bg-muted"
            >
              <LogIn size={12} />
              <span>{authPanelOpen ? '收起登录表单' : '登录 / 注册账号'}</span>
            </button>
          )}
        </div>
      </div>

      {/* Collapsible Optional Account Form */}
      {authPanelOpen && !isAccountBound && (
        <div className="space-y-3 rounded-xl border border-border bg-background p-3.5">
          <div className="flex items-center justify-between gap-2">
            <div className="inline-flex rounded-md border border-border bg-muted/40 p-0.5 text-[11px]">
              <button
                type="button"
                onClick={() => setAuthTab('login')}
                className={`rounded px-2.5 py-1 font-medium transition-colors ${
                  authTab === 'login'
                    ? 'bg-background text-foreground shadow-xs'
                    : 'text-muted-foreground hover:text-foreground'
                }`}
              >
                登录已有账号
              </button>
              <button
                type="button"
                onClick={() => setAuthTab('register')}
                className={`rounded px-2.5 py-1 font-medium transition-colors ${
                  authTab === 'register'
                    ? 'bg-background text-foreground shadow-xs'
                    : 'text-muted-foreground hover:text-foreground'
                }`}
              >
                注册新账号
              </button>
            </div>
            <span className="text-[11px] text-muted-foreground">
              每个注册账号即一个专属分组，已加入的其他分组会自动保留
            </span>
          </div>

          <div className="grid gap-2 sm:grid-cols-[minmax(0,1fr)_minmax(0,1fr)_auto]">
            <input
              type="text"
              value={authHandle}
              onChange={(e) => setAuthHandle(e.target.value)}
              placeholder="账号名（如 alice 或邮箱）"
              className="h-8 rounded-md border border-border bg-card px-2.5 text-xs text-foreground outline-none focus:border-brand/60"
            />
            <input
              type="password"
              value={authPassword}
              onChange={(e) => setAuthPassword(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') void handleAccountSubmit()
              }}
              placeholder="密码（至少 6 位）"
              className="h-8 rounded-md border border-border bg-card px-2.5 text-xs text-foreground outline-none focus:border-brand/60"
            />
            <button
              type="button"
              disabled={authBusy || !authHandle.trim() || authPassword.length < 6}
              onClick={() => void handleAccountSubmit()}
              className="inline-flex h-8 items-center justify-center gap-1.5 rounded-lg bg-brand px-3.5 text-xs font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90 disabled:opacity-50"
            >
              {authBusy ? <Loader2 size={12.5} className="animate-spin" /> : <UserPlus size={12.5} />}
              <span>{authTab === 'register' ? '注册并绑定本机' : '登录并绑定本机'}</span>
            </button>
          </div>
        </div>
      )}

      {/* Mesh Groups Header */}
      <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
        <div className="flex items-center gap-2">
          <Network size={15} className="text-brand" />
          <h3 className="text-xs font-semibold text-foreground">
            Mesh 账号分组（{groups.length}）
          </h3>
          <span className="text-[11px] text-muted-foreground">
            每个注册账号即一个专属分组 · 组内免授权互控与切换主机
          </span>
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          <Link
            to="/remote-control"
            className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-background px-2.5 text-[11px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
          >
            <MonitorPlay size={12} />
            <span>独立远控邀请码</span>
          </Link>
          <button
            type="button"
            disabled={!meshReady || !isAccountBound}
            title={!isAccountBound ? '请先登录账号后再加入分组' : undefined}
            onClick={() => {
              const nextOpen = !joinOpen
              setJoinOpen(nextOpen)
              setError('')
              setQrScanError('')
              if (!nextOpen) {
                stopCameraScan()
              } else if (isLikelyMobileDevice() && getBarcodeDetectorCtor()) {
                void startCameraScan()
              }
            }}
            className="inline-flex h-7 items-center gap-1 rounded-lg bg-brand px-2.5 text-[11px] font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90 disabled:opacity-50"
          >
            {isLikelyMobileDevice() ? <ScanLine size={12} /> : <KeyRound size={12} />}
            <span>{isLikelyMobileDevice() ? '扫码 / 邀请码加入' : '邀请码加入'}</span>
          </button>
        </div>
      </div>

      {/* Notices */}
      {(error || loadError) && (
        <div className="flex items-center justify-between gap-2 rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive">
          <span className="min-w-0 break-all">{error || loadError}</span>
          <button
            type="button"
            onClick={() => {
              setError('')
              setLoadError('')
            }}
            className="shrink-0 opacity-75 hover:opacity-100"
          >
            <X size={12} />
          </button>
        </div>
      )}
      {notice && (
        <div className="flex items-center justify-between gap-2 rounded-md border border-emerald-500/30 bg-emerald-500/10 px-3 py-2 text-xs text-emerald-700 dark:text-emerald-400">
          <span className="min-w-0">{notice}</span>
          <button type="button" onClick={() => setNotice('')} className="shrink-0 opacity-75 hover:opacity-100">
            <X size={12} />
          </button>
        </div>
      )}

      {/* Join Group Form (supports MG-... code, astmora://mesh-group URI & live camera QR scan) */}
      {joinOpen && (
        <div className="space-y-2.5 rounded-lg border border-border bg-background p-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <p className="text-xs font-medium text-foreground">
              扫码或输入分组邀请码加入
            </p>
            <button
              type="button"
              onClick={() => {
                if (qrScanActive) {
                  stopCameraScan()
                } else {
                  void startCameraScan()
                }
              }}
              className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-card px-2.5 text-[11px] font-medium text-foreground transition-colors hover:bg-muted"
            >
              <ScanLine size={12} />
              <span>{qrScanActive ? '关闭扫码' : '唤起相机扫码'}</span>
            </button>
          </div>
          {qrScanActive && (
            <div className="overflow-hidden rounded-md border border-border bg-black/90">
              <video
                ref={qrVideoRef}
                muted
                playsInline
                className="mx-auto max-h-56 w-full object-cover"
              />
              <p className="py-1.5 text-center text-[11px] text-white/80">
                请将对方账号分组的邀请二维码对准取景框，识别后自动加入
              </p>
            </div>
          )}
          {qrScanError && (
            <p className="text-[11px] text-amber-600 dark:text-amber-400">{qrScanError}</p>
          )}
          <div className="flex flex-col gap-2 sm:flex-row">
            <input
              type="text"
              value={joinCode}
              onChange={(e) => {
                const v = e.target.value
                setJoinCode(v.trimStart().toLowerCase().startsWith('astmora://') ? v : v.toUpperCase())
              }}
              onKeyDown={(e) => {
                if (e.key === 'Enter') void handleJoinGroup()
              }}
              placeholder="输入 MG-XXXX-XXXX-XXXX 或粘贴 astmora://mesh-group?... 链接"
              className="h-8 min-w-0 flex-1 rounded-md border border-border bg-card px-2.5 font-mono text-xs tracking-wider text-foreground outline-none focus:border-foreground/50"
            />
            <button
              type="button"
              disabled={joining || !joinCode.trim()}
              onClick={() => void handleJoinGroup()}
              className="inline-flex h-8 shrink-0 items-center justify-center gap-1.5 rounded-lg bg-brand px-4 text-xs font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90 disabled:opacity-50"
            >
              {joining ? <Loader2 size={12.5} className="animate-spin" /> : <Users size={12.5} />}
              <span>加入分组</span>
            </button>
          </div>
        </div>
      )}

      {/* Groups List */}
      {loadingGroups && groups.length === 0 ? (
        <div className="flex items-center justify-center gap-2 py-6 text-xs text-muted-foreground">
          <Loader2 size={14} className="animate-spin" />
          <span>正在加载 Mesh 分组…</span>
        </div>
      ) : groups.length === 0 ? (
        <div className="rounded-lg border border-dashed border-border px-4 py-5 text-center text-xs text-muted-foreground">
          {meshReady && isAccountBound
            ? '暂未加入任何账号分组。点击「邀请码加入」即可加入他人账号分组。'
            : '当前为单机模式（单机自用无需登录）。如需多设备组网，请在上方登录或注册账号以开启组网并自动拥有专属分组。'}
        </div>
      ) : (
        <div className="space-y-2">
          {groups.map((group) => {
            const expanded = expandedGroupId === group.id
            const canManage = group.my_role === 'owner' || group.my_role === 'admin'
            const inviteCode = group.active_invite?.code ?? null
            const selfMember = group.members.find((m) => m.node_id === selfNodeId)
            const isOwnAccountGroup = Boolean(
              group.is_account_default &&
                group.owner_account_id &&
                ((meshStatus?.account_id && meshStatus.account_id === group.owner_account_id) ||
                  (selfMember && selfMember.account_id === group.owner_account_id)),
            )
            const canLeaveGroup = Boolean(
              selfMember &&
                !isOwnAccountGroup &&
                (group.is_account_default || group.my_role !== 'owner'),
            )
            return (
              <div
                key={group.id}
                className="overflow-hidden rounded-lg border border-border bg-background/60"
              >
                <div
                  role="button"
                  tabIndex={0}
                  onClick={() => setExpandedGroupId((prev) => (prev === group.id ? null : group.id))}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter' || e.key === ' ') {
                      e.preventDefault()
                      setExpandedGroupId((prev) => (prev === group.id ? null : group.id))
                    }
                  }}
                  className="flex cursor-pointer flex-wrap items-center justify-between gap-2 px-3.5 py-2.5 transition-colors hover:bg-muted/40"
                >
                  <div className="flex min-w-0 items-center gap-2">
                    <span className="text-muted-foreground">
                      {expanded ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
                    </span>
                    <span className="truncate text-xs font-semibold text-foreground">
                      {group.name}
                    </span>
                    {isOwnAccountGroup ? (
                      <span className="rounded-full bg-brand/12 px-2 py-0.5 text-[10px] font-medium text-brand">
                        我的账号分组
                      </span>
                    ) : group.is_account_default ? (
                      <span className="rounded-full bg-muted px-2 py-0.5 text-[10px] text-muted-foreground">
                        已加入 · {roleLabel(group.my_role)}
                      </span>
                    ) : (
                      <span className="rounded-full bg-muted px-2 py-0.5 text-[10px] text-muted-foreground">
                        {roleLabel(group.my_role)}
                      </span>
                    )}
                    <span className="text-[11px] text-muted-foreground">
                      在线 {group.online_count} / {group.member_count} 台
                    </span>
                  </div>

                  {canLeaveGroup && selfMember && (
                    <div
                      className="flex shrink-0 items-center gap-1.5"
                      onClick={(e) => e.stopPropagation()}
                    >
                      <button
                        type="button"
                        disabled={memberActionKey === `rm:${group.id}:${selfNodeId}`}
                        onClick={() => void handleRemoveMember(group, selfMember)}
                        className="inline-flex h-6 items-center gap-1 rounded px-2 text-[11px] text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
                      >
                        <LogOut size={11} />
                        <span>退出分组</span>
                      </button>
                    </div>
                  )}
                </div>

                {expanded && (
                  <div className="space-y-3 border-t border-border bg-card/70 px-3.5 py-3">
                    {group.description && (
                      <p className="text-[11px] text-muted-foreground">{group.description}</p>
                    )}

                    {/* Group Fixed Invite Code Bar + Scannable QR Code */}
                    {canManage && (
                      <div className="space-y-2.5 rounded-md border border-border bg-background px-3 py-2">
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <div className="flex min-w-0 items-center gap-2 text-xs">
                            <span className="shrink-0 text-[11px] text-muted-foreground">
                              分组固定邀请码：
                            </span>
                            {inviteCode ? (
                              <code className="truncate rounded bg-muted px-2 py-0.5 font-mono text-xs font-semibold tracking-wider text-foreground select-all">
                                {inviteCode}
                              </code>
                            ) : (
                              <span className="text-[11px] text-muted-foreground">
                                {group.active_invite ? '已存在有效邀请码（刷新可查看新码）' : '尚未生成'}
                              </span>
                            )}
                          </div>
                          <div className="flex shrink-0 flex-wrap items-center gap-1.5">
                            {inviteCode && group.active_invite?.qr_svg && (
                              <button
                                type="button"
                                onClick={() =>
                                  setQrOpenGroupId((prev) => (prev === group.id ? null : group.id))
                                }
                                title="展示手机扫码加入二维码"
                                className={`inline-flex h-7 items-center gap-1 rounded border px-2 text-[11px] transition-colors ${
                                  qrOpenGroupId === group.id
                                    ? 'border-brand/35 bg-brand/12 text-brand dark:border-brand-bright/35 dark:bg-brand/20 dark:text-brand-bright'
                                    : 'border-border bg-card text-foreground hover:bg-muted'
                                }`}
                              >
                                <QrCode size={11.5} />
                                <span>{qrOpenGroupId === group.id ? '收起二维码' : '扫码加入二维码'}</span>
                              </button>
                            )}
                            {inviteCode && (
                              <>
                                <button
                                  type="button"
                                  onClick={() => copyText(`mg-${group.id}`, inviteCode)}
                                  className="inline-flex h-7 items-center gap-1 rounded border border-border bg-card px-2 text-[11px] text-foreground hover:bg-muted"
                                >
                                  {copiedKey === `mg-${group.id}` ? (
                                    <>
                                      <Check size={11.5} className="text-emerald-500" />
                                      <span>已复制</span>
                                    </>
                                  ) : (
                                    <>
                                      <Copy size={11.5} />
                                      <span>复制邀请码</span>
                                    </>
                                  )}
                                </button>
                                <button
                                  type="button"
                                  onClick={() => {
                                    const hubArg = (meshStatus?.hub_url || 'https://hub.example.com').replace(
                                      /\/+$/,
                                      '',
                                    )
                                    copyText(
                                      `mg-cmd-${group.id}`,
                                      `astmora-node run --hub ${hubArg} --join-code ${inviteCode}`,
                                    )
                                  }}
                                  title="复制轻量服务器节点启动入组命令（使用此固定邀请码自动加入当前分组）"
                                  className="inline-flex h-7 items-center gap-1 rounded border border-border bg-card px-2 text-[11px] text-foreground hover:bg-muted"
                                >
                                  {copiedKey === `mg-cmd-${group.id}` ? (
                                    <>
                                      <Check size={11.5} className="text-emerald-500" />
                                      <span>已复制命令</span>
                                    </>
                                  ) : (
                                    <>
                                      <Copy size={11.5} />
                                      <span>服务器启动命令</span>
                                    </>
                                  )}
                                </button>
                              </>
                            )}
                            <button
                              type="button"
                              disabled={rotatingInviteGroupId === group.id}
                              onClick={() => void handleRotateGroupInvite(group.id)}
                              title="刷新生成新的固定分组邀请码（未手动刷新前可持续用于新节点启动入组，刷新后旧码立即失效）"
                              className="inline-flex h-7 items-center gap-1 rounded border border-border bg-card px-2 text-[11px] text-foreground hover:bg-muted disabled:opacity-50"
                            >
                              <RefreshCw
                                size={11.5}
                                className={rotatingInviteGroupId === group.id ? 'animate-spin' : ''}
                              />
                              <span>{inviteCode ? '刷新邀请码' : '生成邀请码'}</span>
                            </button>
                          </div>
                        </div>

                        {qrOpenGroupId === group.id && group.active_invite?.qr_svg && (
                          <div className="flex flex-col items-center gap-2.5 border-t border-border/70 pt-3 sm:flex-row sm:items-center sm:gap-4">
                            <img
                              src={`data:image/svg+xml;utf8,${encodeURIComponent(group.active_invite.qr_svg)}`}
                              alt="分组邀请二维码"
                              className="size-40 shrink-0 rounded-md border border-border bg-white p-1.5"
                            />
                            <div className="min-w-0 space-y-1.5 text-center sm:text-left">
                              <p className="text-xs font-medium text-foreground">
                                手机端扫码加入「{group.name}」
                              </p>
                              <p className="text-[11px] text-muted-foreground">
                                打开手机端 Astmora，在设备管理点击「加入分组」唤起扫码，扫描此二维码即可免授权加入本账号分组。
                              </p>
                              {group.active_invite.invite_uri && (
                                <button
                                  type="button"
                                  onClick={() =>
                                    copyText(`mg-uri-${group.id}`, group.active_invite?.invite_uri)
                                  }
                                  className="inline-flex h-7 items-center gap-1 rounded border border-border bg-card px-2.5 text-[11px] text-foreground hover:bg-muted"
                                >
                                  {copiedKey === `mg-uri-${group.id}` ? (
                                    <>
                                      <Check size={11.5} className="text-emerald-500" />
                                      <span>已复制扫码链接</span>
                                    </>
                                  ) : (
                                    <>
                                      <Copy size={11.5} />
                                      <span>复制扫码链接</span>
                                    </>
                                  )}
                                </button>
                              )}
                            </div>
                          </div>
                        )}
                      </div>
                    )}

                    {/* Members list with zero-auth Remote Control & Host Switch */}
                    <div className="grid grid-cols-1 gap-2 2xl:grid-cols-2">
                      {group.members.map((member) => {
                        const isSelf = member.node_id === selfNodeId
                        const phone = isPhoneOs(member.os)
                        const isAccountOwnedMember = Boolean(
                          group.is_account_default &&
                            group.owner_account_id &&
                            member.account_id === group.owner_account_id,
                        )
                        const canKick =
                          !isSelf &&
                          !isAccountOwnedMember &&
                          ((group.my_role === 'owner' && member.role !== 'owner') ||
                            (group.my_role === 'admin' && member.role === 'member'))
                        const canChangeRole =
                          !isSelf &&
                          !isAccountOwnedMember &&
                          group.my_role === 'owner' &&
                          member.role !== 'owner'
                        const addrSummary = summarizeMemberAddrs(
                          member.direct_addrs,
                          member.relay_url,
                        )
                        const pingInfo = pingMap[member.node_id]
                        return (
                          <div
                            key={member.node_id}
                            className="flex flex-col justify-between gap-2.5 rounded-xl border border-border/75 bg-background/85 px-3.5 py-2.5 text-xs transition-colors hover:border-border-accent hover:bg-background sm:flex-row sm:items-center 2xl:flex-col 2xl:items-stretch"
                          >
                            <div className="flex min-w-0 items-center gap-2.5">
                              <span
                                className={`inline-flex size-7 shrink-0 items-center justify-center rounded-md border ${
                                  member.online
                                    ? 'border-emerald-500/35 bg-emerald-500/10 text-emerald-500'
                                    : 'border-border bg-muted/40 text-muted-foreground'
                                }`}
                              >
                                {phone ? <Smartphone size={13.5} /> : <Laptop size={13.5} />}
                              </span>
                              <div className="min-w-0 space-y-0.5">
                                <div className="flex flex-wrap items-center gap-1.5">
                                  {renamingKey === `member:${group.id}:${member.node_id}` ? (
                                    <span className="inline-flex items-center gap-1">
                                      <input
                                        type="text"
                                        value={renameDraft}
                                        maxLength={64}
                                        autoFocus
                                        disabled={renamingBusy}
                                        onChange={(e) => setRenameDraft(e.target.value)}
                                        onKeyDown={(e) => {
                                          if (e.key === 'Enter') void submitMemberRename(member)
                                          if (e.key === 'Escape') cancelRename()
                                        }}
                                        aria-label="设备名"
                                        placeholder="输入新设备名"
                                        className="h-6 w-36 rounded border border-brand/50 bg-card px-2 text-xs text-foreground outline-none focus:border-brand"
                                      />
                                      <button
                                        type="button"
                                        disabled={renamingBusy || !renameDraft.trim()}
                                        onClick={() => void submitMemberRename(member)}
                                        title="保存设备名"
                                        className="inline-flex size-6 items-center justify-center rounded bg-brand text-on-brand hover:bg-brand/90 disabled:opacity-40"
                                      >
                                        {renamingBusy ? (
                                          <Loader2 size={11} className="animate-spin" />
                                        ) : (
                                          <Check size={11} />
                                        )}
                                      </button>
                                      <button
                                        type="button"
                                        disabled={renamingBusy}
                                        onClick={cancelRename}
                                        title="取消"
                                        className="inline-flex size-6 items-center justify-center rounded border border-border bg-card text-muted-foreground hover:bg-muted hover:text-foreground"
                                      >
                                        <X size={11} />
                                      </button>
                                    </span>
                                  ) : (
                                    <span className="inline-flex min-w-0 items-center gap-1">
                                      <span className="truncate font-medium text-foreground">
                                        {memberDisplayName(member)}
                                      </span>
                                      {(isSelf || isAccountOwnedMember) && (
                                        <button
                                          type="button"
                                          disabled={renamingBusy}
                                          onClick={() =>
                                            startRename(
                                              `member:${group.id}:${member.node_id}`,
                                              memberDisplayName(member),
                                            )
                                          }
                                          title="修改设备名"
                                          className="inline-flex size-5 shrink-0 items-center justify-center rounded text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-40"
                                        >
                                          <Pencil size={10} />
                                        </button>
                                      )}
                                    </span>
                                  )}
                                  {member.mesh_ip && (
                                    <span className="inline-flex items-center gap-0.5">
                                      <button
                                        type="button"
                                        onClick={() =>
                                          copyText(`vip:${member.node_id}`, member.mesh_ip)
                                        }
                                        title="点击复制虚拟组网 IP（10.123.45.0/24）"
                                        className="inline-flex items-center gap-1 rounded bg-brand/12 px-1.5 py-0.5 font-mono text-[10.5px] font-medium text-brand hover:bg-brand/20"
                                      >
                                        <span>{member.mesh_ip}</span>
                                        {copiedKey === `vip:${member.node_id}` ? (
                                          <Check size={9.5} />
                                        ) : (
                                          <Copy size={9.5} />
                                        )}
                                      </button>
                                      {isAccountOwnedMember && (
                                        <button
                                          type="button"
                                          disabled={memberActionKey === `ip:${member.node_id}`}
                                          onClick={() => void handleEditMemberIp(member)}
                                          title="修改固定组网 IP（支持直接填尾号或自动互换）"
                                          className="inline-flex size-5 items-center justify-center rounded text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-40"
                                        >
                                          <Pencil size={10} />
                                        </button>
                                      )}
                                    </span>
                                  )}
                                  {isSelf && (
                                    <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                                      本机
                                    </span>
                                  )}
                                  <span className="rounded bg-muted/70 px-1.5 py-0.5 text-[10px] text-muted-foreground">
                                    {isAccountOwnedMember ? '本账号设备' : roleLabel(member.role)}
                                  </span>
                                  <span
                                    className={`inline-flex items-center gap-1 text-[10px] ${
                                      member.online ? 'text-emerald-500' : 'text-muted-foreground'
                                    }`}
                                  >
                                    <span
                                      className={`size-1.5 rounded-full ${
                                        member.online ? 'bg-emerald-500' : 'bg-muted-foreground/40'
                                      }`}
                                    />
                                    {member.online ? '在线' : '离线'}
                                  </span>
                                  {pingInfo && (
                                    <span className="rounded bg-emerald-500/12 px-1.5 py-0.5 font-mono text-[10px] text-emerald-600 dark:text-emerald-400">
                                      {pingInfo.label} {pingInfo.rttMs}ms
                                    </span>
                                  )}
                                </div>
                                <div className="flex flex-wrap items-center gap-x-2 gap-y-0.5 text-[11px] text-muted-foreground">
                                  <span>
                                    {[member.os, member.arch].filter(Boolean).join(' / ') || '在线节点'}
                                  </span>
                                  <button
                                    type="button"
                                    onClick={() => toggleMemberNetDetails(member.node_id)}
                                    className="inline-flex items-center gap-0.5 rounded px-1 py-0.5 text-[10.5px] text-muted-foreground/85 transition-colors hover:bg-muted hover:text-foreground"
                                  >
                                    {expandedNetNodes[member.node_id] ? (
                                      <ChevronDown size={11} />
                                    ) : (
                                      <ChevronRight size={11} />
                                    )}
                                    <span>网络详情</span>
                                  </button>
                                </div>
                                {expandedNetNodes[member.node_id] && (
                                  <div className="mt-1 flex flex-wrap items-center gap-x-2.5 gap-y-0.5 rounded-md bg-muted/40 px-2 py-1 font-mono text-[10.5px] text-muted-foreground">
                                    {addrSummary.lanIps.length > 0 && (
                                      <button
                                        type="button"
                                        onClick={() =>
                                          copyText(
                                            `lan:${member.node_id}`,
                                            addrSummary.lanIps[0],
                                          )
                                        }
                                        title={`内网地址：${addrSummary.lanIps.join(', ')}（点击复制）`}
                                        className="inline-flex items-center gap-1 hover:text-foreground"
                                      >
                                        <span>内网 {addrSummary.lanIps.slice(0, 2).join(', ')}</span>
                                        {copiedKey === `lan:${member.node_id}` && (
                                          <Check size={9.5} className="text-emerald-500" />
                                        )}
                                      </button>
                                    )}
                                    {addrSummary.wanIps.length > 0 && (
                                      <button
                                        type="button"
                                        onClick={() =>
                                          copyText(
                                            `wan:${member.node_id}`,
                                            addrSummary.wanIps[0],
                                          )
                                        }
                                        title={`公网地址：${addrSummary.wanIps.join(', ')}（点击复制）`}
                                        className="inline-flex items-center gap-1 hover:text-foreground"
                                      >
                                        <span>公网 {addrSummary.wanIps[0]}</span>
                                        {copiedKey === `wan:${member.node_id}` && (
                                          <Check size={9.5} className="text-emerald-500" />
                                        )}
                                      </button>
                                    )}
                                    {addrSummary.relayHost && (
                                      <span title={member.relay_url || undefined}>
                                        中继 {addrSummary.relayHost}
                                      </span>
                                    )}
                                    <span className="opacity-75">
                                      ID {member.node_id.slice(0, 10)}…
                                    </span>
                                  </div>
                                )}
                              </div>
                            </div>

                            {isSelf && (
                              <div className="flex shrink-0 items-center justify-end gap-1.5 2xl:border-t 2xl:border-border/50 2xl:pt-2">
                                {!localActive && onSwitchLocal ? (
                                  <button
                                    type="button"
                                    onClick={() => void onSwitchLocal()}
                                    className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-card px-2.5 text-[11px] font-medium text-foreground transition-colors hover:bg-muted"
                                  >
                                    <Laptop size={11.5} />
                                    <span>切回本机</span>
                                  </button>
                                ) : (
                                  <span className="inline-flex h-7 items-center gap-1.5 rounded-md border border-brand/25 bg-brand/8 px-2.5 text-[11px] font-medium text-brand dark:border-brand-bright/25 dark:bg-brand/12 dark:text-brand-bright">
                                    <span className="size-1.5 rounded-full bg-brand dark:bg-brand-bright" />
                                    <span>当前主控本机</span>
                                  </span>
                                )}
                              </div>
                            )}

                            {!isSelf && (
                              <div className="flex shrink-0 flex-wrap items-center justify-end gap-1.5 2xl:border-t 2xl:border-border/50 2xl:pt-2">
                                <button
                                  type="button"
                                  disabled={!member.online || pingingNodeId === member.node_id}
                                  onClick={() => void handlePingMember(member)}
                                  title="测试 P2P 连通性（直连 / 中继与延迟）"
                                  className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-card px-2 text-[11px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-45"
                                >
                                  {pingingNodeId === member.node_id ? (
                                    <Loader2 size={11.5} className="animate-spin" />
                                  ) : (
                                    <Activity size={11.5} />
                                  )}
                                  <span>Ping</span>
                                </button>
                                <button
                                  type="button"
                                  disabled={!member.online}
                                  onClick={() => handleControlMember(member)}
                                  title="同组免授权远程桌面控制"
                                  className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-card px-2 text-[11px] font-medium text-foreground transition-colors hover:bg-muted disabled:opacity-45"
                                >
                                  <MonitorPlay size={11.5} />
                                  <span>远程控制</span>
                                </button>
                                <button
                                  type="button"
                                  disabled={!member.online || switchingNodeId !== null}
                                  onClick={() => void handleSwitchMemberHost(member)}
                                  title="同组免授权切换主机（挂载工作台与全盘）"
                                  className="inline-flex h-7 items-center gap-1 rounded-md border border-brand/30 bg-brand/10 px-2.5 text-[11px] font-medium text-brand transition-colors hover:bg-brand hover:text-on-brand disabled:opacity-45 dark:border-brand-bright/30 dark:bg-brand/16 dark:text-brand-bright dark:hover:bg-brand dark:hover:text-on-brand"
                                >
                                  {switchingNodeId === member.node_id ? (
                                    <Loader2 size={11.5} className="animate-spin" />
                                  ) : (
                                    <ArrowRightLeft size={11.5} />
                                  )}
                                  <span>切换主机</span>
                                </button>
                                {canChangeRole && (
                                  <button
                                    type="button"
                                    disabled={memberActionKey === `role:${group.id}:${member.node_id}`}
                                    onClick={() => void handleToggleMemberRole(group, member)}
                                    title={member.role === 'admin' ? '取消管理员' : '设为管理员'}
                                    className="inline-flex h-7 items-center rounded-md border border-border bg-card px-2 text-[10px] text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-45"
                                  >
                                    {member.role === 'admin' ? '取消管理' : '设为管理'}
                                  </button>
                                )}
                                {canKick && (
                                  <button
                                    type="button"
                                    disabled={memberActionKey === `rm:${group.id}:${member.node_id}`}
                                    onClick={() => void handleRemoveMember(group, member)}
                                    title="移出该分组"
                                    className="inline-flex h-7 w-7 items-center justify-center rounded-md border border-border bg-card text-muted-foreground hover:border-destructive/40 hover:bg-destructive/10 hover:text-destructive disabled:opacity-45"
                                  >
                                    <UserMinus size={12} />
                                  </button>
                                )}
                              </div>
                            )}
                          </div>
                        )
                      })}
                    </div>
                  </div>
                )}
              </div>
            )
          })}
        </div>
      )}
    </div>
  )
}
