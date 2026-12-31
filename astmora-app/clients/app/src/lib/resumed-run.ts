import type { RunEvent, RunFrame } from '../api'

import { formatLiveToolPreview } from './live-activity.ts'
import { appendLiveToolOutput, findToolOutputTargetIndex } from './runtime-stream.ts'

/** One row of the Execution panel. */
export type Step = {
  id: string
  callId?: string
  title: string
  summary: string
  body: string
  toolName?: string
  toolPreview?: string
  liveOutput?: string
  tone?: 'warning' | 'steer'
  failed: boolean
}

/** One run keeps at most this many frames (matches server REPLAY_MAX_FRAMES). */
export const RUN_FRAME_LIMIT = 4_000

/**
 * Canonical per-agent session key (`agentId:sessionId`), because every agent
 * uses `"main"` for its primary session.
 */
export function turnSessionKey(agent: string, session: string): string {
  const cleanAgent = agent.trim()
  const cleanSession = session.trim()
  if (!cleanAgent || !cleanSession) return ''
  const normSession = cleanSession === `user:${cleanAgent}` ? 'main' : cleanSession
  return `${cleanAgent}:${normSession}`
}

export function isThinkingTitle(title: string) {
  const name = title.trim().toLowerCase()
  return (
    name === '正在思考' ||
    name === '思考已完成' ||
    name === '思考' ||
    name === 'thinking' ||
    name.startsWith('think')
  )
}

export function receiptFailed(full: string) {
  if (/总结：失败/.test(full)) return true
  if (/(?:^|\n)失败：/.test(full)) return true
  const exit = full.match(/exit:\s*(\d+)/)
  return exit !== null && exit[1] !== '0'
}

export function thoughtPreview(text: string) {
  return text.replace(/\s+/g, ' ').trim().slice(0, 48)
}

export function liveThinkingStep(id: string, body = ''): Step {
  return {
    id,
    title: '正在思考',
    summary: thoughtPreview(body),
    body,
    failed: false,
  }
}

export function stepFromText(id: string, detail: string, body = '', ok?: boolean): Step {
  const line = detail.trim() || body.trim().split('\n')[0] || '处理了一步'
  const full = body.trim() || line
  const failed = ok === false || receiptFailed(full)
  const executed = line.match(/^执行\s+([\s\S]+)$/)
  if (executed) {
    return {
      id,
      title: '执行',
      summary: executed[1].replace(/\s+/g, ' ').trim(),
      body: full,
      failed,
    }
  }
  const space = line.indexOf(' ')
  if (space > 0 && space <= 8) {
    return {
      id,
      title: line.slice(0, space),
      summary: line.slice(space + 1).trim(),
      body: full,
      failed,
    }
  }
  return { id, title: line, summary: '', body: full, failed }
}

/**
 * The body of a tool step that is still running: the tool name and the
 * arguments it was called with, so the expanded receipt already shows the
 * call instead of an empty box.
 */
export function callBody(name: string | undefined, args: unknown) {
  const tool = (name || '').trim()
  if (!tool) return ''
  if (args === undefined || args === null) return tool
  if (typeof args === 'object' && Object.keys(args as object).length === 0) return tool
  return `${tool}\n${JSON.stringify(args)}`
}

/**
 * The receipt of a finished tool step. The call stays above the result, the
 * same shape the journal entry keeps, so the panel reads the same before and
 * after the turn ends.
 */
export function joinReceipt(body: string, output: string) {
  const call = body.trim()
  if (!output) return body
  if (!call) return output
  return `${call}\n${output}`
}

export function findStep(steps: Step[], finished: Step) {
  if (finished.callId) {
    for (let index = steps.length - 1; index >= 0; index -= 1) {
      if (steps[index].callId === finished.callId) return index
    }
  }
  for (let index = steps.length - 1; index >= 0; index -= 1) {
    const step = steps[index]
    if (step.title === finished.title && step.summary === finished.summary) return index
  }
  return -1
}

export function finishLiveText(steps: Step[]): Step[] {
  const out: Step[] = []
  for (const step of steps) {
    if (step.title === '正在思考') {
      if (!step.body.trim()) continue
      out.push({ ...step, title: '思考已完成', summary: step.summary || thoughtPreview(step.body) })
      continue
    }
    out.push(step)
  }
  return out
}

export function foldLive(current: Step[], event: RunEvent): Step[] {
  if (event.event === 'thinking') {
    const piece = event.text ?? ''
    const last = current[current.length - 1]
    if (last?.title === '正在思考') {
      if (!piece) return current
      const body = last.body + piece
      const copy = current.slice()
      copy[copy.length - 1] = { ...last, body, summary: thoughtPreview(body) }
      return copy
    }
    if (!piece.trim()) return current
    return [...finishLiveText(current), liveThinkingStep(`think-${current.length}`, piece)]
  }
  if (event.event === 'answer_delta') {
    const piece = event.text ?? ''
    if (!piece) return current
    // Reply prose belongs in the left chat thread, not as a duplicate row in
    // the Execution panel; only close any open Thinking row once reply starts.
    return finishLiveText(current)
  }
  if (event.event === 'finished' || event.event === 'stopped') {
    return finishLiveText(current)
  }
  if (event.event === 'tools_started') {
    const calls = event.calls?.length ? event.calls : [{ detail: '正在处理' }]
    const base = finishLiveText(current)
    return [
      ...base,
      ...calls.map((call, index) => {
        const toolName = call.name?.trim() || undefined
        const toolPreview =
          formatLiveToolPreview(toolName, call.arguments, call.detail) || undefined
        return {
          ...stepFromText(
            `tool-${base.length + index}`,
            call.detail || call.name || '正在处理',
            callBody(call.name, call.arguments),
          ),
          callId: call.call_id || undefined,
          toolName,
          toolPreview,
        }
      }),
    ]
  }
  if (event.event === 'tool_output_delta') {
    const delta = event.delta ?? ''
    if (!delta) return current
    const index = findToolOutputTargetIndex(current, event.call_id, event.name)
    if (index >= 0) {
      const copy = current.slice()
      const step = copy[index]
      copy[index] = {
        ...step,
        liveOutput: appendLiveToolOutput(step.liveOutput ?? '', delta),
      }
      return copy
    }
    const base = finishLiveText(current)
    const label = event.name || '命令'
    return [
      ...base,
      {
        ...stepFromText(`tool-${base.length}`, label, label),
        callId: event.call_id || undefined,
        toolName: event.name?.trim() || undefined,
        toolPreview: event.name?.trim() || undefined,
        liveOutput: appendLiveToolOutput('', delta),
      },
    ]
  }
  if (event.event === 'tool_finished') {
    const detail = event.detail || event.name || '正在处理'
    const output = (event.output || '').trim()
    const toolName = event.name?.trim() || undefined
    const finished: Step = {
      ...stepFromText('done', detail, detail),
      callId: event.call_id || undefined,
      toolName,
      toolPreview: formatLiveToolPreview(toolName, undefined, event.detail) || undefined,
    }
    const base = finishLiveText(current)
    const index = findStep(base, finished)
    if (index >= 0) {
      const copy = base.slice()
      const step = copy[index]
      copy[index] = {
        ...step,
        toolName: step.toolName || finished.toolName,
        toolPreview: step.toolPreview || finished.toolPreview,
        failed: event.ok === false || finished.failed || receiptFailed(output),
        body: joinReceipt(step.body, output),
        liveOutput: undefined,
      }
      return copy
    }
    return [
      ...base,
      {
        ...finished,
        id: `done-${base.length}`,
        failed: event.ok === false || finished.failed || receiptFailed(output),
        body: output || finished.body,
      },
    ]
  }
  if (event.event === 'steer_queued') {
    const msg = (event.message || '').trim()
    if (!msg) return current
    const last = current[current.length - 1]
    if (last?.tone === 'steer' && last.body.trim() === msg) return current
    const base = finishLiveText(current)
    return [
      ...base,
      {
        id: `steer-${base.length}`,
        title: '插队纠偏',
        summary: `待注入 · ${msg.slice(0, 48)}`,
        body: msg,
        tone: 'steer',
        failed: false,
      },
    ]
  }
  if (event.event === 'steer_applied') {
    const msg = (event.message || '').trim()
    const base = finishLiveText(current)
    for (let index = base.length - 1; index >= 0; index -= 1) {
      const step = base[index]
      if (step.tone !== 'steer' || !step.summary.startsWith('待注入')) continue
      if (msg && step.body.trim() !== msg) continue
      const copy = base.slice()
      const labelText = msg || step.body.trim()
      copy[index] = {
        ...step,
        summary: labelText ? `已注入 · ${labelText.slice(0, 48)}` : '已注入',
      }
      return copy
    }
    if (!msg) return base
    return [
      ...base,
      {
        id: `steer-${base.length}`,
        title: '插队纠偏',
        summary: `已注入 · ${msg.slice(0, 48)}`,
        body: msg,
        tone: 'steer',
        failed: false,
      },
    ]
  }
  if (event.event === 'loop_warning') {
    const broken = Boolean(event.circuit_broken)
    const count = event.repeat_count ?? 0
    const reason =
      (event.reason || '').trim() ||
      (broken
        ? '检测到工具连续重复调用，已熔断当前循环。'
        : '检测到工具重复调用，已提示模型调整策略。')
    const base = finishLiveText(current)
    return [
      ...base,
      {
        id: `loop-${base.length}`,
        title: broken ? '循环熔断' : '循环预警',
        summary: count > 0 ? `重复 ${count} 次` : '',
        body: reason,
        tone: 'warning',
        failed: broken,
      },
    ]
  }
  if (event.event === 'error') {
    const message = event.message || '没有写完'
    const step = stepFromText(`error-${current.length}`, message, message)
    return [...finishLiveText(current), { ...step, failed: true }]
  }
  return current
}

/**
 * Streamed reply prose for the active turn, split into completed pre-tool
 * segments (`closedAnswers`) and the currently streaming round (`liveAnswer`).
 *
 * Keeping pre-tool segments instead of discarding them on `tools_started`
 * prevents body text from vanishing during tool execution on engines that only
 * persist at turn end (e.g. ACP) or during the refresh window before `/history`
 * catches up on API turns, while still allowing already-persisted rounds to be
 * deduplicated cleanly against the journal.
 */
export type LiveAnswerState = {
  /** Non-empty prose segments streamed before earlier tool calls in this turn. */
  closedAnswers: string[]
  /** Prose streaming in the latest round of this turn. */
  liveAnswer: string
}

export function foldLiveAnswerState(
  current: LiveAnswerState,
  event: RunEvent,
): LiveAnswerState {
  const kind = event.event
  if (kind === 'started') {
    if (current.closedAnswers.length === 0 && current.liveAnswer === '') return current
    return { closedAnswers: [], liveAnswer: '' }
  }
  if (kind === 'answer_delta') {
    const delta = event.text ?? ''
    if (!delta) return current
    return {
      closedAnswers: current.closedAnswers,
      liveAnswer: current.liveAnswer + delta,
    }
  }
  if (kind === 'tools_started' || kind === 'tool_call') {
    if (!current.liveAnswer) return current
    if (!current.liveAnswer.trim()) {
      return { closedAnswers: current.closedAnswers, liveAnswer: '' }
    }
    return {
      closedAnswers: [...current.closedAnswers, current.liveAnswer],
      liveAnswer: '',
    }
  }
  if (kind === 'finished') {
    const content = event.content ?? ''
    if (!content || current.liveAnswer) return current
    // If the closing payload already subsumes/repeats the pre-tool segments
    // (e.g. ACP emits one combined `content` at turn end), replace them so the
    // final bubble does not show the same text twice before the journal lands.
    if (current.closedAnswers.length > 0) {
      const trimmedContent = content.trim()
      const lastClosed = current.closedAnswers[current.closedAnswers.length - 1].trim()
      const contentCompact = trimmedContent.replace(/\s+/g, '')
      const closedCompact = current.closedAnswers
        .map((segment) => segment.trim())
        .join('')
        .replace(/\s+/g, '')
      if (
        trimmedContent === lastClosed ||
        (closedCompact.length > 0 && contentCompact.startsWith(closedCompact))
      ) {
        return { closedAnswers: [], liveAnswer: content }
      }
    }
    return { closedAnswers: current.closedAnswers, liveAnswer: content }
  }
  return current
}

/**
 * The streamed reply of the latest round of the turn that is on now.
 */
export function foldLiveAnswer(current: string, event: RunEvent): string {
  const kind = event.event
  if (kind === 'started') return ''
  if (kind === 'answer_delta') return current + (event.text ?? '')
  if (kind === 'tools_started' || kind === 'tool_call') return ''
  if (kind === 'finished') {
    const content = event.content ?? ''
    return content && !current ? content : current
  }
  return current
}

export function normalizeProseForMatch(text: string): string {
  return text.replace(/\r\n/g, '\n').trim()
}

export function joinLiveAnswerSegments(segments: readonly string[]): string {
  let out = ''
  for (const raw of segments) {
    if (!raw || !raw.trim()) continue
    if (!out) {
      out = raw
      continue
    }
    const left = out.replace(/\n+$/, '')
    const right = raw.replace(/^\n+/, '')
    out = `${left}\n\n${right}`
  }
  return out
}

/**
 * Resolve the live prose bubble to render for an in-flight (or unlanded) turn.
 * Any pre-tool segment already present in this turn's journal replies is
 * omitted so it hands over seamlessly without disappearing or duplicating.
 */
export function resolveVisibleLiveAnswer(
  slice: { closedAnswers: readonly string[]; liveAnswer: string },
  turnJournalReplies: ReadonlyArray<{ text: string }>,
): string {
  const unlandedClosed: string[] = []
  let journalCursor = 0
  for (const segment of slice.closedAnswers) {
    const needle = normalizeProseForMatch(segment)
    if (!needle) continue
    let matchedIndex = -1
    for (let index = journalCursor; index < turnJournalReplies.length; index += 1) {
      if (normalizeProseForMatch(turnJournalReplies[index].text) === needle) {
        matchedIndex = index
        break
      }
    }
    if (matchedIndex >= 0) {
      journalCursor = matchedIndex + 1
    } else {
      unlandedClosed.push(segment)
    }
  }
  if (unlandedClosed.length === 0) return slice.liveAnswer
  if (!slice.liveAnswer.trim()) return joinLiveAnswerSegments(unlandedClosed)
  return joinLiveAnswerSegments([...unlandedClosed, slice.liveAnswer])
}

export type ResumedRun = {
  userEntryId: string
  assistantEntryId: string
  /** Pre-tool prose segments streamed earlier in this turn. */
  closedAnswers: string[]
  /** Reply text that streamed in the latest round before the closing assistant entry landed. */
  liveAnswer: string
  steps: Step[]
  done: boolean
  /** Every frame of that run, oldest first. */
  frames: RunFrame[]
}

/**
 * Whether the journal already carries the closing reply of a resumed run, so the
 * streamed bubble can hand over to the journal copy.
 *
 * Once the server named the closing entry, only that exact entry counts: an
 * earlier round of the same turn writes its transition text into the journal as
 * a `theirs` line (with `hasToolCalls: true`), and treating that as the closing
 * reply would hide the final answer for a moment.
 */
export function isResumedAnswerLanded(
  resumed: { done: boolean; assistantEntryId: string; liveAnswer?: string } | null | undefined,
  lines: ReadonlyArray<{ id: string; side?: string; hasToolCalls?: boolean; text?: string }>,
  windowRunning: boolean,
  anchor: number,
): boolean {
  if (!resumed || !resumed.done) return false
  if (resumed.assistantEntryId.length > 0) {
    if (lines.some((line) => line.id === resumed.assistantEntryId)) {
      return true
    }
    // Single-Brain P0 fallback: when an older server mirrors `brain-ops` -> `main`,
    // `done.assistant_seq` may carry the `brain-ops` seq while `main` has a newer mirrored seq.
    // Once the window is idle, if a closing `theirs` journal entry already carries the exact
    // same final prose after the turn anchor, treat it as landed to avoid a duplicate ghost bubble.
    const needle = resumed.liveAnswer ? normalizeProseForMatch(resumed.liveAnswer) : ''
    if (!windowRunning && needle.length > 0) {
      const slice = anchor >= 0 ? lines.slice(anchor + 1) : lines.slice(-4)
      if (
        slice.some(
          (line) =>
            line.side === 'theirs' &&
            !line.hasToolCalls &&
            typeof line.text === 'string' &&
            normalizeProseForMatch(line.text) === needle,
        )
      ) {
        return true
      }
    }
    return false
  }
  if (windowRunning || anchor < 0) return false
  return lines.slice(anchor + 1).some((line) => line.side === 'theirs' && !line.hasToolCalls)
}

/**
 * Fold a batch of socket frames per `agent:session` in one pass so a 4,000-frame
 * replay burst sorts and replays at most once per session instead of O(B * N log N).
 */
export function foldResumedBatch(
  current: Record<string, ResumedRun>,
  batch: ReadonlyArray<RunFrame>,
): Record<string, ResumedRun> {
  if (batch.length === 0) return current

  const byKey = new Map<string, RunFrame[]>()
  for (const frame of batch) {
    const key = turnSessionKey(frame.agentId, frame.session)
    if (!key) continue
    const list = byKey.get(key)
    if (list) list.push(frame)
    else byKey.set(key, [frame])
  }
  if (byKey.size === 0) return current

  let next: Record<string, ResumedRun> | null = null

  for (const [key, incoming] of byKey) {
    const known = (next ?? current)[key]

    if (known && known.frames.length > 0) {
      let prev = known.frames[known.frames.length - 1]
      let allStrictlyAfter = true
      for (const frame of incoming) {
        if (
          frame.event.event === 'started' ||
          !(frame.seq > prev.seq || (frame.seq === prev.seq && frame.part > prev.part))
        ) {
          allStrictlyAfter = false
          break
        }
        prev = frame
      }

      if (allStrictlyAfter) {
        const frames = known.frames.slice()
        for (const frame of incoming) frames.push(frame)
        if (frames.length > RUN_FRAME_LIMIT) {
          frames.splice(0, frames.length - RUN_FRAME_LIMIT)
        }
        let { userEntryId, assistantEntryId, done, steps } = known
        let answerState: LiveAnswerState = {
          closedAnswers: known.closedAnswers,
          liveAnswer: known.liveAnswer,
        }
        for (const frame of incoming) {
          const ev = frame.event
          if (ev.event === 'finished') {
            assistantEntryId = ev.assistant_entry_id ?? assistantEntryId
            done = true
          } else if (ev.event === 'stopped' || ev.event === 'error') {
            done = true
          }
          steps = foldLive(steps, ev)
          answerState = foldLiveAnswerState(answerState, ev)
        }
        next ??= { ...current }
        next[key] = {
          userEntryId,
          assistantEntryId,
          closedAnswers: answerState.closedAnswers,
          liveAnswer: answerState.liveAnswer,
          done,
          steps,
          frames,
        }
        continue
      }
    }

    const seen = new Set<string>()
    if (known) {
      for (const row of known.frames) {
        seen.add(`${row.seq}:${row.part}`)
      }
    }
    const added: RunFrame[] = []
    for (const frame of incoming) {
      const id = `${frame.seq}:${frame.part}`
      if (seen.has(id)) continue
      seen.add(id)
      added.push(frame)
    }
    if (added.length === 0) continue

    const frames = known ? known.frames.slice() : []
    for (const frame of added) frames.push(frame)
    frames.sort((a, b) => a.seq - b.seq || a.part - b.part)
    if (frames.length > RUN_FRAME_LIMIT) {
      frames.splice(0, frames.length - RUN_FRAME_LIMIT)
    }
    const folded = runFromFrames(frames)
    next ??= { ...current }
    next[key] = { ...folded, frames }
  }

  return next ?? current
}

/**
 * The run a shared socket frame belongs to, so a reload keeps that turn.
 * Every frame carries the number the server gave it, so the copy the server
 * sends again out of its replay is the same frame and is not folded twice.
 */
export function foldResumed(current: Record<string, ResumedRun>, frame: RunFrame) {
  return foldResumedBatch(current, [frame])
}

/**
 * The run the frames describe. Only the frames after the last start belong to
 * the turn that is on now; the frames before it belong to the turn before.
 */
export function runFromFrames(frames: RunFrame[]) {
  let start = 0
  for (let index = frames.length - 1; index >= 0; index -= 1) {
    if (frames[index].event.event === 'started') {
      start = index
      break
    }
  }
  let steps: Step[] = []
  let userEntryId = ''
  let assistantEntryId = ''
  let answerState: LiveAnswerState = { closedAnswers: [], liveAnswer: '' }
  let done = false
  for (const row of frames.slice(start)) {
    const event = row.event
    answerState = foldLiveAnswerState(answerState, event)
    if (event.event === 'started') {
      userEntryId = event.user_entry_id ?? ''
      steps = [liveThinkingStep('live-think')]
      continue
    }
    if (event.event === 'finished') {
      assistantEntryId = event.assistant_entry_id ?? ''
      done = true
    }
    if (event.event === 'stopped' || event.event === 'error') done = true
    steps = foldLive(steps, event)
  }
  return {
    userEntryId,
    assistantEntryId,
    closedAnswers: answerState.closedAnswers,
    liveAnswer: answerState.liveAnswer,
    done,
    steps,
  }
}
