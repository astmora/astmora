export type SlashCommandId =
  | 'create'
  | 'agents'
  | 'model'
  | 'new'
  | 'device'
  | 'mode'
  | 'contacts'
  | 'plugins'
  | 'palette'
  | 'steer'
  | 'worktree'
  | 'rewind'
  | 'stop'
  | 'settings'
  | 'help'

export type SlashCommandSpec = {
  id: SlashCommandId
  cmd: string
  aliases: string[]
  argHint?: string
  title: string
  description: string
  shortcut?: string
  category: 'agent' | 'session' | 'workspace'
}

export const SLASH_COMMANDS: SlashCommandSpec[] = [
  {
    id: 'create',
    cmd: '/create',
    aliases: ['/spawn', '/new-agent'],
    argHint: '[模板ID]',
    title: '创建智能体',
    description: '通过角色模板或自定义插件创建新智能体',
    category: 'agent',
  },
  {
    id: 'agents',
    cmd: '/agents',
    aliases: ['/agent', '/list'],
    argHint: '[名称或ID]',
    title: '查看 / 切换智能体',
    description: '查看已有智能体列表，或输入名称直接切换对话',
    category: 'agent',
  },
  {
    id: 'model',
    cmd: '/model',
    aliases: ['/acp', '/engine'],
    title: '切换模型与引擎',
    description: '打开 API / ACP 模型与引擎选择面板',
    category: 'session',
  },
  {
    id: 'new',
    cmd: '/new',
    aliases: ['/session'],
    argHint: '[窗口标题]',
    title: '新建对话窗口',
    description: '为当前智能体新建独立会话窗口',
    category: 'session',
  },
  {
    id: 'device',
    cmd: '/device',
    aliases: ['/devices'],
    argHint: '[server|设备ID]',
    title: '切换执行设备',
    description: '查看在线设备或绑定当前窗口的执行目标',
    category: 'session',
  },
  {
    id: 'mode',
    cmd: '/mode',
    aliases: ['/security'],
    argHint: '[read_only|workspace_write|danger_full_access]',
    title: '切换权限模式',
    description: '切换当前窗口的安全执行权限档位',
    category: 'session',
  },
  {
    id: 'steer',
    cmd: '/steer',
    aliases: ['/inject'],
    argHint: '<纠偏指令>',
    title: '运行中插队纠偏',
    description: '不打断当前执行，在下一轮工具边界注入新指令',
    category: 'session',
  },
  {
    id: 'worktree',
    cmd: '/worktree',
    aliases: ['/wt'],
    title: '管理 Git Worktree',
    description: '打开右侧变更面板查看、审阅或合并隔离 Worktree',
    category: 'session',
  },
  {
    id: 'rewind',
    cmd: '/rewind',
    aliases: ['/undo'],
    title: '回滚回合文件快照',
    description: '打开右侧回合快照面板查看每轮改动并一键回滚文件',
    category: 'session',
  },
  {
    id: 'stop',
    cmd: '/stop',
    aliases: [],
    title: '停止当前运行',
    description: '中止当前窗口正在进行的回复或工具调用',
    category: 'session',
  },
  {
    id: 'contacts',
    cmd: '/contacts',
    aliases: [],
    title: '打开通讯录',
    description: '跳转到通讯录管理全部智能体与角色模板',
    category: 'workspace',
  },
  {
    id: 'plugins',
    cmd: '/plugins',
    aliases: ['/capabilities', '/skills', '/blueprints'],
    title: '打开能力中心',
    description: '管理智能体技能、系统扩展、角色模板、能力市场与 MCP 服务',
    category: 'workspace',
  },
  {
    id: 'palette',
    cmd: '/palette',
    aliases: ['/cmd'],
    title: '打开命令面板',
    description: '呼出全局搜索与快速跳转面板',
    shortcut: 'Ctrl+K',
    category: 'workspace',
  },
  {
    id: 'settings',
    cmd: '/settings',
    aliases: [],
    title: '打开设置',
    description: '配置模型渠道、连接模式（本地 / 服务端）与安全策略',
    category: 'workspace',
  },
  {
    id: 'help',
    cmd: '/help',
    aliases: ['/?'],
    title: '查看全部命令',
    description: '查看输入框可用的全部 /xxx 快捷命令说明',
    category: 'workspace',
  },
]

export type ParsedSlashCommand =
  | { kind: 'none' }
  | { kind: 'escaped'; text: string }
  | { kind: 'command'; spec: SlashCommandSpec; arg: string; rawCmd: string }
  | { kind: 'unknown'; rawCmd: string; arg: string }

export function findSlashCommand(rawCmd: string): SlashCommandSpec | null {
  const lower = rawCmd.toLowerCase()
  return (
    SLASH_COMMANDS.find(
      (item) => item.cmd === lower || item.aliases.some((alias) => alias === lower),
    ) ?? null
  )
}

/**
 * Parse a submitted input line.
 * - `//foo` escapes to literal `/foo` (matching TUI behavior).
 * - `/create software-lead` resolves to `{ kind: 'command', spec, arg: 'software-lead' }`.
 */
export function parseSlashInput(input: string): ParsedSlashCommand {
  const trimmed = input.trim()
  if (!trimmed.startsWith('/') || trimmed.includes('\n')) {
    return { kind: 'none' }
  }
  if (trimmed.startsWith('//')) {
    return { kind: 'escaped', text: trimmed.slice(1) }
  }
  const spaceIndex = trimmed.indexOf(' ')
  const rawCmd = (spaceIndex === -1 ? trimmed : trimmed.slice(0, spaceIndex)).toLowerCase()
  const arg = spaceIndex === -1 ? '' : trimmed.slice(spaceIndex + 1).trim()
  const spec = findSlashCommand(rawCmd)
  if (!spec) {
    return { kind: 'unknown', rawCmd, arg }
  }
  return { kind: 'command', spec, arg, rawCmd }
}

/**
 * Match slash commands while typing a single-line `/prefix` before the first space.
 */
export function matchSlashCommands(draft: string): SlashCommandSpec[] {
  if (!draft.startsWith('/') || draft.startsWith('//') || draft.includes('\n') || draft.includes(' ')) {
    return []
  }
  const query = draft.toLowerCase()
  if (query === '/') return SLASH_COMMANDS
  return SLASH_COMMANDS.filter(
    (item) =>
      item.cmd.startsWith(query) ||
      item.aliases.some((alias) => alias.startsWith(query)) ||
      item.title.toLowerCase().includes(query.slice(1)) ||
      item.description.toLowerCase().includes(query.slice(1)),
  )
}

export type SlashArgMode =
  | { kind: 'none' }
  | { kind: 'agent'; query: string }
  | { kind: 'device'; query: string }
  | { kind: 'mode'; query: string }

/**
 * Detect when the user has typed `/agent <query>`, `/device <query>`, or `/mode <query>`
 * so the popup can show live contextual completions.
 */
export function getSlashArgMode(draft: string): SlashArgMode {
  if (!draft.startsWith('/') || draft.startsWith('//') || draft.includes('\n')) {
    return { kind: 'none' }
  }
  const spaceIndex = draft.indexOf(' ')
  if (spaceIndex === -1) return { kind: 'none' }
  const cmd = draft.slice(0, spaceIndex).toLowerCase()
  const query = draft.slice(spaceIndex + 1).trim().toLowerCase()
  if (cmd === '/agent' || cmd === '/agents' || cmd === '/list') {
    return { kind: 'agent', query }
  }
  if (cmd === '/device' || cmd === '/devices') {
    return { kind: 'device', query }
  }
  if (cmd === '/mode' || cmd === '/security') {
    return { kind: 'mode', query }
  }
  return { kind: 'none' }
}
