export const APPS_DESKTOP_RENDER_MODE_KEY = 'astmora.apps.desktopRenderMode.v1'
export const APPS_COLLAB_AGENT_KEY = 'astmora.apps.collabAgentId.v1'

export type AppsDesktopRenderMode = 'native' | 'cdp'

export type BrowserActionRect = {
  x: number
  y: number
  width: number
  height: number
}

export type BrowserAgentActionEvent = {
  seq: number
  agent_id: string
  action: string
  label: string
  x?: number
  y?: number
  rect?: BrowserActionRect
  risk_level: 'normal' | 'high' | string
  status: 'running' | 'awaiting_approval' | 'approved' | 'rejected' | 'done' | string
  approval_id?: string
  target_text?: string
  ts_ms: number
}

export type BrowserLeaseMode = 'read_only' | 'interactive'

export type BrowserTabLease = {
  lease_id: string
  grantee_agent_id: string
  source_profile: string
  target_tab_id?: string | null
  mode: BrowserLeaseMode
  require_high_risk_approval: boolean
  created_at_ms: number
  expires_at_ms: number
  tab_title: string
  tab_url: string
}

export type BrowserPageContext = {
  ok: boolean
  agent_id: string
  tab_id?: string | null
  url: string
  title: string
  selection: string
  text: string
  snapshot?: {
    url?: string
    title?: string
    interactive?: Array<{
      role?: string
      tag?: string
      label?: string
      selector?: string
    }>
  } | null
  console_errors: Array<{
    level?: string
    text?: string
    url?: string
    line?: number | null
  }>
  network_failures: Array<{
    method?: string
    status?: number | null
    url?: string
    error?: string
  }>
  telemetry?: {
    consoleErrors?: number
    consoleWarnings?: number
    networkFailed?: number
  }
  screenshot?: {
    mime_type: string
    data_base64: string
  } | null
}

type StorageReaderLike = Pick<Storage, 'getItem'>
type StorageWriterLike = Pick<Storage, 'setItem'>

function getDefaultLocalStorage(): Storage | null {
  if (typeof window === 'undefined') return null
  try {
    return window.localStorage
  } catch {
    return null
  }
}

export function readAppsDesktopRenderMode(
  storage: StorageReaderLike | null = getDefaultLocalStorage(),
): AppsDesktopRenderMode {
  if (!storage) return 'native'
  try {
    return storage.getItem(APPS_DESKTOP_RENDER_MODE_KEY) === 'cdp' ? 'cdp' : 'native'
  } catch {
    return 'native'
  }
}

export function writeAppsDesktopRenderMode(
  mode: AppsDesktopRenderMode,
  storage: StorageWriterLike | null = getDefaultLocalStorage(),
): void {
  if (!storage) return
  try {
    storage.setItem(APPS_DESKTOP_RENDER_MODE_KEY, mode)
  } catch {
    // Ignore storage quota or privacy restrictions.
  }
}

export function readPreferredCollabAgentId(
  storage: StorageReaderLike | null = getDefaultLocalStorage(),
): string {
  if (!storage) return ''
  try {
    return storage.getItem(APPS_COLLAB_AGENT_KEY)?.trim() ?? ''
  } catch {
    return ''
  }
}

export function writePreferredCollabAgentId(
  agentId: string,
  storage: StorageWriterLike | null = getDefaultLocalStorage(),
): void {
  if (!storage) return
  try {
    storage.setItem(APPS_COLLAB_AGENT_KEY, agentId.trim())
  } catch {
    // Ignore storage quota or privacy restrictions.
  }
}

function clampPercent(value: number): number {
  return Math.max(0, Math.min(100, Math.round(value * 100) / 100))
}

export function projectViewportPointToPercent(
  x: number | undefined,
  y: number | undefined,
  viewport: { width: number; height: number },
): { leftPct: number; topPct: number } | null {
  if (
    typeof x !== 'number' ||
    typeof y !== 'number' ||
    !Number.isFinite(x) ||
    !Number.isFinite(y) ||
    !Number.isFinite(viewport.width) ||
    !Number.isFinite(viewport.height) ||
    viewport.width <= 0 ||
    viewport.height <= 0
  ) {
    return null
  }
  return {
    leftPct: clampPercent((x / viewport.width) * 100),
    topPct: clampPercent((y / viewport.height) * 100),
  }
}

export function projectViewportRectToPercent(
  rect: BrowserActionRect | undefined | null,
  viewport: { width: number; height: number },
): { leftPct: number; topPct: number; widthPct: number; heightPct: number } | null {
  if (
    !rect ||
    !Number.isFinite(rect.x) ||
    !Number.isFinite(rect.y) ||
    !Number.isFinite(rect.width) ||
    !Number.isFinite(rect.height) ||
    rect.width <= 0 ||
    rect.height <= 0 ||
    !Number.isFinite(viewport.width) ||
    !Number.isFinite(viewport.height) ||
    viewport.width <= 0 ||
    viewport.height <= 0
  ) {
    return null
  }
  const leftPct = clampPercent((rect.x / viewport.width) * 100)
  const topPct = clampPercent((rect.y / viewport.height) * 100)
  const rawRightPct = clampPercent(((rect.x + rect.width) / viewport.width) * 100)
  const rawBottomPct = clampPercent(((rect.y + rect.height) / viewport.height) * 100)
  return {
    leftPct,
    topPct,
    widthPct: Math.max(0.4, Math.round((rawRightPct - leftPct) * 100) / 100),
    heightPct: Math.max(0.4, Math.round((rawBottomPct - topPct) * 100) / 100),
  }
}

export function mergeActionTrail(
  prev: BrowserAgentActionEvent[],
  next: BrowserAgentActionEvent,
  maxItems = 5,
): BrowserAgentActionEvent[] {
  const limit = Math.max(1, maxItems)
  const filtered = prev.filter((item) => {
    if (next.approval_id && item.approval_id === next.approval_id) return false
    if (item.seq === next.seq && next.seq > 0) return false
    return true
  })
  return [next, ...filtered].slice(0, limit)
}

export function formatLeaseRemaining(expiresAtMs: number, nowMs = Date.now()): string {
  const diffSec = Math.floor((expiresAtMs - nowMs) / 1000)
  if (diffSec <= 10) return '即将到期'
  if (diffSec < 60) return `${diffSec} 秒`
  const mins = Math.floor(diffSec / 60)
  const secs = diffSec % 60
  return secs > 0 ? `${mins} 分 ${secs} 秒` : `${mins} 分钟`
}

export function shouldHandleHudApprovalShortcut(
  activeElement: {
    tagName?: string
    isContentEditable?: boolean
    getAttribute?: (name: string) => string | null
  } | null,
): boolean {
  if (!activeElement) return true
  if (activeElement.isContentEditable) return false
  const tag = (activeElement.tagName || '').toUpperCase()
  if (tag === 'INPUT' || tag === 'SELECT') return false
  if (tag === 'TEXTAREA') {
    // Allow shortcuts when focus sits inside AppCdpStage's hidden IME proxy textarea
    return activeElement.getAttribute?.('aria-hidden') === 'true'
  }
  return true
}

export function formatBrowserContextPrompt(opts: {
  question: string
  context?: BrowserPageContext | null
  leaseMode?: BrowserLeaseMode | null
  includeErrors?: boolean
}): string {
  const cleanQuestion = opts.question.trim()
  const ctx = opts.context
  if (!ctx) return cleanQuestion

  const sections: string[] = []
  sections.push('以下是我在 Astmora 内置浏览器「应用」页中正在查看的页面上下文，请结合这些信息回答或协助我：')

  const metaLines: string[] = []
  if (ctx.title) metaLines.push(`- 页面标题：${ctx.title}`)
  if (ctx.url) metaLines.push(`- 当前网址：${ctx.url}`)
  if (ctx.tab_id) metaLines.push(`- 标签页 ID：${ctx.tab_id}`)
  if (opts.leaseMode === 'read_only') {
    metaLines.push(
      '- 登录态借用授权：已开启【只读读屏授权】（可使用 browser_control snapshot/screenshot/logs/inspect 进一步查看此页，禁止点击或输入）',
    )
  } else if (opts.leaseMode === 'interactive') {
    metaLines.push(
      '- 登录态借用授权：已开启【允许操作此页授权】（如需替我操作，可直接调用 browser_control 自动定位到此已登录标签页，无需再次登录）',
    )
  }
  sections.push(metaLines.join('\n'))

  if (ctx.selection) {
    sections.push(`### 用户当前选中文本\n${ctx.selection}`)
  }

  if (ctx.text) {
    sections.push(`### 页面可见正文摘要\n${ctx.text}`)
  }

  if (opts.includeErrors !== false) {
    const errLines: string[] = []
    for (const c of (ctx.console_errors || []).slice(0, 8)) {
      const loc = c.url ? ` (${c.url}${c.line ? `:${c.line}` : ''})` : ''
      errLines.push(`- [console:${c.level || 'error'}] ${(c.text || '').slice(0, 240)}${loc}`)
    }
    for (const n of (ctx.network_failures || []).slice(0, 8)) {
      errLines.push(
        `- [network:${n.method || 'REQ'} ${n.status ?? 'ERR'}] ${(n.url || '').slice(0, 200)} ${n.error || ''}`.trim(),
      )
    }
    if (errLines.length > 0) {
      sections.push(`### Console / Network 异常\n${errLines.join('\n')}`)
    }
  }

  if (Array.isArray(ctx.snapshot?.interactive) && ctx.snapshot.interactive.length > 0) {
    const controls = ctx.snapshot.interactive
      .slice(0, 18)
      .map((el) => `- [${el.role || el.tag || 'el'}] ${el.label || '(无文本)'} -> ${el.selector || ''}`)
    sections.push(`### 页面主要交互元素（摘录）\n${controls.join('\n')}`)
  }

  if (cleanQuestion) {
    sections.push(`### 我的问题 / 指令\n${cleanQuestion}`)
  }

  return sections.join('\n\n')
}
