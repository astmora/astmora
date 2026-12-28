import { Link } from '@tanstack/react-router'
import {
  Check,
  Copy,
  Eye,
  EyeOff,
  ExternalLink,
  Globe,
  KeyRound,
  Laptop,
  Link2,
  Loader2,
  LogIn,
  Maximize2,
  MonitorPlay,
  MousePointerClick,
  PowerOff,
  RefreshCw,
  ShieldCheck,
  Smartphone,
  Unplug,
  X,
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'

import {
  VirtualScreenStage,
  type VirtualScreenMeta,
  type VirtualScreenStageHandle,
  type VirtualScreenStats,
  type VirtualScreenStatus,
} from '@/components/virtual-screen-stage'
import {
  openVirtualScreenPip,
  tryOpenWebRemoteWindow,
  type ControlScreenAsset,
} from '@/lib/virtual-screen-store'
import {
  closeControlSession,
  connectControlByCode,
  controlEventsSseUrl,
  fetchMeshStatus,
  getControlInvites,
  isTauriDesktop,
  listControlSessions,
  refreshControlInvite,
  setControlInviteEnabled,
  writeDesktopClipboardText,
  type ControlInviteKind,
  type ControlInviteView,
  type ControlInvitesResponse,
  type InboundControlSessionView,
  type MeshStatusView,
  type OutboundControlSessionView,
} from '@/server-base'

function maskInviteCode(code: string): string {
  const parts = code.split('-')
  if (parts.length <= 1) return '••••••••••••'
  return [parts[0], ...parts.slice(1).map((seg) => '•'.repeat(seg.length))].join('-')
}

function isMobileOs(os?: string | null): boolean {
  const lower = (os || '').trim().toLowerCase()
  return lower === 'android' || lower === 'harmonyos' || lower === 'ohos'
}

export function RemoteControlScreen() {
  const desktop = isTauriDesktop()
  const [meshStatus, setMeshStatus] = useState<MeshStatusView | null>(null)
  const [invites, setInvites] = useState<ControlInvitesResponse>({})
  const [inboundSessions, setInboundSessions] = useState<InboundControlSessionView[]>([])
  const [outboundSessions, setOutboundSessions] = useState<OutboundControlSessionView[]>([])
  const [loading, setLoading] = useState(true)
  const [busyKind, setBusyKind] = useState<ControlInviteKind | null>(null)
  const [togglingPerm, setTogglingPerm] = useState(false)
  const [revealPermanent, setRevealPermanent] = useState(false)

  const [codeInput, setCodeInput] = useState('')
  const [connecting, setConnecting] = useState(false)
  const [closingSessionId, setClosingSessionId] = useState<string | null>(null)

  const [activeInlineSession, setActiveInlineSession] = useState<OutboundControlSessionView | null>(
    null,
  )
  const [streamStatus, setStreamStatus] = useState<VirtualScreenStatus>('idle')
  const [inlineInteractive, setInlineInteractive] = useState(true)
  const [streamMeta, setStreamMeta] = useState<VirtualScreenMeta | null>(null)
  const [streamStats, setStreamStats] = useState<VirtualScreenStats>({
    fps: 0,
    kbps: 0,
    backend: 'none',
  })
  const stageRef = useRef<VirtualScreenStageHandle | null>(null)
  const viewerContainerRef = useRef<HTMLDivElement | null>(null)

  const [copiedKey, setCopiedKey] = useState('')
  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')

  const copyText = (key: string, text?: string | null) => {
    if (!text) return
    void writeDesktopClipboardText(text).then((ok) => {
      if (!ok) return
      setCopiedKey(key)
      window.setTimeout(() => {
        setCopiedKey((prev) => (prev === key ? '' : prev))
      }, 1600)
    })
  }

  const refreshAll = useCallback(async () => {
    setLoading(true)
    try {
      const status = await fetchMeshStatus().catch(() => null)
      if (status) setMeshStatus(status)
      if (status?.status === 'ready') {
        const [invRes, sessRes] = await Promise.all([
          getControlInvites().catch(() => ({}) as ControlInvitesResponse),
          listControlSessions().catch(() => ({
            inbound: [] as InboundControlSessionView[],
            outbound: [] as OutboundControlSessionView[],
            hub_sessions: [],
          })),
        ])
        setInvites(invRes)
        setInboundSessions(sessRes.inbound ?? [])
        setOutboundSessions(sessRes.outbound ?? [])
      } else {
        setInvites({})
        setInboundSessions([])
        setOutboundSessions([])
      }
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setLoading(false)
    }
  }, [])

  useEffect(() => {
    void refreshAll()
  }, [refreshAll])

  // Real-time SSE listener: auto-updates one-time invite code when consumed, and reacts
  // immediately when sessions connect or get revoked by permanent code refresh / disconnect.
  useEffect(() => {
    if (typeof EventSource === 'undefined') return
    const es = new EventSource(controlEventsSseUrl())

    const onInviteRotated = (ev: MessageEvent<string>) => {
      try {
        const data = JSON.parse(ev.data) as {
          kind?: ControlInviteKind
          version?: number
          reason?: string
          invites?: ControlInvitesResponse
          invite?: ControlInviteView
        }
        if (data.invites) {
          setInvites(data.invites)
        } else if (data.invite) {
          setInvites((prev) => ({
            ...prev,
            ...(data.invite!.kind === 'one_time'
              ? { one_time: data.invite }
              : { permanent: data.invite }),
          }))
        } else {
          void getControlInvites()
            .then((res) => setInvites(res))
            .catch(() => undefined)
        }
        if (data.kind === 'one_time' && data.reason === 'consumed') {
          setNotice(
            `一次性远控邀请码已被使用，已自动刷新为新邀请码（v${data.version ?? ''}），旧码已失效。`,
          )
        }
      } catch {
        // Ignore malformed SSE payload.
      }
    }

    const onSessionConnected = () => {
      void listControlSessions()
        .then((res) => {
          setInboundSessions(res.inbound ?? [])
          setOutboundSessions(res.outbound ?? [])
        })
        .catch(() => undefined)
    }

    const onSessionRevoked = (ev: MessageEvent<string>) => {
      try {
        const data = JSON.parse(ev.data) as { session_id?: string; reason?: string }
        const sid = data.session_id || ''
        if (sid) {
          setInboundSessions((prev) => prev.filter((s) => s.session_id !== sid))
          setOutboundSessions((prev) => prev.filter((s) => s.session_id !== sid))
          setActiveInlineSession((prev) => {
            if (prev?.session_id === sid) {
              setNotice(
                data.reason === 'permanent_invite_refreshed'
                  ? '远端主机已手动刷新永久邀请码，当前远控连接已自动断开。'
                  : '远控会话已断开。',
              )
              return null
            }
            return prev
          })
        }
      } catch {
        // Ignore malformed SSE payload.
      }
    }

    es.addEventListener('control_invite_rotated', onInviteRotated as EventListener)
    es.addEventListener('control_session_connected', onSessionConnected as EventListener)
    es.addEventListener('control_session_revoked', onSessionRevoked as EventListener)

    return () => {
      es.close()
    }
  }, [])

  const handleRefreshInvite = async (kind: ControlInviteKind) => {
    setBusyKind(kind)
    setError('')
    setNotice('')
    try {
      const updated = await refreshControlInvite(kind)
      setInvites((prev) => ({
        ...prev,
        ...(kind === 'one_time' ? { one_time: updated } : { permanent: updated }),
      }))
      if (kind === 'permanent') {
        setNotice(
          updated.version > 1
            ? '永久远控邀请码已手动刷新，旧码立即失效且所有旧会话已断开。'
            : '已生成永久远控邀请码（使用后不会自动刷新，可随时手动刷新）。',
        )
        const sessRes = await listControlSessions().catch(() => null)
        if (sessRes) {
          setInboundSessions(sessRes.inbound ?? [])
        }
      } else {
        setNotice(
          updated.version > 1
            ? '一次性远控邀请码已手动刷新，旧码立即失效。'
            : '已生成一次性远控邀请码（使用一次后自动刷新并失效）。',
        )
      }
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setBusyKind(null)
    }
  }

  const handleTogglePermanentEnabled = async () => {
    const current = invites.permanent
    if (!current) return
    setTogglingPerm(true)
    setError('')
    setNotice('')
    try {
      const updated = await setControlInviteEnabled('permanent', !current.enabled)
      setInvites((prev) => ({ ...prev, permanent: updated }))
      setNotice(
        updated.enabled
          ? '已重新启用永久远控邀请码。'
          : '已停用永久远控邀请码，现有永久邀请码会话已断开。',
      )
      const sessRes = await listControlSessions().catch(() => null)
      if (sessRes) {
        setInboundSessions(sessRes.inbound ?? [])
      }
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setTogglingPerm(false)
    }
  }

  const openSessionViewer = useCallback(
    (session: OutboundControlSessionView, preferInline = false) => {
      const phone = isMobileOs(session.host_os)
      const displayName = session.host_name || session.host_node_id.slice(0, 12)
      if (!preferInline) {
        if (desktop) {
          openVirtualScreenPip({
            assetId: session.session_id,
            name: displayName,
            platform: session.host_os || undefined,
            source: 'control_session',
            display: phone ? undefined : 'auto',
            displayId: phone ? 0 : undefined,
            isPhone: phone,
          })
          return
        }
        const openedTab = tryOpenWebRemoteWindow({
          assetId: session.session_id,
          name: displayName,
          platform: session.host_os || undefined,
          source: 'control_session',
          display: phone ? undefined : 'auto',
          displayId: phone ? 0 : undefined,
          isPhone: phone,
        })
        if (openedTab) {
          setActiveInlineSession((cur) => (cur?.session_id === session.session_id ? null : cur))
          return
        }
      }
      setActiveInlineSession(session)
    },
    [desktop],
  )

  const handleConnectByCode = async () => {
    const code = codeInput.trim()
    if (!code) return
    setConnecting(true)
    setError('')
    setNotice('')
    try {
      const session = await connectControlByCode(code)
      setCodeInput('')
      setOutboundSessions((prev) => [
        session,
        ...prev.filter((s) => s.session_id !== session.session_id),
      ])
      setNotice(
        `已通过${session.invite_kind === 'one_time' ? '一次性' : '永久'}邀请码连接主机「${session.host_name}」（不会加入 Mesh 自动发现）。`,
      )
      openSessionViewer(session)
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setConnecting(false)
    }
  }

  const handleCloseSession = async (sessionId: string) => {
    setClosingSessionId(sessionId)
    setError('')
    try {
      await closeControlSession(sessionId)
      setInboundSessions((prev) => prev.filter((s) => s.session_id !== sessionId))
      setOutboundSessions((prev) => prev.filter((s) => s.session_id !== sessionId))
      setActiveInlineSession((prev) => (prev?.session_id === sessionId ? null : prev))
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setClosingSessionId(null)
    }
  }

  const inlineAsset = useMemo<ControlScreenAsset | null>(() => {
    if (!activeInlineSession) return null
    const phone = isMobileOs(activeInlineSession.host_os)
    return {
      id: activeInlineSession.session_id,
      kind: phone ? 'phone' : 'desktop',
      name: activeInlineSession.host_name || activeInlineSession.host_node_id.slice(0, 12),
      alias: activeInlineSession.host_name || activeInlineSession.host_node_id.slice(0, 12),
      host_platform: activeInlineSession.host_os || null,
      online: true,
      source: 'control_session',
      h264_supported: true,
      actions: [{ name: 'screen.capture' }],
    }
  }, [activeInlineSession])

  const meshReady = meshStatus?.status === 'ready'
  const oneTime = invites.one_time ?? null
  const permanent = invites.permanent ?? null
  const webRemoteUrl = useMemo(() => {
    const explicit = meshStatus?.web_remote_url?.trim()
    if (explicit) return explicit
    const hub = meshStatus?.hub_url?.trim()
    if (!hub) return ''
    return `${hub.replace(/\/+$/, '')}/remote`
  }, [meshStatus?.hub_url, meshStatus?.web_remote_url])

  const buildWebRemoteShareUrl = (code: string) => {
    if (!webRemoteUrl) return ''
    return `${webRemoteUrl}?code=${encodeURIComponent(code)}`
  }

  return (
    <div className="flex h-full min-h-0 flex-col overflow-y-auto bg-background">
      <div className="mx-auto w-full max-w-[1680px] space-y-5 px-5 py-6 sm:px-8">
        {/* Page Header */}
        <div className="flex flex-wrap items-start justify-between gap-3 border-b border-border pb-4">
          <div className="space-y-1">
            <div className="flex items-center gap-2.5">
              <span className="inline-flex size-8 items-center justify-center rounded-lg bg-brand/12 text-brand">
                <MonitorPlay size={18} strokeWidth={1.8} />
              </span>
              <h1 className="text-lg font-semibold tracking-tight text-foreground">独立远程控制</h1>
              <span
                className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 text-[11px] font-medium ${
                  meshReady
                    ? 'bg-emerald-500/12 text-emerald-600 dark:text-emerald-400'
                    : 'bg-muted text-muted-foreground'
                }`}
              >
                <span
                  className={`size-1.5 rounded-full ${
                    meshReady ? 'bg-emerald-500' : 'bg-muted-foreground/50'
                  }`}
                />
                {meshReady
                  ? '远控通道已就绪'
                  : meshStatus?.status === 'connecting'
                    ? '正在连接中继网络'
                    : '需先登录账号'}
              </span>
            </div>
            <p className="text-xs text-muted-foreground">
              通过邀请码直接远程控制目标主机；与 Mesh 组网严格隔离，目标主机
              <span className="font-medium text-foreground">不会被自动发现</span>
              ，仅授予远程桌面控制权，不开放文件/工作台接入。
            </p>
          </div>
          <button
            type="button"
            disabled={loading}
            onClick={() => void refreshAll()}
            className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-card px-3 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-50"
          >
            <RefreshCw size={13} className={loading ? 'animate-spin' : ''} />
            <span>刷新状态</span>
          </button>
        </div>

        {/* Login Required Notice when in standalone mode */}
        {!meshReady && meshStatus?.status !== 'connecting' && (
          <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-border bg-card px-4 py-3 text-xs">
            <div className="min-w-0 space-y-0.5">
              <p className="font-medium text-foreground">当前为单机模式，未登录组网账号</p>
              <p className="text-muted-foreground">
                单机自用无需登录；使用远程控制需要先登录或注册组网账号以接入中继网络。
              </p>
            </div>
            <Link
              to="/devices"
              className="inline-flex h-8 shrink-0 items-center gap-1.5 rounded-lg bg-brand px-3.5 text-xs font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90"
            >
              <LogIn size={13} />
              <span>前往登录账号</span>
            </Link>
          </div>
        )}

        {/* Feedback Banners */}
        {error && (
          <div className="flex items-center justify-between gap-2 rounded-lg border border-destructive/40 bg-destructive/10 px-3.5 py-2.5 text-xs text-destructive">
            <span className="min-w-0 break-all">{error}</span>
            <button type="button" onClick={() => setError('')} className="shrink-0 opacity-75 hover:opacity-100">
              <X size={13} />
            </button>
          </div>
        )}
        {notice && (
          <div className="flex items-center justify-between gap-2 rounded-lg border border-emerald-500/30 bg-emerald-500/10 px-3.5 py-2.5 text-xs text-emerald-700 dark:text-emerald-400">
            <span className="min-w-0">{notice}</span>
            <button type="button" onClick={() => setNotice('')} className="shrink-0 opacity-75 hover:opacity-100">
              <X size={13} />
            </button>
          </div>
        )}

        {/* Inline Remote Screen Viewer (Web / Browser mode or explicit inline view) */}
        {activeInlineSession && inlineAsset && (
          <div
            ref={viewerContainerRef}
            className="overflow-hidden rounded-2xl border border-border-accent bg-card text-foreground shadow-[var(--shadow-card)]"
          >
            <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border bg-panel/80 px-3.5 py-2">
              <div className="flex min-w-0 items-center gap-2">
                <span
                  className={`size-2 shrink-0 rounded-full ${
                    streamStatus === 'live'
                      ? 'bg-emerald-500 shadow-[0_0_8px_rgba(16,185,129,0.7)]'
                      : streamStatus === 'connecting'
                        ? 'animate-pulse bg-amber-400'
                        : 'bg-destructive'
                  }`}
                />
                <span className="truncate text-xs font-semibold text-foreground">
                  {activeInlineSession.host_name}
                </span>
                <span className="rounded-md bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                  {activeInlineSession.invite_kind === 'one_time' ? '一次性邀请码' : '永久邀请码'}
                </span>
                {streamStatus === 'live' && (
                  <span className="rounded-full border border-brand/25 bg-brand/10 px-2 py-0.5 font-mono text-[10px] text-brand dark:text-brand-bright">
                    {streamMeta?.screenWidth ?? 0}×{streamMeta?.screenHeight ?? 0} ·{' '}
                    {streamStats.fps > 0 ? `${streamStats.fps} FPS` : '静止省流'}
                    {streamStats.path === 'direct'
                      ? ' · 直连'
                      : streamStats.path === 'relay'
                        ? ' · 中继'
                        : streamStats.path === 'local'
                          ? ' · 本机'
                          : ''}
                    {typeof streamStats.rttMs === 'number' ? ` ${streamStats.rttMs}ms` : ''}
                  </span>
                )}
              </div>
              <div className="flex items-center gap-1.5">
                <button
                  type="button"
                  onClick={() => openSessionViewer(activeInlineSession, false)}
                  className="inline-flex h-7 items-center gap-1 rounded-md border border-border-accent bg-card px-2 text-[11px] text-foreground transition-colors hover:bg-accent"
                >
                  <ExternalLink size={12} />
                  <span>{desktop ? '独立窗口' : '新标签页全功能'}</span>
                </button>
                <button
                  type="button"
                  onClick={() => {
                    if (streamStatus === 'live') {
                      stageRef.current?.requestKeyframe()
                    } else {
                      stageRef.current?.reconnect()
                    }
                  }}
                  title="刷新关键帧 / 重连"
                  className="inline-flex h-7 w-7 items-center justify-center rounded-md border border-border-accent bg-card text-foreground transition-colors hover:bg-accent"
                >
                  <RefreshCw size={12.5} />
                </button>
                <button
                  type="button"
                  onClick={() => setInlineInteractive((v) => !v)}
                  title={
                    inlineInteractive
                      ? '双击 Alt 释放鼠键，或点击切为只读观看'
                      : '当前只读，点击启用鼠键控制'
                  }
                  className={`inline-flex h-7 items-center gap-1 rounded-md border px-2 text-[11px] font-medium transition-colors ${
                    inlineInteractive
                      ? 'border-primary/35 bg-primary/10 text-primary hover:bg-primary/15'
                      : 'border-border-accent bg-card text-muted-foreground hover:bg-accent hover:text-foreground'
                  }`}
                >
                  {inlineInteractive ? <MousePointerClick size={12} /> : <Eye size={12} />}
                  <span>{inlineInteractive ? '可控' : '只读'}</span>
                </button>
                <button
                  type="button"
                  onClick={() => {
                    if (document.fullscreenElement) {
                      void document.exitFullscreen()
                    } else {
                      void viewerContainerRef.current?.requestFullscreen?.()
                    }
                  }}
                  title="全屏"
                  className="inline-flex h-7 w-7 items-center justify-center rounded-md border border-border-accent bg-card text-foreground transition-colors hover:bg-accent"
                >
                  <Maximize2 size={12.5} />
                </button>
                <button
                  type="button"
                  onClick={() => void handleCloseSession(activeInlineSession.session_id)}
                  className="inline-flex h-7 items-center gap-1 rounded-md border border-destructive/35 bg-destructive/12 px-2.5 text-[11px] font-medium text-destructive transition-colors hover:bg-destructive/20"
                >
                  <Unplug size={12} />
                  <span>断开远控</span>
                </button>
              </div>
            </div>
            <div className="relative h-[62vh] min-h-[360px] max-h-[760px] w-full bg-panel dark:bg-[#090c10]">
              <VirtualScreenStage
                ref={stageRef}
                asset={inlineAsset}
                display="auto"
                displayId={0}
                fps={60}
                quality={78}
                bitrateMbps={8}
                interactive={inlineInteractive}
                active
                compact={false}
                fitMode="contain"
                fillContainer
                onMetaChange={setStreamMeta}
                onStatusChange={setStreamStatus}
                onStatsChange={setStreamStats}
                onReleaseControl={() => {
                  setInlineInteractive(false)
                  setNotice('已双击 Alt 释放鼠键控制（已切为只读，点击「只读」可恢复）')
                }}
              />
            </div>
          </div>
        )}

        {/* Main 2-column Workspace */}
        <div className="grid gap-5 lg:grid-cols-2">
          {/* LEFT COLUMN: Allow Remote Control of This Machine */}
          <section className="space-y-4 rounded-xl border border-border bg-card p-5 shadow-xs">
            <div className="flex items-start justify-between gap-2">
              <div className="space-y-0.5">
                <h2 className="text-sm font-semibold text-foreground">允许远程控制本机</h2>
                <p className="text-xs text-muted-foreground">
                  创建并分享邀请码给协助方，无需加入同一 Mesh 分组即可发起远程桌面控制。
                </p>
              </div>
              {meshStatus?.device_name && (
                <span className="shrink-0 rounded-md bg-muted px-2 py-0.5 text-[11px] text-muted-foreground">
                  {meshStatus.device_name}
                </span>
              )}
            </div>

            {/* Hub Web Remote Entry URL */}
            {meshReady && webRemoteUrl && (
              <div className="space-y-2 rounded-lg border border-emerald-500/25 bg-emerald-500/[0.05] p-3.5">
                <div className="flex items-center justify-between gap-2">
                  <div className="flex items-center gap-1.5 text-xs font-semibold text-foreground">
                    <Globe size={13.5} className="text-emerald-500" />
                    <span>Hub Web 浏览器远控入口</span>
                    <span className="rounded-full bg-emerald-500/12 px-2 py-0.5 text-[10px] font-medium text-emerald-600 dark:text-emerald-400">
                      P2P 直连优先
                    </span>
                  </div>
                </div>
                <div className="flex items-center gap-2">
                  <div className="flex h-9 min-w-0 flex-1 items-center rounded-md border border-border bg-card px-2.5 font-mono text-xs text-foreground select-all">
                    <span className="truncate">{webRemoteUrl}</span>
                  </div>
                  <button
                    type="button"
                    onClick={() => copyText('web-entry', webRemoteUrl)}
                    title="复制 Hub Web 远控入口地址"
                    className="inline-flex h-9 shrink-0 items-center gap-1.5 rounded-md border border-border bg-card px-2.5 text-xs font-medium text-foreground transition-colors hover:bg-muted"
                  >
                    {copiedKey === 'web-entry' ? (
                      <>
                        <Check size={13} className="text-emerald-500" />
                        <span>已复制</span>
                      </>
                    ) : (
                      <>
                        <Copy size={13} />
                        <span>复制地址</span>
                      </>
                    )}
                  </button>
                  <a
                    href={webRemoteUrl}
                    target="_blank"
                    rel="noreferrer"
                    title="在浏览器中打开 Web 远控入口"
                    className="inline-flex h-9 shrink-0 items-center gap-1 rounded-md border border-border bg-card px-2.5 text-xs font-medium text-foreground transition-colors hover:bg-muted"
                  >
                    <ExternalLink size={13} />
                    <span>打开</span>
                  </a>
                </div>
                <p className="text-[11px] leading-relaxed text-muted-foreground">
                  无需安装客户端：任意电脑浏览器打开此地址并输入下方邀请码，通过 Hub 定位源电脑后优先建立 WebRTC P2P 直连控制。
                </p>
              </div>
            )}

            {/* Card 1: One-Time Invite Code */}
            <div className="space-y-3 rounded-lg border border-border bg-background/70 p-4">
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <span className="text-xs font-semibold text-foreground">一次性邀请码</span>
                  <span className="rounded-full bg-amber-500/12 px-2 py-0.5 text-[10px] font-medium text-amber-600 dark:text-amber-400">
                    用后自动刷新失效
                  </span>
                </div>
                {oneTime && (
                  <span className="font-mono text-[10px] text-muted-foreground">
                    v{oneTime.version}
                  </span>
                )}
              </div>

              {oneTime?.code ? (
                <div className="flex items-center gap-2">
                  <div className="flex h-10 min-w-0 flex-1 items-center rounded-md border border-border bg-card px-3 font-mono text-sm font-semibold tracking-wider text-foreground select-all">
                    {oneTime.code}
                  </div>
                  <button
                    type="button"
                    onClick={() => copyText('ot-code', oneTime.code)}
                    title="复制一次性邀请码"
                    className="inline-flex h-10 shrink-0 items-center gap-1.5 rounded-md border border-border bg-card px-3 text-xs font-medium text-foreground transition-colors hover:bg-muted"
                  >
                    {copiedKey === 'ot-code' ? (
                      <>
                        <Check size={13.5} className="text-emerald-500" />
                        <span>已复制</span>
                      </>
                    ) : (
                      <>
                        <Copy size={13.5} />
                        <span>复制</span>
                      </>
                    )}
                  </button>
                  {webRemoteUrl && (
                    <button
                      type="button"
                      onClick={() => copyText('ot-web', buildWebRemoteShareUrl(oneTime.code!))}
                      title="复制带一次性邀请码的浏览器远控直达链接"
                      className="inline-flex h-10 shrink-0 items-center gap-1.5 rounded-md border border-emerald-500/30 bg-emerald-500/10 px-2.5 text-xs font-medium text-emerald-700 transition-colors hover:bg-emerald-500/15 dark:text-emerald-400"
                    >
                      {copiedKey === 'ot-web' ? (
                        <>
                          <Check size={13.5} />
                          <span>已复制链接</span>
                        </>
                      ) : (
                        <>
                          <Link2 size={13.5} />
                          <span>Web 链接</span>
                        </>
                      )}
                    </button>
                  )}
                  <button
                    type="button"
                    disabled={busyKind !== null || !meshReady}
                    onClick={() => void handleRefreshInvite('one_time')}
                    title="手动刷新一次性邀请码（旧码立即失效）"
                    aria-label="刷新一次性邀请码"
                    className="inline-flex size-10 shrink-0 items-center justify-center rounded-md border border-border bg-card text-foreground transition-colors hover:bg-muted disabled:opacity-50"
                  >
                    <RefreshCw
                      size={15}
                      className={busyKind === 'one_time' ? 'animate-spin' : ''}
                    />
                  </button>
                </div>
              ) : (
                <button
                  type="button"
                  disabled={busyKind !== null || !meshReady}
                  onClick={() => void handleRefreshInvite('one_time')}
                  className="inline-flex h-9 w-full items-center justify-center gap-1.5 rounded-lg bg-brand px-3 text-xs font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90 disabled:opacity-50"
                >
                  {busyKind === 'one_time' ? (
                    <Loader2 size={13.5} className="animate-spin" />
                  ) : (
                    <KeyRound size={13.5} />
                  )}
                  <span>生成一次性邀请码</span>
                </button>
              )}

              <p className="text-[11px] leading-relaxed text-muted-foreground">
                适合临时远程协助：对方凭码连入一次后，旧码立即失效并自动生成全新邀请码；也可点击右侧刷新图标随时手动更换。
              </p>
            </div>

            {/* Card 2: Permanent Invite Code */}
            <div className="space-y-3 rounded-lg border border-border bg-background/70 p-4">
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <span className="text-xs font-semibold text-foreground">永久邀请码</span>
                  <span className="rounded-full bg-sky-500/12 px-2 py-0.5 text-[10px] font-medium text-sky-600 dark:text-sky-400">
                    不自动刷新
                  </span>
                  {permanent && !permanent.enabled && (
                    <span className="rounded-full bg-muted px-2 py-0.5 text-[10px] font-medium text-muted-foreground">
                      已停用
                    </span>
                  )}
                </div>
                {permanent && (
                  <div className="flex items-center gap-2">
                    <span className="font-mono text-[10px] text-muted-foreground">
                      v{permanent.version} · 已用 {permanent.used_count} 次
                    </span>
                    <button
                      type="button"
                      disabled={togglingPerm}
                      onClick={() => void handleTogglePermanentEnabled()}
                      className={`inline-flex h-6 items-center gap-1 rounded-full border px-2 text-[10px] font-medium transition-colors ${
                        permanent.enabled
                          ? 'border-emerald-500/40 bg-emerald-500/12 text-emerald-600 dark:text-emerald-400'
                          : 'border-border bg-muted text-muted-foreground hover:text-foreground'
                      }`}
                    >
                      <PowerOff size={10} />
                      <span>{permanent.enabled ? '已启用' : '已停用'}</span>
                    </button>
                  </div>
                )}
              </div>

              {permanent?.code ? (
                <div className="flex items-center gap-2">
                  <div
                    className={`flex h-10 min-w-0 flex-1 items-center justify-between gap-2 rounded-md border border-border bg-card px-3 font-mono text-sm font-semibold tracking-wider ${
                      permanent.enabled ? 'text-foreground' : 'text-muted-foreground line-through'
                    }`}
                  >
                    <span className="truncate select-all">
                      {revealPermanent ? permanent.code : maskInviteCode(permanent.code)}
                    </span>
                    <button
                      type="button"
                      onClick={() => setRevealPermanent((v) => !v)}
                      title={revealPermanent ? '隐藏永久邀请码' : '显示永久邀请码'}
                      className="shrink-0 text-muted-foreground hover:text-foreground"
                    >
                      {revealPermanent ? <EyeOff size={14} /> : <Eye size={14} />}
                    </button>
                  </div>
                  <button
                    type="button"
                    onClick={() => copyText('perm-code', permanent.code)}
                    title="复制永久邀请码"
                    className="inline-flex h-10 shrink-0 items-center gap-1.5 rounded-md border border-border bg-card px-3 text-xs font-medium text-foreground transition-colors hover:bg-muted"
                  >
                    {copiedKey === 'perm-code' ? (
                      <>
                        <Check size={13.5} className="text-emerald-500" />
                        <span>已复制</span>
                      </>
                    ) : (
                      <>
                        <Copy size={13.5} />
                        <span>复制</span>
                      </>
                    )}
                  </button>
                  {webRemoteUrl && (
                    <button
                      type="button"
                      onClick={() => copyText('perm-web', buildWebRemoteShareUrl(permanent.code!))}
                      title="复制带永久邀请码的浏览器远控直达链接"
                      className="inline-flex h-10 shrink-0 items-center gap-1.5 rounded-md border border-emerald-500/30 bg-emerald-500/10 px-2.5 text-xs font-medium text-emerald-700 transition-colors hover:bg-emerald-500/15 dark:text-emerald-400"
                    >
                      {copiedKey === 'perm-web' ? (
                        <>
                          <Check size={13.5} />
                          <span>已复制链接</span>
                        </>
                      ) : (
                        <>
                          <Link2 size={13.5} />
                          <span>Web 链接</span>
                        </>
                      )}
                    </button>
                  )}
                  <button
                    type="button"
                    disabled={busyKind !== null || !meshReady}
                    onClick={() => void handleRefreshInvite('permanent')}
                    title="手动刷新永久邀请码（旧码立即作废并断开旧会话）"
                    aria-label="刷新永久邀请码"
                    className="inline-flex size-10 shrink-0 items-center justify-center rounded-md border border-border bg-card text-foreground transition-colors hover:bg-muted disabled:opacity-50"
                  >
                    <RefreshCw
                      size={15}
                      className={busyKind === 'permanent' ? 'animate-spin' : ''}
                    />
                  </button>
                </div>
              ) : (
                <button
                  type="button"
                  disabled={busyKind !== null || !meshReady}
                  onClick={() => void handleRefreshInvite('permanent')}
                  className="inline-flex h-9 w-full items-center justify-center gap-1.5 rounded-md border border-border bg-card px-3 text-xs font-medium text-foreground transition-colors hover:bg-muted disabled:opacity-50"
                >
                  {busyKind === 'permanent' ? (
                    <Loader2 size={13.5} className="animate-spin" />
                  ) : (
                    <KeyRound size={13.5} />
                  )}
                  <span>生成永久邀请码</span>
                </button>
              )}

              <p className="text-[11px] leading-relaxed text-muted-foreground">
                适合无人值守远程访问：使用后保持不变，不会自动刷新；点击右侧刷新图标将立即作废旧码并断开正在使用旧码的连接。
              </p>
            </div>

            {/* Active Inbound Sessions */}
            <div className="space-y-2 pt-1">
              <div className="flex items-center justify-between">
                <span className="text-xs font-medium text-foreground">
                  正在控制本机的会话（{inboundSessions.length}）
                </span>
              </div>
              {inboundSessions.length === 0 ? (
                <p className="rounded-md border border-dashed border-border px-3 py-2.5 text-center text-[11px] text-muted-foreground">
                  当前没有外部邀请码远控连接
                </p>
              ) : (
                <div className="space-y-2">
                  {inboundSessions.map((sess) => (
                    <div
                      key={sess.session_id}
                      className="flex items-center justify-between gap-2 rounded-lg border border-border bg-background px-3 py-2 text-xs"
                    >
                      <div className="min-w-0">
                        <div className="flex items-center gap-1.5">
                          <span className="size-1.5 rounded-full bg-emerald-500" />
                          <span className="truncate font-medium text-foreground">
                            {sess.controller_name || sess.controller_node_id.slice(0, 12)}
                          </span>
                          <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                            {sess.invite_kind === 'one_time' ? '一次性' : `永久 v${sess.invite_version}`}
                          </span>
                        </div>
                        <p className="truncate font-mono text-[10px] text-muted-foreground">
                          {sess.controller_node_id.slice(0, 18)}…
                        </p>
                      </div>
                      <button
                        type="button"
                        disabled={closingSessionId === sess.session_id}
                        onClick={() => void handleCloseSession(sess.session_id)}
                        className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md border border-destructive/30 bg-destructive/10 px-2.5 text-[11px] font-medium text-destructive transition-colors hover:bg-destructive/20 disabled:opacity-50"
                      >
                        <Unplug size={11.5} />
                        <span>断开</span>
                      </button>
                    </div>
                  ))}
                </div>
              )}
            </div>
          </section>

          {/* RIGHT COLUMN: Control a Remote Host by Invite Code */}
          <section className="space-y-4 rounded-xl border border-border bg-card p-5 shadow-xs">
            <div className="space-y-0.5">
              <h2 className="text-sm font-semibold text-foreground">输入邀请码控制远程主机</h2>
              <p className="text-xs text-muted-foreground">
                输入目标主机的一次性（RC1-...）或永久（RCP-...）远控邀请码，免弹窗直连操控。
              </p>
            </div>

            <div className="space-y-3 rounded-lg border border-border bg-background/70 p-4">
              <div className="flex flex-col gap-2.5 sm:flex-row">
                <input
                  type="text"
                  value={codeInput}
                  onChange={(e) => setCodeInput(e.target.value.toUpperCase())}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter') void handleConnectByCode()
                  }}
                  placeholder="输入远控邀请码（如 RC1-XXX-XXX-XXX 或 RCP-XXXX-XXXX-XXXX）"
                  className="h-10 min-w-0 flex-1 rounded-md border border-border bg-card px-3 font-mono text-xs tracking-wider text-foreground outline-none focus:border-foreground/50"
                />
                <button
                  type="button"
                  disabled={connecting || !codeInput.trim() || !meshReady}
                  onClick={() => void handleConnectByCode()}
                  className="inline-flex h-10 shrink-0 items-center justify-center gap-1.5 rounded-lg bg-brand px-4 text-xs font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90 disabled:opacity-50"
                >
                  {connecting ? (
                    <Loader2 size={14} className="animate-spin" />
                  ) : (
                    <MonitorPlay size={14} />
                  )}
                  <span>{connecting ? '连接中…' : '立即远控'}</span>
                </button>
              </div>

              <div className="flex items-start gap-2 rounded-md bg-muted/50 px-3 py-2 text-[11px] text-muted-foreground">
                <ShieldCheck size={14} className="mt-0.5 shrink-0 text-emerald-500" />
                <span>
                  零组网暴露：使用远控邀请码建立的连接仅在本次内存中生效，目标主机
                  <strong className="font-medium text-foreground">不会出现在您的 Mesh 节点发现列表</strong>
                  或主机切换器中。
                </span>
              </div>
            </div>

            {/* Active Outbound Control Sessions */}
            <div className="space-y-2 pt-1">
              <span className="text-xs font-medium text-foreground">
                当前远控连接（{outboundSessions.length}）
              </span>
              {outboundSessions.length === 0 ? (
                <div className="rounded-lg border border-dashed border-border px-4 py-8 text-center">
                  <MonitorPlay size={22} className="mx-auto mb-2 text-muted-foreground/60" />
                  <p className="text-xs text-muted-foreground">
                    输入对方分享的远控邀请码即可快速建立加密直连画面
                  </p>
                </div>
              ) : (
                <div className="space-y-2">
                  {outboundSessions.map((sess) => {
                    const phone = isMobileOs(sess.host_os)
                    return (
                      <div
                        key={sess.session_id}
                        className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border bg-background px-3.5 py-2.5 text-xs"
                      >
                        <div className="flex min-w-0 items-center gap-2.5">
                          <span className="inline-flex size-8 shrink-0 items-center justify-center rounded-md border border-border bg-card text-foreground">
                            {phone ? <Smartphone size={15} /> : <Laptop size={15} />}
                          </span>
                          <div className="min-w-0">
                            <div className="flex items-center gap-1.5">
                              <span className="truncate font-medium text-foreground">
                                {sess.host_name || sess.host_node_id.slice(0, 12)}
                              </span>
                              <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                                {sess.invite_kind === 'one_time' ? '一次性' : '永久'}
                              </span>
                            </div>
                            <p className="truncate text-[11px] text-muted-foreground">
                              {[sess.host_os, sess.host_arch].filter(Boolean).join('/') || '远程主机'}
                            </p>
                          </div>
                        </div>

                        <div className="flex shrink-0 items-center gap-1.5">
                          <button
                            type="button"
                            onClick={() => openSessionViewer(sess, false)}
                            className="inline-flex h-7 items-center gap-1 rounded-md bg-brand px-2.5 text-[11px] font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90"
                          >
                            <MonitorPlay size={12} />
                            <span>{desktop ? '打开窗口' : '全功能打开'}</span>
                          </button>
                          <button
                            type="button"
                            onClick={() => openSessionViewer(sess, true)}
                            className="inline-flex h-7 items-center rounded-md border border-border bg-card px-2 text-[11px] text-muted-foreground hover:bg-muted hover:text-foreground"
                          >
                            页内查看
                          </button>
                          <button
                            type="button"
                            disabled={closingSessionId === sess.session_id}
                            onClick={() => void handleCloseSession(sess.session_id)}
                            title="断开远控会话"
                            className="inline-flex h-7 w-7 items-center justify-center rounded-md border border-border bg-card text-muted-foreground transition-colors hover:border-destructive/40 hover:bg-destructive/10 hover:text-destructive disabled:opacity-50"
                          >
                            <Unplug size={12} />
                          </button>
                        </div>
                      </div>
                    )
                  })}
                </div>
              )}
            </div>
          </section>
        </div>
      </div>
    </div>
  )
}
