import { useId } from 'react'

import { useRobotProfile } from '@/lib/robot-profile'
import type { RobotPersona } from '@/lib/robot-sfx'

export type RobotMood =
  | 'idle'
  | 'guide'
  | 'dry_run'
  | 'background'
  | 'drive'
  | 'confirm'
  | 'stopped'
  | 'listening'
  | 'thinking'
  | 'speaking'
  | 'happy'
  | 'sleeping'

export type RobotFormVariant = 'auto' | 'square' | 'float' | 'head' | 'living'

type AstmoraRobotAvatarProps = {
  mood: RobotMood
  variant?: RobotFormVariant
  persona?: RobotPersona
  gazeX?: number
  gazeY?: number
  level?: number
  size?: number
  hovered?: boolean
  clicked?: boolean
  noBackdrop?: boolean
  className?: string
}

type ResolvedVariant = 'square' | 'float' | 'head' | 'living'

type VisorSpec = {
  src: string
  vbW: number
  vbH: number
  cx: number
  cy: number
  w: number
  h: number
  tiltDeg: number
  farScale: number
}

// Calibrated from pixel-verified RGBA alpha cutouts
const FORM_SPECS: Record<RobotPersona, Record<ResolvedVariant, VisorSpec>> = {
  boy: {
    square: {
      src: '/astmora-square-robot.png?v=mora3',
      vbW: 100,
      vbH: 100,
      cx: 44.5,
      cy: 32.5,
      w: 38.0,
      h: 24.1,
      tiltDeg: 0,
      farScale: 0.98,
    },
    float: {
      src: '/astmora-float-robot.png?v=mora3',
      vbW: 100,
      vbH: 100,
      cx: 46.6,
      cy: 33.4,
      w: 33.9,
      h: 24.5,
      tiltDeg: -1.4,
      farScale: 0.94,
    },
    head: {
      src: '/astmora-head-robot.png?v=mora3',
      vbW: 100,
      vbH: 100,
      cx: 48.8,
      cy: 50.8,
      w: 57.0,
      h: 35.9,
      tiltDeg: 0,
      farScale: 1.0,
    },
    // Matches Android Negative-One `astmora_living_robot.webp` (768x960 = 4:5)
    living: {
      src: '/astmora-living-robot.webp?v=mora4',
      vbW: 80,
      vbH: 100,
      cx: 40.52,
      cy: 26.8,
      w: 30.21,
      h: 18.33,
      tiltDeg: 0,
      farScale: 1.0,
    },
  },
  girl: {
    square: {
      src: '/astmora-girl-square-robot.png?v=mora3',
      vbW: 100,
      vbH: 100,
      cx: 44.0,
      cy: 33.0,
      w: 39.1,
      h: 25.0,
      tiltDeg: 0,
      farScale: 0.98,
    },
    float: {
      src: '/astmora-girl-float-robot.png?v=mora3',
      vbW: 100,
      vbH: 100,
      cx: 45.7,
      cy: 33.8,
      w: 35.7,
      h: 25.5,
      tiltDeg: -1.4,
      farScale: 0.94,
    },
    head: {
      src: '/astmora-girl-head-robot.png?v=mora3',
      vbW: 100,
      vbH: 100,
      cx: 49.6,
      cy: 51.6,
      w: 58.6,
      h: 39.1,
      tiltDeg: 0,
      farScale: 1.0,
    },
    // Matches Android Negative-One `astmora_girl_living_robot.webp` (768x960 = 4:5)
    living: {
      src: '/astmora-girl-living-robot.webp?v=mora4',
      vbW: 80,
      vbH: 100,
      cx: 40.62,
      cy: 27.0,
      w: 30.83,
      h: 18.75,
      tiltDeg: 0,
      farScale: 1.0,
    },
  },
}

function resolveVariant(variant: RobotFormVariant, size: number): ResolvedVariant {
  if (variant !== 'auto') return variant
  return size <= 46 ? 'head' : 'square'
}

function clampGaze(val: number, max = 3.2): number {
  return Math.max(-max, Math.min(max, val))
}

function moodPalette(mood: RobotMood, isGirl: boolean): {
  bloom: string
  core: string
} {
  if (isGirl) {
    switch (mood) {
      case 'dry_run':
      case 'confirm':
        return { bloom: '#f59e0b', core: '#fff7d6' }
      case 'stopped':
        return { bloom: '#f43f5e', core: '#ffe4ea' }
      case 'thinking':
        return { bloom: '#c084fc', core: '#fdf4ff' }
      case 'sleeping':
        return { bloom: '#a78bfa', core: '#ede9fe' }
      case 'speaking':
        return { bloom: '#fda4af', core: '#fff5f7' }
      default:
        return { bloom: '#fb7185', core: '#fff5f8' }
    }
  }
  switch (mood) {
    case 'drive':
    case 'guide':
      return { bloom: '#2dd4bf', core: '#edfffb' }
    case 'dry_run':
    case 'confirm':
      return { bloom: '#f59e0b', core: '#fff7d6' }
    case 'stopped':
      return { bloom: '#f43f5e', core: '#ffe4ea' }
    case 'listening':
      return { bloom: '#38bdf8', core: '#f2fbff' }
    case 'thinking':
      return { bloom: '#818cf8', core: '#f5f8ff' }
    case 'speaking':
      return { bloom: '#2dd4bf', core: '#ecfffc' }
    case 'happy':
      return { bloom: '#38bdf8', core: '#f7fcff' }
    case 'sleeping':
      return { bloom: '#6366f1', core: '#d6dcff' }
    case 'background':
    default:
      return { bloom: '#38bdf8', core: '#f2fcff' }
  }
}

/**
 * Multi-Form Unified Astmora Core Robot Avatar:
 * - `square`: Waist-up desk companion (headset mic, mechanical keyboard & fish coffee mug) for 1:1 cards/HUDs.
 * - `float`: Weightless legless hover-pod companion for floating desktop pet windows.
 * - `head`: Symmetrical oversized head icon for crisp readability at 22px–46px badge/avatar sizes.
 * All variants share identical ceramic-white + titanium + blank obsidian screen IP DNA driven by
 * live 60fps volumetric OLED expressions.
 */
export function AstmoraRobotAvatar({
  mood,
  variant = 'auto',
  persona,
  gazeX = 0,
  gazeY = 0,
  level = 0,
  size = 144,
  hovered = false,
  clicked = false,
  noBackdrop = false,
  className = '',
}: AstmoraRobotAvatarProps) {
  const uid = useId().replace(/:/g, '')
  const profile = useRobotProfile()
  const activePersona: RobotPersona = persona ?? profile.persona
  const resolved = resolveVariant(variant, size)
  const spec = FORM_SPECS[activePersona][resolved]
  const clampedGazeX = clampGaze(gazeX, 3.2)
  const clampedGazeY = clampGaze(gazeY, 2.4)
  const gx = clampedGazeX * (spec.w * 0.028)
  const gy = clampedGazeY * (spec.h * 0.026)
  const liveLevel = Math.max(0, Math.min(1, level))
  const palette = moodPalette(mood, activePersona === 'girl')

  const boxWidth = resolved === 'living' ? Math.round(size * (spec.vbW / spec.vbH)) : size
  const boxHeight = size

  const isSleeping = mood === 'sleeping'
  const isStopped = mood === 'stopped'
  const isConfirm = mood === 'confirm'
  const isListening = mood === 'listening'
  const isThinking = mood === 'thinking'
  const isSpeaking = mood === 'speaking'
  const isHappy = mood === 'happy' || clicked
  const isVoiceActive = isListening || isSpeaking
  const isAlertOrActive = isVoiceActive || isThinking || isConfirm || isStopped

  const bloomId = `astmora-opt-bloom-${uid}`
  const ocx = spec.cx + gx
  const ocy = spec.cy + gy

  // Volumetric OLED capsule eyes sized proportionally to each form's calibrated visor box
  const eyeGap = spec.w * 0.215
  const eyeW = Math.max(2.6, spec.w * 0.142)
  const eyeH = Math.max(5.2, spec.h * 0.41)
  const smileR = Math.max(2.4, spec.w * 0.095)

  return (
    <div
      className={`relative inline-flex items-center justify-center select-none ${className}`}
      style={{ width: boxWidth, height: boxHeight }}
    >
      <style>{`
        @keyframes astmoraFloat {
          0%, 100% { transform: translateY(0px); }
          50% { transform: translateY(-2.4px); }
        }
        @keyframes astmoraSlitBlink {
          0%, 92%, 100% { transform: scaleY(1); }
          96% { transform: scaleY(0.12); }
        }
        @keyframes astmoraBeamScan {
          0%, 100% { transform: translate(-${(spec.w * 0.075).toFixed(1)}px, -${(spec.h * 0.08).toFixed(1)}px); }
          50% { transform: translate(${(spec.w * 0.075).toFixed(1)}px, -${(spec.h * 0.08).toFixed(1)}px); }
        }
        @keyframes astmoraThinkDot {
          0%, 100% { opacity: 0.35; transform: scale(0.85); }
          50% { opacity: 1; transform: scale(1.15); }
        }
        @keyframes astmoraWave {
          0%, 100% { transform: scaleY(0.32); }
          50% { transform: scaleY(1); }
        }
        .astmora-robot-float-${uid} {
          animation: ${
            resolved === 'head' || isStopped
              ? 'none'
              : isSleeping
                ? 'astmoraFloat 4.8s ease-in-out infinite'
                : 'astmoraFloat 3.4s ease-in-out infinite'
          };
        }
        .astmora-slit-blink-${uid} {
          transform-box: fill-box;
          transform-origin: center;
          animation: ${
            isSleeping || isStopped || isConfirm || isHappy
              ? 'none'
              : 'astmoraSlitBlink 4.6s ease-in-out infinite'
          };
        }
        .astmora-beam-scan-${uid} {
          animation: astmoraBeamScan 2.2s ease-in-out infinite;
        }
        .astmora-think-dot-${uid} {
          transform-box: fill-box;
          transform-origin: center;
          animation: astmoraThinkDot 1.05s ease-in-out infinite;
        }
        .astmora-wave-bar-${uid} {
          transform-box: fill-box;
          transform-origin: center;
          animation: astmoraWave 0.68s ease-in-out infinite;
        }
        @media (prefers-reduced-motion: reduce) {
          .astmora-robot-float-${uid},
          .astmora-slit-blink-${uid},
          .astmora-beam-scan-${uid},
          .astmora-think-dot-${uid},
          .astmora-wave-bar-${uid} {
            animation: none !important;
          }
        }
      `}</style>

      {/* Grounded contact shadow for full-body `living` form (disabled when host renders custom 3D floor optics) */}
      {!noBackdrop &&
        (resolved === 'living' ? (
          <>
            <div
              className="pointer-events-none absolute bottom-[2%] left-1/2 h-[14%] w-[64%] -translate-x-1/2 rounded-full blur-md transition-all duration-300"
              style={{
                background: isAlertOrActive
                  ? `radial-gradient(ellipse at center, ${palette.bloom}48 0%, rgba(2,6,18,0.52) 55%, transparent 100%)`
                  : 'radial-gradient(ellipse at center, rgba(2,6,18,0.52) 0%, rgba(2,6,18,0.2) 55%, transparent 100%)',
                transform: `scale(${(hovered ? 1.06 : 0.96) + liveLevel * 0.14})`,
              }}
            />
            {isAlertOrActive && (
              <div
                className="pointer-events-none absolute -inset-[18%] transition-opacity duration-300"
                style={{
                  background: `radial-gradient(circle at 50% 34%, ${palette.bloom}24 0%, ${palette.bloom}0a 36%, transparent 64%)`,
                  transform: `scale(${1 + liveLevel * 0.08})`,
                }}
              />
            )}
          </>
        ) : (
          <div
            className="pointer-events-none absolute inset-0 rounded-full transition-all duration-300"
            style={{
              background: `radial-gradient(circle at 50% 46%, ${palette.bloom}${
                isSleeping ? '14' : isAlertOrActive ? '40' : hovered ? '2c' : '18'
              }, transparent 66%)`,
              transform: `scale(${(hovered ? 1.04 : 0.98) + liveLevel * 0.12})`,
            }}
          />
        ))}

      {/* Unified Ceramic-White Robot Body + Pixel-Locked Live Volumetric OLED Visor */}
      <div
        className={`astmora-robot-float-${uid} relative h-full w-full transition-transform duration-200 ${
          clicked ? 'scale-95' : hovered ? '-translate-y-0.5 scale-[1.03]' : ''
        }`}
        style={
          resolved === 'living'
            ? {
                transform: `perspective(600px) rotateY(${(clampedGazeX * 1.1).toFixed(2)}deg) rotateX(${(-clampedGazeY * 0.8).toFixed(2)}deg)`,
              }
            : undefined
        }
      >
        <img
          src={spec.src}
          alt="Astmora 智能中枢"
          draggable={false}
          className={`pointer-events-none h-full w-full object-contain ${
            noBackdrop && resolved === 'head'
              ? 'drop-shadow-[0_1px_2px_rgba(15,23,42,0.16)]'
              : 'drop-shadow-[0_12px_22px_rgba(3,7,18,0.52)]'
          }`}
        />

        <svg
          viewBox={`0 0 ${spec.vbW} ${spec.vbH}`}
          fill="none"
          xmlns="http://www.w3.org/2000/svg"
          className="pointer-events-none absolute inset-0 h-full w-full overflow-visible"
        >
          <defs>
            <filter id={bloomId} x="-120%" y="-120%" width="340%" height="340%">
              <feGaussianBlur stdDeviation="2.4" result="blurWide" />
              <feGaussianBlur stdDeviation="0.85" result="blurTight" />
              <feMerge>
                <feMergeNode in="blurWide" />
                <feMergeNode in="blurTight" />
                <feMergeNode in="SourceGraphic" />
              </feMerge>
            </filter>
          </defs>

          <g
            transform={`translate(${ocx} ${ocy}) rotate(${spec.tiltDeg})`}
            filter={`url(#${bloomId})`}
          >
            {isConfirm ? (
              <g>
                <rect
                  x={-eyeW * 0.42}
                  y={-eyeH * 0.62}
                  width={eyeW * 0.84}
                  height={eyeH * 0.92}
                  rx={eyeW * 0.42}
                  fill={palette.bloom}
                  fillOpacity={0.55}
                />
                <rect
                  x={-eyeW * 0.3}
                  y={-eyeH * 0.58}
                  width={eyeW * 0.6}
                  height={eyeH * 0.84}
                  rx={eyeW * 0.3}
                  fill={palette.core}
                />
                <circle cx={0} cy={eyeH * 0.52} r={eyeW * 0.36} fill={palette.core} />
              </g>
            ) : isThinking ? (
              /* Expressive pondering twin eyes + 3 pulsing thinking dots */
              <g>
                <g className={`astmora-beam-scan-${uid}`}>
                  {[-1, 1].map((side) => {
                    const fScale = side < 0 ? spec.farScale : 1
                    const w = eyeW * fScale
                    const h = eyeH * 0.84 * fScale
                    const ex = side * eyeGap
                    return (
                      <g key={side}>
                        <rect
                          x={ex - w * 0.66}
                          y={-h * 0.56}
                          width={w * 1.32}
                          height={h * 1.12}
                          rx={w * 0.66}
                          fill={palette.bloom}
                          fillOpacity={0.56}
                        />
                        <rect
                          x={ex - w * 0.46}
                          y={-h * 0.46}
                          width={w * 0.92}
                          height={h * 0.92}
                          rx={w * 0.46}
                          fill={palette.core}
                        />
                      </g>
                    )
                  })}
                </g>
                {[0, 1, 2].map((i) => (
                  <circle
                    key={i}
                    cx={(i - 1) * spec.w * 0.12}
                    cy={spec.h * 0.29}
                    r={Math.max(1.2, spec.w * 0.034)}
                    fill={palette.core}
                    className={`astmora-think-dot-${uid}`}
                    style={{ animationDelay: `${i * 0.22}s` }}
                  />
                ))}
              </g>
            ) : isVoiceActive ? (
              <g>
                {[0, 1, 2, 3, 4].map((i) => {
                  const step = spec.w * 0.135
                  const bx = (i - 2) * step
                  const scaleH = i === 2 ? 1.05 : i === 1 || i === 3 ? 0.78 : 0.48
                  const bh = eyeH * scaleH
                  const bw = Math.max(1.8, eyeW * 0.5)
                  return (
                    <g
                      key={i}
                      className={`astmora-wave-bar-${uid}`}
                      style={{ animationDelay: `${i * 0.1}s` }}
                    >
                      <rect
                        x={bx - bw * 0.72}
                        y={-bh * 0.5}
                        width={bw * 1.44}
                        height={bh}
                        rx={bw * 0.72}
                        fill={palette.bloom}
                        fillOpacity={0.55}
                      />
                      <rect
                        x={bx - bw * 0.45}
                        y={-bh * 0.46}
                        width={bw * 0.9}
                        height={bh * 0.92}
                        rx={bw * 0.45}
                        fill={palette.core}
                      />
                    </g>
                  )
                })}
              </g>
            ) : isSleeping ? (
              <g opacity={0.8}>
                {[-1, 1].map((side) => (
                  <g key={side} transform={`translate(${side * eyeGap} 0.8)`}>
                    <rect
                      x={-eyeW * 0.75}
                      y={-1.15}
                      width={eyeW * 1.5}
                      height={2.3}
                      rx={1.15}
                      fill={palette.bloom}
                      fillOpacity={0.55}
                    />
                    <rect
                      x={-eyeW * 0.62}
                      y={-0.75}
                      width={eyeW * 1.24}
                      height={1.5}
                      rx={0.75}
                      fill={palette.core}
                    />
                  </g>
                ))}
              </g>
            ) : isHappy ? (
              /* Joyous curved ^ ^ smile eyes + subtle friendly smile */
              <g>
                {[-1, 1].map((side) => {
                  const ex = side * eyeGap
                  const sw = Math.max(1.8, eyeW * 0.42)
                  return (
                    <path
                      key={side}
                      d={`M ${ex - smileR} ${smileR * 0.25} Q ${ex} ${-smileR * 1.05} ${ex + smileR} ${smileR * 0.25}`}
                      stroke={palette.core}
                      strokeWidth={sw}
                      strokeLinecap="round"
                      fill="none"
                    />
                  )
                })}
              </g>
            ) : (
              /* Signature glowing cyan volumetric capsule OLED eyes */
              <g className={`astmora-slit-blink-${uid}`}>
                {[-1, 1].map((side) => {
                  const fScale = side < 0 ? spec.farScale : 1
                  const w = eyeW * fScale
                  const h = eyeH * fScale
                  const ex = side * eyeGap
                  return (
                    <g key={side}>
                      <rect
                        x={ex - w * 0.68}
                        y={-h * 0.56}
                        width={w * 1.36}
                        height={h * 1.12}
                        rx={w * 0.68}
                        fill={palette.bloom}
                        fillOpacity={0.56}
                      />
                      <rect
                        x={ex - w * 0.48}
                        y={-h * 0.48}
                        width={w * 0.96}
                        height={h * 0.96}
                        rx={w * 0.48}
                        fill={palette.core}
                      />
                    </g>
                  )
                })}
              </g>
            )}
          </g>
        </svg>
      </div>
    </div>
  )
}
