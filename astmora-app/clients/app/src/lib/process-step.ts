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

export type StepRiskKind =
  | 'delete'
  | 'git_history'
  | 'git_push'
  | 'db_mutate'
  | 'priv_esc'
  | 'secret_read'
  | 'remote_exec'
  | 'pkg_install'
  | 'process_kill'

export type StepRiskSeverity = 'warn' | 'danger'

export type StepRiskFlag = {
  kind: StepRiskKind
  label: string
  severity: StepRiskSeverity
}

export type ParsedActivityStep = {
  kind: StepKind
  label: string
  detail: string
  badge?: string
  risks?: StepRiskFlag[]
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

  if (Array.isArray(args.steps) && args.steps.length > 0) {
    const steps = args.steps as Array<{ title?: unknown; status?: unknown }>
    const active =
      steps.find((s) => s && s.status === 'in_progress' && typeof s.title === 'string') ??
      steps.find((s) => s && typeof s.title === 'string')
    const activeTitle = typeof active?.title === 'string' ? active.title.trim() : ''
    const doneCount = steps.filter((s) => s && s.status === 'done').length
    return {
      kind: preferredTool?.kind ?? 'tool',
      label: preferredTool?.label ?? '步骤',
      detail: activeTitle ? `${activeTitle} (${doneCount}/${steps.length})` : `更新步骤 (${doneCount}/${steps.length})`,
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
  if (norm === 'update_steps' || norm === 'todo_write' || norm === 'update_plan') {
    return { kind: 'tool', label: '步骤' }
  }
  if (norm === 'window_attention') {
    return { kind: 'tool', label: '目标' }
  }
  if (norm.startsWith('mcp_')) {
    return { kind: 'tool', label: 'MCP' }
  }
  if (norm === 'manage_task') {
    return { kind: 'tool', label: '任务' }
  }
  if (norm === 'ask_question') {
    return { kind: 'tool', label: '提问' }
  }
  return null
}

const SECRET_PATH_RE =
  /(?:^|[\s"'=/\\])(?:\.env(?:\.(?!example\b|sample\b|template\b|schema\b)[a-zA-Z0-9_-]+)?(?=$|[\s"'`:,)])|(?:~\/\.ssh\/id_|id_rsa\b|id_ed25519\b|credentials\.json\b|\.aws\/credentials\b|\.npmrc\b|server\.env\b))/i

const SEARCH_COMMAND_PREFIX_RE = /^(?:rg|grep|git\s+grep|ack|fd)\b/i

function stripLeadingCdPrefix(command: string): string {
  const collapsed = command.replace(/\s+/g, ' ').trim()
  const match = /^(?:cd\s+(?:"([^"]+)"|'([^']+)'|(\S+))\s*(?:&&|;)\s*)([\s\S]+)$/.exec(collapsed)
  return match ? (match[4] ?? '').trim() : collapsed
}

/**
 * Deterministic, non-blocking classifier for high-risk or notable shell/file actions.
 * Skips pure search commands (`rg`, `grep`, `git grep`, `ack`, `fd`) and non-mutation steps.
 */
export function classifyCommandRisks(
  command: string,
  opts?: { kind?: StepKind; body?: string },
): StepRiskFlag[] {
  const kind = opts?.kind
  if (kind === 'think' || kind === 'steer' || kind === 'warning') {
    return []
  }

  const trimmed = command.trim()
  if (!trimmed) {
    return []
  }

  if (kind === 'search') {
    return []
  }

  if (kind === 'read') {
    return SECRET_PATH_RE.test(trimmed)
      ? [{ kind: 'secret_read', label: '读密钥', severity: 'warn' }]
      : []
  }

  const effectiveCmd = stripLeadingCdPrefix(trimmed)
  if (SEARCH_COMMAND_PREFIX_RE.test(effectiveCmd)) {
    return []
  }

  const flags: StepRiskFlag[] = []
  const pushFlag = (flag: StepRiskFlag) => {
    if (!flags.some((item) => item.kind === flag.kind)) {
      flags.push(flag)
    }
  }

  // 1. delete
  if (
    /\brm\s+(?:-[a-zA-Z]*[rR][a-zA-Z]*|--recursive\b)|\bunlink\b|\bshred\b|\bfind\b[^\n]*\s-delete\b|\bgit\s+clean\b[^\n]*\s-[a-zA-Z]*f|\brmdir\b/.test(
      trimmed,
    )
  ) {
    pushFlag({ kind: 'delete', label: '删文件', severity: 'danger' })
  }

  // 2. git_history
  if (
    /\bgit\s+(?:reset\s+--hard\b|rebase\b|filter-(?:branch|repo)\b|checkout\s+--\s|restore\s+(?:\.|--worktree\b)|commit\b[^\n]*--amend\b)/.test(
      trimmed,
    ) ||
    /\bgit\s+push\b[^\n]*\s(?:--force(?:-with-lease)?\b|-f\b)/.test(trimmed)
  ) {
    pushFlag({ kind: 'git_history', label: '改Git历史', severity: 'danger' })
  }

  // 3. db_mutate
  if (
    /\bDROP\s+(?:TABLE|DATABASE|SCHEMA)\b|\bTRUNCATE\s+TABLE\b|\bDELETE\s+FROM\b|\bALTER\s+TABLE\b|\bprisma\s+migrate\s+reset\b|\bredis-cli\b[^\n]*\bFLUSH(?:ALL|DB)\b/i.test(
      trimmed,
    )
  ) {
    pushFlag({ kind: 'db_mutate', label: '改数据库', severity: 'danger' })
  }

  // 4. priv_esc
  if (
    /\b(?:sudo|doas)\s+|\bsu\s+-|\bchmod\s+(?:-[a-zA-Z]+\s+)*(?:777|\+s|u\+s|47\d\d)\b|\bchown\s+-R\b/.test(
      trimmed,
    )
  ) {
    pushFlag({ kind: 'priv_esc', label: '提权', severity: 'danger' })
  }

  // 5. remote_exec
  if (
    /\b(?:curl|wget)\b[^\n|]*\|\s*(?:sudo\s+)?(?:sh|bash|zsh)\b|\b(?:irm|iwr)\b[^\n|]*\|\s*(?:iex|Invoke-Expression)\b/i.test(
      trimmed,
    )
  ) {
    pushFlag({ kind: 'remote_exec', label: '远端脚本', severity: 'danger' })
  }

  // 6. git_push (only when non-force push is present; force push already maps to git_history)
  const hasNonForcePush = trimmed
    .split(/&&|\|\||;|\n/)
    .some(
      (part) =>
        /\bgit\s+push\b/.test(part) &&
        !/\bgit\s+push\b[^\n]*\s(?:--force(?:-with-lease)?\b|-f\b)/.test(part),
    )
  if (hasNonForcePush) {
    pushFlag({ kind: 'git_push', label: '推送代码', severity: 'warn' })
  }

  // 7. secret_read
  if (
    SECRET_PATH_RE.test(trimmed) ||
    /\bprintenv\b|\benv\s*\|\s*(?:grep|rg)\b[^\n]*(?:key|token|secret|pass)/i.test(trimmed)
  ) {
    pushFlag({ kind: 'secret_read', label: '读密钥', severity: 'warn' })
  }

  // 8. process_kill
  if (
    /\bkill\s+(?:-9|-KILL|-s\s+9)\b|\bkillall\b|\bpkill\b|\bsystemctl\s+(?:stop|restart|disable)\b/.test(
      trimmed,
    )
  ) {
    pushFlag({ kind: 'process_kill', label: '杀进程', severity: 'warn' })
  }

  // 9. pkg_install
  if (
    /\b(?:npm|pnpm|yarn)\s+(?:install|add)\s+(?:-g\b|--global\b|[a-zA-Z0-9_@][^\s;&|]*)|\bpip3?\s+install\b|\b(?:apt|apt-get|yum|dnf|brew)\s+install\b|\bcargo\s+install\b/.test(
      trimmed,
    )
  ) {
    pushFlag({ kind: 'pkg_install', label: '装依赖', severity: 'warn' })
  }

  return flags
}

function parseActivityCommandCore(
  rawCommand: string,
  opts: {
    thinking: boolean
    tone?: 'warning' | 'steer'
    failed: boolean
    body?: string
  },
): { step: ParsedActivityStep; rawTarget: string } {
  const collapsed = rawCommand.replace(/\s+/g, ' ').trim()
  if (opts.thinking) {
    return {
      step: { kind: 'think', label: '思考', detail: collapsed || extractThinkingPreview(opts.body) },
      rawTarget: '',
    }
  }
  if (opts.tone === 'steer') {
    return {
      step: { kind: 'steer', label: '纠偏', detail: collapsed },
      rawTarget: '',
    }
  }
  if (opts.tone === 'warning') {
    return {
      step: { kind: 'warning', label: opts.failed ? '熔断' : '预警', detail: collapsed },
      rawTarget: '',
    }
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
      const step = summarizeParsedToolArgs(mergedArgs, preferred, rawTool || bodyHeader.toolName)
      const rawTarget =
        firstStringField(mergedArgs, [
          'CommandLine',
          'command',
          'cmd',
          'Path',
          'path',
          'file_path',
          'TargetFile',
          'AbsolutePath',
        ]) || step.detail
      return { step, rawTarget }
    }
  }

  const known = rawTool ? classifyKnownTool(rawTool) : null
  if (known) {
    const rawDetail = rest || extractFallbackCommandFromBody(opts.body)
    if (known.kind === 'terminal') {
      const cleaned = cleanShellSummary(rawDetail)
      return {
        step: {
          kind: 'terminal',
          label: '终端',
          detail: cleaned.detail,
          badge: cleaned.badge,
        },
        rawTarget: rawDetail,
      }
    }
    return {
      step: {
        kind: known.kind,
        label: known.label,
        detail: rawDetail,
      },
      rawTarget: rawDetail,
    }
  }

  if (matchedMiddleDot && rawTool) {
    const detail = rest || extractFallbackCommandFromBody(opts.body)
    return {
      step: {
        kind: 'tool',
        label: rawTool,
        detail,
      },
      rawTarget: detail,
    }
  }

  // Bare tool identifier (e.g. `update_steps`, `mcp_foo`, `window_attention`) should render as a
  // tool step instead of falling through to a misleading `终端` label.
  if (rawTool && (!rest || rawTool.includes('_')) && /^[a-zA-Z][\w.:-]{1,39}$/.test(rawTool)) {
    const detail = rest || extractFallbackCommandFromBody(opts.body)
    return {
      step: {
        kind: 'tool',
        label: rawTool,
        detail,
      },
      rawTarget: detail,
    }
  }

  const rawTerm = collapsed || extractFallbackCommandFromBody(opts.body)
  const cleaned = cleanShellSummary(rawTerm)
  return {
    step: {
      kind: 'terminal',
      label: '终端',
      detail: cleaned.detail,
      badge: cleaned.badge,
    },
    rawTarget: rawTerm,
  }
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
  const { step, rawTarget } = parseActivityCommandCore(rawCommand, opts)
  const target = rawTarget || step.detail
  const risks =
    step.kind === 'terminal' || step.kind === 'read' || step.kind === 'tool'
      ? classifyCommandRisks(target, { kind: step.kind })
      : []
  return risks.length > 0 ? { ...step, risks } : step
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

export type TurnStepLike = {
  title: string
  summary?: string
  body?: string
  liveOutput?: string
  failed?: boolean
  tone?: 'warning' | 'steer'
}

export type TurnStepSummary = {
  headline: string
  totalSteps: number
  toolCount: number
  failedCount: number
  riskCount: number
  dangerCount: number
}

function isStepThinkingTitle(title: string): boolean {
  const name = title.trim().toLowerCase()
  return (
    name === '正在思考' ||
    name === '思考已完成' ||
    name === '思考' ||
    name === 'thinking' ||
    name.startsWith('think')
  )
}

function translateChineseStepPrefix(text: string): string {
  const trimmed = text.trim()
  const rules: Array<[RegExp, string]> = [
    [/^(?:删除定时)\s*(.*)$/, 'schedule remove $1'],
    [/^(?:列出定时)\s*(.*)$/, 'schedule list $1'],
    [/^(?:已写入|写入)\s*(.*)$/, 'write $1'],
    [/^(?:已读取|读取)\s*(.*)$/, 'read $1'],
    [/^(?:已编辑|编辑|修改)\s*(.*)$/, 'edit $1'],
    [/^(?:已执行|执行|终端)\s*(.*)$/, '$1'],
    [/^(?:已搜索|搜索)\s*(.*)$/, 'search $1'],
    [/^(?:列出)\s*(.*)$/, 'list $1'],
    [/^(?:定时)\s*(.*)$/, 'schedule $1'],
    [/^(?:正在处理|处理了一步)\s*(.*)$/, '$1'],
  ]
  for (const [pattern, replacement] of rules) {
    if (pattern.test(trimmed)) {
      return trimmed.replace(pattern, replacement).replace(/\s+/g, ' ').trim()
    }
  }
  return trimmed
}

function stepCommandTextForSummary(step: TurnStepLike): string {
  const rawSummary = (step.summary ?? '').trim()
  const rawTitle = (step.title ?? '').trim()
  if (rawSummary.startsWith('{')) return rawSummary
  const translatedTitle = translateChineseStepPrefix(rawTitle)
  const translatedSummary = rawSummary ? translateChineseStepPrefix(rawSummary) : ''
  const titleHead = translatedTitle.split(/\s+/)[0] ?? ''
  if (titleHead && classifyKnownTool(titleHead)) {
    return [translatedTitle, translatedSummary].filter(Boolean).join(' ').trim()
  }
  if (translatedSummary) return translatedSummary
  return translatedTitle
}

export function summarizeTurnSteps(
  steps: readonly TurnStepLike[],
  opts?: { live?: boolean },
): TurnStepSummary {
  if (steps.length === 0) {
    return { headline: '', totalSteps: 0, toolCount: 0, failedCount: 0, riskCount: 0, dangerCount: 0 }
  }

  let thinkCount = 0
  let toolCount = 0
  let failedCount = 0
  let riskCount = 0
  let dangerCount = 0
  const readPaths = new Set<string>()
  let unnamedReadCount = 0
  let searchCount = 0
  const editPaths = new Set<string>()
  let unnamedEditCount = 0
  let terminalCount = 0
  let webCount = 0
  let agentCount = 0
  let otherCount = 0

  for (const step of steps) {
    if (step.failed) failedCount += 1
    if (isStepThinkingTitle(step.title)) {
      thinkCount += 1
      continue
    }
    toolCount += 1
    const parsed = parseActivityCommand(stepCommandTextForSummary(step), {
      thinking: false,
      tone: step.tone,
      failed: Boolean(step.failed),
      body: step.body,
    })
    if (parsed.risks && parsed.risks.length > 0) {
      riskCount += parsed.risks.length
      dangerCount += parsed.risks.filter((r) => r.severity === 'danger').length
    }
    switch (parsed.kind) {
      case 'think':
        thinkCount += 1
        toolCount -= 1
        break
      case 'read':
        if (parsed.detail) readPaths.add(parsed.detail)
        else unnamedReadCount += 1
        break
      case 'search':
        searchCount += 1
        break
      case 'edit':
      case 'write':
        if (parsed.detail) editPaths.add(parsed.detail)
        else unnamedEditCount += 1
        break
      case 'terminal':
        terminalCount += 1
        break
      case 'web':
      case 'browser':
        webCount += 1
        break
      case 'agent':
        agentCount += 1
        break
      default:
        otherCount += 1
        break
    }
  }

  const readCount = readPaths.size + unnamedReadCount
  const editCount = editPaths.size + unnamedEditCount

  const phrases: string[] = []
  if (readCount > 0) phrases.push(`已读取 ${readCount} 个文件`)
  if (searchCount > 0) phrases.push(`已搜索 ${searchCount} 次`)
  if (editCount > 0) phrases.push(`已编辑 ${editCount} 个文件`)
  if (terminalCount > 0) phrases.push(`运行了 ${terminalCount} 条命令`)
  if (webCount > 0) phrases.push(`查阅了 ${webCount} 个网页`)
  if (agentCount > 0) phrases.push(`协作 ${agentCount} 次`)
  if (otherCount > 0) phrases.push(`调用了 ${otherCount} 个工具`)

  let headline = ''
  if (phrases.length === 1) {
    headline = phrases[0]
  } else if (phrases.length === 2) {
    headline = `${phrases[0]} 和 ${phrases[1]}`
  } else if (phrases.length >= 3) {
    headline = phrases.join('、')
  } else if (thinkCount > 0) {
    headline = opts?.live ? '正在思考' : '思考完成'
  } else if (steps.length > 0) {
    headline = opts?.live ? '处理中' : '处理完成'
  }

  return {
    headline,
    totalSteps: steps.length,
    toolCount,
    failedCount,
    riskCount,
    dangerCount,
  }
}

export function formatTimelineStepVerb(
  kind: StepKind,
  opts?: { live?: boolean; failed?: boolean; fallbackLabel?: string },
): string {
  const live = Boolean(opts?.live)
  switch (kind) {
    case 'think':
      return live ? '正在推理' : '推理'
    case 'read':
      return live ? '正在读取' : '读取了'
    case 'search':
      return live ? '正在搜索' : '搜索了'
    case 'edit':
      return live ? '正在编辑' : '编辑了'
    case 'write':
      return live ? '正在写入' : '写入了'
    case 'terminal':
      return live ? '正在运行' : '运行了'
    case 'web':
    case 'browser':
      return live ? '正在查阅' : '查阅了'
    case 'schedule':
      return live ? '正在安排' : '安排了'
    case 'memory':
      return live ? '正在记忆' : '记住了'
    case 'agent':
      return live ? '正在协作' : '协作了'
    case 'steer':
      return '纠偏'
    case 'warning':
      return opts?.failed ? '熔断' : '预警'
    case 'tool':
    default:
      return live ? '正在执行' : opts?.fallbackLabel?.trim() ? `${opts.fallbackLabel.trim()}了` : '调用了'
  }
}

export type ProcessTimelineStepItem<T extends TurnStepLike = TurnStepLike> = {
  step: T
  stepIndex: number
  isLive: boolean
}

export type ProcessTimelineBlock<T extends TurnStepLike = TurnStepLike> =
  | {
      kind: 'thinking'
      step: T
      stepIndex: number
      isLive: boolean
    }
  | {
      kind: 'tools'
      items: Array<ProcessTimelineStepItem<T>>
      summary: TurnStepSummary
    }

/**
 * Partition chronological turn steps into a calm inline timeline:
 * - Leading reasoning step(s) before the first tool call render directly as readable prose
 *   under a `🧠 推理` header.
 * - Tool steps (plus any interleaved thinking steps between tool calls) group under one
 *   collapsible `🔧 已读取 X 个文件 和 已搜索 Y 次` timeline with a vertical left guide line.
 */
export function buildProcessTimelineBlocks<T extends TurnStepLike>(
  steps: readonly T[],
  opts?: { live?: boolean },
): Array<ProcessTimelineBlock<T>> {
  if (steps.length === 0) return []
  const live = Boolean(opts?.live)
  const lastIndex = steps.length - 1
  const firstToolIdx = steps.findIndex((step) => !isStepThinkingTitle(step.title))
  const blocks: Array<ProcessTimelineBlock<T>> = []

  const leadingEnd = firstToolIdx === -1 ? steps.length : firstToolIdx
  for (let i = 0; i < leadingEnd; i += 1) {
    const step = steps[i]
    const isLive = live && i === lastIndex && step.tone !== 'warning'
    const hasBody = Boolean(step.body && step.body.trim().length > 0)
    if (hasBody || isLive || leadingEnd === 1) {
      blocks.push({ kind: 'thinking', step, stepIndex: i, isLive })
    }
  }

  if (firstToolIdx !== -1) {
    const tailSlice = steps.slice(firstToolIdx)
    const items: Array<ProcessTimelineStepItem<T>> = tailSlice.map((step, offset) => {
      const stepIndex = firstToolIdx + offset
      return {
        step,
        stepIndex,
        isLive: live && stepIndex === lastIndex && step.tone !== 'warning',
      }
    })
    blocks.push({
      kind: 'tools',
      items,
      summary: summarizeTurnSteps(tailSlice, { live }),
    })
  }

  return blocks
}
