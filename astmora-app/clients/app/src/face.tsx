import { Users } from 'lucide-react'
import { memo, useEffect, useMemo, useRef, useState, type CSSProperties, type KeyboardEvent } from 'react'

import { useAvatarMotionVisibility } from '@/hooks/use-avatar-motion-visibility'
import { useAgentAvatarUrl } from '@/lib/agent-avatars'
import { sliceMembersIntoWechatRows, wechatGroupCellMetrics } from '@/lib/group-avatar-grid'
import { cn } from '@/lib/utils'

export type AgentAvatarActivity =
  | 'idle'
  | 'reading'
  | 'writing'
  | 'computer'
  | 'thinking'
  | 'working'
  | 'waiting'
  | 'error'

export type AvatarMotionMode = 'static' | 'lazy' | 'live' | 'running'

type AvatarPoke = 'spin' | 'bounce' | 'nod'

const POKE_SEQUENCE: readonly AvatarPoke[] = ['spin', 'bounce', 'nod']
const POKE_DURATION_MS = 760

const HUB_COLOR = '#1CB673'
const DARK_EYE_INK = '#121316'

/** Refined low-chroma matte identity palette: calm on dark surfaces so live status signals stand out. */
const AGENT_COLORS: readonly string[] = [
  '#8C7CC4', // Slate Violet
  '#5B8CC4', // Steel Cobalt
  '#C48258', // Warm Terracotta
  '#4EA398', // Mineral Teal
  '#B87495', // Dusty Rose
  '#C29A58', // Brushed Amber
  '#589E7E', // Jade Sage
  '#BD6F76', // Muted Coral
  '#747DC4', // Soft Indigo
  '#5B98BD', // Mist Sky
] as const

type Point = readonly [number, number]

function round2(n: number): number {
  return Math.round(n * 100) / 100
}

function chaikinSmooth(points: readonly Point[], passes: number): Point[] {
  let pts: Point[] = [...points]
  for (let p = 0; p < passes; p++) {
    const next: Point[] = []
    for (let i = 0; i < pts.length; i++) {
      const a = pts[i]!
      const b = pts[(i + 1) % pts.length]!
      next.push([a[0] * 0.75 + b[0] * 0.25, a[1] * 0.75 + b[1] * 0.25])
      next.push([a[0] * 0.25 + b[0] * 0.75, a[1] * 0.25 + b[1] * 0.75])
    }
    pts = next
  }
  return pts
}

/** Converts a closed polygon into a C2-smooth cubic Catmull-Rom SVG path. */
function closedSplinePath(rawPoints: readonly Point[], chaikinPasses = 0): string {
  const pts = chaikinPasses > 0 ? chaikinSmooth(rawPoints, chaikinPasses) : rawPoints
  const n = pts.length
  const first = pts[0]!
  let d = `M${round2(first[0])} ${round2(first[1])}`
  for (let i = 0; i < n; i++) {
    const p0 = pts[(i - 1 + n) % n]!
    const p1 = pts[i]!
    const p2 = pts[(i + 1) % n]!
    const p3 = pts[(i + 2) % n]!
    const c1x = round2(p1[0] + (p2[0] - p0[0]) / 6)
    const c1y = round2(p1[1] + (p2[1] - p0[1]) / 6)
    const c2x = round2(p2[0] - (p3[0] - p1[0]) / 6)
    const c2y = round2(p2[1] - (p3[1] - p1[1]) / 6)
    d += `C${c1x} ${c1y} ${c2x} ${c2y} ${round2(p2[0])} ${round2(p2[1])}`
  }
  return `${d}Z`
}

function samplePolar(count: number, radiusAt: (angle: number) => number): Point[] {
  return Array.from({ length: count }, (_, i) => {
    const a = (i / count) * Math.PI * 2
    const r = radiusAt(a)
    return [Math.cos(a) * r, Math.sin(a) * r] as const
  })
}

function buildSuperellipsePath(r: number, exp: number, count = 48): string {
  const power = 2 / exp
  const pts: Point[] = Array.from({ length: count }, (_, i) => {
    const a = (i / count) * Math.PI * 2
    const c = Math.cos(a)
    const s = Math.sin(a)
    return [Math.sign(c) * Math.abs(c) ** power * r, Math.sign(s) * Math.abs(s) ** power * r]
  })
  return closedSplinePath(pts)
}

function buildRoundedHexagonPath(r: number, cornerRatio = 0.22): string {
  const verts: Point[] = Array.from({ length: 6 }, (_, i) => {
    const a = -Math.PI / 2 + (i * Math.PI) / 3
    return [Math.cos(a) * r, Math.sin(a) * r] as const
  })
  const parts: string[] = []
  for (let i = 0; i < 6; i++) {
    const prev = verts[(i + 5) % 6]!
    const curr = verts[i]!
    const next = verts[(i + 1) % 6]!
    const enterX = round2(curr[0] + (prev[0] - curr[0]) * cornerRatio)
    const enterY = round2(curr[1] + (prev[1] - curr[1]) * cornerRatio)
    const leaveX = round2(curr[0] + (next[0] - curr[0]) * cornerRatio)
    const leaveY = round2(curr[1] + (next[1] - curr[1]) * cornerRatio)
    if (i === 0) {
      parts.push(`M${enterX} ${enterY}`)
    } else {
      parts.push(`L${enterX} ${enterY}`)
    }
    parts.push(`Q${round2(curr[0])} ${round2(curr[1])} ${leaveX} ${leaveY}`)
  }
  return `${parts.join('')}Z`
}

function buildTeardropPath(): string {
  // Symmetric droplet: soft rounded tip at (0,-51), flowing smoothly into plump r=39 bottom circle centered at y=13
  return 'M 0 -51 C 10 -51 20 -34 31 -14 C 39 0 40 16 36 29 C 30 44 17 52 0 52 C -17 52 -30 44 -36 29 C -40 16 -39 0 -31 -14 C -20 -34 -10 -51 0 -51 Z'
}

type SilhouetteSpec = {
  path: string
  isOrganic: boolean
  eyeCy: number
}

/** 8 mathematically pure silhouettes centered in viewBox "-60 -60 120 120". */
const SILHOUETTES: readonly SilhouetteSpec[] = [
  // 0: Pure Circle (r=52)
  {
    path: 'M 0 -52 A 52 52 0 1 1 0 52 A 52 52 0 1 1 0 -52 Z',
    isOrganic: false,
    eyeCy: -1.5,
  },
  // 1: Superellipse Squircle (hub flagship)
  {
    path: buildSuperellipsePath(51, 4.3, 48),
    isOrganic: false,
    eyeCy: -1.5,
  },
  // 2: 5-Lobe Organic Flower
  {
    path: closedSplinePath(
      samplePolar(45, (a) => 47.5 + 5.2 * Math.cos(5 * a - Math.PI / 2)),
    ),
    isOrganic: true,
    eyeCy: -1,
  },
  // 3: 6-Lobe Blossom
  {
    path: closedSplinePath(
      samplePolar(48, (a) => 47.5 + 5.2 * Math.cos(6 * a)),
    ),
    isOrganic: true,
    eyeCy: -1.5,
  },
  // 4: Symmetric Rounded Hexagon
  {
    path: buildRoundedHexagonPath(53, 0.22),
    isOrganic: false,
    eyeCy: -1.5,
  },
  // 5: 4-Lobe Cushion / Clover
  {
    path: closedSplinePath(
      samplePolar(48, (a) => 46 - 6.8 * Math.cos(4 * a)),
    ),
    isOrganic: true,
    eyeCy: -1.5,
  },
  // 6: Smooth Asymmetric River Pebble
  {
    path: closedSplinePath(
      samplePolar(36, (a) => 46.5 + 3.2 * Math.cos(2 * a - 0.5) + 3.2 * Math.sin(3 * a + 0.6)).map(
        ([x, y]) => [x * 1.08, y * 0.91] as const,
      ),
      1,
    ),
    isOrganic: true,
    eyeCy: -1.5,
  },
  // 7: Symmetric Teardrop
  {
    path: buildTeardropPath(),
    isOrganic: false,
    eyeCy: 7,
  },
] as const

const EYE_WIDTH = 7.2
const EYE_HEIGHT = 23.5
const EYE_RADIUS = 3.6
const LEFT_EYE_CX = -10.5
const RIGHT_EYE_CX = 10.5

function relativeLuminance(hex: string): number {
  const c = hex.replace('#', '')
  const channels = [0, 2, 4].map((offset) => {
    const v = (Number.parseInt(c.slice(offset, offset + 2), 16) || 0) / 255
    return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4
  })
  return 0.2126 * channels[0]! + 0.7152 * channels[1]! + 0.0722 * channels[2]!
}

function contrastRatio(hexA: string, hexB: string): number {
  const l1 = relativeLuminance(hexA)
  const l2 = relativeLuminance(hexB)
  const high = Math.max(l1, l2)
  const low = Math.min(l1, l2)
  return (high + 0.05) / (low + 0.05)
}

function resolveEyeFill(bodyHex: string): string {
  // Bright fills lose contrast against a white light-mode cutout, so keep crisp dark ink on those.
  return contrastRatio(bodyHex, '#FFFFFF') < 2.4 ? DARK_EYE_INK : 'var(--background)'
}

function hashSeed(input: string): number {
  let hash = 2166136261
  for (let i = 0; i < input.length; i++) {
    hash ^= input.charCodeAt(i)
    hash = Math.imul(hash, 16777619)
  }
  return hash >>> 0
}

function isHubIdentity(seed: string, name: string): boolean {
  return seed === 'intelligence-hub' || name.trim().includes('中枢')
}

function isTinySizeClass(className?: string, sizePx?: number): boolean {
  if (typeof sizePx === 'number') return sizePx <= 24
  if (!className) return false
  return /\b(?:size-(?:3|3\.5|4|5|6)|w-(?:4|5|6)|h-(?:4|5|6))\b/.test(className)
}

const READING_TOOL_SET = new Set([
  'read',
  'read_file',
  'glob',
  'grep',
  'search',
  'list',
  'web_search',
  'web_fetch',
  'knowledge_search',
  'knowledge_read',
  'skill_read',
  'read_history',
])

const WRITING_TOOL_SET = new Set([
  'write',
  'write_file',
  'edit',
  'edit_file',
  'apply_patch',
  'knowledge_upsert',
])

const COMPUTER_TOOL_SET = new Set([
  'bash',
  'shell',
  'phone',
  'computer_observe',
  'computer_act',
  'open_path',
  'launch_app',
])

/** Maps Astmora runtime status, tool name, or live action text to an avatar posture state. */
export function inferAvatarActivity(input: {
  status?: string
  toolName?: string
  actionText?: string
  composing?: boolean
  thinking?: boolean
  waiting?: boolean
}): AgentAvatarActivity {
  if (input.status === 'failed' || input.status === 'error') return 'error'
  if (input.waiting || input.status === 'waiting' || input.status === 'waiting_input') {
    return 'waiting'
  }

  const rawTool = (input.toolName ?? '').replace(/^system_/, '').trim().toLowerCase()
  if (rawTool) {
    if (rawTool.startsWith('browser_') || COMPUTER_TOOL_SET.has(rawTool)) return 'computer'
    if (READING_TOOL_SET.has(rawTool)) return 'reading'
    if (WRITING_TOOL_SET.has(rawTool)) return 'writing'
    return 'working'
  }

  const action = (input.actionText ?? '').trim()
  if (action) {
    if (/浏览器|终端|脚本|手机|命令|接管/.test(action)) return 'computer'
    if (/读取|搜索|检索|匹配|查看|网页|资料/.test(action)) return 'reading'
    if (/写入|修改|补丁|记忆|交付/.test(action)) return 'writing'
    if (/思考/.test(action)) return 'thinking'
  }

  if (input.composing) return 'writing'
  if (input.thinking) return 'thinking'
  if (input.status === 'running' || input.status === 'queued') return 'working'
  return 'idle'
}

export const Face = memo(function Face({
  name,
  seed,
  mine = false,
  avatarUrl,
  square = false,
  muted = false,
  className = 'size-5 text-[11px]',
  sizePx,
  activity,
  status,
  motion = 'static',
  interactive = false,
}: {
  name: string
  seed: string
  mine?: boolean
  avatarUrl?: string
  square?: boolean
  muted?: boolean
  className?: string
  sizePx?: number
  activity?: AgentAvatarActivity
  status?: string
  motion?: AvatarMotionMode
  interactive?: boolean
}) {
  const [pokeIndex, setPokeIndex] = useState(-1)
  const [activePoke, setActivePoke] = useState<AvatarPoke | null>(null)
  const [failedAvatarUrl, setFailedAvatarUrl] = useState('')
  const pokeTimerRef = useRef<number>(0)
  const syncedAvatarUrl = useAgentAvatarUrl(mine ? '' : seed)
  const effectiveAvatarUrl = (avatarUrl ?? syncedAvatarUrl ?? '').trim()

  useEffect(() => {
    return () => window.clearTimeout(pokeTimerRef.current)
  }, [])

  const effectiveActivity: AgentAvatarActivity = useMemo(
    () => activity ?? inferAvatarActivity({ status }),
    [activity, status],
  )

  const tiny = isTinySizeClass(className, sizePx)
  const isResting =
    effectiveActivity === 'idle' ||
    effectiveActivity === 'waiting' ||
    effectiveActivity === 'error'
  const wantsAnimation =
    !mine &&
    !tiny &&
    motion !== 'static' &&
    (motion === 'running'
      ? effectiveActivity !== 'error' && effectiveActivity !== 'waiting'
      : motion === 'live'
        ? true
        : !isResting)

  const { ref, visible, reducedMotion } = useAvatarMotionVisibility(wantsAnimation)
  const shouldAnimate = wantsAnimation && !reducedMotion

  const traits = useMemo(() => {
    const h = hashSeed(seed || name || 'agent')
    const isHub = isHubIdentity(seed, name)
    const color = isHub ? HUB_COLOR : AGENT_COLORS[h % AGENT_COLORS.length]!
    const silhouette = isHub ? SILHOUETTES[1]! : SILHOUETTES[(h >>> 4) % SILHOUETTES.length]!
    const eyeTilt = !isHub && silhouette.isOrganic ? ((h >>> 8) % 7) - 3 : 0
    const thinkSide = ((h >>> 12) & 1) === 0 ? 1 : -1
    const blinkDelayMs = -(((h >>> 13) % 4400) + 200)
    const phaseDelayMs = -(((h >>> 20) % 2800) + 100)
    const periodMs = [2800, 3200, 3600][(h >>> 25) % 3]!
    return {
      color,
      eyeFill: resolveEyeFill(color),
      silhouette,
      eyeTilt,
      thinkSide,
      blinkDelayMs,
      phaseDelayMs,
      periodMs,
    }
  }, [name, seed])

  if (mine) {
    return (
      <span
        className={cn(
          'inline-flex shrink-0 select-none items-center justify-center bg-brand font-medium leading-none text-white',
          square ? 'rounded-[16%]' : 'rounded-[25%]',
          className,
        )}
        style={
          sizePx
            ? {
                width: sizePx,
                height: sizePx,
                fontSize: Math.max(7, Math.round(sizePx * 0.5)),
              }
            : undefined
        }
      >
        我
      </span>
    )
  }

  const triggerPoke = () => {
    if (!interactive) return
    const nextIdx = (pokeIndex + 1) % POKE_SEQUENCE.length
    setPokeIndex(nextIdx)
    setActivePoke(null)
    window.clearTimeout(pokeTimerRef.current)
    window.requestAnimationFrame(() => {
      setActivePoke(POKE_SEQUENCE[nextIdx] ?? 'bounce')
    })
    pokeTimerRef.current = window.setTimeout(() => {
      setActivePoke(null)
    }, POKE_DURATION_MS)
  }

  const handleKeyDown = (event: KeyboardEvent<HTMLSpanElement>) => {
    if (!interactive) return
    if (event.key === 'Enter' || event.key === ' ') {
      event.preventDefault()
      triggerPoke()
    }
  }

  if (effectiveAvatarUrl && failedAvatarUrl !== effectiveAvatarUrl) {
    return (
      <span
        ref={ref}
        role={interactive ? 'button' : undefined}
        tabIndex={interactive ? 0 : undefined}
        aria-label={interactive ? `${name || seed} 头像互动` : undefined}
        onClick={interactive ? triggerPoke : undefined}
        onKeyDown={interactive ? handleKeyDown : undefined}
        data-activity={effectiveActivity}
        data-custom-avatar="true"
        data-poke={activePoke ?? undefined}
        className={cn(
          'astmora-face relative inline-flex shrink-0 select-none items-center justify-center overflow-hidden bg-muted transition-[opacity,filter] duration-150',
          square ? 'rounded-[16%]' : 'rounded-[24%]',
          muted && 'opacity-80 saturate-[0.72] group-hover/agent:opacity-100 group-hover/agent:saturate-100',
          interactive &&
            'cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
          className,
        )}
        style={sizePx ? { width: sizePx, height: sizePx } : undefined}
      >
        <img
          src={effectiveAvatarUrl}
          alt={name || seed}
          draggable={false}
          onError={() => setFailedAvatarUrl(effectiveAvatarUrl)}
          className="h-full w-full object-cover"
        />
      </span>
    )
  }

  const { color, eyeFill, silhouette, eyeTilt, thinkSide, blinkDelayMs, phaseDelayMs, periodMs } =
    traits
  const { eyeCy } = silhouette

  return (
    <span
      ref={ref}
      role={interactive ? 'button' : undefined}
      tabIndex={interactive ? 0 : undefined}
      aria-label={interactive ? `${name || seed} 头像互动` : undefined}
      onClick={interactive ? triggerPoke : undefined}
      onKeyDown={interactive ? handleKeyDown : undefined}
      data-activity={effectiveActivity}
      data-animated={shouldAnimate ? 'true' : 'false'}
      data-paused={!visible ? 'true' : 'false'}
      data-poke={activePoke ?? undefined}
      className={cn(
        'astmora-face relative inline-flex shrink-0 select-none items-center justify-center transition-[opacity,filter] duration-150',
        muted && 'opacity-78 saturate-[0.68] group-hover/agent:opacity-100 group-hover/agent:saturate-100',
        interactive &&
          'cursor-pointer rounded-full focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
        className,
      )}
      style={
        {
          ...(sizePx ? { width: sizePx, height: sizePx } : {}),
          '--face-blink-delay': `${blinkDelayMs}ms`,
          '--face-phase-delay': `${phaseDelayMs}ms`,
          '--face-period': `${periodMs}ms`,
        } as CSSProperties
      }
    >
      <svg viewBox="-60 -60 120 120" className="h-full w-full overflow-visible" aria-hidden="true">
        <g className="astmora-face-poke-wrap">
          <g className="astmora-face-body">
            <path d={silhouette.path} fill={color} />
            <g transform={eyeTilt !== 0 ? `rotate(${eyeTilt} 0 ${eyeCy})` : undefined}>
              <g className="astmora-face-gaze" data-side={thinkSide}>
                {[LEFT_EYE_CX, RIGHT_EYE_CX].map((cx) => (
                  <g
                    key={cx}
                    className="astmora-face-lid"
                    style={{ transformOrigin: `${cx}px ${eyeCy}px` }}
                  >
                    <g
                      className="astmora-face-eye"
                      style={{ transformOrigin: `${cx}px ${eyeCy}px` }}
                    >
                      <rect
                        x={cx - EYE_WIDTH / 2}
                        y={eyeCy - EYE_HEIGHT / 2}
                        width={EYE_WIDTH}
                        height={EYE_HEIGHT}
                        rx={EYE_RADIUS}
                        fill={eyeFill}
                      />
                    </g>
                  </g>
                ))}
              </g>
            </g>
          </g>
        </g>
      </svg>
    </span>
  )
})

export interface GroupAvatarMember {
  id: string
  name: string
  agentId?: string
  avatarUrl?: string
  isSelf?: boolean
}

/** WeChat-style composite multi-member group avatar (up to 9 members in a clean mosaic grid). */
export const GroupAvatar = memo(function GroupAvatar({
  members,
  fallbackName = '群聊',
  fallbackSeed = 'group',
  size = 36,
  className,
}: {
  members: readonly GroupAvatarMember[]
  fallbackName?: string
  fallbackSeed?: string
  size?: number
  className?: string
}) {
  if (members.length === 0) {
    const color = AGENT_COLORS[hashSeed(fallbackSeed || fallbackName) % AGENT_COLORS.length]!
    return (
      <span
        aria-hidden="true"
        data-group-avatar="fallback"
        className={cn(
          'relative inline-flex shrink-0 select-none items-center justify-center rounded-[22%] border border-border bg-muted text-foreground',
          className,
        )}
        style={{ width: size, height: size }}
      >
        <span
          className="absolute inset-0 rounded-[22%] opacity-15"
          style={{ backgroundColor: color }}
        />
        <Users size={Math.max(12, Math.round(size * 0.46))} strokeWidth={1.65} />
      </span>
    )
  }

  const rows = sliceMembersIntoWechatRows(members)
  const shownCount = Math.min(members.length, 9)
  const metrics = wechatGroupCellMetrics(size, shownCount)

  return (
    <span
      aria-hidden="true"
      data-group-avatar="mosaic"
      data-group-avatar-count={shownCount}
      className={cn(
        'relative inline-flex shrink-0 select-none flex-col items-center justify-center overflow-hidden rounded-[22%] border border-border/75 bg-muted/90 dark:bg-muted/75',
        className,
      )}
      style={{
        width: size,
        height: size,
        padding: metrics.padding,
        gap: metrics.gap,
      }}
    >
      {rows.map((row, rowIndex) => (
        <span
          key={rowIndex}
          className="flex items-center justify-center"
          style={{ gap: metrics.gap }}
        >
          {row.map((member, cellIndex) => (
            <span
              key={`${member.agentId || member.id}-${rowIndex}-${cellIndex}`}
              className="inline-flex shrink-0 items-center justify-center overflow-hidden rounded-[16%] bg-background/85"
              style={{
                width: metrics.cellPx,
                height: metrics.cellPx,
              }}
            >
              <Face
                name={member.name}
                seed={member.agentId || member.id}
                mine={Boolean(member.isSelf)}
                avatarUrl={member.avatarUrl}
                sizePx={metrics.cellPx}
                motion="static"
                square
              />
            </span>
          ))}
        </span>
      ))}
    </span>
  )
})
