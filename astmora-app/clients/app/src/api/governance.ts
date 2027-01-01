import { apiUrl } from '../server-base'
import type { GatekeeperState } from './chat'
import { jsonHeaders, readError } from './shared'

export type SecurityPermissionMode = 'read_only' | 'workspace_write' | 'danger_full_access'

export type SecurityPolicy = {
  mode: SecurityPermissionMode
  extra_writable_roots: string[]
  protect_runtime_data: boolean
  protect_sensitive_paths: boolean
  enable_os_sandbox: boolean
  allow_interactive_approvals: boolean
  approval_timeout_secs: number
  allow_approval_keys?: string[]
  deny_rules?: string[]
}

export type ProjectHookRule = {
  id: string
  event: 'pre_tool_use' | 'post_tool_use' | 'turn_complete'
  tools?: string[]
  path_globs?: string[]
  command: string
  timeout_secs: number
  blocking?: boolean
  only_on_ok?: boolean
  description?: string
}

export type SecurityPolicySnapshot = {
  policy: SecurityPolicy
  sandbox: SandboxStatus
  project_policy_path?: string
  loaded_files?: string[]
  hooks?: ProjectHookRule[]
  warnings?: string[]
}

export type SandboxStatus = {
  backend: string
  abi_version?: number
  enforced: boolean
  note?: string
}

export type SecurityApprovalDecision =
  | 'allow_once'
  | 'allow_session'
  | 'allow_project'
  | 'downgrade'
  | 'deny'

export type SecurityApprovalRequest = {
  id: string
  agent_id: string
  session_id: string
  tool_name: string
  risk: 'low' | 'medium' | 'high' | 'critical'
  reason: string
  summary: string
  approval_key: string
  created_at: string
  source?: string
  category?: string
  title?: string
  flow?: string
  stage_index?: number
  stage_total?: number
  stage_label?: string
  details?: Record<string, unknown> | null
  allowed_decisions?: SecurityApprovalDecision[]
  downgrade_label?: string
  gatekeeper_state?: GatekeeperState
  hub_summary?: string | null
  hub_recommendation?: string | null
  resolved_by?: string | null
}

export type HubGatekeeperPolicy = {
  enabled: boolean
  intercept_choices: boolean
  choice_timeout_secs: number
  intercept_approvals: boolean
  max_auto_approve_risk: 'low' | 'medium' | 'high'
  intercept_incidents: boolean
  notify_on_auto_decision: boolean
  approval_timeout_secs?: number
  incident_timeout_secs?: number
}

export type HubGatekeeperResponse = {
  policy: HubGatekeeperPolicy
  pending_choices_count: number
  pending_approvals_count: number
  recent_auto_count: number
}

export type HubDecisionRecord = {
  id: string
  kind: 'choice' | 'approval' | 'incident' | 'evolution' | string
  target_id: string
  source_agent_id: string
  summary: string
  status: 'auto_resolved' | 'escalated' | 'timed_out' | string
  decision_json: Record<string, unknown> | unknown
  rationale: string
  user_overridable: boolean
  created_at: string
  resolved_at?: string | null
}

export async function getHubGatekeeper(): Promise<HubGatekeeperResponse> {
  const response = await fetch(apiUrl('/api/hub/gatekeeper'), { headers: jsonHeaders, cache: 'no-store' })
  if (!response.ok) throw new Error(await readError(response, '读取中枢守护策略失败'))
  return (await response.json()) as HubGatekeeperResponse
}

export async function updateHubGatekeeper(
  patch: Partial<HubGatekeeperPolicy>,
): Promise<{ policy: HubGatekeeperPolicy }> {
  const response = await fetch(apiUrl('/api/hub/gatekeeper'), {
    method: 'PUT',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(patch),
  })
  if (!response.ok) throw new Error(await readError(response, '保存中枢守护策略失败'))
  return (await response.json()) as { policy: HubGatekeeperPolicy }
}

export async function listHubDecisions(params?: {
  limit?: number
  kind?: string
}): Promise<{ items: HubDecisionRecord[]; total: number }> {
  const qs = new URLSearchParams()
  if (typeof params?.limit === 'number') qs.set('limit', String(params.limit))
  if (params?.kind) qs.set('kind', params.kind)
  const suffix = qs.toString() ? `?${qs.toString()}` : ''
  const response = await fetch(apiUrl(`/api/hub/decisions${suffix}`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) return { items: [], total: 0 }
  return (await response.json()) as { items: HubDecisionRecord[]; total: number }
}

export type EvolutionMode = 'client' | 'maintainer'

export type FeedbackGroupStatus = {
  evolution_mode: EvolutionMode
  enabled: boolean
  group_id: string
  effective_group_id: string
  poll_mins: number
  last_seen_seq: number
  last_poll_at?: string | null
}

export type HubAutonomyPolicy = {
  enabled: boolean
  fixed_brain_windows?: boolean
  sensor_interval_secs: number
  self_heal_cooldown_secs?: number
  cycle_timeout_secs: number
  max_dirty_files_before_freeze?: number
  allow_self_evolution?: boolean
  auto_promote_long_term?: boolean
  proactive_patrol_enabled?: boolean
  proactive_patrol_idle_mins?: number
  proactive_patrol_daily_cap?: number
  feedback_group_enabled?: boolean
  feedback_group_id?: string
  feedback_group_poll_mins?: number
  research_model?: string | null
  dispatch_model?: string | null
  action_model?: string | null
  forge_model?: string | null
  ops_model?: string | null
  brain_max_hot_entries?: number
}

export type HubBrainStatus = {
  session_id: string
  role: 'research' | 'dispatch' | 'action' | 'forge' | 'ops' | string | null
  label: string
  goal: string
  exists: boolean
  running: boolean
  queued_count: number
  active_directive: {
    id: string
    title: string
    status: string
    started_at?: string | null
  } | null
  engine: Record<string, unknown>
  policy_model?: string | null
  session_model?: string | null
  entry_count: number
}

export type HubForkStatus = {
  session_id: string
  parent_session_id: string
  role: 'research' | 'action' | 'forge' | 'general' | string | null
  label: string
  capability?: string | null
  goal: string
  status: 'running' | 'completed' | 'failed' | 'cancelled' | string
  running: boolean
  summary?: string | null
  error?: string | null
  started_at: string
  finished_at?: string | null
}

export type HubBranchFact = {
  key: string
  value: string
  durable: boolean
}

export type HubBranchMergeRecord = {
  id: string
  agent_id: string
  parent_session_id: string
  branch_session_id: string
  role: string
  status: 'done' | 'failed' | 'waiting_decision' | string
  merge_mode: 'report' | 'silent' | string
  summary: string
  facts: HubBranchFact[]
  artifacts: string[]
  consolidated: boolean
  consolidation_reason: string
  created_at: string
}

export type HubSharedFactRecord = {
  id: string
  scope: string
  fact_key: string
  value: string
  source_session_id: string
  durable: boolean
  updated_at: string
}

export type HubDirectiveRecord = {
  id: string
  target_brain: string
  title: string
  goal: string
  priority: number
  status: string
  summary?: string | null
  artifacts?: string[]
  error?: string | null
  source?: string | null
  created_at: string
  started_at?: string | null
  finished_at?: string | null
  updated_at: string
}

export type HubLiveBranchStatus = {
  session_id: string
  caller_session_id: string
  started_at: string
  running: boolean
}

export type HubEphemeralWorkerStatus = {
  session_id: string
  directive_id: string
  title: string
  source: string
  priority: number
  started_at: string
  running: boolean
}

export type HubScopeLockInfo = {
  scope_key: string
  owner_session_id: string
  work_id: string
  acquired_at: string
}

export type HubBrainsStatusResponse = {
  agent_id?: string
  brains: HubBrainStatus[]
  forks?: HubForkStatus[]
  live_branches?: HubLiveBranchStatus[]
  ephemeral_workers?: HubEphemeralWorkerStatus[]
  scope_locks?: HubScopeLockInfo[]
  recent_merges?: HubBranchMergeRecord[]
  shared_facts?: HubSharedFactRecord[]
  unconsolidated_merges?: number
  active_count: number
  active_directives: HubDirectiveRecord[]
  pending_events_count: number
}

export type HubMainEventRecord = {
  id: string
  kind: string
  source_brain: string
  directive_id: string
  title: string
  summary: string
  severity: string
  status: string
  created_at: string
  digested_at?: string | null
}

export type HubAutonomyStatusResponse = {
  evolution_mode?: EvolutionMode
  feedback_group?: FeedbackGroupStatus
  policy: HubAutonomyPolicy
  brains?: HubBrainStatus[]
  active_directives?: HubDirectiveRecord[]
  pending_events_count?: number
  sensor: {
    llm_all_degraded: boolean
    llm_healthy_models: string[]
    recent_incident_timeouts: number
    recent_friction_count: number
    health_alerts: string[]
    dirty_repo_debts?: Array<{ repo: string; dirty_files: number }>
    feature_freeze_active?: boolean
    feature_freeze_reasons?: string[]
    actionable_self_heal_alerts?: string[]
  }
  mind_files: Array<{
    name: string
    size_bytes: number
    updated_at: string
    canonical: boolean
  }>
}

export type AutonomyGeneRecord = {
  gene_id: string
  kind: string
  target_scope: string
  target_ref: string
  title: string
  summary: string
  content_markdown: string
  tags: string[]
  status: string
  inject_count: number
  positive_hits: number
  negative_hits: number
  created_at: string
  updated_at: string
}

export type AutonomyEvolutionRunRecord = {
  id: string
  trigger_reason: string
  proposal_kind: string
  proposal_title: string
  guardian_verdict: string
  guardian_note: string
  gene_id?: string | null
  staging_job_id?: string | null
  status: string
  duration_ms: number
  created_at: string
  updated_at: string
}

export type AutonomyDailyFitness = {
  day: string
  jobs_total: number
  jobs_done: number
  jobs_first_pass: number
  jobs_self_healed: number
  jobs_failed: number
  jobs_suspended: number
  first_pass_rate: number
  self_heal_rate: number
  friction_events: number
  tool_calls: number
  friction_rate: number
  genes_promoted: number
  genes_active: number
  genes_demoted: number
  learning_roi: number
  updated_at: string
}

export type EvolutionProposalRecord = {
  id: string
  category: string
  title: string
  summary: string
  evidence_markdown: string
  action_plan: string
  target_agent_id: string
  work_dir: string
  expected_benefit: string
  risk_level: 'low' | 'medium' | 'high' | string
  source_brain: string
  dedup_key: string
  status:
    | 'pending'
    | 'approved'
    | 'executed'
    | 'verified'
    | 'verification_failed'
    | 'failed'
    | 'dismissed'
    | 'deferred'
    | string
  linked_job_id?: string | null
  decision_note: string
  supersedes_gene_id?: string | null
  outcome_summary?: string
  completed_at?: string | null
  verified_at?: string | null
  verification_note?: string
  created_at: string
  updated_at: string
}

export type AutonomyPatrolStats = {
  enabled: boolean
  idle_mins: number
  daily_cap: number
  today_count: number
  last_patrol_at?: string | null
}

export type AutonomyOverviewResponse = {
  evolution_mode?: EvolutionMode
  sensor: {
    energy: 'green' | 'yellow' | 'red' | 'draining' | string
    energy_reason: string
    recent_friction_6h: number
    active_genes: number
    queues?: {
      immediate_queued?: number
      scheduled_queued?: number
      long_term_queued?: number
      running?: number
      suspended?: number
      golden_unharvested?: number
    }
  }
  today_fitness: AutonomyDailyFitness | null
  recent_evolution_runs: AutonomyEvolutionRunRecord[]
  active_genes: AutonomyGeneRecord[]
  pending_proposals?: EvolutionProposalRecord[]
  recently_executed_proposals?: EvolutionProposalRecord[]
  patrol?: AutonomyPatrolStats
}

export async function getAutonomyOverview(): Promise<AutonomyOverviewResponse> {
  const response = await fetch(apiUrl('/api/autonomy/overview'), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '自治总览没有读到'))
  return (await response.json()) as AutonomyOverviewResponse
}

export type FeedbackGroupPollResult = {
  ok: boolean
  skipped?: boolean
  reason?: string
  group_id?: string
  scanned?: number
  anomaly_tickets_created?: number
  anomaly_deduplicated?: number
  human_feedback_count?: number
  watcher_directive_id?: string | null
  cursor_before?: number
  cursor_after?: number
}

export async function pollFeedbackGroup(force = true): Promise<FeedbackGroupPollResult> {
  const response = await fetch(apiUrl('/api/hub/feedback-group/poll'), {
    method: 'POST',
    headers: jsonHeaders,
    body: JSON.stringify({ force }),
  })
  if (!response.ok) throw new Error(await readError(response, '巡检反馈群失败'))
  return (await response.json()) as FeedbackGroupPollResult
}

export async function triggerAutonomyEvolution(
  reason = 'manual_ui_trigger',
): Promise<{ run: AutonomyEvolutionRunRecord }> {
  const response = await fetch(apiUrl('/api/autonomy/evolution/run'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'Content-Type': 'application/json' },
    body: JSON.stringify({ reason }),
  })
  if (!response.ok) throw new Error(await readError(response, '自治总览没有读到'))
  return (await response.json()) as { run: AutonomyEvolutionRunRecord }
}

export async function triggerBackbrainPatrol(
  reason = 'manual_ui_patrol',
  force = true,
): Promise<{ ok: boolean; dispatched: boolean; reason?: string; directive_id?: string }> {
  const response = await fetch(apiUrl('/api/autonomy/evolution/patrol'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'Content-Type': 'application/json' },
    body: JSON.stringify({ reason, force }),
  })
  if (!response.ok) throw new Error(await readError(response, '启动后台检查失败'))
  return (await response.json()) as {
    ok: boolean
    dispatched: boolean
    reason?: string
    directive_id?: string
  }
}

export async function approveEvolutionProposal(
  proposalId: string,
  note?: string,
): Promise<{ ok: boolean; proposal: EvolutionProposalRecord }> {
  const response = await fetch(
    apiUrl(`/api/autonomy/proposals/${encodeURIComponent(proposalId)}/approve`),
    {
      method: 'POST',
      headers: { ...jsonHeaders, 'Content-Type': 'application/json' },
      body: JSON.stringify({ note }),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '批准建设建议失败'))
  return (await response.json()) as { ok: boolean; proposal: EvolutionProposalRecord }
}

export async function dismissEvolutionProposal(
  proposalId: string,
  options?: { defer?: boolean; note?: string },
): Promise<{ ok: boolean; proposal: EvolutionProposalRecord }> {
  const response = await fetch(
    apiUrl(`/api/autonomy/proposals/${encodeURIComponent(proposalId)}/dismiss`),
    {
      method: 'POST',
      headers: { ...jsonHeaders, 'Content-Type': 'application/json' },
      body: JSON.stringify({ defer: options?.defer ?? false, note: options?.note }),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '忽略建设建议失败'))
  return (await response.json()) as { ok: boolean; proposal: EvolutionProposalRecord }
}

export async function verifyEvolutionProposal(
  proposalId: string,
  options?: { verified?: boolean; note?: string },
): Promise<{ ok: boolean; proposal: EvolutionProposalRecord }> {
  const response = await fetch(
    apiUrl(`/api/autonomy/proposals/${encodeURIComponent(proposalId)}/verify`),
    {
      method: 'POST',
      headers: { ...jsonHeaders, 'Content-Type': 'application/json' },
      body: JSON.stringify({ verified: options?.verified ?? true, note: options?.note }),
    },
  )
  if (!response.ok) throw new Error(await readError(response, '验收建设建议失败'))
  return (await response.json()) as { ok: boolean; proposal: EvolutionProposalRecord }
}

export async function rollbackAutonomyGene(geneId: string): Promise<{ gene: AutonomyGeneRecord }> {
  const response = await fetch(
    apiUrl(`/api/autonomy/genes/${encodeURIComponent(geneId)}/rollback`),
    {
      method: 'POST',
      headers: jsonHeaders,
    },
  )
  if (!response.ok) throw new Error(await readError(response, '自治总览没有读到'))
  return (await response.json()) as { gene: AutonomyGeneRecord }
}

export async function getHubAutonomy(): Promise<HubAutonomyStatusResponse> {
  const response = await fetch(apiUrl('/api/hub/autonomy'), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '读取中枢自主大脑状态失败'))
  return (await response.json()) as HubAutonomyStatusResponse
}

export async function updateHubAutonomy(
  patch: Partial<HubAutonomyPolicy>,
): Promise<{ policy: HubAutonomyPolicy }> {
  const response = await fetch(apiUrl('/api/hub/autonomy'), {
    method: 'PUT',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(patch),
  })
  if (!response.ok) throw new Error(await readError(response, '保存中枢自主大脑策略失败'))
  return (await response.json()) as { policy: HubAutonomyPolicy }
}

export async function pulseHubAutonomy(body?: {
  mode?:
    | 'ops'
    | 'dispatch'
    | 'research'
    | 'evolve'
    | 'self_heal'
    | 'tactical_plan'
    | 'self_reflect'
    | 'strategic_explore'
  force?: boolean
  wait?: boolean
  reason?: string
}): Promise<Record<string, unknown>> {
  const response = await fetch(apiUrl('/api/hub/autonomy/pulse'), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(body ?? {}),
  })
  if (!response.ok) throw new Error(await readError(response, '触发中枢自主脉冲失败'))
  return (await response.json()) as Record<string, unknown>
}

export async function getHubBrains(agentId?: string): Promise<HubBrainsStatusResponse> {
  const aid = agentId?.trim()
  const qs = aid && aid !== 'intelligence-hub' ? `?agent_id=${encodeURIComponent(aid)}` : ''
  const response = await fetch(apiUrl(`/api/hub/brains${qs}`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) throw new Error(await readError(response, '读取运行状态失败'))
  return (await response.json()) as HubBrainsStatusResponse
}

export async function stopHubBrain(
  brainId: string,
  reason?: string,
  agentId?: string,
): Promise<Record<string, unknown>> {
  const body: Record<string, string> = {}
  if (reason) body.reason = reason
  const aid = agentId?.trim()
  if (aid && aid !== 'intelligence-hub') body.agent_id = aid
  const response = await fetch(apiUrl(`/api/hub/brains/${encodeURIComponent(brainId)}/stop`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(body),
  })
  if (!response.ok) throw new Error(await readError(response, '停止任务失败'))
  return (await response.json()) as Record<string, unknown>
}

export async function listHubDirectives(params?: {
  brain?: string
  status?: string
  limit?: number
}): Promise<{ items: HubDirectiveRecord[]; total: number }> {
  const qs = new URLSearchParams()
  if (params?.brain) qs.set('brain', params.brain)
  if (params?.status) qs.set('status', params.status)
  if (typeof params?.limit === 'number') qs.set('limit', String(params.limit))
  const suffix = qs.toString() ? `?${qs.toString()}` : ''
  const response = await fetch(apiUrl(`/api/hub/directives${suffix}`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) return { items: [], total: 0 }
  return (await response.json()) as { items: HubDirectiveRecord[]; total: number }
}

export async function cancelHubDirective(
  id: string,
  reason?: string,
): Promise<Record<string, unknown>> {
  const response = await fetch(apiUrl(`/api/hub/directives/${encodeURIComponent(id)}/cancel`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(reason ? { reason } : {}),
  })
  if (!response.ok) throw new Error(await readError(response, '取消中枢指令失败'))
  return (await response.json()) as Record<string, unknown>
}

export async function listHubInbox(params?: {
  status?: string
  includeSilent?: boolean
  limit?: number
}): Promise<{ items: HubMainEventRecord[]; total: number }> {
  const qs = new URLSearchParams()
  if (params?.status) qs.set('status', params.status)
  if (typeof params?.includeSilent === 'boolean') {
    qs.set('include_silent', String(params.includeSilent))
  }
  if (typeof params?.limit === 'number') qs.set('limit', String(params.limit))
  const suffix = qs.toString() ? `?${qs.toString()}` : ''
  const response = await fetch(apiUrl(`/api/hub/inbox${suffix}`), {
    headers: jsonHeaders,
    cache: 'no-store',
  })
  if (!response.ok) return { items: [], total: 0 }
  return (await response.json()) as { items: HubMainEventRecord[]; total: number }
}

export type ReviewTicket = {
  id: string
  agent_id: string
  session_id: string
  tool_name: string
  source: string
  category: string
  flow: string
  risk: string
  title: string
  summary: string
  reason: string
  approval_key: string
  stage_index: number
  stage_total: number
  stage_label: string
  details: Record<string, unknown> | null
  allowed_decisions: SecurityApprovalDecision[]
  stages_history: Array<Record<string, unknown>>
  status: string
  final_decision?: string | null
  decision_reason?: string | null
  created_at: string
  updated_at: string
  resolved_at?: string | null
}

export async function getSecurityPolicy(): Promise<SecurityPolicySnapshot | null> {
  const response = await fetch(apiUrl('/api/security/policy'), { headers: jsonHeaders })
  if (!response.ok) return null
  return (await response.json()) as SecurityPolicySnapshot
}

export async function reloadSecurityPolicy(): Promise<SecurityPolicySnapshot> {
  const response = await fetch(apiUrl('/api/security/policy/reload'), {
    method: 'POST',
    headers: jsonHeaders,
  })
  if (!response.ok) throw new Error(await readError(response, '重载项目安全策略失败'))
  return (await response.json()) as SecurityPolicySnapshot
}

export async function updateSecurityPolicy(payload: {
  mode?: SecurityPermissionMode
  allow_interactive_approvals?: boolean
  enable_os_sandbox?: boolean
  allow_approval_keys?: string[]
  deny_rules?: string[]
}): Promise<SecurityPolicySnapshot> {
  const response = await fetch(apiUrl('/api/security/policy'), {
    method: 'PUT',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  })
  if (!response.ok) throw new Error(await readError(response, '更新安全策略失败'))
  return (await response.json()) as SecurityPolicySnapshot
}

export async function listPendingApprovals(params?: {
  agent?: string
  session?: string
}): Promise<{ items: SecurityApprovalRequest[]; pending_count: number }> {
  const qs = new URLSearchParams()
  if (params?.agent) qs.set('agent', params.agent)
  if (params?.session) qs.set('session', params.session)
  const suffix = qs.toString() ? `?${qs.toString()}` : ''
  const response = await fetch(apiUrl(`/api/security/approvals${suffix}`), { headers: jsonHeaders })
  if (!response.ok) return { items: [], pending_count: 0 }
  return (await response.json()) as { items: SecurityApprovalRequest[]; pending_count: number }
}

export async function resolveSecurityApproval(
  id: string,
  decision: SecurityApprovalDecision,
  reason?: string,
): Promise<{ ok: boolean; approval_id: string; delivered: boolean }> {
  const response = await fetch(apiUrl(`/api/security/approvals/${encodeURIComponent(id)}/resolve`), {
    method: 'POST',
    headers: { ...jsonHeaders, 'content-type': 'application/json' },
    body: JSON.stringify({ decision, reason }),
  })
  if (!response.ok) throw new Error(await readError(response, '提交审批决策失败'))
  return (await response.json()) as { ok: boolean; approval_id: string; delivered: boolean }
}

export async function listReviewTickets(params?: {
  agent?: string
  status?: string
  limit?: number
}): Promise<{ ok: boolean; items: ReviewTicket[]; count: number }> {
  const qs = new URLSearchParams()
  if (params?.agent) qs.set('agent', params.agent)
  if (params?.status) qs.set('status', params.status)
  if (params?.limit) qs.set('limit', String(params.limit))
  const suffix = qs.toString() ? `?${qs.toString()}` : ''
  const response = await fetch(apiUrl(`/api/security/reviews${suffix}`), { headers: jsonHeaders })
  if (!response.ok) return { ok: false, items: [], count: 0 }
  return (await response.json()) as { ok: boolean; items: ReviewTicket[]; count: number }
}

