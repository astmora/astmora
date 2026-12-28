import { useSyncExternalStore } from 'react'

import {
  formatBrowserContextPrompt,
  type BrowserLeaseMode,
  type BrowserPageContext,
  type BrowserTabLease,
} from './browser-collab.ts'
import { resolveSettingsTabTitle } from './settings-tabs.ts'

export type PageRouteKind =
  | 'chat'
  | 'home'
  | 'apps'
  | 'embedded-app'
  | 'projects'
  | 'kanban'
  | 'world'
  | 'files'
  | 'library'
  | 'plugins'
  | 'contacts'
  | 'triggers'
  | 'credentials'
  | 'settings'
  | 'other'

export type EmbeddedWebContext = {
  tabId: string
  cdpTabId?: string
  title: string
  url: string
  viaLan?: boolean
  inCdpMode: boolean
  activeLease: BrowserTabLease | null
  onSwitchToCdp?: () => void
  onLeaseChange?: (lease: BrowserTabLease | null) => void
}

export type PageContextSnapshot = {
  pathname: string
  search: Record<string, unknown>
  routeKind: PageRouteKind
  title: string
  subtitle?: string
  details: Record<string, string>
  embedded: EmbeddedWebContext | null
  updatedAt: number
}

export type PageContextOverride = {
  title?: string
  subtitle?: string
  details?: Record<string, string>
  embedded?: EmbeddedWebContext | null
}

function cleanString(val: unknown): string {
  return typeof val === 'string' ? val.trim() : ''
}

export function normalizePageSearch(raw: unknown): Record<string, unknown> {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return {}
  const out: Record<string, unknown> = {}
  for (const [k, v] of Object.entries(raw as Record<string, unknown>)) {
    if (v !== undefined && v !== null && v !== '') {
      out[k] = v
    }
  }
  return out
}

export function resolveRoutePageContext(
  pathname: string,
  rawSearch: unknown,
  routeDisplayTitle?: string,
): PageContextSnapshot {
  const path = pathname || '/'
  const search = normalizePageSearch(rawSearch)
  const details: Record<string, string> = {}
  let routeKind: PageRouteKind = 'other'
  let title = routeDisplayTitle?.trim() || 'Astmora 工作台'
  let subtitle: string | undefined

  if (path === '/' || path === '') {
    routeKind = 'chat'
    const agent = cleanString(search.agent)
    const windowId = cleanString(search.window)
    const file = cleanString(search.file)
    if (agent) details['当前智能体'] = agent
    if (windowId) details['会话窗口'] = windowId
    if (file) details['聚焦文件'] = file
    title = routeDisplayTitle?.trim() || (agent ? `消息工作台 · ${agent}` : '消息工作台')
    subtitle = file ? `文件：${file}` : agent ? `对话对象：${agent}` : '主对话与协同工作区'
  } else if (path.startsWith('/home')) {
    const agent = cleanString(search.agent)
    const windowId = cleanString(search.window)
    const groupId = cleanString(search.group)
    if (groupId) {
      routeKind = 'chat'
      details['协作群聊'] = groupId
      title = routeDisplayTitle?.trim() || `群聊 ${groupId.slice(0, 8)}`
      subtitle = '多智能体协作群聊'
    } else if (agent) {
      routeKind = 'chat'
      details['当前智能体'] = agent
      if (windowId && windowId !== 'main') details['会话窗口'] = windowId
      title = routeDisplayTitle?.trim() || agent
      subtitle = `独立会话 · ${agent}`
    } else {
      routeKind = 'home'
      title = routeDisplayTitle?.trim() || '指挥台 · 新会话'
      subtitle = '新建对话与多智能体协作入口'
    }
  } else if (path.startsWith('/remote-control')) {
    routeKind = 'other'
    title = routeDisplayTitle?.trim() || '远程控制'
    subtitle = '邀请码直连控机与设备协作'
  } else if (path.startsWith('/ext')) {
    routeKind = 'embedded-app'
    const entryId = cleanString(search.id)
    if (entryId) details['工作台应用'] = entryId
    const fallbackName = entryId.includes(':') ? entryId.slice(entryId.indexOf(':') + 1) : entryId
    title = routeDisplayTitle?.trim() || fallbackName || '工作台应用'
    subtitle = '工作台内嵌应用'
  } else if (path.startsWith('/apps')) {
    routeKind = 'apps'
    title = routeDisplayTitle?.trim() || '应用中心'
    subtitle = '工作台应用、应用商店与启动台'
  } else if (path.startsWith('/library')) {
    routeKind = 'library'
    const tab = cleanString(search.tab)
    if (tab) details['视图'] = tab
    title = routeDisplayTitle?.trim() || '资料库'
    subtitle = '文档、媒体与知识真源'
  } else if (path.startsWith('/files')) {
    routeKind = 'files'
    const filePath = cleanString(search.path)
    const client = cleanString(search.client)
    if (filePath) details['当前路径'] = filePath
    if (client) details['设备端'] = client
    const leaf = filePath ? filePath.split('/').filter(Boolean).pop() : ''
    title = leaf ? `文件 · ${leaf}` : '文件管理'
    subtitle = filePath || '工作区文件浏览'
  } else if (path.startsWith('/projects')) {
    routeKind = 'projects'
    const project = cleanString(search.project)
    const task = cleanString(search.task)
    const section = cleanString(search.section)
    if (project) details['项目'] = project
    if (section) details['子页'] = section
    if (task) details['任务'] = task
    title = project ? `项目 · ${project}` : '项目管理'
    subtitle = section || '研发项目与任务协同'
  } else if (path.startsWith('/kanban')) {
    routeKind = 'kanban'
    const mode = cleanString(search.mode)
    const project = cleanString(search.project)
    const task = cleanString(search.task)
    if (mode) details['视图模式'] = mode
    if (project) details['筛选项目'] = project
    if (task) details['任务'] = task
    if (mode === 'topology') title = '全局看板 · 神经拓扑'
    else if (mode === 'runtime') title = '全局看板 · 全局态势'
    else title = '全局看板'
    subtitle = '多智能体任务与运行态势'
  } else if (path.startsWith('/world')) {
    routeKind = 'world'
    title = routeDisplayTitle?.trim() || '数字世界 · 3D 智能体空间'
    subtitle = '3D 体素多智能体办公空间与实时交互'
  } else if (path.startsWith('/plugins') || path.startsWith('/capabilities')) {
    routeKind = 'plugins'
    const tab = cleanString(search.tab)
    const plugin = cleanString(search.plugin)
    if (tab) details['分类'] = tab
    if (plugin) details['查看能力'] = plugin
    title = plugin ? `能力 · ${plugin}` : '能力中心'
    subtitle = '智能体技能、系统扩展、角色模板与 MCP 能力中心'
  } else if (path.startsWith('/contacts')) {
    routeKind = 'contacts'
    const agent = cleanString(search.agent)
    if (agent) details['智能体'] = agent
    title = agent ? `通讯录 · ${agent}` : '通讯录'
    subtitle = '智能体团队与成员配置'
  } else if (path.startsWith('/triggers')) {
    routeKind = 'triggers'
    title = '触发器'
    subtitle = '定时与外部事件统一编排'
  } else if (path.startsWith('/credentials')) {
    routeKind = 'credentials'
    title = '凭证管理'
    subtitle = '密钥与密码保险库'
  } else if (path.startsWith('/settings') || path.startsWith('/devices')) {
    routeKind = 'settings'
    title = path.startsWith('/devices') ? '设置 · 设备管理' : resolveSettingsTabTitle(search)
    subtitle = '系统与模型环境配置'
  }

  return {
    pathname: path,
    search,
    routeKind,
    title,
    subtitle,
    details,
    embedded: null,
    updatedAt: Date.now(),
  }
}

// ---------------------------------------------------------------------------
// Global reactive PageContext store (route base + active screen overrides)
// ---------------------------------------------------------------------------

let routeBase: PageContextSnapshot = resolveRoutePageContext('/', {})
const overrides = new Map<string, PageContextOverride>()
const listeners = new Set<() => void>()
let mergedSnapshot: PageContextSnapshot = routeBase

function recomputeSnapshot() {
  let next: PageContextSnapshot = {
    ...routeBase,
    details: { ...routeBase.details },
    embedded: routeBase.embedded,
  }
  for (const ov of overrides.values()) {
    if (ov.title !== undefined && ov.title.trim()) {
      next.title = ov.title.trim()
    }
    if (ov.subtitle !== undefined) {
      next.subtitle = ov.subtitle
    }
    if (ov.details) {
      next.details = { ...next.details, ...ov.details }
    }
    if (ov.embedded !== undefined) {
      next.embedded = ov.embedded
    }
  }
  next = { ...next, updatedAt: Date.now() }
  mergedSnapshot = next
  for (const listener of listeners) {
    listener()
  }
}

export function syncRoutePageContext(
  pathname: string,
  search: unknown,
  routeDisplayTitle?: string,
): void {
  const next = resolveRoutePageContext(pathname, search, routeDisplayTitle)
  const samePath = routeBase.pathname === next.pathname
  const sameSearch = JSON.stringify(routeBase.search) === JSON.stringify(next.search)
  const sameTitle = routeBase.title === next.title
  if (samePath && sameSearch && sameTitle) return
  routeBase = next
  recomputeSnapshot()
}

export function registerPageContextOverride(id: string, override: PageContextOverride): () => void {
  const key = id.trim()
  if (!key) return () => {}
  overrides.set(key, override)
  recomputeSnapshot()
  return () => unregisterPageContextOverride(key)
}

export function unregisterPageContextOverride(id: string): void {
  if (overrides.delete(id)) {
    recomputeSnapshot()
  }
}

export function resetPageContextForTests(): void {
  routeBase = resolveRoutePageContext('/', {})
  overrides.clear()
  recomputeSnapshot()
}

export function getActivePageContext(): PageContextSnapshot {
  return mergedSnapshot
}

export function subscribeActivePageContext(listener: () => void): () => void {
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
  }
}

export function useActivePageContext(): PageContextSnapshot {
  return useSyncExternalStore(
    subscribeActivePageContext,
    getActivePageContext,
    getActivePageContext,
  )
}

// ---------------------------------------------------------------------------
// Page-aware quick prompts & AI prompt context formatter
// ---------------------------------------------------------------------------

export function getPageQuickPrompts(ctx: PageContextSnapshot): string[] {
  const titleLower = ctx.title.toLowerCase()
  const urlLower = (ctx.embedded?.url || '').toLowerCase()
  if (
    ctx.embedded &&
    (titleLower.includes('comfy') || urlLower.includes(':8188'))
  ) {
    return [
      '检查当前 ComfyUI 画布节点与本机可用模型',
      '帮我检查当前页面报错或缺失节点',
      '帮我在画布中修改提示词并运行一版对比',
    ]
  }
  if (ctx.embedded) {
    return [
      '总结当前页面要点',
      '排查页面报错 / 异常',
      '协助我操作当前页面完成任务',
    ]
  }
  switch (ctx.routeKind) {
    case 'library':
      return [
        '帮我检索资料库里的最新素材与文档',
        '整理当前资料库里的 AI 创作素材',
        '基于资料库内容生成摘要',
      ]
    case 'files':
      return [
        '总结当前目录下关键文件结构',
        '帮我检查当前打开的文件内容',
        '搜索当前目录中的相关代码或文档',
      ]
    case 'projects':
      return [
        '梳理当前项目的核心进展与待办',
        '帮我拆解下一步开发任务',
        '检查项目近期风险与阻塞项',
      ]
    case 'kanban':
      return [
        '汇总当前运行中任务与阻塞情况',
        '分析待处理任务的优先级排序',
        '帮我定位异常或超时任务',
      ]
    case 'plugins':
      return [
        '检查当前已启用插件与技能状态',
        '推荐适合挂载到工作台的外部工具',
        '帮我排查插件连接异常',
      ]
    default:
      return [
        '结合我当前所在页面给出下一步建议',
        '查看当前运行中的后台任务状态',
        '帮我快速切换到需要的创作或研发工具',
      ]
  }
}

export function formatWorkbenchPagePrompt(opts: {
  question: string
  pageContext: PageContextSnapshot
  browserContext?: BrowserPageContext | null
  leaseMode?: BrowserLeaseMode | null
  includePageContext?: boolean
  includeBrowserErrors?: boolean
}): string {
  const cleanQuestion = opts.question.trim()
  if (opts.includePageContext === false) return cleanQuestion

  const ctx = opts.pageContext
  const metaLines: string[] = [
    `- 当前工作台页面：${ctx.title}`,
    `- 路由路径：${ctx.pathname}`,
  ]
  if (ctx.subtitle) {
    metaLines.push(`- 页面说明：${ctx.subtitle}`)
  }
  for (const [k, v] of Object.entries(ctx.details)) {
    if (v) metaLines.push(`- ${k}：${v}`)
  }

  if (ctx.embedded) {
    if (ctx.embedded.url) metaLines.push(`- 内嵌页面网址：${ctx.embedded.url}`)
    if (ctx.embedded.cdpTabId) metaLines.push(`- 内嵌标签页 ID：${ctx.embedded.cdpTabId}`)
    metaLines.push(
      `- 协作渲染模式：${ctx.embedded.inCdpMode ? 'CDP 协作模式（支持读屏与 browser_control 操作）' : '普通内嵌模式（尚未切到 CDP 模式）'}`,
    )
    if (!opts.browserContext) {
      if (opts.leaseMode === 'read_only') {
        metaLines.push('- 页面授权：已开启【只读读屏授权】')
      } else if (opts.leaseMode === 'interactive') {
        metaLines.push('- 页面授权：已开启【允许操作此页授权】（可直接调用 browser_control 操作该标签页）')
      }
    }
  }

  const workbenchHeader = `### Astmora 工作台当前页面位置\n${metaLines.join('\n')}`

  if (opts.browserContext) {
    const browserFormatted = formatBrowserContextPrompt({
      question: cleanQuestion,
      context: opts.browserContext,
      leaseMode: opts.leaseMode,
      includeErrors: opts.includeBrowserErrors,
    })
    return `${workbenchHeader}\n\n${browserFormatted}`
  }

  return `${workbenchHeader}\n\n### 我的请求\n${cleanQuestion}`
}

export type AgentBindingLike = {
  id: string
  name?: string
  is_hub?: boolean
  plugins?: string[]
  ownedProjects?: string[]
  owned_projects?: string[]
}

export type ResolvedPageAgentBinding = {
  agentId: string
  boundBy?: 'plugin' | 'project' | 'route-agent' | 'preferred' | 'hub'
  reason?: string
}

/**
 * Resolve a stable page-binding key so manual agent switches can be remembered per page context
 * (e.g. `plugin:comfyui-workflow` vs `project:astmora` vs `/library`).
 */
export function pageBindingKey(ctx: PageContextSnapshot): string {
  if (ctx.routeKind === 'embedded-app') {
    const id = cleanString(ctx.search.id)
    if (id) return `ext:${id}`
  }
  if (ctx.routeKind === 'projects' || ctx.routeKind === 'kanban') {
    const project = cleanString(ctx.search.project)
    if (project) return `project:${project}`
  }
  if (ctx.routeKind === 'chat') {
    const group = cleanString(ctx.search.group)
    if (group) return `group:${group}`
    const agent = cleanString(ctx.search.agent)
    if (agent) return `chat:${agent}`
  }
  return `route:${ctx.routeKind}`
}

/**
 * Automatically bind a page to its specialist owner Agent when available:
 * - `/ext?id=plugin:<pluginId>` -> non-hub agent whose `plugins` includes `<pluginId>` (e.g. `comfyui-lead`)
 * - `/projects?project=<slug>` or `/kanban?project=<slug>` -> owner agent whose `ownedProjects` includes `<slug>`
 * - `/` with `?agent=<id>` -> that active chat agent
 * - Fallback: preferred agent -> hub agent -> first agent
 */
export function resolveDefaultAgentForPage(
  ctx: PageContextSnapshot,
  agents: readonly AgentBindingLike[],
  preferredAgentId?: string,
): ResolvedPageAgentBinding | null {
  if (agents.length === 0) return null

  const isHubAgent = (a: AgentBindingLike) =>
    Boolean(a.is_hub) || a.id === 'intelligence-hub' || a.id === 'hub'

  // 1. Embedded navigation plugin page: match dedicated owner agent by plugin id
  if (ctx.routeKind === 'embedded-app') {
    const rawId = cleanString(ctx.search.id)
    const pluginId = rawId.startsWith('plugin:') ? rawId.slice('plugin:'.length).trim() : ''
    if (pluginId) {
      const specialist = agents.find(
        (a) => !isHubAgent(a) && Array.isArray(a.plugins) && a.plugins.includes(pluginId),
      )
      if (specialist) {
        return {
          agentId: specialist.id,
          boundBy: 'plugin',
          reason: `已默认绑定 ${specialist.name || specialist.id}`,
        }
      }
      const anyPluginMatch = agents.find(
        (a) => Array.isArray(a.plugins) && a.plugins.includes(pluginId),
      )
      if (anyPluginMatch) {
        return {
          agentId: anyPluginMatch.id,
          boundBy: 'plugin',
          reason: `已默认绑定 ${anyPluginMatch.name || anyPluginMatch.id}`,
        }
      }
    }
  }

  // 2. Project / Kanban scoped page: match project owner
  if (ctx.routeKind === 'projects' || ctx.routeKind === 'kanban') {
    const slug = cleanString(ctx.search.project).toLowerCase()
    if (slug) {
      const owner = agents.find((a) => {
        if (isHubAgent(a)) return false
        const projects = a.ownedProjects ?? a.owned_projects ?? []
        return projects.some((p) => p.toLowerCase() === slug)
      })
      if (owner) {
        return {
          agentId: owner.id,
          boundBy: 'project',
          reason: `已按项目绑定 ${owner.name || owner.id}`,
        }
      }
    }
  }

  // 3. Main chat route with explicit agent query
  if (ctx.routeKind === 'chat') {
    const activeChatAgent = cleanString(ctx.search.agent)
    if (activeChatAgent && agents.some((a) => a.id === activeChatAgent)) {
      return { agentId: activeChatAgent, boundBy: 'route-agent' }
    }
  }

  // 4. Preferred fallback -> hub -> first available
  const pref = preferredAgentId?.trim()
  if (pref && agents.some((a) => a.id === pref)) {
    return { agentId: pref, boundBy: 'preferred' }
  }
  const hub = agents.find(isHubAgent) ?? agents[0]
  return { agentId: hub.id, boundBy: 'hub' }
}

export type ParsedInjectedPageMessage = {
  pageTitle: string
  contextBlock: string
  userQuestion: string
}

/**
 * Split a persisted user journal message generated by `formatWorkbenchPagePrompt`
 * so chat panes can display a compact collapsible page-context badge + the clean user request.
 */
export function splitInjectedPageContext(rawText: string): ParsedInjectedPageMessage | null {
  const trimmed = rawText.trimStart()
  if (!trimmed.startsWith('### Astmora 工作台当前页面位置')) return null

  const titleMatch = trimmed.match(/-\s*当前工作台页面：([^\n]+)/)
  const pageTitle = titleMatch ? titleMatch[1].trim() : '当前页面'

  for (const marker of ['\n### 我的请求\n', '\n### 我的问题\n']) {
    const idx = trimmed.lastIndexOf(marker)
    if (idx !== -1) {
      return {
        pageTitle,
        contextBlock: trimmed.slice(0, idx).trim(),
        userQuestion: trimmed.slice(idx + marker.length).trim(),
      }
    }
  }
  return null
}
