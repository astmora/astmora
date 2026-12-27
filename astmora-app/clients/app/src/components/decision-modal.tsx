import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import {
  Bell,
  ChevronLeft,
  ChevronRight,
  ExternalLink,
  ShieldAlert,
  Sparkles,
} from 'lucide-react'
import { useEffect, useMemo, useState } from 'react'

import {
  listAgents,
  listChoices,
  listPendingApprovals,
  watchEvents,
  type ChoiceCard,
  type DecisionPushDetail,
  type SecurityApprovalRequest,
} from '@/api'
import { SingleApprovalCard } from '@/components/approval-card'
import { AstmoraRobotAvatar } from '@/components/astmora-robot-avatar'
import { SingleChoiceCard } from '@/components/choice-card'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import {
  canRequestBrowserNotificationPermission,
  dismissDecisionNotification,
  notifyDecision,
  requestBrowserNotificationPermission,
  syncDocumentDecisionBadge,
} from '@/lib/decision-notifications'
import { useStatusBarVisible } from '@/lib/status-bar'

const OPEN_DECISION_MODAL_EVENT = 'astmora:open-decision-modal'

export function openDecisionModal(key?: string) {
  window.dispatchEvent(new CustomEvent(OPEN_DECISION_MODAL_EVENT, { detail: { key } }))
}

type UnifiedDecisionItem =
  | {
      kind: 'approval'
      key: string
      id: string
      agentId: string
      sessionId: string
      createdAt: string
      priority: number
      request: SecurityApprovalRequest
    }
  | {
      kind: 'choice'
      key: string
      id: string
      agentId: string
      sessionId: string
      createdAt: string
      priority: number
      card: ChoiceCard
    }

function riskPriority(risk: SecurityApprovalRequest['risk']): number {
  switch (risk) {
    case 'critical':
      return 4
    case 'high':
      return 3
    case 'medium':
      return 2
    default:
      return 1
  }
}

function formatSessionBadge(agentId: string, sessionId: string): string {
  const clean = sessionId.trim()
  if (agentId === 'remote-control' || clean.startsWith('cross-group:')) return '跨组远程控制'
  if (!clean || clean === 'main' || clean === `user:${agentId}`) return '主会话'
  if (clean.startsWith('fork:')) return `分支 · ${clean.slice(5, 13)}`
  return clean
}

export function GlobalDecisionCenter() {
  const queryClient = useQueryClient()
  const navigate = useNavigate()
  const [minimizedKeys, setMinimizedKeys] = useState<Record<string, true>>({})
  const [suppressedKeys, setSuppressedKeys] = useState<Record<string, true>>({})
  const [forcedKey, setForcedKey] = useState('')
  const [credentialModalOpen, setCredentialModalOpen] = useState(false)
  const [canAskBrowserNotify, setCanAskBrowserNotify] = useState(
    canRequestBrowserNotificationPermission,
  )
  const statusBarVisible = useStatusBarVisible()

  useEffect(() => {
    const stopWs = watchEvents(() => {}, {
      presence: true,
      onApproval: () => {
        void queryClient.invalidateQueries({ queryKey: ['approvals'] })
        void queryClient.invalidateQueries({ queryKey: ['board'] })
      },
      onChoice: () => {
        void queryClient.invalidateQueries({ queryKey: ['choices'] })
      },
      onCredentialRequest: () => {
        void queryClient.invalidateQueries({ queryKey: ['credential-requests'] })
      },
      onServiceNotices: () => {
        void queryClient.invalidateQueries({ queryKey: ['service-notices'] })
      },
      onResync: () => {
        void queryClient.invalidateQueries({ queryKey: ['approvals'] })
        void queryClient.invalidateQueries({ queryKey: ['choices'] })
        void queryClient.invalidateQueries({ queryKey: ['credential-requests'] })
        void queryClient.invalidateQueries({ queryKey: ['service-notices'] })
        void queryClient.invalidateQueries({ queryKey: ['agents'] })
        void queryClient.invalidateQueries({ queryKey: ['runtime-overview'] })
        void queryClient.invalidateQueries({ queryKey: ['statusbar-mesh'] })
        void queryClient.invalidateQueries({ queryKey: ['clients'] })
        void queryClient.invalidateQueries({ queryKey: ['groups'] })
        void queryClient.invalidateQueries({ queryKey: ['plugins'] })
      },
    })
    return stopWs
  }, [queryClient])

  const approvalsQuery = useQuery({
    queryKey: ['approvals', 'global'],
    queryFn: () => listPendingApprovals(),
    refetchInterval: 10_000,
    staleTime: 2_000,
  })

  const choicesQuery = useQuery({
    queryKey: ['choices', 'global'],
    queryFn: () => listChoices({ pending: true }),
    refetchInterval: 10_000,
    staleTime: 2_000,
  })

  const agentsQuery = useQuery({
    queryKey: ['agents'],
    queryFn: () => listAgents(),
    staleTime: 60_000,
  })

  const agentNameById = useMemo(() => {
    const map = new Map<string, string>()
    for (const agent of agentsQuery.data ?? []) {
      if (agent.id) map.set(agent.id, agent.nickname?.trim() || agent.name || agent.id)
    }
    return map
  }, [agentsQuery.data])

  const items = useMemo<UnifiedDecisionItem[]>(() => {
    const approvals: UnifiedDecisionItem[] = (approvalsQuery.data?.items ?? [])
      .filter((req) => req.gatekeeper_state !== 'hub_reviewing')
      .map((req) => ({
        kind: 'approval',
        key: `approval:${req.id}`,
        id: req.id,
        agentId: req.agent_id,
        sessionId: req.session_id || 'main',
        createdAt: req.created_at || '',
        priority: riskPriority(req.risk),
        request: req,
      }))
    const choices: UnifiedDecisionItem[] = (choicesQuery.data?.items ?? [])
      .filter((card) => card.status === 'pending' && card.gatekeeper_state !== 'hub_reviewing')
      .map((card) => ({
        kind: 'choice',
        key: `choice:${card.id}`,
        id: card.id,
        agentId: card.agent_id,
        sessionId: card.session_id || 'main',
        createdAt: card.created_at || '',
        priority: 2,
        card,
      }))
    return [...approvals, ...choices].sort((a, b) => {
      if (b.priority !== a.priority) return b.priority - a.priority
      return b.createdAt.localeCompare(a.createdAt)
    })
  }, [approvalsQuery.data, choicesQuery.data])

  useEffect(() => {
    syncDocumentDecisionBadge(items.length)
  }, [items.length])

  useEffect(() => {
    const liveKeys = new Set(items.map((item) => item.key))
    setMinimizedKeys((prev) => {
      const stale = Object.keys(prev).filter((k) => !liveKeys.has(k))
      if (stale.length === 0) return prev
      const next = { ...prev }
      for (const k of stale) delete next[k]
      return next
    })
    setSuppressedKeys((prev) => {
      const stale = Object.keys(prev).filter((k) => !liveKeys.has(k))
      if (stale.length === 0) return prev
      const next = { ...prev }
      for (const k of stale) delete next[k]
      return next
    })
    setForcedKey((curr) => (curr && !liveKeys.has(curr) ? '' : curr))
  }, [items])

  useEffect(() => {
    const onDecisionEvent = (ev: Event) => {
      const detail = (ev as CustomEvent<DecisionPushDetail>).detail
      if (!detail || !detail.id || detail.kind === 'credential') return
      const key = `${detail.kind}:${detail.id}`
      if (detail.action === 'resolved') {
        dismissDecisionNotification(key)
        setMinimizedKeys((prev) => {
          if (!prev[key]) return prev
          const next = { ...prev }
          delete next[key]
          return next
        })
        setSuppressedKeys((prev) => {
          if (!prev[key]) return prev
          const next = { ...prev }
          delete next[key]
          return next
        })
        setForcedKey((curr) => (curr === key ? '' : curr))
        void queryClient.invalidateQueries({ queryKey: ['approvals'] })
        void queryClient.invalidateQueries({ queryKey: ['choices'] })
        return
      }

      if (detail.routing && !detail.routing.should_popup) {
        setSuppressedKeys((prev) => ({ ...prev, [key]: true }))
      } else {
        setSuppressedKeys((prev) => {
          if (!prev[key]) return prev
          const next = { ...prev }
          delete next[key]
          return next
        })
        setMinimizedKeys((prev) => {
          if (!prev[key]) return prev
          const next = { ...prev }
          delete next[key]
          return next
        })
      }

      if (detail.routing?.should_notify) {
        const agentLabel = agentNameById.get(detail.agentId) || detail.agentId
        const fullTitle = agentLabel ? `${agentLabel} · ${detail.title}` : detail.title
        notifyDecision({
          key,
          title: fullTitle,
          body: detail.summary || '需要你的决策确认后才能继续执行',
          critical: detail.risk === 'critical' || detail.risk === 'high',
          onOpen: () => openDecisionModal(key),
        })
      }

      void queryClient.invalidateQueries({
        queryKey: [detail.kind === 'approval' ? 'approvals' : 'choices'],
      })
    }

    const onOpenModal = (ev: Event) => {
      const detail = (ev as CustomEvent<{ key?: string }>).detail
      if (detail?.key) {
        setMinimizedKeys((prev) => {
          const next = { ...prev }
          delete next[detail.key!]
          return next
        })
        setSuppressedKeys((prev) => {
          const next = { ...prev }
          delete next[detail.key!]
          return next
        })
        setForcedKey(detail.key)
      } else {
        setMinimizedKeys({})
        setSuppressedKeys({})
        setForcedKey('')
      }
      void queryClient.invalidateQueries({ queryKey: ['approvals'] })
      void queryClient.invalidateQueries({ queryKey: ['choices'] })
    }

    const onCredModalState = (ev: Event) => {
      const open = Boolean((ev as CustomEvent<{ open?: boolean }>).detail?.open)
      setCredentialModalOpen(open)
    }

    window.addEventListener('astmora:decision-event', onDecisionEvent)
    window.addEventListener(OPEN_DECISION_MODAL_EVENT, onOpenModal)
    window.addEventListener('astmora:credential-modal-state', onCredModalState)
    return () => {
      window.removeEventListener('astmora:decision-event', onDecisionEvent)
      window.removeEventListener(OPEN_DECISION_MODAL_EVENT, onOpenModal)
      window.removeEventListener('astmora:credential-modal-state', onCredModalState)
    }
  }, [agentNameById, queryClient])

  const activeItem = useMemo(() => {
    if (items.length === 0) return null
    if (forcedKey) {
      const exact = items.find((item) => item.key === forcedKey)
      if (exact) return exact
    }
    if (credentialModalOpen) return null
    return items.find((item) => !minimizedKeys[item.key] && !suppressedKeys[item.key]) ?? null
  }, [items, forcedKey, credentialModalOpen, minimizedKeys, suppressedKeys])

  const activeIndex = activeItem ? items.findIndex((item) => item.key === activeItem.key) : -1

  function minimizeActive() {
    if (!activeItem) return
    setForcedKey('')
    setMinimizedKeys((prev) => ({ ...prev, [activeItem.key]: true }))
  }

  function stepActive(delta: number) {
    if (items.length <= 1 || activeIndex < 0) return
    const nextIdx = (activeIndex + delta + items.length) % items.length
    const target = items[nextIdx]
    setMinimizedKeys((prev) => {
      const next = { ...prev }
      delete next[target.key]
      return next
    })
    setSuppressedKeys((prev) => {
      const next = { ...prev }
      delete next[target.key]
      return next
    })
    setForcedKey(target.key)
  }

  function jumpToThread(item: UnifiedDecisionItem) {
    const windowParam =
      !item.sessionId || item.sessionId === `user:${item.agentId}` ? 'main' : item.sessionId
    minimizeActive()
    void navigate({
      to: '/',
      search: {
        agent: item.agentId,
        window: windowParam,
      },
    })
  }

  function handleResolved(item: UnifiedDecisionItem) {
    dismissDecisionNotification(item.key)
    setForcedKey('')
    void queryClient.invalidateQueries({ queryKey: ['approvals'] })
    void queryClient.invalidateQueries({ queryKey: ['choices'] })
    void queryClient.invalidateQueries({ queryKey: ['board'] })
    void queryClient.invalidateQueries({ queryKey: ['service-notices'] })
  }

  if (items.length === 0) return null

  return (
    <>
      {activeItem && (
        <Dialog open={true} onOpenChange={(open) => !open && minimizeActive()}>
          <DialogContent
            showCloseButton={false}
            className="max-h-[90vh] overflow-y-auto sm:max-w-2xl"
          >
            <DialogHeader>
              <div className="flex flex-wrap items-center justify-between gap-2">
                <DialogTitle className="flex items-center gap-2 text-sm">
                  {activeItem.kind === 'approval' ? (
                    <ShieldAlert size={15} className="shrink-0 text-amber-400" />
                  ) : (
                    <Sparkles size={15} className="shrink-0 text-brand-bright" />
                  )}
                  <span>{activeItem.kind === 'approval' ? '待你审批决策' : '待你选择确认'}</span>
                  <span className="rounded border border-border bg-muted px-1.5 py-0.5 text-[11px] font-normal text-foreground">
                    {activeItem.kind === 'choice' && activeItem.card.agent_name
                      ? activeItem.card.agent_name
                      : activeItem.agentId === 'remote-control'
                        ? '远程控制授权'
                        : agentNameById.get(activeItem.agentId) || activeItem.agentId || '智能体'}
                  </span>
                  <span className="rounded bg-muted/70 px-1.5 py-0.5 font-mono text-[10.5px] font-normal text-muted-foreground">
                    {formatSessionBadge(activeItem.agentId, activeItem.sessionId)}
                  </span>
                </DialogTitle>

                <div className="flex items-center gap-1.5">
                  {canAskBrowserNotify && (
                    <button
                      type="button"
                      title="开启浏览器系统桌面通知"
                      onClick={() => {
                        void requestBrowserNotificationPermission().then(() => {
                          setCanAskBrowserNotify(canRequestBrowserNotificationPermission())
                        })
                      }}
                      className="inline-flex h-7 items-center gap-1 rounded-md border border-border px-2 text-[11px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                    >
                      <Bell size={11.5} />
                      <span>开启系统通知</span>
                    </button>
                  )}
                  {items.length > 1 && (
                    <div className="inline-flex items-center rounded-md border border-border bg-muted/40 p-0.5 text-[11px]">
                      <button
                        type="button"
                        aria-label="上一条待决策"
                        onClick={() => stepActive(-1)}
                        className="inline-flex size-6 items-center justify-center rounded hover:bg-background"
                      >
                        <ChevronLeft size={13} />
                      </button>
                      <span className="px-1.5 font-mono text-muted-foreground">
                        {activeIndex + 1}/{items.length}
                      </span>
                      <button
                        type="button"
                        aria-label="下一条待决策"
                        onClick={() => stepActive(1)}
                        className="inline-flex size-6 items-center justify-center rounded hover:bg-background"
                      >
                        <ChevronRight size={13} />
                      </button>
                    </div>
                  )}
                  {activeItem.agentId && (
                    <button
                      type="button"
                      onClick={() => jumpToThread(activeItem)}
                      className="inline-flex h-7 items-center gap-1 rounded-md border border-border px-2 text-[11px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                    >
                      <ExternalLink size={11.5} />
                      <span>跳转对话</span>
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={minimizeActive}
                    className="inline-flex h-7 items-center rounded-md border border-border px-2.5 text-[11px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                  >
                    稍后处理
                  </button>
                </div>
              </div>
              <DialogDescription className="text-[11.5px]">
                任务当前已暂停，完成决策后将继续执行；也可在手机或其他已连接设备上同步处理。
              </DialogDescription>
            </DialogHeader>

            {activeItem.kind === 'approval' ? (
              <SingleApprovalCard
                key={activeItem.key}
                request={activeItem.request}
                onResolved={() => handleResolved(activeItem)}
              />
            ) : (
              <SingleChoiceCard
                key={activeItem.key}
                card={activeItem.card}
                onChanged={() => handleResolved(activeItem)}
              />
            )}
          </DialogContent>
        </Dialog>
      )}

      {!activeItem && (
        <div
          className={`fixed bottom-16 right-4 z-50 flex items-center gap-1.5 ${
            statusBarVisible ? 'md:hidden' : 'md:bottom-4'
          }`}
        >
          {canAskBrowserNotify && (
            <button
              type="button"
              title="开启浏览器系统桌面通知"
              onClick={() => {
                void requestBrowserNotificationPermission().then(() => {
                  setCanAskBrowserNotify(canRequestBrowserNotificationPermission())
                })
              }}
              className="inline-flex h-9 items-center gap-1.5 rounded-full border border-border bg-card/95 px-3 text-xs text-muted-foreground shadow-lg backdrop-blur-sm transition-colors hover:border-border-accent hover:text-foreground"
            >
              <Bell size={13} />
              <span className="hidden sm:inline">开启系统通知</span>
            </button>
          )}
          <button
            type="button"
            onClick={() => openDecisionModal()}
            className="inline-flex h-10 items-center gap-2 rounded-full border border-amber-500/50 bg-card/95 pl-2 pr-3.5 text-xs font-medium text-foreground shadow-lg shadow-black/25 backdrop-blur-sm transition-colors hover:border-amber-400 hover:bg-muted"
          >
            <AstmoraRobotAvatar mood="confirm" variant="head" size={24} />
            <span>待决策 {items.length} 项</span>
          </button>
        </div>
      )}
    </>
  )
}
