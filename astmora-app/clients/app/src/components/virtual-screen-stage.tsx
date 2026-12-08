import { AlertTriangle, Loader2, RefreshCw } from 'lucide-react'
import {
  forwardRef,
  useCallback,
  useEffect,
  useImperativeHandle,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type WheelEvent as ReactWheelEvent,
} from 'react'

import {
  isPhoneAsset,
  mapClientPointToScreen,
  normalizeVirtualSession,
  type AndroidVirtualSession,
  type DesktopControlState,
  type DesktopDisplayInfo,
  type MoraLinkScreenAsset,
} from '@/lib/virtual-screen-store'
import { websocketUrl } from '@/server-base'

export type VirtualScreenMeta = {
  assetId: string
  name: string
  kind: string
  platform: string
  screenWidth: number
  screenHeight: number
  imageWidth: number
  imageHeight: number
  display: unknown
  displayId: number | null
  source: string
}

export type VirtualScreenStatus = 'idle' | 'connecting' | 'live' | 'error'

export type VirtualScreenStageHandle = {
  sendInput: (payload: Record<string, unknown>) => void
  sendControl: (
    mode: 'human_takeover' | 'resume_agent' | 'release_inputs' | 'select_display',
    display?: string,
    reason?: string,
  ) => void
  refresh: () => void
  reconnect: () => void
  capturePngFile: () => Promise<File | undefined>
}

type ClickRipple = {
  id: number
  x: number
  y: number
  color: string
}

type PointerDownSnapshot = {
  pointerId: number
  clientX: number
  clientY: number
  button: number
  pt: { x: number; y: number } | null
}

function mouseButtonName(button: number): 'left' | 'right' | 'middle' {
  if (button === 2) return 'right'
  if (button === 1) return 'middle'
  return 'left'
}

function mapDesktopKeyName(key: string): string | null {
  switch (key) {
    case 'Enter':
      return 'Return'
    case 'Backspace':
      return 'BackSpace'
    case 'Escape':
      return 'Escape'
    case 'Tab':
      return 'Tab'
    case 'Delete':
      return 'Delete'
    case 'Insert':
      return 'Insert'
    case 'Home':
      return 'Home'
    case 'End':
      return 'End'
    case 'PageUp':
      return 'Prior'
    case 'PageDown':
      return 'Next'
    case 'ArrowUp':
      return 'Up'
    case 'ArrowDown':
      return 'Down'
    case 'ArrowLeft':
      return 'Left'
    case 'ArrowRight':
      return 'Right'
    case ' ':
      return 'space'
    default:
      if (/^F([1-9]|1[0-2])$/.test(key)) return key
      if (key.length === 1) return key.toLowerCase()
      return null
  }
}

export const VirtualScreenStage = forwardRef<
  VirtualScreenStageHandle,
  {
    asset: MoraLinkScreenAsset
    display: string
    displayId: number
    fps: number
    quality: number
    interactive: boolean
    active: boolean
    compact?: boolean
    onMetaChange?: (meta: VirtualScreenMeta | null) => void
    onControlChange?: (control: DesktopControlState | null, displays?: DesktopDisplayInfo[]) => void
    onVirtualSessionsChange?: (sessions: AndroidVirtualSession[]) => void
    onStatusChange?: (status: VirtualScreenStatus, message?: string) => void
  }
>(function VirtualScreenStage(
  {
    asset,
    display,
    displayId,
    fps,
    quality,
    interactive,
    active,
    compact = false,
    onMetaChange,
    onControlChange,
    onVirtualSessionsChange,
    onStatusChange,
  },
  ref,
) {
  const isPhone = isPhoneAsset(asset)
  const stageRef = useRef<HTMLDivElement | null>(null)
  const canvasRef = useRef<HTMLCanvasElement | null>(null)
  const wsRef = useRef<WebSocket | null>(null)
  const decodingFrameRef = useRef(false)
  const pendingFrameRef = useRef<ArrayBuffer | null>(null)
  const retryCountRef = useRef(0)
  const retryTimerRef = useRef<number | null>(null)
  const pointerDownRef = useRef<PointerDownSnapshot | null>(null)
  const lastTapRef = useRef<{ at: number; x: number; y: number }>({ at: 0, x: 0, y: 0 })
  const lastWheelAtRef = useRef(0)
  const rippleSeqRef = useRef(1)

  const [status, setStatus] = useState<VirtualScreenStatus>('idle')
  const [errorMessage, setErrorMessage] = useState('')
  const [inputError, setInputError] = useState('')
  const [reconnectSeq, setReconnectSeq] = useState(0)
  const [meta, setMeta] = useState<VirtualScreenMeta | null>(null)
  const [ripples, setRipples] = useState<ClickRipple[]>([])

  const latestPropsRef = useRef({
    display,
    displayId,
    fps,
    quality,
    isPhone,
    compact,
  })
  latestPropsRef.current = { display, displayId, fps, quality, isPhone, compact }

  const callbacksRef = useRef({
    onMetaChange,
    onControlChange,
    onVirtualSessionsChange,
    onStatusChange,
  })
  callbacksRef.current = {
    onMetaChange,
    onControlChange,
    onVirtualSessionsChange,
    onStatusChange,
  }

  const updateStatus = useCallback((next: VirtualScreenStatus, msg = '') => {
    setStatus(next)
    callbacksRef.current.onStatusChange?.(next, msg)
  }, [])

  const spawnRipple = useCallback((clientX: number, clientY: number, color = '#8b5cf6') => {
    const stage = stageRef.current
    if (!stage) return
    const rect = stage.getBoundingClientRect()
    const id = rippleSeqRef.current++
    const x = clientX - rect.left
    const y = clientY - rect.top
    setRipples((prev) => [...prev.slice(-4), { id, x, y, color }])
    window.setTimeout(() => {
      setRipples((prev) => prev.filter((item) => item.id !== id))
    }, 420)
  }, [])

  const sendWsJson = useCallback((msg: Record<string, unknown>) => {
    const ws = wsRef.current
    if (!ws || ws.readyState !== WebSocket.OPEN) return false
    ws.send(JSON.stringify(msg))
    return true
  }, [])

  useImperativeHandle(
    ref,
    () => ({
      sendInput: (payload) => {
        setInputError('')
        sendWsJson({ type: 'input', payload })
      },
      sendControl: (mode, targetDisplay, reason) => {
        setInputError('')
        sendWsJson({
          type: 'control',
          mode,
          ...(targetDisplay ? { display: targetDisplay } : {}),
          ...(reason ? { reason } : {}),
        })
      },
      refresh: () => {
        sendWsJson({ type: 'refresh' })
      },
      reconnect: () => {
        retryCountRef.current = 0
        setErrorMessage('')
        setReconnectSeq((s) => s + 1)
      },
      capturePngFile: async () => {
        const canvas = canvasRef.current
        if (!canvas || canvas.width <= 0 || canvas.height <= 0) return undefined
        return new Promise((resolve) => {
          canvas.toBlob(
            (blob) => {
              if (!blob) {
                resolve(undefined)
                return
              }
              const safeName = asset.name.replace(/[^a-zA-Z0-9_-]+/g, '-').toLowerCase() || 'screen'
              resolve(new File([blob], `virtual-screen-${safeName}-${Date.now()}.png`, { type: 'image/png' }))
            },
            'image/png',
          )
        })
      },
    }),
    [asset.name, sendWsJson],
  )

  // Live WebSocket stream lifecycle (reuses single socket across config changes).
  useEffect(() => {
    if (!active) {
      updateStatus('idle')
      return
    }
    let disposed = false
    setErrorMessage('')
    setInputError('')
    updateStatus('connecting')

    const initial = latestPropsRef.current
    const params = new URLSearchParams()
    if (initial.isPhone) {
      params.set('display_id', String(initial.displayId))
    } else if (initial.display && initial.display !== 'auto') {
      params.set('display', initial.display)
    }
    params.set('max_edge', String(initial.compact ? 960 : 1280))
    params.set('quality', String(initial.quality))
    params.set('fps', String(initial.fps))

    const ws = new WebSocket(
      websocketUrl(`/api/moralink/assets/${encodeURIComponent(asset.id)}/screen/stream?${params.toString()}`),
    )
    ws.binaryType = 'arraybuffer'
    wsRef.current = ws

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
          const canvas = canvasRef.current
          if (canvas) {
            if (canvas.width !== bitmap.width || canvas.height !== bitmap.height) {
              canvas.width = bitmap.width
              canvas.height = bitmap.height
            }
            const ctx = canvas.getContext('2d')
            if (ctx) {
              ctx.imageSmoothingEnabled = true
              ctx.drawImage(bitmap, 0, 0, canvas.width, canvas.height)
            }
          }
          setMeta((prev) => {
            if (prev && prev.screenWidth > 0 && prev.screenHeight > 0) return prev
            const fallback: VirtualScreenMeta = {
              assetId: asset.id,
              name: asset.name,
              kind: asset.kind,
              platform: asset.host_platform ?? '',
              screenWidth: bitmap.width,
              screenHeight: bitmap.height,
              imageWidth: bitmap.width,
              imageHeight: bitmap.height,
              display: null,
              displayId: initial.isPhone ? initial.displayId : null,
              source: '',
            }
            callbacksRef.current.onMetaChange?.(fallback)
            return fallback
          })
          bitmap.close()
          setErrorMessage('')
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
      retryCountRef.current = 0
      const cur = latestPropsRef.current
      ws.send(
        JSON.stringify({
          type: 'config',
          ...(cur.isPhone ? { display_id: cur.displayId } : { display: cur.display || 'auto' }),
          max_edge: cur.compact ? 960 : 1280,
          quality: cur.quality,
          fps: cur.fps,
        }),
      )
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
          assetId?: string
          name?: string
          kind?: string
          platform?: string
          screenWidth?: number
          screenHeight?: number
          imageWidth?: number
          imageHeight?: number
          display?: unknown
          displayId?: number | null
          source?: string
          controlState?: DesktopControlState | null
          displays?: DesktopDisplayInfo[]
          sessions?: unknown[]
          message?: string
        }
        if (msg.type === 'meta') {
          const nextMeta: VirtualScreenMeta = {
            assetId: msg.assetId || asset.id,
            name: msg.name || asset.name,
            kind: msg.kind || asset.kind,
            platform: msg.platform || asset.host_platform || '',
            screenWidth: Number(msg.screenWidth || 0),
            screenHeight: Number(msg.screenHeight || 0),
            imageWidth: Number(msg.imageWidth || 0),
            imageHeight: Number(msg.imageHeight || 0),
            display: msg.display ?? null,
            displayId: typeof msg.displayId === 'number' ? msg.displayId : null,
            source: msg.source || '',
          }
          setMeta((prev) => {
            const merged: VirtualScreenMeta = {
              ...nextMeta,
              screenWidth: nextMeta.screenWidth || prev?.screenWidth || 0,
              screenHeight: nextMeta.screenHeight || prev?.screenHeight || 0,
            }
            callbacksRef.current.onMetaChange?.(merged)
            return merged
          })
        } else if (msg.type === 'control') {
          callbacksRef.current.onControlChange?.(
            msg.controlState ?? null,
            Array.isArray(msg.displays) ? msg.displays : undefined,
          )
        } else if (msg.type === 'virtual_sessions') {
          const list = Array.isArray(msg.sessions)
            ? msg.sessions
                .map(normalizeVirtualSession)
                .filter((item): item is AndroidVirtualSession => item !== null)
            : []
          callbacksRef.current.onVirtualSessionsChange?.(list)
        } else if (msg.type === 'error') {
          const err = msg.message || '虚拟屏画面采集失败'
          setErrorMessage(err)
          updateStatus('error', err)
        } else if (msg.type === 'input_error') {
          const err = msg.message || '输入指令发送失败'
          setInputError(err)
          window.setTimeout(() => {
            setInputError((cur) => (cur === err ? '' : cur))
          }, 3500)
        }
      } catch {
        // Ignore malformed text frames.
      }
    }

    ws.onclose = () => {
      if (disposed) return
      if (wsRef.current === ws) wsRef.current = null
      if (retryCountRef.current < 5) {
        const delay = Math.min(8000, 700 * 2 ** retryCountRef.current)
        retryCountRef.current += 1
        updateStatus('connecting')
        retryTimerRef.current = window.setTimeout(() => {
          retryTimerRef.current = null
          setReconnectSeq((s) => s + 1)
        }, delay)
      } else {
        updateStatus('error', '虚拟屏连接已断开')
      }
    }

    ws.onerror = () => {
      if (disposed) return
      updateStatus('error', '虚拟屏连接异常')
    }

    return () => {
      disposed = true
      if (retryTimerRef.current !== null) {
        window.clearTimeout(retryTimerRef.current)
        retryTimerRef.current = null
      }
      decodingFrameRef.current = false
      pendingFrameRef.current = null
      if (wsRef.current === ws) wsRef.current = null
      if (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING) {
        ws.close()
      }
    }
  }, [active, asset.host_platform, asset.id, asset.kind, asset.name, reconnectSeq, updateStatus])

  // Hot-update stream display / quality / fps without tearing down the WebSocket.
  useEffect(() => {
    const ws = wsRef.current
    if (!active || !ws || ws.readyState !== WebSocket.OPEN) return
    ws.send(
      JSON.stringify({
        type: 'config',
        ...(isPhone ? { display_id: displayId } : { display: display || 'auto' }),
        max_edge: compact ? 960 : 1280,
        quality,
        fps,
      }),
    )
  }, [active, compact, display, displayId, fps, isPhone, quality])

  const screenWidth = meta?.screenWidth || (isPhone ? 1080 : 1920)
  const screenHeight = meta?.screenHeight || (isPhone ? 2400 : 1080)

  const resolveCanvasPoint = useCallback(
    (clientX: number, clientY: number) => {
      const canvas = canvasRef.current
      if (!canvas) return null
      return mapClientPointToScreen(
        clientX,
        clientY,
        canvas.getBoundingClientRect(),
        screenWidth,
        screenHeight,
      )
    },
    [screenHeight, screenWidth],
  )

  const handlePointerDown = (e: ReactPointerEvent<HTMLCanvasElement>) => {
    if (!interactive) return
    e.currentTarget.focus({ preventScroll: true })
    const pt = resolveCanvasPoint(e.clientX, e.clientY)
    pointerDownRef.current = {
      pointerId: e.pointerId,
      clientX: e.clientX,
      clientY: e.clientY,
      button: e.button,
      pt,
    }
    try {
      e.currentTarget.setPointerCapture(e.pointerId)
    } catch {
      // Ignore synthetic events without pointer capture support.
    }
  }

  const handlePointerUp = (e: ReactPointerEvent<HTMLCanvasElement>) => {
    const down = pointerDownRef.current
    pointerDownRef.current = null
    try {
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId)
      }
    } catch {
      // Ignore release errors.
    }
    if (!interactive || !down) return
    const endPt = resolveCanvasPoint(e.clientX, e.clientY)
    const dist = Math.hypot(e.clientX - down.clientX, e.clientY - down.clientY)

    if (dist > 10 && down.pt && endPt) {
      if (isPhone) {
        sendWsJson({
          type: 'input',
          payload: {
            operation: 'swipe',
            x: down.pt.x,
            y: down.pt.y,
            x2: endPt.x,
            y2: endPt.y,
          },
        })
      } else {
        sendWsJson({
          type: 'input',
          payload: {
            kind: 'drag',
            x: down.pt.x,
            y: down.pt.y,
            x2: endPt.x,
            y2: endPt.y,
            button: mouseButtonName(down.button),
          },
        })
      }
      spawnRipple(e.clientX, e.clientY, '#3b82f6')
      return
    }

    if (!endPt) return
    const now = Date.now()
    const isDouble =
      down.button === 0 &&
      now - lastTapRef.current.at < 320 &&
      Math.hypot(e.clientX - lastTapRef.current.x, e.clientY - lastTapRef.current.y) < 12
    lastTapRef.current = { at: now, x: e.clientX, y: e.clientY }

    if (isPhone) {
      sendWsJson({
        type: 'input',
        payload: {
          operation: 'tap',
          x: endPt.x,
          y: endPt.y,
        },
      })
    } else {
      const btn = mouseButtonName(down.button)
      sendWsJson({
        type: 'input',
        payload: {
          kind: 'mouse',
          action: isDouble && btn === 'left' ? 'double' : 'click',
          button: btn,
          x: endPt.x,
          y: endPt.y,
        },
      })
    }
    spawnRipple(e.clientX, e.clientY, down.button === 2 ? '#f59e0b' : '#8b5cf6')
  }

  const handlePointerCancel = (e: ReactPointerEvent<HTMLCanvasElement>) => {
    pointerDownRef.current = null
    try {
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId)
      }
    } catch {
      // Ignore.
    }
  }

  const handleWheel = (e: ReactWheelEvent<HTMLCanvasElement>) => {
    if (!interactive) return
    if (Math.abs(e.deltaY) < 4) return
    const now = Date.now()
    if (now - lastWheelAtRef.current < 140) return
    lastWheelAtRef.current = now
    const pt = resolveCanvasPoint(e.clientX, e.clientY)
    if (!pt) return
    if (isPhone) {
      sendWsJson({
        type: 'input',
        payload: {
          operation: 'scroll',
          direction: e.deltaY > 0 ? 'down' : 'up',
        },
      })
    } else {
      sendWsJson({
        type: 'input',
        payload: {
          kind: 'mouse',
          action: 'scroll',
          x: pt.x,
          y: pt.y,
          dy: e.deltaY > 0 ? -3 : 3,
        },
      })
    }
  }

  const handleKeyDown = (e: ReactKeyboardEvent<HTMLCanvasElement>) => {
    if (!interactive) return
    const target = e.target as HTMLElement | null
    if (target && (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable)) {
      return
    }
    if (e.key === 'Shift' || e.key === 'Control' || e.key === 'Alt' || e.key === 'Meta') {
      return
    }
    e.preventDefault()

    if (isPhone) {
      if (e.key === 'Escape') {
        sendWsJson({ type: 'input', payload: { operation: 'key', key: 'back' } })
      } else if (e.key === 'Enter') {
        sendWsJson({ type: 'input', payload: { operation: 'key', key: 'enter' } })
      } else if (e.key === 'Backspace') {
        sendWsJson({ type: 'input', payload: { operation: 'key', key: 'del' } })
      } else if (!e.ctrlKey && !e.altKey && !e.metaKey && e.key.length === 1) {
        sendWsJson({ type: 'input', payload: { operation: 'type', text: e.key, submit: false } })
      }
      return
    }

    const mapped = mapDesktopKeyName(e.key)
    const hasModifier = e.ctrlKey || e.altKey || e.metaKey
    if (!hasModifier && e.key.length === 1) {
      sendWsJson({
        type: 'input',
        payload: { kind: 'text', text: e.key, submit: false },
      })
      return
    }
    if (!mapped) return
    const parts: string[] = []
    if (e.ctrlKey) parts.push('ctrl')
    if (e.altKey) parts.push('alt')
    if (e.shiftKey && mapped.length === 1) parts.push('shift')
    if (e.metaKey) parts.push('super')
    parts.push(mapped)
    sendWsJson({
      type: 'input',
      payload: {
        kind: parts.length > 1 ? 'hotkey' : 'key',
        key: parts.join('+'),
      },
    })
  }

  return (
    <div
      ref={stageRef}
      className="relative flex min-h-0 flex-1 items-center justify-center overflow-hidden bg-zinc-950 select-none"
    >
      <canvas
        ref={canvasRef}
        tabIndex={0}
        aria-label={`${asset.name} 虚拟屏画布`}
        onContextMenu={(e) => e.preventDefault()}
        onPointerDown={handlePointerDown}
        onPointerUp={handlePointerUp}
        onPointerCancel={handlePointerCancel}
        onWheel={handleWheel}
        onKeyDown={handleKeyDown}
        style={{ aspectRatio: `${screenWidth} / ${screenHeight}` }}
        className={`block max-h-full max-w-full object-contain outline-none ${
          interactive ? 'cursor-crosshair touch-none' : 'cursor-default'
        }`}
      />

      {ripples.map((r) => (
        <span
          key={r.id}
          aria-hidden
          style={{ left: r.x, top: r.y, borderColor: r.color }}
          className="pointer-events-none absolute size-6 -translate-x-1/2 -translate-y-1/2 animate-ping rounded-full border-2 opacity-80"
        />
      ))}

      {status === 'connecting' && !meta?.imageWidth && (
        <div className="pointer-events-none absolute inset-0 flex flex-col items-center justify-center gap-2 bg-zinc-950/75 text-xs text-zinc-300">
          <Loader2 className="size-5 animate-spin text-primary" />
          <span>正在连接 {asset.name} 虚拟屏…</span>
        </div>
      )}

      {status === 'error' && errorMessage && (
        <div className="absolute inset-0 flex flex-col items-center justify-center gap-2.5 bg-zinc-950/85 px-4 text-center">
          <AlertTriangle className="size-5 text-amber-400" />
          <p className="max-w-xs text-xs leading-relaxed text-zinc-200">{errorMessage}</p>
          <button
            type="button"
            onClick={() => {
              retryCountRef.current = 0
              setErrorMessage('')
              setReconnectSeq((s) => s + 1)
            }}
            className="inline-flex items-center gap-1.5 rounded-md border border-zinc-700 bg-zinc-800 px-2.5 py-1 text-xs font-medium text-zinc-100 hover:bg-zinc-700"
          >
            <RefreshCw size={12} />
            重新连接
          </button>
        </div>
      )}

      {inputError && (
        <div className="pointer-events-none absolute inset-x-3 bottom-2 flex justify-center">
          <div className="rounded-md border border-amber-500/40 bg-zinc-900/95 px-2.5 py-1 text-[11px] text-amber-200 shadow-lg">
            {inputError}
          </div>
        </div>
      )}
    </div>
  )
})
