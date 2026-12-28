import { useQuery } from '@tanstack/react-query'
import {
  ExternalLink,
  Eye,
  Hand,
  Laptop,
  Loader2,
  Maximize2,
  Minimize2,
  Minus,
  MousePointerClick,
  PanelRight,
  RefreshCw,
  Send,
  Smartphone,
  Square,
  X,
} from 'lucide-react'
import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type FormEvent,
  type PointerEvent as ReactPointerEvent,
} from 'react'
import { Select } from '@/components/ui/select'

import {
  VirtualScreenStage,
  type VirtualScreenStageHandle,
  type VirtualScreenStats,
  type VirtualScreenStatus,
} from '@/components/virtual-screen-stage'
import { fetchScreenDevices } from '@/components/workbench-virtual-screen-pane'
import {
  DESKTOP_STATUSBAR_HEIGHT_PX,
  useStatusBarVisible,
} from '@/lib/status-bar'
import {
  clampPipRect,
  clampPipSize,
  closeVirtualScreenPip,
  dockVirtualScreenToWorkbench,
  ensureVirtualScreenPipOrientation,
  isPhoneAsset,
  isScreenCapableAsset,
  openVirtualScreenPip,
  resolvePipSizeForKind,
  setVirtualScreenPipGeometry,
  setVirtualScreenPipMinimized,
  setVirtualScreenPipPosition,
  setVirtualScreenTarget,
  updateVirtualScreenPrefs,
  useVirtualScreenState,
  type AndroidVirtualSession,
  type ControlScreenAsset,
  type DesktopControlState,
  type DesktopDisplayInfo,
} from '@/lib/virtual-screen-store'
import { apiUrl, isTauriDesktop } from '@/server-base'

export function GlobalVirtualScreenPip() {
  const state = useVirtualScreenState()
  const statusBarVisible = useStatusBarVisible()
  const stageRef = useRef<VirtualScreenStageHandle | null>(null)

  const [viewport, setViewport] = useState(() => ({
    w: typeof window !== 'undefined' ? window.innerWidth : 1280,
    h: typeof window !== 'undefined' ? window.innerHeight : 800,
  }))
  const [streamStatus, setStreamStatus] = useState<VirtualScreenStatus>('idle')
  const [stats, setStats] = useState<VirtualScreenStats>({ fps: 0, kbps: 0, backend: 'none' })
  const [controlState, setControlState] = useState<DesktopControlState | null>(null)
  const [displays, setDisplays] = useState<DesktopDisplayInfo[]>([])
  const [virtualSessions, setVirtualSessions] = useState<AndroidVirtualSession[]>([])
  const [textDraft, setTextDraft] = useState('')
  const [expanded, setExpanded] = useState(false)
  const lastAutoOpenRef = useRef<{ key: string; at: number }>({ key: '', at: 0 })

  // Auto-open floating remote window on desktop/web whenever an AI agent operates a phone or desktop,
  // and keep takeover state synchronized across windows.
  useEffect(() => {
    if (typeof window === 'undefined') return
    const onDeviceControl = (ev: Event) => {
      const detail = (ev as CustomEvent<Record<string, unknown>>).detail
      if (!detail || typeof detail !== 'object') return
      const eventName = typeof detail.event === 'string' ? detail.event : ''
      const devId = typeof detail.device_id === 'string' ? detail.device_id.trim() : ''
      if (!devId) return
      const nextCs =
        detail.controlState && typeof detail.controlState === 'object'
          ? (detail.controlState as DesktopControlState)
          : null
      if (nextCs && devId === state.assetId) {
        setControlState(nextCs)
      }
      if (eventName !== 'ai_activity') return
      const desktopNative = isTauriDesktop()
      // When a native Tauri desktop client is online, let the desktop client pop the native
      // floating window and keep ordinary Web browser tabs quiet (avoid duplicate popups).
      if (!desktopNative && detail.has_desktop_client === true) {
        return
      }
      const isPhoneEv = Boolean(detail.is_phone) || detail.kind === 'phone'
      const displayId =
        typeof detail.display_id === 'number' && Number.isFinite(detail.display_id)
          ? Math.max(0, Math.floor(detail.display_id))
          : 0
      const display =
        typeof detail.display === 'string' && detail.display.trim() ? detail.display.trim() : 'auto'
      const key = `${devId}:${isPhoneEv ? displayId : display}`
      const now = Date.now()
      if (
        lastAutoOpenRef.current.key === key &&
        now - lastAutoOpenRef.current.at < 2_500 &&
        (state.pipOpen || isTauriDesktop())
      ) {
        return
      }
      lastAutoOpenRef.current = { key, at: now }
      openVirtualScreenPip({
        assetId: devId,
        name: typeof detail.name === 'string' ? detail.name : devId,
        platform: typeof detail.platform === 'string' ? detail.platform : undefined,
        source: 'control',
        display,
        displayId,
        isPhone: isPhoneEv,
        // On Tauri desktop, launch a compact corner PiP window without stealing focus;
        // on regular Web browsers, open inline PiP in watch-only mode so hover/clicks don't hijack AI.
        forceInlinePip: !isTauriDesktop(),
        alwaysOnTop: true,
        focus: false,
        compactPip: !isPhoneEv,
        interactive: false,
      })
    }
    window.addEventListener('astmora:device-control', onDeviceControl)
    return () => window.removeEventListener('astmora:device-control', onDeviceControl)
  }, [state.assetId, state.pipOpen])

  useEffect(() => {
    if (!state.pipOpen || typeof window === 'undefined') return
    const onResize = () => setViewport({ w: window.innerWidth, h: window.innerHeight })
    onResize()
    window.addEventListener('resize', onResize)
    return () => window.removeEventListener('resize', onResize)
  }, [state.pipOpen])

  const assetsQuery = useQuery({
    queryKey: ['control-screen-assets'],
    queryFn: () => fetchScreenDevices(false),
    enabled: state.pipOpen,
    staleTime: 8_000,
    retry: false,
  })

  const screenAssets = useMemo(
    () => (assetsQuery.data ?? []).filter(isScreenCapableAsset),
    [assetsQuery.data],
  )

  const activeAsset = useMemo<ControlScreenAsset | null>(() => {
    const matched = screenAssets.find((a) => a.id === state.assetId)
    if (matched) return matched
    if (state.assetHint && state.assetHint.id === state.assetId) {
      const hint = state.assetHint
      return {
        id: hint.id,
        kind: hint.isPhone ? 'phone' : 'desktop',
        name: hint.name || hint.id,
        alias: hint.name || hint.id,
        host_platform: hint.platform ?? (hint.isPhone ? 'android' : null),
        online: true,
        source: hint.source ?? 'control',
        h264_supported: true,
        actions: [{ name: 'screen.capture' }],
      }
    }
    return screenAssets[0] ?? null
  }, [screenAssets, state.assetHint, state.assetId])

  const isPhone = isPhoneAsset(activeAsset)

  // Self-heal mismatched orientation (e.g. legacy localStorage carrying a 280x500 Phone size onto a Desktop).
  useEffect(() => {
    if (!state.pipOpen || !activeAsset) return
    ensureVirtualScreenPipOrientation(isPhone)
  }, [activeAsset, isPhone, state.pipOpen])

  useEffect(() => {
    if (!state.pipOpen) {
      setExpanded(false)
      setDisplays([])
    }
  }, [state.pipOpen])

  if (!state.pipOpen) return null

  const isMobileViewport = viewport.w < 640
  const bottomInset = statusBarVisible && viewport.w >= 768 ? DESKTOP_STATUSBAR_HEIGHT_PX : isMobileViewport ? 60 : 0
  const effectivePreferredSize = resolvePipSizeForKind(state.pipSize, isPhone)
  const fallbackPos = {
    x: Math.max(12, viewport.w - effectivePreferredSize.width - 20),
    y: Math.max(12, viewport.h - effectivePreferredSize.height - 20 - bottomInset),
  }
  const baseRect = clampPipRect(state.pipPosition ?? fallbackPos, effectivePreferredSize, viewport.w, viewport.h - bottomInset)
  const rect =
    expanded || isMobileViewport
      ? (() => {
          const marginX = isMobileViewport ? 8 : Math.max(20, Math.round(viewport.w * 0.04))
          const marginY = isMobileViewport ? 8 : Math.max(20, Math.round(viewport.h * 0.04))
          const width = Math.max(240, viewport.w - marginX * 2)
          const height = Math.max(220, viewport.h - marginY * 2 - bottomInset)
          return {
            position: { x: marginX, y: marginY },
            size: { width, height },
          }
        })()
      : baseRect
  const isNarrowPip = rect.size.width < 380
  const isCompactStream = rect.size.width < 520
  const desktopNative = isTauriDesktop()

  const targetLabel = isPhone
    ? state.displayId > 0
      ? `#${state.displayId}`
      : '主屏'
    : state.display && state.display !== 'auto'
      ? state.display === '@virtual' ||
        state.display.toUpperCase() === 'ISO-X11' ||
        state.display.toUpperCase() === 'ISO-WIN'
        ? '隔离屏'
        : state.display.replace(/^\\\\\.\\/, '')
      : '主屏'

  if (state.pipMinimized) {
    return (
      <div
        className={`fixed right-4 bottom-4 z-40 flex items-center gap-2 rounded-full border border-border bg-card/95 px-3 py-1.5 shadow-xl backdrop-blur-md ${
          statusBarVisible ? 'md:hidden' : ''
        }`}
        aria-label="已最小化的隔离屏小窗"
      >
        <span className="size-2 shrink-0 rounded-full bg-emerald-500" />
        {isPhone ? (
          <Smartphone size={13.5} className="shrink-0 text-muted-foreground" />
        ) : (
          <Laptop size={13.5} className="shrink-0 text-muted-foreground" />
        )}
        <span className="max-w-[140px] truncate text-xs font-medium text-foreground">
          {activeAsset?.name ?? '隔离屏'}
        </span>
        <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
          {targetLabel}
        </span>
        <button
          type="button"
          title="展开隔离屏小窗"
          onClick={() => setVirtualScreenPipMinimized(false)}
          className="inline-flex size-6 items-center justify-center rounded-full text-muted-foreground hover:bg-accent hover:text-foreground"
        >
          <Maximize2 size={12.5} />
        </button>
        <button
          type="button"
          title="收回至右侧工作台"
          onClick={() => dockVirtualScreenToWorkbench()}
          className="inline-flex size-6 items-center justify-center rounded-full text-muted-foreground hover:bg-accent hover:text-foreground"
        >
          <PanelRight size={12.5} />
        </button>
        <button
          type="button"
          title="关闭隔离屏小窗"
          onClick={() => closeVirtualScreenPip()}
          className="inline-flex size-6 items-center justify-center rounded-full text-muted-foreground hover:bg-destructive/15 hover:text-destructive"
        >
          <X size={12.5} />
        </button>
      </div>
    )
  }

  const startHeaderDrag = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (expanded || isMobileViewport) return
    if ((e.target as HTMLElement).closest('button, select')) return
    e.preventDefault()
    const handle = e.currentTarget
    const startX = e.clientX
    const startY = e.clientY
    const originPos = rect.position
    const curSize = rect.size
    try {
      handle.setPointerCapture(e.pointerId)
    } catch {
      // Ignore synthetic events.
    }
    const onMove = (ev: PointerEvent) => {
      const next = clampPipRect(
        { x: originPos.x + (ev.clientX - startX), y: originPos.y + (ev.clientY - startY) },
        curSize,
        window.innerWidth,
        window.innerHeight,
      )
      // Update position only so dragging never locks or overwrites Desktop/Phone saved sizes.
      setVirtualScreenPipPosition(next.position)
    }
    const onUp = () => {
      handle.removeEventListener('pointermove', onMove)
      handle.removeEventListener('pointerup', onUp)
      handle.removeEventListener('pointercancel', onUp)
    }
    handle.addEventListener('pointermove', onMove)
    handle.addEventListener('pointerup', onUp)
    handle.addEventListener('pointercancel', onUp)
  }

  const startCornerResize = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (expanded || isMobileViewport) return
    e.preventDefault()
    e.stopPropagation()
    const handle = e.currentTarget
    const startX = e.clientX
    const startY = e.clientY
    const originSize = rect.size
    const originPos = rect.position
    try {
      handle.setPointerCapture(e.pointerId)
    } catch {
      // Ignore.
    }
    const onMove = (ev: PointerEvent) => {
      const sized = clampPipSize(
        {
          width: originSize.width + (ev.clientX - startX),
          height: originSize.height + (ev.clientY - startY),
        },
        window.innerWidth - originPos.x,
        window.innerHeight - originPos.y,
      )
      const clamped = clampPipRect(originPos, sized, window.innerWidth, window.innerHeight)
      setVirtualScreenPipGeometry(clamped.position, clamped.size, isPhone)
    }
    const onUp = () => {
      handle.removeEventListener('pointermove', onMove)
      handle.removeEventListener('pointerup', onUp)
      handle.removeEventListener('pointercancel', onUp)
    }
    handle.addEventListener('pointermove', onMove)
    handle.addEventListener('pointerup', onUp)
    handle.addEventListener('pointercancel', onUp)
  }

  const handleSendText = (e: FormEvent) => {
    e.preventDefault()
    const text = textDraft.trim()
    if (!text) return
    if (isPhone) {
      stageRef.current?.sendInput({ operation: 'type', text, submit: true })
    } else {
      stageRef.current?.sendInput({ kind: 'text', text, submit: true })
    }
    setTextDraft('')
  }

  const isHumanTakeover = Boolean(controlState?.human_takeover) || controlState?.owner === 'human'

  return (
    <section
      aria-label="隔离屏画中画小窗"
      style={{
        left: rect.position.x,
        top: rect.position.y,
        width: rect.size.width,
        height: rect.size.height,
      }}
      className="fixed z-40 flex flex-col overflow-hidden rounded-xl border border-border/90 bg-zinc-950 shadow-2xl ring-1 ring-black/20"
    >
      {/* Draggable Header Bar — right action cluster stays shrink-0 so Close (X) is never clipped */}
      <div
        onPointerDown={startHeaderDrag}
        className={`flex h-9 shrink-0 items-center justify-between gap-1.5 border-b border-zinc-800 bg-zinc-900/95 px-2 text-zinc-100 select-none ${
          expanded || isMobileViewport ? '' : 'cursor-move'
        }`}
      >
        <div className="flex min-w-0 flex-1 items-center gap-1.5 overflow-hidden">
          <span
            className={`size-2 shrink-0 rounded-full ${
              streamStatus === 'live'
                ? 'bg-emerald-500'
                : streamStatus === 'connecting'
                  ? 'bg-amber-400 animate-pulse'
                  : streamStatus === 'error'
                    ? 'bg-red-500'
                    : 'bg-zinc-500'
            }`}
          />
          {isPhone ? (
            <Smartphone size={12.5} className="shrink-0 text-zinc-400" />
          ) : (
            <Laptop size={12.5} className="shrink-0 text-zinc-400" />
          )}
          <span className="min-w-0 truncate text-xs font-medium">
            {activeAsset?.name ?? (state.assetId || '隔离屏')}
          </span>
          {!isNarrowPip && (
            !isPhone && displays.length > 1 ? (
              <Select
                aria-label="切换远端显示器"
                variant="compact"
                surface="dark"
                value={state.display}
                onChange={(e) => setVirtualScreenTarget({ display: e.target.value })}
                className="h-5 max-w-[104px] shrink-0 rounded border-zinc-700 bg-zinc-800 px-1.5 font-mono text-[10px] text-zinc-200 dark:bg-zinc-800"
              >
                <option value="auto">主屏</option>
                {displays.map((d, idx) => (
                  <option key={d.name} value={d.name}>
                    {d.is_virtual ? `隔离屏${idx + 1}` : d.primary ? '主屏幕' : d.name.replace(/^\\\\\.\\/, '')}
                  </option>
                ))}
              </Select>
            ) : (
              <span className="shrink-0 rounded bg-zinc-800 px-1.5 py-0.5 font-mono text-[10px] text-zinc-300">
                {targetLabel}
              </span>
            )
          )}
          {!isNarrowPip && streamStatus === 'live' && (
            <span className="shrink-0 rounded bg-emerald-500/15 px-1.5 py-0.5 font-mono text-[10px] text-emerald-300 tabular-nums">
              {stats.fps > 0 ? `${stats.fps}fps` : '静止'}
            </span>
          )}
        </div>

        <div className="flex shrink-0 items-center gap-0.5">
          {activeAsset && (
            <button
              type="button"
              title={
                isHumanTakeover
                  ? '当前为人工接管中（AI 已暂停），点击交还给 Agent'
                  : controlState?.owner === 'agent'
                    ? 'AI 正在操控中，点击立即人工接管'
                    : '人工接管'
              }
              onClick={() => {
                if (isHumanTakeover) {
                  stageRef.current?.sendControl('resume_agent', undefined, '')
                  updateVirtualScreenPrefs({ interactive: false })
                } else {
                  updateVirtualScreenPrefs({ interactive: true })
                  stageRef.current?.sendControl('human_takeover', undefined, '悬浮窗人工接管')
                }
              }}
              className={`inline-flex h-6 items-center gap-1 rounded px-1.5 text-[10px] font-medium ${
                isHumanTakeover
                  ? 'bg-amber-500/20 text-amber-300 ring-1 ring-amber-400/40'
                  : controlState?.owner === 'agent'
                    ? 'bg-emerald-500/20 text-emerald-300 ring-1 ring-emerald-400/35'
                    : 'bg-zinc-800 text-zinc-300 hover:bg-zinc-700'
              }`}
            >
              <Hand size={10.5} />
              {!isNarrowPip && (
                <span>
                  {isHumanTakeover
                    ? '交还 AI'
                    : controlState?.owner === 'agent'
                      ? '接管'
                      : '接管'}
                </span>
              )}
            </button>
          )}

          {activeAsset && (
            <button
              type="button"
              title="立即急停 AI 操作并释放全部键鼠"
              onClick={() => {
                stageRef.current?.sendControl('human_takeover', undefined, '悬浮窗急停')
                void fetch(apiUrl('/api/live-control/emergency-stop'), {
                  method: 'POST',
                  headers: { 'Content-Type': 'application/json' },
                  body: JSON.stringify({
                    device_id: activeAsset.id,
                    reason: '隔离屏小窗急停',
                  }),
                }).catch(() => undefined)
              }}
              className="inline-flex size-6 items-center justify-center rounded bg-red-500/20 text-red-300 hover:bg-red-500/35 hover:text-red-100"
            >
              <Square size={10} fill="currentColor" />
            </button>
          )}

          <button
            type="button"
            title={state.interactive ? '双击 Alt 释放鼠键，或点击切为只读观看' : '开启点击/输入控制'}
            onClick={() => updateVirtualScreenPrefs({ interactive: !state.interactive })}
            className={`inline-flex size-6 items-center justify-center rounded ${
              state.interactive
                ? 'bg-primary/25 text-primary-foreground'
                : 'text-zinc-400 hover:bg-zinc-800 hover:text-zinc-200'
            }`}
          >
            {state.interactive ? <MousePointerClick size={12} /> : <Eye size={12} />}
          </button>

          {activeAsset && (
            <button
              type="button"
              title={desktopNative ? '弹出为原生独立窗口' : '在新标签页打开全功能远控'}
              onClick={() =>
                openVirtualScreenPip({
                  assetId: activeAsset.id,
                  name: activeAsset.name || activeAsset.alias,
                  platform: activeAsset.host_platform ?? undefined,
                  source: activeAsset.source,
                  display: state.display,
                  displayId: state.displayId,
                  isPhone,
                })
              }
              className="inline-flex size-6 items-center justify-center rounded text-zinc-300 hover:bg-zinc-800 hover:text-white"
            >
              <ExternalLink size={12} />
            </button>
          )}

          {!isMobileViewport && (
            <button
              type="button"
              title={expanded ? '还原小窗尺寸' : '页内放大'}
              onClick={() => setExpanded((v) => !v)}
              className="inline-flex size-6 items-center justify-center rounded text-zinc-300 hover:bg-zinc-800 hover:text-white"
            >
              {expanded ? <Minimize2 size={12} /> : <Maximize2 size={12} />}
            </button>
          )}

          <button
            type="button"
            title="收起为胶囊"
            onClick={() => setVirtualScreenPipMinimized(true)}
            className="inline-flex size-6 items-center justify-center rounded text-zinc-400 hover:bg-zinc-800 hover:text-zinc-100"
          >
            <Minus size={12.5} />
          </button>

          {viewport.w >= 768 && (
            <button
              type="button"
              title="收回至右侧工作台"
              onClick={() => dockVirtualScreenToWorkbench()}
              className="inline-flex size-6 items-center justify-center rounded text-zinc-400 hover:bg-zinc-800 hover:text-zinc-100"
            >
              <PanelRight size={12.5} />
            </button>
          )}

          <button
            type="button"
            title="关闭小窗"
            onClick={() => closeVirtualScreenPip()}
            className="inline-flex size-6 items-center justify-center rounded text-zinc-300 hover:bg-red-500/25 hover:text-red-200"
          >
            <X size={13} />
          </button>
        </div>
      </div>

      {/* Live Canvas Stage */}
      {activeAsset ? (
        <VirtualScreenStage
          ref={stageRef}
          asset={activeAsset}
          display={state.display}
          displayId={state.displayId}
          fps={state.fps}
          quality={state.quality}
          bitrateMbps={isPhone ? 8 : 16}
          interactive={state.interactive}
          active={state.pipOpen && !state.pipMinimized}
          compact={isCompactStream}
          onControlChange={(ctrl, nextDisplays) => {
            setControlState(ctrl)
            if (Array.isArray(nextDisplays)) {
              setDisplays(nextDisplays)
            }
          }}
          onVirtualSessionsChange={setVirtualSessions}
          onStatusChange={setStreamStatus}
          onStatsChange={setStats}
          onReleaseControl={() => updateVirtualScreenPrefs({ interactive: false })}
        />
      ) : (
        <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-2 px-4 text-center text-xs text-zinc-400">
          {assetsQuery.isLoading ? (
            <>
              <Loader2 className="size-4 animate-spin text-primary" />
              <span>正在连接隔离屏设备…</span>
            </>
          ) : (
            <span>未检测到在线屏幕设备，请检查设备连接状态</span>
          )}
        </div>
      )}

      {/* Compact Bottom Controls */}
      <div className="flex h-8 shrink-0 items-center gap-1 border-t border-zinc-800 bg-zinc-900/95 px-2 pr-5">
        {isPhone ? (
          <>
            {[
              { label: '返回', key: 'back' },
              { label: '主页', key: 'home' },
              { label: '最近', key: 'recents' },
            ].map((btn) => (
              <button
                key={btn.key}
                type="button"
                disabled={!state.interactive || !activeAsset}
                onClick={() => stageRef.current?.sendInput({ operation: 'key', key: btn.key })}
                className="inline-flex h-5.5 shrink-0 items-center rounded bg-zinc-800 px-1.5 text-[10.5px] text-zinc-200 hover:bg-zinc-700 disabled:opacity-40"
              >
                {btn.label}
              </button>
            ))}
            {virtualSessions.length > 0 && (
              <Select
                aria-label="切换手机隔离屏"
                variant="compact"
                surface="dark"
                value={state.displayId}
                onChange={(e) => setVirtualScreenTarget({ displayId: Number(e.target.value) })}
                className="ml-auto h-5.5 max-w-[128px] rounded border-zinc-700 bg-zinc-800 px-1.5 text-[10.5px] text-zinc-200 dark:bg-zinc-800"
              >
                <option value={0}>主屏</option>
                {virtualSessions.map((s) => (
                  <option key={s.displayId} value={s.displayId}>
                    {s.label} #{s.displayId}
                  </option>
                ))}
              </Select>
            )}
          </>
        ) : (
          <>
            <form onSubmit={handleSendText} className="flex min-w-0 flex-1 items-center gap-1">
              <input
                type="text"
                value={textDraft}
                onChange={(e) => setTextDraft(e.target.value)}
                disabled={!state.interactive || !activeAsset}
                placeholder="输入中文/文本并回车…"
                className="h-5.5 min-w-0 flex-1 rounded border border-zinc-700 bg-zinc-950 px-1.5 text-[11px] text-zinc-100 outline-none placeholder:text-zinc-500 focus:border-primary"
              />
              <button
                type="submit"
                disabled={!state.interactive || !activeAsset || !textDraft.trim()}
                title="发送文本"
                className="inline-flex size-5.5 shrink-0 items-center justify-center rounded bg-primary text-primary-foreground disabled:opacity-40"
              >
                <Send size={10.5} />
              </button>
            </form>
            <button
              type="button"
              disabled={!state.interactive || !activeAsset}
              onClick={() => stageRef.current?.sendInput({ kind: 'key', key: 'Escape' })}
              className="inline-flex h-5.5 shrink-0 items-center rounded bg-zinc-800 px-1.5 font-mono text-[10px] text-zinc-200 hover:bg-zinc-700 disabled:opacity-40"
            >
              Esc
            </button>
            <button
              type="button"
              title="刷新画面"
              onClick={() => stageRef.current?.refresh()}
              className="inline-flex size-5.5 shrink-0 items-center justify-center rounded bg-zinc-800 text-zinc-300 hover:bg-zinc-700"
            >
              <RefreshCw size={10.5} />
            </button>
          </>
        )}
      </div>

      {/* Bottom-right resize handle (hidden in expanded/mobile mode) */}
      {!expanded && !isMobileViewport && (
        <div
          onPointerDown={startCornerResize}
          title="拖拽调整小窗大小"
          className="absolute right-0 bottom-0 z-10 size-4 cursor-nwse-resize touch-none after:absolute after:right-1 after:bottom-1 after:size-2 after:border-r-2 after:border-b-2 after:border-zinc-500"
        />
      )}
    </section>
  )
}
