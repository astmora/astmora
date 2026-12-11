import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import {
  AlertTriangle,
  ArrowUpRight,
  Check,
  ChevronDown,
  ChevronUp,
  Compass,
  Crosshair,
  Crown,
  Eye,
  EyeOff,
  Globe,
  HelpCircle,
  Minus,
  Plus,
  Send,
  Shield,
  Sparkles,
  Terminal,
  X,
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'

import {
  fetchRuntimeOverview,
  listAgents,
  listPendingApprovals,
  sendChat,
  type RunEvent,
  type SecurityApprovalDecision,
  type SecurityApprovalRequest,
} from '@/api'
import { SingleApprovalCard } from '@/components/approval-card'
import {
  AstmoraWorldEngine,
  type ProjectedRoomOverlay,
  type ProjectedWorkerOverlay,
} from '@/components/world/world-engine'
import { listDevices } from '@/device'
import { classifyCommandRisks } from '@/lib/process-step'
import { useIsTabActive } from '@/lib/tab-route-context'
import {
  buildDemoWorldSnapshot,
  buildLiveWorldSnapshot,
  type WorldApprovalLike,
  type WorldFeedItem,
  type WorldSnapshot,
  type WorldWorker,
} from '@/lib/world-scene-model'
import {
  getWorldTheme,
  WORLD_THEME_LIST,
  type WorldThemeId,
} from '@/lib/world-themes'

type FeedTab = 'all' | 'chat' | 'tool' | 'approval'

const THEME_STORAGE_KEY = 'astmora.world.theme.v2'

function shortClock(ts: string): string {
  if (!ts) return ''
  const d = new Date(ts)
  if (Number.isNaN(d.getTime())) return ''
  return d.toLocaleTimeString('zh-CN', {
    hour: '2-digit',
    minute: '2-digit',
    hour12: false,
  })
}

function statusDotClass(status: WorldWorker['status']): string {
  switch (status) {
    case 'working':
      return 'bg-emerald-500 animate-pulse'
    case 'approval':
      return 'bg-amber-500 animate-pulse'
    case 'error':
      return 'bg-rose-500'
    default:
      return 'bg-slate-400'
  }
}

function statusText(status: WorldWorker['status']): string {
  switch (status) {
    case 'working':
      return '工作中'
    case 'approval':
      return '待审批'
    case 'error':
      return '异常'
    default:
      return '待命中'
  }
}

function toFullApprovalRequest(raw: WorldApprovalLike): SecurityApprovalRequest {
  const risk =
    raw.risk === 'critical' || raw.risk === 'high' || raw.risk === 'medium' || raw.risk === 'low'
      ? raw.risk
      : 'medium'
  return {
    id: raw.id,
    agent_id: raw.agent_id,
    session_id: raw.session_id,
    tool_name: raw.tool_name,
    risk,
    reason: raw.reason,
    summary: raw.summary,
    approval_key: raw.approval_key ?? `world:${raw.id}`,
    created_at: raw.created_at ?? new Date().toISOString(),
    source: raw.source,
    category: raw.category,
    title: raw.title,
    flow: raw.flow,
    stage_index: raw.stage_index,
    stage_total: raw.stage_total,
    stage_label: raw.stage_label,
    details: raw.details,
    allowed_decisions: raw.allowed_decisions,
    downgrade_label: raw.downgrade_label,
    hub_summary: raw.hub_summary,
    hub_recommendation: raw.hub_recommendation,
    resolved_by: raw.resolved_by,
  }
}

function DemoApprovalBox({
  approval,
  isLight,
  onResolve,
}: {
  approval: WorldApprovalLike
  isLight: boolean
  onResolve: (decision: SecurityApprovalDecision) => void
}) {
  const risks = useMemo(() => {
    const parts = [approval.summary]
    const cmd = approval.details?.command
    if (typeof cmd === 'string' && cmd.trim()) parts.push(cmd)
    return classifyCommandRisks(parts.join('\n'))
  }, [approval.details, approval.summary])

  const highRisk = approval.risk === 'critical' || approval.risk === 'high'
  const [armed, setArmed] = useState<SecurityApprovalDecision | null>(null)

  useEffect(() => {
    setArmed(null)
  }, [approval.id])

  useEffect(() => {
    if (!armed) return
    const timer = window.setTimeout(() => setArmed(null), 5000)
    return () => window.clearTimeout(timer)
  }, [armed])

  function handleAllow(decision: SecurityApprovalDecision) {
    if (highRisk && risks.some((r) => r.severity === 'danger') && armed !== decision) {
      setArmed(decision)
      return
    }
    setArmed(null)
    onResolve(decision)
  }

  return (
    <div
      className={`space-y-2.5 rounded-xl border p-3 text-xs ${
        isLight
          ? 'border-amber-300 bg-amber-50/90 text-slate-800'
          : 'border-amber-500/30 bg-amber-500/8 text-slate-100'
      }`}
    >
      <div className="flex items-center justify-between gap-2">
        <span
          className={`inline-flex items-center gap-1.5 font-medium ${
            isLight ? 'text-amber-800' : 'text-amber-200'
          }`}
        >
          <AlertTriangle size={13} className={isLight ? 'text-amber-600' : 'text-amber-400'} />
          {approval.title || `待审批 · ${approval.tool_name}`}
        </span>
        <span
          className={`rounded border px-1.5 py-0.5 font-mono text-[10px] uppercase ${
            isLight
              ? 'border-amber-400/50 bg-amber-100 text-amber-900'
              : 'border-amber-400/30 bg-amber-500/15 text-amber-200'
          }`}
        >
          {approval.risk}
        </span>
      </div>

      {risks.length > 0 && (
        <div className="flex flex-wrap gap-1">
          {risks.map((flag) => (
            <span
              key={flag.kind}
              className={`rounded border px-1.5 py-0.5 text-[10px] font-medium ${
                flag.severity === 'danger'
                  ? isLight
                    ? 'border-rose-300 bg-rose-100 text-rose-800'
                    : 'border-rose-500/40 bg-rose-500/15 text-rose-200'
                  : isLight
                    ? 'border-amber-300 bg-amber-100 text-amber-800'
                    : 'border-amber-500/35 bg-amber-500/15 text-amber-200'
              }`}
            >
              {flag.label}
            </span>
          ))}
        </div>
      )}

      <div
        className={`rounded-lg border px-2.5 py-1.5 font-mono text-[11px] break-all ${
          isLight
            ? 'border-stone-300 bg-white/85 text-slate-900'
            : 'border-slate-700/80 bg-slate-950/70 text-slate-100'
        }`}
      >
        {approval.summary}
      </div>
      <p className={`text-[11px] leading-4 ${isLight ? 'text-slate-600' : 'text-slate-300'}`}>
        {approval.reason}
      </p>

      <div className="flex flex-wrap items-center gap-1.5 pt-0.5">
        <button
          type="button"
          onClick={() => handleAllow('allow_once')}
          className={`inline-flex h-7 items-center gap-1 rounded-lg px-2.5 text-[11px] font-medium transition-colors ${
            armed === 'allow_once'
              ? 'bg-rose-600 text-white hover:bg-rose-500'
              : 'bg-emerald-600 text-white hover:bg-emerald-500'
          }`}
        >
          <Check size={12} />
          <span>{armed === 'allow_once' ? '再次点击确认放行' : '允许本次'}</span>
        </button>
        {approval.downgrade_label && (
          <button
            type="button"
            onClick={() => onResolve('downgrade')}
            className={`inline-flex h-7 items-center gap-1 rounded-lg border px-2.5 text-[11px] ${
              isLight
                ? 'border-stone-300 bg-white text-slate-800 hover:bg-stone-100'
                : 'border-slate-600/80 bg-slate-800/80 text-slate-100 hover:bg-slate-700'
            }`}
          >
            <Shield size={12} />
            <span>{approval.downgrade_label}</span>
          </button>
        )}
        <button
          type="button"
          onClick={() => onResolve('deny')}
          className={`inline-flex h-7 items-center gap-1 rounded-lg border px-2.5 text-[11px] ${
            isLight
              ? 'border-stone-300 bg-white/80 text-slate-600 hover:border-rose-400 hover:text-rose-700'
              : 'border-slate-700 bg-slate-900/80 text-slate-300 hover:border-rose-500/40 hover:text-rose-200'
          }`}
        >
          <X size={12} />
          <span>拒绝</span>
        </button>
      </div>
    </div>
  )
}

export function WorldScreen() {
  const isTabActive = useIsTabActive()
  const navigate = useNavigate()
  const queryClient = useQueryClient()

  const [themeId, setThemeId] = useState<WorldThemeId>(() => {
    if (typeof window === 'undefined') return 'studio'
    const saved = window.localStorage.getItem(THEME_STORAGE_KEY)
    return getWorldTheme(saved).id
  })
  const initialThemeRef = useRef<WorldThemeId>(themeId)
  const theme = getWorldTheme(themeId)
  const isLight = theme.isLight

  const [mode, setMode] = useState<'live' | 'demo'>('live')
  const [selectedKey, setSelectedKey] = useState<string | null>(null)
  const [hoveredKey, setHoveredKey] = useState<string | null>(null)
  const [feedTab, setFeedTab] = useState<FeedTab>('all')
  const [feedOpen, setFeedOpen] = useState(false)
  const [autoCruise, setAutoCruise] = useState(false)
  const [cinemaMode, setCinemaMode] = useState(false)
  const [helpOpen, setHelpOpen] = useState(false)
  const [chatDraft, setChatDraft] = useState('')
  const [sending, setSending] = useState(false)

  // Local interactive states for demo sandbox & live quick-chat telemetry
  const [demoResolvedMap, setDemoResolvedMap] = useState<
    Record<string, 'allowed' | 'downgraded' | 'denied'>
  >({})
  const [demoWorkingKeys, setDemoWorkingKeys] = useState<Record<string, string>>({})
  const [demoFeedExtras, setDemoFeedExtras] = useState<WorldFeedItem[]>([])
  const [liveFeedExtras, setLiveFeedExtras] = useState<WorldFeedItem[]>([])

  const canvasContainerRef = useRef<HTMLDivElement | null>(null)
  const engineRef = useRef<AstmoraWorldEngine | null>(null)
  const overlayRefs = useRef<Map<string, HTMLDivElement>>(new Map())
  const roomOverlayRefs = useRef<Map<string, HTMLDivElement>>(new Map())

  const overviewQuery = useQuery({
    queryKey: ['world-runtime-overview'],
    queryFn: fetchRuntimeOverview,
    enabled: isTabActive && mode === 'live',
    staleTime: 3_000,
    refetchInterval: isTabActive && mode === 'live' ? 5_000 : false,
  })
  const agentsQuery = useQuery({
    queryKey: ['agents'],
    queryFn: listAgents,
    enabled: isTabActive && mode === 'live',
    staleTime: 8_000,
    refetchInterval: isTabActive && mode === 'live' ? 10_000 : false,
  })
  const approvalsQuery = useQuery({
    queryKey: ['world-pending-approvals'],
    queryFn: () => listPendingApprovals(),
    enabled: isTabActive && mode === 'live',
    staleTime: 2_500,
    refetchInterval: isTabActive && mode === 'live' ? 4_000 : false,
  })
  const devicesQuery = useQuery({
    queryKey: ['devices'],
    queryFn: listDevices,
    enabled: isTabActive && mode === 'live',
    staleTime: 10_000,
    refetchInterval: isTabActive && mode === 'live' ? 15_000 : false,
  })

  const approvalsById = useMemo(() => {
    const map = new Map<string, SecurityApprovalRequest>()
    for (const item of approvalsQuery.data?.items ?? []) {
      map.set(item.id, item)
    }
    return map
  }, [approvalsQuery.data?.items])

  const snapshot: WorldSnapshot = useMemo(() => {
    if (mode === 'demo') {
      const demo = buildDemoWorldSnapshot()
      const workers = demo.workers.map((w) => {
        const next = { ...w }
        if (next.approval && demoResolvedMap[next.approval.id]) {
          const outcome = demoResolvedMap[next.approval.id]
          next.approval = undefined
          if (outcome === 'denied') {
            next.status = 'idle'
            next.taskTitle = '操作已拒绝 · 等待新指令'
            next.liveTool = undefined
            next.liveToolRisks = undefined
          } else {
            next.status = 'working'
            next.taskTitle = outcome === 'downgraded' ? '已降级为安全方式继续执行' : '已获批 · 正在执行任务'
            next.liveTool = outcome === 'downgraded' ? 'bash · git push origin release-preview' : next.liveTool
            next.liveToolRisks = next.liveTool ? classifyCommandRisks(next.liveTool) : undefined
          }
        }
        if (demoWorkingKeys[next.key]) {
          next.status = 'working'
          next.taskTitle = demoWorkingKeys[next.key]
          next.liveTool = `chat · ${demoWorkingKeys[next.key]}`
        }
        return next
      })
      const rooms = demo.rooms.map((room) => {
        const roomWorkers = workers.filter((w) => w.roomId === room.id)
        return {
          ...room,
          workerCount: roomWorkers.length,
          workingCount: roomWorkers.filter((w) => w.status === 'working').length,
          approvalCount: roomWorkers.filter((w) => w.status === 'approval').length,
        }
      })
      return {
        ...demo,
        rooms,
        workers,
        feed: [...demoFeedExtras, ...demo.feed].slice(0, 40),
        telemetry: {
          ...demo.telemetry,
          workingCount: workers.filter((w) => w.status === 'working').length,
          approvalCount: workers.filter((w) => w.status === 'approval').length,
          errorCount: workers.filter((w) => w.status === 'error').length,
        },
      }
    }

    const live = buildLiveWorldSnapshot({
      overview: overviewQuery.data,
      agents: agentsQuery.data,
      approvals: approvalsQuery.data?.items,
      devices: devicesQuery.data,
    })
    return {
      ...live,
      feed: [...liveFeedExtras, ...live.feed].slice(0, 40),
    }
  }, [
    agentsQuery.data,
    approvalsQuery.data?.items,
    demoFeedExtras,
    demoResolvedMap,
    demoWorkingKeys,
    devicesQuery.data,
    liveFeedExtras,
    mode,
    overviewQuery.data,
  ])

  const selectedWorker = useMemo(
    () => snapshot.workers.find((w) => w.key === selectedKey) ?? null,
    [selectedKey, snapshot.workers],
  )
  const hubCommander = useMemo(
    () =>
      snapshot.workers.find((w) => w.isHubCommander) ??
      snapshot.workers.find((w) => w.agentId === 'intelligence-hub') ??
      null,
    [snapshot.workers],
  )
  const commandTarget = selectedWorker ?? hubCommander

  const handleProject = useCallback((items: ProjectedWorkerOverlay[]) => {
    for (const item of items) {
      const el = overlayRefs.current.get(item.key)
      if (!el) continue
      if (!item.visible) {
        el.style.opacity = '0'
        el.style.pointerEvents = 'none'
        continue
      }
      el.style.transform = `translate3d(${Math.round(item.x)}px, ${Math.round(item.y)}px, 0) translate(-50%, -100%)`
      el.style.opacity = '1'
      el.style.pointerEvents = 'auto'
      el.style.zIndex = String(Math.max(10, Math.round(500 - item.distance * 10)))
    }
  }, [])

  const handleProjectRooms = useCallback((items: ProjectedRoomOverlay[]) => {
    for (const item of items) {
      const el = roomOverlayRefs.current.get(item.id)
      if (!el) continue
      if (!item.visible) {
        el.style.opacity = '0'
        el.style.pointerEvents = 'none'
        continue
      }
      el.style.transform = `translate3d(${Math.round(item.x)}px, ${Math.round(item.y)}px, 0) translate(-50%, 0)`
      el.style.opacity = '1'
      el.style.pointerEvents = 'auto'
    }
  }, [])

  // Mount Three.js scene once
  useEffect(() => {
    const container = canvasContainerRef.current
    if (!container) return
    const engine = new AstmoraWorldEngine(
      container,
      {
        onSelectWorker: (key) => setSelectedKey(key),
        onHoverWorker: (key) => setHoveredKey(key),
        onProject: handleProject,
        onProjectRooms: handleProjectRooms,
      },
      initialThemeRef.current,
    )
    engineRef.current = engine
    return () => {
      engine.dispose()
      engineRef.current = null
    }
  }, [handleProject, handleProjectRooms])

  // Sync theme changes cleanly
  useEffect(() => {
    if (typeof window !== 'undefined') {
      window.localStorage.setItem(THEME_STORAGE_KEY, themeId)
    }
    engineRef.current?.setTheme(themeId)
  }, [themeId])

  // Sync active state with Keep-Alive <Activity>
  useEffect(() => {
    engineRef.current?.setActive(isTabActive)
  }, [isTabActive])

  // Sync snapshot into 3D scene
  useEffect(() => {
    engineRef.current?.updateSnapshot(snapshot)
  }, [snapshot])

  // Sync selected ring
  useEffect(() => {
    engineRef.current?.setSelectedWorker(selectedKey)
  }, [selectedKey])

  const filteredFeed = useMemo(() => {
    if (feedTab === 'all') return snapshot.feed
    return snapshot.feed.filter((item) => item.category === feedTab)
  }, [feedTab, snapshot.feed])

  function selectAndFocusWorker(key: string) {
    setSelectedKey(key)
    engineRef.current?.setSelectedWorker(key)
    engineRef.current?.focusWorker(key)
  }

  function focusNextApproval() {
    const waiting = snapshot.workers.filter((w) => w.status === 'approval')
    if (waiting.length === 0) return
    const curIdx = waiting.findIndex((w) => w.key === selectedKey)
    const next = waiting[(curIdx + 1) % waiting.length]
    selectAndFocusWorker(next.key)
  }

  function handleResolveDemoApproval(
    worker: WorldWorker,
    approval: WorldApprovalLike,
    decision: SecurityApprovalDecision,
  ) {
    const outcome =
      decision === 'deny' ? 'denied' : decision === 'downgrade' ? 'downgraded' : 'allowed'
    setDemoResolvedMap((prev) => ({ ...prev, [approval.id]: outcome }))
    const verb =
      decision === 'deny' ? '已拒绝' : decision === 'downgrade' ? '已降级安全执行' : '已放行'
    setDemoFeedExtras((prev) => [
      {
        id: `demo-res-${Date.now()}`,
        ts: new Date().toISOString(),
        category: 'approval',
        actor: worker.name,
        agentId: worker.agentId,
        sessionId: worker.sessionId,
        text: `${verb}：${approval.title || approval.summary}`,
        tone: decision === 'deny' ? 'warn' : 'ok',
      },
      ...prev,
    ])
  }

  async function handleSendQuickChat() {
    const text = chatDraft.trim()
    const target = selectedWorker ?? hubCommander
    if (!text || !target || sending) return
    setChatDraft('')

    if (mode === 'demo') {
      const now = new Date().toISOString()
      setDemoFeedExtras((prev) => [
        {
          id: `demo-user-${Date.now()}`,
          ts: now,
          category: 'chat',
          actor: `我 → ${target.name}`,
          agentId: target.agentId,
          sessionId: target.sessionId,
          text,
          tone: 'info',
        },
        ...prev,
      ])
      setDemoWorkingKeys((prev) => ({ ...prev, [target.key]: text }))
      setFeedOpen(true)
      window.setTimeout(() => {
        setDemoFeedExtras((prev) => [
          {
            id: `demo-reply-${Date.now()}`,
            ts: new Date().toISOString(),
            category: 'chat',
            actor: target.name,
            agentId: target.agentId,
            sessionId: target.sessionId,
            text: `收到「${text.slice(0, 32)}」，已在当前工位展开执行，完成后立即汇报。`,
            tone: 'ok',
          },
          ...prev,
        ])
      }, 450)
      return
    }

    setSending(true)
    setFeedOpen(true)
    const userItem: WorldFeedItem = {
      id: `live-user-${Date.now()}`,
      ts: new Date().toISOString(),
      category: 'chat',
      actor: `我 → ${target.name}`,
      agentId: target.agentId,
      sessionId: target.sessionId,
      text,
      tone: 'info',
    }
    setLiveFeedExtras((prev) => [userItem, ...prev])

    let replyAcc = ''
    const replyId = `live-reply-${Date.now()}`
    try {
      await sendChat(target.agentId, text, target.sessionId, (event: RunEvent) => {
        const chunk =
          typeof event.delta === 'string'
            ? event.delta
            : typeof event.content === 'string'
              ? event.content
              : typeof event.text === 'string'
                ? event.text
                : ''
        if (
          (event.event === 'text_delta' ||
            event.event === 'assistant_delta' ||
            event.event === 'message' ||
            event.event === 'done') &&
          chunk
        ) {
          replyAcc = event.event === 'done' && chunk.length > replyAcc.length ? chunk : replyAcc + chunk
          const preview = replyAcc.replace(/\s+/g, ' ').trim().slice(0, 140)
          if (preview) {
            setLiveFeedExtras((prev) => {
              const filtered = prev.filter((item) => item.id !== replyId)
              return [
                {
                  id: replyId,
                  ts: new Date().toISOString(),
                  category: 'chat',
                  actor: target.name,
                  agentId: target.agentId,
                  sessionId: target.sessionId,
                  text: preview,
                  tone: 'ok',
                },
                ...filtered,
              ]
            })
          }
        } else if (event.event === 'tool_call' || event.event === 'tool_start') {
          const toolLabel = event.name || event.calls?.[0]?.name || 'tool'
          setLiveFeedExtras((prev) => [
            {
              id: `live-tool-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
              ts: new Date().toISOString(),
              category: 'tool',
              actor: target.name,
              agentId: target.agentId,
              sessionId: target.sessionId,
              text: `调用 ${toolLabel}${event.detail ? ` · ${event.detail}` : ''}`,
              tone: 'info',
            },
            ...prev,
          ])
        } else if (event.event === 'error' && event.message) {
          setLiveFeedExtras((prev) => [
            {
              id: `live-err-${Date.now()}`,
              ts: new Date().toISOString(),
              category: 'system',
              actor: target.name,
              agentId: target.agentId,
              sessionId: target.sessionId,
              text: event.message || '执行出错',
              tone: 'danger',
            },
            ...prev,
          ])
        }
      })
      void overviewQuery.refetch()
      void approvalsQuery.refetch()
    } catch (err) {
      setLiveFeedExtras((prev) => [
        {
          id: `live-catch-${Date.now()}`,
          ts: new Date().toISOString(),
          category: 'system',
          actor: target.name,
          agentId: target.agentId,
          sessionId: target.sessionId,
          text: err instanceof Error ? err.message : '发送消息失败',
          tone: 'danger',
        },
        ...prev,
      ])
    } finally {
      setSending(false)
    }
  }

  const liveIdleSuggestion =
    mode === 'live' &&
    !overviewQuery.isLoading &&
    !agentsQuery.isLoading &&
    snapshot.telemetry.workingCount === 0 &&
    snapshot.telemetry.approvalCount === 0

  const hudPanelClass = isLight
    ? 'border-stone-300/80 bg-white/86 text-slate-800 shadow-[0_8px_28px_rgba(15,23,42,0.07)] backdrop-blur-xl'
    : 'border-slate-700/70 bg-slate-950/82 text-slate-100 shadow-[0_10px_32px_rgba(0,0,0,0.42)] backdrop-blur-xl'

  const pillButtonClass = isLight
    ? 'border-stone-300/80 bg-white/86 text-slate-700 hover:border-stone-400 hover:text-slate-950 shadow-[0_4px_16px_rgba(15,23,42,0.06)] backdrop-blur-xl'
    : 'border-slate-700/70 bg-slate-950/82 text-slate-200 hover:border-slate-500 hover:text-white shadow-lg backdrop-blur-xl'

  const rootBgClass = isLight ? 'bg-[#d6dce4] text-slate-900' : 'bg-[#090d14] text-slate-100'

  return (
    <div className={`relative h-full w-full overflow-hidden select-none ${rootBgClass}`}>
      {/* 3D WebGL Canvas */}
      <div ref={canvasContainerRef} className="absolute inset-0" />

      {/* Native Retina Projected Room Captions */}
      {!cinemaMode && (
        <div className="pointer-events-none absolute inset-0 overflow-hidden">
          {snapshot.rooms
            .filter((r) => !r.isHub && r.id !== 'hub-core')
            .map((room) => (
              <div
                key={room.id}
                ref={(el) => {
                  if (el) roomOverlayRefs.current.set(room.id, el)
                  else roomOverlayRefs.current.delete(room.id)
                }}
                style={{ opacity: 0, left: 0, top: 0 }}
                className="absolute z-[5] will-change-transform"
              >
                <button
                  type="button"
                  onClick={() => engineRef.current?.focusRoom(room.id)}
                  className={`inline-flex items-center gap-1.5 rounded-full border px-2 py-0.5 text-[10.5px] font-medium shadow-sm transition-colors ${
                    isLight
                      ? 'border-slate-300/90 bg-white/94 text-slate-800 hover:border-slate-500'
                      : 'border-slate-700/90 bg-slate-900/92 text-slate-200 hover:border-slate-500'
                  }`}
                >
                  <span className="max-w-[110px] truncate">{room.name}</span>
                  <span
                    className={`font-mono text-[9.5px] tabular-nums ${
                      isLight ? 'text-slate-500' : 'text-slate-400'
                    }`}
                  >
                    {room.workingCount > 0 ? `${room.workingCount}/${room.workerCount}` : room.workerCount}
                  </span>
                </button>
              </div>
            ))}
        </div>
      )}

      {/* On-Demand Projected 2D Overlays (only Shaniu, active/approval/error, hovered, or selected) */}
      <div className="pointer-events-none absolute inset-0 overflow-hidden">
        {snapshot.workers.map((worker) => {
          const isSelected = worker.key === selectedKey
          const isHovered = worker.key === hoveredKey
          const hasApproval = worker.status === 'approval' && Boolean(worker.approval)
          const hasTool = worker.status === 'working' && Boolean(worker.liveTool)
          const showLabel = Boolean(
            worker.isHubCommander || worker.status !== 'idle' || isSelected || isHovered,
          )

          return (
            <div
              key={worker.key}
              ref={(el) => {
                if (el) overlayRefs.current.set(worker.key, el)
                else overlayRefs.current.delete(worker.key)
              }}
              style={{ opacity: 0, left: 0, top: 0 }}
              className="absolute origin-bottom will-change-transform"
            >
              {showLabel && (
                <button
                  type="button"
                  onClick={() => selectAndFocusWorker(worker.key)}
                  className="group flex flex-col items-center gap-1 text-left focus:outline-none"
                >
                  {hasApproval && worker.approval && (
                    <div
                      className={`max-w-[200px] rounded-lg border px-2 py-0.5 text-[10px] shadow-sm backdrop-blur-md transition-transform group-hover:scale-[1.03] ${
                        isLight
                          ? 'border-amber-300 bg-white/95 text-amber-900'
                          : 'border-amber-400/50 bg-slate-950/92 text-amber-200'
                      }`}
                    >
                      <div className="flex items-center gap-1 font-medium">
                        <span className="size-1.5 shrink-0 rounded-full bg-amber-500" />
                        <span className="truncate">{worker.approval.title || worker.approval.tool_name}</span>
                      </div>
                    </div>
                  )}

                  {!hasApproval && hasTool && worker.liveTool && (
                    <div
                      className={`flex max-w-[200px] items-center gap-1 rounded-md border px-2 py-0.5 text-[10px] shadow-sm backdrop-blur-md ${
                        isLight
                          ? 'border-stone-300 bg-white/92 text-slate-700'
                          : 'border-slate-700/80 bg-slate-950/88 text-slate-200'
                      }`}
                    >
                      <Terminal
                        size={10}
                        className={`shrink-0 ${isLight ? 'text-teal-700' : 'text-emerald-400'}`}
                      />
                      <span className="truncate font-mono">{worker.liveTool}</span>
                    </div>
                  )}

                  <div
                    className={`inline-flex items-center gap-1.5 rounded-full border px-2.5 py-0.5 text-[11px] shadow-sm backdrop-blur-md transition-colors ${
                      isSelected
                        ? isLight
                          ? 'border-teal-600 bg-white text-slate-950 ring-2 ring-teal-500/25'
                          : 'border-emerald-400 bg-slate-900/95 text-white ring-2 ring-emerald-400/25'
                        : worker.isHubCommander
                          ? isLight
                            ? 'border-amber-400/80 bg-white/95 text-slate-900 hover:border-amber-500'
                            : 'border-amber-400/60 bg-slate-950/90 text-amber-50 hover:border-amber-300'
                          : hasApproval
                            ? isLight
                              ? 'border-amber-400 bg-amber-50/95 text-amber-950 hover:border-amber-500'
                              : 'border-amber-400/55 bg-slate-950/88 text-amber-50 hover:border-amber-300'
                            : isLight
                              ? 'border-stone-300/90 bg-white/92 text-slate-800 hover:border-stone-400'
                              : 'border-slate-700/80 bg-slate-950/85 text-slate-100 hover:border-slate-500'
                    }`}
                  >
                    {worker.isHubCommander ? (
                      <Crown
                        size={11}
                        className={`shrink-0 ${isLight ? 'text-amber-600' : 'text-amber-400'}`}
                      />
                    ) : (
                      <span className={`size-2 shrink-0 rounded-full ${statusDotClass(worker.status)}`} />
                    )}
                    <span className="max-w-[110px] truncate font-medium">{worker.name}</span>
                    {worker.isHubCommander && (
                      <span
                        className={`rounded px-1 font-mono text-[9.5px] ${
                          isLight
                            ? 'bg-amber-100 text-amber-800'
                            : 'bg-amber-500/20 text-amber-200'
                        }`}
                      >
                        中枢
                      </span>
                    )}
                  </div>
                </button>
              )}
            </div>
          )
        })}
      </div>

      {/* Single-Row Streamlined Top Floating HUD */}
      <div className="pointer-events-none absolute top-3 right-3 left-3 z-20 flex flex-wrap items-center justify-between gap-2">
        <div
          className={`pointer-events-auto flex flex-wrap items-center gap-2 rounded-xl border px-3 py-1.5 text-xs ${hudPanelClass}`}
        >
          <span className="inline-flex items-center gap-1.5 font-semibold">
            <Globe size={13} className={isLight ? 'text-amber-600' : 'text-amber-400'} />
            <span>Astmora World</span>
          </span>
          <span className={isLight ? 'text-stone-300' : 'text-slate-700'}>|</span>
          <span className={`tabular-nums ${isLight ? 'text-slate-600' : 'text-slate-300'}`}>
            {snapshot.telemetry.totalWorkers} 工位
          </span>
          <span
            className={`tabular-nums font-medium ${
              isLight ? 'text-teal-700' : 'text-emerald-300'
            }`}
          >
            {snapshot.telemetry.workingCount} 工作中
          </span>
          <button
            type="button"
            disabled={snapshot.telemetry.approvalCount === 0}
            onClick={focusNextApproval}
            className={`inline-flex items-center gap-1 rounded px-1.5 py-0.5 tabular-nums transition-colors ${
              snapshot.telemetry.approvalCount > 0
                ? isLight
                  ? 'bg-amber-100 font-medium text-amber-800 hover:bg-amber-200'
                  : 'bg-amber-500/20 font-medium text-amber-200 hover:bg-amber-500/30'
                : 'text-slate-400'
            }`}
          >
            <span>{snapshot.telemetry.approvalCount} 待审批</span>
          </button>
        </div>

        <div className="pointer-events-auto flex flex-wrap items-center gap-1.5">
          {liveIdleSuggestion && (
            <button
              type="button"
              onClick={() => {
                setMode('demo')
                setSelectedKey(null)
              }}
              className={`inline-flex h-8 items-center gap-1 rounded-xl border px-2.5 text-[11px] font-medium transition-colors ${pillButtonClass}`}
            >
              <Sparkles size={11} className={isLight ? 'text-amber-600' : 'text-amber-400'} />
              <span>体验演示</span>
            </button>
          )}

          {/* 2-Style Switcher: 白昼沙盘 / 静谧暗夜 */}
          <div className={`inline-flex rounded-xl border p-0.5 text-[11px] ${hudPanelClass}`}>
            {WORLD_THEME_LIST.map((item) => {
              const active = item.id === themeId
              return (
                <button
                  key={item.id}
                  type="button"
                  title={item.subtitle}
                  onClick={() => setThemeId(item.id)}
                  className={`rounded-lg px-2.5 py-1 font-medium transition-colors ${
                    active
                      ? isLight
                        ? 'bg-slate-800 text-white'
                        : 'bg-slate-200 text-slate-900'
                      : isLight
                        ? 'text-slate-600 hover:text-slate-950'
                        : 'text-slate-300 hover:text-white'
                  }`}
                >
                  {item.label}
                </button>
              )
            })}
          </div>

          {/* Live / Demo Toggle */}
          <div className={`inline-flex rounded-xl border p-0.5 text-[11px] ${hudPanelClass}`}>
            <button
              type="button"
              onClick={() => {
                setMode('live')
                setSelectedKey(null)
              }}
              className={`rounded-lg px-2.5 py-1 font-medium transition-colors ${
                mode === 'live'
                  ? isLight
                    ? 'bg-teal-700 text-white'
                    : 'bg-emerald-600 text-white'
                  : isLight
                    ? 'text-slate-600 hover:text-slate-950'
                    : 'text-slate-300 hover:text-white'
              }`}
            >
              实时
            </button>
            <button
              type="button"
              onClick={() => {
                setMode('demo')
                setSelectedKey(null)
              }}
              className={`rounded-lg px-2.5 py-1 font-medium transition-colors ${
                mode === 'demo'
                  ? 'bg-slate-700 text-white'
                  : isLight
                    ? 'text-slate-600 hover:text-slate-950'
                    : 'text-slate-300 hover:text-white'
              }`}
            >
              演示
            </button>
          </div>

          <button
            type="button"
            onClick={() => {
              engineRef.current?.focusHub()
              if (hubCommander) {
                setSelectedKey(hubCommander.key)
                engineRef.current?.setSelectedWorker(hubCommander.key)
              }
            }}
            className={`inline-flex h-8 items-center gap-1 rounded-xl border px-2.5 text-[11px] font-medium transition-colors ${pillButtonClass}`}
          >
            <Crown size={12} className={isLight ? 'text-amber-600' : 'text-amber-400'} />
            <span>{hubCommander?.name?.split(' · ')[0] || '傻妞'}</span>
          </button>

          <button
            type="button"
            onClick={() => engineRef.current?.resetOverview()}
            className={`inline-flex h-8 items-center gap-1 rounded-xl border px-2.5 text-[11px] font-medium transition-colors ${pillButtonClass}`}
          >
            <Crosshair size={12} />
            <span>总览</span>
          </button>
        </div>
      </div>

      {/* Top-Right Selected Worker / Approval Floating Drawer */}
      {selectedWorker && (
        <div
          className={`pointer-events-auto absolute top-14 right-3 z-20 max-h-[calc(100vh-180px)] w-[min(400px,calc(100vw-24px))] overflow-y-auto rounded-2xl border p-3.5 ${hudPanelClass}`}
        >
          <div className="flex items-start justify-between gap-2">
            <div className="min-w-0 flex-1">
              <div className="flex flex-wrap items-center gap-1.5">
                {selectedWorker.isHubCommander ? (
                  <Crown size={13} className={isLight ? 'text-amber-600' : 'text-amber-400'} />
                ) : (
                  <span className={`size-2 rounded-full ${statusDotClass(selectedWorker.status)}`} />
                )}
                <h3 className={`truncate text-sm font-semibold ${isLight ? 'text-slate-900' : 'text-white'}`}>
                  {selectedWorker.name}
                </h3>
                <span
                  className={`rounded px-1.5 py-0.5 font-mono text-[10px] ${
                    isLight ? 'bg-stone-200 text-slate-700' : 'bg-slate-800 text-slate-300'
                  }`}
                >
                  {selectedWorker.badge}
                </span>
                <span
                  className={`rounded border px-1.5 py-0.5 text-[10px] ${
                    isLight
                      ? 'border-stone-300 text-slate-600'
                      : 'border-slate-700 text-slate-300'
                  }`}
                >
                  {statusText(selectedWorker.status)}
                </span>
              </div>
              <p className={`mt-1 truncate text-[11px] ${isLight ? 'text-slate-500' : 'text-slate-400'}`}>
                {selectedWorker.roleLabel} · {selectedWorker.projectSlug}
                {selectedWorker.model ? ` · ${selectedWorker.model}` : ''}
              </p>
            </div>
            <button
              type="button"
              aria-label="关闭详情"
              onClick={() => setSelectedKey(null)}
              className={`inline-flex size-7 shrink-0 items-center justify-center rounded-lg ${
                isLight
                  ? 'text-slate-500 hover:bg-stone-200/70 hover:text-slate-900'
                  : 'text-slate-400 hover:bg-slate-800 hover:text-white'
              }`}
            >
              <X size={14} />
            </button>
          </div>

          <div className="mt-2.5 space-y-2 text-xs">
            <div
              className={`rounded-lg border px-2.5 py-2 ${
                isLight
                  ? 'border-stone-200 bg-stone-50/90'
                  : 'border-slate-800 bg-slate-900/70'
              }`}
            >
              <div className={`text-[10.5px] ${isLight ? 'text-slate-500' : 'text-slate-400'}`}>
                当前任务
              </div>
              <div className={`mt-0.5 ${isLight ? 'text-slate-900' : 'text-slate-100'}`}>
                {selectedWorker.taskTitle}
              </div>
              {selectedWorker.liveTool && (
                <div
                  className={`mt-1.5 flex flex-wrap items-center gap-1.5 font-mono text-[11px] ${
                    isLight ? 'text-teal-700' : 'text-emerald-300'
                  }`}
                >
                  <Terminal size={11} />
                  <span className="break-all">{selectedWorker.liveTool}</span>
                </div>
              )}
            </div>

            {selectedWorker.approval && (
              mode === 'live' ? (
                <SingleApprovalCard
                  request={
                    approvalsById.get(selectedWorker.approval.id) ??
                    toFullApprovalRequest(selectedWorker.approval)
                  }
                  onResolved={() => {
                    void approvalsQuery.refetch()
                    void overviewQuery.refetch()
                    void queryClient.invalidateQueries({ queryKey: ['agents'] })
                  }}
                />
              ) : (
                <DemoApprovalBox
                  approval={selectedWorker.approval}
                  isLight={isLight}
                  onResolve={(decision) =>
                    handleResolveDemoApproval(selectedWorker, selectedWorker.approval!, decision)
                  }
                />
              )
            )}

            <div className="flex items-center justify-between gap-2 pt-1">
              <span className={`text-[10.5px] ${isLight ? 'text-slate-500' : 'text-slate-400'}`}>
                会话:{' '}
                <span className={`font-mono ${isLight ? 'text-slate-700' : 'text-slate-300'}`}>
                  {selectedWorker.sessionId}
                </span>
              </span>
              {mode === 'live' && (
                <button
                  type="button"
                  onClick={() =>
                    void navigate({
                      to: '/',
                      search: { agent: selectedWorker.agentId, window: selectedWorker.sessionId },
                    })
                  }
                  className={`inline-flex h-7 items-center gap-1 rounded-lg border px-2.5 text-[11px] font-medium transition-colors ${
                    isLight
                      ? 'border-stone-300 bg-white text-slate-800 hover:border-teal-600 hover:text-teal-700'
                      : 'border-slate-700 bg-slate-900 text-slate-100 hover:border-emerald-500/60 hover:text-emerald-200'
                  }`}
                >
                  <span>进入完整会话</span>
                  <ArrowUpRight size={12} />
                </button>
              )}
            </div>
          </div>
        </div>
      )}

      {/* Bottom-Center Spotlight Command Bar & Collapsible Activity Feed */}
      {!cinemaMode && (
        <div className="pointer-events-auto absolute bottom-4 left-1/2 z-20 flex w-[min(520px,calc(100vw-32px))] -translate-x-1/2 flex-col gap-2">
          {feedOpen && (
            <div className={`flex flex-col overflow-hidden rounded-2xl border ${hudPanelClass}`}>
              <div
                className={`flex items-center justify-between border-b px-3 py-1.5 ${
                  isLight ? 'border-stone-200' : 'border-slate-800/90'
                }`}
              >
                <div className="flex items-center gap-1 text-[11px]">
                  {(
                    [
                      ['all', '全部'],
                      ['chat', '对话'],
                      ['tool', '工具'],
                      ['approval', '审批'],
                    ] as const
                  ).map(([id, label]) => (
                    <button
                      key={id}
                      type="button"
                      onClick={() => setFeedTab(id)}
                      className={`rounded-md px-2 py-0.5 transition-colors ${
                        feedTab === id
                          ? isLight
                            ? 'bg-stone-200 font-medium text-slate-900'
                            : 'bg-slate-800 font-medium text-white'
                          : isLight
                            ? 'text-slate-500 hover:text-slate-900'
                            : 'text-slate-400 hover:text-slate-200'
                      }`}
                    >
                      {label}
                    </button>
                  ))}
                </div>
                <button
                  type="button"
                  aria-label="收起动态"
                  onClick={() => setFeedOpen(false)}
                  className={isLight ? 'text-slate-400 hover:text-slate-700' : 'text-slate-400 hover:text-white'}
                >
                  <X size={13} />
                </button>
              </div>

              <div className="h-36 overflow-y-auto px-3 py-2 text-[11.5px] leading-5">
                {filteredFeed.length === 0 ? (
                  <div
                    className={`flex h-full items-center justify-center ${
                      isLight ? 'text-slate-400' : 'text-slate-500'
                    }`}
                  >
                    暂无动态记录
                  </div>
                ) : (
                  <div className="space-y-1">
                    {filteredFeed.map((item) => {
                      const targetWorker = item.agentId
                        ? snapshot.workers.find(
                            (w) =>
                              w.agentId === item.agentId &&
                              (!item.sessionId || w.sessionId === item.sessionId),
                          ) ?? snapshot.workers.find((w) => w.agentId === item.agentId)
                        : undefined
                      return (
                        <button
                          key={item.id}
                          type="button"
                          disabled={!targetWorker}
                          onClick={() => targetWorker && selectAndFocusWorker(targetWorker.key)}
                          className={`flex w-full items-baseline gap-1.5 rounded px-1 py-0.5 text-left transition-colors ${
                            targetWorker
                              ? isLight
                                ? 'hover:bg-stone-200/70 cursor-pointer'
                                : 'hover:bg-slate-800/70 cursor-pointer'
                              : 'cursor-default'
                          }`}
                        >
                          <span
                            className={`shrink-0 font-mono text-[10px] tabular-nums ${
                              isLight ? 'text-slate-400' : 'text-slate-500'
                            }`}
                          >
                            {shortClock(item.ts) || '实时'}
                          </span>
                          <span
                            className={`shrink-0 font-medium ${
                              item.tone === 'danger'
                                ? isLight
                                  ? 'text-rose-600'
                                  : 'text-rose-300'
                                : item.tone === 'warn'
                                  ? isLight
                                    ? 'text-amber-700'
                                    : 'text-amber-300'
                                  : item.tone === 'ok'
                                    ? isLight
                                      ? 'text-teal-700'
                                      : 'text-emerald-300'
                                    : isLight
                                      ? 'text-sky-700'
                                      : 'text-sky-300'
                            }`}
                          >
                            {item.actor}:
                          </span>
                          <span
                            className={`min-w-0 flex-1 truncate ${
                              isLight ? 'text-slate-700' : 'text-slate-200'
                            }`}
                          >
                            {item.text}
                          </span>
                        </button>
                      )
                    })}
                  </div>
                )}
              </div>
            </div>
          )}

          <form
            onSubmit={(e) => {
              e.preventDefault()
              void handleSendQuickChat()
            }}
            className={`flex items-center gap-1.5 rounded-2xl border px-2.5 py-1.5 ${hudPanelClass}`}
          >
            <button
              type="button"
              onClick={() => setFeedOpen((prev) => !prev)}
              className={`inline-flex h-7 shrink-0 items-center gap-1 rounded-xl px-2 text-[11px] font-medium transition-colors ${
                feedOpen
                  ? isLight
                    ? 'bg-stone-200 text-slate-900'
                    : 'bg-slate-800 text-white'
                  : isLight
                    ? 'text-slate-600 hover:bg-stone-100'
                    : 'text-slate-300 hover:bg-slate-800/80'
              }`}
            >
              <span>动态 · {snapshot.feed.length}</span>
              {feedOpen ? <ChevronDown size={11} /> : <ChevronUp size={11} />}
            </button>

            <span className={isLight ? 'text-stone-300' : 'text-slate-700'}>|</span>

            {commandTarget && (
              <span
                className={`inline-flex shrink-0 items-center gap-1 rounded-lg px-1.5 py-0.5 text-[10.5px] font-medium ${
                  commandTarget.isHubCommander
                    ? isLight
                      ? 'bg-amber-100 text-amber-800'
                      : 'bg-amber-500/20 text-amber-200'
                    : isLight
                      ? 'bg-stone-200 text-slate-700'
                      : 'bg-slate-800 text-slate-200'
                }`}
              >
                {commandTarget.isHubCommander && <Crown size={10} />}
                <span>@{commandTarget.badge}</span>
              </span>
            )}

            <input
              value={chatDraft}
              onChange={(e) => setChatDraft(e.target.value)}
              disabled={!commandTarget || sending}
              placeholder={
                commandTarget
                  ? `给 ${commandTarget.name} 发送指令…`
                  : '等待智能体就绪…'
              }
              className={`h-7 min-w-0 flex-1 bg-transparent text-xs focus:outline-none disabled:opacity-60 ${
                isLight
                  ? 'text-slate-900 placeholder:text-slate-400'
                  : 'text-slate-100 placeholder:text-slate-500'
              }`}
            />

            <button
              type="submit"
              disabled={!commandTarget || !chatDraft.trim() || sending}
              className={`inline-flex h-7 shrink-0 items-center gap-1 rounded-xl px-2.5 text-[11px] font-medium text-white transition-colors disabled:opacity-40 ${
                isLight ? 'bg-slate-800 hover:bg-slate-700' : 'bg-emerald-600 hover:bg-emerald-500'
              }`}
            >
              <Send size={11} />
              <span>{sending ? '发送中' : '发送'}</span>
            </button>
          </form>
        </div>
      )}

      {/* Minimal Bottom-Right Control Dock (Help collapsed by default) */}
      <div className="pointer-events-auto absolute right-3 bottom-3 z-20 flex flex-col items-end gap-2">
        {!cinemaMode && helpOpen && (
          <div className={`hidden w-56 rounded-xl border p-2.5 text-[11px] sm:block ${hudPanelClass}`}>
            <div
              className={`mb-1.5 flex items-center justify-between text-[10.5px] font-semibold ${
                isLight ? 'text-slate-800' : 'text-slate-200'
              }`}
            >
              <span>视角控制</span>
              <button
                type="button"
                onClick={() => setHelpOpen(false)}
                className={isLight ? 'text-slate-400 hover:text-slate-700' : 'text-slate-400 hover:text-white'}
              >
                <X size={11} />
              </button>
            </div>
            <div className="space-y-1 text-[10.5px]">
              <div className="flex justify-between gap-2">
                <span className={`font-mono ${isLight ? 'text-slate-800' : 'text-slate-200'}`}>左键拖动</span>
                <span className={isLight ? 'text-slate-500' : 'text-slate-400'}>平移视图</span>
              </div>
              <div className="flex justify-between gap-2">
                <span className={`font-mono ${isLight ? 'text-slate-800' : 'text-slate-200'}`}>
                  右键 / Shift+左键
                </span>
                <span className={isLight ? 'text-slate-500' : 'text-slate-400'}>旋转视角</span>
              </div>
              <div className="flex justify-between gap-2">
                <span className={`font-mono ${isLight ? 'text-slate-800' : 'text-slate-200'}`}>滚轮</span>
                <span className={isLight ? 'text-slate-500' : 'text-slate-400'}>缩放距离</span>
              </div>
              <div className="flex justify-between gap-2">
                <span className={`font-mono ${isLight ? 'text-slate-800' : 'text-slate-200'}`}>
                  W A S D · Q/E
                </span>
                <span className={isLight ? 'text-slate-500' : 'text-slate-400'}>漫游 / 转向</span>
              </div>
              <div className="flex justify-between gap-2">
                <span className={`font-mono ${isLight ? 'text-slate-800' : 'text-slate-200'}`}>双击地板</span>
                <span className={isLight ? 'text-slate-500' : 'text-slate-400'}>回总览视角</span>
              </div>
            </div>
          </div>
        )}

        <div className={`flex items-center gap-1 rounded-xl border p-1 ${hudPanelClass}`}>
          <button
            type="button"
            title="放大"
            aria-label="放大"
            onClick={() => engineRef.current?.zoomBy(0.82)}
            className={`inline-flex size-7 items-center justify-center rounded-lg ${
              isLight ? 'text-slate-600 hover:bg-stone-200 hover:text-slate-900' : 'text-slate-300 hover:bg-slate-800 hover:text-white'
            }`}
          >
            <Plus size={13} />
          </button>
          <button
            type="button"
            title="缩小"
            aria-label="缩小"
            onClick={() => engineRef.current?.zoomBy(1.22)}
            className={`inline-flex size-7 items-center justify-center rounded-lg ${
              isLight ? 'text-slate-600 hover:bg-stone-200 hover:text-slate-900' : 'text-slate-300 hover:bg-slate-800 hover:text-white'
            }`}
          >
            <Minus size={13} />
          </button>
          <button
            type="button"
            title="总览视角"
            aria-label="总览视角"
            onClick={() => engineRef.current?.resetOverview()}
            className={`inline-flex size-7 items-center justify-center rounded-lg ${
              isLight ? 'text-slate-600 hover:bg-stone-200 hover:text-slate-900' : 'text-slate-300 hover:bg-slate-800 hover:text-white'
            }`}
          >
            <Crosshair size={13} />
          </button>
          <button
            type="button"
            title={autoCruise ? '停止巡航' : '自动巡航'}
            aria-label="自动巡航"
            onClick={() => {
              const next = !autoCruise
              setAutoCruise(next)
              engineRef.current?.setAutoCruise(next)
            }}
            className={`inline-flex size-7 items-center justify-center rounded-lg transition-colors ${
              autoCruise
                ? isLight
                  ? 'bg-slate-800 text-white'
                  : 'bg-emerald-600 text-white'
                : isLight
                  ? 'text-slate-600 hover:bg-stone-200 hover:text-slate-900'
                  : 'text-slate-300 hover:bg-slate-800 hover:text-white'
            }`}
          >
            <Compass size={13} />
          </button>
          <button
            type="button"
            title={cinemaMode ? '显示界面' : '沉浸纯净模式'}
            aria-label="沉浸纯净模式"
            onClick={() => setCinemaMode((prev) => !prev)}
            className={`inline-flex size-7 items-center justify-center rounded-lg transition-colors ${
              cinemaMode
                ? isLight
                  ? 'bg-slate-800 text-white'
                  : 'bg-slate-700 text-white'
                : isLight
                  ? 'text-slate-600 hover:bg-stone-200 hover:text-slate-900'
                  : 'text-slate-300 hover:bg-slate-800 hover:text-white'
            }`}
          >
            {cinemaMode ? <EyeOff size={13} /> : <Eye size={13} />}
          </button>
          {!cinemaMode && (
            <button
              type="button"
              title="操作说明"
              aria-label="操作说明"
              onClick={() => setHelpOpen((prev) => !prev)}
              className={`inline-flex size-7 items-center justify-center rounded-lg transition-colors ${
                helpOpen
                  ? isLight
                    ? 'bg-stone-200 text-slate-900'
                    : 'bg-slate-800 text-white'
                  : isLight
                    ? 'text-slate-600 hover:bg-stone-200 hover:text-slate-900'
                    : 'text-slate-300 hover:bg-slate-800 hover:text-white'
              }`}
            >
              <HelpCircle size={13} />
            </button>
          )}
        </div>
      </div>
    </div>
  )
}

export default WorldScreen
