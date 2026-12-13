import {
  Check,
  ChevronDown,
  Clock,
  Copy,
  Globe,
  KeyRound,
  Laptop,
  Lock,
  LogOut,
  Monitor,
  RefreshCw,
  Shield,
  Smartphone,
} from 'lucide-react'
import { useCallback, useEffect, useState } from 'react'

import {
  describeDesktopError,
  desktopBridgeState,
  fetchDesktopWebAccessState,
  fetchDesktopWebSessions,
  isDesktopCommandDenied,
  revokeAllDesktopWebSessions,
  revokeDesktopWebSession,
  sanitizeErrorText,
  setDesktopWebAccess,
  type DesktopWebAccessState,
  type DesktopWebSession,
} from '@/server-base'

const ACL_DENIED_HINT =
  '当前上下文不允许控制 Web 访问，请在宿主机器的原生桌面端或用 astmora web 操作'

const SESSION_TTL_OPTIONS: Array<{ value: number; label: string }> = [
  { value: 0, label: '当前浏览器会话（关闭浏览器失效）' },
  { value: 3600, label: '1 小时' },
  { value: 86400, label: '24 小时' },
  { value: 604800, label: '7 天' },
  { value: 2592000, label: '30 天' },
]

function formatRelativeTime(unixSecs: number): string {
  const diff = Math.max(0, Math.floor(Date.now() / 1000) - unixSecs)
  if (diff < 20) return '刚刚'
  if (diff < 60) return `${diff} 秒前`
  if (diff < 3600) return `${Math.floor(diff / 60)} 分钟前`
  if (diff < 86400) return `${Math.floor(diff / 3600)} 小时前`
  return `${Math.floor(diff / 86400)} 天前`
}

function formatExpiryRemaining(expiresAt: number | null): string {
  if (!expiresAt) return '浏览器会话'
  const remain = expiresAt - Math.floor(Date.now() / 1000)
  if (remain <= 0) return '已过期'
  if (remain < 3600) return `${Math.max(1, Math.ceil(remain / 60))} 分钟后过期`
  if (remain < 86400) return `${Math.ceil(remain / 3600)} 小时后过期`
  return `${Math.ceil(remain / 86400)} 天后过期`
}

function isMobileLabel(label: string): boolean {
  return /iphone|ipad|android|harmony/i.test(label)
}

export function WebAccessCard() {
  const [bridge, setBridge] = useState(() => desktopBridgeState())
  const desktop = bridge === 'authorized'
  const [state, setState] = useState<DesktopWebAccessState | null>(null)
  const [loading, setLoading] = useState(desktop)
  const [portInput, setPortInput] = useState('3000')
  const [allowLan, setAllowLan] = useState(true)
  const [requireToken, setRequireToken] = useState(false)
  const [accessToken, setAccessToken] = useState('')
  const [sessionTtlSecs, setSessionTtlSecs] = useState(0)
  const [sessions, setSessions] = useState<DesktopWebSession[]>([])
  const [sessionsLoading, setSessionsLoading] = useState(false)
  const [revokingId, setRevokingId] = useState('')
  const [revokingAll, setRevokingAll] = useState(false)
  const [showConfig, setShowConfig] = useState(false)
  const [saving, setSaving] = useState(false)
  const [copiedKey, setCopiedKey] = useState('')
  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')

  const loadSessions = useCallback(
    async (silent = false) => {
      if (!desktop) return
      if (!silent) setSessionsLoading(true)
      try {
        const list = await fetchDesktopWebSessions()
        setSessions(list)
      } catch (caught) {
        if (isDesktopCommandDenied(caught)) return
        if (!silent) {
          setError(describeDesktopError(caught, '读取已连接浏览器会话失败'))
        }
      } finally {
        if (!silent) setSessionsLoading(false)
      }
    },
    [desktop],
  )

  const load = () => {
    if (!desktop) return
    setLoading(true)
    setError('')
    void fetchDesktopWebAccessState()
      .then((res) => {
        if (res) {
          syncFromState(res)
          if (res.running) {
            void loadSessions(true)
          } else {
            setSessions([])
          }
        }
      })
      .catch((caught) => {
        // 授权探测失败（面板浏览器等受限上下文）：立即降级为纯 Web 说明卡，不再重试。
        if (isDesktopCommandDenied(caught)) {
          setBridge('restricted')
          setState(null)
          return
        }
        setError(describeDesktopError(caught, '读取 Web 访问状态失败'))
      })
      .finally(() => setLoading(false))
  }

  const syncFromState = (next: DesktopWebAccessState) => {
    setState(next)
    setPortInput(String(next.port))
    setAllowLan(next.allow_lan)
    setRequireToken(next.require_token)
    setAccessToken(next.access_token)
    setSessionTtlSecs(next.session_ttl_secs ?? 0)
  }

  useEffect(() => {
    load()
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [desktop])

  useEffect(() => {
    if (!desktop || !state?.running) return
    const timer = window.setInterval(() => {
      void loadSessions(true)
    }, 10_000)
    return () => window.clearInterval(timer)
  }, [desktop, state?.running, loadSessions])

  const handleRevokeSession = async (session: DesktopWebSession) => {
    setRevokingId(session.id)
    setError('')
    setNotice('')
    try {
      const next = await revokeDesktopWebSession(session.id)
      setSessions(next)
      setNotice(`已下线浏览器会话：${session.device_label}（${session.ip}）`)
    } catch (caught) {
      setError(describeDesktopError(caught, '下线浏览器会话失败'))
    } finally {
      setRevokingId('')
    }
  }

  const handleRevokeAll = async () => {
    setRevokingAll(true)
    setError('')
    setNotice('')
    try {
      const next = await revokeAllDesktopWebSessions()
      setSessions(next)
      setNotice('已将全部外部浏览器会话下线')
    } catch (caught) {
      setError(describeDesktopError(caught, '批量下线浏览器会话失败'))
    } finally {
      setRevokingAll(false)
    }
  }

  const copyText = async (key: string, value: string) => {
    try {
      await navigator.clipboard.writeText(value)
      setCopiedKey(key)
      window.setTimeout(() => setCopiedKey((prev) => (prev === key ? '' : prev)), 1600)
    } catch {
      setError('复制失败，请手动选中复制')
    }
  }

  const apply = async (opts: { enabled: boolean; regenerateToken?: boolean }) => {
    const parsedPort = Number(portInput.trim())
    if (!Number.isInteger(parsedPort) || parsedPort < 1 || parsedPort > 65535) {
      setError('端口必须是 1–65535 之间的整数')
      return
    }
    setSaving(true)
    setError('')
    setNotice('')
    try {
      const updated = await setDesktopWebAccess({
        enabled: opts.enabled,
        port: parsedPort,
        allow_lan: allowLan,
        require_token: requireToken,
        access_token: accessToken.trim(),
        session_ttl_secs: sessionTtlSecs,
        regenerate_token: opts.regenerateToken === true,
      })
      syncFromState(updated)
      if (updated.running) {
        void loadSessions(true)
      } else {
        setSessions([])
      }
      setNotice(
        updated.running
          ? `Web 访问已开启，当前监听 ${updated.bind_address}`
          : 'Web 访问已关闭，浏览器无法继续访问',
      )
    } catch (caught) {
      if (isDesktopCommandDenied(caught)) {
        setBridge('restricted')
        setState(null)
        setError('')
        return
      }
      setError(describeDesktopError(caught, '设置 Web 访问失败'))
    } finally {
      setSaving(false)
    }
  }

  if (!desktop) {
    return (
      <section className="space-y-3" aria-label="Web 访问控制">
        <div className="flex flex-col gap-1">
          <h2 className="text-sm font-medium text-foreground">Web 访问</h2>
          <p className="text-xs text-muted-foreground">
            由宿主机器的 Astmora 服务统一伺服，浏览器与原生桌面端共用同一套最新前端。
          </p>
        </div>
        <div className="flex items-start gap-3 rounded-lg border border-border bg-card px-4 py-3 text-xs text-muted-foreground">
          <span className="mt-0.5 inline-flex size-7 shrink-0 items-center justify-center rounded-md border border-border bg-background text-brand">
            <Globe size={14} strokeWidth={1.6} />
          </span>
          <div className="min-w-0 space-y-0.5">
            <p className="font-medium text-foreground">
              {bridge === 'restricted' ? '当前上下文无法控制 Web 访问' : '当前通过 Web 浏览器连接'}
            </p>
            <p className="leading-relaxed">
              {bridge === 'restricted' ? (
                <>
                  {ACL_DENIED_HINT}。启停、端口与访问口令仅限宿主机器原生桌面端或 CLI（
                  <span className="font-mono">astmora web</span>）控制。
                </>
              ) : (
                <>
                  启停、端口与访问口令仅限宿主机器原生桌面端或 CLI（
                  <span className="font-mono">astmora web</span>）控制，与桌面端共享同一套前端。
                </>
              )}
            </p>
          </div>
        </div>
      </section>
    )
  }

  const known = state !== null
  const running = known && state.running

  return (
    <section className="space-y-3" aria-label="Web 访问控制">
      <div className="flex flex-col gap-1">
        <h2 className="text-sm font-medium text-foreground">Web 访问</h2>
        <p className="text-xs text-muted-foreground">
          统一控制本机 Astmora 服务的 Web 工作台端口；浏览器与桌面端共用同一份最新前端，服务端更新后同步生效。
        </p>
      </div>

      <div className="divide-y divide-border overflow-hidden rounded-lg border border-border bg-card">
        <div className="flex flex-col gap-3 px-4 py-3 sm:flex-row sm:items-center sm:justify-between">
          <div className="min-w-0 space-y-0.5">
            <div className="flex items-center gap-2">
              <span
                className={`size-2 shrink-0 rounded-full ${
                  running ? 'bg-status-online' : 'bg-muted-foreground/45'
                }`}
              />
              <p className="text-sm font-normal text-foreground">
                {loading && !known
                  ? '正在读取 Web 访问状态…'
                  : !known
                    ? '暂时无法读取 Web 访问状态'
                    : running
                      ? 'Web 访问已开启'
                      : 'Web 访问已关闭'}
              </p>
            </div>
            <p className="text-xs text-muted-foreground">
              {loading && !known
                ? '正在向宿主桌面端确认当前监听配置，请稍候'
                : !known
                  ? '未取得宿主状态，暂不显示端口与开关；可稍后重试'
                  : running
                    ? `正在监听 ${state.bind_address} · 端口 ${portInput} · ${requireToken ? '口令保护' : '无口令'}`
                    : `端口 ${portInput} · ${allowLan ? '局域网 / 组网' : '仅本机'} · 浏览器暂不可访问`}
            </p>
          </div>
          <div className="flex shrink-0 items-center gap-2">
            {!known && !loading && (
              <button
                type="button"
                onClick={() => load()}
                className="inline-flex h-8 items-center gap-1 rounded-md border border-border bg-background px-2.5 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
              >
                <RefreshCw size={12} />
                <span>重试</span>
              </button>
            )}
            {known && (
              <>
            <button
              type="button"
              aria-expanded={showConfig}
              onClick={() => setShowConfig((v) => !v)}
              className="inline-flex h-8 items-center gap-1 rounded-md border border-border bg-background px-2.5 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
            >
              <span>端口、监听范围与访问口令</span>
              <ChevronDown
                size={12}
                className={`transition-transform ${showConfig ? 'rotate-180' : ''}`}
              />
            </button>
            <button
              type="button"
              disabled={saving}
              onClick={() => void apply({ enabled: !running })}
              className={`inline-flex h-8 shrink-0 items-center justify-center gap-1.5 rounded-md border px-3 text-xs font-medium transition-colors disabled:opacity-50 ${
                running
                  ? 'border-destructive/40 bg-destructive/10 text-destructive hover:bg-destructive/15'
                  : 'border-brand/50 bg-brand text-white hover:bg-brand/90'
              }`}
            >
              {saving ? (
                <RefreshCw size={12} className="animate-spin" />
              ) : (
                <Globe size={12} strokeWidth={1.7} />
              )}
              <span>{running ? '关闭 Web 访问' : '开启 Web 访问'}</span>
            </button>
              </>
            )}
          </div>
        </div>

        {running && state && state.urls.length > 0 && (
          <div className="space-y-1.5 px-4 py-3">
            <p className="text-xs font-medium text-muted-foreground">当前可访问地址</p>
            <div className="space-y-1.5">
              {state.urls.map((url) => {
                const copyValue =
                  state.require_token && state.access_token
                    ? `${url}/?token=${encodeURIComponent(state.access_token)}`
                    : url
                const key = `url:${url}`
                return (
                  <div
                    key={url}
                    className="flex items-center justify-between gap-2 rounded-md border border-border bg-background px-2.5 py-1.5"
                  >
                    <span className="min-w-0 flex-1 truncate font-mono text-xs text-foreground">
                      {url}
                    </span>
                    <button
                      type="button"
                      onClick={() => void copyText(key, copyValue)}
                      className="inline-flex h-6 shrink-0 items-center gap-1 rounded border border-border px-2 text-[11px] text-muted-foreground hover:bg-muted hover:text-foreground"
                    >
                      {copiedKey === key ? <Check size={11} /> : <Copy size={11} />}
                      <span>
                        {copiedKey === key
                          ? '已复制'
                          : state.require_token && state.access_token
                            ? '复制直达链接'
                            : '复制地址'}
                      </span>
                    </button>
                  </div>
                )
              })}
            </div>
          </div>
        )}

        {running && (
          <div className="space-y-2 px-4 py-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <p className="text-xs font-medium text-muted-foreground">
                  已连接浏览器会话（{sessions.filter((s) => !s.is_local_desktop).length}）
                </p>
              </div>
              <div className="flex items-center gap-1.5">
                <button
                  type="button"
                  disabled={sessionsLoading}
                  onClick={() => void loadSessions(false)}
                  className="inline-flex h-6 items-center gap-1 rounded border border-border bg-background px-2 text-[11px] text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-50"
                >
                  <RefreshCw size={11} className={sessionsLoading ? 'animate-spin' : ''} />
                  <span>刷新</span>
                </button>
                {sessions.some((s) => !s.is_local_desktop) && (
                  <button
                    type="button"
                    disabled={revokingAll}
                    onClick={() => void handleRevokeAll()}
                    className="inline-flex h-6 items-center gap-1 rounded border border-destructive/35 bg-destructive/10 px-2 text-[11px] font-medium text-destructive hover:bg-destructive/15 disabled:opacity-50"
                  >
                    <LogOut size={11} />
                    <span>{revokingAll ? '下线中…' : '全部下线'}</span>
                  </button>
                )}
              </div>
            </div>

            {sessions.length === 0 ? (
              <p className="rounded-md border border-dashed border-border bg-background/50 px-3 py-2 text-xs text-muted-foreground">
                暂无浏览器连接记录；其他设备通过上方地址打开工作台后会实时显示在这里，可随时单独下线。
              </p>
            ) : (
              <div className="space-y-1.5">
                {sessions.map((session) => {
                  const MobileIcon = isMobileLabel(session.device_label) ? Smartphone : Monitor
                  return (
                    <div
                      key={session.id}
                      className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border bg-background px-2.5 py-2"
                    >
                      <div className="flex min-w-0 flex-1 items-center gap-2.5">
                        <span className="relative inline-flex size-7 shrink-0 items-center justify-center rounded-md border border-border bg-card text-muted-foreground">
                          <MobileIcon size={13} strokeWidth={1.6} />
                          <span
                            className={`absolute -right-0.5 -bottom-0.5 size-2 rounded-full ring-2 ring-background ${
                              session.active ? 'bg-status-online' : 'bg-muted-foreground/45'
                            }`}
                          />
                        </span>
                        <div className="min-w-0 flex-1 space-y-0.5">
                          <div className="flex flex-wrap items-center gap-1.5">
                            <span className="truncate text-xs font-medium text-foreground">
                              {session.device_label}
                            </span>
                            {session.is_local_desktop && (
                              <span className="rounded bg-brand/12 px-1.5 py-0.5 text-[10px] font-medium text-brand">
                                当前桌面端
                              </span>
                            )}
                            <span className="rounded border border-border bg-muted/60 px-1.5 py-0.5 text-[10px] text-muted-foreground">
                              {session.auth_mode === 'token' ? '口令' : '免密'}
                            </span>
                          </div>
                          <p className="truncate text-[11px] text-muted-foreground">
                            <span className="font-mono">{session.ip}</span>
                            <span> · 最近活跃 {formatRelativeTime(session.last_seen_at)}</span>
                            <span> · {formatExpiryRemaining(session.expires_at)}</span>
                          </p>
                        </div>
                      </div>
                      {!session.is_local_desktop && (
                        <button
                          type="button"
                          disabled={revokingId === session.id || revokingAll}
                          onClick={() => void handleRevokeSession(session)}
                          className="inline-flex h-6 shrink-0 items-center gap-1 rounded border border-destructive/35 bg-destructive/10 px-2 text-[11px] font-medium text-destructive hover:bg-destructive/15 disabled:opacity-50"
                        >
                          <LogOut size={11} />
                          <span>{revokingId === session.id ? '下线中…' : '下线'}</span>
                        </button>
                      )}
                    </div>
                  )
                })}
              </div>
            )}
          </div>
        )}

        {showConfig && (
          <div className="space-y-3 bg-background/40 px-4 py-3">
            <div className="grid gap-3 sm:grid-cols-2">
              <label className="space-y-1 text-xs">
                <span className="text-muted-foreground">Web 监听端口</span>
                <input
                  type="number"
                  min={1}
                  max={65535}
                  value={portInput}
                  onChange={(e) => setPortInput(e.target.value)}
                  placeholder="3000"
                  className="h-8 w-full rounded-md border border-border bg-background px-2.5 text-xs tabular-nums text-foreground outline-none focus:border-brand"
                />
              </label>

              <div className="space-y-1 text-xs">
                <span className="text-muted-foreground">监听范围</span>
                <div className="inline-grid h-8 w-full grid-cols-2 gap-0.5 rounded-md border border-border bg-background p-0.5">
                  <button
                    type="button"
                    disabled={saving}
                    onClick={() => setAllowLan(false)}
                    className={`inline-flex items-center justify-center gap-1 rounded px-2 text-xs transition-colors ${
                      !allowLan
                        ? 'bg-muted font-medium text-foreground'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    <Laptop size={11} strokeWidth={1.6} />
                    <span>仅本机</span>
                  </button>
                  <button
                    type="button"
                    disabled={saving}
                    onClick={() => setAllowLan(true)}
                    className={`inline-flex items-center justify-center gap-1 rounded px-2 text-xs transition-colors ${
                      allowLan
                        ? 'bg-muted font-medium text-foreground'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    <Globe size={11} strokeWidth={1.6} />
                    <span>局域网 / 组网</span>
                  </button>
                </div>
              </div>

              <div className="space-y-2 sm:col-span-2">
                <label className="inline-flex cursor-pointer items-center gap-2 text-xs text-foreground">
                  <input
                    type="checkbox"
                    checked={requireToken}
                    onChange={(e) => setRequireToken(e.target.checked)}
                  />
                  <Lock size={12} strokeWidth={1.6} className="text-muted-foreground" />
                  <span>启用访问口令保护（浏览器需输入口令后才能进入）</span>
                </label>

                {requireToken && (
                  <div className="space-y-2">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <input
                        type="text"
                        value={accessToken}
                        onChange={(e) => setAccessToken(e.target.value)}
                        placeholder="可自定义口令，留空则开启时自动生成 16 位口令"
                        className="h-8 min-w-0 flex-1 rounded-md border border-border bg-background px-2.5 font-mono text-xs text-foreground outline-none focus:border-brand"
                      />
                      {accessToken && (
                        <button
                          type="button"
                          onClick={() => void copyText('token', accessToken)}
                          className="inline-flex h-8 shrink-0 items-center gap-1 rounded-md border border-border bg-background px-2.5 text-xs text-foreground hover:bg-muted"
                        >
                          {copiedKey === 'token' ? <Check size={12} /> : <Copy size={12} />}
                          <span>{copiedKey === 'token' ? '已复制' : '复制口令'}</span>
                        </button>
                      )}
                      <button
                        type="button"
                        disabled={saving}
                        onClick={() => void apply({ enabled: running, regenerateToken: true })}
                        className="inline-flex h-8 shrink-0 items-center gap-1 rounded-md border border-border bg-background px-2.5 text-xs text-foreground hover:bg-muted disabled:opacity-50"
                      >
                        <KeyRound size={12} />
                        <span>重置口令</span>
                      </button>
                    </div>
                    <label className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
                      <span className="inline-flex items-center gap-1">
                        <Clock size={12} strokeWidth={1.6} />
                        <span>口令会话有效期</span>
                      </span>
                      <select
                        value={sessionTtlSecs}
                        onChange={(e) => setSessionTtlSecs(Number(e.target.value) || 0)}
                        className="h-7 rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none focus:border-brand"
                      >
                        {SESSION_TTL_OPTIONS.map((opt) => (
                          <option key={opt.value} value={opt.value}>
                            {opt.label}
                          </option>
                        ))}
                      </select>
                    </label>
                  </div>
                )}
              </div>
            </div>

            <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
              <span className="inline-flex items-center gap-1.5 text-[11px] text-muted-foreground">
                <Shield size={12} strokeWidth={1.6} />
                <span>由本机 Astmora 服务统一管理，修改或重置口令将自动下线旧口令会话</span>
              </span>
              <button
                type="button"
                disabled={saving}
                onClick={() => void apply({ enabled: running })}
                className="inline-flex h-7 items-center gap-1.5 rounded-md border border-border bg-card px-3 text-xs font-medium text-foreground hover:bg-muted disabled:opacity-50"
              >
                <RefreshCw size={12} className={saving ? 'animate-spin' : ''} />
                <span>应用参数</span>
              </button>
            </div>
          </div>
        )}

        {(notice || error || state?.last_error) && (
          <div className="px-4 py-2 text-xs">
            {notice && <p className="text-brand">{notice}</p>}
            {error && <p className="text-destructive">{error}</p>}
            {!error && state?.last_error && (
              <p className="text-destructive">
                {`Web 访问异常：${sanitizeErrorText(state.last_error)}`}
              </p>
            )}
          </div>
        )}
      </div>
    </section>
  )
}
