import {
  Activity,
  Bell,
  BellOff,
  CheckCheck,
  Copy,
  Lock,
  MessageSquare,
  Pencil,
  Pin,
  PinOff,
  Plus,
  RefreshCw,
  Square,
  SquarePlus,
  Trash2,
  User,
  UserPlus,
  Users,
} from 'lucide-react'
import { retireBlockedReason } from '@/components/agent-context-menu'
import { copyTextToClipboard } from '@/components/markdown-code'
import { ContextMenuSurface } from '@/components/ui/context-menu-surface'
import {
  makeGroupAgentParam,
  SERVICE_NOTICES_ID,
  type Agent,
  type GroupKind,
  type GroupView,
} from '../../api'

export type RosterMenuState =
  | { kind: 'agent'; agent: Agent; title: string; x: number; y: number }
  | {
      kind: 'group'
      group: GroupView
      groupKind: GroupKind
      pinned: boolean
      muted: boolean
      unread: number
      x: number
      y: number
    }
  | { kind: 'notices'; unread: number; x: number; y: number }
  | { kind: 'background'; x: number; y: number }
  | null

export function RosterContextMenus({
  menu,
  onClose,
  onOpenAgent,
  onOpenInNewTab,
  onOpenProfile,
  onFlashNotice,
  onStartRename,
  onStartTrigger,
  onStopAgent,
  onStartRetire,
  onToggleGroupPolicy,
  onMarkGroupRead,
  onMarkAllNoticesRead,
  onClearReadNotices,
  onOpenAgentCreator,
  onOpenGroupCreator,
  onOpenGroupJoin,
  onRefreshAll,
}: {
  menu: RosterMenuState
  onClose: () => void
  onOpenAgent: (id: string) => void
  onOpenInNewTab: (agentParam: string) => void
  onOpenProfile: (agentId: string) => void
  onFlashNotice: (message: string) => void
  onStartRename: (agent: Agent) => void
  onStartTrigger: (agent: Agent) => void
  onStopAgent: (agentId: string, session: string) => void
  onStartRetire: (agent: Agent) => void
  onToggleGroupPolicy: (groupId: string, flag: 'pinned' | 'muted', next: boolean) => void
  onMarkGroupRead: (group: GroupView) => void
  onMarkAllNoticesRead: () => void
  onClearReadNotices: () => void
  onOpenAgentCreator: () => void
  onOpenGroupCreator: (kind: GroupKind) => void
  onOpenGroupJoin: () => void
  onRefreshAll: () => void
}) {
  if (!menu) return null

  if (menu.kind === 'agent') {
    const target = menu.agent
    const blocked = retireBlockedReason(target.id)
    const runningWindow = target.windows.find((w) => w.status === 'running')
    return (
      <ContextMenuSurface
        point={{ x: menu.x, y: menu.y }}
        ariaLabel={`${menu.title} 会话操作菜单`}
        onClose={onClose}
        repositionKey={`${target.id}:${blocked ? '1' : '0'}`}
        className="w-52 p-1"
      >
        <div className="truncate px-2.5 py-1 text-[11px] font-medium text-muted-foreground">
          {menu.title}
        </div>
        <button
          type="button"
          role="menuitem"
          onClick={() => {
            onClose()
            onOpenAgent(target.id)
          }}
          className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
        >
          <MessageSquare size={13} className="text-muted-foreground" />
          <span>打开会话</span>
        </button>
        <button
          type="button"
          role="menuitem"
          onClick={() => {
            onClose()
            onOpenInNewTab(target.id)
          }}
          className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
        >
          <SquarePlus size={13} className="text-muted-foreground" />
          <span>在新标签页打开</span>
        </button>
        <button
          type="button"
          role="menuitem"
          onClick={() => {
            onClose()
            onOpenProfile(target.id)
          }}
          className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
        >
          <User size={13} className="text-muted-foreground" />
          <span>查看资料与头像</span>
        </button>
        <button
          type="button"
          role="menuitem"
          onClick={() => {
            onClose()
            void copyTextToClipboard(target.id).then((ok) =>
              onFlashNotice(ok ? `已复制 ID：${target.id}` : '复制失败'),
            )
          }}
          className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
        >
          <Copy size={13} className="text-muted-foreground" />
          <span>复制 ID</span>
        </button>
        <div className="my-1 h-px bg-border" />
        <button
          type="button"
          role="menuitem"
          onClick={() => {
            onClose()
            onStartRename(target)
          }}
          className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
        >
          <Pencil size={13} className="text-muted-foreground" />
          <span>修改昵称</span>
        </button>
        <button
          type="button"
          role="menuitem"
          onClick={() => {
            onClose()
            onStartTrigger(target)
          }}
          className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
        >
          <Activity size={13} className="text-muted-foreground" />
          <span>切换触发模式</span>
        </button>
        <button
          type="button"
          role="menuitem"
          onClick={() => {
            onClose()
            onStopAgent(target.id, runningWindow?.id || 'main')
          }}
          className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
        >
          <Square size={13} className="text-muted-foreground" />
          <span>停止当前会话</span>
        </button>
        <div className="my-1 h-px bg-border" />
        <span className="block" title={blocked || undefined}>
          <button
            type="button"
            role="menuitem"
            disabled={Boolean(blocked)}
            title={blocked || undefined}
            onClick={() => {
              if (blocked) return
              onClose()
              onStartRetire(target)
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-destructive hover:bg-destructive/12 disabled:cursor-not-allowed disabled:text-muted-foreground disabled:opacity-60"
          >
            <Trash2 size={13} />
            <span>退役</span>
          </button>
        </span>
        {blocked && (
          <p className="px-2.5 pt-1 pb-0.5 text-[10.5px] leading-4 text-muted-foreground">
            {blocked}
          </p>
        )}
      </ContextMenuSurface>
    )
  }

  if (menu.kind === 'group') {
    const { group, pinned, muted, unread } = menu
    const groupParam = makeGroupAgentParam(group.id)
    return (
      <ContextMenuSurface
        point={{ x: menu.x, y: menu.y }}
        ariaLabel={`${group.name} 群聊操作菜单`}
        onClose={onClose}
        repositionKey={`${group.id}:${pinned ? 1 : 0}:${muted ? 1 : 0}:${unread}`}
        className="w-48 p-1"
      >
        <div className="truncate px-2.5 py-1 text-[11px] font-medium text-muted-foreground">
          {group.name}
        </div>
        <button
          type="button"
          role="menuitem"
          onClick={() => {
            onClose()
            onOpenAgent(groupParam)
          }}
          className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
        >
          <Users size={13} className="text-muted-foreground" />
          <span>打开群聊</span>
        </button>
        <button
          type="button"
          role="menuitem"
          onClick={() => {
            onClose()
            onOpenInNewTab(groupParam)
          }}
          className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
        >
          <SquarePlus size={13} className="text-muted-foreground" />
          <span>在新标签页打开</span>
        </button>
        <div className="my-1 h-px bg-border" />
        <button
          type="button"
          role="menuitem"
          onClick={() => {
            onClose()
            onToggleGroupPolicy(group.id, 'pinned', !pinned)
          }}
          className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
        >
          {pinned ? (
            <PinOff size={13} className="text-muted-foreground" />
          ) : (
            <Pin size={13} className="text-muted-foreground" />
          )}
          <span>{pinned ? '取消置顶' : '置顶群聊'}</span>
        </button>
        <button
          type="button"
          role="menuitem"
          onClick={() => {
            onClose()
            onToggleGroupPolicy(group.id, 'muted', !muted)
          }}
          className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
        >
          {muted ? (
            <Bell size={13} className="text-muted-foreground" />
          ) : (
            <BellOff size={13} className="text-muted-foreground" />
          )}
          <span>{muted ? '恢复消息提醒' : '消息免打扰'}</span>
        </button>
        {unread > 0 && (
          <button
            type="button"
            role="menuitem"
            onClick={() => {
              onClose()
              onMarkGroupRead(group)
            }}
            className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
          >
            <CheckCheck size={13} className="text-muted-foreground" />
            <span>标为已读（{unread}）</span>
          </button>
        )}
        <div className="my-1 h-px bg-border" />
        <button
          type="button"
          role="menuitem"
          onClick={() => {
            onClose()
            void copyTextToClipboard(group.id).then((ok) =>
              onFlashNotice(ok ? `已复制群 ID：${group.id}` : '复制失败'),
            )
          }}
          className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
        >
          <Copy size={13} className="text-muted-foreground" />
          <span>复制群 ID</span>
        </button>
      </ContextMenuSurface>
    )
  }

  if (menu.kind === 'notices') {
    const { unread } = menu
    return (
      <ContextMenuSurface
        point={{ x: menu.x, y: menu.y }}
        ariaLabel="服务通知操作菜单"
        onClose={onClose}
        repositionKey={unread}
        className="w-48 p-1"
      >
        <div className="truncate px-2.5 py-1 text-[11px] font-medium text-muted-foreground">
          服务通知
        </div>
        <button
          type="button"
          role="menuitem"
          onClick={() => {
            onClose()
            onOpenAgent(SERVICE_NOTICES_ID)
          }}
          className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
        >
          <Bell size={13} className="text-muted-foreground" />
          <span>打开服务通知</span>
        </button>
        <button
          type="button"
          role="menuitem"
          disabled={unread === 0}
          onClick={() => {
            onClose()
            onMarkAllNoticesRead()
          }}
          className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover disabled:pointer-events-none disabled:opacity-45"
        >
          <CheckCheck size={13} className="text-muted-foreground" />
          <span>全部标为已读</span>
        </button>
        <div className="my-1 h-px bg-border" />
        <button
          type="button"
          role="menuitem"
          onClick={() => {
            onClose()
            onClearReadNotices()
          }}
          className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left text-destructive hover:bg-destructive/12"
        >
          <Trash2 size={13} />
          <span>清空已读通知</span>
        </button>
      </ContextMenuSurface>
    )
  }

  return (
    <ContextMenuSurface
      point={{ x: menu.x, y: menu.y }}
      ariaLabel="消息列表操作菜单"
      onClose={onClose}
      className="w-48 p-1"
    >
      <div className="truncate px-2.5 py-1 text-[11px] font-medium text-muted-foreground">
        消息列表
      </div>
      <button
        type="button"
        role="menuitem"
        onClick={() => {
          onClose()
          onOpenAgentCreator()
        }}
        className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
      >
        <Plus size={13} className="text-muted-foreground" />
        <span>创建智能体…</span>
      </button>
      <button
        type="button"
        role="menuitem"
        onClick={() => {
          onClose()
          onOpenGroupCreator('local_chat')
        }}
        className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
      >
        <Users size={13} className="text-muted-foreground" />
        <span>新建本地群聊…</span>
      </button>
      <button
        type="button"
        role="menuitem"
        onClick={() => {
          onClose()
          onOpenGroupCreator('mesh_e2ee')
        }}
        className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
      >
        <Lock size={13} className="text-muted-foreground" />
        <span>新建端到端群…</span>
      </button>
      <button
        type="button"
        role="menuitem"
        onClick={() => {
          onClose()
          onOpenGroupJoin()
        }}
        className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
      >
        <UserPlus size={13} className="text-muted-foreground" />
        <span>加入群聊…</span>
      </button>
      <div className="my-1 h-px bg-border" />
      <button
        type="button"
        role="menuitem"
        onClick={() => {
          onClose()
          onRefreshAll()
        }}
        className="flex w-full items-center gap-2 rounded-md px-2.5 py-1.5 text-left hover:bg-menu-hover"
      >
        <RefreshCw size={13} className="text-muted-foreground" />
        <span>刷新列表</span>
      </button>
    </ContextMenuSurface>
  )
}
