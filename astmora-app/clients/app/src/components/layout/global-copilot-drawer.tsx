import { useQuery } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import { Camera, Compass, Eye, Hand, MapPin, ShieldAlert } from 'lucide-react'
import { useCallback, useEffect, useMemo, useState } from 'react'

import { listAgents, type Agent } from '@/api'
import {
  TopologyChatPane,
  type TopologyChatBeforeSendResult,
  type TopologyChatTargetOption,
} from '@/components/kanban/topology-chat-pane'
import { appendBrowserAgentQuery, APPS_BROWSER_AGENT_ID } from '@/lib/apps-cdp-browser'
import {
  formatLeaseRemaining,
  readPreferredCollabAgentId,
  writePreferredCollabAgentId,
  type BrowserLeaseMode,
  type BrowserPageContext,
  type BrowserTabLease,
} from '@/lib/browser-collab'
import {
  setGlobalCopilotDrawerOpen,
  toggleGlobalCopilotDrawer,
  useGlobalUiDockState,
} from '@/lib/global-ui-dock'
import {
  formatWorkbenchPagePrompt,
  getPageQuickPrompts,
  pageBindingKey,
  resolveDefaultAgentForPage,
  useActivePageContext,
} from '@/lib/page-context'
import { apiUrl } from '@/server-base'

export function GlobalCopilotDrawer() {
  const navigate = useNavigate()
  const { copilotOpen } = useGlobalUiDockState()
  const pageCtx = useActivePageContext()

  const [manualSelectionByPage, setManualSelectionByPage] = useState<
    Record<string, { agentId: string; sessionId: string }>
  >({})
  const [includePageContext, setIncludePageContext] = useState(true)
  const [includeScreenshot, setIncludeScreenshot] = useState(true)
  const [leaseBusy, setLeaseBusy] = useState(false)
  const [leaseError, setLeaseError] = useState('')
  const [expanded, setExpanded] = useState(false)
  const [focusTick, setFocusTick] = useState(0)
  const [nowMs, setNowMs] = useState(() => Date.now())

  const embedded = pageCtx.embedded
  const inCdpMode = Boolean(embedded?.inCdpMode)
  const activeLease = embedded?.activeLease ?? null

  // Global shortcuts: Ctrl/Cmd+J or Ctrl/Cmd+Shift+A toggles the docked AI Copilot drawer
  useEffect(() => {
    const onKeyDown = (ev: globalThis.KeyboardEvent) => {
      if ((ev.ctrlKey || ev.metaKey) && !ev.altKey && !ev.shiftKey && ev.key.toLowerCase() === 'j') {
        ev.preventDefault()
        toggleGlobalCopilotDrawer()
        return
      }
      if ((ev.ctrlKey || ev.metaKey) && ev.shiftKey && !ev.altKey && ev.key.toLowerCase() === 'a') {
        ev.preventDefault()
        toggleGlobalCopilotDrawer()
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [])

  useEffect(() => {
    if (copilotOpen) {
      setFocusTick((n) => n + 1)
    }
  }, [copilotOpen])

  useEffect(() => {
    if (!activeLease) return
    setNowMs(Date.now())
    const id = window.setInterval(() => setNowMs(Date.now()), 1000)
    return () => window.clearInterval(id)
  }, [activeLease])

  const agentsQuery = useQuery({
    queryKey: ['agents'],
    queryFn: () => listAgents(),
    enabled: copilotOpen,
    staleTime: 10_000,
    retry: false,
  })
  const agents: Agent[] = agentsQuery.data ?? []

  const bindKey = pageBindingKey(pageCtx)
  const autoBinding = useMemo(
    () => resolveDefaultAgentForPage(pageCtx, agents, readPreferredCollabAgentId()),
    [agents, pageCtx],
  )

  const manualPick = manualSelectionByPage[bindKey]
  const resolvedTarget = useMemo(() => {
    if (manualPick && agents.some((a) => a.id === manualPick.agentId)) {
      return {
        agentId: manualPick.agentId,
        sessionId: manualPick.sessionId || 'main',
        isAutoBound: false,
      }
    }
    if (autoBinding) {
      return {
        agentId: autoBinding.agentId,
        sessionId: 'main',
        isAutoBound: autoBinding.boundBy === 'plugin' || autoBinding.boundBy === 'project',
      }
    }
    return {
      agentId: '',
      sessionId: 'main',
      isAutoBound: false,
    }
  }, [agents, autoBinding, manualPick])

  const selectedAgent = useMemo(
    () => agents.find((a) => a.id === resolvedTarget.agentId) ?? null,
    [agents, resolvedTarget.agentId],
  )

  const targetOptions = useMemo<TopologyChatTargetOption[]>(() => {
    const opts: TopologyChatTargetOption[] = []
    for (const agent of agents) {
      const displayName = agent.name || agent.id
      const isBoundSpecialist =
        autoBinding?.agentId === agent.id &&
        (autoBinding.boundBy === 'plugin' || autoBinding.boundBy === 'project')
      opts.push({
        key: `${agent.id}::main`,
        agentId: agent.id,
        sessionId: 'main',
        label: displayName,
        badge: isBoundSpecialist ? '默认负责人' : agent.nickname || undefined,
      })
    }
    return opts
  }, [agents, autoBinding])

  const selectedAgentId = resolvedTarget.agentId
  const selectedSessionId = resolvedTarget.sessionId
  const effectiveLeaseForSelected =
    activeLease && activeLease.grantee_agent_id === selectedAgentId ? activeLease.mode : null

  const handleSelectTarget = useCallback(
    (nextAgentId: string, nextSessionId: string) => {
      setManualSelectionByPage((prev) => ({
        ...prev,
        [bindKey]: { agentId: nextAgentId, sessionId: nextSessionId || 'main' },
      }))
      if (autoBinding?.boundBy !== 'plugin' && autoBinding?.boundBy !== 'project') {
        writePreferredCollabAgentId(nextAgentId)
      }
      setLeaseError('')
    },
    [autoBinding?.boundBy, bindKey],
  )

  const handleOpenFullChat = useCallback(
    (agentId: string, sessionId: string) => {
      if (!agentId) return
      void navigate({
        to: '/',
        search: {
          agent: agentId,
          window: sessionId === 'main' ? '' : sessionId,
        },
      })
    },
    [navigate],
  )

  const handleSetLeaseMode = async (mode: 'none' | BrowserLeaseMode) => {
    if (!embedded || !inCdpMode || leaseBusy) return
    setLeaseError('')
    setLeaseBusy(true)
    try {
      if (mode === 'none') {
        if (activeLease) {
          await fetch(apiUrl(`/api/browser/leases/${encodeURIComponent(activeLease.lease_id)}`), {
            method: 'DELETE',
          })
          embedded.onLeaseChange?.(null)
        }
        return
      }
      if (!selectedAgentId) {
        setLeaseError('请先选择目标 Agent')
        return
      }
      const res = await fetch(apiUrl('/api/browser/leases'), {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({
          grantee_agent_id: selectedAgentId,
          source_profile: APPS_BROWSER_AGENT_ID,
          target_tab_id: embedded.cdpTabId ?? null,
          mode,
          ttl_secs: 600,
          require_high_risk_approval: true,
          tab_title: embedded.title,
          tab_url: embedded.url,
        }),
      })
      const data = (await res.json()) as {
        ok?: boolean
        lease?: BrowserTabLease
        error?: string
        message?: string
      }
      if (!res.ok || !data.ok || !data.lease) {
        throw new Error(data.message || data.error || '授权失败')
      }
      embedded.onLeaseChange?.(data.lease)
    } catch (err) {
      setLeaseError(err instanceof Error ? err.message : '授权变更失败')
    } finally {
      setLeaseBusy(false)
    }
  }

  const handleBeforeSend = useCallback(
    async (
      userText: string,
      signal: AbortSignal,
    ): Promise<TopologyChatBeforeSendResult | void> => {
      if (!includePageContext) {
        return { content: userText }
      }
      const snapshotPage = pageCtx
      const snapshotEmbedded = snapshotPage.embedded
      const canCaptureCdp = Boolean(snapshotEmbedded?.inCdpMode)
      const wantShot = canCaptureCdp && includeScreenshot

      let browserCtx: BrowserPageContext | null = null
      if (canCaptureCdp && snapshotEmbedded) {
        try {
          const ctxRes = await fetch(apiUrl(appendBrowserAgentQuery('/api/browser/context')), {
            method: 'POST',
            headers: { 'content-type': 'application/json' },
            body: JSON.stringify({
              tab_id: snapshotEmbedded.cdpTabId ?? null,
              include_screenshot: wantShot,
            }),
            signal,
          })
          if (ctxRes.ok) {
            browserCtx = (await ctxRes.json()) as BrowserPageContext
          }
        } catch {
          // Fallback cleanly to route-level context if CDP capture is unavailable
        }
      }

      const content = formatWorkbenchPagePrompt({
        question: userText,
        pageContext: snapshotPage,
        browserContext: browserCtx,
        leaseMode: effectiveLeaseForSelected,
        includePageContext: true,
        includeBrowserErrors: true,
      })

      const images =
        wantShot && browserCtx?.screenshot?.data_base64
          ? [
              {
                mime_type: browserCtx.screenshot.mime_type || 'image/png',
                data_base64: browserCtx.screenshot.data_base64,
              },
            ]
          : undefined

      return {
        content,
        images,
        statusHint: images?.length ? '已附带页面与截图，发送中…' : '已附带当前页面上下文…',
      }
    },
    [effectiveLeaseForSelected, includePageContext, includeScreenshot, pageCtx],
  )

  if (!copilotOpen) return null

  const quickPrompts = getPageQuickPrompts(pageCtx)
  const detailPairs = Object.entries(pageCtx.details).slice(0, 3)

  const pageContextStrip = (
    <div className="shrink-0 space-y-2 border-b border-border/80 bg-muted/20 px-3 py-2 text-[11px]">
      <div className="flex items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-1.5 text-foreground">
          <MapPin size={12} className="shrink-0 text-violet-500" />
          <span className="truncate font-medium" title={`${pageCtx.title} (${pageCtx.pathname})`}>
            {pageCtx.title}
          </span>
          {resolvedTarget.isAutoBound && autoBinding?.reason ? (
            <span className="shrink-0 rounded bg-violet-500/15 px-1.5 py-0.5 text-[9.5px] font-medium text-violet-600 dark:text-violet-300">
              默认绑定
            </span>
          ) : (
            <span className="shrink-0 rounded bg-muted px-1 py-0.5 font-mono text-[9.5px] text-muted-foreground">
              {pageCtx.pathname}
            </span>
          )}
        </div>
        <label className="inline-flex shrink-0 cursor-pointer items-center gap-1 text-[10.5px] text-muted-foreground hover:text-foreground">
          <input
            type="checkbox"
            checked={includePageContext}
            onChange={(e) => setIncludePageContext(e.target.checked)}
            className="size-3 accent-violet-500"
          />
          <span>同步给 AI</span>
        </label>
      </div>

      {(detailPairs.length > 0 || embedded?.url) && (
        <div className="flex flex-wrap items-center gap-1 text-[10px] text-muted-foreground">
          {embedded?.url && (
            <span
              className="inline-flex max-w-full items-center gap-1 truncate rounded border border-border/70 bg-background/70 px-1.5 py-0.5 font-mono"
              title={embedded.url}
            >
              <Compass size={10} className="shrink-0 text-sky-500" />
              <span className="truncate">{embedded.url}</span>
            </span>
          )}
          {detailPairs.map(([k, v]) => (
            <span
              key={k}
              className="inline-flex max-w-[160px] items-center gap-1 truncate rounded border border-border/60 bg-background/60 px-1.5 py-0.5"
              title={`${k}：${v}`}
            >
              <span className="opacity-70">{k}:</span>
              <span className="truncate text-foreground/85">{v}</span>
            </span>
          ))}
        </div>
      )}

      {/* Embedded app CDP & browser_control lease controls */}
      {embedded && !inCdpMode && embedded.onSwitchToCdp && (
        <div className="flex items-start gap-2 rounded-md border border-amber-500/35 bg-amber-500/8 px-2.5 py-1.5 text-amber-700 dark:text-amber-300">
          <ShieldAlert size={13} className="mt-0.5 shrink-0" />
          <div className="min-w-0 flex-1 leading-4">
            <p>AI 已知道你在此页；切到 CDP 模式后可直接读屏、截图并帮你操作画布。</p>
            <button
              type="button"
              onClick={embedded.onSwitchToCdp}
              className="mt-1 inline-flex h-5 items-center rounded bg-amber-500/20 px-2 text-[10.5px] font-medium text-amber-800 hover:bg-amber-500/30 dark:text-amber-200"
            >
              切到 CDP 协作模式
            </button>
          </div>
        </div>
      )}

      {embedded && inCdpMode && (
        <div className="space-y-1.5 pt-0.5">
          <div className="flex flex-wrap items-center justify-between gap-1.5">
            <span className="text-[10.5px] text-muted-foreground">Webview 操作权限</span>
            <div className="inline-flex items-center rounded-md border border-border/80 bg-background/80 p-0.5">
              <button
                type="button"
                disabled={leaseBusy}
                onClick={() => void handleSetLeaseMode('none')}
                className={`rounded px-1.5 py-0.5 text-[10.5px] transition-colors ${
                  !effectiveLeaseForSelected
                    ? 'bg-muted font-medium text-foreground'
                    : 'text-muted-foreground hover:text-foreground'
                }`}
              >
                不授权
              </button>
              <button
                type="button"
                disabled={leaseBusy || !selectedAgentId}
                onClick={() => void handleSetLeaseMode('read_only')}
                className={`inline-flex items-center gap-0.5 rounded px-1.5 py-0.5 text-[10.5px] transition-colors ${
                  effectiveLeaseForSelected === 'read_only'
                    ? 'bg-sky-500/15 font-medium text-sky-600 dark:text-sky-400'
                    : 'text-muted-foreground hover:text-foreground'
                }`}
              >
                <Eye size={10} />
                <span>只读</span>
              </button>
              <button
                type="button"
                disabled={leaseBusy || !selectedAgentId}
                onClick={() => void handleSetLeaseMode('interactive')}
                className={`inline-flex items-center gap-0.5 rounded px-1.5 py-0.5 text-[10.5px] transition-colors ${
                  effectiveLeaseForSelected === 'interactive'
                    ? 'bg-violet-500/15 font-medium text-violet-600 dark:text-violet-400'
                    : 'text-muted-foreground hover:text-foreground'
                }`}
              >
                <Hand size={10} />
                <span>允许操作</span>
              </button>
            </div>
          </div>

          <div className="flex items-center justify-between gap-2 text-[10.5px] text-muted-foreground">
            <label className="inline-flex cursor-pointer items-center gap-1 hover:text-foreground">
              <input
                type="checkbox"
                checked={includeScreenshot}
                disabled={!includePageContext}
                onChange={(e) => setIncludeScreenshot(e.target.checked)}
                className="size-3 accent-violet-500"
              />
              <Camera size={10.5} />
              <span>附带页面截图</span>
            </label>
            {activeLease && (
              <span className="truncate font-mono text-[10px] text-violet-600 dark:text-violet-400">
                {activeLease.mode === 'interactive' ? '可操作' : '只读'} · 剩{' '}
                {formatLeaseRemaining(activeLease.expires_at_ms, nowMs)}
              </span>
            )}
          </div>

          {leaseError && <p className="text-[10.5px] text-destructive">{leaseError}</p>}
        </div>
      )}
    </div>
  )

  return (
    <aside
      aria-label="全局 AI 副驾驶面板"
      className={`flex h-full shrink-0 flex-col border-l border-border bg-background/95 transition-[width] duration-150 ${
        expanded ? 'w-[560px] max-w-[58vw]' : 'w-[400px] max-w-[44vw]'
      }`}
    >
      <TopologyChatPane
        variant="docked"
        agentId={selectedAgentId}
        sessionId={selectedSessionId}
        agentLabel={selectedAgent?.name || selectedAgentId || 'AI 助手'}
        sessionLabel="主对话"
        modelLabel={selectedAgent?.model || undefined}
        targetOptions={targetOptions}
        enabled={copilotOpen && Boolean(selectedAgentId)}
        autoFocusTick={focusTick}
        isExpanded={expanded}
        headerExtra={pageContextStrip}
        quickPromptsOverride={quickPrompts}
        composerPlaceholder={
          embedded
            ? `给 ${selectedAgent?.name || '负责人'} 下达「${pageCtx.title}」指令…`
            : `结合「${pageCtx.title}」给 ${selectedAgent?.name || 'AI'} 发消息…`
        }
        beforeSend={handleBeforeSend}
        onSelectTarget={handleSelectTarget}
        onOpenFullChat={handleOpenFullChat}
        onToggleExpand={() => setExpanded((v) => !v)}
        onClose={() => setGlobalCopilotDrawerOpen(false)}
      />
    </aside>
  )
}
