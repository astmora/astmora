import { forwardRef, useEffect, useImperativeHandle, useRef } from 'react'

import type { VirtualScreenFitMode } from '@/components/virtual-screen-stage'

export type AiGesturePayload = {
  id?: string
  device_id?: string
  display_id?: number
  kind:
    | 'tap'
    | 'long_press'
    | 'swipe'
    | 'type'
    | 'key'
    | 'move'
    | 'point'
    | 'circle'
    | 'arrow'
    | 'highlight'
    | 'clear'
    | string
  x?: number | null
  y?: number | null
  x2?: number | null
  y2?: number | null
  radius?: number | null
  width?: number | null
  height?: number | null
  normalized?: boolean
  duration_ms?: number | null
  ttl_ms?: number | null
  color?: string | null
  dry_run?: boolean
  label?: string
}

export type OverlayDrawPayload = AiGesturePayload

export type AiGestureOverlayHandle = {
  pushGesture: (payload: AiGesturePayload) => void
  clear: () => void
}

type ActiveGesture = {
  id: number
  kind: 'tap' | 'long_press' | 'swipe' | 'type' | 'key' | 'point' | 'circle' | 'arrow' | 'highlight'
  nx1: number
  ny1: number
  nx2: number
  ny2: number
  radiusNorm: number
  widthNorm: number
  heightNorm: number
  dryRun: boolean
  label: string
  accent: string
  startMs: number
  gestureMs: number
  totalMs: number
}

type VirtualCursor = {
  nx: number
  ny: number
  updatedAt: number
}

export function clamp01(v: number): number {
  if (!Number.isFinite(v)) return 0.5
  return Math.max(0, Math.min(1, v))
}

export function smoothstep(edge0: number, edge1: number, x: number): number {
  const t = Math.max(0, Math.min(1, (x - edge0) / Math.max(1e-5, edge1 - edge0)))
  return t * t * (3 - 2 * t)
}

function resolveMediaContentBox(
  stageRect: DOMRect,
  mediaRect: DOMRect,
  screenWidth: number,
  screenHeight: number,
  fitMode: VirtualScreenFitMode,
): { ox: number; oy: number; vw: number; vh: number } {
  const relLeft = mediaRect.left - stageRect.left
  const relTop = mediaRect.top - stageRect.top
  const mw = Math.max(1, mediaRect.width)
  const mh = Math.max(1, mediaRect.height)
  if (fitMode === 'stretch' || screenWidth <= 0 || screenHeight <= 0) {
    return { ox: relLeft, oy: relTop, vw: mw, vh: mh }
  }
  const mediaAspect = mw / mh
  const screenAspect = screenWidth / screenHeight
  if (fitMode === 'contain') {
    if (screenAspect > mediaAspect) {
      const vh = mw / screenAspect
      return { ox: relLeft, oy: relTop + (mh - vh) / 2, vw: mw, vh }
    }
    const vw = mh * screenAspect
    return { ox: relLeft + (mw - vw) / 2, oy: relTop, vw, vh: mh }
  }
  // cover
  if (screenAspect > mediaAspect) {
    const vw = mh * screenAspect
    return { ox: relLeft + (mw - vw) / 2, oy: relTop, vw, vh: mh }
  }
  const vh = mw / screenAspect
  return { ox: relLeft, oy: relTop + (mh - vh) / 2, vw: mw, vh }
}

function drawRoundedRectPath(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  w: number,
  h: number,
  r: number,
) {
  const rad = Math.min(r, w / 2, h / 2)
  ctx.beginPath()
  ctx.moveTo(x + rad, y)
  ctx.arcTo(x + w, y, x + w, y + h, rad)
  ctx.arcTo(x + w, y + h, x, y + h, rad)
  ctx.arcTo(x, y + h, x, y, rad)
  ctx.arcTo(x, y, x + w, y, rad)
  ctx.closePath()
}

export function drawMicroPill(
  ctx: CanvasRenderingContext2D,
  label: string,
  cx: number,
  cy: number,
  cw: number,
  ch: number,
  alpha: number,
  accentHex: string,
) {
  if (!label.trim() || alpha <= 0.02) return
  ctx.save()
  ctx.globalAlpha = Math.max(0, Math.min(1, alpha))
  ctx.font = '600 11px ui-sans-serif, system-ui, -apple-system, sans-serif'
  const metrics = ctx.measureText(label)
  const padX = 10
  const pillW = Math.min(cw - 16, Math.ceil(metrics.width) + padX * 2)
  const pillH = 22
  const left = Math.max(8, Math.min(cw - pillW - 8, cx - pillW / 2))
  const top = Math.max(8, Math.min(ch - pillH - 8, cy - pillH / 2))

  ctx.shadowColor = 'rgba(0, 0, 0, 0.45)'
  ctx.shadowBlur = 10
  ctx.shadowOffsetY = 2
  drawRoundedRectPath(ctx, left, top, pillW, pillH, pillH / 2)
  ctx.fillStyle = 'rgba(11, 16, 27, 0.88)'
  ctx.fill()
  ctx.shadowBlur = 0
  ctx.shadowOffsetY = 0
  ctx.lineWidth = 1.2
  ctx.strokeStyle = accentHex
  ctx.stroke()

  ctx.fillStyle = '#f8fafc'
  ctx.textAlign = 'center'
  ctx.textBaseline = 'middle'
  ctx.fillText(label, left + pillW / 2, top + pillH / 2 + 0.5, pillW - padX * 1.4)
  ctx.restore()
}

export type LiveGuideDrawInput = {
  kind: 'point' | 'circle' | 'arrow' | 'highlight'
  nx1: number
  ny1: number
  nx2: number
  ny2: number
  radiusNorm: number
  widthNorm: number
  heightNorm: number
  label: string
  accent: string
  dryRun: boolean
}

export function drawGuideAnnotation(
  ctx: CanvasRenderingContext2D,
  ev: LiveGuideDrawInput,
  ox: number,
  oy: number,
  vw: number,
  vh: number,
  cw: number,
  ch: number,
  elapsed: number,
  totalMs: number,
) {
  const t = Math.min(1, Math.max(0, elapsed / Math.max(1, totalMs)))
  const fade = 1 - smoothstep(0.76, 1.0, t)
  const pulse = 0.5 + 0.5 * Math.sin(elapsed * 0.008)
  const accent = ev.accent || (ev.dryRun ? '#f59e0b' : '#10b981')

  if (ev.kind === 'point') {
    const cx = ox + ev.nx1 * vw
    const cy = oy + ev.ny1 * vh
    ctx.save()
    ctx.globalAlpha = fade
    if (ev.dryRun) ctx.setLineDash([5, 4])

    // Pulsing outer beacon
    ctx.strokeStyle = accent
    ctx.lineWidth = 2.4
    ctx.beginPath()
    ctx.arc(cx, cy, 14 + 10 * pulse, 0, Math.PI * 2)
    ctx.stroke()

    ctx.setLineDash([])
    ctx.fillStyle = accent
    ctx.beginPath()
    ctx.arc(cx, cy, 6.5, 0, Math.PI * 2)
    ctx.fill()
    ctx.fillStyle = '#ffffff'
    ctx.beginPath()
    ctx.arc(cx, cy, 2.8, 0, Math.PI * 2)
    ctx.fill()
    ctx.restore()

    if (ev.label) {
      drawMicroPill(ctx, ev.label, cx, cy - 30, cw, ch, fade, accent)
    }
  } else if (ev.kind === 'circle') {
    const cx = ox + ev.nx1 * vw
    const cy = oy + ev.ny1 * vh
    const r = Math.max(18, ev.radiusNorm * Math.min(vw, vh))
    ctx.save()
    ctx.globalAlpha = fade
    if (ev.dryRun) ctx.setLineDash([7, 5])
    ctx.shadowColor = accent
    ctx.shadowBlur = 12
    ctx.strokeStyle = accent
    ctx.lineWidth = 3
    ctx.beginPath()
    ctx.arc(cx, cy, r + 3 * pulse, 0, Math.PI * 2)
    ctx.stroke()

    ctx.shadowBlur = 0
    ctx.fillStyle = accent
    ctx.globalAlpha = fade * 0.1
    ctx.fill()
    ctx.restore()

    if (ev.label) {
      drawMicroPill(ctx, ev.label, cx, cy - r - 18, cw, ch, fade, accent)
    }
  } else if (ev.kind === 'arrow') {
    const x1 = ox + ev.nx1 * vw
    const y1 = oy + ev.ny1 * vh
    const x2 = ox + ev.nx2 * vw
    const y2 = oy + ev.ny2 * vh
    const prog = Math.min(1, elapsed / 320)
    const hx = x1 + (x2 - x1) * prog
    const hy = y1 + (y2 - y1) * prog

    ctx.save()
    ctx.globalAlpha = fade
    if (ev.dryRun) ctx.setLineDash([7, 5])
    ctx.shadowColor = accent
    ctx.shadowBlur = 10
    ctx.strokeStyle = accent
    ctx.lineWidth = 3.5
    ctx.lineCap = 'round'
    ctx.beginPath()
    ctx.moveTo(x1, y1)
    ctx.lineTo(hx, hy)
    ctx.stroke()

    ctx.setLineDash([])
    const angle = Math.atan2(y2 - y1, x2 - x1)
    const headLen = 13
    ctx.beginPath()
    ctx.moveTo(hx - headLen * Math.cos(angle - Math.PI / 6), hy - headLen * Math.sin(angle - Math.PI / 6))
    ctx.lineTo(hx, hy)
    ctx.lineTo(hx - headLen * Math.cos(angle + Math.PI / 6), hy - headLen * Math.sin(angle + Math.PI / 6))
    ctx.stroke()
    ctx.restore()

    if (ev.label) {
      drawMicroPill(ctx, ev.label, (x1 + x2) / 2, Math.min(y1, y2) - 22, cw, ch, fade, accent)
    }
  } else if (ev.kind === 'highlight') {
    const bx = ox + ev.nx1 * vw
    const by = oy + ev.ny1 * vh
    const bw = Math.max(24, ev.widthNorm * vw)
    const bh = Math.max(20, ev.heightNorm * vh)

    ctx.save()
    ctx.globalAlpha = fade * 0.14
    ctx.fillStyle = accent
    drawRoundedRectPath(ctx, bx, by, bw, bh, 8)
    ctx.fill()

    ctx.globalAlpha = fade
    if (ev.dryRun) ctx.setLineDash([7, 5])
    ctx.strokeStyle = accent
    ctx.lineWidth = 2.4
    drawRoundedRectPath(ctx, bx, by, bw, bh, 8)
    ctx.stroke()

    // Crisp corner brackets
    ctx.setLineDash([])
    ctx.lineWidth = 3.2
    const cLen = Math.min(14, bw * 0.25, bh * 0.25)
    const corners: Array<[number, number, number, number]> = [
      [bx, by, 1, 1],
      [bx + bw, by, -1, 1],
      [bx, by + bh, 1, -1],
      [bx + bw, by + bh, -1, -1],
    ]
    for (const [cx, cy, sx, sy] of corners) {
      ctx.beginPath()
      ctx.moveTo(cx + sx * cLen, cy)
      ctx.lineTo(cx, cy)
      ctx.lineTo(cx, cy + sy * cLen)
      ctx.stroke()
    }
    ctx.restore()

    if (ev.label) {
      drawMicroPill(ctx, ev.label, bx + bw / 2, by - 16, cw, ch, fade, accent)
    }
  }
}

/**
 * 60fps vector canvas overlay rendering AI agent click ripples, long-press charge rings,
 * comet swipe trails, input/key pills, and luminous AI cursor feedback right on top of
 * the remote screen stream.
 */
export const AiGestureOverlay = forwardRef<
  AiGestureOverlayHandle,
  {
    stageRef: React.RefObject<HTMLDivElement | null>
    getMediaEl: () => HTMLElement | null
    screenWidth: number
    screenHeight: number
    fitMode: VirtualScreenFitMode
  }
>(function AiGestureOverlay({ stageRef, getMediaEl, screenWidth, screenHeight, fitMode }, ref) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null)
  const gesturesRef = useRef<ActiveGesture[]>([])
  const cursorRef = useRef<VirtualCursor | null>(null)
  const seqRef = useRef(1)
  const rafRef = useRef<number | null>(null)
  const dimsRef = useRef({ screenWidth, screenHeight, fitMode })
  dimsRef.current = { screenWidth, screenHeight, fitMode }

  const scheduleDraw = () => {
    if (rafRef.current !== null) return
    const tick = () => {
      rafRef.current = null
      const canvas = canvasRef.current
      const stage = stageRef.current
      if (!canvas || !stage) return

      const stageRect = stage.getBoundingClientRect()
      const cw = Math.max(1, Math.round(stageRect.width))
      const ch = Math.max(1, Math.round(stageRect.height))
      const dpr = Math.min(2, window.devicePixelRatio || 1)
      if (canvas.width !== Math.round(cw * dpr) || canvas.height !== Math.round(ch * dpr)) {
        canvas.width = Math.round(cw * dpr)
        canvas.height = Math.round(ch * dpr)
      }

      const ctx = canvas.getContext('2d')
      if (!ctx) return
      ctx.save()
      ctx.scale(dpr, dpr)
      ctx.clearRect(0, 0, cw, ch)

      const mediaEl = getMediaEl()
      const mediaRect = mediaEl ? mediaEl.getBoundingClientRect() : stageRect
      const { ox, oy, vw, vh } = resolveMediaContentBox(
        stageRect,
        mediaRect,
        dimsRef.current.screenWidth,
        dimsRef.current.screenHeight,
        dimsRef.current.fitMode,
      )

      const now = performance.now()
      let anyAlive = false

      // 1. Luminous AI virtual cursor orb (for desktop move/click tracking)
      const cursor = cursorRef.current
      if (cursor) {
        const age = now - cursor.updatedAt
        if (age < 1600) {
          anyAlive = true
          const fade = 1 - smoothstep(900, 1600, age)
          const cx = ox + cursor.nx * vw
          const cy = oy + cursor.ny * vh
          ctx.save()
          ctx.globalAlpha = fade
          const grad = ctx.createRadialGradient(cx, cy, 1, cx, cy, 18)
          grad.addColorStop(0, 'rgba(56, 189, 248, 0.7)')
          grad.addColorStop(1, 'rgba(56, 189, 248, 0)')
          ctx.fillStyle = grad
          ctx.beginPath()
          ctx.arc(cx, cy, 18, 0, Math.PI * 2)
          ctx.fill()
          ctx.fillStyle = '#38bdf8'
          ctx.beginPath()
          ctx.arc(cx, cy, 5, 0, Math.PI * 2)
          ctx.fill()
          ctx.fillStyle = '#ffffff'
          ctx.beginPath()
          ctx.arc(cx, cy, 2.3, 0, Math.PI * 2)
          ctx.fill()
          ctx.restore()
        } else {
          cursorRef.current = null
        }
      }

      // 2. Active gestures (dual ripples, long-press arc, comet swipe, type/key pills)
      const remaining: ActiveGesture[] = []
      for (const ev of gesturesRef.current) {
        const elapsed = now - ev.startMs
        if (elapsed >= ev.totalMs) continue
        remaining.push(ev)
        anyAlive = true

        const t = elapsed / ev.totalMs
        const fade = 1 - smoothstep(0.4, 1.0, t)

        if (ev.kind === 'tap') {
          const cx = ox + ev.nx1 * vw
          const cy = oy + ev.ny1 * vh

          // Soft ambient halo
          ctx.save()
          ctx.globalAlpha = fade * 0.34
          ctx.fillStyle = ev.accent
          ctx.beginPath()
          ctx.arc(cx, cy, 16 * (0.85 + 0.35 * t), 0, Math.PI * 2)
          ctx.fill()
          ctx.restore()

          // Primary expanding cyan ripple ring
          const r1Prog = Math.min(1, t * 1.25)
          const r1Ease = 1 - (1 - r1Prog) * (1 - r1Prog)
          ctx.save()
          ctx.globalAlpha = (1 - r1Prog) * 0.96
          ctx.strokeStyle = ev.accent
          ctx.lineWidth = 2.6 * (1 - 0.35 * r1Prog)
          ctx.beginPath()
          ctx.arc(cx, cy, 8 + 28 * r1Ease, 0, Math.PI * 2)
          ctx.stroke()
          ctx.restore()

          // Secondary staggered ripple ring
          if (t > 0.16) {
            const r2Prog = Math.min(1, (t - 0.16) / 0.84)
            const r2Ease = 1 - (1 - r2Prog) * (1 - r2Prog)
            ctx.save()
            ctx.globalAlpha = (1 - r2Prog) * 0.78
            ctx.strokeStyle = '#7dd3fc'
            ctx.lineWidth = 1.8
            ctx.beginPath()
            ctx.arc(cx, cy, 7 + 36 * r2Ease, 0, Math.PI * 2)
            ctx.stroke()
            ctx.restore()
          }

          // White-core luminous fingertip dot
          const coreFade = 1 - smoothstep(0.55, 1.0, t)
          ctx.save()
          ctx.globalAlpha = coreFade
          ctx.fillStyle = ev.accent
          ctx.beginPath()
          ctx.arc(cx, cy, 6, 0, Math.PI * 2)
          ctx.fill()
          ctx.fillStyle = '#ffffff'
          ctx.beginPath()
          ctx.arc(cx, cy, 2.8, 0, Math.PI * 2)
          ctx.fill()
          ctx.restore()

          if (ev.label) {
            drawMicroPill(ctx, ev.label, cx, cy - 28, cw, ch, fade, ev.accent)
          }
        } else if (ev.kind === 'long_press') {
          const cx = ox + ev.nx1 * vw
          const cy = oy + ev.ny1 * vh
          const charge = Math.min(1, elapsed / ev.gestureMs)

          // 360° charging arc
          ctx.save()
          ctx.globalAlpha = fade * 0.95
          ctx.strokeStyle = '#a855f7'
          ctx.lineWidth = 3.2
          ctx.lineCap = 'round'
          ctx.beginPath()
          ctx.arc(cx, cy, 20, -Math.PI / 2, -Math.PI / 2 + Math.PI * 2 * charge)
          ctx.stroke()
          ctx.restore()

          // Expanding ripple after charge
          const ringP = Math.min(1, t * 1.1)
          ctx.save()
          ctx.globalAlpha = (1 - ringP) * 0.8
          ctx.strokeStyle = '#c084fc'
          ctx.lineWidth = 2
          ctx.beginPath()
          ctx.arc(cx, cy, 12 + 32 * ringP, 0, Math.PI * 2)
          ctx.stroke()
          ctx.restore()

          ctx.save()
          ctx.globalAlpha = fade
          ctx.fillStyle = '#a855f7'
          ctx.beginPath()
          ctx.arc(cx, cy, 6, 0, Math.PI * 2)
          ctx.fill()
          ctx.fillStyle = '#ffffff'
          ctx.beginPath()
          ctx.arc(cx, cy, 2.6, 0, Math.PI * 2)
          ctx.fill()
          ctx.restore()

          if (ev.label) {
            drawMicroPill(ctx, ev.label, cx, cy - 32, cw, ch, fade, '#a855f7')
          }
        } else if (ev.kind === 'swipe') {
          const x1 = ox + ev.nx1 * vw
          const y1 = oy + ev.ny1 * vh
          const x2 = ox + ev.nx2 * vw
          const y2 = oy + ev.ny2 * vh
          const moveProg = Math.min(1, elapsed / ev.gestureMs)
          const eased = 1 - Math.pow(1 - moveProg, 2.2)
          const hx = x1 + (x2 - x1) * eased
          const hy = y1 + (y2 - y1) * eased
          const trailFade = 1 - smoothstep(0.45, 1.0, t)

          // Glowing comet gradient trail
          ctx.save()
          ctx.globalAlpha = trailFade * 0.92
          const grad = ctx.createLinearGradient(x1, y1, hx, hy)
          grad.addColorStop(0, 'rgba(56, 189, 248, 0.08)')
          grad.addColorStop(0.55, 'rgba(56, 189, 248, 0.55)')
          grad.addColorStop(1, 'rgba(125, 211, 252, 0.98)')
          ctx.strokeStyle = grad
          ctx.lineWidth = 5.5
          ctx.lineCap = 'round'
          ctx.beginPath()
          ctx.moveTo(x1, y1)
          ctx.lineTo(hx, hy)
          ctx.stroke()

          // Endpoint arrowhead
          const angle = Math.atan2(y2 - y1, x2 - x1)
          const headLen = 10
          ctx.strokeStyle = '#e0f2fe'
          ctx.lineWidth = 2.2
          ctx.beginPath()
          ctx.moveTo(hx - headLen * Math.cos(angle - Math.PI / 6), hy - headLen * Math.sin(angle - Math.PI / 6))
          ctx.lineTo(hx, hy)
          ctx.lineTo(hx - headLen * Math.cos(angle + Math.PI / 6), hy - headLen * Math.sin(angle + Math.PI / 6))
          ctx.stroke()

          // Live sliding luminous orb
          ctx.fillStyle = 'rgba(56, 189, 248, 0.35)'
          ctx.beginPath()
          ctx.arc(hx, hy, 14, 0, Math.PI * 2)
          ctx.fill()
          ctx.fillStyle = '#38bdf8'
          ctx.beginPath()
          ctx.arc(hx, hy, 6.2, 0, Math.PI * 2)
          ctx.fill()
          ctx.fillStyle = '#ffffff'
          ctx.beginPath()
          ctx.arc(hx, hy, 3, 0, Math.PI * 2)
          ctx.fill()
          ctx.restore()

          if (ev.label) {
            drawMicroPill(ctx, ev.label, (x1 + x2) / 2, Math.min(y1, y2) - 24, cw, ch, trailFade, '#38bdf8')
          }
        } else if (ev.kind === 'type' || ev.kind === 'key') {
          const cx = ev.kind === 'type' ? ox + ev.nx1 * vw : cw / 2
          const cy = ev.kind === 'type' ? oy + ev.ny1 * vh : ch - 46
          drawMicroPill(ctx, ev.label, cx, cy, cw, ch, fade, '#22d3ee')
        } else if (
          ev.kind === 'point' ||
          ev.kind === 'circle' ||
          ev.kind === 'arrow' ||
          ev.kind === 'highlight'
        ) {
          drawGuideAnnotation(ctx, { ...ev, kind: ev.kind }, ox, oy, vw, vh, cw, ch, elapsed, ev.totalMs)
        }
      }
      gesturesRef.current = remaining
      ctx.restore()

      if (anyAlive) {
        rafRef.current = window.requestAnimationFrame(tick)
      }
    }
    rafRef.current = window.requestAnimationFrame(tick)
  }

  useImperativeHandle(ref, () => ({
    pushGesture: (payload) => {
      const { screenWidth: sw, screenHeight: sh } = dimsRef.current
      const normX = (v?: number | null, fallback = 0.5) => {
        if (typeof v !== 'number' || !Number.isFinite(v)) return fallback
        if (payload.normalized || (v >= 0 && v <= 1 && sw > 10)) return clamp01(v)
        return clamp01(v / Math.max(1, sw))
      }
      const normY = (v?: number | null, fallback = 0.5) => {
        if (typeof v !== 'number' || !Number.isFinite(v)) return fallback
        if (payload.normalized || (v >= 0 && v <= 1 && sh > 10)) return clamp01(v)
        return clamp01(v / Math.max(1, sh))
      }

      const now = performance.now()
      const kind = payload.kind

      if (kind === 'clear') {
        gesturesRef.current = gesturesRef.current.filter(
          (g) => g.kind !== 'point' && g.kind !== 'circle' && g.kind !== 'arrow' && g.kind !== 'highlight',
        )
        scheduleDraw()
        return
      }

      if (kind === 'move') {
        cursorRef.current = {
          nx: normX(payload.x),
          ny: normY(payload.y),
          updatedAt: now,
        }
        scheduleDraw()
        return
      }

      const nx1 = normX(payload.x, 0.5)
      const ny1 = normY(payload.y, kind === 'type' ? 0.22 : 0.5)
      const nx2 = normX(payload.x2, nx1)
      const ny2 = normY(payload.y2, ny1)

      if (kind === 'tap' || kind === 'long_press') {
        cursorRef.current = { nx: nx1, ny: ny1, updatedAt: now }
      } else if (kind === 'swipe') {
        cursorRef.current = { nx: nx2, ny: ny2, updatedAt: now }
      }

      const normKind: ActiveGesture['kind'] =
        kind === 'long_press'
          ? 'long_press'
          : kind === 'swipe'
            ? 'swipe'
            : kind === 'type'
              ? 'type'
              : kind === 'key'
                ? 'key'
                : kind === 'point'
                  ? 'point'
                  : kind === 'circle'
                    ? 'circle'
                    : kind === 'arrow'
                      ? 'arrow'
                      : kind === 'highlight'
                        ? 'highlight'
                        : 'tap'

      const isGuideKind =
        normKind === 'point' ||
        normKind === 'circle' ||
        normKind === 'arrow' ||
        normKind === 'highlight'

      const rawRadius = typeof payload.radius === 'number' && payload.radius > 0 ? payload.radius : 42
      const radiusNorm =
        payload.normalized || (rawRadius > 0 && rawRadius <= 1)
          ? rawRadius
          : rawRadius / Math.max(1, Math.min(sw || 1920, sh || 1080))

      const rawW = typeof payload.width === 'number' && payload.width > 0 ? payload.width : 140
      const rawH = typeof payload.height === 'number' && payload.height > 0 ? payload.height : 52
      const widthNorm =
        payload.normalized || (rawW > 0 && rawW <= 1) ? rawW : rawW / Math.max(1, sw || 1920)
      const heightNorm =
        payload.normalized || (rawH > 0 && rawH <= 1) ? rawH : rawH / Math.max(1, sh || 1080)

      const dur = Math.max(180, Math.min(1400, Number(payload.duration_ms || 0) || (normKind === 'long_press' ? 580 : 340)))
      const totalMs = isGuideKind
        ? Math.max(1000, Math.min(30000, Number(payload.ttl_ms || 0) || 4500))
        : normKind === 'swipe'
          ? dur + 900
          : normKind === 'long_press'
            ? 1450
            : normKind === 'type'
              ? 1400
              : 1250

      const defaultAccent = isGuideKind
        ? payload.dry_run
          ? '#f59e0b'
          : '#10b981'
        : normKind === 'long_press'
          ? '#a855f7'
          : normKind === 'type'
            ? '#22d3ee'
            : '#38bdf8'

      const next: ActiveGesture = {
        id: seqRef.current++,
        kind: normKind,
        nx1,
        ny1,
        nx2,
        ny2,
        radiusNorm,
        widthNorm,
        heightNorm,
        dryRun: Boolean(payload.dry_run),
        label: (payload.label || '').trim(),
        accent: payload.color?.trim() || defaultAccent,
        startMs: now,
        gestureMs: dur,
        totalMs,
      }
      gesturesRef.current = [...gesturesRef.current.slice(-16), next]
      scheduleDraw()
    },
    clear: () => {
      gesturesRef.current = []
      cursorRef.current = null
      const canvas = canvasRef.current
      if (canvas) {
        const ctx = canvas.getContext('2d')
        ctx?.clearRect(0, 0, canvas.width, canvas.height)
      }
    },
  }))

  useEffect(() => {
    return () => {
      if (rafRef.current !== null) {
        window.cancelAnimationFrame(rafRef.current)
        rafRef.current = null
      }
    }
  }, [])

  return (
    <canvas
      ref={canvasRef}
      aria-hidden
      className="pointer-events-none absolute inset-0 z-15 h-full w-full"
    />
  )
})
