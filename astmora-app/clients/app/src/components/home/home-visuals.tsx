import { Cpu, Database, Laptop, Monitor, Puzzle, Smartphone, Sparkles } from 'lucide-react'
import { useId } from 'react'

import type { Agent } from '@/api'
import type { WorkClient } from '@/client'
import { cleanAgentName } from '@/people'

function clamp(value: number, min: number, max: number) {
  return Math.min(max, Math.max(min, value))
}

function buildSmoothPath(coords: Array<{ x: number; y: number }>): string {
  if (coords.length === 0) return ''
  if (coords.length === 1) return `M ${coords[0].x} ${coords[0].y}`
  let d = `M ${coords[0].x.toFixed(1)} ${coords[0].y.toFixed(1)}`
  for (let i = 0; i < coords.length - 1; i++) {
    const p0 = coords[i]
    const p1 = coords[i + 1]
    const cx = ((p0.x + p1.x) / 2).toFixed(1)
    d += ` C ${cx} ${p0.y.toFixed(1)}, ${cx} ${p1.y.toFixed(1)}, ${p1.x.toFixed(1)} ${p1.y.toFixed(1)}`
  }
  return d
}

export function ActivityWaveChart({ points }: { points: number[] }) {
  const uid = useId().replace(/:/g, '')
  const safePoints = points.length >= 4 ? points : [22, 38, 28, 54, 46, 72, 40, 62, 50, 78, 58, 66]
  const maxVal = Math.max(10, ...safePoints)
  const w = 220
  const h = 74
  const padX = 6
  const padTop = 10
  const baselineY = 58
  const spanX = w - padX * 2
  const spanY = baselineY - padTop

  const coords = safePoints.map((val, index) => {
    const x = padX + (index / Math.max(1, safePoints.length - 1)) * spanX
    const y = baselineY - (clamp(val, 0, maxVal) / maxVal) * spanY
    return { x, y }
  })
  const echoCoords = safePoints.map((val, index) => {
    const x = padX + (index / Math.max(1, safePoints.length - 1)) * spanX
    const shifted = val * 0.58 + (index % 2 === 0 ? 8 : 2)
    const y = baselineY - (clamp(shifted, 0, maxVal) / maxVal) * (spanY * 0.78)
    return { x, y }
  })

  const linePath = buildSmoothPath(coords)
  const echoPath = buildSmoothPath(echoCoords)
  const areaPath = `${linePath} L ${coords[coords.length - 1].x.toFixed(1)} ${baselineY} L ${coords[0].x.toFixed(1)} ${baselineY} Z`

  return (
    <svg viewBox={`0 0 ${w} ${h}`} className="h-[74px] w-full overflow-visible" aria-hidden="true">
      <defs>
        <linearGradient id={`wave-fill-${uid}`} x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stopColor="var(--status-running)" stopOpacity="0.28" />
          <stop offset="100%" stopColor="var(--status-running)" stopOpacity="0.0" />
        </linearGradient>
        <linearGradient id={`wave-stroke-${uid}`} x1="0" y1="0" x2="1" y2="0">
          <stop offset="0%" stopColor="var(--status-running)" stopOpacity="0.5" />
          <stop offset="55%" stopColor="var(--status-running)" stopOpacity="0.95" />
          <stop offset="100%" stopColor="var(--brand-bright)" stopOpacity="0.95" />
        </linearGradient>
        <filter id={`wave-glow-${uid}`} x="-15%" y="-30%" width="130%" height="160%">
          <feGaussianBlur stdDeviation="2.4" result="blur" />
          <feMerge>
            <feMergeNode in="blur" />
            <feMergeNode in="SourceGraphic" />
          </feMerge>
        </filter>
      </defs>

      <path d={areaPath} fill={`url(#wave-fill-${uid})`} />
      <path
        d={echoPath}
        fill="none"
        stroke="currentColor"
        strokeOpacity="0.16"
        strokeWidth="1.25"
        strokeLinecap="round"
      />
      <path
        d={linePath}
        fill="none"
        stroke={`url(#wave-stroke-${uid})`}
        strokeWidth="1.8"
        strokeLinecap="round"
        filter={`url(#wave-glow-${uid})`}
      />

      {safePoints.map((val, idx) => {
        const barX = padX + (idx / Math.max(1, safePoints.length - 1)) * spanX
        const barHeight = Math.max(3, (clamp(val, 0, maxVal) / maxVal) * 14)
        const isPeak = val >= maxVal * 0.65
        return (
          <rect
            key={idx}
            x={barX - 1.25}
            y={h - barHeight}
            width="2.5"
            height={barHeight}
            rx="1.25"
            fill={isPeak ? 'var(--status-running)' : 'currentColor'}
            fillOpacity={isPeak ? 0.72 : 0.16}
          />
        )
      })}
    </svg>
  )
}

export function ProgressArcGauge({
  percent,
  centerText,
  subText,
}: {
  percent: number
  centerText: string
  subText: string
}) {
  const uid = useId().replace(/:/g, '')
  const pct = clamp(percent, 0, 100)
  const cx = 100
  const cy = 76
  const r = 56
  const startAngle = -196
  const endAngle = 16
  const totalSweep = endAngle - startAngle
  const currentAngle = startAngle + (totalSweep * pct) / 100

  const polar = (angleDeg: number, radius = r) => {
    const rad = (angleDeg * Math.PI) / 180
    return {
      x: cx + radius * Math.cos(rad),
      y: cy + radius * Math.sin(rad),
    }
  }

  const describeArc = (fromDeg: number, toDeg: number, radius = r) => {
    const start = polar(fromDeg, radius)
    const end = polar(toDeg, radius)
    const largeArcFlag = toDeg - fromDeg <= 180 ? '0' : '1'
    return `M ${start.x.toFixed(2)} ${start.y.toFixed(2)} A ${radius} ${radius} 0 ${largeArcFlag} 1 ${end.x.toFixed(2)} ${end.y.toFixed(2)}`
  }

  const trackPath = describeArc(startAngle, endAngle)
  const activePath = pct > 0 ? describeArc(startAngle, Math.max(startAngle + 2, currentAngle)) : ''
  const tip = polar(pct > 0 ? currentAngle : startAngle)
  const ticks = [0, 0.25, 0.5, 0.75, 1].map((ratio) => {
    const deg = startAngle + totalSweep * ratio
    const outer = polar(deg, r + 9)
    const inner = polar(deg, r + 5)
    return { outer, inner, key: ratio }
  })

  return (
    <div className="relative flex flex-col items-center">
      <svg viewBox="0 0 200 100" className="h-[88px] w-full max-w-[200px] overflow-visible">
        <defs>
          <linearGradient id={`gauge-grad-${uid}`} x1="0%" y1="50%" x2="100%" y2="0%">
            <stop offset="0%" stopColor="var(--brand)" />
            <stop offset="60%" stopColor="var(--brand-bright)" />
            <stop offset="100%" stopColor="var(--status-running)" />
          </linearGradient>
          <filter id={`gauge-glow-${uid}`} x="-25%" y="-25%" width="150%" height="150%">
            <feGaussianBlur stdDeviation="3.5" result="blur" />
            <feMerge>
              <feMergeNode in="blur" />
              <feMergeNode in="SourceGraphic" />
            </feMerge>
          </filter>
        </defs>

        {ticks.map((t) => (
          <line
            key={t.key}
            x1={t.inner.x}
            y1={t.inner.y}
            x2={t.outer.x}
            y2={t.outer.y}
            stroke="currentColor"
            strokeOpacity="0.2"
            strokeWidth="1.2"
            strokeLinecap="round"
          />
        ))}

        <path
          d={trackPath}
          fill="none"
          stroke="currentColor"
          strokeOpacity="0.11"
          strokeWidth="10"
          strokeLinecap="round"
        />

        {activePath ? (
          <path
            d={activePath}
            fill="none"
            stroke={`url(#gauge-grad-${uid})`}
            strokeWidth="10"
            strokeLinecap="round"
            filter={`url(#gauge-glow-${uid})`}
          />
        ) : null}

        <circle
          cx={tip.x}
          cy={tip.y}
          r={pct > 0 ? 4.2 : 3}
          fill={pct > 0 ? 'var(--brand-bright)' : 'currentColor'}
          stroke={pct > 0 ? 'var(--brand)' : 'none'}
          strokeWidth={pct > 0 ? 1.5 : 0}
          fillOpacity={pct > 0 ? 0.95 : 0.35}
        />

        <text
          x={cx}
          y={cy - 4}
          textAnchor="middle"
          className="fill-foreground text-[22px] font-light tracking-tight tabular-nums"
        >
          {centerText}
        </text>
        <text
          x={cx}
          y={cy + 14}
          textAnchor="middle"
          className="fill-muted-foreground text-[10px]"
        >
          {subText}
        </text>
      </svg>
    </div>
  )
}

export function DayRhythmArc({ progress }: { progress: number }) {
  const uid = useId().replace(/:/g, '')
  const t = clamp(progress, 0.04, 0.96)
  const x0 = 16
  const x2 = 184
  const yFloor = 66
  const ctrlX = 100
  const ctrlY = -12

  const quadPoint = (u: number) => {
    const inv = 1 - u
    return {
      x: inv * inv * x0 + 2 * inv * u * ctrlX + u * u * x2,
      y: inv * inv * yFloor + 2 * inv * u * ctrlY + u * u * yFloor,
    }
  }

  const orb = quadPoint(t)
  const fullCurve = `M ${x0} ${yFloor} Q ${ctrlX} ${ctrlY} ${x2} ${yFloor}`

  // Subdivide [0, t] for glowing active segment
  const activePts: Array<{ x: number; y: number }> = []
  const steps = 14
  for (let i = 0; i <= steps; i++) {
    activePts.push(quadPoint((t * i) / steps))
  }
  const activeD =
    `M ${activePts[0].x.toFixed(1)} ${activePts[0].y.toFixed(1)} ` +
    activePts
      .slice(1)
      .map((p) => `L ${p.x.toFixed(1)} ${p.y.toFixed(1)}`)
      .join(' ')

  return (
    <svg viewBox="0 0 200 78" className="h-[78px] w-full overflow-visible" aria-hidden="true">
      <defs>
        <radialGradient id={`sun-aura-${uid}`} cx="50%" cy="50%" r="50%">
          <stop offset="0%" stopColor="#fbbf24" stopOpacity="0.45" />
          <stop offset="55%" stopColor="#f59e0b" stopOpacity="0.12" />
          <stop offset="100%" stopColor="#f59e0b" stopOpacity="0" />
        </radialGradient>
        <linearGradient id={`amber-floor-${uid}`} x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stopColor="#f59e0b" stopOpacity="0.16" />
          <stop offset="100%" stopColor="#f59e0b" stopOpacity="0" />
        </linearGradient>
        <filter id={`orb-glow-${uid}`} x="-60%" y="-60%" width="220%" height="220%">
          <feGaussianBlur stdDeviation="3.2" result="blur" />
          <feMerge>
            <feMergeNode in="blur" />
            <feMergeNode in="SourceGraphic" />
          </feMerge>
        </filter>
      </defs>

      <path d={`${fullCurve} L ${x2} ${yFloor} Z`} fill={`url(#amber-floor-${uid})`} />

      <line
        x1={8}
        y1={yFloor}
        x2={192}
        y2={yFloor}
        stroke="currentColor"
        strokeOpacity="0.14"
        strokeWidth="1"
      />

      <path
        d={fullCurve}
        fill="none"
        stroke="#f59e0b"
        strokeOpacity="0.28"
        strokeWidth="1.5"
        strokeDasharray="2.5 4"
        strokeLinecap="round"
      />

      <path
        d={activeD}
        fill="none"
        stroke="#fbbf24"
        strokeOpacity="0.9"
        strokeWidth="1.8"
        strokeDasharray="2.5 3.5"
        strokeLinecap="round"
      />

      <line
        x1={orb.x}
        y1={orb.y}
        x2={orb.x}
        y2={yFloor}
        stroke="#fbbf24"
        strokeOpacity="0.32"
        strokeWidth="1"
        strokeDasharray="2 2"
      />

      <circle cx={orb.x} cy={orb.y} r="18" fill={`url(#sun-aura-${uid})`} />
      <circle
        cx={orb.x}
        cy={orb.y}
        r="5.2"
        fill="#fde68a"
        stroke="#f59e0b"
        strokeWidth="1.5"
        filter={`url(#orb-glow-${uid})`}
      />
    </svg>
  )
}

function ClientIcon({ os }: { os: string }) {
  if (os === 'windows' || os === 'macos') {
    return <Laptop size={13} strokeWidth={1.6} className="shrink-0" />
  }
  if (os === 'linux') {
    return <Monitor size={13} strokeWidth={1.6} className="shrink-0" />
  }
  return <Smartphone size={13} strokeWidth={1.6} className="shrink-0" />
}

export function LiveTopologyMap({
  agents,
  clients,
  memoryCount,
  docCount,
  pluginsEnabled,
  pluginsTotal,
  zoom,
  onOpenAgent,
  onNavigate,
}: {
  agents: Agent[]
  clients: WorkClient[]
  memoryCount: number
  docCount: number
  pluginsEnabled: number
  pluginsTotal: number
  zoom: number
  onOpenAgent: (id: string) => void
  onNavigate: (path: '/devices' | '/library' | '/plugins' | '/projects') => void
}) {
  const uid = useId().replace(/:/g, '')
  const hubAgent = agents.find((a) => a.id === 'intelligence-hub') ?? agents[0] ?? null
  const hubRunning = agents.some((a) => a.status === 'running')
  const visibleClients = [...clients]
    .sort((a, b) => Number(b.online) - Number(a.online))
    .slice(0, 4)
  const satelliteAgents = agents
    .filter((a) => !hubAgent || a.id !== hubAgent.id)
    .slice(0, 2)

  // Normalized 0..100 SVG coordinates for curved neural links
  const leftNodesY =
    visibleClients.length <= 1
      ? [50]
      : visibleClients.map((_, i) => 22 + (i / (visibleClients.length - 1)) * 56)

  const rightTotal = satelliteAgents.length + 2
  const rightNodesY = Array.from(
    { length: rightTotal },
    (_, i) => 20 + (i / Math.max(1, rightTotal - 1)) * 60,
  )

  return (
    <div className="relative flex h-full min-h-[290px] w-full items-center justify-center overflow-hidden px-3 py-4">
      <div
        className="relative h-[265px] w-full max-w-[680px] transition-transform duration-200 ease-out"
        style={{ transform: `scale(${zoom})`, transformOrigin: 'center center' }}
      >
        <svg
          viewBox="0 0 100 100"
          preserveAspectRatio="none"
          className="pointer-events-none absolute inset-0 h-full w-full"
          aria-hidden="true"
        >
          <defs>
            <linearGradient id={`link-left-${uid}`} x1="0" y1="0" x2="1" y2="0">
              <stop offset="0%" stopColor="var(--status-running)" stopOpacity="0.35" />
              <stop offset="100%" stopColor="var(--brand-bright)" stopOpacity="0.8" />
            </linearGradient>
            <linearGradient id={`link-right-${uid}`} x1="0" y1="0" x2="1" y2="0">
              <stop offset="0%" stopColor="var(--brand-bright)" stopOpacity="0.8" />
              <stop offset="100%" stopColor="var(--status-running)" stopOpacity="0.45" />
            </linearGradient>
          </defs>

          {leftNodesY.map((y, idx) => {
            const online = visibleClients[idx]?.online
            return (
              <path
                key={`l-${idx}`}
                d={`M 23 ${y} C 36 ${y}, 38 50, 49 50`}
                fill="none"
                stroke={online ? `url(#link-left-${uid})` : 'currentColor'}
                strokeOpacity={online ? 0.85 : 0.14}
                strokeWidth={online ? 0.55 : 0.35}
                strokeDasharray={online ? '1.6 1.2' : '1 1.6'}
              />
            )
          })}

          {rightNodesY.map((y, idx) => (
            <path
              key={`r-${idx}`}
              d={`M 51 50 C 62 50, 64 ${y}, 77 ${y}`}
              fill="none"
              stroke={`url(#link-right-${uid})`}
              strokeOpacity={0.7}
              strokeWidth={0.5}
              strokeDasharray="1.8 1.2"
            />
          ))}
        </svg>

        {/* Left column: Connected Devices */}
        <div className="absolute inset-y-2 left-0 flex w-[28%] flex-col justify-around gap-1.5">
          {visibleClients.length === 0 ? (
            <button
              type="button"
              onClick={() => onNavigate('/devices')}
              className="home-frosted-pill flex items-center gap-2 px-3 py-2 text-left text-xs text-muted-foreground transition hover:text-foreground"
            >
              <Monitor size={13} />
              <span>暂无接入设备</span>
            </button>
          ) : (
            visibleClients.map((client) => (
              <button
                key={client.id}
                type="button"
                onClick={() => onNavigate('/devices')}
                className="home-frosted-pill group flex items-center justify-between gap-2 px-2.5 py-1.5 text-left transition hover:border-link/45"
              >
                <span className="flex min-w-0 items-center gap-2">
                  <span
                    className={`size-2 shrink-0 rounded-full ${
                      client.online
                        ? 'bg-status-online shadow-[0_0_8px_color-mix(in_srgb,var(--status-online)_75%,transparent)]'
                        : 'bg-extra-muted/60'
                    }`}
                  />
                  <ClientIcon os={client.os} />
                  <span className="truncate text-[11.5px] font-medium text-foreground">
                    {client.name || client.id}
                  </span>
                </span>
                <span className="hidden shrink-0 text-[10px] text-muted-foreground sm:inline">
                  {client.online ? (client.work ? '主节点' : '在线') : '离线'}
                </span>
              </button>
            ))
          )}
        </div>

        {/* Center: Primary Astmora Core */}
        <div className="absolute top-1/2 left-1/2 -translate-x-1/2 -translate-y-1/2">
          <button
            type="button"
            onClick={() => {
              if (hubAgent) onOpenAgent(hubAgent.id)
              else onNavigate('/projects')
            }}
            className="group relative flex flex-col items-center gap-2 focus:outline-none"
          >
            <span
              className={`home-pulse-glow pointer-events-none absolute -inset-6 rounded-full blur-xl ${
                hubRunning ? 'bg-status-running/28' : 'bg-brand-bright/24'
              }`}
            />
            <span className="relative flex size-[76px] items-center justify-center rounded-full border border-border-accent bg-gradient-to-b from-brand/20 via-transparent to-status-running/15 shadow-[0_0_32px_color-mix(in_srgb,var(--brand-bright)_24%,transparent)] backdrop-blur-md transition-transform group-hover:scale-105">
              <span className="flex size-[54px] items-center justify-center rounded-full border border-link/35 bg-card/85">
                <Sparkles
                  size={20}
                  strokeWidth={1.6}
                  className={hubRunning ? 'text-status-running' : 'text-link'}
                />
              </span>
            </span>
            <span className="home-frosted-pill px-2.5 py-0.5 text-[11px] font-medium text-foreground">
              {hubAgent ? cleanAgentName(hubAgent) : '智能中枢'}
            </span>
          </button>
        </div>

        {/* Right column: Satellite Agents + Library + Plugins */}
        <div className="absolute inset-y-2 right-0 flex w-[28%] flex-col justify-around gap-1.5">
          {satelliteAgents.map((agent) => (
            <button
              key={agent.id}
              type="button"
              onClick={() => onOpenAgent(agent.id)}
              className="home-frosted-pill flex items-center justify-between gap-2 px-2.5 py-1.5 text-left transition hover:border-link/45"
            >
              <span className="flex min-w-0 items-center gap-2">
                <Cpu size={13} strokeWidth={1.6} className="shrink-0 text-status-running" />
                <span className="truncate text-[11.5px] font-medium text-foreground">
                  {cleanAgentName(agent)}
                </span>
              </span>
              <span
                className={`size-1.5 shrink-0 rounded-full ${
                  agent.status === 'running' ? 'bg-status-running' : 'bg-extra-muted/60'
                }`}
              />
            </button>
          ))}

          <button
            type="button"
            onClick={() => onNavigate('/library')}
            className="home-frosted-pill flex items-center justify-between gap-2 px-2.5 py-1.5 text-left transition hover:border-link/45"
          >
            <span className="flex min-w-0 items-center gap-2">
              <Database size={13} strokeWidth={1.6} className="shrink-0 text-link" />
              <span className="truncate text-[11.5px] font-medium text-foreground">资料与记忆</span>
            </span>
            <span className="shrink-0 text-[10.5px] text-muted-foreground tabular-nums">
              {memoryCount + docCount}
            </span>
          </button>

          <button
            type="button"
            onClick={() => onNavigate('/plugins')}
            className="home-frosted-pill flex items-center justify-between gap-2 px-2.5 py-1.5 text-left transition hover:border-link/45"
          >
            <span className="flex min-w-0 items-center gap-2">
              <Puzzle size={13} strokeWidth={1.6} className="shrink-0 text-amber-600 dark:text-amber-400" />
              <span className="truncate text-[11.5px] font-medium text-foreground">插件网络</span>
            </span>
            <span className="shrink-0 text-[10.5px] text-muted-foreground tabular-nums">
              {pluginsEnabled}/{pluginsTotal}
            </span>
          </button>
        </div>
      </div>
    </div>
  )
}
