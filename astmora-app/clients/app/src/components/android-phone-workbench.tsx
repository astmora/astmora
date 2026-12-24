import {
  ArrowUpRight,
  Bell,
  Check,
  Clipboard,
  Copy,
  ExternalLink,
  Grid2x2,
  Keyboard,
  Moon,
  Power,
  RefreshCw,
  RotateCcw,
  RotateCw,
  Search,
  Send,
  Settings,
  SlidersHorizontal,
  Smartphone,
  Sun,
  Volume1,
  Volume2,
  X,
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState, type MouseEvent } from 'react'

import type { VirtualScreenFitMode, VirtualScreenStatus } from '@/components/virtual-screen-stage'
import { invokeControlDeviceAction } from '@/components/workbench-virtual-screen-pane'
import {
  normalizeVirtualSession,
  type AndroidVirtualSession,
  type ControlScreenAsset,
} from '@/lib/virtual-screen-store'
import { openNativeRemoteControlWindow, writeDesktopClipboardText } from '@/server-base'

export type PhoneWorkbenchTab = 'apps' | 'input' | 'settings'

type AndroidAppEntry = {
  pkg: string
  label: string
  system: boolean
}

const APP_BADGE_GRADIENTS = [
  'from-sky-500/85 to-blue-600/85 text-white',
  'from-emerald-500/85 to-teal-600/85 text-white',
  'from-violet-500/85 to-indigo-600/85 text-white',
  'from-amber-500/85 to-orange-600/85 text-white',
  'from-rose-500/85 to-pink-600/85 text-white',
  'from-cyan-500/85 to-sky-600/85 text-white',
]

function badgeGradientFor(pkg: string): string {
  let hash = 0
  for (let i = 0; i < pkg.length; i++) {
    hash = (hash * 31 + pkg.charCodeAt(i)) | 0
  }
  return APP_BADGE_GRADIENTS[Math.abs(hash) % APP_BADGE_GRADIENTS.length]
}

function appInitial(label: string, pkg: string): string {
  const clean = (label || pkg || '?').trim()
  const ch = Array.from(clean)[0]
  return ch ? ch.toUpperCase() : '?'
}

export function AndroidPhoneWorkbench({
  open,
  activeTab,
  onTabChange,
  onClose,
  asset,
  activeDisplayId,
  onSelectDisplayId,
  status,
  screenOff,
  onToggleScreenOff,
  onSendPhoneControl,
  onSendImeCommit,
  liveFps,
  onSetLiveFps,
  liveBitrateMbps,
  onSetLiveBitrate,
  fitMode,
  onSelectFitMode,
  activeBackend,
  streamSource = '',
  projectionRequesting = false,
  onRequestProjection,
  onStopProjection,
  onRefreshIdr,
  onResetInputs,
  onReconnect,
  onNotice,
  floating = false,
  floatingHeightPx,
  onHeaderMouseDown,
}: {
  open: boolean
  activeTab: PhoneWorkbenchTab
  onTabChange: (tab: PhoneWorkbenchTab) => void
  onClose: () => void
  asset: ControlScreenAsset
  activeDisplayId: number
  onSelectDisplayId: (displayId: number) => void
  status: VirtualScreenStatus
  screenOff: boolean
  onToggleScreenOff: () => void
  onSendPhoneControl: (action: string) => void
  onSendImeCommit: (text: string) => void
  liveFps: number
  onSetLiveFps: (fps: number) => void
  liveBitrateMbps: number
  onSetLiveBitrate: (mbps: number) => void
  fitMode: VirtualScreenFitMode
  onSelectFitMode: (mode: VirtualScreenFitMode) => void
  activeBackend: 'webcodecs' | 'mse' | 'jpeg' | 'none'
  streamSource?: string
  projectionRequesting?: boolean
  onRequestProjection?: () => void
  onStopProjection?: () => void
  onRefreshIdr: () => void
  onResetInputs: () => void
  onReconnect: () => void
  onNotice: (msg: string) => void
  floating?: boolean
  floatingHeightPx?: number
  onHeaderMouseDown?: (event: MouseEvent<HTMLDivElement>) => void
}) {
  const [apps, setApps] = useState<AndroidAppEntry[]>([])
  const [sessions, setSessions] = useState<AndroidVirtualSession[]>([])
  const [appsLoading, setAppsLoading] = useState(false)
  const [appsError, setAppsError] = useState<string | null>(null)
  const [appsLoadedOnce, setAppsLoadedOnce] = useState(false)
  const [launchingKey, setLaunchingKey] = useState<string | null>(null)
  const [query, setQuery] = useState('')
  const [showSystem, setShowSystem] = useState(false)
  const [openInNewWindow, setOpenInNewWindow] = useState(true)

  const [quickText, setQuickText] = useState('')
  const [clipDraft, setClipDraft] = useState('')
  const [remoteClip, setRemoteClip] = useState('')
  const [clipCopied, setClipCopied] = useState(false)
  const searchInputRef = useRef<HTMLInputElement | null>(null)

  const invokeAndroid = useCallback(
    async (action: string, params: Record<string, unknown> = {}) => {
      return invokeControlDeviceAction(asset.id, action, params)
    },
    [asset.id],
  )

  const loadAppsAndSessions = useCallback(async () => {
    setAppsLoading(true)
    setAppsError(null)
    try {
      const [appsRes, sessRes] = await Promise.allSettled([
        invokeAndroid('android.apps'),
        invokeAndroid('virtual.list'),
      ])
      if (appsRes.status === 'fulfilled') {
        const rawList = Array.isArray(appsRes.value.apps) ? appsRes.value.apps : []
        const normalized: AndroidAppEntry[] = rawList
          .map((item) => {
            if (!item || typeof item !== 'object') return null
            const obj = item as Record<string, unknown>
            const pkg = String(obj.pkg ?? obj.packageName ?? obj.package ?? '').trim()
            if (!pkg) return null
            const label = String(obj.label ?? obj.appName ?? obj.name ?? pkg).trim() || pkg
            return { pkg, label, system: Boolean(obj.system) }
          })
          .filter((x): x is AndroidAppEntry => x !== null)
        setApps(normalized)
      } else {
        setAppsError(
          appsRes.reason instanceof Error ? appsRes.reason.message : String(appsRes.reason),
        )
      }
      if (sessRes.status === 'fulfilled') {
        const rawSessions = Array.isArray(sessRes.value.sessions)
          ? sessRes.value.sessions
          : Array.isArray(sessRes.value.virtualDisplays)
            ? sessRes.value.virtualDisplays
            : []
        setSessions(
          rawSessions
            .map(normalizeVirtualSession)
            .filter((s): s is AndroidVirtualSession => s !== null),
        )
      }
      setAppsLoadedOnce(true)
    } finally {
      setAppsLoading(false)
    }
  }, [invokeAndroid])

  useEffect(() => {
    if (open && activeTab === 'apps' && !appsLoadedOnce && !appsLoading) {
      void loadAppsAndSessions()
    }
  }, [activeTab, appsLoadedOnce, appsLoading, loadAppsAndSessions, open])

  const openSessionTarget = useCallback(
    async (displayId: number, label: string) => {
      if (openInNewWindow) {
        const opened = await openNativeRemoteControlWindow({
          assetId: asset.id,
          title: `${label} · ${asset.name}`,
          isPhone: true,
          platform: asset.host_platform ?? 'android',
          source: asset.source,
          displayId,
        })
        if (opened) return
      }
      onSelectDisplayId(displayId)
    },
    [asset.host_platform, asset.id, asset.name, asset.source, onSelectDisplayId, openInNewWindow],
  )

  const launchApp = useCallback(
    async (opts: { pkg?: string; label?: string; detachTop?: boolean }) => {
      const key = opts.detachTop ? '__detach_top__' : opts.pkg || ''
      if (!key || launchingKey) return
      setLaunchingKey(key)
      setAppsError(null)
      try {
        const res = await invokeAndroid(
          'virtual.open',
          opts.detachTop ? { app: 'current' } : { app: opts.pkg, pkg: opts.pkg },
        )
        const did = Number(res.displayId ?? res.display_id ?? 0)
        if (!Number.isFinite(did) || did <= 0) {
          throw new Error('手机未能分配有效应用隔离屏')
        }
        const label = String(res.label || opts.label || res.pkg || '应用')
        onNotice(`已小窗打开「${label}」(隔离屏 #${did})`)
        await openSessionTarget(did, label)
        void loadAppsAndSessions()
      } catch (e) {
        const msg = e instanceof Error ? e.message : '启动应用小窗失败'
        setAppsError(msg)
        onNotice(msg)
      } finally {
        setLaunchingKey(null)
      }
    },
    [invokeAndroid, launchingKey, loadAppsAndSessions, onNotice, openSessionTarget],
  )

  const handleSessionAction = useCallback(
    async (sess: AndroidVirtualSession, action: 'show' | 'close') => {
      const key = `sess:${sess.displayId}:${action}`
      setLaunchingKey(key)
      try {
        if (action === 'show') {
          await invokeAndroid('virtual.show', { displayId: sess.displayId, pkg: sess.pkg })
          onNotice(`已将「${sess.label}」切回手机主屏`)
          if (activeDisplayId === sess.displayId) {
            onSelectDisplayId(0)
          }
        } else {
          await invokeAndroid('virtual.close', { displayId: sess.displayId, pkg: sess.pkg })
          onNotice(`已关闭「${sess.label}」虚拟小窗`)
          if (activeDisplayId === sess.displayId) {
            onSelectDisplayId(0)
          }
        }
        await loadAppsAndSessions()
      } catch (e) {
        onNotice(e instanceof Error ? e.message : '操作虚拟小窗失败')
      } finally {
        setLaunchingKey(null)
      }
    },
    [activeDisplayId, invokeAndroid, loadAppsAndSessions, onNotice, onSelectDisplayId],
  )

  const handlePushClip = useCallback(
    async (pasteAfter: boolean) => {
      if (!clipDraft) return
      try {
        await invokeAndroid('clipboard.set', { text: clipDraft, paste: pasteAfter })
        onNotice(pasteAfter ? '已写入手机剪贴板并粘贴' : '已同步到手机剪贴板')
        if (pasteAfter) setClipDraft('')
      } catch (err) {
        if (pasteAfter) {
          onSendImeCommit(clipDraft)
          setClipDraft('')
          onNotice('已直接输入到手机当前焦点')
        } else {
          onNotice(err instanceof Error ? err.message : '同步剪贴板失败')
        }
      }
    },
    [clipDraft, invokeAndroid, onNotice, onSendImeCommit],
  )

  const handlePullClip = useCallback(async () => {
    try {
      const res = await invokeAndroid('clipboard.get')
      const text = typeof res.text === 'string' ? res.text : ''
      setRemoteClip(text)
      if (!text) {
        onNotice('手机剪贴板为空')
        return
      }
      await writeDesktopClipboardText(text)
      setClipCopied(true)
      onNotice('已同步手机剪贴板到本机')
      window.setTimeout(() => setClipCopied(false), 1800)
    } catch (err) {
      onNotice(err instanceof Error ? err.message : '读取手机剪贴板失败')
    }
  }, [invokeAndroid, onNotice])

  const filteredApps = useMemo(() => {
    const q = query.trim().toLowerCase()
    return apps.filter((a) => {
      if (!showSystem && a.system) return false
      if (!q) return true
      return a.label.toLowerCase().includes(q) || a.pkg.toLowerCase().includes(q)
    })
  }, [apps, query, showSystem])

  const userAppCount = useMemo(() => apps.filter((a) => !a.system).length, [apps])

  const submitQuickText = useCallback(() => {
    const text = quickText
    if (!text) return
    onSendImeCommit(text)
    setQuickText('')
    onNotice('文本已发送到手机当前输入框')
  }, [onNotice, onSendImeCommit, quickText])

  if (!open) return null

  return (
    <>
      {!floating && (
        <div
          className="fixed inset-0 z-30 bg-black/45 backdrop-blur-[2px] md:hidden"
          onClick={onClose}
        />
      )}

      <aside
        data-tauri-drag-region="false"
        onPointerDown={(e) => e.stopPropagation()}
        style={
          floating && floatingHeightPx && floatingHeightPx > 180
            ? { height: `${floatingHeightPx}px` }
            : undefined
        }
        className={
          floating
            ? 'relative z-20 flex w-[min(332px,55vw)] shrink-0 flex-col overflow-hidden rounded-2xl border border-white/15 bg-[#0b101b]/95 text-slate-100 backdrop-blur-xl'
            : 'fixed inset-y-11 left-0 z-40 flex w-[min(332px,92vw)] flex-col border-r border-white/10 bg-[#0b101b]/95 text-slate-100 shadow-2xl backdrop-blur-xl md:static md:inset-auto md:z-20 md:w-[332px] md:shrink-0 md:shadow-none'
        }
      >
        {/* Tab Header */}
        <div
          data-tauri-drag-region={floating ? 'deep' : undefined}
          onMouseDown={onHeaderMouseDown}
          className={`flex items-center justify-between gap-2 border-b border-white/10 px-3 py-2.5 ${
            floating ? 'cursor-grab active:cursor-grabbing' : ''
          }`}
        >
          <div className="grid flex-1 grid-cols-3 gap-1 rounded-xl border border-white/10 bg-white/[0.04] p-0.5">
            {(
              [
                { id: 'apps', label: '应用', icon: Grid2x2 },
                { id: 'input', label: '输入', icon: Keyboard },
                { id: 'settings', label: '设置', icon: Settings },
              ] as const
            ).map(({ id, label, icon: Icon }) => {
              const active = activeTab === id
              return (
                <button
                  key={id}
                  type="button"
                  onClick={() => onTabChange(id)}
                  className={`inline-flex h-7 items-center justify-center gap-1.5 rounded-lg text-[11px] font-medium transition-all ${
                    active
                      ? 'bg-sky-500/20 text-sky-200 shadow-sm ring-1 ring-sky-400/40'
                      : 'text-slate-400 hover:bg-white/5 hover:text-slate-200'
                  }`}
                >
                  <Icon className="h-3.5 w-3.5" />
                  <span>{label}</span>
                </button>
              )
            })}
          </div>
          <button
            type="button"
            onClick={onClose}
            className="inline-flex h-7 w-7 shrink-0 items-center justify-center rounded-lg border border-white/10 bg-white/[0.04] text-slate-400 hover:bg-white/10 hover:text-white"
            title="收起侧边工作台"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>

        {/* TAB 1: APPS & PARALLEL VIRTUAL DISPLAYS */}
        {activeTab === 'apps' && (
          <div className="flex min-h-0 flex-1 flex-col">
            <div className="space-y-2.5 border-b border-white/10 p-3">
              <div className="flex items-center gap-1.5">
                <button
                  type="button"
                  disabled={launchingKey !== null}
                  onClick={() => void launchApp({ detachTop: true })}
                  className="inline-flex h-8 flex-1 items-center justify-center gap-1.5 rounded-xl bg-sky-500/20 px-2.5 text-[11px] font-medium text-sky-200 ring-1 ring-sky-400/35 transition hover:bg-sky-500/30 disabled:opacity-50"
                >
                  <ArrowUpRight className="h-3.5 w-3.5" />
                  <span>{launchingKey === '__detach_top__' ? '抽取中…' : '前台应用独立成窗'}</span>
                </button>
                <button
                  type="button"
                  disabled={appsLoading}
                  onClick={() => void loadAppsAndSessions()}
                  className="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-xl border border-white/10 bg-white/5 text-slate-300 transition hover:bg-white/10 hover:text-white disabled:opacity-50"
                  title="刷新手机应用与虚拟小窗"
                >
                  <RefreshCw className={`h-3.5 w-3.5 ${appsLoading ? 'animate-spin' : ''}`} />
                </button>
              </div>

              <div className="flex items-center gap-1.5">
                <div className="relative flex-1">
                  <Search className="pointer-events-none absolute top-1/2 left-2.5 h-3.5 w-3.5 -translate-y-1/2 text-slate-500" />
                  <input
                    ref={searchInputRef}
                    value={query}
                    onChange={(e) => setQuery(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === 'Enter' && filteredApps.length > 0) {
                        e.preventDefault()
                        const first = filteredApps[0]
                        void launchApp({ pkg: first.pkg, label: first.label })
                      } else if (e.key === 'Escape' && query) {
                        e.preventDefault()
                        setQuery('')
                      }
                    }}
                    placeholder="搜索应用名称或包名…"
                    className="h-8 w-full rounded-xl border border-white/10 bg-black/35 pr-7 pl-8 text-xs text-white placeholder:text-slate-500 focus:border-sky-400/60 focus:outline-none"
                  />
                  {query && (
                    <button
                      type="button"
                      onClick={() => setQuery('')}
                      className="absolute top-1/2 right-2 -translate-y-1/2 text-slate-400 hover:text-white"
                    >
                      <X className="h-3 w-3" />
                    </button>
                  )}
                </div>
                <button
                  type="button"
                  onClick={() => setShowSystem((v) => !v)}
                  className={`h-8 shrink-0 rounded-xl border px-2.5 text-[11px] font-medium transition ${
                    showSystem
                      ? 'border-sky-400/40 bg-sky-500/15 text-sky-200'
                      : 'border-white/10 bg-white/5 text-slate-300 hover:bg-white/10'
                  }`}
                >
                  {showSystem ? `全部 ${apps.length}` : `第三方 ${userAppCount}`}
                </button>
              </div>

              <div className="flex items-center justify-between gap-2 text-[10px] text-slate-400">
                <div className="inline-flex items-center gap-1 rounded-lg border border-white/10 bg-black/25 p-0.5">
                  <button
                    type="button"
                    onClick={() => setOpenInNewWindow(true)}
                    className={`rounded-md px-2 py-0.5 font-medium transition ${
                      openInNewWindow ? 'bg-white/15 text-white' : 'text-slate-400 hover:text-slate-200'
                    }`}
                  >
                    独立窗口
                  </button>
                  <button
                    type="button"
                    onClick={() => setOpenInNewWindow(false)}
                    className={`rounded-md px-2 py-0.5 font-medium transition ${
                      !openInNewWindow ? 'bg-white/15 text-white' : 'text-slate-400 hover:text-slate-200'
                    }`}
                  >
                    当前窗切换
                  </button>
                </div>
                <button
                  type="button"
                  disabled={launchingKey !== null}
                  onClick={() => void launchApp({ pkg: 'com.android.settings', label: '手机设置' })}
                  className="inline-flex items-center gap-1 rounded-md border border-white/10 bg-white/5 px-2 py-0.5 text-[10px] text-slate-300 hover:bg-white/10 hover:text-white"
                >
                  <Settings className="h-3 w-3" />
                  手机设置
                </button>
              </div>
            </div>

            <div className="min-h-0 flex-1 space-y-3 overflow-y-auto p-3">
              {appsError && (
                <div className="rounded-xl border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-[11px] leading-relaxed text-amber-200">
                  {appsError}
                </div>
              )}

              {activeDisplayId > 0 && (
                <button
                  type="button"
                  onClick={() => onSelectDisplayId(0)}
                  className="flex w-full items-center justify-center gap-1.5 rounded-xl border border-sky-400/35 bg-sky-500/15 py-1.5 text-[11px] font-medium text-sky-200 hover:bg-sky-500/25"
                >
                  <Smartphone className="h-3.5 w-3.5" />
                  返回手机主屏 (60fps H.264)
                </button>
              )}

              {sessions.length > 0 && (
                <div className="space-y-1.5">
                  <div className="text-[10px] font-medium tracking-wider text-emerald-300/90 uppercase">
                    运行中的平行小窗 ({sessions.length})
                  </div>
                  <div className="space-y-1.5">
                    {sessions.map((s) => (
                      <div
                        key={`${s.displayId}-${s.pkg}`}
                        className={`flex items-center justify-between gap-2 rounded-xl border px-2.5 py-2 ${
                          activeDisplayId === s.displayId
                            ? 'border-sky-400/50 bg-sky-500/15'
                            : 'border-emerald-400/25 bg-emerald-500/[0.08]'
                        }`}
                      >
                        <button
                          type="button"
                          onClick={() => void openSessionTarget(s.displayId, s.label)}
                          className="flex min-w-0 flex-1 items-center gap-2 text-left"
                        >
                          <span className="h-2 w-2 shrink-0 rounded-full bg-emerald-400 shadow-[0_0_8px_rgba(52,211,153,0.8)]" />
                          <div className="min-w-0">
                            <div className="truncate text-xs font-medium text-white">{s.label}</div>
                            <div className="truncate font-mono text-[10px] text-emerald-300/80">
                              Display #{s.displayId}
                            </div>
                          </div>
                        </button>
                        <div className="flex shrink-0 items-center gap-1">
                          <button
                            type="button"
                            onClick={() => void openSessionTarget(s.displayId, s.label)}
                            className="inline-flex h-6 w-6 items-center justify-center rounded-lg bg-white/10 text-slate-200 hover:bg-sky-500/30 hover:text-white"
                            title="打开小窗"
                          >
                            <ExternalLink className="h-3 w-3" />
                          </button>
                          <button
                            type="button"
                            disabled={launchingKey !== null}
                            onClick={() => void handleSessionAction(s, 'show')}
                            className="inline-flex h-6 items-center rounded-lg bg-white/10 px-1.5 text-[10px] text-slate-200 hover:bg-white/20"
                            title="切回手机主屏"
                          >
                            主屏
                          </button>
                          <button
                            type="button"
                            disabled={launchingKey !== null}
                            onClick={() => void handleSessionAction(s, 'close')}
                            className="inline-flex h-6 w-6 items-center justify-center rounded-lg bg-red-500/15 text-red-300 hover:bg-red-500/30"
                            title="关闭虚拟小窗"
                          >
                            <X className="h-3 w-3" />
                          </button>
                        </div>
                      </div>
                    ))}
                  </div>
                </div>
              )}

              {appsLoading && apps.length === 0 ? (
                <div className="flex flex-col items-center justify-center gap-2 py-12 text-xs text-slate-400">
                  <RefreshCw className="h-4 w-4 animate-spin text-sky-400" />
                  <span>正在读取手机应用列表…</span>
                </div>
              ) : filteredApps.length === 0 ? (
                <div className="flex flex-col items-center justify-center gap-1.5 py-12 text-center text-xs text-slate-400">
                  <Smartphone className="h-5 w-5 text-slate-500" />
                  <span>{query ? '没有匹配的应用' : '暂无可启动的应用列表'}</span>
                </div>
              ) : (
                <div className="grid grid-cols-2 gap-1.5">
                  {filteredApps.map((app) => {
                    const isLaunching = launchingKey === app.pkg
                    return (
                      <button
                        key={app.pkg}
                        type="button"
                        disabled={launchingKey !== null}
                        onClick={() => void launchApp({ pkg: app.pkg, label: app.label })}
                        className={`group flex items-center gap-2 rounded-xl border px-2 py-2 text-left transition-all ${
                          isLaunching
                            ? 'border-sky-400/60 bg-sky-500/20'
                            : 'border-white/[0.07] bg-white/[0.03] hover:border-sky-400/40 hover:bg-white/[0.08]'
                        } disabled:opacity-60`}
                        title={`点击小窗启动 ${app.label} (${app.pkg})`}
                      >
                        <span
                          className={`flex h-7 w-7 shrink-0 items-center justify-center rounded-lg bg-gradient-to-br text-xs font-semibold shadow-sm ${badgeGradientFor(app.pkg)}`}
                        >
                          {isLaunching ? (
                            <RefreshCw className="h-3.5 w-3.5 animate-spin" />
                          ) : (
                            appInitial(app.label, app.pkg)
                          )}
                        </span>
                        <div className="min-w-0 flex-1">
                          <div className="truncate text-[11.5px] font-medium text-slate-100 group-hover:text-white">
                            {app.label}
                          </div>
                          {(isLaunching || query.trim().length > 0) && (
                            <div className="truncate font-mono text-[9.5px] text-slate-400">
                              {isLaunching ? '正在启动小窗…' : app.pkg}
                            </div>
                          )}
                        </div>
                      </button>
                    )
                  })}
                </div>
              )}
            </div>
          </div>
        )}

        {/* TAB 2: INPUT & HARDWARE CONTROLS & CLIPBOARD */}
        {activeTab === 'input' && (
          <div className="min-h-0 flex-1 space-y-4 overflow-y-auto p-3.5">
            <section className="space-y-2 rounded-2xl border border-white/10 bg-white/[0.03] p-3">
              <div className="flex items-center justify-between">
                <span className="inline-flex items-center gap-1.5 text-xs font-semibold text-white">
                  <Keyboard className="h-3.5 w-3.5 text-sky-400" />
                  中文 / 长文本直输
                </span>
                <span className="font-mono text-[10px] text-slate-500">Enter 发送</span>
              </div>
              <textarea
                rows={3}
                value={quickText}
                onChange={(e) => setQuickText(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
                    e.preventDefault()
                    submitQuickText()
                  }
                }}
                placeholder="输入中文或文本，回车直接上屏到手机当前焦点输入框…"
                className="w-full resize-none rounded-xl border border-white/10 bg-black/40 p-2.5 text-xs text-white placeholder:text-slate-500 focus:border-sky-400/60 focus:outline-none"
              />
              <div className="flex items-center justify-end gap-1.5">
                {quickText && (
                  <button
                    type="button"
                    onClick={() => setQuickText('')}
                    className="h-7 rounded-lg px-2 text-[11px] text-slate-400 hover:bg-white/10 hover:text-white"
                  >
                    清空
                  </button>
                )}
                <button
                  type="button"
                  disabled={!quickText || status !== 'live'}
                  onClick={submitQuickText}
                  className="inline-flex h-7 items-center gap-1 rounded-lg bg-sky-600 px-3 text-[11px] font-medium text-white hover:bg-sky-500 disabled:opacity-40"
                >
                  <Send className="h-3 w-3" />
                  发送到手机
                </button>
              </div>
            </section>

            <section className="space-y-2 rounded-2xl border border-white/10 bg-white/[0.03] p-3">
              <div className="text-xs font-semibold text-white">硬件与系统快捷操作</div>
              <div className="grid grid-cols-2 gap-1.5">
                <button
                  type="button"
                  onClick={onToggleScreenOff}
                  className={`flex items-center gap-2 rounded-xl border px-2.5 py-2 text-left text-[11px] font-medium transition ${
                    screenOff
                      ? 'border-amber-400/50 bg-amber-500/20 text-amber-200'
                      : 'border-white/10 bg-white/[0.04] text-slate-200 hover:bg-white/10'
                  }`}
                >
                  {screenOff ? <Sun className="h-3.5 w-3.5" /> : <Moon className="h-3.5 w-3.5" />}
                  <span>{screenOff ? '点亮手机屏' : '息屏控机'}</span>
                </button>
                <button
                  type="button"
                  onClick={() => onSendPhoneControl('rotate')}
                  className="flex items-center gap-2 rounded-xl border border-white/10 bg-white/[0.04] px-2.5 py-2 text-left text-[11px] font-medium text-slate-200 hover:bg-white/10"
                >
                  <RotateCw className="h-3.5 w-3.5 text-sky-400" />
                  <span>旋转屏幕</span>
                </button>
                <button
                  type="button"
                  onClick={() => onSendPhoneControl('notifications')}
                  className="flex items-center gap-2 rounded-xl border border-white/10 bg-white/[0.04] px-2.5 py-2 text-left text-[11px] font-medium text-slate-200 hover:bg-white/10"
                >
                  <Bell className="h-3.5 w-3.5 text-emerald-400" />
                  <span>下拉通知栏</span>
                </button>
                <button
                  type="button"
                  onClick={() => onSendPhoneControl('quick_settings')}
                  className="flex items-center gap-2 rounded-xl border border-white/10 bg-white/[0.04] px-2.5 py-2 text-left text-[11px] font-medium text-slate-200 hover:bg-white/10"
                >
                  <SlidersHorizontal className="h-3.5 w-3.5 text-violet-400" />
                  <span>控制中心</span>
                </button>
                <button
                  type="button"
                  onClick={() => onSendPhoneControl('volume_up')}
                  className="flex items-center gap-2 rounded-xl border border-white/10 bg-white/[0.04] px-2.5 py-2 text-left text-[11px] font-medium text-slate-200 hover:bg-white/10"
                >
                  <Volume2 className="h-3.5 w-3.5 text-slate-300" />
                  <span>音量 +</span>
                </button>
                <button
                  type="button"
                  onClick={() => onSendPhoneControl('volume_down')}
                  className="flex items-center gap-2 rounded-xl border border-white/10 bg-white/[0.04] px-2.5 py-2 text-left text-[11px] font-medium text-slate-200 hover:bg-white/10"
                >
                  <Volume1 className="h-3.5 w-3.5 text-slate-300" />
                  <span>音量 −</span>
                </button>
                <button
                  type="button"
                  onClick={() => onSendPhoneControl('power')}
                  className="col-span-2 flex items-center justify-center gap-2 rounded-xl border border-white/10 bg-white/[0.04] px-2.5 py-2 text-[11px] font-medium text-slate-200 hover:bg-white/10"
                >
                  <Power className="h-3.5 w-3.5 text-rose-400" />
                  <span>电源键（锁屏 / 唤醒）</span>
                </button>
              </div>
            </section>

            <section className="space-y-2 rounded-2xl border border-white/10 bg-white/[0.03] p-3">
              <div className="flex items-center justify-between">
                <span className="inline-flex items-center gap-1.5 text-xs font-semibold text-white">
                  <Clipboard className="h-3.5 w-3.5 text-emerald-400" />
                  双向剪贴板
                </span>
                <button
                  type="button"
                  onClick={() => void handlePullClip()}
                  className="inline-flex items-center gap-1 text-[10px] text-emerald-400 hover:underline"
                >
                  {clipCopied ? <Check className="h-3 w-3" /> : <Copy className="h-3 w-3" />}
                  {clipCopied ? '已拉取' : '读取手机剪贴板'}
                </button>
              </div>
              <textarea
                rows={2}
                value={clipDraft}
                onChange={(e) => setClipDraft(e.target.value)}
                placeholder="粘贴内容写入手机剪贴板…"
                className="w-full resize-none rounded-xl border border-white/10 bg-black/40 p-2 text-xs text-white placeholder:text-slate-500 focus:border-emerald-400/60 focus:outline-none"
              />
              <div className="flex items-center justify-end gap-1.5">
                <button
                  type="button"
                  disabled={!clipDraft}
                  onClick={() => void handlePushClip(false)}
                  className="h-7 rounded-lg border border-white/10 bg-white/5 px-2.5 text-[11px] text-slate-200 hover:bg-white/15 disabled:opacity-40"
                >
                  仅写入
                </button>
                <button
                  type="button"
                  disabled={!clipDraft}
                  onClick={() => void handlePushClip(true)}
                  className="inline-flex h-7 items-center gap-1 rounded-lg bg-emerald-600 px-2.5 text-[11px] font-medium text-white hover:bg-emerald-500 disabled:opacity-40"
                >
                  <Send className="h-3 w-3" />
                  写入并粘贴
                </button>
              </div>
              {remoteClip && (
                <div className="max-h-20 overflow-y-auto rounded-xl bg-black/35 p-2 font-mono text-[11px] break-all text-slate-300">
                  {remoteClip}
                </div>
              )}
            </section>
          </div>
        )}

        {/* TAB 3: STREAM QUALITY & TUNING */}
        {activeTab === 'settings' && (
          <div className="min-h-0 flex-1 space-y-3.5 overflow-y-auto p-3.5 text-xs">
            <div className="rounded-2xl border border-white/10 bg-white/[0.03] p-3">
              <div className="flex items-center justify-between">
                <span className="text-[11px] font-medium text-slate-300">当前传输与解码</span>
                <span className="rounded-md bg-white/10 px-1.5 py-0.5 font-mono text-[10px] text-sky-300 uppercase">
                  {activeBackend === 'webcodecs'
                    ? 'WebCodecs 硬解'
                    : activeBackend === 'mse'
                      ? 'MSE H.264'
                      : activeBackend === 'jpeg'
                        ? 'JPEG'
                        : '待命'}
                </span>
              </div>
              <div className="mt-1 truncate font-mono text-[11px] text-slate-400">
                {streamSource === 'android_mediaprojection_h264'
                  ? 'MediaProjection 免 Root 硬件 H.264 投屏'
                  : 'Astmora Mesh 原生控制通道'}
              </div>
              {activeDisplayId === 0 &&
                (streamSource === 'android_mediaprojection_h264' ||
                  activeBackend === 'none' ||
                  activeBackend === 'jpeg') && (
                  <div className="mt-2.5 flex items-center gap-1.5 border-t border-white/10 pt-2.5">
                    {streamSource === 'android_mediaprojection_h264' ? (
                      <button
                        type="button"
                        onClick={() => onStopProjection?.()}
                        className="inline-flex h-7 flex-1 items-center justify-center gap-1.5 rounded-lg border border-amber-400/35 bg-amber-500/15 px-2.5 text-[11px] font-medium text-amber-200 transition hover:bg-amber-500/25"
                      >
                        停止手机流畅投屏授权
                      </button>
                    ) : (
                      <button
                        type="button"
                        disabled={projectionRequesting}
                        onClick={() => onRequestProjection?.()}
                        className="inline-flex h-7 flex-1 items-center justify-center gap-1.5 rounded-lg bg-sky-600 px-2.5 text-[11px] font-medium text-white transition hover:bg-sky-500 disabled:opacity-50"
                      >
                        {projectionRequesting ? '正在拉起手机授权…' : '弹出手机流畅 H.264 投屏授权'}
                      </button>
                    )}
                  </div>
                )}
            </div>

            <div className="space-y-1.5 rounded-2xl border border-white/10 bg-white/[0.03] p-3">
              <div className="flex items-center justify-between text-[11px]">
                <span className="font-medium text-slate-200">目标帧率</span>
                <span className="text-[10px] text-slate-500">免重连实时生效</span>
              </div>
              <div className="grid grid-cols-4 gap-1">
                {[30, 60, 90, 120].map((fps) => (
                  <button
                    key={fps}
                    type="button"
                    onClick={() => onSetLiveFps(fps)}
                    className={`rounded-lg py-1.5 text-[11px] font-medium transition ${
                      liveFps === fps
                        ? 'bg-emerald-500/25 text-emerald-200 ring-1 ring-emerald-400/50'
                        : 'bg-white/5 text-slate-300 hover:bg-white/15'
                    }`}
                  >
                    {fps}
                  </button>
                ))}
              </div>
            </div>

            <div className="space-y-1.5 rounded-2xl border border-white/10 bg-white/[0.03] p-3">
              <div className="flex items-center justify-between text-[11px]">
                <span className="font-medium text-slate-200">码率上限</span>
                <span className="text-[10px] text-slate-500">Mbps</span>
              </div>
              <div className="grid grid-cols-5 gap-1">
                {[4, 8, 12, 20, 32].map((mbps) => (
                  <button
                    key={mbps}
                    type="button"
                    onClick={() => onSetLiveBitrate(mbps)}
                    className={`rounded-lg py-1.5 text-[11px] font-medium transition ${
                      liveBitrateMbps === mbps
                        ? 'bg-emerald-500/25 text-emerald-200 ring-1 ring-emerald-400/50'
                        : 'bg-white/5 text-slate-300 hover:bg-white/15'
                    }`}
                  >
                    {mbps}M
                  </button>
                ))}
              </div>
            </div>

            <div className="space-y-1.5 rounded-2xl border border-white/10 bg-white/[0.03] p-3">
              <div className="text-[11px] font-medium text-slate-200">画面填充</div>
              <div className="grid grid-cols-3 gap-1">
                {(
                  [
                    ['contain', '完整适应'],
                    ['cover', '裁边满屏'],
                    ['stretch', '拉伸铺满'],
                  ] as const
                ).map(([mode, label]) => (
                  <button
                    key={mode}
                    type="button"
                    onClick={() => onSelectFitMode(mode)}
                    className={`rounded-lg py-1.5 text-[11px] font-medium transition ${
                      fitMode === mode
                        ? 'bg-sky-500/25 text-sky-200 ring-1 ring-sky-400/50'
                        : 'bg-white/5 text-slate-300 hover:bg-white/15'
                    }`}
                  >
                    {label}
                  </button>
                ))}
              </div>
            </div>

            <div className="grid grid-cols-2 gap-1.5 pt-0.5">
              <button
                type="button"
                onClick={onRefreshIdr}
                className="inline-flex h-8 items-center justify-center gap-1.5 rounded-xl border border-white/10 bg-white/5 text-[11px] text-slate-200 hover:bg-white/10"
              >
                <RefreshCw className="h-3.5 w-3.5" />
                刷新画面帧
              </button>
              <button
                type="button"
                onClick={onResetInputs}
                className="inline-flex h-8 items-center justify-center gap-1.5 rounded-xl border border-white/10 bg-white/5 text-[11px] text-slate-200 hover:bg-white/10"
              >
                <RotateCcw className="h-3.5 w-3.5" />
                重置触控
              </button>
              <button
                type="button"
                onClick={onReconnect}
                className="col-span-2 inline-flex h-8 items-center justify-center gap-1.5 rounded-xl border border-white/10 bg-white/5 text-[11px] text-slate-200 hover:bg-white/10"
              >
                <RefreshCw className="h-3.5 w-3.5 text-sky-400" />
                重新连接
              </button>
            </div>
          </div>
        )}
      </aside>
    </>
  )
}
