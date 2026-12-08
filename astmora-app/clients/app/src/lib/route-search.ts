import { parseSettingsTab, type SettingsTab } from './settings-tabs.ts'

export type PluginWorkspaceTab = 'plugins' | 'market' | 'blueprints' | 'mcp'
export type KanbanMode = 'topology' | 'board' | 'list' | 'runtime'

export type MessagesRouteSearch = {
  agent: string
  window: string
  file?: string
  line?: number
}

export type ContactsRouteSearch = {
  agent: string
}

export type PluginsRouteSearch = {
  tab?: PluginWorkspaceTab
  agent?: string
  name?: string
}

export type SettingsRouteSearch = {
  tab?: SettingsTab
}

export type FilesRouteSearch = {
  path: string
  client: string
  line?: number
}

export type AppsRouteSearch = {
  launch?: string
  group?: string
}

export type ProjectsRouteSearch = {
  workspace?: string
  project?: string
  view?: string
  task?: string
  section?: string
}

export type KanbanRouteSearch = {
  mode?: KanbanMode
  project?: string
  task?: string
}

export type RouteSearchMap = {
  '/': MessagesRouteSearch
  '/home': Record<string, never>
  '/apps': AppsRouteSearch
  '/contacts': ContactsRouteSearch
  '/credentials': Record<string, never>
  '/plugins': PluginsRouteSearch
  '/library': Record<string, never>
  '/kanban': KanbanRouteSearch
  '/projects': ProjectsRouteSearch
  '/settings': SettingsRouteSearch
  '/files': FilesRouteSearch
}

export type KeepAliveRouteKey = keyof RouteSearchMap

function parsePositiveInt(raw: unknown): number | undefined {
  const num =
    typeof raw === 'number'
      ? raw
      : typeof raw === 'string' && /^\d+$/.test(raw)
        ? Number(raw)
        : 0
  return Number.isInteger(num) && num > 0 ? num : undefined
}

function sanitizeRelativePath(raw: unknown): string {
  if (typeof raw !== 'string') return ''
  return raw
    .split('/')
    .filter((part) => part && part !== '.' && part !== '..')
    .join('/')
}

function parseContactAgent(value: unknown): string {
  if (typeof value !== 'string') return ''
  const id = value.trim()
  if (!id || id.length > 128 || !/^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(id)) return ''
  return id
}

function parseSkillAgent(value: unknown): string {
  return typeof value === 'string' && /^[A-Za-z0-9_-]{1,128}$/.test(value) ? value : ''
}

function parseSkillQueryName(value: unknown): string {
  if (typeof value !== 'string') return ''
  const name = value.trim()
  if (
    !name ||
    name.length > 200 ||
    name.startsWith('/') ||
    name.endsWith('/') ||
    name.includes('\\') ||
    name.includes('\0')
  ) {
    return ''
  }
  if (name.split('/').some((part) => !part || part === '.' || part === '..')) return ''
  return name
}

function parsePluginTab(value: unknown): PluginWorkspaceTab | undefined {
  if (value === 'plugins' || value === 'market' || value === 'blueprints' || value === 'mcp') {
    return value
  }
  return undefined
}

export function validateMessagesSearch(search: Record<string, unknown>): MessagesRouteSearch {
  const rawFile = sanitizeRelativePath(search.file)
  const line = parsePositiveInt(search.line)
  return {
    agent: typeof search.agent === 'string' ? search.agent : '',
    window: typeof search.window === 'string' ? search.window : '',
    ...(rawFile ? { file: rawFile } : {}),
    ...(rawFile && line ? { line } : {}),
  }
}

export function validateContactsSearch(search: Record<string, unknown>): ContactsRouteSearch {
  return {
    agent: parseContactAgent(search.agent),
  }
}

export function validatePluginsSearch(search: Record<string, unknown>): PluginsRouteSearch {
  const tab = parsePluginTab(search.tab)
  const agent = parseSkillAgent(search.agent)
  const name = parseSkillQueryName(search.name)
  return {
    ...(tab ? { tab } : {}),
    ...(agent ? { agent } : {}),
    ...(name ? { name } : {}),
  }
}

export function validateSettingsSearch(search: Record<string, unknown>): SettingsRouteSearch {
  const tab = parseSettingsTab(search.tab)
  return tab ? { tab } : {}
}

export function validateFilesSearch(search: Record<string, unknown>): FilesRouteSearch {
  const line = parsePositiveInt(search.line)
  return {
    path: sanitizeRelativePath(search.path),
    client:
      typeof search.client === 'string' && /^[A-Za-z0-9_.:-]{1,120}$/.test(search.client)
        ? search.client
        : '',
    ...(line ? { line } : {}),
  }
}

export function validateAppsSearch(search: Record<string, unknown>): AppsRouteSearch {
  return {
    ...(typeof search.launch === 'string' && search.launch.trim()
      ? { launch: search.launch.trim() }
      : {}),
    ...(typeof search.group === 'string' && search.group.trim()
      ? { group: search.group.trim() }
      : {}),
  }
}

export function validateProjectsSearch(search: Record<string, unknown>): ProjectsRouteSearch {
  return {
    ...(typeof search.workspace === 'string' && search.workspace
      ? { workspace: search.workspace }
      : {}),
    ...(typeof search.project === 'string' && search.project ? { project: search.project } : {}),
    ...(typeof search.view === 'string' && search.view ? { view: search.view } : {}),
    ...(typeof search.task === 'string' && search.task ? { task: search.task } : {}),
    ...(typeof search.section === 'string' && search.section ? { section: search.section } : {}),
  }
}

export function validateKanbanSearch(search: Record<string, unknown>): KanbanRouteSearch {
  const mode =
    search.mode === 'topology' ||
    search.mode === 'board' ||
    search.mode === 'list' ||
    search.mode === 'runtime'
      ? search.mode
      : undefined
  const project = typeof search.project === 'string' ? search.project.trim() : ''
  const task = typeof search.task === 'string' ? search.task.trim() : ''
  return {
    ...(mode ? { mode } : {}),
    ...(project ? { project } : {}),
    ...(task ? { task } : {}),
  }
}

export function resolveKeepAliveRouteKey(pathname: string): KeepAliveRouteKey | null {
  const trimmed = pathname.trim()
  if (trimmed === '' || trimmed === '/') return '/'
  if (trimmed === '/home' || trimmed.startsWith('/home/')) return '/home'
  if (trimmed === '/apps' || trimmed.startsWith('/apps/')) return '/apps'
  if (trimmed === '/contacts' || trimmed.startsWith('/contacts/')) return '/contacts'
  if (trimmed === '/credentials' || trimmed.startsWith('/credentials/')) return '/credentials'
  if (trimmed === '/plugins' || trimmed.startsWith('/plugins/')) return '/plugins'
  if (trimmed === '/library' || trimmed.startsWith('/library/')) return '/library'
  if (trimmed === '/kanban' || trimmed.startsWith('/kanban/')) return '/kanban'
  if (trimmed === '/projects' || trimmed.startsWith('/projects/')) return '/projects'
  if (trimmed === '/settings' || trimmed.startsWith('/settings/')) return '/settings'
  if (trimmed === '/files' || trimmed.startsWith('/files/')) return '/files'
  return null
}

export function validateRouteSearchForKey<K extends KeepAliveRouteKey>(
  routeKey: K,
  raw: unknown,
): RouteSearchMap[K] {
  const record =
    raw && typeof raw === 'object' && !Array.isArray(raw) ? (raw as Record<string, unknown>) : {}
  switch (routeKey) {
    case '/':
      return validateMessagesSearch(record) as RouteSearchMap[K]
    case '/contacts':
      return validateContactsSearch(record) as RouteSearchMap[K]
    case '/plugins':
      return validatePluginsSearch(record) as RouteSearchMap[K]
    case '/settings':
      return validateSettingsSearch(record) as RouteSearchMap[K]
    case '/files':
      return validateFilesSearch(record) as RouteSearchMap[K]
    case '/apps':
      return validateAppsSearch(record) as RouteSearchMap[K]
    case '/kanban':
      return validateKanbanSearch(record) as RouteSearchMap[K]
    case '/projects':
      return validateProjectsSearch(record) as RouteSearchMap[K]
    default:
      return {} as RouteSearchMap[K]
  }
}
