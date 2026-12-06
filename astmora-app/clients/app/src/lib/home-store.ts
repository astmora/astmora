export type HomeTodoScope = 'today' | 'inbox'
export type HomeTodoFilter = 'today' | 'all' | 'done'
export type HomeCanvasMode = 'deck' | 'topology'

export type HomeTodoItem = {
  id: string
  title: string
  done: boolean
  createdAt: string
  scope: HomeTodoScope
  delegatedAgentId?: string
  scheduledAt?: string
}

export type HomeShortcutKind = 'url' | 'route' | 'agent'

export type HomeShortcut = {
  id: string
  title: string
  subtitle: string
  kind: HomeShortcutKind
  target: string
}

const DEFAULT_SHORTCUTS: HomeShortcut[] = [
  { id: 'sc-library', title: '资料库', subtitle: '记忆与知识', kind: 'route', target: '/library' },
  { id: 'sc-files', title: '文件工作区', subtitle: '项目文件', kind: 'route', target: '/files' },
  { id: 'sc-projects', title: '项目管理', subtitle: '任务与甘特', kind: 'route', target: '/projects' },
]

function safeSpaceKey(spaceId: string): string {
  const cleaned = spaceId.trim().replace(/[^A-Za-z0-9_.:-]+/g, '_')
  return cleaned || 'local'
}

function readJson<T>(key: string, fallback: T): T {
  try {
    const raw = localStorage.getItem(key)
    if (!raw) return fallback
    return JSON.parse(raw) as T
  } catch {
    return fallback
  }
}

function writeJson(key: string, value: unknown) {
  try {
    localStorage.setItem(key, JSON.stringify(value))
  } catch {
    // ignore storage quota errors
  }
}

function todosKey(spaceId: string) {
  return `astmora.home.todos.${safeSpaceKey(spaceId)}`
}

function noteKey(spaceId: string) {
  return `astmora.home.note.${safeSpaceKey(spaceId)}`
}

function shortcutsKey(spaceId: string) {
  return `astmora.home.shortcuts.${safeSpaceKey(spaceId)}`
}

function canvasModeKey(spaceId: string) {
  return `astmora.home.canvasMode.${safeSpaceKey(spaceId)}`
}

export function loadHomeTodos(spaceId: string): HomeTodoItem[] {
  const raw = readJson<unknown>(todosKey(spaceId), [])
  if (!Array.isArray(raw)) return []
  return raw.flatMap((entry): HomeTodoItem[] => {
    if (!entry || typeof entry !== 'object') return []
    const row = entry as Record<string, unknown>
    const id = typeof row.id === 'string' ? row.id : ''
    const title = typeof row.title === 'string' ? row.title.trim() : ''
    if (!id || !title) return []
    return [
      {
        id,
        title,
        done: row.done === true,
        createdAt: typeof row.createdAt === 'string' ? row.createdAt : new Date().toISOString(),
        scope: row.scope === 'inbox' ? 'inbox' : 'today',
        ...(typeof row.delegatedAgentId === 'string' && row.delegatedAgentId
          ? { delegatedAgentId: row.delegatedAgentId }
          : {}),
        ...(typeof row.scheduledAt === 'string' && row.scheduledAt
          ? { scheduledAt: row.scheduledAt }
          : {}),
      },
    ]
  })
}

export function saveHomeTodos(spaceId: string, items: HomeTodoItem[]) {
  writeJson(todosKey(spaceId), items)
}

export function loadHomeNote(spaceId: string): string {
  try {
    return localStorage.getItem(noteKey(spaceId)) ?? ''
  } catch {
    return ''
  }
}

export function saveHomeNote(spaceId: string, text: string) {
  try {
    localStorage.setItem(noteKey(spaceId), text)
  } catch {
    // ignore storage quota errors
  }
}

export function loadHomeShortcuts(spaceId: string): HomeShortcut[] {
  try {
    const raw = localStorage.getItem(shortcutsKey(spaceId))
    if (raw === null) return DEFAULT_SHORTCUTS.map((item) => ({ ...item }))
    const parsed = JSON.parse(raw) as unknown
    if (!Array.isArray(parsed)) return DEFAULT_SHORTCUTS.map((item) => ({ ...item }))
    return parsed.flatMap((entry): HomeShortcut[] => {
      if (!entry || typeof entry !== 'object') return []
      const row = entry as Record<string, unknown>
      const id = typeof row.id === 'string' ? row.id : ''
      const title = typeof row.title === 'string' ? row.title.trim() : ''
      const target = typeof row.target === 'string' ? row.target.trim() : ''
      const kind: HomeShortcutKind =
        row.kind === 'url' || row.kind === 'agent' ? row.kind : 'route'
      if (!id || !title || !target) return []
      if (kind === 'route' && target === '/board') return []
      return [
        {
          id,
          title,
          subtitle: typeof row.subtitle === 'string' ? row.subtitle.trim() : '',
          kind,
          target,
        },
      ]
    })
  } catch {
    return DEFAULT_SHORTCUTS.map((item) => ({ ...item }))
  }
}

export function saveHomeShortcuts(spaceId: string, items: HomeShortcut[]) {
  writeJson(shortcutsKey(spaceId), items)
}

export function loadHomeCanvasMode(spaceId: string): HomeCanvasMode {
  try {
    const raw = localStorage.getItem(canvasModeKey(spaceId))
    return raw === 'topology' ? 'topology' : 'deck'
  } catch {
    return 'deck'
  }
}

export function saveHomeCanvasMode(spaceId: string, mode: HomeCanvasMode) {
  try {
    localStorage.setItem(canvasModeKey(spaceId), mode)
  } catch {
    // ignore
  }
}
