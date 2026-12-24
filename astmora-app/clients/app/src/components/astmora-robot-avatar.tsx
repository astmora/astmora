import { useId } from 'react'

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

type AstmoraRobotAvatarProps = {
  mood: RobotMood
  gazeX?: number
  gazeY?: number
  size?: number
  hovered?: boolean
  clicked?: boolean
  className?: string
}

// Calibrated exact 3/4 optical visor plane inside 384x384 /astmora-core-robot.png
const VISOR_CX = 45.2
const VISOR_CY = 46.8
const VISOR_W = 30.5
const VISOR_H = 44.0

function clampGaze(val: number, max = 3.2): number {
  return Math.max(-max, Math.min(max, val))
}

function moodPalette(mood: RobotMood): {
  bloom: string
  core: string
} {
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
      return { bloom: '#479dff', core: '#f2fbff' }
    case 'thinking':
      return { bloom: '#818cf8', core: '#f5f8ff' }
    case 'speaking':
      return { bloom: '#2dd4bf', core: '#ecfffc' }
    case 'happy':
      return { bloom: '#73b8ff', core: '#f7fcff' }
    case 'sleeping':
      return { bloom: '#6366f1', core: '#d6dcff' }
    case 'background':
    default:
      return { bloom: '#38bdf8', core: '#f2fcff' }
  }
}

/**
 * Flagship 3/4 Atlas Luxury Hardware Astmora Core Robot Avatar.
 * Shares exact visual DNA with Linux Native Desktop & Android Intelligence Hub:
 * - Sculpted 3/4 satin pearl-white ceramic & CNC titanium ear-halo hardware render.
 * - Perspective-matched luminous Atlas optical light-slits & liquid voice waveform filaments.
 */
export function AstmoraRobotAvatar({
  mood,
  gazeX = 0,
  gazeY = 0,
  size = 144,
  hovered = false,
  clicked = false,
  className = '',
}: AstmoraRobotAvatarProps) {
  const uid = useId().replace(/:/g, '')
  const gx = clampGaze(gazeX, 3.2) * (VISOR_W * 0.022)
  const gy = clampGaze(gazeY, 2.4) * (VISOR_H * 0.016)
  const palette = moodPalette(mood)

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
  const ocx = VISOR_CX + gx
  const ocy = VISOR_CY + gy
  const slitW = 2.15
  const slitH = isHappy ? 12.8 : 11.2

  return (
    <div
      className={`relative inline-flex items-center justify-center select-none ${className}`}
      style={{ width: size, height: size }}
    >
      <style>{`
        @keyframes astmoraFloat {
          0%, 100% { transform: translateY(0px); }
          50% { transform: translateY(-2.6px); }
        }
        @keyframes astmoraSlitBlink {
          0%, 93%, 100% { transform: scaleY(1); }
          96.5% { transform: scaleY(0.14); }
        }
        @keyframes astmoraBeamScan {
          0%, 100% { transform: translateX(-6.4px); }
          50% { transform: translateX(6.4px); }
        }
        @keyframes astmoraWave {
          0%, 100% { transform: scaleY(0.32); }
          50% { transform: scaleY(1); }
        }
        .astmora-robot-float {
          animation: ${isSleeping ? 'astmoraFloat 4.8s ease-in-out infinite' : isStopped ? 'none' : 'astmoraFloat 3.6s ease-in-out infinite'};
        }
        .astmora-slit-blink {
          transform-box: fill-box;
          transform-origin: center;
          animation: ${isSleeping || isStopped || isConfirm ? 'none' : 'astmoraSlitBlink 4.8s ease-in-out infinite'};
        }
        .astmora-beam-scan {
          animation: astmoraBeamScan 1.35s ease-in-out infinite;
        }
        .astmora-wave-bar {
          transform-box: fill-box;
          transform-origin: center;
          animation: astmoraWave 0.72s ease-in-out infinite;
        }
      `}</style>

      {/* Subtle Cinema Atmospheric Glacier-Aurora Halo */}
      <div
        className="pointer-events-none absolute inset-0 rounded-full transition-all duration-300"
        style={{
          background: `radial-gradient(circle at 50% 48%, ${palette.bloom}${
            isSleeping ? '14' : isAlertOrActive ? '40' : hovered ? '32' : '18'
          }, transparent 66%)`,
          transform: hovered ? 'scale(1.06)' : 'scale(0.98)',
        }}
      />

      {/* Floating 3/4 Atlas Ceramic Hardware + Perspective-Matched Optical Visor */}
      <div
        className={`astmora-robot-float relative h-full w-full transition-transform duration-200 ${
          clicked ? 'scale-95' : hovered ? '-translate-y-0.5 scale-[1.038]' : ''
        }`}
      >
        <img
          src="/astmora-core-robot.png?v=atlas34"
          alt="Astmora 智能中枢"
          draggable={false}
          className="pointer-events-none h-full w-full object-contain drop-shadow-[0_10px_18px_rgba(3,7,18,0.46)]"
        />

        <svg
          viewBox="0 0 100 100"
          fill="none"
          xmlns="http://www.w3.org/2000/svg"
          className="pointer-events-none absolute inset-0 h-full w-full overflow-visible"
        >
          <defs>
            <filter id={bloomId} x="-120%" y="-120%" width="340%" height="340%">
              <feGaussianBlur stdDeviation="2.6" result="blurWide" />
              <feGaussianBlur stdDeviation="0.9" result="blurTight" />
              <feMerge>
                <feMergeNode in="blurWide" />
                <feMergeNode in="blurTight" />
                <feMergeNode in="SourceGraphic" />
              </feMerge>
            </filter>
          </defs>

          <g transform={`translate(${ocx} ${ocy}) rotate(-4.5)`} filter={`url(#${bloomId})`}>
            {isConfirm ? (
              <g>
                <rect x={-1.15} y={-7.4} width={2.3} height={9.8} rx={1.15} fill={palette.bloom} fillOpacity={0.55} />
                <rect x={-0.85} y={-7.0} width={1.7} height={9.0} rx={0.85} fill={palette.core} />
                <circle cx={0} cy={5.6} r={1.15} fill={palette.core} />
              </g>
            ) : isThinking ? (
              <g className="astmora-beam-scan">
                <rect x={-1.6} y={-6.4} width={3.2} height={12.8} rx={1.6} fill={palette.bloom} fillOpacity={0.55} />
                <rect x={-0.95} y={-5.8} width={1.9} height={11.6} rx={0.95} fill={palette.core} />
              </g>
            ) : isVoiceActive ? (
              <g transform="translate(1.1 0)">
                {[0, 1, 2, 3, 4].map((i) => {
                  const bx = -6.0 + i * 3.0
                  const bh = i === 2 ? 11.4 : i === 1 || i === 3 ? 8.6 : 5.6
                  return (
                    <g key={i} className="astmora-wave-bar" style={{ animationDelay: `${i * 0.11}s` }}>
                      <rect
                        x={bx - 1.15}
                        y={-bh * 0.5}
                        width={2.3}
                        height={bh}
                        rx={1.15}
                        fill={palette.bloom}
                        fillOpacity={0.55}
                      />
                      <rect
                        x={bx - 0.7}
                        y={-bh * 0.46}
                        width={1.4}
                        height={bh * 0.92}
                        rx={0.7}
                        fill={palette.core}
                      />
                    </g>
                  )
                })}
              </g>
            ) : isSleeping ? (
              <g opacity={0.76}>
                <rect x={-5.4} y={-0.9} width={10.8} height={1.8} rx={0.9} fill={palette.bloom} fillOpacity={0.6} />
                <rect x={-4.8} y={-0.55} width={9.6} height={1.1} rx={0.55} fill={palette.core} />
              </g>
            ) : (
              /* Perspective-matched twin Atlas optical light slits (far slit foreshortened 0.86x) */
              <g className="astmora-slit-blink">
                <rect
                  x={-5.05 - slitW * 0.85 * 0.85}
                  y={-0.8 - slitH * 0.88 * 0.5}
                  width={slitW * 0.85 * 1.7}
                  height={slitH * 0.88}
                  rx={slitW}
                  fill={palette.bloom}
                  fillOpacity={0.48}
                />
                <rect
                  x={-5.05 - slitW * 0.85 * 0.5}
                  y={-0.8 - slitH * 0.88 * 0.5}
                  width={slitW * 0.85}
                  height={slitH * 0.88}
                  rx={slitW * 0.45}
                  fill={palette.core}
                />
                <rect
                  x={4.75 - slitW * 0.85}
                  y={0.55 - slitH * 0.5}
                  width={slitW * 1.7}
                  height={slitH}
                  rx={slitW}
                  fill={palette.bloom}
                  fillOpacity={0.55}
                />
                <rect
                  x={4.75 - slitW * 0.5}
                  y={0.55 - slitH * 0.5}
                  width={slitW}
                  height={slitH}
                  rx={slitW * 0.5}
                  fill={palette.core}
                />
              </g>
            )}
          </g>
        </svg>
      </div>
    </div>
  )
}
