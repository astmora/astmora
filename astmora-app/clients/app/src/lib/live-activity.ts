const SENSITIVE_KEY_FRAGMENTS = [
  'password',
  'passwd',
  'secret',
  'token',
  'api_key',
  'apikey',
  'authorization',
  'cookie',
  'private_key',
  'credential',
]

const SEARCH_TOOL_NAMES = new Set([
  'web_search',
  'search_web',
  'search',
  'grep',
  'grep_search',
  'ripgrep',
  'rg',
  'glob',
  'find',
  'find_files',
  'find_by_name',
  'file_search',
  'code_search',
  'knowledge_search',
  'memory_search',
  'semantic_search',
  'symbol_search',
  'search_files',
  'list_files',
])

const NON_TOOL_TITLES = new Set([
  '正在思考',
  '思考已完成',
  '思考',
  'thinking',
  '插队纠偏',
  '循环预警',
  '循环熔断',
  '正在处理',
])

function isThinkingStepTitle(title: string): boolean {
  const name = title.trim().toLowerCase()
  return (
    name === '正在思考' ||
    name === '思考已完成' ||
    name === '思考' ||
    name === 'thinking' ||
    name.startsWith('think')
  )
}

export type LiveToolActivitySummary = {
  searchCount: number
  toolCount: number
  latestToolName?: string
  latestToolPreview?: string
}

function normalizedToolKey(rawName?: string): string {
  let key = (rawName ?? '').trim().toLowerCase()
  if (!key) return ''
  if (key.startsWith('default_api:')) key = key.slice('default_api:'.length)
  if (key.startsWith('mcp__')) {
    const rest = key.slice('mcp__'.length)
    const idx = rest.indexOf('__')
    if (idx >= 0) key = rest.slice(idx + 2)
  }
  if (key.startsWith('system_')) key = key.slice('system_'.length)
  return key
}

export function isSearchToolName(rawName?: string): boolean {
  const key = normalizedToolKey(rawName)
  if (!key || key.includes('replace')) return false
  return (
    SEARCH_TOOL_NAMES.has(key) ||
    key.includes('search') ||
    key.includes('grep') ||
    key.includes('glob')
  )
}

function isSensitiveKey(key: string): boolean {
  const lower = key.toLowerCase()
  return SENSITIVE_KEY_FRAGMENTS.some((frag) => lower.includes(frag))
}

function redactSensitiveArgs(value: unknown, depth = 0): unknown {
  if (depth >= 4 || value === null || value === undefined) return value
  if (Array.isArray(value)) {
    return value.slice(0, 16).map((item) => redactSensitiveArgs(item, depth + 1))
  }
  if (typeof value === 'object') {
    const out: Record<string, unknown> = {}
    for (const [k, v] of Object.entries(value as Record<string, unknown>)) {
      out[k] = isSensitiveKey(k) ? '***' : redactSensitiveArgs(v, depth + 1)
    }
    return out
  }
  return value
}

function truncateText(text: string, maxChars: number): string {
  if (maxChars <= 0) return ''
  const chars = Array.from(text)
  if (chars.length <= maxChars) return text
  return `${chars.slice(0, maxChars).join('')}…`
}

export function formatLiveToolPreview(
  rawName?: string,
  args?: unknown,
  fallbackDetail?: string,
  maxChars = 160,
): string {
  const tool = (rawName ?? '').trim()
  const detail = (fallbackDetail ?? '').replace(/\s+/g, ' ').trim()
  if (!tool) return detail ? truncateText(detail, maxChars) : ''

  let argsText = ''
  if (args !== undefined && args !== null) {
    if (typeof args === 'string') {
      const trimmed = args.trim()
      if (trimmed && trimmed !== '{}') {
        try {
          const parsed: unknown = JSON.parse(trimmed)
          argsText = JSON.stringify(redactSensitiveArgs(parsed))
        } catch {
          argsText = trimmed
        }
      }
    } else if (typeof args === 'object') {
      const isEmptyObj = !Array.isArray(args) && Object.keys(args as object).length === 0
      if (!isEmptyObj) {
        try {
          argsText = JSON.stringify(redactSensitiveArgs(args))
        } catch {
          argsText = ''
        }
      }
    } else {
      argsText = String(args)
    }
  }

  let combined = tool
  if (argsText) {
    combined = `${tool} ${argsText.replace(/[\r\n\t]+/g, ' ')}`
  } else if (detail && detail !== tool) {
    combined = `${tool} ${detail}`
  }
  return truncateText(combined, maxChars)
}

export function formatLiveToolHeadline(
  searchCount: number,
  toolCount: number,
  options?: { compact?: boolean; suffix?: string },
): string {
  const s = Math.max(0, Math.floor(searchCount))
  const t = Math.max(0, Math.floor(toolCount))
  let base = ''
  if (s > 0 && t > 0) {
    base = options?.compact
      ? `正在进行 ${s} 次搜索 · 使用 ${t} 个工具`
      : `正在进行 ${s} 次搜索 和 正在使用 ${t} 个工具`
  } else if (s > 0) {
    base = `正在进行 ${s} 次搜索`
  } else if (t > 0) {
    base = `正在使用 ${t} 个工具`
  }
  if (!base) return ''
  const suffix = options?.suffix?.trim()
  return suffix ? `${base} · ${suffix}` : base
}

export function formatCompletedToolSummary(searchCount: number, toolCount: number): string {
  const s = Math.max(0, Math.floor(searchCount))
  const t = Math.max(0, Math.floor(toolCount))
  if (s > 0 && t > 0) return `已完成 ${s} 次搜索 · ${t} 个工具`
  if (s > 0) return `已完成 ${s} 次搜索`
  if (t > 0) return `已使用 ${t} 个工具`
  return ''
}

function inferToolFromBody(body?: string): { toolName?: string; preview?: string } {
  if (!body) return {}
  const lines = body.split('\n')
  const first = (lines[0] ?? '').trim()
  if (!first || !/^[A-Za-z_][A-Za-z0-9_.:-]{0,63}$/.test(first)) return {}
  const second = (lines[1] ?? '').trim()
  if (second && (second.startsWith('{') || second.startsWith('['))) {
    return {
      toolName: first,
      preview: formatLiveToolPreview(first, second),
    }
  }
  return { toolName: first }
}

export function summarizeStepsActivity(
  steps: ReadonlyArray<{
    title: string
    summary?: string
    body?: string
    toolName?: string
    toolPreview?: string
    tone?: string
  }>,
): LiveToolActivitySummary {
  let searchCount = 0
  let toolCount = 0
  let latestToolName: string | undefined
  let latestToolPreview: string | undefined

  for (const step of steps) {
    if (
      step.tone === 'steer' ||
      step.tone === 'warning' ||
      isThinkingStepTitle(step.title) ||
      NON_TOOL_TITLES.has(step.title.trim())
    ) {
      continue
    }
    const inferred = inferToolFromBody(step.body)
    const toolName = step.toolName?.trim() || inferred.toolName || step.title.trim()
    if (!toolName) continue
    if (isSearchToolName(toolName)) {
      searchCount += 1
    } else {
      toolCount += 1
    }
    latestToolName = toolName
    const preview =
      step.toolPreview?.trim() ||
      inferred.preview ||
      formatLiveToolPreview(toolName, undefined, step.summary)
    if (preview) latestToolPreview = preview
  }

  return {
    searchCount,
    toolCount,
    latestToolName,
    latestToolPreview,
  }
}

const TOOL_LABELS: Record<string, string> = {
  web_search: '正在联网搜索',
  web_fetch: '正在读取网页',
  phone: '正在操作手机',
  knowledge_search: '正在检索资料库',
  knowledge_read: '正在读取资料库',
  knowledge_upsert: '正在更新记忆档案',
  schedule: '正在设置定时提醒',
  shell: '正在运行脚本命令',
  bash: '正在运行终端命令',
  apply_patch: '正在应用代码补丁',
  glob: '正在匹配文件路径',
  grep: '正在检索文件内容',
  read: '正在读取文件',
  read_file: '正在读取文件',
  write: '正在写入文件',
  write_file: '正在写入文件',
  edit: '正在修改文件',
  edit_file: '正在修改文件',
  list: '正在查看目录',
  search: '正在检索代码',
  window_open: '正在派发子任务',
  inbox: '正在同步任务进度',
  reach_user: '正在整理交付消息',
  browser_open: '正在打开浏览器',
  browser_snapshot: '正在读取页面无障碍树',
  browser_screenshot: '正在截取浏览器画面',
  browser_click: '正在点击网页元素',
  browser_fill: '正在填写网页表单',
  browser_type: '正在输入网页文本',
  browser_key: '正在发送网页按键',
  browser_hover: '正在悬停网页元素',
  browser_select: '正在选择下拉选项',
  browser_upload: '正在上传工作区文件',
  browser_scroll: '正在滚动网页',
  browser_wait: '正在等待页面就绪',
  browser_console: '正在检查浏览器控制台',
  browser_network: '正在检查网络请求',
  browser_evaluate: '正在执行页面脚本',
  browser_tabs: '正在管理浏览器标签页',
  browser_navigate: '正在导航浏览历史',
  browser_resize: '正在调整浏览器视口',
  browser_request_human: '正在等待人工接管浏览器',
  pulse_rest: '正在整理巡检状态',
}

export function describeLiveTool(rawName?: string): string {
  if (!rawName) return '后台处理中'
  const cleaned = rawName.replace(/^system_/, '').trim().toLowerCase()
  return TOOL_LABELS[cleaned] ?? `正在执行 ${cleaned}`
}
