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

const JSON_STRING_KEYS = [
  'CommandLine',
  'command',
  'cmd',
  'toolSummary',
  'Description',
  'Path',
  'path',
  'file_path',
  'TargetFile',
  'AbsolutePath',
  'Query',
  'query',
  'Pattern',
  'pattern',
  'Url',
  'url',
  'action',
] as const

const JSON_NUMBER_KEYS = ['StartLine', 'EndLine'] as const

function extractBalancedJsonPrefix(text: string): string | null {
  const start = text.indexOf('{')
  if (start < 0) return null
  let depth = 0
  let inString = false
  let escaped = false
  for (let i = start; i < text.length; i += 1) {
    const ch = text[i]
    if (inString) {
      if (escaped) escaped = false
      else if (ch === '\\') escaped = true
      else if (ch === '"') inString = false
      continue
    }
    if (ch === '"') inString = true
    else if (ch === '{') depth += 1
    else if (ch === '}') {
      depth -= 1
      if (depth === 0) return text.slice(start, i + 1)
    }
  }
  return null
}

function parseToolJsonSnippet(raw: string): Record<string, unknown> | null {
  const idx = raw.indexOf('{')
  if (idx < 0) return null
  const slice = raw.slice(idx)
  const balanced = extractBalancedJsonPrefix(slice)
  if (balanced) {
    try {
      const parsed = JSON.parse(balanced)
      if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
        return parsed as Record<string, unknown>
      }
    } catch {
      // Fall through to partial field extraction when streaming or truncated.
    }
  }

  const out: Record<string, unknown> = {}
  let foundAny = false
  for (const key of JSON_STRING_KEYS) {
    const match = new RegExp(`"${key}"\\s*:\\s*"`).exec(slice)
    if (match) {
      const value = unescapeSimpleString(slice, match.index + match[0].length)
      if (value) {
        out[key] = value
        foundAny = true
      }
    }
  }
  for (const key of JSON_NUMBER_KEYS) {
    const match = new RegExp(`"${key}"\\s*:\\s*(\\d+)`).exec(slice)
    if (match) {
      const num = Number.parseInt(match[1], 10)
      if (Number.isFinite(num)) {
        out[key] = num
        foundAny = true
      }
    }
  }
  return foundAny ? out : null
}

function extractBodyToolHeader(body?: string): { toolName?: string; args?: Record<string, unknown> } {
  if (!body) return {}
  const trimmed = body.trim()
  if (!trimmed) return {}

  const nl = trimmed.indexOf('\n')
  if (nl > 0) {
    const firstLine = trimmed.slice(0, nl).trim()
    if (/^[\w.:-]{1,80}$/.test(firstLine)) {
      const rest = trimmed.slice(nl + 1).trimStart()
      if (rest.startsWith('{')) {
        return {
          toolName: firstLine,
          args: parseToolJsonSnippet(rest) ?? undefined,
        }
      }
    }
  }

  if (trimmed.startsWith('{')) {
    return { args: parseToolJsonSnippet(trimmed) ?? undefined }
  }
  return {}
}

function firstStringField(row: Record<string, unknown>, keys: readonly string[]): string {
  for (const key of keys) {
    const val = row[key]
    if (typeof val === 'string') {
      const collapsed = val.replace(/\s+/g, ' ').trim()
      if (collapsed) return collapsed
    }
  }
  return ''
}

function positiveIntField(row: Record<string, unknown>, keys: readonly string[]): number | undefined {
  for (const key of keys) {
    const val = row[key]
    if (typeof val === 'number' && Number.isInteger(val) && val > 0) {
      return val
    }
  }
  return undefined
}

export function shortenDisplayPath(rawPath: string, startLine?: number, endLine?: number): string {
  const trimmed = rawPath.trim()
  if (!trimmed) return ''
  const withHome = trimmed.replace(/^\/(?:home|Users)\/[^/]+(?=\/|$)/, '~')
  const parts = withHome.split(/[\\/]/).filter(Boolean)
  let shortPath = withHome
  if (parts.length > 3) {
    const tail = parts.slice(-2).join('/')
    shortPath = parts[0] === '~' ? `~/…/${tail}` : `…/${tail}`
  }

  const hasStart = typeof startLine === 'number' && Number.isInteger(startLine) && startLine > 0
  const hasEnd = typeof endLine === 'number' && Number.isInteger(endLine) && endLine > 0
  if (hasStart && hasEnd) return `${shortPath}:${startLine}-${endLine}`
  if (hasStart) return `${shortPath}:${startLine}`
  if (hasEnd) return `${shortPath}:1-${endLine}`
  return shortPath
}

function summarizeParsedToolArgs(
  args: Record<string, unknown>,
  preferredTool?: { kind: StepKind; label: string } | null,
  rawToolName?: string,
): ParsedActivityStep {
  const command = firstStringField(args, ['CommandLine', 'command', 'cmd'])
  const toolSummary = firstStringField(args, ['toolSummary', 'Description'])
  if (command) {
    const cleaned = cleanShellSummary(command)
    return {
      kind: preferredTool?.kind ?? 'terminal',
      label: preferredTool?.label ?? '终端',
      detail: cleaned.detail || toolSummary,
      badge: cleaned.badge,
    }
  }

  const filePath = firstStringField(args, ['Path', 'path', 'file_path', 'TargetFile', 'AbsolutePath'])
  if (filePath) {
    const startLine = positiveIntField(args, ['StartLine', 'start_line'])
    const endLine = positiveIntField(args, ['EndLine', 'end_line'])
    const hasEditFields =
      'Target' in args ||
      'Replacement' in args ||
      'Edits' in args ||
      'old_string' in args ||
      'new_string' in args
    const hasWriteFields = 'Content' in args || 'content' in args || 'CodeContent' in args
    const inferred = preferredTool
      ?? (hasEditFields
        ? ({ kind: 'edit', label: '编辑' } as const)
        : hasWriteFields
          ? ({ kind: 'write', label: '写入' } as const)
          : ({ kind: 'read', label: '读取' } as const))
    return {
      kind: inferred.kind,
      label: inferred.label,
      detail: shortenDisplayPath(filePath, startLine, endLine),
    }
  }

  const query = firstStringField(args, ['Query', 'query', 'Pattern', 'pattern'])
  if (query) {
    return {
      kind: preferredTool?.kind ?? 'search',
      label: preferredTool?.label ?? '检索',
      detail: query,
    }
  }

  const url = firstStringField(args, ['Url', 'url'])
  if (url) {
    return {
      kind: preferredTool?.kind ?? 'web',
      label: preferredTool?.label ?? '网页',
      detail: url,
    }
  }

  const action = firstStringField(args, ['action'])
  const fallbackLabel =
    preferredTool?.label ??
    (rawToolName && rawToolName.length <= 24 && !rawToolName.startsWith('{') ? rawToolName : '工具')
  return {
    kind: preferredTool?.kind ?? 'tool',
    label: fallbackLabel,
    detail: toolSummary || action || firstStringField(args, ['Name', 'name', 'id']),
  }
}

function extractFallbackCommandFromBody(body?: string): string {
  const { args } = extractBodyToolHeader(body)
  if (!args) return ''
  return firstStringField(args, [
    'CommandLine',
    'command',
    'cmd',
    'toolSummary',
    'Description',
    'Path',
    'path',
    'file_path',
    'TargetFile',
    'AbsolutePath',
    'Query',
    'query',
    'Url',
    'url',
    'Pattern',
    'pattern',
    'action',
  ])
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
  if (norm === 'write' || norm === 'write_file' || norm === 'write_to_file') {
    return { kind: 'write', label: '写入' }
  }
  if (
    norm === 'edit' ||
    norm === 'edit_file' ||
    norm === 'apply_patch' ||
    norm === 'replace_file_content' ||
    norm === 'multi_replace_file_content'
  ) {
    return { kind: 'edit', label: '编辑' }
  }
  if (
    norm === 'read' ||
    norm === 'read_file' ||
    norm === 'read_temp' ||
    norm === 'view_file' ||
    norm === 'view_file_outline' ||
    norm === 'view_code_item'
  ) {
    return { kind: 'read', label: '读取' }
  }
  if (
    norm === 'grep' ||
    norm === 'grep_search' ||
    norm === 'rg' ||
    norm === 'glob' ||
    norm === 'search' ||
    norm === 'find' ||
    norm === 'find_by_name' ||
    norm === 'list' ||
    norm === 'list_dir' ||
    norm === 'ls'
  ) {
    return { kind: 'search', label: '检索' }
  }
  if (norm === 'web_search' || norm === 'search_web') {
    return { kind: 'web', label: '联网' }
  }
  if (norm === 'web_fetch' || norm === 'read_url_content') {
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
    norm === 'notify' ||
    norm === 'send_message' ||
    norm === 'invoke_subagent' ||
    norm === 'manage_subagents'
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

  const bodyHeader = extractBodyToolHeader(opts.body)
  if (collapsed.startsWith('{') || rest.startsWith('{') || (!rest && bodyHeader.args)) {
    const inlineArgs = collapsed.startsWith('{')
      ? parseToolJsonSnippet(collapsed)
      : rest.startsWith('{')
        ? parseToolJsonSnippet(rest)
        : null
    const mergedArgs =
      inlineArgs || bodyHeader.args ? { ...(bodyHeader.args ?? {}), ...(inlineArgs ?? {}) } : null
    if (mergedArgs) {
      const preferred =
        (rawTool ? classifyKnownTool(rawTool) : null) ??
        (bodyHeader.toolName ? classifyKnownTool(bodyHeader.toolName) : null)
      return summarizeParsedToolArgs(mergedArgs, preferred, rawTool || bodyHeader.toolName)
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

export interface ProcessFeedStepLike {
  id: string
}

export interface ProcessFeedRunLike<TStep extends ProcessFeedStepLike = ProcessFeedStepLike> {
  id: string
  at: string
  cue: string
  steps: readonly TStep[]
  live: boolean
  line: number
}

export interface LatestProcessSpotlight<
  TStep extends ProcessFeedStepLike = ProcessFeedStepLike,
  TRun extends ProcessFeedRunLike<TStep> = ProcessFeedRunLike<TStep>,
> {
  run: TRun
  step: TStep
  stepNumber: number
  totalSteps: number
  live: boolean
}

export interface ProcessFeedHistoryItem<
  TStep extends ProcessFeedStepLike = ProcessFeedStepLike,
  TRun extends ProcessFeedRunLike<TStep> = ProcessFeedRunLike<TStep>,
> {
  run: TRun
  isCurrentTurnHistory: boolean
}

export interface ProcessFeedLayout<
  TStep extends ProcessFeedStepLike = ProcessFeedStepLike,
  TRun extends ProcessFeedRunLike<TStep> = ProcessFeedRunLike<TStep>,
> {
  latest: LatestProcessSpotlight<TStep, TRun> | null
  historyRuns: ProcessFeedHistoryItem<TStep, TRun>[]
  hiddenHistoryRuns: number
}

/**
 * Splits chronological execution runs into a fixed top spotlight (the newest step of
 * the latest turn) and a newest-first scrollable history feed below it.
 */
export function buildProcessFeedLayout<
  TStep extends ProcessFeedStepLike,
  TRun extends ProcessFeedRunLike<TStep>,
>(runs: readonly TRun[], runWindow: number): ProcessFeedLayout<TStep, TRun> {
  if (runs.length === 0) {
    return { latest: null, historyRuns: [], hiddenHistoryRuns: 0 }
  }

  const newestRun = runs[runs.length - 1]
  const latestStep =
    newestRun.steps.length > 0 ? newestRun.steps[newestRun.steps.length - 1] : undefined
  const latest: LatestProcessSpotlight<TStep, TRun> | null = latestStep
    ? {
        run: newestRun,
        step: latestStep,
        stepNumber: newestRun.steps.length,
        totalSteps: newestRun.steps.length,
        live: newestRun.live,
      }
    : null

  const allHistory: ProcessFeedHistoryItem<TStep, TRun>[] = []

  if (newestRun.steps.length > 1) {
    allHistory.push({
      run: {
        ...newestRun,
        id: `${newestRun.id}:history`,
        live: false,
        steps: newestRun.steps.slice(0, -1).reverse(),
      },
      isCurrentTurnHistory: true,
    })
  }

  for (let i = runs.length - 2; i >= 0; i -= 1) {
    const prior = runs[i]
    allHistory.push({
      run: {
        ...prior,
        steps: [...prior.steps].reverse(),
      },
      isCurrentTurnHistory: false,
    })
  }

  const visibleLimit = Math.max(1, runWindow)
  const historyRuns =
    allHistory.length > visibleLimit ? allHistory.slice(0, visibleLimit) : allHistory
  const hiddenHistoryRuns = Math.max(0, allHistory.length - historyRuns.length)

  return { latest, historyRuns, hiddenHistoryRuns }
}
