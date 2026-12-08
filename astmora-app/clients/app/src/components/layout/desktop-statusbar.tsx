import { useQuery } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import {
  Activity,
  ArrowUpCircle,
  Command,
  Cpu,
  KeyRound,
  Laptop,
  Maximize2,
  Network,
  PanelRight,
  ShieldAlert,
  Smartphone,
  X,
} from 'lucide-react'
import { useEffect, useMemo, useRef, useState } from 'react'

import {
  fetchRuntimeOverview,
  getComputeShare,
  listChoices,
  listCredentialRequests,
  listPendingApprovals,
} from '@/api'
import { openCommandMenu } from '@/components/command-menu'
import { openCredentialPromptModal } from '@/components/credential-prompt-modal'
import { openDecisionModal } from '@/components/decision-modal'
import { HostSpaceSwitcher } from '@/components/host-space-switcher'
import {
  triggerUpdateCheckDialog,
  UPDATE_AVAILABLE_EVENT,
  type DesktopUpdateCheck,
} from '@/components/update-manager'
import {
  DESKTOP_STATUSBAR_HEIGHT_PX,
  summarizeStatusBarMesh,
  summarizeStatusBarRuntime,
  useStatusBarItems,
  useStatusBarVisible,
  type StatusBarContribution,
  type StatusBarTone,
} from '@/lib/status-bar'
import {
  closeVirtualScreenPip,
  dockVirtualScreenToWorkbench,
  setVirtualScreenPipMinimized,
  useVirtualScreenState,
} from '@/lib/virtual-screen-store'
import { fetchMeshStatus } from '@/server-base'

function toneClass(tone?: StatusBarTone): string {
  switch (tone) {
    case 'brand':
      return 'bg-brand/15 text-brand hover:bg-brand/25'
    case 'ok':
      return 'text-foreground hover:bg-sidebar-accent'
    case 'warn':
      return 'bg-amber-500/15 text-amber-600 dark:text-amber-400 hover:bg-amber-500/25'
    case 'danger':
      return 'bg-destructive/15 text-destructive hover:bg-destructive/25'
    default:
      return 'text-muted-foreground hover:bg-sidebar-accent hover:text-foreground'
  }
}

function dotClass(tone?: StatusBarTone): string {
  switch (tone) {
    case 'brand':
      return 'bg-brand'
    case 'ok':
      return 'bg-status-online'
    case 'warn':
      return 'bg-amber-400'
    case 'danger':
      return 'bg-destructive'
    default:
      return 'bg-muted-foreground/50'
  }
}

function ContributionButton({ item }: { item: StatusBarContribution }) {
  return (
    <button
      type="button"
      title={item.title || item.label}
      onClick={item.onClick}
      disabled={!item.onClick}
      className={`inline-flex h-5 max-w-[180px] items-center gap-1.5 rounded px-1.5 text-[11px] leading-none transition-colors disabled:cursor-default ${toneClass(item.tone)}`}
    >
      {item.pulse ? (
        <span
          className={`size-1.5 shrink-0 animate-pulse rounded-full ${dotClass(item.tone)}`}
          aria-hidden
        />
      ) : null}
      <span className="truncate">{item.label}</span>
      {item.badge ? (
        <span className="shrink-0 rounded bg-muted/80 px-1 py-0.5 font-mono text-[10px] tabular-nums text-foreground">
          {item.badge}
        </span>
      ) : null}
    </button>
  )
}

export function DesktopStatusBar() {
  const visible = useStatusBarVisible()
  const navigate = useNavigate()
  const [availableUpdate, setAvailableUpdate] = useState<DesktopUpdateCheck | null>(null)
  const [runsOpen, setRunsOpen] = useState(false)
  const runsRef = useRef<HTMLDivElement | null>(null)
  const virtualScreen = useVirtualScreenState()
  const leftSlots = useStatusBarItems('left')
  const rightSlots = useStatusBarItems('right')

  const isMac = useMemo(
    () => typeof navigator !== 'undefined' && /Mac|iPhone|iPad|iPod/i.test(navigator.platform || ''),
    [],
  )

  useEffect(() => {
    const onUpdate = (ev: Event) => {
      const detail = (ev as CustomEvent<DesktopUpdateCheck | null>).detail ?? null
      setAvailableUpdate(detail && detail.available ? detail : null)
    }
    window.addEventListener(UPDATE_AVAILABLE_EVENT, onUpdate)
    return () => window.removeEventListener(UPDATE_AVAILABLE_EVENT, onUpdate)
  }, [])

  useEffect(() => {
    if (!runsOpen) return
    const onPointerDown = (ev: MouseEvent) => {
      if (runsRef.current && !runsRef.current.contains(ev.target as Node)) {
        setRunsOpen(false)
      }
    }
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === 'Escape') setRunsOpen(false)
    }
    document.addEventListener('mousedown', onPointerDown)
    document.addEventListener('keydown', onKeyDown)
    return () => {
      document.removeEventListener('mousedown', onPointerDown)
      document.removeEventListener('keydown', onKeyDown)
    }
  }, [runsOpen])

  // Reuse existing TanStack Query cache keys for zero duplicate network load
  const approvalsQuery = useQuery({
    queryKey: ['approvals', 'global'],
    queryFn: () => listPendingApprovals(),
    enabled: visible,
    refetchInterval: 10_000,
    staleTime: 2_000,
  })
  const choicesQuery = useQuery({
    queryKey: ['choices', 'global'],
    queryFn: () => listChoices({ pending: true }),
    enabled: visible,
    refetchInterval: 10_000,
    staleTime: 2_000,
  })
  const credReqQuery = useQuery({
    queryKey: ['credential-requests'],
    queryFn: () => listCredentialRequests(),
    enabled: visible,
    refetchInterval: 4_000,
    staleTime: 1_500,
  })

  const meshQuery = useQuery({
    queryKey: ['statusbar-mesh'],
    queryFn: () => fetchMeshStatus().catch(() => null),
    enabled: visible,
    refetchInterval: 30_000,
    staleTime: 20_000,
    retry: false,
  })
  const computeShareQuery = useQuery({
    queryKey: ['statusbar-compute-share'],
    queryFn: () => getComputeShare().catch(() => null),
    enabled: visible,
    refetchInterval: 30_000,
    staleTime: 20_000,
    retry: false,
  })
  const runtimeQuery = useQuery({
    queryKey: ['statusbar-runtime'],
    queryFn: () => fetchRuntimeOverview().catch(() => null),
    enabled: visible,
    refetchInterval: 8_000,
    staleTime: 4_000,
    retry: false,
  })

  const decisionCount = useMemo(() => {
    const approvals = (approvalsQuery.data?.items ?? []).filter(
      (req) => req.gatekeeper_state !== 'hub_reviewing',
    ).length
    const choices = (choicesQuery.data?.items ?? []).length
    return approvals + choices
  }, [approvalsQuery.data?.items, choicesQuery.data?.items])

  const pendingCredCount = (credReqQuery.data?.items ?? []).length

  const runtimeSummary = useMemo(
    () => summarizeStatusBarRuntime(runtimeQuery.data),
    [runtimeQuery.data],
  )
  const meshSummary = useMemo(
    () => summarizeStatusBarMesh(meshQuery.data, computeShareQuery.data),
    [meshQuery.data, computeShareQuery.data],
  )

  if (!visible) return null

  const showDockedPip = virtualScreen.pipOpen && virtualScreen.pipMinimized
  const pipTargetLabel =
    virtualScreen.displayId > 0
      ? `#${virtualScreen.displayId}`
      : virtualScreen.display && virtualScreen.display !== 'auto'
        ? virtualScreen.display === '@virtual'
          ? '@virtual'
          : virtualScreen.display.replace(/^\\\\\.\\/, '')
        : '主屏'

  return (
    <footer
      className="relative z-30 hidden w-full shrink-0 select-none items-center justify-between gap-2 border-t border-border bg-sidebar px-2 text-[11px] text-muted-foreground md:flex"
      style={{ height: `${DESKTOP_STATUSBAR_HEIGHT_PX}px` }}
      role="contentinfo"
      aria-label="系统底栏"
    >
      {/* Left: Host space, Mesh / compute share, default model, active background runs, custom left slots */}
      <div className="flex min-w-0 items-center gap-1">
        <HostSpaceSwitcher variant="statusbar" />

        <span className="h-3 w-px shrink-0 bg-border/80" aria-hidden />

        <button
          type="button"
          title={meshSummary.title}
          onClick={() => {
            void navigate({ to: '/settings', search: { tab: 'devices' } })
          }}
          className={`inline-flex h-5 max-w-[170px] items-center gap-1.5 rounded px-1.5 text-[11px] leading-none transition-colors ${toneClass(meshSummary.tone)}`}
        >
          <span
            className={`size-1.5 shrink-0 rounded-full ${
              meshSummary.online ? 'bg-status-online' : 'bg-muted-foreground/40'
            }`}
            aria-hidden
          />
          <Network size={11} strokeWidth={1.7} className="shrink-0 opacity-80" />
          <span className="truncate">{meshSummary.label}</span>
        </button>

        {runtimeSummary.defaultModel ? (
          <>
            <span className="hidden h-3 w-px shrink-0 bg-border/80 lg:inline-block" aria-hidden />
            <button
              type="button"
              title={`默认模型：${runtimeSummary.defaultModel}（点击管理模型与渠道）`}
              onClick={() => {
                void navigate({ to: '/settings', search: { tab: 'models' } })
              }}
              className="hidden h-5 max-w-[160px] items-center gap-1 rounded px-1.5 text-[11px] leading-none text-muted-foreground transition-colors hover:bg-sidebar-accent hover:text-foreground lg:inline-flex"
            >
              <Cpu size={11} strokeWidth={1.7} className="shrink-0 opacity-75" />
              <span className="truncate font-mono text-[10.5px]">{runtimeSummary.defaultModel}</span>
            </button>
          </>
        ) : null}

        {runtimeSummary.label ? (
          <>
            <span className="h-3 w-px shrink-0 bg-border/80" aria-hidden />
            <div ref={runsRef} className="relative flex items-center">
              <button
                type="button"
                aria-expanded={runsOpen}
                title="查看跨窗口活跃智能体与后台任务"
                onClick={() => setRunsOpen((v) => !v)}
                className={`inline-flex h-5 items-center gap-1.5 rounded px-1.5 text-[11px] font-medium leading-none transition-colors ${toneClass(runtimeSummary.tone)}`}
              >
                <span
                  className={`size-1.5 shrink-0 animate-pulse rounded-full ${dotClass(runtimeSummary.tone)}`}
                  aria-hidden
                />
                <Activity size={11} strokeWidth={1.7} className="shrink-0" />
                <span className="tabular-nums">{runtimeSummary.label}</span>
              </button>

              {runsOpen ? (
                <div
                  className="absolute bottom-full left-0 z-50 mb-1.5 w-80 overflow-hidden rounded-lg border border-border bg-popover text-popover-foreground shadow-xl"
                  role="region"
                  aria-label="跨窗口运行中的任务"
                >
                  <div className="flex items-center justify-between border-b border-border px-3 py-2">
                    <span className="text-xs font-medium text-foreground">
                      运行中任务（{runtimeSummary.activeCount}）
                    </span>
                    <button
                      type="button"
                      onClick={() => {
                        setRunsOpen(false)
                        void navigate({ to: '/kanban', search: { mode: 'runtime' } })
                      }}
                      className="text-[11px] text-muted-foreground transition-colors hover:text-foreground"
                    >
                      打开总览
                    </button>
                  </div>
                  {runtimeSummary.activeRuns.length === 0 ? (
                    <p className="px-3 py-3 text-xs text-muted-foreground">
                      {runtimeSummary.draining
                        ? '系统正在排空等待升级/重启。'
                        : '当前为后台系统任务运行中。'}
                    </p>
                  ) : (
                    <ul className="max-h-64 divide-y divide-border overflow-y-auto">
                      {runtimeSummary.activeRuns.map((run) => (
                        <li key={run.id}>
                          <button
                            type="button"
                            onClick={() => {
                              setRunsOpen(false)
                              if (run.agentId) {
                                void navigate({
                                  to: '/',
                                  search: {
                                    agent: run.agentId,
                                    window: run.sessionId === 'main' ? '' : run.sessionId,
                                  },
                                })
                              }
                            }}
                            className="flex w-full flex-col gap-0.5 px-3 py-2 text-left transition-colors hover:bg-accent/60"
                          >
                            <div className="flex items-center justify-between gap-2">
                              <span className="truncate text-xs font-medium text-foreground">
                                {run.agentName}
                              </span>
                              {run.model ? (
                                <span className="shrink-0 truncate font-mono text-[10px] text-muted-foreground">
                                  {run.model}
                                </span>
                              ) : null}
                            </div>
                            <p className="truncate text-[11px] text-muted-foreground">
                              {run.lastTool ? `工具：${run.lastTool} · ${run.title}` : run.title}
                            </p>
                          </button>
                        </li>
                      ))}
                    </ul>
                  )}
                </div>
              ) : null}
            </div>
          </>
        ) : null}

        {leftSlots.map((item) => (
          <ContributionButton key={item.id} item={item} />
        ))}
      </div>

      {/* Right: Custom right slots, pending credentials/decisions, docked virtual screen PiP, update badge, command menu */}
      <div className="flex shrink-0 items-center gap-1">
        {rightSlots.map((item) => (
          <ContributionButton key={item.id} item={item} />
        ))}

        {pendingCredCount > 0 ? (
          <button
            type="button"
            title={`有 ${pendingCredCount} 项待填写凭证请求，点击打开`}
            onClick={() => openCredentialPromptModal()}
            className="inline-flex h-5 items-center gap-1.5 rounded bg-sky-500/15 px-1.5 text-[11px] font-medium leading-none text-sky-600 transition-colors hover:bg-sky-500/25 dark:text-sky-400"
          >
            <span className="size-1.5 animate-pulse rounded-full bg-sky-400" aria-hidden />
            <KeyRound size={11} strokeWidth={1.7} />
            <span className="tabular-nums">待填凭证 {pendingCredCount}</span>
          </button>
        ) : null}

        {decisionCount > 0 ? (
          <button
            type="button"
            title={`有 ${decisionCount} 项跨窗口待审批或待决策，点击处理`}
            onClick={() => openDecisionModal()}
            className="inline-flex h-5 items-center gap-1.5 rounded bg-amber-500/15 px-1.5 text-[11px] font-medium leading-none text-amber-600 transition-colors hover:bg-amber-500/25 dark:text-amber-400"
          >
            <span className="size-1.5 animate-pulse rounded-full bg-amber-400" aria-hidden />
            <ShieldAlert size={11} strokeWidth={1.7} />
            <span className="tabular-nums">待决策 {decisionCount}</span>
          </button>
        ) : null}

        {showDockedPip ? (
          <div
            className="inline-flex h-5 items-center gap-1 rounded border border-border/80 bg-background/80 pl-1.5 pr-0.5 text-[11px] leading-none text-foreground"
            aria-label="底栏停靠的虚拟屏"
          >
            <span className="size-1.5 shrink-0 rounded-full bg-emerald-500" aria-hidden />
            {virtualScreen.displayId > 0 ? (
              <Smartphone size={11} className="shrink-0 text-muted-foreground" />
            ) : (
              <Laptop size={11} className="shrink-0 text-muted-foreground" />
            )}
            <span className="max-w-[90px] truncate">虚拟屏</span>
            <span className="rounded bg-muted px-1 py-0.5 font-mono text-[9.5px] text-muted-foreground">
              {pipTargetLabel}
            </span>
            <button
              type="button"
              title="展开虚拟屏小窗"
              onClick={() => setVirtualScreenPipMinimized(false)}
              className="inline-flex size-4 items-center justify-center rounded text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              <Maximize2 size={10} />
            </button>
            <button
              type="button"
              title="收回至右侧工作台"
              onClick={() => dockVirtualScreenToWorkbench()}
              className="inline-flex size-4 items-center justify-center rounded text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              <PanelRight size={10} />
            </button>
            <button
              type="button"
              title="关闭虚拟屏小窗"
              onClick={() => closeVirtualScreenPip()}
              className="inline-flex size-4 items-center justify-center rounded text-muted-foreground hover:bg-destructive/15 hover:text-destructive"
            >
              <X size={10} />
            </button>
          </div>
        ) : null}

        {availableUpdate ? (
          <button
            type="button"
            title={`发现新版本 v${availableUpdate.latest_version}，点击查看更新`}
            onClick={() => triggerUpdateCheckDialog()}
            className="inline-flex h-5 items-center gap-1 rounded bg-brand/15 px-1.5 text-[11px] font-medium leading-none text-brand transition-colors hover:bg-brand/25"
          >
            <ArrowUpCircle size={11} strokeWidth={1.8} />
            <span>v{availableUpdate.latest_version}</span>
          </button>
        ) : null}

        <button
          type="button"
          title={`打开命令面板 (${isMac ? '⌘K' : 'Ctrl+K'})`}
          onClick={() => openCommandMenu()}
          className="inline-flex h-5 items-center gap-1 rounded px-1.5 text-[11px] leading-none text-muted-foreground transition-colors hover:bg-sidebar-accent hover:text-foreground"
        >
          <Command size={11} strokeWidth={1.7} />
          <span className="font-mono text-[10px]">{isMac ? '⌘K' : 'Ctrl+K'}</span>
        </button>
      </div>
    </footer>
  )
}
