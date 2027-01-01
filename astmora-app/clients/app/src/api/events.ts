import { deviceId, suggestedDeviceName } from '../device'
import { apiUrl, getConnectionProfile, isTauriDesktop, websocketUrl } from '../server-base'
import { replayRequest } from './chat'
import type { HubBrainsStatusResponse } from './governance'
import {
  clientType,
  fetchWithTimeout,
  isWindowFocused,
  isWindowVisible,
  jsonHeaders,
  liveSockets,
  readError,
  readIssueError,
} from './shared'
import { asRunFrame, type RunFrame } from './types'

export type AttentionItem = {
  id: string
  title: string
  detail?: string
  started_at: string
  switched_at?: string
}

export type WindowAttentionView = {
  agent_id: string
  agent_name: string
  session_id: string
  session_kind: 'main' | 'fork' | 'background' | string
  running: boolean
  goal?: string
  current_focus?: AttentionItem | null
  deferred_stack: AttentionItem[]
  updated_at: string
}

export type BoardScheduleItem = {
  id: string
  agent_id: string
  content: string
  cron?: string
  next_fire_at: string
}

export type BoardCounts = {
  busy_windows: number
  suspended_total?: number
  upcoming_schedules: number
}

export type BoardSnapshot = {
  windows: WindowAttentionView[]
  schedules: BoardScheduleItem[]
  counts: BoardCounts
  generated_at: string
}

export async function getBoardSnapshot(params?: { agent?: string }): Promise<BoardSnapshot> {
  const qs = new URLSearchParams()
  if (params?.agent) qs.set('agent', params.agent)
  const suffix = qs.toString() ? `?${qs.toString()}` : ''
  const response = await fetch(apiUrl(`/api/board${suffix}`), { headers: jsonHeaders })
  if (!response.ok) throw new Error(await readError(response, '读取会话状态失败'))
  return (await response.json()) as BoardSnapshot
}

export type BrowserOpenEvent = {
  agentId: string
  sessionId: string
  url: string
  displayUrl: string
  title: string
}

export type GroupSignalEvent = {
  event: string
  groupId: string
  seq?: number
  nodeId?: string
  agentId?: string
  agentName?: string
  typing?: boolean
  expiresAt?: string
  error?: string
  groupName?: string
  senderName?: string
  preview?: string
  mentionedMe?: boolean
  muted?: boolean
  selfSent?: boolean
  searchCount?: number
  toolCount?: number
  activeTool?: string
  toolPreview?: string
  startedAt?: string
  routing?: DecisionRouting
}

export type DecisionRouting = {
  mode: 'focused' | 'unfocused_fallback' | 'broadcast_fallback'
  focused_device_id?: string | null
  popup_device_ids: string[]
  notify_device_ids: string[]
  should_popup: boolean
  should_notify: boolean
}

export type DecisionPushDetail = {
  kind: 'approval' | 'choice' | 'credential'
  action: 'created' | 'resolved'
  id: string
  agentId: string
  sessionId: string
  title: string
  summary: string
  risk?: string
  routing?: DecisionRouting
}

function parseDecisionRouting(raw: unknown): DecisionRouting | undefined {
  if (!raw || typeof raw !== 'object') return undefined
  const obj = raw as Record<string, unknown>
  const rawMode = obj.mode
  const mode: DecisionRouting['mode'] =
    rawMode === 'focused' || rawMode === 'unfocused_fallback' || rawMode === 'broadcast_fallback'
      ? rawMode
      : 'broadcast_fallback'
  const toStrArray = (v: unknown): string[] =>
    Array.isArray(v) ? v.filter((item): item is string => typeof item === 'string') : []
  return {
    mode,
    focused_device_id: typeof obj.focused_device_id === 'string' ? obj.focused_device_id : null,
    popup_device_ids: toStrArray(obj.popup_device_ids),
    notify_device_ids: toStrArray(obj.notify_device_ids),
    should_popup: obj.should_popup === true,
    should_notify: obj.should_notify === true,
  }
}

type WatchOptions = {
  /** Report window focus/visibility presence and emit global decision events (`astmora:decision-event`). */
  presence?: boolean
  /** The run this page shows, so the socket asks for it once it is open. */
  replay?: () => { agentId: string; session: string } | null
  /** Fired when the server signals broadcast lag (`resync`) or after a socket reconnects. */
  onResync?: () => void
  /** Fired when service notifications change on the server. */
  onServiceNotices?: () => void
  /** Fired when an interactive user-choice card is created or answered. */
  onChoice?: () => void
  /** Fired when a security tool-approval request is created or resolved. */
  onApproval?: () => void
  /** Fired when an agent requests the user to fill in a missing external credential. */
  onCredentialRequest?: () => void
  /** Fired when the live board (running windows / schedules) changes. */
  onBoard?: () => void
  /** Fired when an Agent opens a URL or local HTML preview in the built-in Workbench Browser. */
  onBrowserOpen?: (ev: BrowserOpenEvent) => void
  /** Fired when a host-level E2EE group chat event (message/read/join_request/updated) arrives. */
  onGroup?: (ev: GroupSignalEvent) => void
  /** Fired when Intelligence Hub gatekeeper policy or decision state updates. */
  onHubGatekeeper?: () => void
  /** Fired when Intelligence Hub execution brains or directive bus state updates. */
  onHubBrains?: (payload: HubBrainsStatusResponse) => void
}

function isResyncMessage(row: Record<string, unknown>): boolean {
  if (row.type !== 'session') return false
  const message = row.message
  if (!message || typeof message !== 'object') return false
  return (message as Record<string, unknown>).type === 'resync'
}

/**
 * Refresh when the socket is there. A failed first connection retries with
 * backoff, so a page that opened before the server was listening still
 * receives later runs. Run events arrive on the same socket.
 */
export function watchEvents(
  onFrame: (frame: RunFrame | null) => void,
  options: WatchOptions = {},
) {
  let socket: WebSocket | null = null
  let stopped = false
  let attempt = 0
  let timer = 0
  let hadConnected = false
  let lastPresenceKey = ''

  const syncPresence = () => {
    if (!options.presence || !socket || socket.readyState !== WebSocket.OPEN) return
    const focused = isWindowFocused()
    const visible = isWindowVisible()
    const key = `${focused}:${visible}`
    if (key === lastPresenceKey) return
    lastPresenceKey = key
    socket.send(
      JSON.stringify({
        type: 'presence',
        focused,
        visible,
        interactive: true,
      }),
    )
  }

  if (options.presence && typeof window !== 'undefined' && typeof document !== 'undefined') {
    window.addEventListener('focus', syncPresence)
    window.addEventListener('blur', syncPresence)
    document.addEventListener('visibilitychange', syncPresence)
  }

  const connect = () => {
    const next = new WebSocket(websocketUrl('/ws'))
    socket = next
    liveSockets.add(next)
    next.onopen = () => {
      const reconnected = hadConnected
      hadConnected = true
      attempt = 0
      const trackPresence = options.presence === true
      const focused = trackPresence && isWindowFocused()
      const visible = trackPresence && isWindowVisible()
      lastPresenceKey = trackPresence ? `${focused}:${visible}` : ''
      const profile = isTauriDesktop() ? getConnectionProfile() : null
      const activeClientId = profile?.deviceId?.trim() || deviceId()
      const activeName = profile?.deviceName?.trim() || suggestedDeviceName()
      next.send(
        JSON.stringify({
          type: 'hello',
          clientId: activeClientId,
          clientType: clientType(),
          ...(isTauriDesktop() ? { kind: 'desktop' } : {}),
          protocolVersion: 1,
          name: activeName,
          interactive: trackPresence,
          focused,
          visible,
        }),
      )
      // The run this page shows is asked for again, so the part of the turn
      // that came before the reload comes back with the rest of it.
      const target = options.replay?.()
      if (target && next.readyState === WebSocket.OPEN) {
        next.send(replayRequest(target.agentId, target.session))
      }
      if (reconnected) {
        options.onResync?.()
      }
    }
    next.onmessage = (event) => {
      let frame: RunFrame | null = null
      let resync = false
      let noticesChanged = false
      let choiceChanged = false
      let approvalChanged = false
      let credentialRequestChanged = false
      let decisionPush: DecisionPushDetail | null = null
      let boardChanged = false
      let hubGatekeeperChanged = false
      let hubBrainsChanged = false
      let hubBrainsPayload: HubBrainsStatusResponse | undefined
      let workTasksChanged = false
      let workTasksPayload: unknown
      let browserOpen: BrowserOpenEvent | null = null
      let groupSignal: GroupSignalEvent | null = null
      try {
        const raw: unknown = JSON.parse(String(event.data))
        if (raw && typeof raw === 'object') {
          const row = raw as Record<string, unknown>
          if (isResyncMessage(row)) {
            resync = true
          } else if (row.type === 'service_notices') {
            noticesChanged = true
          } else if (row.type === 'choice') {
            choiceChanged = true
            const ch =
              row.choice && typeof row.choice === 'object'
                ? (row.choice as Record<string, unknown>)
                : undefined
            const action: 'created' | 'resolved' = row.event === 'created' ? 'created' : 'resolved'
            const id =
              (typeof row.id === 'string' && row.id.trim()) ||
              (typeof ch?.id === 'string' ? ch.id.trim() : '')
            if (id) {
              decisionPush = {
                kind: 'choice',
                action,
                id,
                agentId: typeof ch?.agent_id === 'string' ? ch.agent_id : '',
                sessionId: typeof ch?.session_id === 'string' ? ch.session_id : 'main',
                title:
                  typeof ch?.title === 'string' && ch.title.trim() ? ch.title.trim() : '待你选择',
                summary: typeof ch?.prompt === 'string' ? ch.prompt.trim() : '',
                routing: action === 'created' ? parseDecisionRouting(row.routing) : undefined,
              }
            }
          } else if (row.type === 'approval') {
            approvalChanged = true
            const ev =
              row.event && typeof row.event === 'object'
                ? (row.event as Record<string, unknown>)
                : undefined
            const evType = typeof ev?.type === 'string' ? ev.type : ''
            const action: 'created' | 'resolved' =
              evType === 'approval_resolved' ? 'resolved' : 'created'
            const id = typeof ev?.approval_id === 'string' ? ev.approval_id.trim() : ''
            const toolName = typeof ev?.tool_name === 'string' ? ev.tool_name.trim() : ''
            if (id) {
              const title =
                typeof ev?.title === 'string' && ev.title.trim()
                  ? ev.title.trim()
                  : toolName
                    ? `安全操作审批 · ${toolName}`
                    : '待你审批'
              const summary =
                (typeof ev?.summary === 'string' && ev.summary.trim()) ||
                (typeof ev?.reason === 'string' ? ev.reason.trim() : '') ||
                ''
              decisionPush = {
                kind: 'approval',
                action,
                id,
                agentId: typeof row.agent_id === 'string' ? row.agent_id : '',
                sessionId: typeof ev?.session_id === 'string' ? ev.session_id : 'main',
                title,
                summary,
                risk: typeof ev?.risk === 'string' ? ev.risk : undefined,
                routing: action === 'created' ? parseDecisionRouting(row.routing) : undefined,
              }
            }
          } else if (row.type === 'credential_request') {
            credentialRequestChanged = true
            const ev =
              row.event && typeof row.event === 'object'
                ? (row.event as Record<string, unknown>)
                : undefined
            const evType = typeof ev?.type === 'string' ? ev.type : ''
            const action: 'created' | 'resolved' =
              evType === 'credential_resolved' ? 'resolved' : 'created'
            const id = typeof ev?.request_id === 'string' ? ev.request_id.trim() : ''
            const rawName =
              (typeof ev?.name === 'string' && ev.name.trim()) ||
              (typeof ev?.credential_id === 'string' ? ev.credential_id.trim() : '') ||
              '外部凭证'
            if (id) {
              decisionPush = {
                kind: 'credential',
                action,
                id,
                agentId: typeof row.agent_id === 'string' ? row.agent_id : '',
                sessionId: typeof ev?.session_id === 'string' ? ev.session_id : 'main',
                title: `需要填写凭证 · ${rawName}`,
                summary: typeof ev?.reason === 'string' ? ev.reason.trim() : '',
                routing: action === 'created' ? parseDecisionRouting(row.routing) : undefined,
              }
            }
          } else if (row.type === 'board') {
            boardChanged = true
          } else if (row.type === 'hub_gatekeeper') {
            hubGatekeeperChanged = true
          } else if (row.type === 'hub_brains') {
            hubBrainsChanged = true
            if (row.payload && typeof row.payload === 'object') {
              hubBrainsPayload = row.payload as HubBrainsStatusResponse
            }
          } else if (row.type === 'work_tasks') {
            workTasksChanged = true
            workTasksPayload = row.payload
          } else if (row.type === 'group') {
            groupSignal = {
              event: typeof row.event === 'string' ? row.event : 'updated',
              groupId: typeof row.group_id === 'string' ? row.group_id : '',
              seq: typeof row.seq === 'number' ? row.seq : undefined,
              nodeId: typeof row.node_id === 'string' ? row.node_id : undefined,
              agentId: typeof row.agent_id === 'string' ? row.agent_id : undefined,
              agentName: typeof row.agent_name === 'string' ? row.agent_name : undefined,
              typing: typeof row.typing === 'boolean' ? row.typing : undefined,
              expiresAt: typeof row.expires_at === 'string' ? row.expires_at : undefined,
              error: typeof row.error === 'string' ? row.error : undefined,
              groupName: typeof row.group_name === 'string' ? row.group_name : undefined,
              senderName: typeof row.sender_name === 'string' ? row.sender_name : undefined,
              preview: typeof row.preview === 'string' ? row.preview : undefined,
              mentionedMe: typeof row.mentioned_me === 'boolean' ? row.mentioned_me : undefined,
              muted: typeof row.muted === 'boolean' ? row.muted : undefined,
              selfSent: typeof row.self_sent === 'boolean' ? row.self_sent : undefined,
              searchCount: typeof row.search_count === 'number' ? row.search_count : undefined,
              toolCount: typeof row.tool_count === 'number' ? row.tool_count : undefined,
              activeTool: typeof row.active_tool === 'string' ? row.active_tool : undefined,
              toolPreview: typeof row.tool_preview === 'string' ? row.tool_preview : undefined,
              startedAt: typeof row.started_at === 'string' ? row.started_at : undefined,
              routing: parseDecisionRouting(row.routing),
            }
          } else if (row.type === 'voice_call' && row.call && typeof row.call === 'object') {
            if (typeof window !== 'undefined') {
              window.dispatchEvent(
                new CustomEvent('astmora:voice-call', {
                  detail: row.call,
                }),
              )
            }
          } else if (row.type === 'device_control' && row.payload && typeof row.payload === 'object') {
            if (typeof window !== 'undefined') {
              window.dispatchEvent(
                new CustomEvent('astmora:device-control', {
                  detail: row.payload,
                }),
              )
            }
          } else if (row.type === 'robot_profile' && row.profile && typeof row.profile === 'object') {
            if (typeof window !== 'undefined') {
              window.dispatchEvent(
                new CustomEvent('astmora:robot-profile', {
                  detail: row.profile,
                }),
              )
            }
          } else if (row.type === 'browser' && typeof row.url === 'string' && row.url.trim()) {
            browserOpen = {
              agentId: typeof row.agent_id === 'string' ? row.agent_id : '',
              sessionId: typeof row.session_id === 'string' ? row.session_id : '',
              url: row.url.trim(),
              displayUrl:
                typeof row.display_url === 'string' && row.display_url.trim()
                  ? row.display_url.trim()
                  : row.url.trim(),
              title: typeof row.title === 'string' ? row.title.trim() : '',
            }
          } else {
            frame = asRunFrame(row)
          }
        }
      } catch {
        frame = null
      }
      if (groupSignal) {
        if (options.presence && typeof window !== 'undefined') {
          window.dispatchEvent(
            new CustomEvent<GroupSignalEvent>('astmora:group-signal', {
              detail: groupSignal,
            }),
          )
          if (groupSignal.event === 'agent_typing') {
            window.dispatchEvent(
              new CustomEvent<GroupSignalEvent>('astmora:group-typing', {
                detail: groupSignal,
              }),
            )
          }
        }
        options.onGroup?.(groupSignal)
        return
      }
      if (browserOpen) {
        options.onBrowserOpen?.(browserOpen)
        return
      }
      if (boardChanged) {
        options.onBoard?.()
        return
      }
      if (hubGatekeeperChanged) {
        if (typeof window !== 'undefined') {
          window.dispatchEvent(new CustomEvent('astmora:hub-gatekeeper'))
        }
        options.onHubGatekeeper?.()
        return
      }
      if (hubBrainsChanged) {
        if (typeof window !== 'undefined') {
          window.dispatchEvent(
            new CustomEvent('astmora:hub-brains', { detail: hubBrainsPayload ?? null }),
          )
        }
        if (hubBrainsPayload) {
          options.onHubBrains?.(hubBrainsPayload)
        }
        return
      }
      if (workTasksChanged) {
        if (typeof window !== 'undefined') {
          window.dispatchEvent(
            new CustomEvent('astmora:work-tasks', { detail: workTasksPayload ?? null }),
          )
        }
        return
      }
      if (approvalChanged) {
        options.onApproval?.()
        options.onBoard?.()
        if (options.presence && decisionPush) {
          window.dispatchEvent(
            new CustomEvent<DecisionPushDetail>('astmora:decision-event', {
              detail: decisionPush,
            }),
          )
        }
        return
      }
      if (credentialRequestChanged) {
        options.onCredentialRequest?.()
        if (options.presence) {
          window.dispatchEvent(
            new CustomEvent<DecisionPushDetail | null>('astmora:credential-request', {
              detail: decisionPush,
            }),
          )
          if (decisionPush) {
            window.dispatchEvent(
              new CustomEvent<DecisionPushDetail>('astmora:decision-event', {
                detail: decisionPush,
              }),
            )
          }
        }
        return
      }
      if (choiceChanged) {
        options.onChoice?.()
        if (options.presence && decisionPush) {
          window.dispatchEvent(
            new CustomEvent<DecisionPushDetail>('astmora:decision-event', {
              detail: decisionPush,
            }),
          )
        }
        return
      }
      if (noticesChanged) {
        options.onServiceNotices?.()
        return
      }
      if (resync) {
        const target = options.replay?.()
        if (target && next.readyState === WebSocket.OPEN) {
          next.send(replayRequest(target.agentId, target.session))
        }
        options.onResync?.()
        return
      }
      onFrame(frame)
    }
    next.onclose = () => {
      liveSockets.delete(next)
      if (stopped) return
      attempt += 1
      const delay = Math.min(15000, 1000 * 2 ** Math.min(attempt - 1, 4))
      timer = window.setTimeout(connect, delay)
    }
  }
  connect()
  return () => {
    stopped = true
    window.clearTimeout(timer)
    if (options.presence && typeof window !== 'undefined' && typeof document !== 'undefined') {
      window.removeEventListener('focus', syncPresence)
      window.removeEventListener('blur', syncPresence)
      document.removeEventListener('visibilitychange', syncPresence)
    }
    if (!socket) return
    liveSockets.delete(socket)
    if (socket.readyState === WebSocket.CONNECTING) {
      socket.onopen = () => socket?.close()
      return
    }
    socket.close()
  }
}


export type RuntimeStatusSnapshot = {
  draining: boolean
  active_turns: number
  active_forks: number
  active_background_jobs: number
  inflight_compacts: number
  idle_for_upgrade: boolean
  panic_count: number
  pid: number
  version: string
  git_sha: string
  started_at: string
  slot?: string
  shadow_mode?: boolean
}

export type AutonomyLaneIssue = {
  id: number
  status: string
  lane: string
  handler: string
  handler_category?: string
  active_session: boolean
  session_id?: string | null
  last_error?: string | null
  consecutive_failures?: number
  title: string
}

export type AutonomySnapshot = {
  max_parallel_engineering: number
  max_parallel_product: number
  target_pipeline_depth: number
  plan_deduction_cooldown_secs: number
  watchdog_interval_secs?: number
  draining: boolean
  active_lanes: AutonomyLaneIssue[]
  queued_issues: AutonomyLaneIssue[]
  active_pipeline_count: number
  needs_plan_deduction: boolean
}

export type IssueRuntimeSummary = {
  lane: string
  project_slug?: string | null
  handler_category: string
  agent_name: string
  model: string
  active: boolean
  session_id: string | null
  session_agent_id: string | null
  last_activity_at: string
  last_tool: string | null
  last_tool_status: string | null
  event_count: number
  reject_count: number
  consecutive_failures: number
  last_error: string | null
}

export type RuntimeProjectSummary = {
  slug: string
  project_id: string | null
  name: string
  workspace_dir: string
  owner_agent_id: string | null
  reviewer_agent_id: string | null
  starred: boolean
  open_issue_count: number
  backlog_issue_count: number
  done_issue_count: number
  total_issue_count: number
  active_issue_count: number
  active_live_run_count: number
  active_run_count: number
  open_task_count: number
  total_task_count: number
}

export type RuntimeLiveRun = {
  id: string
  kind: 'session' | 'plan' | 'group' | 'evolution_run' | string
  project_slug: string
  project_name: string
  agent_id: string
  agent_name: string
  agent_category: string
  model: string
  session_id: string | null
  title: string
  goal?: string | null
  last_tool: string | null
  last_tool_status: string | null
  last_trace_at: string | null
  updated_at: string
}

export type RuntimeAgentOverview = {
  id: string
  name: string
  nickname?: string | null
  category: string
  model: string
  owned_projects?: string[]
  running: boolean
  active_sessions: {
    id: string
    goal?: string | null
    updated_at: string
    last_tool?: string | null
    last_tool_status?: string | null
    last_trace_at?: string | null
  }[]
}

export type RuntimeModelHealth = {
  model_id: string
  total_1h: number
  ok_1h: number
  error_1h: number
  total_24h: number
  ok_24h: number
  error_24h: number
  avg_latency_ms_1h: number | null
  degraded: boolean
  last_error: string | null
  last_error_at: string | null
  last_ok_at: string | null
}

export type RuntimeEvolutionRunItem = {
  id: string
  trigger_reason: string
  proposal_kind: string
  proposal_title: string
  guardian_verdict: string
  guardian_note: string
  gene_id: string | null
  staging_job_id: string | null
  status: string
  duration_ms: number
  created_at: string
  updated_at: string
}

export type RuntimeActivityFeedItem = {
  id: string
  kind: 'issue_event' | 'evolution_run' | string
  issue_id?: number
  project_slug?: string | null
  actor: string
  verb: string
  from_status?: string
  to_status?: string
  title?: string
  note?: string
  proposal_kind?: string
  related_id?: number | null
  ts: string
  tone: 'ok' | 'warn' | 'info' | string
}

export type RuntimeOverview = {
  ok: boolean
  generated_at: string
  default_model: string
  runtime: RuntimeStatusSnapshot
  autonomy: AutonomySnapshot
  projects?: RuntimeProjectSummary[]
  live_runs?: RuntimeLiveRun[]
  agents: RuntimeAgentOverview[]
  issue_runtime: Record<string, IssueRuntimeSummary>
  llm_health: {
    models: RuntimeModelHealth[]
  }
  evolution?: {
    last_24h: {
      committed: number
      staging_queued: number
      rejected: number
      noop: number
      running: number
      failed: number
    }
    active_genes: number
    recent_runs: RuntimeEvolutionRunItem[]
  }
  background: {
    compacts: {
      total_24h: number
      failed_24h: number
      recent: {
        id: string
        status: string
        agent_id: string
        session_id: string
        error: string | null
        created_at: string
        updated_at: string
      }[]
    }
    schedules: {
      id: string
      agent_id: string
      kind: string
      status: string
      cron: string | null
      next_fire_at: string | null
      last_fired_at: string | null
      fire_count: number
      last_error: string | null
      content: string
    }[]
    notices: {
      unread_count: number
      items: {
        id: string
        level: string
        category: string
        title: string
        detail: string
        agent_id?: string
        agent_name?: string
        session_id?: string
        count?: number
        updated_at: string
      }[]
    }
    browser_profiles?: {
      profiles?: {
        agent_id: string
        chrome_running?: boolean
        cdp_connected?: boolean
        tab_count?: number
        in_memory?: boolean
      }[]
    }
  }
  activity_feed: RuntimeActivityFeedItem[]
}

export type IssueRuntimeDetail = {
  ok: boolean
  issue_id: number
  lane: string
  handler_category: string
  reject_count: number
  sessions: {
    agent_id: string
    agent_name: string
    category: string
    model: string
    session_id: string
    goal: string | null
    active: boolean
    updated_at: string
  }[]
  traces: {
    span_id: string
    agent_id: string
    session_id: string
    round: number
    kind: string
    name: string
    status: string
    duration_ms: number | null
    error_code: string | null
    created_at: string
  }[]
}

export async function fetchRuntimeOverview(): Promise<RuntimeOverview | null> {
  const response = await fetchWithTimeout(
    apiUrl('/api/runtime/overview'),
    { headers: jsonHeaders },
    12_000,
  )
  if (response.status === 404) return null
  if (!response.ok) throw new Error(await readIssueError(response, '运行态势没有读到'))
  return (await response.json()) as RuntimeOverview
}

export type SessionTracesDetail = {
  ok: boolean
  agent_id: string
  agent_name: string
  model: string
  session_id: string
  goal: string | null
  active: boolean
  traces: IssueRuntimeDetail['traces']
}

export async function fetchSessionTraces(
  agentId: string,
  sessionId: string,
  limit = 40,
): Promise<SessionTracesDetail | null> {
  const params = new URLSearchParams({
    agent_id: agentId,
    session_id: sessionId,
    limit: String(limit),
  })
  const response = await fetch(apiUrl(`/api/runtime/session-traces?${params.toString()}`), {
    headers: jsonHeaders,
  })
  if (response.status === 404) return null
  if (!response.ok) throw new Error(await readIssueError(response, '会话轨迹没有读到'))
  return (await response.json()) as SessionTracesDetail
}

export async function pulseAutonomy(forcePlan = false): Promise<{
  ok: boolean
  outcome?: {
    dispatched_issue_ids: number[]
    resumed_issue_ids: number[]
    plan_deduction_triggered: string[]
  }
}> {
  const response = await fetch(apiUrl('/api/hub/autonomy/pulse'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({ force_plan: forcePlan }),
  })
  if (!response.ok) throw new Error(await readIssueError(response, '调度唤醒失败'))
  return await response.json()
}

export async function setRuntimeDrain(draining: boolean): Promise<{ ok: boolean; status?: RuntimeStatusSnapshot }> {
  const response = await fetch(apiUrl('/api/runtime/drain'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({ draining }),
  })
  if (!response.ok) throw new Error(await readIssueError(response, '切换排空状态失败'))
  return await response.json()
}

