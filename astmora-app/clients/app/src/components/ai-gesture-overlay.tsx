import { forwardRef, useEffect, useImperativeHandle, useRef } from 'react'

import type { VirtualScreenFitMode } from '@/components/virtual-screen-stage'
import { getRobotProfileSnapshot } from '@/lib/robot-profile'
import { playRobotSfx } from '@/lib/robot-sfx'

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

type OperatorMode = 'click' | 'long_press' | 'drag' | 'type' | 'move'

type OperatorActor = {
  currNx: number
  currNy: number
  targetNx: number
  targetNy: number
  vx: number
  vy: number
  mode: OperatorMode
  accent: string
  actionStartMs: number
  actionDurMs: number
  updatedAt: number
  lastTickMs: number
  // For live swipe/drag tracking
  dragStartNx: number
  dragStartNy: number
  dragEndNx: number
  dragEndNy: number
}

// Calibrated from RGBA alpha cutouts of Boy & Girl operator sprites (shared fingertip 0.1328, 0.5117)
const CLICK_TIP_X = 0.1328
const CLICK_TIP_Y = 0.5117
const CLICK_VISOR = { cx: 0.5117, cy: 0.332, w: 0.3516, h: 0.2578 }
const TYPE_VISOR = { cx: 0.5117, cy: 0.3352, w: 0.3516, h: 0.2514 }
const GIRL_CLICK_VISOR = { cx: 0.5078, cy: 0.3477, w: 0.3594, h: 0.2734 }
const GIRL_TYPE_VISOR = { cx: 0.5117, cy: 0.3516, w: 0.3516, h: 0.2812 }

const OPERATOR_IDLE_HOLD_MS = 1850
const OPERATOR_FADE_END_MS = 2550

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
    ctx.moveTo(
      hx - headLen * Math.cos(angle - Math.PI / 6),
      hy - headLen * Math.sin(angle - Math.PI / 6),
    )
    ctx.lineTo(hx, hy)
    ctx.lineTo(
      hx - headLen * Math.cos(angle + Math.PI / 6),
      hy - headLen * Math.sin(angle + Math.PI / 6),
    )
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
 * Draws the living 60fps floating Astmora Mini-Robot Operator right at the AI's live action
 * coordinate: extends its little fingertip onto clicked/dragged buttons, or switches to typing
 * on its floating holographic mini-keyboard during text/key entry.
 */
function drawMiniRobotOperator(
  ctx: CanvasRenderingContext2D,
  actor: OperatorActor,
  clickImg: HTMLImageElement | null,
  typeImg: HTMLImageElement | null,
  isGirl: boolean,
  ox: number,
  oy: number,
  vw: number,
  vh: number,
  cw: number,
  ch: number,
  now: number,
) {
  const idleAge = now - actor.updatedAt
  if (idleAge >= OPERATOR_FADE_END_MS) return false

  const dt = Math.min(0.05, Math.max(0.001, (now - actor.lastTickMs) / 1000))
  actor.lastTickMs = now

  // While dragging, continuously chase the live moving swipe endpoint
  const actionAge = now - actor.actionStartMs
  if (actor.mode === 'drag' && actionAge <= actor.actionDurMs) {
    const p = Math.min(1, actionAge / Math.max(1, actor.actionDurMs))
    const eased = 1 - Math.pow(1 - p, 2.2)
    actor.targetNx = actor.dragStartNx + (actor.dragEndNx - actor.dragStartNx) * eased
    actor.targetNy = actor.dragStartNy + (actor.dragEndNy - actor.dragStartNy) * eased
  }

  // Smooth exponential spring follow
  const prevNx = actor.currNx
  const prevNy = actor.currNy
  const followRate = actor.mode === 'drag' ? 24 : 15
  const k = 1 - Math.exp(-dt * followRate)
  actor.currNx += (actor.targetNx - actor.currNx) * k
  actor.currNy += (actor.targetNy - actor.currNy) * k
  actor.vx = ((actor.currNx - prevNx) * vw) / dt
  actor.vy = ((actor.currNy - prevNy) * vh) / dt

  const tx = ox + actor.currNx * vw
  const ty = oy + actor.currNy * vh
  const fadeOut = 1 - smoothstep(OPERATOR_IDLE_HOLD_MS, OPERATOR_FADE_END_MS, idleAge)
  const fadeIn = smoothstep(0, 120, actionAge + 90)
  const alpha = Math.max(0, Math.min(1, fadeOut * fadeIn))
  if (alpha <= 0.01) return false

  const robotSize = Math.max(68, Math.min(108, Math.min(vw, vh) * 0.118))
  const isTyping = actor.mode === 'type'
  const sprite = isTyping ? typeImg : clickImg
  const spriteReady = Boolean(sprite && sprite.complete && sprite.naturalWidth > 0)

  // Auto-flip so the body always floats inside the viewport while fingertip stays locked to (tx, ty)
  const preferBodyOnRight = tx + robotSize * (1 - CLICK_TIP_X) < cw - 10
  const flipX = isTyping ? 1 : preferBodyOnRight ? 1 : -1

  // Kinetic human-like choreography
  const hoverBob = Math.sin(now * 0.0055) * 2.8
  let pokeX = 0
  let pokeY = 0
  let scaleX = 1
  let scaleY = 1
  let extraTilt = 0

  if (actor.mode === 'click' && actionAge < 420) {
    // Tactile press-in + spring bounce-back onto the button
    const p = actionAge / 420
    const poke = Math.sin(Math.min(1, p * 1.35) * Math.PI)
    pokeX = -flipX * poke * 7.5
    pokeY = poke * 2.0
    scaleX = 1 + poke * 0.045
    scaleY = 1 - poke * 0.04
    extraTilt = -flipX * poke * 0.11
  } else if (actor.mode === 'long_press' && actionAge < actor.actionDurMs) {
    const pressPulse = 0.5 + 0.5 * Math.sin(now * 0.028)
    pokeX = -flipX * (4.5 + pressPulse * 2.0)
    extraTilt = -flipX * 0.09
  } else if (actor.mode === 'type' && actionAge < 1100) {
    // Energetic rhythmic typing motion
    pokeY = Math.abs(Math.sin(now * 0.032)) * -3.4
    extraTilt = Math.sin(now * 0.022) * 0.055
  }

  const bankTilt = Math.max(-0.22, Math.min(0.22, actor.vx * 0.00038))
  const totalTilt = bankTilt + extraTilt

  // Compute draw origin so fingertip lands cleanly on (tx, ty) in click/drag/move mode
  // or robot hovers neatly beside the text input in typing mode
  let anchorX = tx + pokeX
  let anchorY = ty + pokeY + hoverBob
  let drawOx: number
  let drawOy: number

  if (isTyping) {
    anchorX = Math.max(robotSize * 0.58, Math.min(cw - robotSize * 0.58, tx + 24))
    anchorY = Math.max(robotSize * 0.62, Math.min(ch - robotSize * 0.62, ty - robotSize * 0.12))
    drawOx = -robotSize * 0.5
    drawOy = -robotSize * 0.5
  } else {
    // Anchor at the exact calibrated fingertip pixel in local (unflipped) space
    drawOx = -CLICK_TIP_X * robotSize
    drawOy = -CLICK_TIP_Y * robotSize
  }

  ctx.save()
  ctx.globalAlpha = alpha
  ctx.translate(anchorX, anchorY)
  ctx.rotate(totalTilt)
  ctx.scale(flipX * scaleX, scaleY)

  // Soft aurora thruster glow beneath the floating hover-pod
  const bodyCenterX = drawOx + robotSize * 0.52
  const bodyCenterY = drawOy + robotSize * 0.55
  const aura = ctx.createRadialGradient(
    bodyCenterX,
    bodyCenterY,
    robotSize * 0.08,
    bodyCenterX,
    bodyCenterY,
    robotSize * 0.52,
  )
  aura.addColorStop(0, `${actor.accent}55`)
  aura.addColorStop(0.55, `${actor.accent}18`)
  aura.addColorStop(1, 'rgba(56, 189, 248, 0)')
  ctx.fillStyle = aura
  ctx.beginPath()
  ctx.arc(bodyCenterX, bodyCenterY, robotSize * 0.52, 0, Math.PI * 2)
  ctx.fill()

  if (spriteReady && sprite) {
    ctx.shadowColor = 'rgba(2, 6, 23, 0.45)'
    ctx.shadowBlur = 12
    ctx.shadowOffsetY = 5
    ctx.drawImage(sprite, drawOx, drawOy, robotSize, robotSize)
    ctx.shadowBlur = 0
    ctx.shadowOffsetY = 0

    // Live 60fps glowing volumetric OLED eyes inside the blank obsidian visor
    const visor = isGirl
      ? isTyping
        ? GIRL_TYPE_VISOR
        : GIRL_CLICK_VISOR
      : isTyping
        ? TYPE_VISOR
        : CLICK_VISOR
    const vcx = drawOx + visor.cx * robotSize
    const vcy = drawOy + visor.cy * robotSize
    const vwBox = visor.w * robotSize
    const vhBox = visor.h * robotSize

    // Natural occasional blink while lingering
    const blinkCycle = (now % 3400) / 3400
    const isBlinking = blinkCycle > 0.94 && actor.mode === 'move'
    // Glance slightly toward the fingertip (left) when clicking, or down at mini-keyboard when typing
    const gazeX = isTyping ? Math.sin(now * 0.015) * vwBox * 0.08 : -vwBox * 0.075
    const gazeY = isTyping ? vhBox * 0.08 : vhBox * 0.03

    const eyeGap = vwBox * 0.21
    const eyeW = Math.max(2.4, vwBox * 0.145)
    const eyeH = isBlinking ? 1.8 : Math.max(4.8, vhBox * (actor.mode === 'click' && actionAge < 280 ? 0.46 : 0.39))

    ctx.save()
    ctx.shadowColor = actor.accent
    ctx.shadowBlur = 7
    const isJoy = actor.mode === 'click' && actionAge >= 280 && actionAge < 700
    for (const side of [-1, 1]) {
      const ex = vcx + gazeX + side * eyeGap
      const ey = vcy + gazeY
      if (isJoy) {
        const sr = Math.max(2.2, vwBox * 0.095)
        ctx.strokeStyle = '#f0fcff'
        ctx.lineWidth = Math.max(1.8, eyeW * 0.44)
        ctx.lineCap = 'round'
        ctx.beginPath()
        ctx.moveTo(ex - sr, ey + sr * 0.2)
        ctx.quadraticCurveTo(ex, ey - sr * 0.95, ex + sr, ey + sr * 0.2)
        ctx.stroke()
      } else {
        // Outer phosphor glow
        ctx.fillStyle = actor.accent
        drawRoundedRectPath(ctx, ex - eyeW * 0.62, ey - eyeH * 0.56, eyeW * 1.24, eyeH * 1.12, eyeW * 0.62)
        ctx.fill()
        // Pure ice-white incandescent core
        ctx.fillStyle = '#f2fcff'
        drawRoundedRectPath(ctx, ex - eyeW * 0.44, ey - eyeH * 0.46, eyeW * 0.88, eyeH * 0.92, eyeW * 0.44)
        ctx.fill()
      }
    }
    ctx.restore()

    // Energetic holographic keystroke shimmer on the mini-keyboard while typing
    if (isTyping && actionAge < 1100) {
      const kbY = drawOy + robotSize * 0.78
      const kbX = drawOx + robotSize * 0.34
      const kbW = robotSize * 0.34
      ctx.save()
      for (let i = 0; i < 4; i++) {
        const pulse = 0.25 + 0.75 * Math.max(0, Math.sin(now * 0.025 + i * 1.7))
        ctx.fillStyle = isGirl
          ? `rgba(251, 113, 133, ${(pulse * 0.85).toFixed(2)})`
          : `rgba(56, 189, 248, ${(pulse * 0.85).toFixed(2)})`
        ctx.beginPath()
        ctx.arc(kbX + (i / 3) * kbW, kbY, 2.2, 0, Math.PI * 2)
        ctx.fill()
      }
      ctx.restore()
    }
  } else {
    // Crisp luminous fallback orb while PNG initializes on very first frame
    ctx.fillStyle = actor.accent
    ctx.beginPath()
    ctx.arc(0, 0, 6, 0, Math.PI * 2)
    ctx.fill()
    ctx.fillStyle = '#ffffff'
    ctx.beginPath()
    ctx.arc(0, 0, 2.6, 0, Math.PI * 2)
    ctx.fill()
  }

  ctx.restore()
  return true
}

/**
 * 60fps vector & sprite canvas overlay rendering:
 * - The floating Astmora Mini-Robot Operator flying across the screen to click, drag, and type like a human
 * - Tactile click ripples, long-press charge rings, comet swipe trails, input/key pills, and guide annotations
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
  const operatorRef = useRef<OperatorActor | null>(null)
  const clickSpriteRef = useRef<HTMLImageElement | null>(null)
  const typeSpriteRef = useRef<HTMLImageElement | null>(null)
  const girlClickSpriteRef = useRef<HTMLImageElement | null>(null)
  const girlTypeSpriteRef = useRef<HTMLImageElement | null>(null)
  const seqRef = useRef(1)
  const rafRef = useRef<number | null>(null)
  const dimsRef = useRef({ screenWidth, screenHeight, fitMode })
  dimsRef.current = { screenWidth, screenHeight, fitMode }

  useEffect(() => {
    if (typeof Image === 'undefined') return
    const cImg = new Image()
    cImg.src = '/astmora-operator-click.png?v=mora3'
    clickSpriteRef.current = cImg

    const tImg = new Image()
    tImg.src = '/astmora-operator-type.png?v=mora3'
    typeSpriteRef.current = tImg

    const gcImg = new Image()
    gcImg.src = '/astmora-girl-operator-click.png?v=mora3'
    girlClickSpriteRef.current = gcImg

    const gtImg = new Image()
    gtImg.src = '/astmora-girl-operator-type.png?v=mora3'
    girlTypeSpriteRef.current = gtImg
  }, [])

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

      // 1. Active gestures (dual ripples, long-press arc, comet swipe, guide shapes); defer action pills above robot
      const deferredLabels: Array<{ label: string; x: number; y: number; alpha: number; accent: string }> = []
      const robotSize = Math.max(68, Math.min(108, Math.min(vw, vh) * 0.118))
      const clearAbove = robotSize * 0.64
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

          // White-core luminous fingertip impact point
          const coreFade = 1 - smoothstep(0.55, 1.0, t)
          ctx.save()
          ctx.globalAlpha = coreFade
          ctx.fillStyle = ev.accent
          ctx.beginPath()
          ctx.arc(cx, cy, 5.5, 0, Math.PI * 2)
          ctx.fill()
          ctx.fillStyle = '#ffffff'
          ctx.beginPath()
          ctx.arc(cx, cy, 2.5, 0, Math.PI * 2)
          ctx.fill()
          ctx.restore()

          if (ev.label) {
            const bodyRight = cx + robotSize * (1 - CLICK_TIP_X) < cw - 10
            const shiftX = bodyRight ? robotSize * 0.36 : -robotSize * 0.36
            deferredLabels.push({ label: ev.label, x: cx + shiftX, y: cy - clearAbove, alpha: fade, accent: ev.accent })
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
            const bodyRight = cx + robotSize * (1 - CLICK_TIP_X) < cw - 10
            const shiftX = bodyRight ? robotSize * 0.36 : -robotSize * 0.36
            deferredLabels.push({ label: ev.label, x: cx + shiftX, y: cy - clearAbove, alpha: fade, accent: '#a855f7' })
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
          ctx.moveTo(
            hx - headLen * Math.cos(angle - Math.PI / 6),
            hy - headLen * Math.sin(angle - Math.PI / 6),
          )
          ctx.lineTo(hx, hy)
          ctx.lineTo(
            hx - headLen * Math.cos(angle + Math.PI / 6),
            hy - headLen * Math.sin(angle + Math.PI / 6),
          )
          ctx.stroke()

          // Live sliding luminous contact point
          ctx.fillStyle = 'rgba(56, 189, 248, 0.35)'
          ctx.beginPath()
          ctx.arc(hx, hy, 12, 0, Math.PI * 2)
          ctx.fill()
          ctx.fillStyle = '#38bdf8'
          ctx.beginPath()
          ctx.arc(hx, hy, 5.5, 0, Math.PI * 2)
          ctx.fill()
          ctx.fillStyle = '#ffffff'
          ctx.beginPath()
          ctx.arc(hx, hy, 2.5, 0, Math.PI * 2)
          ctx.fill()
          ctx.restore()

          if (ev.label) {
            deferredLabels.push({
              label: ev.label,
              x: (x1 + x2) / 2,
              y: Math.min(y1, y2) - clearAbove,
              alpha: trailFade,
              accent: '#38bdf8',
            })
          }
        } else if (ev.kind === 'type' || ev.kind === 'key') {
          const cx = ev.kind === 'type' ? ox + ev.nx1 * vw + 24 : cw / 2
          const cy = ev.kind === 'type' ? oy + ev.ny1 * vh - clearAbove - 8 : ch - 46
          deferredLabels.push({ label: ev.label, x: cx, y: cy, alpha: fade, accent: '#2dd4bf' })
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

      // 2. Living 60fps Floating Mini-Robot Operator drawn cleanly above ripples & trails
      const actor = operatorRef.current
      if (actor) {
        const isGirl = getRobotProfileSnapshot().persona === 'girl'
        const alive = drawMiniRobotOperator(
          ctx,
          actor,
          isGirl ? girlClickSpriteRef.current : clickSpriteRef.current,
          isGirl ? girlTypeSpriteRef.current : typeSpriteRef.current,
          isGirl,
          ox,
          oy,
          vw,
          vh,
          cw,
          ch,
          now,
        )
        if (alive) {
          anyAlive = true
        } else {
          operatorRef.current = null
        }
      }

      // 3. Action label pills rendered cleanly ABOVE the Mini-Robot Operator so text is never occluded
      for (const pill of deferredLabels) {
        drawMicroPill(ctx, pill.label, pill.x, pill.y, cw, ch, pill.alpha, pill.accent)
      }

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

      const spawnOrMoveOperator = (
        targetNx: number,
        targetNy: number,
        mode: OperatorMode,
        accent: string,
        actionDurMs: number,
        dragEnd?: { nx2: number; ny2: number },
      ) => {
        const prev = operatorRef.current
        // If spawning fresh, swoop in gracefully from slightly outside near the right/bottom side
        const startNx = prev ? prev.currNx : clamp01(targetNx + (targetNx > 0.7 ? -0.09 : 0.09))
        const startNy = prev ? prev.currNy : clamp01(targetNy + 0.06)
        operatorRef.current = {
          currNx: startNx,
          currNy: startNy,
          targetNx,
          targetNy,
          vx: prev ? prev.vx : 0,
          vy: prev ? prev.vy : 0,
          mode,
          accent,
          actionStartMs: now,
          actionDurMs,
          updatedAt: now,
          lastTickMs: prev ? prev.lastTickMs : now,
          dragStartNx: targetNx,
          dragStartNy: targetNy,
          dragEndNx: dragEnd ? dragEnd.nx2 : targetNx,
          dragEndNy: dragEnd ? dragEnd.ny2 : targetNy,
        }
      }

      if (kind === 'move') {
        const nx = normX(payload.x)
        const ny = normY(payload.y)
        spawnOrMoveOperator(nx, ny, 'move', '#38bdf8', 300)
        scheduleDraw()
        return
      }

      const nx1 = normX(payload.x, operatorRef.current?.targetNx ?? 0.5)
      const ny1 = normY(payload.y, kind === 'type' ? (operatorRef.current?.targetNy ?? 0.52) : 0.5)
      const nx2 = normX(payload.x2, nx1)
      const ny2 = normY(payload.y2, ny1)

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

      const dur = Math.max(
        180,
        Math.min(1400, Number(payload.duration_ms || 0) || (normKind === 'long_press' ? 580 : 340)),
      )

      const profile = getRobotProfileSnapshot()
      const isGirl = profile.persona === 'girl'

      const defaultAccent = isGuideKind
        ? payload.dry_run
          ? '#f59e0b'
          : '#10b981'
        : normKind === 'long_press'
          ? isGirl
            ? '#c084fc'
            : '#a855f7'
          : normKind === 'type' || normKind === 'key'
            ? isGirl
              ? '#fda4af'
              : '#2dd4bf'
            : isGirl
              ? '#fb7185'
              : '#38bdf8'

      const resolvedAccent = payload.color?.trim() || defaultAccent

      // Dispatch our living Mini-Robot Operator + cute subtle sound effect!
      if (normKind === 'tap') {
        spawnOrMoveOperator(nx1, ny1, 'click', resolvedAccent, 420)
        playRobotSfx('click', profile.persona, profile.sfx_enabled)
      } else if (normKind === 'long_press') {
        spawnOrMoveOperator(nx1, ny1, 'long_press', resolvedAccent, dur)
        playRobotSfx('click', profile.persona, profile.sfx_enabled)
      } else if (normKind === 'swipe') {
        spawnOrMoveOperator(nx1, ny1, 'drag', resolvedAccent, dur, { nx2, ny2 })
        playRobotSfx('click', profile.persona, profile.sfx_enabled)
      } else if (normKind === 'type' || normKind === 'key') {
        const tx =
          typeof payload.x === 'number' && Number.isFinite(payload.x)
            ? nx1
            : (operatorRef.current?.targetNx ?? 0.5)
        const ty =
          typeof payload.y === 'number' && Number.isFinite(payload.y)
            ? ny1
            : normKind === 'key'
              ? 0.82
              : (operatorRef.current?.targetNy ?? 0.52)
        spawnOrMoveOperator(tx, ty, 'type', resolvedAccent, 1100)
        playRobotSfx('type', profile.persona, profile.sfx_enabled)
      }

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

      const totalMs = isGuideKind
        ? Math.max(1000, Math.min(30000, Number(payload.ttl_ms || 0) || 4500))
        : normKind === 'swipe'
          ? dur + 900
          : normKind === 'long_press'
            ? 1450
            : normKind === 'type' || normKind === 'key'
              ? 1450
              : 1250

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
        accent: resolvedAccent,
        startMs: now,
        gestureMs: dur,
        totalMs,
      }
      gesturesRef.current = [...gesturesRef.current.slice(-16), next]
      scheduleDraw()
    },
    clear: () => {
      gesturesRef.current = []
      operatorRef.current = null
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
