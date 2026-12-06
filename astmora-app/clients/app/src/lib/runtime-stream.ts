export type LlmProtocol = 'openai_chat' | 'openai_responses' | 'anthropic_messages'

export type TokenUsage = {
  prompt_tokens: number
  completion_tokens: number
  total_tokens: number
  cached_tokens?: number
  reasoning_tokens?: number
}

export type RunEvent = {
  event?: string
  content?: string
  text?: string
  message?: string
  name?: string
  detail?: string
  output?: string
  round?: number
  call_id?: string
  ok?: boolean
  session?: string
  user_entry_id?: string
  assistant_entry_id?: string
  calls?: { call_id?: string; name?: string; detail?: string; arguments?: unknown }[]
  stream?: string
  delta?: string
  pending_count?: number
  reason?: string
  repeat_count?: number
  circuit_broken?: boolean
  usage?: TokenUsage
}

export type LoopWarningState = {
  reason: string
  repeatCount: number
  circuitBroken: boolean
  at: number
}

type RawRecord = Record<string, unknown>

const NON_TOOL_STEP_TITLES = new Set([
  '正在思考',
  '思考已完成',
  '插队纠偏',
  '循环预警',
  '循环熔断',
])

const OUTPUT_TRUNCATION_PREFIX = '[...已省略较早输出...]\n'

function frameText(value: unknown): string {
  return typeof value === 'string' ? value : ''
}

function frameNumber(value: unknown): number {
  return typeof value === 'number' && Number.isFinite(value) ? value : 0
}

function asNonNegativeInt(value: unknown): number | undefined {
  if (typeof value !== 'number' || !Number.isFinite(value) || value < 0) return undefined
  return value
}

export function parseLlmProtocol(value: unknown): LlmProtocol {
  if (value === 'openai_responses') return 'openai_responses'
  if (value === 'anthropic_messages' || value === 'anthropic' || value === 'messages') {
    return 'anthropic_messages'
  }
  return 'openai_chat'
}

export function formatProtocolLabel(protocol?: string): string {
  if (protocol === 'openai_responses') return 'Responses'
  if (protocol === 'anthropic_messages') return 'Anthropic'
  if (protocol === 'openai_chat') return 'Chat'
  return ''
}

export function parseTokenUsage(raw: unknown): TokenUsage | undefined {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return undefined
  const row = raw as RawRecord
  const prompt_tokens = asNonNegativeInt(row.prompt_tokens) ?? 0
  const completion_tokens = asNonNegativeInt(row.completion_tokens) ?? 0
  let total_tokens = asNonNegativeInt(row.total_tokens) ?? 0
  if (total_tokens === 0 && (prompt_tokens > 0 || completion_tokens > 0)) {
    total_tokens = prompt_tokens + completion_tokens
  }
  if (prompt_tokens === 0 && completion_tokens === 0 && total_tokens === 0) {
    return undefined
  }
  const usage: TokenUsage = {
    prompt_tokens,
    completion_tokens,
    total_tokens,
  }
  const cached = asNonNegativeInt(row.cached_tokens)
  if (cached !== undefined) usage.cached_tokens = cached
  const reasoning = asNonNegativeInt(row.reasoning_tokens)
  if (reasoning !== undefined) usage.reasoning_tokens = reasoning
  return usage
}

/** One WebSocket `agent_stream` event in the shape the chat stream uses. */
export function mapWsRunEvent(event: RawRecord): RunEvent | null {
  const kind = frameText(event.type)
  if (kind === 'turn_started') {
    return {
      event: 'started',
      session: frameText(event.session),
      user_entry_id: frameText(event.userEntryId),
    }
  }
  if (kind === 'answer_delta') {
    return {
      event: 'answer_delta',
      round: frameNumber(event.round),
      text: frameText(event.text),
    }
  }
  if (kind === 'tool_output_delta') {
    return {
      event: 'tool_output_delta',
      call_id: frameText(event.callId) || frameText(event.call_id),
      name: frameText(event.name),
      stream: frameText(event.stream) || 'stdout',
      delta: frameText(event.delta),
    }
  }
  if (kind === 'usage') {
    const usage = parseTokenUsage(event.usage)
    if (!usage) return null
    return { event: 'usage', usage }
  }
  if (kind === 'steer_queued') {
    return {
      event: 'steer_queued',
      session: frameText(event.session) || frameText(event.session_id),
      message: frameText(event.message),
      pending_count: frameNumber(event.pendingCount ?? event.pending_count),
    }
  }
  if (kind === 'steer_applied') {
    const userSeq =
      frameText(event.userEntryId) ||
      (event.user_seq !== undefined && event.user_seq !== null ? String(event.user_seq) : '')
    return {
      event: 'steer_applied',
      session: frameText(event.session) || frameText(event.session_id),
      user_entry_id: userSeq,
      message: frameText(event.message),
    }
  }
  if (kind === 'loop_warning') {
    return {
      event: 'loop_warning',
      session: frameText(event.session) || frameText(event.session_id),
      reason: frameText(event.reason),
      repeat_count: frameNumber(event.repeatCount ?? event.repeat_count),
      circuit_broken: event.circuitBroken === true || event.circuit_broken === true,
    }
  }
  if (kind === 'turn_completed') {
    return {
      event: 'finished',
      session: frameText(event.session),
      assistant_entry_id: frameText(event.assistantEntryId),
      content: frameText(event.content),
    }
  }
  if (kind === 'turn_canceled') {
    return { event: 'stopped', session: frameText(event.session) }
  }
  if (kind === 'turn_failed') {
    return { event: 'error', message: frameText(event.error) }
  }
  if (kind !== 'timeline') return null
  const item = event.item
  if (!item || typeof item !== 'object') return null
  const row = item as RawRecord
  const itemKind = frameText(row.type)
  if (itemKind === 'reasoning') {
    return {
      event: 'thinking',
      round: frameNumber(row.round),
      text: frameText(row.text),
    }
  }
  if (itemKind === 'compaction') {
    return {
      event: 'compacted',
      text: frameText(row.text),
    }
  }
  if (itemKind !== 'tool_call') return null
  if (frameText(row.status) === 'running') {
    return {
      event: 'tools_started',
      round: frameNumber(row.round),
      calls: [
        {
          call_id: frameText(row.callId),
          name: frameText(row.name),
          detail: frameText(row.detail),
          arguments: row.arguments,
        },
      ],
    }
  }
  return {
    event: 'tool_finished',
    call_id: frameText(row.callId),
    name: frameText(row.name),
    detail: frameText(row.tool_path ?? row.detail),
    output: frameText(row.output),
    ok: frameText(row.status) !== 'failed',
  }
}

/** Maps a raw server SSE `RuntimeEvent` JSON payload into `RunEvent`. */
export function mapSseRunEvent(raw: RawRecord): RunEvent | null {
  if (typeof raw.event === 'string') return raw as RunEvent
  const kind = frameText(raw.type)
  if (kind === 'turn_start') {
    return {
      event: 'started',
      session: frameText(raw.session_id),
      user_entry_id: raw.user_seq !== undefined ? String(raw.user_seq) : '',
    }
  }
  if (kind === 'thinking_delta') {
    return { event: 'thinking', round: 1, text: frameText(raw.delta) }
  }
  if (kind === 'content_delta') {
    return { event: 'answer_delta', round: 1, text: frameText(raw.delta) }
  }
  if (kind === 'tool_start') {
    const args = raw.arguments
    return {
      event: 'tools_started',
      round: 1,
      calls: [
        {
          call_id: frameText(raw.call_id),
          name: frameText(raw.name),
          detail: args && typeof args === 'object' ? JSON.stringify(args).slice(0, 120) : '',
          arguments: args,
        },
      ],
    }
  }
  if (kind === 'tool_output_delta') {
    return {
      event: 'tool_output_delta',
      session: frameText(raw.session_id),
      call_id: frameText(raw.call_id),
      name: frameText(raw.name),
      stream: frameText(raw.stream) || 'stdout',
      delta: frameText(raw.delta),
    }
  }
  if (kind === 'tool_result') {
    return {
      event: 'tool_finished',
      call_id: frameText(raw.call_id),
      name: frameText(raw.name),
      detail: frameText(raw.tool_path),
      output: frameText(raw.output),
      ok: raw.ok !== false,
    }
  }
  if (kind === 'usage') {
    const usage = parseTokenUsage(raw.usage)
    if (!usage) return null
    return {
      event: 'usage',
      session: frameText(raw.session_id),
      usage,
    }
  }
  if (kind === 'steer_queued') {
    return {
      event: 'steer_queued',
      session: frameText(raw.session_id),
      message: frameText(raw.message),
      pending_count: frameNumber(raw.pending_count),
    }
  }
  if (kind === 'steer_applied') {
    return {
      event: 'steer_applied',
      session: frameText(raw.session_id),
      user_entry_id:
        raw.user_seq !== undefined && raw.user_seq !== null ? String(raw.user_seq) : '',
      message: frameText(raw.message),
    }
  }
  if (kind === 'loop_warning') {
    return {
      event: 'loop_warning',
      session: frameText(raw.session_id),
      reason: frameText(raw.reason),
      repeat_count: frameNumber(raw.repeat_count),
      circuit_broken: raw.circuit_broken === true,
    }
  }
  if (kind === 'done') {
    return {
      event: 'finished',
      session: frameText(raw.session_id),
      assistant_entry_id:
        raw.assistant_seq !== undefined && raw.assistant_seq !== null
          ? String(raw.assistant_seq)
          : '',
      content: frameText(raw.content),
    }
  }
  if (kind === 'error') {
    return { event: 'error', message: frameText(raw.message) }
  }
  return null
}

export function appendLiveToolOutput(existing: string, delta: string, maxChars = 65_536): string {
  if (!delta) return existing
  const combined = existing + delta
  if (combined.length <= maxChars) return combined
  if (maxChars <= OUTPUT_TRUNCATION_PREFIX.length) {
    return combined.slice(-maxChars)
  }
  const keep = maxChars - OUTPUT_TRUNCATION_PREFIX.length
  return OUTPUT_TRUNCATION_PREFIX + combined.slice(combined.length - keep)
}

export function findToolOutputTargetIndex<T extends { callId?: string; title: string }>(
  steps: readonly T[],
  callId?: string,
  name?: string,
): number {
  const trimmedCallId = callId?.trim() ?? ''
  if (trimmedCallId) {
    for (let i = steps.length - 1; i >= 0; i -= 1) {
      if (steps[i].callId === trimmedCallId) return i
    }
  }
  const needle = name?.trim().toLowerCase() ?? ''
  let fallback = -1
  for (let i = steps.length - 1; i >= 0; i -= 1) {
    const step = steps[i]
    if (NON_TOOL_STEP_TITLES.has(step.title)) continue
    if (trimmedCallId && step.callId && step.callId !== trimmedCallId) continue
    if (needle && step.title.toLowerCase().includes(needle)) return i
    if (fallback < 0) fallback = i
  }
  return fallback
}

export function normalizePendingSteers(current: readonly string[], event: RunEvent): string[] {
  const kind = event.event
  if (kind === 'steer_queued') {
    const msg = (event.message ?? '').trim()
    if (!msg || current.includes(msg)) return current as string[]
    return [...current, msg]
  }
  if (kind === 'steer_applied') {
    if (current.length === 0) return current as string[]
    const msg = (event.message ?? '').trim()
    if (msg) {
      const exact = current.indexOf(msg)
      if (exact >= 0) return current.filter((_, idx) => idx !== exact)
    }
    return current.slice(1)
  }
  if (kind === 'started' || kind === 'finished' || kind === 'stopped' || kind === 'error') {
    return current.length === 0 ? (current as string[]) : []
  }
  return current as string[]
}

export function formatTokenCount(tokens: number): string {
  if (!Number.isFinite(tokens) || tokens <= 0) return '0'
  if (tokens < 1000) return String(Math.round(tokens))
  if (tokens < 1_000_000) {
    const k = tokens >= 100_000 ? Math.round(tokens / 1000).toString() : (tokens / 1000).toFixed(1)
    return `${k.replace(/\.0$/, '')}k`
  }
  const m = (tokens / 1_000_000).toFixed(1)
  return `${m.replace(/\.0$/, '')}M`
}

export function formatUsageSummary(usage?: TokenUsage | null): string {
  if (!usage) return ''
  const prompt = Number.isFinite(usage.prompt_tokens) && usage.prompt_tokens > 0 ? usage.prompt_tokens : 0
  const completion =
    Number.isFinite(usage.completion_tokens) && usage.completion_tokens > 0
      ? usage.completion_tokens
      : 0
  const total = Number.isFinite(usage.total_tokens) && usage.total_tokens > 0 ? usage.total_tokens : 0
  if (prompt === 0 && completion === 0 && total === 0) return ''

  const parts: string[] = []
  if (prompt > 0 && completion > 0) {
    parts.push(`上下文 ${formatTokenCount(prompt)} · 输出 ${formatTokenCount(completion)}`)
  } else {
    parts.push(`${formatTokenCount(total || prompt || completion)} tokens`)
  }
  if (usage.cached_tokens && usage.cached_tokens > 0 && prompt > 0) {
    const pct = Math.min(100, Math.round((usage.cached_tokens / prompt) * 100))
    parts.push(`缓存 ${pct}%`)
  }
  if (usage.reasoning_tokens && usage.reasoning_tokens > 0) {
    parts.push(`思考 ${formatTokenCount(usage.reasoning_tokens)}`)
  }
  return parts.join(' · ')
}
