import { ExternalLink, Globe, Loader2, RefreshCw, ShieldAlert } from 'lucide-react'
import {
  forwardRef,
  useCallback,
  useEffect,
  useImperativeHandle,
  useRef,
  useState,
  type ClipboardEvent as ReactClipboardEvent,
  type CompositionEvent as ReactCompositionEvent,
  type FormEvent,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type WheelEvent as ReactWheelEvent,
} from 'react'

import { BrowserGhostHud } from '@/components/browser-ghost-hud'
import {
  appendBrowserAgentQuery,
  appendCdpStreamPrefsQuery,
  computeCdpStreamReconnectDelayMs,
  computeCdpViewportSize,
  formatCdpKeyCombo,
  mapCdpCanvasCoords,
  mouseButtonName,
  resolveCdpStreamPrefs,
  resolveCdpTabSyncAction,
  shouldAcceptCdpFrameSize,
} from '@/lib/apps-cdp-browser'
import type { OpenWebAppTab } from '@/lib/apps-tabs-store'
import {
  mergeActionTrail,
  type BrowserAgentActionEvent,
  type BrowserTabLease,
} from '@/lib/browser-collab'
import { activeSpaceSummary, apiUrl, websocketUrl } from '@/server-base'

export type AppCdpStageStatus = 'connecting' | 'live' | 'error'

export type AppCdpStageHandle = {
  navigate: (action: 'back' | 'forward' | 'reload') => Promise<void>
  retry: () => void
}

type ViewportInfo = {
  width: number
  height: number
  dpr: number
}

function cdpApiUrl(path: string): string {
  return apiUrl(appendBrowserAgentQuery(path))
}

function cdpWsUrl(path: string): string {
  return websocketUrl(appendCdpStreamPrefsQuery(appendBrowserAgentQuery(path), activeSpaceSummary().isRemote))
}

export const AppCdpStage = forwardRef<
  AppCdpStageHandle,
  {
    tab: OpenWebAppTab
    hidden: boolean
    navSeq: number
    leaseBanner?: BrowserTabLease | null
    onRevokeLease?: (leaseId: string) => void
    onSyncTabMeta: (patch: { url?: string; title?: string; cdpTabId?: string }) => void
    onUnavailable503: (message: string) => void
    onSwitchToIframe: () => void
    onOpenExternal: () => void
    onStatusChange?: (status: AppCdpStageStatus) => void
  }
>(function AppCdpStage(
  {
    tab,
    hidden,
    navSeq,
    leaseBanner,
    onRevokeLease,
    onSyncTabMeta,
    onUnavailable503,
    onSwitchToIframe,
    onOpenExternal,
    onStatusChange,
  },
  ref,
) {
  const stageRef = useRef<HTMLDivElement | null>(null)
  const canvasRef = useRef<HTMLCanvasElement | null>(null)
  const imeInputRef = useRef<HTMLTextAreaElement | null>(null)
  const streamRef = useRef<WebSocket | null>(null)
  const decodingFrameRef = useRef(false)
  const pendingFrameRef = useRef<ArrayBuffer | null>(null)
  const composingRef = useRef(false)
  const moveRafRef = useRef(0)
  const latestMoveRef = useRef<{ x: number; y: number; buttons: number } | null>(null)
  const wheelRafRef = useRef(0)
  const wheelAccumRef = useRef<{ x: number; y: number; deltaX: number; deltaY: number } | null>(null)
  const lastResizeKeyRef = useRef('')
  const streamRetryRef = useRef(0)
  const streamRetryTimerRef = useRef<number | null>(null)
  const resyncTimerRef = useRef<number | null>(null)
  const resizeTimerRef = useRef<number | null>(null)
  const lastTabIdRef = useRef(tab.tabId)
  const lastNavSeqRef = useRef(navSeq)
  const hasFirstFrameRef = useRef(false)
  const skippedMismatchFramesRef = useRef(0)

  const [activeCdpTabId, setActiveCdpTabId] = useState('')
  const activeCdpTabIdRef = useRef(activeCdpTabId)
  activeCdpTabIdRef.current = activeCdpTabId
  const [viewport, setViewport] = useState<ViewportInfo>({ width: 1280, height: 800, dpr: 1 })
  const [status, setStatus] = useState<AppCdpStageStatus>('connecting')
  const [cdpError, setCdpError] = useState('')
  const [retrySeq, setRetrySeq] = useState(0)
  const [streamReconnectSeq, setStreamReconnectSeq] = useState(0)
  const [hasFirstFrame, setHasFirstFrame] = useState(false)
  const [latestAction, setLatestAction] = useState<BrowserAgentActionEvent | null>(null)
  const [actionTrail, setActionTrail] = useState<BrowserAgentActionEvent[]>([])
  const [pendingApproval, setPendingApproval] = useState<BrowserAgentActionEvent | null>(null)
  const [resolvingApprovalId, setResolvingApprovalId] = useState<string | null>(null)

  const latestTabRef = useRef(tab)
  latestTabRef.current = tab
  const callbacksRef = useRef({ onSyncTabMeta, onUnavailable503, onStatusChange })
  callbacksRef.current = { onSyncTabMeta, onUnavailable503, onStatusChange }

  const updateStatus = useCallback((next: AppCdpStageStatus) => {
    setStatus(next)
    callbacksRef.current.onStatusChange?.(next)
  }, [])

  const sendInput = useCallback((payload: Record<string, unknown>) => {
    const ws = streamRef.current
    if (!ws || ws.readyState !== WebSocket.OPEN) return
    ws.send(JSON.stringify(payload))
  }, [])

  const syncCdpStateMeta = useCallback(async (targetTabId: string) => {
    if (!targetTabId) return
    try {
      const response = await fetch(cdpApiUrl('/api/browser/state'), { cache: 'no-store' })
      if (!response.ok) return
      const body = (await response.json().catch(() => null)) as {
        tabs?: Array<{ id?: string; url?: string; title?: string; active?: boolean }>
        active?: { id?: string; url?: string; title?: string } | null
      } | null
      if (!body) return
      const matched =
        body.tabs?.find((item) => item.id === targetTabId) ??
        (body.active?.id === targetTabId ? body.active : null)
      if (!matched) return
      const nextUrl = matched.url?.trim()
      const nextTitle = matched.title?.trim()
      const cur = latestTabRef.current
      const patch: { url?: string; title?: string } = {}
      if (nextUrl && nextUrl !== 'about:blank' && nextUrl !== cur.url) {
        patch.url = nextUrl
      }
      if (nextTitle && nextTitle !== 'about:blank' && nextTitle !== cur.title) {
        patch.title = nextTitle
      }
      if (patch.url || patch.title) {
        callbacksRef.current.onSyncTabMeta(patch)
      }
    } catch {
      // Ignore transient state-sync failures.
    }
  }, [])

  const syncViewport = useCallback((force = false) => {
    const stage = stageRef.current
    if (!stage) return
    const rect = stage.getBoundingClientRect()
    const streamPrefs = resolveCdpStreamPrefs(activeSpaceSummary().isRemote)
    const vp = computeCdpViewportSize(rect, window.devicePixelRatio || 1, streamPrefs.maxDpr)
    if (!vp) return
    const currentTabId = activeCdpTabIdRef.current
    const key = `${currentTabId}:${vp.width}x${vp.height}@${vp.dpr}:${streamPrefs.format ?? 'png'}`
    if (!force && lastResizeKeyRef.current === key) return
    lastResizeKeyRef.current = key

    const ws = streamRef.current
    if (ws && ws.readyState === WebSocket.OPEN) {
      ws.send(
        JSON.stringify({
          type: 'resize',
          width: vp.width,
          height: vp.height,
          dpr: vp.dpr,
          mobile: false,
          ...(streamPrefs.format ? { format: streamPrefs.format, quality: streamPrefs.quality } : {}),
        }),
      )
    } else if (currentTabId) {
      void fetch(cdpApiUrl('/api/browser/resize'), {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({
          width: vp.width,
          height: vp.height,
          dpr: vp.dpr,
          mobile: false,
          tab_id: currentTabId,
        }),
      }).catch(() => {})
    }
  }, [])

  useImperativeHandle(
    ref,
    () => ({
      navigate: async (action) => {
        if (!activeCdpTabId) return
        setCdpError('')
        try {
          const response = await fetch(cdpApiUrl('/api/browser/navigate'), {
            method: 'POST',
            headers: { 'content-type': 'application/json' },
            body: JSON.stringify({ action, tab_id: activeCdpTabId }),
          })
          if (!response.ok) {
            const body = (await response.json().catch(() => null)) as { error?: string } | null
            setCdpError(body?.error || '导航请求失败')
            return
          }
          window.setTimeout(() => void syncCdpStateMeta(activeCdpTabId), 250)
        } catch {
          setCdpError('导航请求失败')
        }
      },
      retry: () => {
        setCdpError('')
        setRetrySeq((n) => n + 1)
      },
    }),
    [activeCdpTabId, syncCdpStateMeta],
  )

  // Open, activate, or navigate backing CDP tab when Apps tab or explicit navSeq changes.
  useEffect(() => {
    const sameTab = tab.tabId === lastTabIdRef.current
    const forceNavigate = sameTab && navSeq !== lastNavSeqRef.current
    lastTabIdRef.current = tab.tabId
    lastNavSeqRef.current = navSeq

    if (hidden) return
    let cancelled = false

    const openOrReopen = async (newTab: boolean) => {
      const targetUrl = latestTabRef.current.url
      const response = await fetch(cdpApiUrl('/api/browser/open'), {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ url: targetUrl, new_tab: newTab }),
      })
      const body = (await response.json().catch(() => null)) as {
        error?: string
        tab_id?: string
        url?: string
      } | null
      if (cancelled) return
      if (response.status === 503) {
        updateStatus('error')
        callbacksRef.current.onUnavailable503(
          body?.error || '服务端未检测到本机 Chromium/Chrome',
        )
        return
      }
      if (!response.ok || !body?.tab_id) {
        updateStatus('error')
        setCdpError(body?.error || '启动托管 Chromium 浏览器失败')
        return
      }
      lastResizeKeyRef.current = ''
      setActiveCdpTabId(body.tab_id)
      callbacksRef.current.onSyncTabMeta({
        cdpTabId: body.tab_id,
        ...(body.url && body.url !== latestTabRef.current.url ? { url: body.url } : {}),
      })
      if (
        activeCdpTabIdRef.current === body.tab_id &&
        streamRef.current?.readyState === WebSocket.OPEN
      ) {
        syncViewport(true)
      }
    }

    const syncTab = async () => {
      setCdpError('')
      updateStatus('connecting')
      const currentTab = latestTabRef.current
      if (!sameTab) {
        hasFirstFrameRef.current = false
        skippedMismatchFramesRef.current = 0
        setHasFirstFrame(false)
        setActiveCdpTabId('')
      }
      const action = resolveCdpTabSyncAction({
        cdpTabId: currentTab.cdpTabId,
        forceNavigate,
      })
      try {
        if (action === 'activate' && currentTab.cdpTabId) {
          const response = await fetch(
            cdpApiUrl(`/api/browser/tabs/${encodeURIComponent(currentTab.cdpTabId)}/activate`),
            { method: 'POST' },
          )
          if (cancelled) return
          if (response.ok) {
            lastResizeKeyRef.current = ''
            setActiveCdpTabId(currentTab.cdpTabId)
            void syncCdpStateMeta(currentTab.cdpTabId)
            if (
              activeCdpTabIdRef.current === currentTab.cdpTabId &&
              streamRef.current?.readyState === WebSocket.OPEN
            ) {
              syncViewport(true)
            }
            return
          }
          // Missing CDP tab (e.g. idle reap or server restart): transparently reopen it.
          await openOrReopen(true)
          return
        }

        if (action === 'navigate_in_place' && currentTab.cdpTabId) {
          await fetch(
            cdpApiUrl(`/api/browser/tabs/${encodeURIComponent(currentTab.cdpTabId)}/activate`),
            { method: 'POST' },
          ).catch(() => {})
          if (cancelled) return
          await openOrReopen(false)
          return
        }

        await openOrReopen(true)
      } catch {
        if (!cancelled) {
          updateStatus('error')
          setCdpError('连接托管浏览器服务失败')
        }
      }
    }

    void syncTab()
    return () => {
      cancelled = true
    }
  }, [hidden, navSeq, retrySeq, syncCdpStateMeta, syncViewport, tab.tabId, updateStatus])

  // WebSocket live screencast stream for the active CDP tab.
  useEffect(() => {
    if (hidden || !activeCdpTabId) {
      return
    }
    let disposed = false
    updateStatus('connecting')

    const ws = new WebSocket(cdpWsUrl('/api/browser/stream'))
    ws.binaryType = 'arraybuffer'
    streamRef.current = ws

    const paintNextFrame = (buffer: ArrayBuffer) => {
      if (disposed) return
      if (decodingFrameRef.current) {
        pendingFrameRef.current = buffer
        return
      }
      decodingFrameRef.current = true
      const head = new Uint8Array(buffer, 0, Math.min(4, buffer.byteLength))
      const mime = head[0] === 0x89 && head[1] === 0x50 ? 'image/png' : 'image/jpeg'
      const blob = new Blob([buffer], { type: mime })
      void createImageBitmap(blob)
        .then((bitmap) => {
          if (disposed) {
            bitmap.close()
            return
          }
          const stage = stageRef.current
          if (hasFirstFrameRef.current && stage) {
            const rect = stage.getBoundingClientRect()
            if (
              !shouldAcceptCdpFrameSize(bitmap, rect) &&
              skippedMismatchFramesRef.current < 3
            ) {
              skippedMismatchFramesRef.current += 1
              bitmap.close()
              return
            }
          }
          const canvas = canvasRef.current
          if (canvas) {
            if (canvas.width !== bitmap.width || canvas.height !== bitmap.height) {
              canvas.width = bitmap.width
              canvas.height = bitmap.height
            }
            const ctx = canvas.getContext('2d')
            if (ctx) {
              ctx.imageSmoothingEnabled = false
              ctx.drawImage(bitmap, 0, 0, canvas.width, canvas.height)
            }
          }
          bitmap.close()
          skippedMismatchFramesRef.current = 0
          hasFirstFrameRef.current = true
          setHasFirstFrame(true)
          setCdpError('')
          updateStatus('live')
        })
        .catch(() => {})
        .finally(() => {
          decodingFrameRef.current = false
          const queued = pendingFrameRef.current
          if (queued && !disposed) {
            pendingFrameRef.current = null
            paintNextFrame(queued)
          }
        })
    }

    ws.onopen = () => {
      if (disposed) return
      streamRetryRef.current = 0
      lastResizeKeyRef.current = ''
      requestAnimationFrame(() => syncViewport(true))
    }

    ws.onmessage = (event) => {
      if (disposed) return
      if (event.data instanceof ArrayBuffer) {
        paintNextFrame(event.data)
        return
      }
      if (typeof event.data !== 'string') return
      try {
        const msg = JSON.parse(event.data) as {
          type?: string
          width?: number
          height?: number
          dpr?: number
          message?: string
          action?: BrowserAgentActionEvent
        }
        if (msg.type === 'viewport' && msg.width && msg.height) {
          setViewport({
            width: msg.width,
            height: msg.height,
            dpr: msg.dpr || 1,
          })
        } else if (msg.type === 'agent_action' && msg.action) {
          const ev = msg.action
          setLatestAction(ev)
          setActionTrail((prev) => mergeActionTrail(prev, ev, 5))
          if (ev.status === 'awaiting_approval' && ev.approval_id) {
            setPendingApproval(ev)
          } else if (
            ev.status === 'approved' ||
            ev.status === 'rejected' ||
            ev.status === 'done'
          ) {
            setPendingApproval((cur) => {
              if (!cur) return null
              if (ev.approval_id && cur.approval_id !== ev.approval_id) return cur
              return null
            })
          }
        } else if (msg.type === 'resync') {
          if (resyncTimerRef.current !== null) window.clearTimeout(resyncTimerRef.current)
          resyncTimerRef.current = window.setTimeout(() => {
            resyncTimerRef.current = null
            void syncCdpStateMeta(activeCdpTabId)
          }, 200)
        } else if (msg.type === 'error' || msg.type === 'input_error') {
          setCdpError(msg.message || '托管浏览器连接中断')
          if (msg.type === 'error') updateStatus('error')
        }
      } catch {
        // Ignore malformed text frames.
      }
    }

    ws.onclose = () => {
      if (disposed) return
      if (streamRef.current === ws) streamRef.current = null
      const delay = computeCdpStreamReconnectDelayMs(streamRetryRef.current)
      streamRetryRef.current = Math.min(streamRetryRef.current + 1, 12)
      updateStatus('connecting')
      streamRetryTimerRef.current = window.setTimeout(() => {
        streamRetryTimerRef.current = null
        setStreamReconnectSeq((s) => s + 1)
      }, delay)
    }

    ws.onerror = () => {
      if (disposed) return
      // Keep status in 'connecting' while onclose schedules exponential-backoff recovery.
      updateStatus('connecting')
    }

    const handleOnline = () => {
      if (disposed) return
      if (!streamRef.current || streamRef.current.readyState === WebSocket.CLOSED) {
        if (streamRetryTimerRef.current !== null) {
          window.clearTimeout(streamRetryTimerRef.current)
          streamRetryTimerRef.current = null
        }
        streamRetryRef.current = 0
        setStreamReconnectSeq((s) => s + 1)
      }
    }
    window.addEventListener('online', handleOnline)

    return () => {
      disposed = true
      window.removeEventListener('online', handleOnline)
      if (streamRetryTimerRef.current !== null) {
        window.clearTimeout(streamRetryTimerRef.current)
        streamRetryTimerRef.current = null
      }
      if (resyncTimerRef.current !== null) {
        window.clearTimeout(resyncTimerRef.current)
        resyncTimerRef.current = null
      }
      decodingFrameRef.current = false
      pendingFrameRef.current = null
      cancelAnimationFrame(moveRafRef.current)
      cancelAnimationFrame(wheelRafRef.current)
      wheelAccumRef.current = null
      if (streamRef.current === ws) streamRef.current = null
      if (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING) {
        ws.close()
      }
    }
  }, [activeCdpTabId, hidden, streamReconnectSeq, syncCdpStateMeta, syncViewport, updateStatus])

  // Auto-fit Chromium viewport whenever the container size changes.
  useEffect(() => {
    if (hidden || !activeCdpTabId) return
    const stage = stageRef.current
    if (!stage) return
    const scheduleSync = () => {
      if (resizeTimerRef.current !== null) window.clearTimeout(resizeTimerRef.current)
      resizeTimerRef.current = window.setTimeout(() => {
        resizeTimerRef.current = null
        syncViewport(false)
      }, 80)
    }
    const ro = new ResizeObserver(scheduleSync)
    ro.observe(stage)
    window.addEventListener('resize', scheduleSync)
    return () => {
      if (resizeTimerRef.current !== null) {
        window.clearTimeout(resizeTimerRef.current)
        resizeTimerRef.current = null
      }
      ro.disconnect()
      window.removeEventListener('resize', scheduleSync)
    }
  }, [activeCdpTabId, hidden, syncViewport])

  const resolveCanvasPos = useCallback(
    (clientX: number, clientY: number) => {
      const canvas = canvasRef.current
      if (!canvas) return null
      return mapCdpCanvasCoords(
        clientX,
        clientY,
        canvas.getBoundingClientRect(),
        viewport.width,
        viewport.height,
      )
    },
    [viewport.height, viewport.width],
  )

  const handlePointerMove = (e: ReactPointerEvent<HTMLCanvasElement>) => {
    const pos = resolveCanvasPos(e.clientX, e.clientY)
    if (!pos) return
    latestMoveRef.current = { ...pos, buttons: e.buttons }
    if (moveRafRef.current) return
    moveRafRef.current = requestAnimationFrame(() => {
      moveRafRef.current = 0
      const pending = latestMoveRef.current
      if (pending) sendInput({ type: 'pointermove', ...pending })
    })
  }

  const handlePointerDown = (e: ReactPointerEvent<HTMLCanvasElement>) => {
    // Focus hidden textarea so Chinese/CJK IME composition works seamlessly over the canvas.
    if (imeInputRef.current) {
      imeInputRef.current.focus({ preventScroll: true })
    } else {
      e.currentTarget.focus({ preventScroll: true })
    }
    const pos = resolveCanvasPos(e.clientX, e.clientY)
    if (!pos) return
    try {
      e.currentTarget.setPointerCapture(e.pointerId)
    } catch {
      // Ignore synthetic events without pointer capture support.
    }
    sendInput({
      type: 'pointerdown',
      ...pos,
      button: mouseButtonName(e.button),
      buttons: e.buttons || 1,
      click_count: Math.max(1, Math.min(3, e.detail || 1)),
    })
  }

  const handlePointerUp = (e: ReactPointerEvent<HTMLCanvasElement>) => {
    try {
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId)
      }
    } catch {
      // Ignore release failures.
    }
    const pos = resolveCanvasPos(e.clientX, e.clientY)
    if (!pos) return
    sendInput({
      type: 'pointerup',
      ...pos,
      button: mouseButtonName(e.button),
      buttons: e.buttons,
      click_count: Math.max(1, Math.min(3, e.detail || 1)),
    })
  }

  const handleWheel = (e: ReactWheelEvent<HTMLCanvasElement>) => {
    e.preventDefault()
    const pos = resolveCanvasPos(e.clientX, e.clientY) ?? {
      x: viewport.width / 2,
      y: viewport.height / 2,
    }
    const prev = wheelAccumRef.current
    wheelAccumRef.current = {
      x: pos.x,
      y: pos.y,
      deltaX: (prev?.deltaX ?? 0) + e.deltaX,
      deltaY: (prev?.deltaY ?? 0) + e.deltaY,
    }
    if (wheelRafRef.current) return
    wheelRafRef.current = requestAnimationFrame(() => {
      wheelRafRef.current = 0
      const pending = wheelAccumRef.current
      wheelAccumRef.current = null
      if (pending) {
        sendInput({
          type: 'scroll',
          x: pending.x,
          y: pending.y,
          deltaX: pending.deltaX,
          deltaY: pending.deltaY,
        })
      }
    })
  }

  const handleKeyDownShared = (e: ReactKeyboardEvent<HTMLElement>) => {
    const native = e.nativeEvent as KeyboardEvent | undefined
    if (native?.isComposing || composingRef.current || e.key === 'Process' || e.keyCode === 229) {
      return
    }
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'v') {
      return
    }
    const combo = formatCdpKeyCombo(e)
    if (combo) {
      e.preventDefault()
      sendInput({ type: 'key', key: combo })
      return
    }
    if (
      e.currentTarget === canvasRef.current &&
      e.key.length === 1 &&
      !e.ctrlKey &&
      !e.metaKey &&
      !e.altKey
    ) {
      e.preventDefault()
      sendInput({ type: 'type', text: e.key })
    }
  }

  const handlePasteShared = (e: ReactClipboardEvent<HTMLElement>) => {
    const pasted = e.clipboardData.getData('text/plain')
    if (!pasted) return
    e.preventDefault()
    if (imeInputRef.current) imeInputRef.current.value = ''
    sendInput({ type: 'type', text: pasted })
  }

  const handleImeCompositionStart = () => {
    composingRef.current = true
  }

  const handleImeCompositionEnd = (e: ReactCompositionEvent<HTMLTextAreaElement>) => {
    composingRef.current = false
    const committed = e.data || e.currentTarget.value
    e.currentTarget.value = ''
    if (committed) {
      sendInput({ type: 'type', text: committed })
    }
  }

  const handleImeInput = (e: FormEvent<HTMLTextAreaElement>) => {
    if (composingRef.current) return
    const text = e.currentTarget.value
    e.currentTarget.value = ''
    if (text) {
      sendInput({ type: 'type', text })
    }
  }

  const handleResolveApproval = useCallback((approvalId: string, approved: boolean) => {
    setResolvingApprovalId(approvalId)
    void fetch(apiUrl(`/api/browser/approvals/${encodeURIComponent(approvalId)}`), {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ approved }),
    })
      .then((res) => {
        if (res.ok) {
          setPendingApproval((cur) => (cur?.approval_id === approvalId ? null : cur))
        }
      })
      .catch(() => {})
      .finally(() => {
        setResolvingApprovalId((cur) => (cur === approvalId ? null : cur))
      })
  }, [])

  return (
    <div ref={stageRef} className="relative h-full w-full overflow-hidden bg-background">
      {/* Hidden 1x1 IME proxy so Chinese/CJK composition works cleanly over the CDP canvas */}
      <textarea
        ref={imeInputRef}
        aria-hidden="true"
        tabIndex={-1}
        autoComplete="off"
        autoCapitalize="off"
        autoCorrect="off"
        spellCheck={false}
        onCompositionStart={handleImeCompositionStart}
        onCompositionEnd={handleImeCompositionEnd}
        onInput={handleImeInput}
        onKeyDown={handleKeyDownShared}
        onPaste={handlePasteShared}
        className="pointer-events-none absolute top-0 left-0 size-px resize-none opacity-0"
      />

      <canvas
        ref={canvasRef}
        tabIndex={0}
        aria-label={`${tab.title} 托管浏览器画面`}
        onContextMenu={(e) => e.preventDefault()}
        onPointerMove={handlePointerMove}
        onPointerDown={handlePointerDown}
        onPointerUp={handlePointerUp}
        onWheel={handleWheel}
        onKeyDown={handleKeyDownShared}
        onPaste={handlePasteShared}
        className="block h-full w-full bg-white outline-none"
      />

      <BrowserGhostHud
        viewport={viewport}
        latestAction={latestAction}
        actionTrail={actionTrail}
        pendingApproval={pendingApproval}
        leaseBanner={leaseBanner}
        resolvingApprovalId={resolvingApprovalId}
        onApprove={(id) => handleResolveApproval(id, true)}
        onReject={(id) => handleResolveApproval(id, false)}
        onRevokeLease={onRevokeLease}
      />

      {status === 'connecting' && !hasFirstFrame && !cdpError && (
        <div className="pointer-events-none absolute inset-0 flex flex-col items-center justify-center gap-2 bg-background/85 text-xs text-muted-foreground">
          <Loader2 className="size-5 animate-spin text-primary" />
          <span>正在启动托管 Chromium 内核加载 {tab.title}…</span>
        </div>
      )}

      {cdpError && (
        <div className="absolute inset-0 flex flex-col items-center justify-center gap-3 bg-background/95 px-6 text-center">
          <ShieldAlert className="size-6 text-amber-500" />
          <div className="space-y-1">
            <p className="text-sm font-medium text-foreground">托管浏览器加载异常</p>
            <p className="max-w-md text-xs leading-relaxed text-muted-foreground">{cdpError}</p>
          </div>
          <div className="flex flex-wrap items-center justify-center gap-2">
            <button
              type="button"
              onClick={() => {
                setCdpError('')
                setRetrySeq((n) => n + 1)
              }}
              className="inline-flex h-8 items-center gap-1.5 rounded-md bg-primary px-3 text-xs font-medium text-primary-foreground hover:bg-primary/90"
            >
              <RefreshCw size={13} />
              重试托管内核
            </button>
            <button
              type="button"
              onClick={onSwitchToIframe}
              className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-card px-3 text-xs font-medium text-foreground hover:bg-accent"
            >
              <Globe size={13} />
              改用直连 iframe
            </button>
            <button
              type="button"
              onClick={onOpenExternal}
              className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-card px-3 text-xs font-medium text-foreground hover:bg-accent"
            >
              <ExternalLink size={13} />
              外部打开
            </button>
          </div>
        </div>
      )}
    </div>
  )
})
