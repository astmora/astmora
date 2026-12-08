import { useQuery } from '@tanstack/react-query'
import {
  Eye,
  Hand,
  Laptop,
  Loader2,
  Maximize2,
  Minus,
  MousePointerClick,
  PanelRight,
  RefreshCw,
  Send,
  Smartphone,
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

import { fetchMoraLinkStatus } from '@/components/moralink-plugin-card'
import {
  VirtualScreenStage,
  type VirtualScreenStageHandle,
  type VirtualScreenStatus,
} from '@/components/virtual-screen-stage'
import { fetchMoraLinkAssets } from '@/components/workbench-virtual-screen-pane'
import {
  DESKTOP_STATUSBAR_HEIGHT_PX,
  useStatusBarVisible,
} from '@/lib/status-bar'
import {
  clampPipRect,
  clampPipSize,
  closeVirtualScreenPip,
  dockVirtualScreenToWorkbench,
  isPhoneAsset,
  isScreenCapableAsset,
  setVirtualScreenPipGeometry,
  setVirtualScreenPipMinimized,
  setVirtualScreenTarget,
  updateVirtualScreenPrefs,
  useVirtualScreenState,
  type AndroidVirtualSession,
  type DesktopControlState,
} from '@/lib/virtual-screen-store'

export function GlobalVirtualScreenPip() {
  const state = useVirtualScreenState()
  const statusBarVisible = useStatusBarVisible()
  const stageRef = useRef<VirtualScreenStageHandle | null>(null)

  const [viewport, setViewport] = useState(() => ({
    w: typeof window !== 'undefined' ? window.innerWidth : 1280,
    h: typeof window !== 'undefined' ? window.innerHeight : 800,
  }))
  const [streamStatus, setStreamStatus] = useState<VirtualScreenStatus>('idle')
  const [controlState, setControlState] = useState<DesktopControlState | null>(null)
  const [virtualSessions, setVirtualSessions] = useState<AndroidVirtualSession[]>([])
  const [textDraft, setTextDraft] = useState('')

  useEffect(() => {
    if (!state.pipOpen || typeof window === 'undefined') return
    const onResize = () => setViewport({ w: window.innerWidth, h: window.innerHeight })
    onResize()
    window.addEventListener('resize', onResize)
    return () => window.removeEventListener('resize', onResize)
  }, [state.pipOpen])

  const statusQuery = useQuery({
    queryKey: ['moralink-status'],
    queryFn: fetchMoraLinkStatus,
    enabled: state.pipOpen,
    staleTime: 10_000,
    retry: false,
  })

  const assetsQuery = useQuery({
    queryKey: ['moralink-screen-assets'],
    queryFn: () => fetchMoraLinkAssets(false),
    enabled: state.pipOpen && statusQuery.data?.supported !== false && Boolean(statusQuery.data?.enabled),
    staleTime: 8_000,
    retry: false,
  })

  const screenAssets = useMemo(
    () => (assetsQuery.data?.assets ?? []).filter(isScreenCapableAsset),
    [assetsQuery.data?.assets],
  )

  const activeAsset = useMemo(() => {
    if (screenAssets.length === 0) return null
    return screenAssets.find((a) => a.id === state.assetId) ?? screenAssets[0]
  }, [screenAssets, state.assetId])

  if (!state.pipOpen) return null

  const isPhone = isPhoneAsset(activeAsset)
  const bottomInset = statusBarVisible && viewport.w >= 768 ? DESKTOP_STATUSBAR_HEIGHT_PX : 0
  const fallbackPos = {
    x: Math.max(12, viewport.w - state.pipSize.width - 20),
    y: Math.max(12, viewport.h - state.pipSize.height - 20 - bottomInset),
  }
  const rect = clampPipRect(state.pipPosition ?? fallbackPos, state.pipSize, viewport.w, viewport.h)

  const targetLabel = isPhone
    ? state.displayId > 0
      ? `#${state.displayId}`
      : '主屏'
    : state.display && state.display !== 'auto'
      ? state.display === '@virtual'
        ? '@virtual'
        : state.display.replace(/^\\\\\.\\/, '')
      : '主屏'

  if (state.pipMinimized) {
    return (
      <div
        className={`fixed right-4 bottom-4 z-40 flex items-center gap-2 rounded-full border border-border bg-card/95 px-3 py-1.5 shadow-xl backdrop-blur-md ${
          statusBarVisible ? 'md:hidden' : ''
        }`}
        aria-label="已最小化的虚拟屏小窗"
      >
        <span className="size-2 shrink-0 rounded-full bg-emerald-500" />
        {isPhone ? (
          <Smartphone size={13.5} className="shrink-0 text-muted-foreground" />
        ) : (
          <Laptop size={13.5} className="shrink-0 text-muted-foreground" />
        )}
        <span className="max-w-[140px] truncate text-xs font-medium text-foreground">
          {activeAsset?.name ?? '虚拟屏'}
        </span>
        <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
          {targetLabel}
        </span>
        <button
          type="button"
          title="展开虚拟屏小窗"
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
          title="关闭虚拟屏小窗"
          onClick={() => closeVirtualScreenPip()}
          className="inline-flex size-6 items-center justify-center rounded-full text-muted-foreground hover:bg-destructive/15 hover:text-destructive"
        >
          <X size={12.5} />
        </button>
      </div>
    )
  }

  const startHeaderDrag = (e: ReactPointerEvent<HTMLDivElement>) => {
    if ((e.target as HTMLElement).closest('button')) return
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
      setVirtualScreenPipGeometry(next.position, next.size)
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
      setVirtualScreenPipGeometry(clamped.position, clamped.size)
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
      aria-label="虚拟屏画中画小窗"
      style={{
        left: rect.position.x,
        top: rect.position.y,
        width: rect.size.width,
        height: rect.size.height,
      }}
      className="fixed z-40 flex flex-col overflow-hidden rounded-xl border border-border/90 bg-zinc-950 shadow-2xl ring-1 ring-black/20"
    >
      {/* Draggable Header Bar */}
      <div
        onPointerDown={startHeaderDrag}
        className="flex h-8 shrink-0 cursor-move items-center gap-1.5 border-b border-zinc-800 bg-zinc-900/95 px-2 text-zinc-100 select-none"
      >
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
          {activeAsset?.name ?? (state.assetId || '虚拟屏')}
        </span>
        <span className="shrink-0 rounded bg-zinc-800 px-1.5 py-0.5 font-mono text-[10px] text-zinc-300">
          {targetLabel}
        </span>

        <div className="ml-auto flex shrink-0 items-center gap-0.5">
          {!isPhone && activeAsset && (
            <button
              type="button"
              title={isHumanTakeover ? '交还给 Agent' : '人工接管'}
              onClick={() =>
                stageRef.current?.sendControl(
                  isHumanTakeover ? 'resume_agent' : 'human_takeover',
                  undefined,
                  isHumanTakeover ? '' : '小窗人工接管',
                )
              }
              className={`inline-flex h-5.5 items-center gap-1 rounded px-1.5 text-[10px] font-medium ${
                isHumanTakeover
                  ? 'bg-amber-500/20 text-amber-300'
                  : 'bg-zinc-800 text-zinc-300 hover:bg-zinc-700'
              }`}
            >
              <Hand size={10.5} />
              <span>{isHumanTakeover ? '交还' : '接管'}</span>
            </button>
          )}

          <button
            type="button"
            title={state.interactive ? '切为只读观看' : '开启点击/输入控制'}
            onClick={() => updateVirtualScreenPrefs({ interactive: !state.interactive })}
            className={`inline-flex size-6 items-center justify-center rounded ${
              state.interactive
                ? 'bg-primary/25 text-primary-foreground'
                : 'text-zinc-400 hover:bg-zinc-800 hover:text-zinc-200'
            }`}
          >
            {state.interactive ? <MousePointerClick size={12} /> : <Eye size={12} />}
          </button>

          <button
            type="button"
            title="收起为胶囊"
            onClick={() => setVirtualScreenPipMinimized(true)}
            className="inline-flex size-6 items-center justify-center rounded text-zinc-400 hover:bg-zinc-800 hover:text-zinc-100"
          >
            <Minus size={12.5} />
          </button>

          <button
            type="button"
            title="收回至右侧工作台"
            onClick={() => dockVirtualScreenToWorkbench()}
            className="inline-flex size-6 items-center justify-center rounded text-zinc-400 hover:bg-zinc-800 hover:text-zinc-100"
          >
            <PanelRight size={12.5} />
          </button>

          <button
            type="button"
            title="关闭小窗"
            onClick={() => closeVirtualScreenPip()}
            className="inline-flex size-6 items-center justify-center rounded text-zinc-400 hover:bg-red-500/20 hover:text-red-300"
          >
            <X size={12.5} />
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
          interactive={state.interactive}
          active={state.pipOpen && !state.pipMinimized}
          compact
          onControlChange={(ctrl) => setControlState(ctrl)}
          onVirtualSessionsChange={setVirtualSessions}
          onStatusChange={setStreamStatus}
        />
      ) : (
        <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-2 px-4 text-center text-xs text-zinc-400">
          {assetsQuery.isLoading ? (
            <>
              <Loader2 className="size-4 animate-spin text-primary" />
              <span>正在连接虚拟屏设备…</span>
            </>
          ) : (
            <span>未检测到在线屏幕设备，请检查 MoraLink 连接</span>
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
              <select
                aria-label="切换手机虚拟屏"
                value={state.displayId}
                onChange={(e) => setVirtualScreenTarget({ displayId: Number(e.target.value) })}
                className="ml-auto h-5.5 max-w-[120px] truncate rounded border border-zinc-700 bg-zinc-800 px-1 text-[10.5px] text-zinc-200 outline-none"
              >
                <option value={0}>主屏</option>
                {virtualSessions.map((s) => (
                  <option key={s.displayId} value={s.displayId}>
                    {s.label} #{s.displayId}
                  </option>
                ))}
              </select>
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

      {/* Bottom-right resize handle */}
      <div
        onPointerDown={startCornerResize}
        title="拖拽调整小窗大小"
        className="absolute right-0 bottom-0 z-10 size-4 cursor-nwse-resize touch-none after:absolute after:right-1 after:bottom-1 after:size-2 after:border-r-2 after:border-b-2 after:border-zinc-500"
      />
    </section>
  )
}
