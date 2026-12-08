export type StepKind =
  | 'think'
  | 'terminal'
  | 'read'
  | 'write'
  | 'edit'
  | 'search'
  | 'web'
  | 'browser'
  | 'schedule'
  | 'memory'
  | 'agent'
  | 'steer'
  | 'warning'
  | 'tool'

export type ParsedActivityStep = {
  kind: StepKind
  label: string
  detail: string
  badge?: string
}

function unescapeSimpleString(raw: string, startAfterQuote: number): string {
  let out = ''
  let i = startAfterQuote
  while (i < raw.length) {
    const ch = raw[i]
    if (ch === '"') break
    if (ch === '\\' && i + 1 < raw.length) {
      const next = raw[i + 1]
      if (next === 'n') {
        out += ' '
        i += 2
        continue
      }
      if (next === 'r' || next === 't') {
        out += ' '
        i += 2
        continue
      }
      if (next === '"' || next === '\\' || next === '/') {
        out += next
        i += 2
        continue
      }
    }
    out += ch
    i += 1
  }
  return out.replace(/\s+/g, ' ').trim()
}

function extractFallbackCommandFromBody(body?: string): string {
  if (!body) return ''
  const trimmed = body.trim()
  if (!trimmed) return ''

  let jsonStart = trimmed.indexOf('{')
  const nl = trimmed.indexOf('\n')
  if (nl > 0 && /^[\w.:-]{1,80}$/.test(trimmed.slice(0, nl).trim())) {
    const after = trimmed.slice(nl + 1).search(/\S/)
    if (after >= 0 && trimmed[nl + 1 + after] === '{') {
      jsonStart = nl + 1 + after
    }
  }
  if (jsonStart < 0) return ''

  const slice = trimmed.slice(jsonStart)
  try {
    const parsed = JSON.parse(slice) as Record<string, unknown>
    for (const key of ['command', 'cmd', 'path', 'file_path', 'query', 'url', 'pattern']) {
      const val = parsed?.[key]
      if (typeof val === 'string' && val.trim()) {
        return val.replace(/\s+/g, ' ').trim()
      }
    }
  } catch {
    for (const key of ['command', 'cmd', 'path', 'file_path', 'query', 'url', 'pattern']) {
      const match = new RegExp(`"${key}"\\s*:\\s*"`).exec(slice)
      if (match) {
        const value = unescapeSimpleString(slice, match.index + match[0].length)
        if (value) return value
      }
    }
  }
  return ''
}

function extractThinkingPreview(body?: string): string {
  if (!body) return ''
  const lines = body
    .split(/\r?\n/)
    .map((line) =>
      line
        .trim()
        .replace(/^(?:#{1,6}\s+|[-*+]\s+|>\s+|\d+\.\s+)/, '')
        .replace(/^`+|`+$/g, '')
        .replace(/\*\*([^*]+)\*\*/g, '$1')
        .replace(/\*([^*]+)\*/g, '$1')
        .replace(/`([^`]+)`/g, '$1')
        .replace(/\s+/g, ' ')
        .trim(),
    )
    .filter(Boolean)
  if (lines.length === 0) return ''
  const last = lines[lines.length - 1]
  if (last.length <= 120) return last
  return `${last.slice(0, 119)}…`
}

export function cleanShellSummary(raw: string): { detail: string; badge?: string } {
  const collapsed = raw.replace(/\s+/g, ' ').trim()
  if (!collapsed) return { detail: '' }

  const match = /^(?:cd\s+(?:"([^"]+)"|'([^']+)'|(\S+))\s*(?:&&|;)\s*)([\s\S]+)$/.exec(collapsed)
  if (!match) return { detail: collapsed }

  const dir = (match[1] ?? match[2] ?? match[3] ?? '').trim()
  const cmd = (match[4] ?? '').trim()
  const parts = dir.split(/[\\/]/).filter(Boolean)
  const dirBase = parts[parts.length - 1] ?? ''
  const badge = dirBase && dirBase !== 'workspace' && dirBase !== '.' ? dirBase : undefined
  return { detail: cmd, badge }
}

function classifyKnownTool(rawTool: string): { kind: StepKind; label: string } | null {
  const norm = rawTool.replace(/^system_/, '').trim().toLowerCase()
  if (!norm) return null

  if (
    norm === 'bash' ||
    norm === 'shell' ||
    norm === 'sh' ||
    norm === 'terminal' ||
    norm === 'exec' ||
    norm === 'run_command'
  ) {
    return { kind: 'terminal', label: '终端' }
  }
  if (norm === 'write' || norm === 'write_file') {
    return { kind: 'write', label: '写入' }
  }
  if (norm === 'edit' || norm === 'edit_file' || norm === 'apply_patch') {
    return { kind: 'edit', label: '编辑' }
  }
  if (norm === 'read' || norm === 'read_file' || norm === 'read_temp') {
    return { kind: 'read', label: '读取' }
  }
  if (
    norm === 'grep' ||
    norm === 'rg' ||
    norm === 'glob' ||
    norm === 'search' ||
    norm === 'find' ||
    norm === 'list' ||
    norm === 'ls'
  ) {
    return { kind: 'search', label: '检索' }
  }
  if (norm === 'web_search') {
    return { kind: 'web', label: '联网' }
  }
  if (norm === 'web_fetch') {
    return { kind: 'web', label: '网页' }
  }
  if (norm.startsWith('browser_') || norm === 'browser') {
    return { kind: 'browser', label: '浏览器' }
  }
  if (norm.startsWith('schedule')) {
    return { kind: 'schedule', label: '定时' }
  }
  if (norm.startsWith('knowledge_') || norm.startsWith('memory_') || norm === 'knowledge' || norm === 'memory') {
    return { kind: 'memory', label: '记忆' }
  }
  if (
    norm === 'window_open' ||
    norm === 'inbox' ||
    norm === 'reach_user' ||
    norm === 'fork' ||
    norm === 'send' ||
    norm === 'notify'
  ) {
    return { kind: 'agent', label: '协作' }
  }
  return null
}

export function parseActivityCommand(
  rawCommand: string,
  opts: {
    thinking: boolean
    tone?: 'warning' | 'steer'
    failed: boolean
    body?: string
  },
): ParsedActivityStep {
  const collapsed = rawCommand.replace(/\s+/g, ' ').trim()
  if (opts.thinking) {
    return { kind: 'think', label: '思考', detail: collapsed || extractThinkingPreview(opts.body) }
  }
  if (opts.tone === 'steer') {
    return { kind: 'steer', label: '纠偏', detail: collapsed }
  }
  if (opts.tone === 'warning') {
    return { kind: 'warning', label: opts.failed ? '熔断' : '预警', detail: collapsed }
  }

  let rawTool = ''
  let rest = ''
  let matchedMiddleDot = false

  const dotMatch = /^([\w.:-]{1,40})\s*·\s*([\s\S]*)$/.exec(collapsed)
  if (dotMatch) {
    rawTool = dotMatch[1]
    rest = dotMatch[2].trim()
    matchedMiddleDot = true
  } else {
    const spaceMatch = /^([\w.:-]{1,40})(?:\s+([\s\S]*))?$/.exec(collapsed)
    if (spaceMatch) {
      rawTool = spaceMatch[1]
      rest = (spaceMatch[2] ?? '').trim()
    }
  }

  const known = rawTool ? classifyKnownTool(rawTool) : null
  if (known) {
    const rawDetail = rest || extractFallbackCommandFromBody(opts.body)
    if (known.kind === 'terminal') {
      const cleaned = cleanShellSummary(rawDetail)
      return {
        kind: 'terminal',
        label: '终端',
        detail: cleaned.detail,
        badge: cleaned.badge,
      }
    }
    return {
      kind: known.kind,
      label: known.label,
      detail: rawDetail,
    }
  }

  if (matchedMiddleDot && rawTool) {
    return {
      kind: 'tool',
      label: rawTool,
      detail: rest || extractFallbackCommandFromBody(opts.body),
    }
  }

  const cleaned = cleanShellSummary(collapsed || extractFallbackCommandFromBody(opts.body))
  return {
    kind: 'terminal',
    label: '终端',
    detail: cleaned.detail,
    badge: cleaned.badge,
  }
}
