export type RemoteAgentSessionItem = {
  id: string
  title?: string
  kind?: string
  goal?: string
  status?: string
  updated_at?: string
}

export type RemoteAgentHistoryMessage = {
  seq?: number
  role: 'user' | 'assistant' | 'tool' | 'system' | string
  text: string
  thinking?: string
  toolName?: string
  toolPath?: string
  toolOk?: boolean
  origin?: string
  createdAt?: string
}

export type RemoteAgentToolStep = {
  id: string
  callId?: string
  name: string
  detail?: string
  status: 'running' | 'done' | 'error'
  outputPreview?: string
}

export type RemoteAgentLiveTurnState = {
  userMsg: string
  userSeq?: number
  assistantSeq?: number
  thinking: string
  closedAnswers: string[]
  answer: string
  tools: RemoteAgentToolStep[]
  steers: string[]
  warning: string
  error: string
  done: boolean
}

export type RemoteHistoryDisplayItem =
  | {
      kind: 'message'
      key: string
      message: RemoteAgentHistoryMessage
    }
  | {
      kind: 'tool_group'
      key: string
      tools: RemoteAgentHistoryMessage[]
    }

export function createEmptyRemoteLiveTurn(userMsg = ''): RemoteAgentLiveTurnState {
  return {
    userMsg,
    thinking: '',
    closedAnswers: [],
    answer: '',
    tools: [],
    steers: [],
    warning: '',
    error: '',
    done: false,
  }
}

export function normalizeRemoteToolName(raw: unknown): string {
  const trimmed = typeof raw === 'string' ? raw.trim() : ''
  if (!trimmed) return 'tool'
  return trimmed.startsWith('mcp__astmora-core__')
    ? trimmed.slice('mcp__astmora-core__'.length) || trimmed
    : trimmed
}

export function summarizeRemoteToolArgs(args: unknown): string {
  if (!args || typeof args !== 'object') return ''
  if (!Array.isArray(args)) {
    const obj = args as Record<string, unknown>
    for (const key of [
      'command',
      'path',
      'file_path',
      'pattern',
      'action',
      'goal',
      'query',
      'url',
    ]) {
      const val = obj[key]
      if (typeof val === 'string') {
        const compact = val.replace(/\s+/g, ' ').trim()
        if (compact) return compact.slice(0, 120)
      }
    }
    if (Object.keys(obj).length === 0) return ''
  }
  try {
    const raw = JSON.stringify(args)
    if (!raw || raw === '{}' || raw === '[]') return ''
    return raw.slice(0, 120)
  } catch {
    return ''
  }
}

export function formatRemoteSessionLabel(item: RemoteAgentSessionItem): string {
  if (item.id === 'main') return '主会话 (main)'
  if (item.id === 'brain-ops') return '后台 (brain-ops)'
  const explicit = item.title?.trim() || item.goal?.trim() || ''
  if (explicit && explicit !== item.id) return explicit
  if (item.id.startsWith('chat-')) return `会话 ${item.id.slice(5, 11)}`
  if (item.id.startsWith('fork-')) return `分叉 ${item.id.slice(5, 11)}`
  return item.id
}

export function parseRemoteAgentSessionsResponse(body: unknown): RemoteAgentSessionItem[] {
  const rows = Array.isArray(body)
    ? body
    : body && typeof body === 'object' && Array.isArray((body as Record<string, unknown>).sessions)
      ? ((body as Record<string, unknown>).sessions as unknown[])
      : []

  const items: RemoteAgentSessionItem[] = []
  const seen = new Set<string>()
  for (const row of rows) {
    if (!row || typeof row !== 'object') continue
    const r = row as Record<string, unknown>
    const id = String(r.id ?? r.session_id ?? '').trim()
    if (!id || seen.has(id)) continue
    const kind = typeof r.kind === 'string' ? r.kind.trim().toLowerCase() : ''
    if (kind === 'compact' || id.startsWith('compact-') || id.startsWith('mesh-ask-')) {
      continue
    }
    seen.add(id)
    const explicitTitle = typeof r.title === 'string' ? r.title.trim() : ''
    const goal = typeof r.goal === 'string' ? r.goal.trim() : ''
    const capability = typeof r.capability === 'string' ? r.capability.trim() : ''
    const title =
      explicitTitle ||
      goal ||
      (capability ? `[${capability}] ${id}` : '') ||
      undefined
    items.push({
      id,
      title,
      kind: kind || undefined,
      goal: goal || undefined,
      status: typeof r.status === 'string' ? r.status : undefined,
      updated_at: typeof r.updated_at === 'string' ? r.updated_at : undefined,
    })
  }
  return items
}

export function parseRemoteAgentHistoryResponse(body: unknown): RemoteAgentHistoryMessage[] {
  let raw: unknown[] = []
  if (Array.isArray(body)) {
    raw = body
  } else if (body && typeof body === 'object') {
    const obj = body as Record<string, unknown>
    if (Array.isArray(obj.history)) {
      raw = obj.history
    } else if (Array.isArray(obj.entries)) {
      raw = obj.entries
    } else if (Array.isArray(obj.messages)) {
      raw = obj.messages
    } else if (Array.isArray(obj.items)) {
      raw = obj.items
    }
  }

  const indexed = raw
    .map((item, idx) => ({ item, idx }))
    .filter(
      (entry): entry is { item: Record<string, unknown>; idx: number } =>
        Boolean(entry.item) && typeof entry.item === 'object',
    )

  indexed.sort((a, b) => {
    const sa = typeof a.item.seq === 'number' ? a.item.seq : Number.NaN
    const sb = typeof b.item.seq === 'number' ? b.item.seq : Number.NaN
    if (Number.isFinite(sa) && Number.isFinite(sb) && sa !== sb) return sa - sb
    return a.idx - b.idx
  })

  const callArgsById = new Map<string, unknown>()
  for (const { item } of indexed) {
    if (!Array.isArray(item.tool_calls)) continue
    for (const tc of item.tool_calls) {
      if (!tc || typeof tc !== 'object') continue
      const row = tc as Record<string, unknown>
      const cid = typeof row.id === 'string' ? row.id.trim() : ''
      if (cid && row.arguments !== undefined) {
        callArgsById.set(cid, row.arguments)
      }
    }
  }

  const out: RemoteAgentHistoryMessage[] = []
  for (const { item: r } of indexed) {
    const role = String(r.role ?? r.kind ?? '').toLowerCase()
    const seq = typeof r.seq === 'number' && Number.isFinite(r.seq) ? r.seq : undefined
    const text =
      typeof r.content === 'string'
        ? r.content
        : typeof r.text === 'string'
          ? r.text
          : ''
    const createdAt =
      typeof r.created_at === 'string'
        ? r.created_at
        : typeof r.timestamp === 'string'
          ? r.timestamp
          : undefined
    const origin =
      typeof r.origin === 'string' && r.origin.trim() ? r.origin.trim() : undefined

    if (role === 'user') {
      if (!text.trim()) continue
      out.push({
        seq,
        role: 'user',
        text,
        ...(origin ? { origin } : {}),
        ...(createdAt ? { createdAt } : {}),
      })
    } else if (role === 'assistant') {
      const thinking = typeof r.thinking === 'string' ? r.thinking.trim() : ''
      if (!text.trim() && !thinking) continue
      out.push({
        seq,
        role: 'assistant',
        text,
        ...(thinking ? { thinking } : {}),
        ...(origin ? { origin } : {}),
        ...(createdAt ? { createdAt } : {}),
      })
    } else if (role === 'tool') {
      let toolOk = true
      if (text.trim()) {
        try {
          const parsed = JSON.parse(text) as Record<string, unknown>
          if (typeof parsed.ok === 'boolean') toolOk = parsed.ok
        } catch {
          // plain-text tool result
        }
      }
      const toolName = normalizeRemoteToolName(r.tool_name)
      const explicitPath = typeof r.tool_path === 'string' ? r.tool_path.trim() : ''
      const callId = typeof r.tool_call_id === 'string' ? r.tool_call_id.trim() : ''
      const argSummary = callId ? summarizeRemoteToolArgs(callArgsById.get(callId)) : ''
      const toolPath = explicitPath || argSummary || undefined
      out.push({
        seq,
        role: 'tool',
        text,
        toolName,
        ...(toolPath ? { toolPath } : {}),
        toolOk,
        ...(createdAt ? { createdAt } : {}),
      })
    }
  }
  return out
}

export function groupRemoteHistoryForDisplay(
  messages: readonly RemoteAgentHistoryMessage[],
): RemoteHistoryDisplayItem[] {
  const items: RemoteHistoryDisplayItem[] = []
  let pendingTools: RemoteAgentHistoryMessage[] = []

  const flushTools = () => {
    if (pendingTools.length === 0) return
    const first = pendingTools[0]!
    const last = pendingTools[pendingTools.length - 1]!
    items.push({
      kind: 'tool_group',
      key: `tools:${first.seq ?? items.length}-${last.seq ?? pendingTools.length}`,
      tools: pendingTools,
    })
    pendingTools = []
  }

  for (let i = 0; i < messages.length; i += 1) {
    const msg = messages[i]!
    if (msg.role === 'tool') {
      pendingTools.push(msg)
    } else {
      flushTools()
      items.push({
        kind: 'message',
        key: msg.seq !== undefined ? `msg:${msg.seq}` : `msg:idx-${i}`,
        message: msg,
      })
    }
  }
  flushTools()
  return items
}

export function parseSseLinesFromBuffer(
  buffer: string,
  flush = false,
): { events: Record<string, unknown>[]; remaining: string } {
  const events: Record<string, unknown>[] = []
  let rest = buffer

  const handleLine = (rawLine: string) => {
    const line = rawLine.trim()
    if (!line || line.startsWith(':')) return
    if (!line.startsWith('data:')) return
    const payload = line.slice(5).trim()
    if (!payload || payload === '[DONE]') return
    try {
      const parsed: unknown = JSON.parse(payload)
      if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
        events.push(parsed as Record<string, unknown>)
      }
    } catch {
      // ignore malformed or non-JSON keepalive frames
    }
  }

  let nlIdx = rest.indexOf('\n')
  while (nlIdx !== -1) {
    handleLine(rest.slice(0, nlIdx))
    rest = rest.slice(nlIdx + 1)
    nlIdx = rest.indexOf('\n')
  }

  if (flush && rest.trim()) {
    handleLine(rest)
    rest = ''
  }

  return { events, remaining: rest }
}

function asString(value: unknown): string {
  return typeof value === 'string' ? value : ''
}

function asFiniteNumber(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isFinite(value) ? value : undefined
}

export function applyRemoteAgentStreamEvent(
  prev: RemoteAgentLiveTurnState,
  rawEv: Record<string, unknown>,
): RemoteAgentLiveTurnState {
  // Support session-resume stream envelopes: `{ seq, replay, event: { type: ... } }`
  if (rawEv.replay_end === true && rawEv.active === false) {
    return {
      ...prev,
      tools: prev.tools.map((t) => (t.status === 'running' ? { ...t, status: 'done' } : t)),
      done: true,
    }
  }
  const ev =
    rawEv.type === undefined &&
    rawEv.kind === undefined &&
    rawEv.event &&
    typeof rawEv.event === 'object' &&
    !Array.isArray(rawEv.event)
      ? (rawEv.event as Record<string, unknown>)
      : rawEv

  const kind = asString(ev.type || ev.kind).trim()
  if (!kind) return prev

  if (kind === 'turn_start' || kind === 'TurnStart') {
    const userSeq = asFiniteNumber(ev.user_seq)
    return userSeq !== undefined ? { ...prev, userSeq } : prev
  }

  if (kind === 'thinking_delta' || kind === 'ThinkingDelta') {
    const delta = asString(ev.delta) || asString(ev.text)
    if (!delta) return prev
    return { ...prev, thinking: prev.thinking + delta }
  }

  if (
    kind === 'content_delta' ||
    kind === 'ContentDelta' ||
    kind === 'text_delta' ||
    kind === 'TextDelta' ||
    kind === 'answer_delta'
  ) {
    const delta = asString(ev.delta) || asString(ev.text)
    if (!delta) return prev
    return { ...prev, answer: prev.answer + delta }
  }

  if (kind === 'tool_start' || kind === 'ToolStart') {
    const name = normalizeRemoteToolName(ev.name ?? ev.tool)
    const callId = asString(ev.call_id).trim() || undefined
    const detail = summarizeRemoteToolArgs(ev.arguments) || asString(ev.detail).trim() || undefined
    const closedAnswers = prev.answer.trim()
      ? [...prev.closedAnswers, prev.answer]
      : prev.closedAnswers
    const answer = prev.answer.trim() ? '' : prev.answer
    const existingIdx = callId ? prev.tools.findIndex((t) => t.callId === callId) : -1
    const nextTools = [...prev.tools]
    if (existingIdx >= 0) {
      const existing = nextTools[existingIdx]!
      nextTools[existingIdx] = {
        ...existing,
        name,
        detail: detail ?? existing.detail,
        status: 'running',
      }
    } else {
      nextTools.push({
        id: callId || `tool-${prev.tools.length + 1}`,
        callId,
        name,
        detail,
        status: 'running',
      })
    }
    return { ...prev, closedAnswers, answer, tools: nextTools }
  }

  if (kind === 'tool_output_delta' || kind === 'ToolOutputDelta') {
    const delta = asString(ev.delta)
    if (!delta) return prev
    const callId = asString(ev.call_id).trim() || undefined
    const name = normalizeRemoteToolName(ev.name ?? ev.tool)
    let idx = callId ? prev.tools.findIndex((t) => t.callId === callId) : -1
    if (idx < 0) {
      for (let i = prev.tools.length - 1; i >= 0; i -= 1) {
        if (prev.tools[i]!.status === 'running' && prev.tools[i]!.name === name) {
          idx = i
          break
        }
      }
    }
    if (idx < 0) return prev
    const nextTools = [...prev.tools]
    const target = nextTools[idx]!
    const combined = (target.outputPreview ?? '') + delta
    nextTools[idx] = {
      ...target,
      outputPreview: combined.length > 240 ? combined.slice(-240) : combined,
    }
    return { ...prev, tools: nextTools }
  }

  if (
    kind === 'tool_result' ||
    kind === 'ToolResult' ||
    kind === 'tool_end' ||
    kind === 'ToolEnd'
  ) {
    const callId = asString(ev.call_id).trim() || undefined
    const name = normalizeRemoteToolName(ev.name ?? ev.tool)
    const ok = ev.ok !== false
    const toolPath = asString(ev.tool_path).trim()
    let idx = callId ? prev.tools.findIndex((t) => t.callId === callId) : -1
    if (idx < 0) {
      for (let i = prev.tools.length - 1; i >= 0; i -= 1) {
        if (prev.tools[i]!.status === 'running' && prev.tools[i]!.name === name) {
          idx = i
          break
        }
      }
    }
    if (idx < 0) {
      for (let i = prev.tools.length - 1; i >= 0; i -= 1) {
        if (prev.tools[i]!.status === 'running') {
          idx = i
          break
        }
      }
    }
    if (idx < 0) return prev
    const nextTools = [...prev.tools]
    const target = nextTools[idx]!
    nextTools[idx] = {
      ...target,
      detail: toolPath || target.detail,
      status: ok ? 'done' : 'error',
    }
    return { ...prev, tools: nextTools }
  }

  if (kind === 'steer_queued' || kind === 'SteerQueued') {
    const msg = asString(ev.message).trim()
    if (!msg) return prev
    if (prev.steers[prev.steers.length - 1] === msg) return prev
    return { ...prev, steers: [...prev.steers, msg] }
  }

  if (kind === 'steer_applied' || kind === 'SteerApplied') {
    const msg = asString(ev.message).trim()
    if (!msg || prev.steers.length === 0) return prev
    const idx = prev.steers.indexOf(msg)
    if (idx < 0) return prev
    const nextSteers = [...prev.steers]
    nextSteers.splice(idx, 1)
    return { ...prev, steers: nextSteers }
  }

  if (kind === 'loop_warning' || kind === 'LoopWarning') {
    const reason = asString(ev.reason).trim()
    return reason ? { ...prev, warning: reason } : prev
  }

  if (kind === 'error' || kind === 'Error') {
    const msg =
      asString(ev.message).trim() ||
      asString(ev.error).trim() ||
      '远端智能体执行出错'
    return {
      ...prev,
      error: msg,
      tools: prev.tools.map((t) => (t.status === 'running' ? { ...t, status: 'error' } : t)),
      done: true,
    }
  }

  if (kind === 'done' || kind === 'Done') {
    const finalContent = asString(ev.content)
    const assistantSeq = asFiniteNumber(ev.assistant_seq)
    const lastClosed = prev.closedAnswers[prev.closedAnswers.length - 1]?.trim() ?? ''
    const nextAnswer =
      prev.answer.trim()
        ? prev.answer
        : finalContent.trim() && finalContent.trim() !== lastClosed
          ? finalContent
          : prev.answer
    return {
      ...prev,
      assistantSeq: assistantSeq ?? prev.assistantSeq,
      answer: nextAnswer,
      tools: prev.tools.map((t) => (t.status === 'running' ? { ...t, status: 'done' } : t)),
      done: true,
    }
  }

  return prev
}

export function historyContainsLiveTurn(
  history: readonly RemoteAgentHistoryMessage[],
  live: RemoteAgentLiveTurnState,
): boolean {
  if (history.length === 0) return false
  if (live.assistantSeq !== undefined) {
    return history.some((m) => m.seq === live.assistantSeq)
  }
  const hasAnswer = Boolean(live.answer.trim() || live.closedAnswers.length > 0)
  if (live.userSeq !== undefined) {
    const hasUser = history.some((m) => m.seq === live.userSeq)
    if (!hasUser) return false
    if (!hasAnswer) return true
    return history.some(
      (m) => m.role === 'assistant' && m.seq !== undefined && m.seq > live.userSeq!,
    )
  }
  const cleanUser = live.userMsg.trim()
  if (!cleanUser) {
    if (!hasAnswer) return true
    const finalText = (
      live.answer.trim() ||
      live.closedAnswers[live.closedAnswers.length - 1]?.trim() ||
      ''
    )
    return history.some((m) => m.role === 'assistant' && m.text.trim() === finalText)
  }
  let lastUserIdx = -1
  for (let i = history.length - 1; i >= 0; i -= 1) {
    if (history[i]!.role === 'user' && history[i]!.text.trim() === cleanUser) {
      lastUserIdx = i
      break
    }
  }
  if (lastUserIdx < 0) return false
  if (!hasAnswer) return true
  return history.slice(lastUserIdx + 1).some((m) => m.role === 'assistant' && Boolean(m.text.trim()))
}
