import { useQuery, useQueryClient } from '@tanstack/react-query'
import {
  ChevronDown,
  ChevronUp,
  Compass,
  Crosshair,
  Crown,
  Eye,
  EyeOff,
  Globe,
  HelpCircle,
  MessageSquare,
  Minus,
  Monitor,
  Plus,
  Send,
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
  steerChat,
  stopChat,
  type Agent,
  type RunEvent,
  type SecurityApprovalDecision,
} from '@/api'
import { WorldChatDrawer } from '@/components/world/world-chat-drawer'
import {
  AstmoraWorldEngine,
  type ProjectedRoomOverlay,
  type ProjectedWorkerOverlay,
} from '@/components/world/world-engine'
import { listDevices } from '@/device'
import { classifyCommandRisks } from '@/lib/process-step'
import { useIsTabActive } from '@/lib/tab-route-context'
import {
  applyWorldRunEvent,
  buildDemoAssistantReply,
  buildInitialDemoMessages,
  createInitialWorldLiveTurn,
  latestLiveToolLabel,
  normalizeWorldSessionId,
  worldTurnKey,
  type WorldDemoMessage,
  type WorldLiveTurn,
} from '@/lib/world-chat-state'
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

export function WorldScreen() {
  const isTabActive = useIsTabActive()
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
  const [quickDraft, setQuickDraft] = useState('')

  // Live direct conversations (keyed by `${agentId}::${sessionId}` so parallel chats survive switching workers)
  const [liveTurns, setLiveTurns] = useState<Record<string, WorldLiveTurn>>({})
  const liveTurnsRef = useRef<Record<string, WorldLiveTurn>>({})
  const liveAbortRefs = useRef<Map<string, AbortController>>(new Map())

  const updateLiveTurns = useCallback(
    (updater: (prev: Record<string, WorldLiveTurn>) => Record<string, WorldLiveTurn>) => {
      const next = updater(liveTurnsRef.current)
      liveTurnsRef.current = next
      setLiveTurns(next)
    },
    [],
  )

  // Local interactive states for demo sandbox & campus feed telemetry
  const [demoResolvedMap, setDemoResolvedMap] = useState<
    Record<string, 'allowed' | 'downgraded' | 'denied'>
  >({})
  const [demoWorkingKeys, setDemoWorkingKeys] = useState<Record<string, string>>({})
  const [demoChats, setDemoChats] = useState<Record<string, WorldDemoMessage[]>>({})
  const [demoTypingMap, setDemoTypingMap] = useState<Record<string, boolean>>({})
  const demoTimersRef = useRef<number[]>([])
  const [demoFeedExtras, setDemoFeedExtras] = useState<WorldFeedItem[]>([])
  const [liveFeedExtras, setLiveFeedExtras] = useState<WorldFeedItem[]>([])

  const canvasContainerRef = useRef<HTMLDivElement | null>(null)
  const engineRef = useRef<AstmoraWorldEngine | null>(null)
  const overlayRefs = useRef<Map<string, HTMLDivElement>>(new Map())
  const roomOverlayRefs = useRef<Map<string, HTMLDivElement>>(new Map())

  // Abort active streams and clear demo timers on unmount
  useEffect(() => {
    const aborts = liveAbortRefs.current
    const timers = demoTimersRef.current
    return () => {
      for (const controller of aborts.values()) {
        controller.abort()
      }
      aborts.clear()
      for (const id of timers) {
        window.clearTimeout(id)
      }
      timers.length = 0
    }
  }, [])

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

  const agentsById = useMemo(() => {
    const map = new Map<string, Agent>()
    for (const agent of agentsQuery.data ?? []) {
      map.set(agent.id, agent)
    }
    return map
  }, [agentsQuery.data])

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

    // Reflect active in-world direct chat streams immediately on the 3D avatars & telemetry
    const activeByAgent = new Map<string, WorldLiveTurn>()
    const activeByKey = new Map<string, WorldLiveTurn>()
    for (const turn of Object.values(liveTurns)) {
      if (!turn.streaming) continue
      activeByKey.set(turn.turnKey, turn)
      if (!activeByAgent.has(turn.agentId)) {
        activeByAgent.set(turn.agentId, turn)
      }
    }

    const workers: WorldWorker[] =
      activeByKey.size === 0
        ? live.workers
        : live.workers.map((w): WorldWorker => {
            const directTurn =
              activeByKey.get(worldTurnKey(w.agentId, w.sessionId)) ??
              (w.sessionId === 'main' ? activeByAgent.get(w.agentId) : undefined)
            if (!directTurn) return w
            const toolLabel = latestLiveToolLabel(directTurn)
            return {
              ...w,
              status: w.status === 'approval' ? 'approval' : 'working',
              taskTitle:
                w.taskTitle.startsWith('待命中') || !w.taskTitle
                  ? directTurn.userText.slice(0, 48)
                  : w.taskTitle,
              liveTool: toolLabel || w.liveTool,
            }
          })

    const rooms =
      activeByKey.size === 0
        ? live.rooms
        : live.rooms.map((room) => {
            const roomWorkers = workers.filter((w) => w.roomId === room.id)
            return {
              ...room,
              workerCount: roomWorkers.length,
              workingCount: roomWorkers.filter((w) => w.status === 'working').length,
              approvalCount: roomWorkers.filter((w) => w.status === 'approval').length,
            }
          })

    return {
      ...live,
      rooms,
      workers,
      feed: [...liveFeedExtras, ...live.feed].slice(0, 40),
      telemetry: {
        ...live.telemetry,
        workingCount: workers.filter((w) => w.status === 'working').length,
        approvalCount: workers.filter((w) => w.status === 'approval').length,
        errorCount: workers.filter((w) => w.status === 'error').length,
      },
    }
  }, [
    agentsQuery.data,
    approvalsQuery.data?.items,
    demoFeedExtras,
    demoResolvedMap,
    demoWorkingKeys,
    devicesQuery.data,
    liveFeedExtras,
    liveTurns,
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
      snapshot.workers[0] ??
      null,
    [snapshot.workers],
  )
  const commandTarget = selectedWorker ?? hubCommander

  const labelPriorityRef = useRef<Map<string, number>>(new Map())
  useEffect(() => {
    const map = new Map<string, number>()
    for (const w of snapshot.workers) {
      let score = 0
      if (w.key === selectedKey) score += 100
      if (w.key === hoveredKey) score += 80
      if (w.status === 'approval') score += 50
      if (w.isHubCommander) score += 40
      if (w.status === 'error') score += 35
      if (w.status === 'working') score += 20
      map.set(w.key, score)
    }
    labelPriorityRef.current = map
  }, [hoveredKey, selectedKey, snapshot.workers])

  const handleProject = useCallback((items: ProjectedWorkerOverlay[]) => {
    const placed: Array<{ left: number; top: number; right: number; bottom: number }> = []
    const prioritized = [...items].sort((a, b) => {
      const pa = labelPriorityRef.current.get(a.key) ?? 0
      const pb = labelPriorityRef.current.get(b.key) ?? 0
      if (pa !== pb) return pb - pa
      return a.distance - b.distance
    })

    for (const item of prioritized) {
      const el = overlayRefs.current.get(item.key)
      if (!el) continue
      if (!item.visible || el.childElementCount === 0) {
        el.style.opacity = '0'
        el.style.pointerEvents = 'none'
        continue
      }

      const w = el.offsetWidth || 124
      const h = el.offsetHeight || 28
      let x = Math.round(item.x)
      let y = Math.round(item.y)

      // Resolve 2D label collisions cleanly by lifting lower-priority neighbors
      const padX = 6
      const padY = 5
      for (let attempt = 0; attempt < 5; attempt++) {
        const left = x - w / 2 - padX
        const right = x + w / 2 + padX
        const top = y - h - padY
        const bottom = y + padY
        const hit = placed.find(
          (box) => left < box.right && right > box.left && top < box.bottom && bottom > box.top,
        )
        if (!hit) break
        y = Math.round(hit.top - padY)
      }

      placed.push({ left: x - w / 2, top: y - h, right: x + w / 2, bottom: y })
      el.style.transform = `translate3d(${x}px, ${y}px, 0) translate(-50%, -100%)`
      el.style.opacity = '1'
      el.style.pointerEvents = 'auto'
      el.style.zIndex = String(
        Math.max(10, Math.round(500 - item.distance * 10 + (labelPriorityRef.current.get(item.key) ?? 0))),
      )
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

  const handleResolveDemoApproval = useCallback(
    (
      worker: WorldWorker,
      approval: WorldApprovalLike,
      decision: SecurityApprovalDecision,
    ) => {
      const outcome =
        decision === 'deny' ? 'denied' : decision === 'downgrade' ? 'downgraded' : 'allowed'
      setDemoResolvedMap((prev) => ({ ...prev, [approval.id]: outcome }))
      const verb =
        decision === 'deny' ? '已拒绝' : decision === 'downgrade' ? '已降级安全执行' : '已放行'
      const now = new Date().toISOString()

      setDemoFeedExtras((prev) => [
        {
          id: `demo-res-${Date.now()}`,
          ts: now,
          category: 'approval',
          actor: worker.name,
          agentId: worker.agentId,
          sessionId: worker.sessionId,
          text: `${verb}：${approval.title || approval.summary}`,
          tone: decision === 'deny' ? 'warn' : 'ok',
        },
        ...prev,
      ])

      const replyText =
        decision === 'deny'
          ? `收到，已中止「${approval.summary}」。请告诉我你希望改用什么方案。`
          : decision === 'downgrade'
            ? `已按安全降级方式（${approval.downgrade_label || '安全模式'}）继续执行，完成后会直接在这里回报。`
            : `已收到放行确认，正在继续执行「${approval.summary}」。`

      setDemoChats((prev) => {
        const base = prev[worker.key] ?? buildInitialDemoMessages(worker)
        return {
          ...prev,
          [worker.key]: [
            ...base,
            {
              id: `demo-appr-msg-${Date.now()}`,
              role: 'assistant',
              ts: now,
              text: replyText,
            },
          ],
        }
      })
    },
    [],
  )

  const handleDemoSend = useCallback((worker: WorldWorker, text: string) => {
    const now = new Date().toISOString()
    setDemoChats((prev) => {
      const base = prev[worker.key] ?? buildInitialDemoMessages(worker)
      return {
        ...prev,
        [worker.key]: [
          ...base,
          {
            id: `demo-u-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
            role: 'user',
            ts: now,
            text,
          },
        ],
      }
    })
    setDemoTypingMap((prev) => ({ ...prev, [worker.key]: true }))
    setDemoWorkingKeys((prev) => ({ ...prev, [worker.key]: text }))
    setDemoFeedExtras((prev) => [
      {
        id: `demo-user-${Date.now()}`,
        ts: now,
        category: 'chat',
        actor: `我 → ${worker.name}`,
        agentId: worker.agentId,
        sessionId: worker.sessionId,
        text,
        tone: 'info',
      },
      ...prev,
    ])

    const timerId = window.setTimeout(() => {
      const replyTs = new Date().toISOString()
      const reply = buildDemoAssistantReply(worker, text)
      setDemoChats((prev) => {
        const base = prev[worker.key] ?? buildInitialDemoMessages(worker)
        return {
          ...prev,
          [worker.key]: [
            ...base,
            {
              id: `demo-a-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
              role: 'assistant',
              ts: replyTs,
              text: reply,
            },
          ],
        }
      })
      setDemoTypingMap((prev) => ({ ...prev, [worker.key]: false }))
      setDemoFeedExtras((prev) => [
        {
          id: `demo-reply-${Date.now()}`,
          ts: replyTs,
          category: 'chat',
          actor: worker.name,
          agentId: worker.agentId,
          sessionId: worker.sessionId,
          text: reply.replace(/\s+/g, ' ').slice(0, 140),
          tone: 'ok',
        },
        ...prev,
      ])
    }, 520)
    demoTimersRef.current.push(timerId)
  }, [])

  const handleSendLiveMessage = useCallback(
    async ({
      worker,
      sessionId: rawSessionId,
      message,
    }: {
      worker: WorldWorker
      sessionId: string
      message: string
    }) => {
      const sessionId = normalizeWorldSessionId(worker.agentId, rawSessionId)
      const tKey = worldTurnKey(worker.agentId, sessionId)

      liveAbortRefs.current.get(tKey)?.abort()
      const controller = new AbortController()
      liveAbortRefs.current.set(tKey, controller)

      const nowIso = new Date().toISOString()
      const initialTurn = createInitialWorldLiveTurn({
        agentId: worker.agentId,
        sessionId,
        workerKey: worker.key,
        workerName: worker.name,
        userText: message,
        startedAt: nowIso,
      })

      updateLiveTurns((prev) => ({ ...prev, [tKey]: initialTurn }))
      setLiveFeedExtras((prev) => [
        {
          id: `live-user-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
          ts: nowIso,
          category: 'chat',
          actor: `我 → ${worker.name}`,
          agentId: worker.agentId,
          sessionId,
          text: message.replace(/\s+/g, ' ').slice(0, 140),
          tone: 'info',
        },
        ...prev,
      ])

      let sawError = false
      try {
        await sendChat(
          worker.agentId,
          message,
          sessionId,
          (event: RunEvent) => {
            if (controller.signal.aborted || liveAbortRefs.current.get(tKey) !== controller) {
              return
            }
            if (event.event === 'error') sawError = true
            const current = liveTurnsRef.current[tKey]
            if (!current) return
            const { turn: nextTurn, feedItem } = applyWorldRunEvent(current, event)
            updateLiveTurns((prev) => ({ ...prev, [tKey]: nextTurn }))
            if (feedItem) {
              setLiveFeedExtras((prev) => [feedItem, ...prev].slice(0, 40))
            }
          },
          controller.signal,
        )

        if (controller.signal.aborted || liveAbortRefs.current.get(tKey) !== controller) {
          return
        }

        await Promise.allSettled([
          queryClient.refetchQueries({
            queryKey: ['world-chat-journal', worker.agentId, sessionId],
          }),
          queryClient.invalidateQueries({ queryKey: ['journal', worker.agentId, sessionId] }),
          queryClient.invalidateQueries({ queryKey: ['world-runtime-overview'] }),
          queryClient.invalidateQueries({ queryKey: ['world-pending-approvals'] }),
          queryClient.invalidateQueries({
            queryKey: ['world-pending-choices', worker.agentId, sessionId],
          }),
          queryClient.invalidateQueries({ queryKey: ['agents'] }),
        ])

        if (liveAbortRefs.current.get(tKey) === controller && !sawError) {
          updateLiveTurns((prev) => {
            const next = { ...prev }
            delete next[tKey]
            return next
          })
        }
      } catch (err) {
        if (controller.signal.aborted) return
        const errMsg = err instanceof Error ? err.message : '发送消息失败'
        updateLiveTurns((prev) => {
          const current = prev[tKey]
          if (!current) return prev
          return {
            ...prev,
            [tKey]: {
              ...current,
              streaming: false,
              statusText: '',
              error: errMsg,
            },
          }
        })
        setLiveFeedExtras((prev) => [
          {
            id: `live-catch-${Date.now()}`,
            ts: new Date().toISOString(),
            category: 'system',
            actor: worker.name,
            agentId: worker.agentId,
            sessionId,
            text: errMsg,
            tone: 'danger',
          },
          ...prev,
        ])
      } finally {
        if (liveAbortRefs.current.get(tKey) === controller) {
          liveAbortRefs.current.delete(tKey)
        }
      }
    },
    [queryClient, updateLiveTurns],
  )

  const handleStopLiveTurn = useCallback(
    (agentId: string, rawSessionId: string) => {
      const sessionId = normalizeWorldSessionId(agentId, rawSessionId)
      const tKey = worldTurnKey(agentId, sessionId)
      liveAbortRefs.current.get(tKey)?.abort()
      liveAbortRefs.current.delete(tKey)

      updateLiveTurns((prev) => {
        const current = prev[tKey]
        if (!current) return prev
        if (!current.answer.trim() && current.tools.length === 0) {
          const next = { ...prev }
          delete next[tKey]
          return next
        }
        return {
          ...prev,
          [tKey]: {
            ...current,
            streaming: false,
            statusText: '已停止生成',
          },
        }
      })

      void stopChat(agentId, sessionId)
        .catch(() => {})
        .finally(() => {
          void queryClient.invalidateQueries({
            queryKey: ['world-chat-journal', agentId, sessionId],
          })
          void queryClient.invalidateQueries({ queryKey: ['world-runtime-overview'] })
        })
    },
    [queryClient, updateLiveTurns],
  )

  const handleDismissLiveTurn = useCallback(
    (agentId: string, rawSessionId: string) => {
      const tKey = worldTurnKey(agentId, rawSessionId)
      updateLiveTurns((prev) => {
        if (!prev[tKey]) return prev
        const next = { ...prev }
        delete next[tKey]
        return next
      })
    },
    [updateLiveTurns],
  )

  async function handleSubmitSpotlightBar() {
    const text = quickDraft.trim()
    const target = commandTarget
    if (!text || !target) return
    setQuickDraft('')

    // Immediately focus target & open in-world direct chat drawer — never navigate away
    selectAndFocusWorker(target.key)

    if (mode === 'demo') {
      handleDemoSend(target, text)
      return
    }

    const sessionId = normalizeWorldSessionId(target.agentId, target.sessionId)
    const tKey = worldTurnKey(target.agentId, sessionId)
    if (liveTurnsRef.current[tKey]?.streaming) {
      try {
        await steerChat(target.agentId, text, sessionId)
      } catch {
        // Error surfaces if user retries directly inside drawer
      }
      return
    }

    await handleSendLiveMessage({
      worker: target,
      sessionId,
      message: text,
    })
  }

  const liveIdleSuggestion =
    mode === 'live' &&
    !overviewQuery.isLoading &&
    !agentsQuery.isLoading &&
    snapshot.telemetry.workingCount === 0 &&
    snapshot.telemetry.approvalCount === 0

  const hudPanelClass = isLight
    ? 'border-stone-300/85 bg-[#faf7f2]/88 text-slate-800 shadow-[0_8px_28px_rgba(36,28,18,0.08)] backdrop-blur-xl'
    : 'border-slate-700/70 bg-slate-950/84 text-slate-100 shadow-[0_10px_32px_rgba(0,0,0,0.46)] backdrop-blur-xl'

  const pillButtonClass = isLight
    ? 'border-stone-300/85 bg-[#faf7f2]/88 text-slate-700 hover:border-stone-400 hover:text-slate-950 shadow-[0_4px_16px_rgba(36,28,18,0.07)] backdrop-blur-xl'
    : 'border-slate-700/70 bg-slate-950/84 text-slate-200 hover:border-slate-500 hover:text-white shadow-lg backdrop-blur-xl'

  const rootBgClass = isLight ? 'bg-[#e4ddd2] text-slate-900' : 'bg-[#090d14] text-slate-100'
  const showChatDrawer = Boolean(selectedWorker && !cinemaMode)

  const activityFeedPanel = feedOpen ? (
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
                        ? 'cursor-pointer hover:bg-stone-200/70'
                        : 'cursor-pointer hover:bg-slate-800/70'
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
  ) : null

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

      {/* On-Demand Projected 2D Overlays (Shaniu, active/approval/error, hovered, or selected) */}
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
                      className={`max-w-[164px] rounded-lg border px-2 py-0.5 text-[10px] shadow-sm backdrop-blur-md transition-transform group-hover:scale-[1.03] ${
                        isLight
                          ? 'border-amber-300 bg-[#fffdf8]/95 text-amber-900'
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
                      className={`flex max-w-[152px] items-center gap-1 rounded-md border px-2 py-0.5 text-[10px] shadow-sm backdrop-blur-md ${
                        isLight
                          ? 'border-stone-300 bg-[#fffdf9]/92 text-slate-700'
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
            <span>{hubCommander?.name?.split(' · ')[0] || 'Astmora'}</span>
          </button>

          <button
            type="button"
            onClick={() => {
              setSelectedKey(null)
              engineRef.current?.setSelectedWorker(null)
              engineRef.current?.focusWallScreen()
            }}
            className={`inline-flex h-8 items-center gap-1 rounded-xl border px-2.5 text-[11px] font-medium transition-colors ${pillButtonClass}`}
          >
            <Monitor size={12} />
            <span>任务大屏</span>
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

      {/* Direct In-World Worker Conversation Drawer (replaces navigating away to '/') */}
      {showChatDrawer && selectedWorker && (
        <WorldChatDrawer
          worker={selectedWorker}
          agent={agentsById.get(selectedWorker.agentId) ?? null}
          mode={mode}
          isLight={isLight}
          isTabActive={isTabActive}
          liveTurns={liveTurns}
          pendingApprovals={approvalsQuery.data?.items ?? []}
          demoMessages={demoChats[selectedWorker.key] ?? []}
          demoTyping={Boolean(demoTypingMap[selectedWorker.key])}
          onSendLiveMessage={handleSendLiveMessage}
          onStopLiveTurn={handleStopLiveTurn}
          onDismissLiveTurn={handleDismissLiveTurn}
          onDemoSend={handleDemoSend}
          onApprovalResolved={() => {
            void approvalsQuery.refetch()
            void overviewQuery.refetch()
            void queryClient.invalidateQueries({ queryKey: ['agents'] })
          }}
          onResolveDemoApproval={handleResolveDemoApproval}
          onClose={() => setSelectedKey(null)}
        />
      )}

      {/* Bottom Controls: Spotlight Command Bar (overview) OR Compact Activity Dock (while chatting) */}
      {!cinemaMode &&
        (showChatDrawer ? (
          <div className="pointer-events-auto absolute bottom-3 left-3 z-20 flex w-[min(420px,calc(100vw-24px))] flex-col items-start gap-2">
            {activityFeedPanel && <div className="w-full">{activityFeedPanel}</div>}
            <button
              type="button"
              onClick={() => setFeedOpen((prev) => !prev)}
              className={`inline-flex h-9 items-center gap-1.5 rounded-xl border px-3 text-[11px] font-medium transition-colors ${pillButtonClass}`}
            >
              <span>动态 · {snapshot.feed.length}</span>
              {feedOpen ? <ChevronDown size={11} /> : <ChevronUp size={11} />}
            </button>
          </div>
        ) : (
          <div className="pointer-events-auto absolute inset-x-3 bottom-3 z-20 mx-auto flex max-w-[520px] flex-col gap-2 lg:right-auto lg:left-1/2 lg:mx-0 lg:w-[min(520px,calc(100vw-440px))] lg:-translate-x-1/2">
            {activityFeedPanel}

            <form
              onSubmit={(e) => {
                e.preventDefault()
                void handleSubmitSpotlightBar()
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
                <button
                  type="button"
                  title={`打开 ${commandTarget.name} 对话面板`}
                  onClick={() => selectAndFocusWorker(commandTarget.key)}
                  className={`inline-flex shrink-0 items-center gap-1 rounded-lg px-1.5 py-0.5 text-[10.5px] font-medium transition-opacity hover:opacity-85 ${
                    commandTarget.isHubCommander
                      ? isLight
                        ? 'bg-amber-100 text-amber-800'
                        : 'bg-amber-500/20 text-amber-200'
                      : isLight
                        ? 'bg-stone-200 text-slate-700'
                        : 'bg-slate-800 text-slate-200'
                  }`}
                >
                  {commandTarget.isHubCommander ? (
                    <Crown size={10} />
                  ) : (
                    <MessageSquare size={10} />
                  )}
                  <span>@{commandTarget.badge}</span>
                </button>
              )}

              <input
                value={quickDraft}
                onChange={(e) => setQuickDraft(e.target.value)}
                disabled={!commandTarget}
                placeholder={
                  commandTarget
                    ? `直接和 ${commandTarget.name} 对话…`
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
                disabled={!commandTarget || !quickDraft.trim()}
                className={`inline-flex h-7 shrink-0 items-center gap-1 rounded-xl px-2.5 text-[11px] font-medium text-white transition-colors disabled:opacity-40 ${
                  isLight ? 'bg-slate-800 hover:bg-slate-700' : 'bg-emerald-600 hover:bg-emerald-500'
                }`}
              >
                <Send size={11} />
                <span>发送</span>
              </button>
            </form>
          </div>
        ))}

      {/* Minimal Bottom-Right Control Dock */}
      <div
        className={`pointer-events-auto absolute right-3 z-20 flex flex-col items-end gap-2 ${
          cinemaMode || showChatDrawer ? 'bottom-3' : 'bottom-16 lg:bottom-3'
        }`}
      >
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
