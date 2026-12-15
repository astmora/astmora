import type { RunEvent } from './runtime-stream.ts'
import type { WorldFeedItem, WorldWorker } from './world-scene-model.ts'

export type WorldChatToolStep = {
  id: string
  name: string
  detail: string
  status: 'running' | 'ok' | 'error'
  output: string
}

export type WorldLiveTurn = {
  turnKey: string
  agentId: string
  sessionId: string
  workerKey: string
  workerName: string
  userText: string
  answer: string
  thinking: string
  statusText: string
  tools: WorldChatToolStep[]
  streaming: boolean
  error: string
  startedAt: string
}

export type WorldDemoMessage = {
  id: string
  role: 'user' | 'assistant'
  text: string
  ts: string
  toolBadge?: string
}

const MAX_THINKING_CHARS = 6_000
const MAX_TOOL_OUTPUT_CHARS = 4_000

export function normalizeWorldSessionId(agentId: string, sessionId?: string | null): string {
  const trimmed = (sessionId ?? '').trim()
  if (!trimmed || trimmed === `user:${agentId}`) return 'main'
  return trimmed
}

export function worldTurnKey(agentId: string, sessionId?: string | null): string {
  return `${agentId}::${normalizeWorldSessionId(agentId, sessionId)}`
}

export function createInitialWorldLiveTurn(params: {
  agentId: string
  sessionId?: string | null
  workerKey: string
  workerName: string
  userText: string
  startedAt?: string
}): WorldLiveTurn {
  const sessionId = normalizeWorldSessionId(params.agentId, params.sessionId)
  return {
    turnKey: worldTurnKey(params.agentId, sessionId),
    agentId: params.agentId,
    sessionId,
    workerKey: params.workerKey,
    workerName: params.workerName,
    userText: params.userText,
    answer: '',
    thinking: '',
    statusText: '连接中…',
    tools: [],
    streaming: true,
    error: '',
    startedAt: params.startedAt ?? new Date().toISOString(),
  }
}

function clampTail(text: string, maxChars: number): string {
  if (text.length <= maxChars) return text
  return text.slice(text.length - maxChars)
}

function normalizeToolLabel(rawName?: string): string {
  const trimmed = (rawName ?? '').trim()
  if (!trimmed) return 'tool'
  if (trimmed.startsWith('mcp__astmora-core__')) {
    return trimmed.slice('mcp__astmora-core__'.length) || trimmed
  }
  return trimmed
}

export function applyWorldRunEvent(
  turn: WorldLiveTurn,
  event: RunEvent,
  nowIso: string = new Date().toISOString(),
): { turn: WorldLiveTurn; feedItem?: WorldFeedItem } {
  const kind = event.event ?? ''

  if (kind === 'started') {
    return {
      turn: {
        ...turn,
        streaming: true,
        error: '',
        statusText: turn.answer ? '' : '已开始处理…',
      },
    }
  }

  if (kind === 'queued') {
    return {
      turn: {
        ...turn,
        streaming: true,
        statusText: '已排队等待执行…',
      },
    }
  }

  if (kind === 'thinking') {
    const chunk = typeof event.text === 'string' ? event.text : typeof event.delta === 'string' ? event.delta : ''
    const nextThinking = chunk ? clampTail(turn.thinking + chunk, MAX_THINKING_CHARS) : turn.thinking
    return {
      turn: {
        ...turn,
        thinking: nextThinking,
        statusText: turn.answer ? turn.statusText : '正在思考…',
      },
    }
  }

  if (kind === 'tools_started' || kind === 'tool_start' || kind === 'tool_call') {
    const incomingCalls =
      Array.isArray(event.calls) && event.calls.length > 0
        ? event.calls
        : [{ call_id: event.call_id, name: event.name, detail: event.detail }]

    const nextTools = [...turn.tools]
    let lastLabel = 'tool'
    let lastDetail = ''

    for (let idx = 0; idx < incomingCalls.length; idx += 1) {
      const call = incomingCalls[idx]
      const name = normalizeToolLabel(call.name)
      const detail = typeof call.detail === 'string' ? call.detail.trim() : ''
      const id =
        (typeof call.call_id === 'string' && call.call_id.trim()) ||
        `tool-${turn.tools.length + idx + 1}-${name}`
      lastLabel = name
      lastDetail = detail

      const existingIdx = nextTools.findIndex((t) => t.id === id)
      if (existingIdx >= 0) {
        nextTools[existingIdx] = {
          ...nextTools[existingIdx],
          name,
          detail: detail || nextTools[existingIdx].detail,
          status: 'running',
        }
      } else {
        nextTools.push({
          id,
          name,
          detail,
          status: 'running',
          output: '',
        })
      }
    }

    const feedItem: WorldFeedItem = {
      id: `live-tool-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
      ts: nowIso,
      category: 'tool',
      actor: turn.workerName,
      agentId: turn.agentId,
      sessionId: turn.sessionId,
      text: lastDetail ? `调用 ${lastLabel} · ${lastDetail}` : `调用 ${lastLabel}`,
      tone: 'info',
    }

    return {
      turn: {
        ...turn,
        tools: nextTools,
        statusText: `调用 ${lastLabel}…`,
      },
      feedItem,
    }
  }

  if (kind === 'tool_output_delta') {
    const delta = typeof event.delta === 'string' ? event.delta : ''
    if (!delta) return { turn }
    const callId = (event.call_id ?? '').trim()
    const toolName = normalizeToolLabel(event.name)
    const nextTools = [...turn.tools]
    let targetIdx = callId ? nextTools.findIndex((t) => t.id === callId) : -1
    if (targetIdx < 0) {
      for (let i = nextTools.length - 1; i >= 0; i -= 1) {
        if (nextTools[i].status === 'running' && (!event.name || nextTools[i].name === toolName)) {
          targetIdx = i
          break
        }
      }
    }
    if (targetIdx >= 0) {
      nextTools[targetIdx] = {
        ...nextTools[targetIdx],
        output: clampTail(nextTools[targetIdx].output + delta, MAX_TOOL_OUTPUT_CHARS),
      }
    }
    return {
      turn: {
        ...turn,
        tools: nextTools,
      },
    }
  }

  if (kind === 'tool_finished' || kind === 'tool_result') {
    const callId = (event.call_id ?? '').trim()
    const toolName = normalizeToolLabel(event.name)
    const ok = event.ok !== false
    const detail = typeof event.detail === 'string' ? event.detail.trim() : ''
    const output = typeof event.output === 'string' ? clampTail(event.output, MAX_TOOL_OUTPUT_CHARS) : ''
    const nextTools = [...turn.tools]

    let targetIdx = callId ? nextTools.findIndex((t) => t.id === callId) : -1
    if (targetIdx < 0) {
      for (let i = nextTools.length - 1; i >= 0; i -= 1) {
        if (nextTools[i].status === 'running' && (!event.name || nextTools[i].name === toolName)) {
          targetIdx = i
          break
        }
      }
    }

    if (targetIdx >= 0) {
      nextTools[targetIdx] = {
        ...nextTools[targetIdx],
        detail: detail || nextTools[targetIdx].detail,
        status: ok ? 'ok' : 'error',
        output: output || nextTools[targetIdx].output,
      }
    } else if (event.name) {
      nextTools.push({
        id: callId || `tool-done-${nextTools.length + 1}-${toolName}`,
        name: toolName,
        detail,
        status: ok ? 'ok' : 'error',
        output,
      })
    }

    return {
      turn: {
        ...turn,
        tools: nextTools,
        statusText: ok ? '工具完成，继续整理…' : '工具执行异常，正在处理…',
      },
    }
  }

  if (kind === 'answer_delta' || kind === 'text_delta' || kind === 'assistant_delta') {
    const chunk =
      typeof event.text === 'string'
        ? event.text
        : typeof event.delta === 'string'
          ? event.delta
          : typeof event.content === 'string'
            ? event.content
            : ''
    if (!chunk) return { turn }
    return {
      turn: {
        ...turn,
        answer: turn.answer + chunk,
        statusText: '',
      },
    }
  }

  if (kind === 'steer_queued') {
    return {
      turn: {
        ...turn,
        statusText: '纠偏指令已入队…',
      },
    }
  }

  if (kind === 'steer_applied') {
    return {
      turn: {
        ...turn,
        statusText: '已接收纠偏，调整执行中…',
      },
    }
  }

  if (kind === 'loop_warning') {
    return {
      turn: {
        ...turn,
        statusText: event.circuit_broken ? '触发循环熔断，正在收敛…' : '检测到重复步骤，正在调整…',
      },
    }
  }

  if (kind === 'finished' || kind === 'done') {
    const finalContent =
      typeof event.content === 'string' && event.content.trim()
        ? event.content
        : typeof event.text === 'string' && event.text.trim()
          ? event.text
          : ''
    const mergedAnswer =
      finalContent && (!turn.answer.trim() || finalContent.length > turn.answer.length)
        ? finalContent
        : turn.answer
    const nextTools: WorldChatToolStep[] = turn.tools.map((t) =>
      t.status === 'running' ? { ...t, status: 'ok' } : t,
    )
    const preview = mergedAnswer.replace(/\s+/g, ' ').trim().slice(0, 140)
    const feedItem: WorldFeedItem | undefined = preview
      ? {
          id: `live-reply-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
          ts: nowIso,
          category: 'chat',
          actor: turn.workerName,
          agentId: turn.agentId,
          sessionId: turn.sessionId,
          text: preview,
          tone: 'ok',
        }
      : undefined

    return {
      turn: {
        ...turn,
        answer: mergedAnswer,
        tools: nextTools,
        streaming: false,
        statusText: '',
      },
      feedItem,
    }
  }

  if (kind === 'stopped') {
    const nextTools: WorldChatToolStep[] = turn.tools.map((t) =>
      t.status === 'running' ? { ...t, status: 'error' } : t,
    )
    return {
      turn: {
        ...turn,
        tools: nextTools,
        streaming: false,
        statusText: '已停止生成',
      },
    }
  }

  if (kind === 'error') {
    const message = event.message || '执行出错'
    const nextTools: WorldChatToolStep[] = turn.tools.map((t) =>
      t.status === 'running' ? { ...t, status: 'error' } : t,
    )
    const feedItem: WorldFeedItem = {
      id: `live-err-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
      ts: nowIso,
      category: 'system',
      actor: turn.workerName,
      agentId: turn.agentId,
      sessionId: turn.sessionId,
      text: message,
      tone: 'danger',
    }
    return {
      turn: {
        ...turn,
        tools: nextTools,
        streaming: false,
        statusText: '',
        error: message,
      },
      feedItem,
    }
  }

  return { turn }
}

export function latestLiveToolLabel(turn: WorldLiveTurn | undefined): string | undefined {
  if (!turn || !turn.streaming) return undefined
  for (let i = turn.tools.length - 1; i >= 0; i -= 1) {
    if (turn.tools[i].status === 'running') {
      const tool = turn.tools[i]
      return tool.detail ? `${tool.name} · ${tool.detail}` : tool.name
    }
  }
  if (turn.answer.trim()) return 'chat · 正在回复'
  if (turn.statusText) return `chat · ${turn.statusText.replace(/…$/, '')}`
  return 'chat · 处理中'
}

export function buildInitialDemoMessages(worker: WorldWorker): WorldDemoMessage[] {
  const ts = worker.updatedAt || new Date().toISOString()
  if (worker.approval) {
    return [
      {
        id: `demo-seed-${worker.key}-1`,
        role: 'assistant',
        ts,
        toolBadge: worker.liveTool,
        text: `我正在处理「${worker.taskTitle}」，执行前需要你确认下方的审批操作：\n\n\`${worker.approval.summary}\`\n\n你可以直接在当前面板点击放行、降级或拒绝，也可以直接告诉我调整方案。`,
      },
    ]
  }
  if (worker.status === 'working') {
    return [
      {
        id: `demo-seed-${worker.key}-1`,
        role: 'assistant',
        ts,
        toolBadge: worker.liveTool,
        text: `正在当前工位推进 **${worker.taskTitle}**。\n\n你可以直接在这里追问进度、补充要求或切换任务，无需离开数字世界。`,
      },
    ]
  }
  return [
    {
      id: `demo-seed-${worker.key}-1`,
      role: 'assistant',
      ts,
      text: `你好，我是 **${worker.name}**（${worker.roleLabel}），目前在工位待命。直接发消息即可开始协作。`,
    },
  ]
}

export function buildDemoAssistantReply(worker: WorldWorker, userText: string): string {
  const snippet = userText.trim().slice(0, 80)
  if (worker.approval) {
    return `收到「${snippet}」。当前仍有待审批项（\`${worker.approval.tool_name}\`），我已同步记录你的说明；确认上方审批卡片后我会立即按新要求继续执行。`
  }
  if (worker.isHubCommander) {
    return `收到指令：「${snippet}」。\n\n我已在中枢工位展开调度：\n- 核对相关项目工位当前上下文\n- 如需跨专席协同会自动派发并回传结果\n\n有补充约束可以直接继续发给我。`
  }
  return `收到「${snippet}」，已在当前工位（${worker.projectSlug}）按此推进，有进展会第一时间在这里同步给你。`
}
