/**
 * Pure, plugin-agnostic contribution-point collectors & workbench event contracts.
 * Zero plugin-specific hardcoding: every command, slash command, workbench panel,
 * status bar pill, and composer action is driven declaratively from plugin manifests.
 */

export type PluginContributionActionSpec = {
  type: string
  target?: string
  prompt?: string
  submit?: boolean
  event_type?: string
  method?: string
  params?: Record<string, unknown>
  url?: string
}

export type PluginContributionRecordLike = {
  manifest: {
    id: string
    name: string
    version?: string
    icon?: string
    contributes?: {
      commands?: Array<{
        id: string
        title: string
        category?: string
        description?: string
        icon?: string
        shortcut?: string
        action: PluginContributionActionSpec
      }>
      slash_commands?: Array<{
        name: string
        title: string
        description: string
        arg_hint?: string
        action: PluginContributionActionSpec
      }>
      workbench_panels?: Array<{
        id: string
        title: string
        icon?: string
        ui_module?: string
        html_entry?: string
        url?: string
        bridge_scopes?: string[]
        default_width?: number
      }>
      status_bar?: Array<{
        id: string
        side?: string
        priority?: number
        label: string
        title?: string
        badge?: string
        tone?: string
        command?: string
      }>
      composer_actions?: Array<{
        id: string
        label: string
        title?: string
        icon?: string
        command?: string
        action?: PluginContributionActionSpec
      }>
    }
  }
  status: {
    enabled: boolean
    nav_entry?: {
      url?: string
      ui_module?: string
      html_entry?: string
      open_mode?: string
    }
  }
}

export type ResolvedPluginCommand = {
  key: string
  pluginId: string
  pluginName: string
  id: string
  title: string
  category: string
  description: string
  icon: string
  shortcut?: string
  action: PluginContributionActionSpec
}

export type ResolvedPluginSlashCommand = {
  key: string
  pluginId: string
  pluginName: string
  name: string
  cmd: string
  title: string
  description: string
  argHint?: string
  action: PluginContributionActionSpec
}

export type ResolvedPluginWorkbenchPanel = {
  tabId: `plugin:${string}:${string}`
  pluginId: string
  pluginName: string
  pluginVersion: string
  panelId: string
  title: string
  icon: string
  uiModule?: string
  htmlEntry?: string
  url?: string
  bridgeScopes: string[]
  defaultWidth?: number
}

export type ResolvedPluginStatusBarItem = {
  slotId: string
  pluginId: string
  pluginName: string
  id: string
  side: 'left' | 'right'
  priority: number
  label: string
  title: string
  badge?: string
  tone: 'default' | 'brand' | 'ok' | 'warn' | 'danger'
  command?: string
}

export type ResolvedPluginComposerAction = {
  key: string
  pluginId: string
  pluginName: string
  id: string
  label: string
  title: string
  icon: string
  command?: string
  action?: PluginContributionActionSpec
}

export const PLUGIN_OPEN_PANEL_EVENT = 'astmora:plugin-open-panel'
export const PLUGIN_CHAT_COMPOSE_EVENT = 'astmora:plugin-chat-compose'
export const PLUGIN_TOAST_EVENT = 'astmora:plugin-toast'

export function makeWorkbenchPluginTabId(
  pluginId: string,
  panelId: string,
): `plugin:${string}:${string}` {
  return `plugin:${pluginId}:${panelId}`
}

export function parseWorkbenchPluginTabId(
  tabId: string,
): { pluginId: string; panelId: string } | null {
  if (!tabId.startsWith('plugin:')) return null
  const rest = tabId.slice('plugin:'.length)
  const sep = rest.indexOf(':')
  if (sep <= 0 || sep >= rest.length - 1) return null
  return {
    pluginId: rest.slice(0, sep),
    panelId: rest.slice(sep + 1),
  }
}

export function isWorkbenchPluginTabId(tabId: string): tabId is `plugin:${string}:${string}` {
  return parseWorkbenchPluginTabId(tabId) !== null
}

export function interpolatePromptTemplate(template: string, args: string): string {
  const trimmedArgs = args.trim()
  if (template.includes('{{args}}')) {
    return template.replace(/\{\{args\}\}/g, trimmedArgs).trim()
  }
  return trimmedArgs ? `${template.trim()}\n\n${trimmedArgs}` : template.trim()
}

export function collectPluginCommands(
  plugins: readonly PluginContributionRecordLike[],
): ResolvedPluginCommand[] {
  const out: ResolvedPluginCommand[] = []
  const seen = new Set<string>()
  for (const rec of plugins) {
    if (!rec.status.enabled) continue
    const list = rec.manifest.contributes?.commands ?? []
    for (const cmd of list) {
      if (!cmd.id || !cmd.title || !cmd.action?.type) continue
      const key = `${rec.manifest.id}:${cmd.id}`
      if (seen.has(key)) continue
      seen.add(key)
      out.push({
        key,
        pluginId: rec.manifest.id,
        pluginName: rec.manifest.name || rec.manifest.id,
        id: cmd.id,
        title: cmd.title,
        category: cmd.category || rec.manifest.name || rec.manifest.id,
        description: cmd.description || '',
        icon: cmd.icon || rec.manifest.icon || 'puzzle',
        shortcut: cmd.shortcut,
        action: cmd.action,
      })
    }
  }
  return out
}

export function collectPluginSlashCommands(
  plugins: readonly PluginContributionRecordLike[],
): ResolvedPluginSlashCommand[] {
  const out: ResolvedPluginSlashCommand[] = []
  const seenName = new Set<string>()
  for (const rec of plugins) {
    if (!rec.status.enabled) continue
    const list = rec.manifest.contributes?.slash_commands ?? []
    for (const sc of list) {
      const cleanName = (sc.name || '').trim().replace(/^\/+/, '').toLowerCase()
      if (!cleanName || !sc.title || !sc.action?.type) continue
      if (seenName.has(cleanName)) continue
      seenName.add(cleanName)
      out.push({
        key: `${rec.manifest.id}:/${cleanName}`,
        pluginId: rec.manifest.id,
        pluginName: rec.manifest.name || rec.manifest.id,
        name: cleanName,
        cmd: `/${cleanName}`,
        title: sc.title,
        description: sc.description || `${rec.manifest.name || rec.manifest.id} 插件命令`,
        argHint: sc.arg_hint,
        action: sc.action,
      })
    }
  }
  return out
}

export function matchPluginSlashCommands(
  plugins: readonly PluginContributionRecordLike[],
  draft: string,
): ResolvedPluginSlashCommand[] {
  if (!draft.startsWith('/') || draft.startsWith('//') || draft.includes('\n')) {
    return []
  }
  const token = draft.slice(1).split(/\s+/)[0]?.toLowerCase() ?? ''
  const all = collectPluginSlashCommands(plugins)
  if (!token) return all
  return all.filter(
    (item) =>
      item.name.startsWith(token) ||
      item.title.toLowerCase().includes(token) ||
      item.pluginName.toLowerCase().includes(token),
  )
}

export function parsePluginSlashInput(
  plugins: readonly PluginContributionRecordLike[],
  raw: string,
): { command: ResolvedPluginSlashCommand; arg: string } | null {
  const trimmed = raw.trim()
  if (!trimmed.startsWith('/') || trimmed.startsWith('//')) return null
  const firstSpace = trimmed.search(/\s/)
  const cmdName = (firstSpace === -1 ? trimmed.slice(1) : trimmed.slice(1, firstSpace)).toLowerCase()
  const arg = firstSpace === -1 ? '' : trimmed.slice(firstSpace + 1).trim()
  const matched = collectPluginSlashCommands(plugins).find((c) => c.name === cmdName)
  if (!matched) return null
  return { command: matched, arg }
}

export function collectPluginWorkbenchPanels(
  plugins: readonly PluginContributionRecordLike[],
): ResolvedPluginWorkbenchPanel[] {
  const out: ResolvedPluginWorkbenchPanel[] = []
  const seen = new Set<string>()
  for (const rec of plugins) {
    if (!rec.status.enabled) continue
    const list = rec.manifest.contributes?.workbench_panels ?? []
    for (const panel of list) {
      if (!panel.id || !panel.title) continue
      if (!panel.ui_module && !panel.html_entry && !panel.url) continue
      const tabId = makeWorkbenchPluginTabId(rec.manifest.id, panel.id)
      if (seen.has(tabId)) continue
      seen.add(tabId)
      out.push({
        tabId,
        pluginId: rec.manifest.id,
        pluginName: rec.manifest.name || rec.manifest.id,
        pluginVersion: rec.manifest.version || '1.0.0',
        panelId: panel.id,
        title: panel.title,
        icon: panel.icon || rec.manifest.icon || 'puzzle',
        uiModule: panel.ui_module,
        htmlEntry: panel.html_entry,
        url: panel.url,
        bridgeScopes: panel.bridge_scopes ?? ['storage'],
        defaultWidth: panel.default_width,
      })
    }
  }
  return out
}

export function collectPluginStatusBarItems(
  plugins: readonly PluginContributionRecordLike[],
): ResolvedPluginStatusBarItem[] {
  const out: ResolvedPluginStatusBarItem[] = []
  const seen = new Set<string>()
  for (const rec of plugins) {
    if (!rec.status.enabled) continue
    const list = rec.manifest.contributes?.status_bar ?? []
    for (const sb of list) {
      if (!sb.id || !sb.label) continue
      const slotId = `plugin:${rec.manifest.id}:${sb.id}`
      if (seen.has(slotId)) continue
      seen.add(slotId)
      const side: 'left' | 'right' = sb.side === 'left' ? 'left' : 'right'
      const toneRaw = sb.tone ?? 'default'
      const tone: ResolvedPluginStatusBarItem['tone'] =
        toneRaw === 'brand' || toneRaw === 'ok' || toneRaw === 'warn' || toneRaw === 'danger'
          ? toneRaw
          : 'default'
      out.push({
        slotId,
        pluginId: rec.manifest.id,
        pluginName: rec.manifest.name || rec.manifest.id,
        id: sb.id,
        side,
        priority: typeof sb.priority === 'number' ? sb.priority : 120,
        label: sb.label,
        title: sb.title || `${rec.manifest.name || rec.manifest.id} · ${sb.label}`,
        badge: sb.badge,
        tone,
        command: sb.command,
      })
    }
  }
  return out
}

export function collectPluginComposerActions(
  plugins: readonly PluginContributionRecordLike[],
): ResolvedPluginComposerAction[] {
  const out: ResolvedPluginComposerAction[] = []
  const seen = new Set<string>()
  for (const rec of plugins) {
    if (!rec.status.enabled) continue
    const list = rec.manifest.contributes?.composer_actions ?? []
    for (const ca of list) {
      if (!ca.id || !ca.label) continue
      if (!ca.command && !ca.action?.type) continue
      const key = `${rec.manifest.id}:${ca.id}`
      if (seen.has(key)) continue
      seen.add(key)
      out.push({
        key,
        pluginId: rec.manifest.id,
        pluginName: rec.manifest.name || rec.manifest.id,
        id: ca.id,
        label: ca.label,
        title: ca.title || `${rec.manifest.name || rec.manifest.id} · ${ca.label}`,
        icon: ca.icon || rec.manifest.icon || 'puzzle',
        command: ca.command,
        action: ca.action,
      })
    }
  }
  return out
}

export function dispatchOpenPluginPanel(pluginId: string, panelId: string): void {
  if (typeof window === 'undefined') return
  window.dispatchEvent(
    new CustomEvent(PLUGIN_OPEN_PANEL_EVENT, {
      detail: { pluginId, panelId, tabId: makeWorkbenchPluginTabId(pluginId, panelId) },
    }),
  )
}

export function dispatchPluginChatCompose(mode: 'insert' | 'send', text: string): void {
  if (typeof window === 'undefined') return
  window.dispatchEvent(
    new CustomEvent(PLUGIN_CHAT_COMPOSE_EVENT, {
      detail: { mode, text },
    }),
  )
}

export function dispatchPluginToast(
  message: string,
  tone: 'info' | 'success' | 'warning' | 'error' = 'info',
): void {
  if (typeof window === 'undefined') return
  window.dispatchEvent(
    new CustomEvent(PLUGIN_TOAST_EVENT, {
      detail: { message, tone },
    }),
  )
}
