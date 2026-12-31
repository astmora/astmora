import { normalizeAppsSection, type AppsLaunchpadSection } from './apps-sections.ts'
import { parseSettingsTab, type SettingsTab } from './settings-tabs.ts'

export type PluginWorkspaceTab = 'plugins' | 'market' | 'blueprints' | 'mcp'

export type MessagesRouteSearch = {
  agent: string
  window: string
  file?: string
  line?: number
}

export type HomeRouteSearch = {
  agent?: string
  window?: string
  group?: string
}

export type ContactsRouteSearch = {
  agent: string
}

export type PluginsRouteSearch = {
  tab?: PluginWorkspaceTab
  agent?: string
  name?: string
  plugin?: string
  create?: 'nav' | 'skill' | 'external'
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
  section?: AppsLaunchpadSection
  view?: 'launchpad' | 'store'
  app?: string
  create?: 'app'
}

export type AppRouteSearch = {
  id?: string
  type?: 'web'
}

export type TasksRouteSearch = {
  id?: string
  status?: string
}

export type RouteSearchMap = {
  '/': MessagesRouteSearch
  '/tasks': TasksRouteSearch
  '/apps': AppsRouteSearch
  '/app': AppRouteSearch
  '/contacts': ContactsRouteSearch
  '/credentials': Record<string, never>
  '/triggers': Record<string, never>
  '/plugins': PluginsRouteSearch
  '/library': Record<string, never>
  '/world': Record<string, never>
  '/remote-control': Record<string, never>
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

export function validateHomeSearch(search: Record<string, unknown>): HomeRouteSearch {
  const agent = typeof search.agent === 'string' ? search.agent.trim() : ''
  const window = typeof search.window === 'string' ? search.window.trim() : ''
  const group = typeof search.group === 'string' ? search.group.trim() : ''
  return {
    ...(agent ? { agent } : {}),
    ...(window ? { window } : {}),
    ...(group ? { group } : {}),
  }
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
  const plugin =
    typeof search.plugin === 'string' && /^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$/.test(search.plugin.trim())
      ? search.plugin.trim()
      : ''
  const create =
    search.create === 'nav' || search.create === 'skill' || search.create === 'external'
      ? search.create
      : undefined
  return {
    ...(tab ? { tab } : {}),
    ...(agent ? { agent } : {}),
    ...(name ? { name } : {}),
    ...(plugin ? { plugin } : {}),
    ...(create ? { create } : {}),
  }
}

export function isAppRoutePath(pathname: string): boolean {
  const trimmed = pathname.trim()
  return trimmed === '/app' || trimmed.startsWith('/app/')
}

export function validateAppSearch(search: Record<string, unknown>): AppRouteSearch {
  const id = typeof search.id === 'string' ? search.id.trim() : ''
  if (!id || !/^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$/.test(id)) return {}
  return search.type === 'web' ? { id, type: 'web' } : { id }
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
  const rawSection = typeof search.section === 'string' ? search.section.trim() : ''
  const section =
    rawSection === 'all' ||
    rawSection === 'workbench' ||
    rawSection === 'web' ||
    rawSection === 'local' ||
    rawSection === 'workspace'
      ? normalizeAppsSection(rawSection)
      : undefined
  const view = search.view === 'store' || search.view === 'launchpad' ? search.view : undefined
  const app =
    typeof search.app === 'string' && /^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$/.test(search.app.trim())
      ? search.app.trim()
      : undefined
  const create = search.create === 'app' ? 'app' : undefined
  return {
    ...(typeof search.launch === 'string' && search.launch.trim()
      ? { launch: search.launch.trim() }
      : {}),
    ...(typeof search.group === 'string' && search.group.trim()
      ? { group: search.group.trim() }
      : {}),
    ...(section ? { section } : {}),
    ...(view ? { view } : {}),
    ...(app ? { app } : {}),
    ...(create ? { create } : {}),
  }
}

export function validateTasksSearch(search: Record<string, unknown>): TasksRouteSearch {
  const id = typeof search.id === 'string' && search.id.trim() ? search.id.trim() : undefined
  const status =
    typeof search.status === 'string' && search.status.trim() ? search.status.trim() : undefined
  return {
    ...(id ? { id } : {}),
    ...(status ? { status } : {}),
  }
}

export function resolveKeepAliveRouteKey(pathname: string): KeepAliveRouteKey | null {
  const trimmed = pathname.trim()
  if (trimmed === '' || trimmed === '/') return '/'
  if (trimmed === '/tasks' || trimmed.startsWith('/tasks/')) return '/tasks'
  if (trimmed === '/apps' || trimmed.startsWith('/apps/')) return '/apps'
  if (isAppRoutePath(trimmed)) return '/app'
  if (trimmed === '/contacts' || trimmed.startsWith('/contacts/')) return '/contacts'
  if (trimmed === '/credentials' || trimmed.startsWith('/credentials/')) return '/credentials'
  if (trimmed === '/triggers' || trimmed.startsWith('/triggers/')) return '/triggers'
  if (
    trimmed === '/plugins' ||
    trimmed.startsWith('/plugins/') ||
    trimmed === '/capabilities' ||
    trimmed.startsWith('/capabilities/')
  ) {
    return '/plugins'
  }
  if (trimmed === '/library' || trimmed.startsWith('/library/')) return '/library'
  if (trimmed === '/world' || trimmed.startsWith('/world/')) return '/world'
  if (trimmed === '/remote-control' || trimmed.startsWith('/remote-control/')) return '/remote-control'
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
    case '/tasks':
      return validateTasksSearch(record) as RouteSearchMap[K]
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
    case '/app':
      return validateAppSearch(record) as RouteSearchMap[K]
    default:
      return {} as RouteSearchMap[K]
  }
}
