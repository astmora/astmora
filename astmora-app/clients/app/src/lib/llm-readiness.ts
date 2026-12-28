export type LlmReadinessState =
  | 'checking' // 正在探测
  | 'ready' // 已有可用模型渠道（providers 非空，或 env 兜底/ACP 可用）
  | 'missing' // 完全没有可用模型渠道，需要引导
  | 'unknown' // 探测失败（网络/服务不可达），不展示引导避免误导

export type LlmReadinessInput = {
  providersPending: boolean
  providersCount: number
  providersError: boolean
  /** /api/agent/models 返回的 env 兜底模型列表 */
  envModels?: string[]
  /** 本地 ACP 引擎（codex/claude 等）是否有可用项 */
  acpAvailable?: number
}

/**
 * 判定当前是否需要展示「模型未配置」引导横幅。
 * 只有在 providers 探测完成且确认为空、且没有任何 env 兜底模型与可用 ACP 引擎时才引导，
 * 探测失败一律返回 unknown（Web 模式下部分控制类接口 403 是有意设计，不可误报为未配置）。
 */
export function resolveLlmReadiness(input: LlmReadinessInput): LlmReadinessState {
  if (input.providersPending) return 'checking'
  if (input.providersError) return 'unknown'
  if (input.providersCount > 0) return 'ready'
  const envModels = input.envModels ?? []
  if (envModels.length > 0) return 'ready'
  if ((input.acpAvailable ?? 0) > 0) return 'ready'
  return 'missing'
}

export type ChatErrorKind = 'config' | 'network' | 'other'

export type ClassifiedChatError = {
  kind: ChatErrorKind
  /** 展示给用户的行动指引文案（不含原始底层报错） */
  message: string
  /** 建议动作 */
  action: 'settings' | 'network' | 'none'
}

const CONFIG_PATTERNS: RegExp[] = [
  /invalid configuration/i,
  /model not found/i,
  /missing api key/i,
  /api key/i,
  /unauthorized/i,
  /chatgpt\.tokens\.use\.direct/i,
  /openai 登录已过期/i,
  /\b401\b/,
  /\b403\b/,
  /provider circuit open/i,
]

const NETWORK_PATTERNS: RegExp[] = [
  /connection refused/i,
  /upstream unreachable/i,
  /connect probe/i,
  /dns/i,
  /error sending request/i,
  /timed? ?out/i,
  /timeout/i,
  /network/i,
  /upstream http 5\d\d/i,
  /\b5\d\d\b/,
  /stream stalled/i,
]

const KEY_OR_AUTH_DETAIL_PATTERNS: RegExp[] = [
  /invalid configuration/i,
  /missing api key/i,
  /invalid[_ -]?api[_ -]?key/i,
  /incorrect api key/i,
  /api key/i,
  /unauthorized/i,
  /chatgpt\.tokens\.use\.direct/i,
  /openai 登录已过期/i,
]

function parseLeadingJsonObject(body: string): Record<string, unknown> | null {
  if (!body.startsWith('{')) return null
  try {
    const parsed = JSON.parse(body)
    return parsed && typeof parsed === 'object' && !Array.isArray(parsed)
      ? (parsed as Record<string, unknown>)
      : null
  } catch {
    // Some relays append SSE chunks (e.g. `event: response.failed\ndata: ...`) right after a JSON error body.
    let depth = 0
    let inString = false
    let escaped = false
    for (let i = 0; i < body.length; i += 1) {
      const ch = body[i]
      if (inString) {
        if (escaped) {
          escaped = false
        } else if (ch === '\\') {
          escaped = true
        } else if (ch === '"') {
          inString = false
        }
        continue
      }
      if (ch === '"') {
        inString = true
      } else if (ch === '{') {
        depth += 1
      } else if (ch === '}') {
        depth -= 1
        if (depth === 0) {
          try {
            const parsed = JSON.parse(body.slice(0, i + 1))
            return parsed && typeof parsed === 'object' && !Array.isArray(parsed)
              ? (parsed as Record<string, unknown>)
              : null
          } catch {
            return null
          }
        }
      }
    }
    return null
  }
}

function extractUpstreamHttp4xx(text: string): { status: number; detail: string } | null {
  const match = text.match(/(?:upstream\s+)?http\s+(4\d\d)\s*:\s*([\s\S]*)/i)
  if (!match) return null
  const status = Number(match[1])
  const body = (match[2] ?? '').trim()
  let detail = ''
  const parsed = parseLeadingJsonObject(body) as {
    detail?: unknown
    message?: unknown
    error?: { message?: unknown; detail?: unknown } | string
  } | null
  if (parsed) {
    const candidate =
      (typeof parsed.detail === 'string' && parsed.detail) ||
      (typeof parsed.error === 'object' && parsed.error && typeof parsed.error.message === 'string'
        ? parsed.error.message
        : '') ||
      (typeof parsed.error === 'object' && parsed.error && typeof parsed.error.detail === 'string'
        ? parsed.error.detail
        : '') ||
      (typeof parsed.error === 'string' ? parsed.error : '') ||
      (typeof parsed.message === 'string' ? parsed.message : '')
    detail = candidate.trim()
  }
  if (!detail) detail = body
  return { status, detail: trimErrorTail(detail) }
}

function extractUnreachableHost(text: string): string {
  const match = text.match(/connect probe (?:failed|timeout after \d+s) for ([A-Za-z0-9._:\-[\]]+)/i)
  return match?.[1]?.trim() ?? ''
}

/**
 * 将内核/传输层冒泡的错误文本分类为可行动的中文指引。
 * 原始错误一律不直接上屏；无法分类时返回精简的通用指引。
 */
export function classifyChatError(raw: string): ClassifiedChatError {
  const text = (raw ?? '').toString()
  if (!text.trim()) {
    return {
      kind: 'other',
      message: '消息没有发出去，请稍后重试。',
      action: 'none',
    }
  }
  if (/subscription_sharing_usage_limit_exceeded/i.test(text)) {
    return {
      kind: 'config',
      message:
        'ChatGPT 订阅共享额度已达上限。请前往 ChatGPT「设置 → Usage → App limits」调高限额，或在「设置 → 模型与引擎」切换其他渠道。',
      action: 'settings',
    }
  }
  const http4xx = extractUpstreamHttp4xx(text)
  if (
    http4xx &&
    http4xx.status === 403 &&
    http4xx.detail &&
    http4xx.detail.toLowerCase() !== 'forbidden' &&
    !KEY_OR_AUTH_DETAIL_PATTERNS.some((re) => re.test(http4xx.detail))
  ) {
    return {
      kind: 'config',
      message: `模型渠道拒绝访问（HTTP 403）：${http4xx.detail}`,
      action: 'settings',
    }
  }
  if (CONFIG_PATTERNS.some((re) => re.test(text))) {
    return {
      kind: 'config',
      message: '模型渠道未配置或密钥无效。请前往「设置 → 模型与引擎」检查 API 渠道与密钥。',
      action: 'settings',
    }
  }
  if (http4xx) {
    if (http4xx.status === 429) {
      return {
        kind: 'config',
        message: http4xx.detail
          ? `模型服务触发限流或额度不足：${http4xx.detail}`
          : '模型服务触发限流或额度不足，请稍后重试或切换其他模型渠道。',
        action: 'settings',
      }
    }
    return {
      kind: 'other',
      message: http4xx.detail
        ? `模型请求被拒绝（HTTP ${http4xx.status}）：${http4xx.detail}`
        : `模型请求被拒绝（HTTP ${http4xx.status}），请检查所选模型与渠道协议。`,
      action: 'settings',
    }
  }
  if (NETWORK_PATTERNS.some((re) => re.test(text))) {
    const host = extractUnreachableHost(text)
    return {
      kind: 'network',
      message: host
        ? `无法连接模型服务（${host}）。请检查该端点是否已启动、网络或代理是否可达后重试。`
        : '无法连接模型服务。请检查网络、模型端点地址是否可达后重试。',
      action: 'network',
    }
  }
  return {
    kind: 'other',
    message: `消息没有发出去：${trimErrorTail(text)}`,
    action: 'none',
  }
}

function trimErrorTail(text: string): string {
  const trimmed = text.trim()
  if (trimmed.length <= 120) return trimmed
  return `${trimmed.slice(0, 120)}…`
}
