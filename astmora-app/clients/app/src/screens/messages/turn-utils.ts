import { deviceKindLabel } from '@/device'
import { classifySystemInjectedMessage } from '@/lib/chat-chrome'
import {
  loadJournal,
  type Agent,
  type JournalEntry,
  type JournalPage,
  type SecurityPermissionMode,
} from '../../api'
export {
  decodeHtmlClipboardImage,
  normalizePastedFile,
  pastedFiles,
} from '@/lib/clipboard-paste'
import {
  findStep,
  isThinkingTitle,
  normalizeProseForMatch,
  stepFromText,
  thoughtPreview,
  type ResumedRun,
  type Step,
} from '../../lib/resumed-run'

export const MESSAGE_PAGE = 24
export const PREVIEW_PAGE = 8
export const EMPTY_STEPS: Step[] = []
export const EMPTY_STRINGS: readonly string[] = []
export const EMPTY_LINES: readonly Line[] = []
export const LAUNCHER_AGENT_ID = '__launcher__'
export const RESTART_INTERRUPTED_PREVIEW_RE = /本轮执行因服务重启中断/

export function isRestartInterruptedPreview(text?: string | null): boolean {
  return Boolean(text && RESTART_INTERRUPTED_PREVIEW_RE.test(text))
}

export function normRosterSessionKey(agentId: string, sessionId?: string | null): string {
  const clean = (sessionId || '').trim()
  const norm = !clean || clean === 'main' || clean === `user:${agentId}` ? 'main' : clean
  return `${agentId}::${norm}`
}

export type QueuedSend = { id: string; text: string }

/** Ids already handed to a send, so a strict remount does not post them twice. */
export const launchedQueue = new Set<string>()
let queueSerial = 0

/** Local queue key. `crypto.randomUUID` is missing on plain http pages. */
export function queueId() {
  queueSerial += 1
  const salt = Math.random().toString(36).slice(2, 10)
  return `q-${Date.now().toString(36)}-${queueSerial.toString(36)}-${salt}`
}

export type ProcessRun = {
  id: string
  at: string
  cue: string
  steps: Step[]
  live: boolean
  line: number
}

/**
 * The turn of one window. Every window keeps its own turn, so the process
 * panel of one window never shows the turn of another one.
 */
export type WindowTurn = {
  /** The steps of the turn that is running now. */
  steps: Step[]
  /** True while the window is waiting for its answer. */
  sending: boolean
  /** The line the reader wrote, shown until the answer lands. */
  pending: string
  /** Pre-tool prose segments streamed earlier in this turn. */
  closedAnswers: string[]
  /** Reply text that has streamed in the latest round before the closing assistant entry lands. */
  liveAnswer: string
  /** The journal entry the turn started at. */
  anchor: string
  /** The journal entry of the user line that opened the turn. */
  userEntryId: string
  /** The journal entry of the answer that closed the turn. */
  assistantEntryId: string
}

/** Drop the turn of one window. The other windows keep theirs. */
export function clearWindowTurn(current: Record<string, WindowTurn>, session: string) {
  if (!current[session]) return current
  const next = { ...current }
  delete next[session]
  return next
}

/**
 * Whether this turn's closing answer is already present in the journal.
 */
export function hasTurnAnswerLanded(lines: Line[], turn: WindowTurn | null, windowRunning: boolean) {
  if (!turn) return false
  if (
    turn.assistantEntryId.length > 0 &&
    lines.some((line) => line.id === turn.assistantEntryId)
  ) {
    return true
  }
  // A window that is still running may already have shown one reply and then
  // kept going. Only a stopped window can be closed from the trailing reply.
  if (windowRunning) return false
  const named = indexOfLine(lines, turn.userEntryId)
  const anchor = named >= 0 ? named : pendingAnchor(lines, turn)
  if (anchor >= 0 && hasClosingReply(lines, anchor)) {
    return true
  }
  const needle = normalizeProseForMatch(turn.liveAnswer)
  if (needle.length > 0) {
    const floor = turn.anchor ? indexOfLine(lines, turn.anchor) : -1
    const slice = !turn.anchor || floor >= 0 ? lines.slice(floor + 1) : lines.slice(-4)
    if (
      slice.some(
        (line) =>
          line.side === 'theirs' &&
          !line.hasToolCalls &&
          normalizeProseForMatch(line.text) === needle,
      )
    ) {
      return true
    }
  }
  return false
}

/**
 * The answer is already in the journal, so this turn is over even when the
 * chat stream has not cleared its local sending flag yet.
 */
export function turnAnswerLanded(lines: Line[], turn: WindowTurn | null, windowRunning: boolean) {
  return Boolean(turn?.sending && hasTurnAnswerLanded(lines, turn, windowRunning))
}

/** The user line of this turn, after the line that was already on screen. */
export function pendingAnchor(lines: Line[], turn: WindowTurn) {
  const text = turn.pending.trim()
  if (!text) return -1
  const floor = indexOfLine(lines, turn.anchor)
  for (let index = lines.length - 1; index > floor; index -= 1) {
    const line = lines[index]
    if (line.side !== 'mine') continue
    if (line.text.trim() === text) return index
    return -1
  }
  return -1
}

/**
 * Every turn of the current window keeps its own run, so the execution panel
 * can show the whole process without the reader picking a chat record first.
 * The live run is the turn that is still running. The server names the two
 * entries of that turn, so the live copy is dropped the moment the journal
 * carries the same turn and the journal one stays.
 */
export function collectRuns(
  lines: Line[],
  live: Step[],
  sending: boolean,
  pending: string,
  turn: { userEntryId: string; assistantEntryId: string },
  resumed: ResumedRun | null,
  windowRunning: boolean,
  thinkings: Record<string, Step[]>,
  sessionKey: string,
): ProcessRun[] {
  const runs: ProcessRun[] = []
  for (let index = 0; index < lines.length; index += 1) {
    const line = lines[index]
    // The journal keeps the receipts of the steps. The thinking of that turn
    // lives on the socket (or persisted history), so avoid duplicating it.
    const hasPersistedThinking = line.steps.some((step) => isThinkingTitle(step.title))
    const cached = hasPersistedThinking
      ? []
      : (thinkings[`${sessionKey}:${line.id}`] ?? [])
    if (line.steps.length === 0 && cached.length === 0) continue
    const previous = lines[index - 1]
    runs.push({
      id: line.id,
      at: line.at,
      cue: previous?.side === 'mine' ? plainText(previous.text).slice(0, 72) : '',
      steps: mergedSteps(line.steps, cached),
      live: false,
      line: index,
    })
  }
  const current = liveTurn(
    lines,
    runs,
    live,
    sending,
    pending,
    turn,
    resumed,
    // The reloaded page has not polled the agent list yet, so the socket run
    // itself proves the turn is still running.
    windowRunning || Boolean(resumed && !resumed.done),
  )
  if (!current) return runs

  // The turn is finished once its assistant entry sits in the journal. Until
  // then the journal only holds the tool rows of the running turn, and the
  // live copy is the one that shows the whole turn.
  const currentTurn =
    current.anchor >= 0 ? runs.filter((run) => run.line > current.anchor) : []
  const kept = runs.filter((run) => !currentTurn.includes(run))
  kept.push({
    // The turn id keeps the live copy apart from the journal copy, so a new
    // turn reads as a new last run for the panel.
    id: `live:${current.userEntryId || current.cue}`,
    at: '',
    cue: current.cue,
    steps: current.steps,
    live: true,
    line: lines.length,
  })
  return kept
}

export type LiveTurn = {
  anchor: number
  userEntryId: string
  cue: string
  steps: Step[]
}

/**
 * The turn that is still running. A reader who reloads the page keeps that
 * turn in the panel: the journal names the turn, the shared socket carries
 * the rest of its process.
 */
export function liveTurn(
  lines: Line[],
  runs: ProcessRun[],
  live: Step[],
  sending: boolean,
  pending: string,
  turn: { userEntryId: string; assistantEntryId: string },
  resumed: ResumedRun | null,
  windowRunning: boolean,
): LiveTurn | null {
  const journalSteps = (anchor: number) =>
    anchor < 0 ? [] : runs.filter((run) => run.line > anchor).flatMap((run) => run.steps)

  if (sending && live.length > 0) {
    const named = indexOfLine(lines, turn.userEntryId)
    const finished =
      (turn.assistantEntryId.length > 0 &&
        runs.some((run) => run.id === turn.assistantEntryId)) ||
      (!windowRunning && named >= 0 && hasClosingReply(lines, named))
    if (finished) return null
    return {
      anchor: indexOfLine(lines, turn.userEntryId),
      userEntryId: turn.userEntryId,
      cue: plainText(pending).slice(0, 72),
      steps: live,
    }
  }

  if (resumed) {
    const named = resumed.userEntryId ? indexOfLine(lines, resumed.userEntryId) : -1
    const open = lastTurnAnchor(lines, windowRunning)
    if (resumed.done) {
      // The turn is over. The journal carries it, so the panel shows the
      // journal copy of that turn instead of a second one.
      if (!resumed.assistantEntryId) return null
      if (lines.some((line) => line.id === resumed.assistantEntryId)) return null
      const anchor = named >= 0 ? named : open
      if (anchor < 0) return null
      if (!windowRunning && hasClosingReply(lines, anchor)) return null
      const later = lines.slice(anchor + 1).some((line) => isTurnOpener(line))
      if (later) return null
      const steps = mergedSteps(journalSteps(anchor), resumed.steps)
      if (steps.length === 0) return null
      return {
        anchor,
        userEntryId: resumed.userEntryId || lines[anchor].id,
        cue: plainText(lines[anchor].text).slice(0, 72),
        steps,
      }
    }
    const anchor = named >= 0 ? named : open
    // While the window is still running, progress text beside tool calls writes
    // intermediate `theirs` entries into the journal. Only treat a trailing reply
    // as closing the turn once the window has actually stopped running.
    if (!windowRunning && anchor >= 0 && hasClosingReply(lines, anchor)) return null
    return {
      anchor,
      userEntryId: resumed.userEntryId || (anchor >= 0 ? lines[anchor].id : ''),
      cue: anchor >= 0 ? plainText(lines[anchor].text).slice(0, 72) : '',
      steps: mergedSteps(journalSteps(anchor), resumed.steps),
    }
  }

  if (windowRunning) {
    const anchor = lastTurnAnchor(lines, true)
    if (anchor < 0) return null
    return {
      anchor,
      userEntryId: lines[anchor].id,
      cue: plainText(lines[anchor].text).slice(0, 72),
      steps: journalSteps(anchor),
    }
  }
  return null
}

export function indexOfLine(lines: Line[], id: string) {
  if (!id) return -1
  return lines.findIndex((line) => line.id === id)
}

export function isTurnOpener(line: Line) {
  return line.side === 'mine' || (line.side === 'note' && Boolean(line.wakeLabel))
}

/**
 * The last user or internal-wake line opening the current turn.
 * When `allowProgressReply` is true (window is actively running), intermediate
 * assistant progress bubbles do not close the turn.
 */
export function lastTurnAnchor(lines: Line[], allowProgressReply: boolean) {
  let anchor = -1
  for (let index = 0; index < lines.length; index += 1) {
    if (isTurnOpener(lines[index])) anchor = index
  }
  if (anchor < 0) return -1
  if (!allowProgressReply && hasClosingReply(lines, anchor)) return -1
  return anchor
}

export function isActiveLiveStep(step: Step) {
  return step.title === '正在思考'
}

/**
 * Merge persisted journal steps with live socket steps while preserving true
 * chronological order. Never yank all completed Thinking rows into a wall at
 * the top: prepend only journal steps missing from `live` (e.g. older steps
 * trimmed from replay), keep `live` in chronological order, and drop empty
 * completed thinking placeholders.
 */
export function mergedSteps(journal: Step[], live: Step[]) {
  if (journal.length === 0) return live
  if (live.length === 0) return journal
  const cleanedLive = live.filter(
    (step) =>
      !(isThinkingTitle(step.title) && !isActiveLiveStep(step) && step.body.trim().length === 0),
  )
  if (cleanedLive.length === 0) return journal
  const hasNonThinking = cleanedLive.some((step) => !isThinkingTitle(step.title))
  if (!hasNonThinking) {
    const active = cleanedLive.filter(isActiveLiveStep)
    const done = cleanedLive.filter((step) => !isActiveLiveStep(step))
    return [...done, ...journal, ...active]
  }
  const missingJournal = journal.filter((step) => findStep(cleanedLive, step) < 0)
  return [...missingJournal, ...cleanedLive]
}

export function hasClosingReply(lines: Line[], anchor: number) {
  for (let index = anchor + 1; index < lines.length; index += 1) {
    if (lines[index].side === 'theirs' && !lines[index].hasToolCalls) return true
  }
  return false
}

export function hasExpandableStepBody(step: Step) {
  return step.body.trim().length > 0 || (step.liveOutput?.trim().length ?? 0) > 0
}


export function executionStamp(iso: string) {
  const date = new Date(iso)
  if (Number.isNaN(date.getTime())) return ''
  const time = date.toLocaleTimeString('zh-CN', { hour: '2-digit', minute: '2-digit', hour12: false })
  const now = new Date()
  if (sameDay(date, now)) return time
  const yesterday = new Date(now)
  yesterday.setDate(now.getDate() - 1)
  if (sameDay(date, yesterday)) return `昨天 ${time}`
  return `${date.getMonth() + 1}月${date.getDate()}日`
}

export function translateSegment(segment: string) {
  const trimmed = segment.trim()
  const rules: Array<[RegExp, string]> = [
    [/^(?:删除定时)\s*(.*)$/, 'schedule remove $1'],
    [/^(?:列出定时)\s*(.*)$/, 'schedule list $1'],
    [/^(?:已写入|写入)\s*(.*)$/, 'write $1'],
    [/^(?:已读取|读取)\s*(.*)$/, 'read $1'],
    [/^(?:已编辑|编辑|修改)\s*(.*)$/, 'edit $1'],
    [/^(?:已执行|执行|终端)\s*(.*)$/, '$1'],
    [/^(?:搜索)\s*(.*)$/, 'search $1'],
    [/^(?:列出)\s*(.*)$/, 'list $1'],
    [/^(?:定时)\s*(.*)$/, 'schedule $1'],
    [/^(?:开分支)\s*(.*)$/, 'fork $1'],
    [/^(?:移除)\s*(.*)$/, 'remove $1'],
    [/^(?:通知)\s*(.*)$/, 'notify $1'],
    [/^(?:增加)\s*(.*)$/, 'add $1'],
    [/^(?:设置)\s*(.*)$/, 'set $1'],
    [/^(?:送到)\s*(.*)$/, 'send $1'],
    [/^(?:正在处理|处理了一步)\s*(.*)$/, '$1'],
  ]
  for (const [pattern, replacement] of rules) {
    if (pattern.test(trimmed)) return trimmed.replace(pattern, replacement).replace(/\s+/g, ' ').trim()
  }
  return trimmed
}

export function shellLines(step: Step) {
  const raw = [step.title, step.summary].filter(Boolean).join(' ').replace(/\s+/g, ' ').trim()
  const parts = raw.split('→').map((part) => part.trim()).filter(Boolean)
  const lines = (parts.length > 0 ? parts : ['']).map((part) => {
    const command = translateSegment(part)
    if (command && /[A-Za-z0-9]/.test(command)) return command
    return step.failed ? 'failed' : ''
  })
  return lines.length > 0 ? lines : [step.failed ? 'failed' : '']
}


export function queueLabel(text: string) {
  const line = text.split('\n').find((item) => item.trim()) ?? text
  return line.trim()
}


export function isLegacyTriadSessionId(id: string): boolean {
  return (
    id === 'review' ||
    id === 'guardian' ||
    id === 'builder' ||
    id === 'coach' ||
    id.startsWith('evolve-')
  )
}

export function windowLabel(
  agentId: string,
  item: { id: string; title: string },
  mainFallback = '主会话',
) {
  return item.title || (item.id === 'main' || item.id === `user:${agentId}` ? mainFallback : '会话')
}


export type Line = {
  id: string
  side: 'mine' | 'theirs' | 'note'
  text: string
  at: string
  startedAt: string
  steps: Step[]
  source: string
  hasToolCalls?: boolean
  compaction?: boolean
  wakeLabel?: string
}

export function lastMineId(lines: Line[]) {
  for (let index = lines.length - 1; index >= 0; index -= 1) {
    if (lines[index].side === 'mine') return lines[index].id
  }
  return ''
}

export function pendingAlreadyShown(lines: Line[], pending: string, anchorId: string) {
  const text = pending.trim()
  if (!text) return false
  for (let index = lines.length - 1; index >= 0; index -= 1) {
    if (lines[index].side !== 'mine') continue
    if (lines[index].id === anchorId) return false
    return lines[index].text.trim() === text
  }
  return false
}

export function stageNote(entry: JournalEntry): string {
  const detail = entry.detail.trim()
  if (!detail.startsWith('进入') && detail !== '结束当前阶段') return ''
  const loaded = entry.text
    .split('\n')
    .map((line) => line.trim())
    .find((line) => line.startsWith('进入') || line === '结束当前阶段')
  return loaded || detail
}

export function compressionNote(text: string) {
  const raw = text.trim()
  if (!raw || /^已按 id 移除 \d+ 条记录。$/.test(raw)) return '已压缩较早的对话。'
  return raw
}

export function parseInternalWake(entry: JournalEntry): { humanText?: string; wakeLabel?: string } {
  const stop = entry.stop.trim()
  if (!stop) return { humanText: entry.text }
  if (stop === 'inbox') {
    const rawLines = entry.text.trim().split('\n')
    const header = /^收件箱\s+\d+\s+封。/.test(rawLines[0] ?? '')
    if (header && rawLines.length >= 2) {
      const rest = rawLines.slice(1)
      const itemStarts = rest.filter((line) => /^\d+\.\s+来自\s+/.test(line))
      const allHuman =
        itemStarts.length > 0 && itemStarts.every((line) => /^\d+\.\s+来自\s+user\s+/.test(line))
      if (allHuman) {
        const cleaned = rest
          .map((line) => line.replace(/^\d+\.\s+来自\s+user\s+/, ''))
          .join('\n')
          .trim()
        return { humanText: cleaned || entry.text }
      }
    }
    const childMatch = entry.text.match(/子窗口\s+`[^`]+`（([^，）]+)/)
    if (childMatch?.[1]) {
      return { wakeLabel: `子窗口回执 · ${childMatch[1]}` }
    }
    return { wakeLabel: '收到窗口消息' }
  }
  if (stop === 'handoff') return { wakeLabel: '收到任务派单' }
  if (stop === 'schedule') return { wakeLabel: '定时唤醒' }
  return { wakeLabel: '系统唤醒' }
}

export function threadLines(entries: JournalEntry[]): Line[] {
  const lines: Line[] = []
  let tools: JournalEntry[] = []
  let toolAt = ''
  let pendingStart = ''
  const takeSteps = () => {
    const steps = tools.map((item, index) =>
      stepFromText(item.id || `tool-${index}`, item.detail, item.text, item.ok),
    )
    tools = []
    return steps
  }
  const note = (
    id: string,
    text: string,
    at: string,
    steps: Step[],
    compaction = false,
    wakeLabel?: string,
  ) => {
    lines.push({ id, side: 'note', text, at, startedAt: '', steps, source: '', compaction, wakeLabel })
  }
  for (const entry of entries) {
    if (entry.kind === 'tool') {
      const stage = stageNote(entry)
      if (stage) {
        const steps = takeSteps()
        if (steps.length > 0) note(`tools-${entry.id}`, '', entry.at, steps)
        note(entry.id, stage, entry.at, [])
        continue
      }
      tools.push(entry)
      toolAt = entry.at
      continue
    }
    const steps = takeSteps()
    if (entry.kind === 'user') pendingStart = entry.at || pendingStart
    if (entry.kind === 'compression') {
      if (steps.length > 0) note(`tools-${entry.id}`, '', entry.at, steps)
      const text = compressionNote(entry.text)
      const previous = lines[lines.length - 1]
      if (previous?.side === 'note' && previous.text === text) continue
      note(entry.id, text, entry.at, [], true)
      continue
    }
    if (entry.kind === 'user' && steps.length > 0) {
      note(`tools-${entry.id}`, '', entry.at, steps)
    }
    if (!entry.text.trim()) {
      if (entry.kind === 'assistant' && steps.length > 0) {
        note(entry.id, '', entry.at, steps)
      }
      continue
    }
    if (entry.kind === 'assistant' && entry.stop === 'inbox') {
      if (steps.length > 0) note(entry.id, '', entry.at, steps)
      continue
    }
    if (entry.kind === 'user' && entry.stop) {
      const parsed = parseInternalWake(entry)
      if (parsed.wakeLabel) {
        note(entry.id, entry.text, entry.at, [], false, parsed.wakeLabel)
        continue
      }
      lines.push({
        id: entry.id,
        side: 'mine',
        text: parsed.humanText ?? entry.text,
        at: entry.at,
        startedAt: '',
        steps: [],
        source: entry.deviceName || deviceKindLabel(entry.deviceKind),
      })
      continue
    }
    const isProactive = entry.kind === 'assistant' && entry.origin === 'proactive'
    const startedAt = entry.kind === 'assistant' && !isProactive ? pendingStart : ''
    if (entry.kind === 'assistant' && !isProactive) pendingStart = ''
    const assistantThinking =
      entry.kind === 'assistant' && entry.detail.trim()
        ? [
            {
              id: `think-${entry.id}`,
              title: '思考已完成',
              summary: thoughtPreview(entry.detail),
              body: entry.detail,
              failed: false,
            },
          ]
        : []
    lines.push({
      id: entry.id,
      side: entry.kind === 'user' ? 'mine' : 'theirs',
      text: entry.text,
      at: entry.at,
      startedAt,
      steps: entry.kind === 'assistant' ? [...assistantThinking, ...steps] : [],
      source:
        entry.kind === 'user' ? entry.deviceName || deviceKindLabel(entry.deviceKind) : '',
      ...(entry.kind === 'assistant' && entry.hasToolCalls ? { hasToolCalls: true } : {}),
    })
  }
  const leftover = takeSteps()
  if (leftover.length > 0) note('tools-tail', '', toolAt, leftover)
  return lines
}

export function compactionBadgeLabel(text: string) {
  const countMatch = text.match(/(\d+)\s*条/)
  return countMatch ? `上下文已压缩（${countMatch[1]} 条记录）` : '上下文已压缩'
}


export function durationLabel(startedAt: string, endedAt: string) {
  const start = Date.parse(startedAt)
  const end = Date.parse(endedAt)
  if (!Number.isFinite(start) || !Number.isFinite(end) || end - start < 1000) return ''
  return `工作了 ${formatDuration(end - start)}`
}

export function formatDuration(durationMs: number) {
  if (!Number.isFinite(durationMs) || durationMs < 0) return '0s'
  const totalSeconds = durationMs / 1000
  if (totalSeconds < 60) return `${Math.floor(totalSeconds)}s`
  const totalMinutes = Math.floor(totalSeconds / 60)
  if (totalMinutes < 60) {
    const seconds = Math.floor(totalSeconds) % 60
    return seconds === 0 ? `${totalMinutes}m` : `${totalMinutes}m ${seconds}s`
  }
  const hours = Math.floor(totalMinutes / 60)
  const minutes = totalMinutes % 60
  return minutes === 0 ? `${hours}h` : `${hours}h ${minutes}m`
}

export function endedLabel(iso: string) {
  const date = new Date(iso)
  if (Number.isNaN(date.getTime())) return ''
  const time = clock(date)
  const now = new Date()
  if (sameDay(date, now)) return time
  const yesterday = new Date(now)
  yesterday.setDate(now.getDate() - 1)
  if (sameDay(date, yesterday)) return `昨天 ${time}`
  return `${date.getMonth() + 1}月${date.getDate()}日 ${time}`
}


export type PendingAttachment = { id: string; file: File; preview: string }

export function plainText(text: string) {
  return text
    .replace(/```[a-zA-Z]*\n?/g, '')
    .replace(/```/g, '')
    .replace(/`([^`]*)`/g, '$1')
    .replace(/\*\*([^*]+)\*\*/g, '$1')
    .replace(/\s+/g, ' ')
    .trim()
}

export type RosterPreview = { text: string; at: string }

export function mainSessionOf(item: Agent) {
  return (
    item.windows.find(
      (window) => !window.closedAt && (window.id === 'main' || window.id === `user:${item.id}`),
    )?.id ??
    item.windows.find((window) => !window.closedAt)?.id ??
    'main'
  )
}

export function latestPreviewSessionOf(item: Agent) {
  const candidates = item.windows.filter(
    (window) =>
      !window.closedAt &&
      (window.id === 'main' ||
        window.id === `user:${item.id}` ||
        window.id.startsWith('chat-')),
  )
  if (candidates.length === 0) return mainSessionOf(item)
  const sorted = [...candidates].sort((a, b) =>
    (b.updatedAt || '').localeCompare(a.updatedAt || ''),
  )
  return sorted[0]?.id ?? mainSessionOf(item)
}

export async function loadRosterPreviews(items: Agent[]) {
  const result: Record<string, RosterPreview> = {}
  await Promise.all(
    items.map(async (item) => {
      try {
        const primarySid = latestPreviewSessionOf(item)
        const mainSid = mainSessionOf(item)
        let page = await loadJournal(item.id, primarySid, { limit: PREVIEW_PAGE })
        let text = previewOf(page.entries)
        let at = previewAt(page.entries)
        if (!text && primarySid !== mainSid) {
          page = await loadJournal(item.id, mainSid, { limit: PREVIEW_PAGE })
          text = previewOf(page.entries)
          at = previewAt(page.entries)
        }
        if (text) result[item.id] = { text, at }
      } catch {
        // A failed preview leaves the previous line in place.
      }
    }),
  )
  return result
}

export function mergeJournalPage(previous: JournalPage | undefined, page: JournalPage): JournalPage {
  if (!previous || previous.entries.length === 0 || page.entries.length === 0) {
    return page.entries.length === 0 && previous ? previous : page
  }
  const anchor = page.entries[0]?.id
  const index = anchor ? previous.entries.findIndex((entry) => entry.id === anchor) : -1
  if (index > 0) {
    return {
      entries: [...previous.entries.slice(0, index), ...page.entries],
      hasMore: previous.hasMore,
    }
  }
  return page
}

export function prependJournalPage(current: JournalPage, older: JournalPage): JournalPage {
  const seen = new Set(current.entries.map((entry) => entry.id))
  const prefix = older.entries.filter((entry) => entry.id && !seen.has(entry.id))
  return { entries: [...prefix, ...current.entries], hasMore: older.hasMore }
}

export function previewOf(entries: JournalEntry[]) {
  for (let index = entries.length - 1; index >= 0; index -= 1) {
    const entry = entries[index]
    if (entry.kind !== 'user' && entry.kind !== 'assistant') continue
    if (entry.stop === 'inbox') continue
    const text = plainText(entry.text)
    if (!text) continue
    if (entry.kind === 'user') {
      const injected = classifySystemInjectedMessage(entry.text)
      if (injected) return `[${injected.badge}] ${injected.preview}`.slice(0, 80)
      return `你：${text.slice(0, 80)}`
    }
    return text.slice(0, 80)
  }
  return ''
}

export function previewAt(entries: JournalEntry[]) {
  for (let index = entries.length - 1; index >= 0; index -= 1) {
    const entry = entries[index]
    if (entry.kind !== 'user' && entry.kind !== 'assistant') continue
    if (entry.stop === 'inbox') continue
    if (!plainText(entry.text)) continue
    return entry.at
  }
  return ''
}

export function listTime(iso: string) {
  const date = new Date(iso)
  if (Number.isNaN(date.getTime())) return ''
  const now = new Date()
  if (sameDay(date, now)) return clock(date)
  const yesterday = new Date(now)
  yesterday.setDate(now.getDate() - 1)
  if (sameDay(date, yesterday)) return '昨天'
  if (date.getFullYear() === now.getFullYear()) return `${date.getMonth() + 1}/${date.getDate()}`
  return `${date.getFullYear()}/${date.getMonth() + 1}/${date.getDate()}`
}

export function stampBetween(previous: Line | undefined, line: Line) {
  if (!line.at) return ''
  const date = new Date(line.at)
  if (Number.isNaN(date.getTime())) return ''
  if (previous?.at) {
    const earlier = new Date(previous.at)
    if (!Number.isNaN(earlier.getTime())) {
      const gap = date.getTime() - earlier.getTime()
      if (sameDay(date, earlier) && gap >= 0 && gap < 5 * 60 * 1000) return ''
    }
  }
  const time = clock(date)
  const now = new Date()
  if (sameDay(date, now)) return time
  const yesterday = new Date(now)
  yesterday.setDate(now.getDate() - 1)
  if (sameDay(date, yesterday)) return `昨天 ${time}`
  return `${date.getMonth() + 1}月${date.getDate()}日 ${time}`
}

export function sameDay(left: Date, right: Date) {
  return left.toDateString() === right.toDateString()
}

export function clock(date: Date) {
  return date.toLocaleTimeString('zh-CN', { hour: '2-digit', minute: '2-digit', hour12: false })
}

export function effortLabel(value: string) {
  if (value === 'max') return '最深'
  if (value === 'high') return '高'
  return '低'
}

export function securityModeLabel(mode: SecurityPermissionMode) {
  if (mode === 'read_only') return '只读'
  if (mode === 'danger_full_access') return '完全权限'
  return '写入'
}
