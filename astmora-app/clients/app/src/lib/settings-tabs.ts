export type SettingsTab =
  | 'devices'
  | 'billing'
  | 'network'
  | 'host'
  | 'channels'
  | 'models'
  | 'security'
  | 'general'
  | 'advanced'
  | 'about'

export const DEFAULT_SETTINGS_TAB: SettingsTab = 'devices'

export const SETTINGS_TAB_LABELS: Record<SettingsTab, string> = {
  devices: '设备管理',
  billing: '订阅与方案',
  network: '网络管理',
  host: '访问与存储',
  channels: '消息通道',
  models: '模型与引擎',
  security: '安全与凭证',
  general: '外观与扩展',
  advanced: '高级配置',
  about: '关于',
}

export function parseSettingsTab(value: unknown): SettingsTab | undefined {
  if (
    value === 'devices' ||
    value === 'billing' ||
    value === 'network' ||
    value === 'host' ||
    value === 'channels' ||
    value === 'models' ||
    value === 'security' ||
    value === 'general' ||
    value === 'advanced' ||
    value === 'about'
  ) {
    return value
  }
  return undefined
}

export function resolveSettingsTabTitle(search: Record<string, unknown>): string {
  const tab = parseSettingsTab(search.tab)
  return tab ? `设置 · ${SETTINGS_TAB_LABELS[tab]}` : '设置'
}

export function isLegacyDevicesRoutePath(path: string): boolean {
  const clean = path.trim().replace(/\/+$/, '')
  return clean === '/devices' || clean === '/settings?tab=devices'
}

export function migrateStoredTabLocation(
  pathname: string,
  search: Record<string, unknown>,
): { pathname: string; search: Record<string, unknown> } {
  const clean = pathname.trim().replace(/\/+$/, '')
  if (clean === '/devices') {
    return {
      pathname: '/settings',
      search: { ...search, tab: 'devices' },
    }
  }
  if (clean === '/home' || clean.startsWith('/home/')) {
    const group = typeof search.group === 'string' ? search.group.trim() : ''
    if (group) {
      return {
        pathname: '/',
        search: { agent: `group:${group}` },
      }
    }
    const agent = typeof search.agent === 'string' ? search.agent.trim() : ''
    const rawWin = typeof search.window === 'string' ? search.window.trim() : ''
    const win = rawWin && rawWin !== 'main' && rawWin !== `user:${agent}` ? rawWin : ''
    const nextSearch: Record<string, unknown> = {}
    if (agent) nextSearch.agent = agent
    if (win) nextSearch.window = win
    return {
      pathname: '/',
      search: nextSearch,
    }
  }
  return { pathname, search }
}
