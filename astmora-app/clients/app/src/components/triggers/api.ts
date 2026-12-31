import { apiUrl, authHeaders } from '@/server-base'

export type TriggerSourceKind = 'schedule' | 'external'
export type ScheduleMode = 'cron' | 'interval' | 'once'
export type TriggerActionKind = 'agent_message' | 'system_method' | 'script'
export type TriggerConcurrencyPolicy = 'skip' | 'allow' | 'queue'

export type ScheduleSourceConfig = {
  mode: ScheduleMode
  cron?: string
  interval_secs?: number
  run_at?: string
}

export type ExternalSourceConfig = {
  slug?: string
  auth_mode?: 'secret' | 'none'
  filter_path?: string
  filter_equals?: string
  dedup_path?: string
  min_interval_secs?: number
  sync_response?: boolean
}

export type AgentMessageActionConfig = {
  agent_id: string
  message_template: string
  session_target?: 'main' | 'background' | 'job_queue'
  capability?: string
  model_override?: string
}

export type SystemMethodActionConfig = {
  method: string
  params?: Record<string, unknown>
}

export type ScriptActionConfig = {
  mode?: 'inline' | 'file'
  interpreter?: string
  script: string
  args?: string[]
  working_dir?: string
  env?: Record<string, string>
  credential_ids?: string[]
}

export type TriggerView = {
  id: string
  name: string
  description: string
  enabled: boolean
  source_kind: TriggerSourceKind
  source_config: Record<string, unknown>
  action_kind: TriggerActionKind
  action_config: Record<string, unknown>
  concurrency_policy: TriggerConcurrencyPolicy
  timeout_secs: number
  notify_on_failure: boolean
  created_by: string
  external_slug?: string
  webhook_path?: string
  has_secret: boolean
  secret_hint: string
  next_fire_at?: string
  last_fired_at?: string
  last_status: string
  last_error: string
  fire_count: number
  created_at: string
  updated_at: string
}

export type TriggerRunRecord = {
  id: string
  trigger_id: string
  trigger_name: string
  fired_by: string
  status: 'running' | 'ok' | 'failed' | 'skipped' | string
  input_summary: string
  output_summary: string
  detail: Record<string, unknown>
  error: string
  duration_ms: number
  started_at: string
  finished_at?: string
}

export type AgentScheduleView = {
  id: string
  agent_id: string
  target: string
  kind: string
  status: string
  cron?: string
  delay?: { amount: number; unit: string } | null
  run_at?: string
  content: string
  capability?: string
  created_by: string
  next_fire_at: string
  last_fired_at?: string
  fire_count: number
  last_error?: string
  created_at: string
  updated_at: string
}

export type SystemMethodParamSpec = {
  name: string
  label: string
  kind: 'string' | 'boolean' | 'number' | 'json' | 'select' | string
  required: boolean
  default_value?: unknown
  description?: string
  options?: string[]
}

export type SystemMethodSpec = {
  id: string
  name: string
  category: string
  description: string
  risk: string
  params: SystemMethodParamSpec[]
}

export type SystemBuiltinTriggerInfo = {
  id: string
  name: string
  description: string
  schedule_hint: string
  category: string
  system_method: string
  default_params: Record<string, unknown>
}

export type TriggerSummaryStats = {
  total: number
  enabled: number
  schedule_count: number
  external_count: number
  agent_schedule_count: number
  system_builtin_count: number
  runs_24h: number
  failed_24h: number
  agent_scheduler_active?: boolean
  runtime_env?: string
}

export type UnifiedTriggersOverview = {
  triggers: TriggerView[]
  agent_schedules: AgentScheduleView[]
  system_builtins: SystemBuiltinTriggerInfo[]
  system_methods: SystemMethodSpec[]
  summary: TriggerSummaryStats
}

export type CreateTriggerPayload = {
  name: string
  description?: string
  enabled?: boolean
  source_kind: TriggerSourceKind
  source_config: Record<string, unknown>
  action_kind: TriggerActionKind
  action_config: Record<string, unknown>
  concurrency_policy?: TriggerConcurrencyPolicy
  timeout_secs?: number
  notify_on_failure?: boolean
}

export type UpdateTriggerPayload = Partial<CreateTriggerPayload>

export type CronPreviewFire = {
  utc: string
  local: string
}

async function readJson<T>(resp: Response): Promise<T> {
  const data = (await resp.json().catch(() => ({}))) as Record<string, unknown>
  if (!resp.ok) {
    const msg =
      typeof data.error === 'string' && data.error.trim()
        ? data.error
        : `HTTP ${resp.status}`
    throw new Error(msg)
  }
  return data as T
}

export async function fetchTriggersOverview(
  includeInactiveSchedules = false,
): Promise<UnifiedTriggersOverview> {
  const qs = includeInactiveSchedules ? '?include_inactive_schedules=true' : ''
  const resp = await fetch(apiUrl(`/api/triggers${qs}`), {
    headers: authHeaders(),
  })
  return readJson<UnifiedTriggersOverview>(resp)
}

export async function createTrigger(
  payload: CreateTriggerPayload,
): Promise<{ ok: boolean; trigger: TriggerView; external_secret?: string | null }> {
  const resp = await fetch(apiUrl('/api/triggers'), {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', ...authHeaders() },
    body: JSON.stringify(payload),
  })
  return readJson(resp)
}

export async function updateTrigger(
  id: string,
  payload: UpdateTriggerPayload,
): Promise<{ ok: boolean; trigger: TriggerView }> {
  const resp = await fetch(apiUrl(`/api/triggers/${encodeURIComponent(id)}`), {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json', ...authHeaders() },
    body: JSON.stringify(payload),
  })
  return readJson(resp)
}

export async function toggleTrigger(
  id: string,
  enabled?: boolean,
): Promise<{ ok: boolean; trigger: TriggerView }> {
  const resp = await fetch(apiUrl(`/api/triggers/${encodeURIComponent(id)}/toggle`), {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', ...authHeaders() },
    body: JSON.stringify(enabled === undefined ? {} : { enabled }),
  })
  return readJson(resp)
}

export async function deleteTrigger(id: string): Promise<{ ok: boolean; deleted: string }> {
  const resp = await fetch(apiUrl(`/api/triggers/${encodeURIComponent(id)}`), {
    method: 'DELETE',
    headers: authHeaders(),
  })
  return readJson(resp)
}

export async function fireTriggerManual(
  id: string,
  opts: { payload?: Record<string, unknown>; sync?: boolean } = {},
): Promise<{ accepted: boolean; sync: boolean; run_id: string; run?: TriggerRunRecord }> {
  const resp = await fetch(apiUrl(`/api/triggers/${encodeURIComponent(id)}/fire`), {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', ...authHeaders() },
    body: JSON.stringify({
      payload: opts.payload ?? {},
      sync: opts.sync ?? true,
    }),
  })
  return readJson(resp)
}

export async function rotateTriggerSecret(
  id: string,
): Promise<{ ok: boolean; trigger: TriggerView; external_secret: string }> {
  const resp = await fetch(
    apiUrl(`/api/triggers/${encodeURIComponent(id)}/rotate-secret`),
    {
      method: 'POST',
      headers: authHeaders(),
    },
  )
  return readJson(resp)
}

export async function fetchTriggerRuns(
  triggerId?: string,
  limit = 80,
): Promise<{ runs: TriggerRunRecord[] }> {
  const path = triggerId
    ? `/api/triggers/${encodeURIComponent(triggerId)}/runs?limit=${limit}`
    : `/api/triggers/runs?limit=${limit}`
  const resp = await fetch(apiUrl(path), {
    headers: authHeaders(),
  })
  return readJson(resp)
}

export async function previewCronExpression(
  cron: string,
  count = 5,
): Promise<{ ok: boolean; fires: CronPreviewFire[] }> {
  const resp = await fetch(apiUrl('/api/triggers/preview-cron'), {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', ...authHeaders() },
    body: JSON.stringify({ cron, count }),
  })
  return readJson(resp)
}

export async function fireSystemBuiltinTrigger(
  id: string,
): Promise<{ ok: boolean; run: TriggerRunRecord }> {
  const resp = await fetch(
    apiUrl(`/api/triggers/system/${encodeURIComponent(id)}/fire`),
    {
      method: 'POST',
      headers: authHeaders(),
    },
  )
  return readJson(resp)
}

export function buildFullWebhookUrl(webhookPath?: string): string {
  if (!webhookPath) return ''
  const resolved = apiUrl(webhookPath)
  if (/^https?:\/\//i.test(resolved)) return resolved
  if (typeof window !== 'undefined' && window.location?.origin) {
    return `${window.location.origin}${resolved.startsWith('/') ? resolved : `/${resolved}`}`
  }
  return resolved
}
