import { Select } from '@/components/ui/select'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import {
  AlertCircle,
  ArrowDown,
  ArrowLeft,
  ArrowUp,
  AtSign,
  Bot,
  Check,
  ChevronDown,
  ChevronUp,
  Cloud,
  Copy,
  CornerUpLeft,
  Download,
  Eye,
  FileText,
  FolderOpen,
  GitBranch,
  Globe,
  KeyRound,
  LayoutGrid,
  List as ListIcon,
  Loader2,
  Lock,
  LockOpen,
  Megaphone,
  PanelLeft,
  Paperclip,
  Phone,
  Plus,
  QrCode,
  RefreshCw,
  RotateCcw,
  Search,
  Settings2,
  Square,
  Trash2,
  Upload,
  UserCheck,
  UserMinus,
  UserPlus,
  Users,
  X,
} from 'lucide-react'
import {
  memo,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type DragEvent as ReactDragEvent,
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactNode,
} from 'react'
import { insertTextIntoInput, useClipboardFilePaste } from '@/lib/use-clipboard-file-paste'

import {
  addGroupAgent,
  createGroup,
  deleteGroupFile,
  effectiveGroupKind,
  getGroupEvents,
  getGroupInvite,
  getGroupVoiceRoom,
  groupFileContentUrl,
  importGroupKey,
  joinGroupByInvite,
  listAgents,
  listGroupAgents,
  listGroupAgentSettings,
  listGroupFiles,
  listGroupJoinRequests,
  listGroupMembers,
  listGroups,
  markGroupRead,
  postGroupMessage,
  removeGroupAgent,
  removeGroupMember,
  retryGroupEvent,
  reviewGroupJoinRequest,
  stopGroupAgent,
  uploadGroupFile,
  type GroupAgentSettingsWithCursor,
  type GroupAgentView,
  type GroupEventView,
  type GroupEventsPage,
  type GroupFailedTurn,
  type GroupFileView,
  type GroupKind,
  type GroupMentionInput,
  type GroupSignalEvent,
  type GroupView,
  type GroupVisibility,
} from '@/api'
import { GroupAgentConfigDialog } from '@/components/group-agent-config-dialog'
import { ChatMarkdownBody } from '@/components/chat-markdown-body'
import {
  formatGroupFileBytes,
  getGroupFileVisualMeta,
  GroupFilePreviewDialog,
  GroupFileTypeIcon,
} from '@/components/group-file-preview-dialog'
import { GroupSettingsPanel } from '@/components/group-settings-panel'
import {
  joinGroupVoiceCall,
  openGroupVoicePicker,
} from '@/components/group-voice-call-overlay'
import { copyTextToClipboard } from '@/components/markdown-code'
import { PhoneBar } from '@/components/phone-bar'
import { AiLoadingState } from '@/components/ui/ai-primitives'
import {
  collectGroupSearchSenders,
  mergeGroupEventsBySeq,
  searchGroupMessagesLocally,
} from '@/lib/group-chat-search'
import { formatLiveToolHeadline } from '@/lib/live-activity'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { Separator } from '@/components/ui/separator'
import { Face, GroupAvatar, type GroupAvatarMember } from '@/face'

function formatClock(iso: string): string {
  if (!iso) return ''
  const d = new Date(iso)
  if (Number.isNaN(d.getTime())) return ''
  return d.toLocaleTimeString('zh-CN', { hour: '2-digit', minute: '2-digit', hour12: false })
}

function formatDividerTime(iso: string): string {
  if (!iso) return ''
  const d = new Date(iso)
  if (Number.isNaN(d.getTime())) return ''
  const now = new Date()
  const hm = formatClock(iso)
  const sameDay =
    d.getFullYear() === now.getFullYear() &&
    d.getMonth() === now.getMonth() &&
    d.getDate() === now.getDate()
  if (sameDay) return `今天 ${hm}`
  const yesterday = new Date(now)
  yesterday.setDate(now.getDate() - 1)
  const isYesterday =
    d.getFullYear() === yesterday.getFullYear() &&
    d.getMonth() === yesterday.getMonth() &&
    d.getDate() === yesterday.getDate()
  if (isYesterday) return `昨天 ${hm}`
  if (d.getFullYear() === now.getFullYear()) {
    return `${d.getMonth() + 1}月${d.getDate()}日 ${hm}`
  }
  return `${d.getFullYear()}年${d.getMonth() + 1}月${d.getDate()}日 ${hm}`
}

function parseTs(iso: string): number {
  const ms = Date.parse(iso)
  return Number.isFinite(ms) ? ms : 0
}

function shortNode(nodeId: string): string {
  const s = (nodeId || '').trim()
  if (s.length <= 12) return s
  return `${s.slice(0, 6)}…${s.slice(-4)}`
}

function roleLabel(role: string): string {
  if (role === 'owner') return '群主'
  if (role === 'admin') return '管理员'
  return '成员'
}

function isSystemEvent(ev: GroupEventView): boolean {
  return ev.kind !== 'message'
}

function systemEventText(ev: GroupEventView): string {
  const who = ev.sender_name || shortNode(ev.sender_node_id)
  if (ev.kind === 'member.joined') return `${who} 加入了群聊`
  if (ev.kind === 'member.removed') return ev.body || `${who} 离开了群聊`
  if (ev.kind === 'voice.call.record') return `📞 ${ev.body || '语音通话'}`
  if (ev.body) return ev.body
  return `${who} · ${ev.kind}`
}

function singleLineExcerpt(text: string, maxLen = 72): string {
  const clean = text
    .replace(/```[\s\S]*?```/g, '[代码块]')
    .replace(/[#*_`>|]/g, '')
    .replace(/\s+/g, ' ')
    .trim()
  if (clean.length <= maxLen) return clean
  return `${clean.slice(0, maxLen)}…`
}

function isFailedAgentEvent(ev: GroupEventView): boolean {
  return ev.payload?.sender_type === 'agent' && ev.payload?.turn_status === 'failed'
}

function formatFileSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return '0 B'
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`
}

function isImageMime(mime?: string | null): boolean {
  return typeof mime === 'string' && mime.toLowerCase().startsWith('image/')
}

function extractEventFiles(ev: GroupEventView): GroupFileView[] {
  const raw = ev.payload?.files
  if (!Array.isArray(raw)) return []
  return raw.filter(
    (item): item is GroupFileView =>
      Boolean(item && typeof item === 'object' && typeof (item as GroupFileView).id === 'string'),
  )
}

function GroupMessageFiles({
  groupId,
  files,
  mine,
  onPreviewFile,
  onReuseFile,
}: {
  groupId: string
  files: GroupFileView[]
  mine?: boolean
  onPreviewFile: (file: GroupFileView) => void
  onReuseFile: (file: GroupFileView) => void
}) {
  if (files.length === 0) return null
  const images = files.filter((f) => (f.is_image || isImageMime(f.mime_type)) && !f.locked)
  const docs = files.filter((f) => (!f.is_image && !isImageMime(f.mime_type)) || f.locked)
  return (
    <div className="mt-2.5 space-y-2">
      {images.length > 0 && (
        <div
          className={`grid gap-2 ${
            images.length === 1 ? 'grid-cols-1' : 'grid-cols-2'
          }`}
        >
          {images.map((f) => {
            const url = groupFileContentUrl(groupId, f.id, false)
            return (
              <div
                key={f.id}
                className="group/img relative overflow-hidden rounded-xl border border-border/70 bg-muted/30 shadow-xs"
              >
                <button
                  type="button"
                  onClick={() => onPreviewFile(f)}
                  className="block w-full cursor-zoom-in text-left"
                >
                  <img
                    src={url}
                    alt={f.file_name}
                    loading="lazy"
                    className="max-h-60 w-full max-w-[300px] object-cover transition-transform duration-200 group-hover/img:scale-[1.015]"
                  />
                </button>
                <div className="absolute inset-x-0 bottom-0 flex items-center justify-between gap-1.5 bg-gradient-to-t from-black/75 via-black/40 to-transparent px-2.5 py-1.5 text-[10.5px] text-white opacity-0 transition-opacity group-hover/img:opacity-100">
                  <span className="truncate font-medium">{f.file_name}</span>
                  <div className="flex shrink-0 items-center gap-1">
                    <button
                      type="button"
                      title="在线预览"
                      onClick={(e) => {
                        e.stopPropagation()
                        onPreviewFile(f)
                      }}
                      className="rounded bg-white/20 px-1.5 py-0.5 text-[10px] hover:bg-white/30"
                    >
                      预览
                    </button>
                    <button
                      type="button"
                      title="引用到对话（可 @智能体 分析）"
                      onClick={(e) => {
                        e.stopPropagation()
                        onReuseFile(f)
                      }}
                      className="rounded bg-white/20 px-1.5 py-0.5 text-[10px] hover:bg-white/30"
                    >
                      引用
                    </button>
                    <a
                      href={groupFileContentUrl(groupId, f.id, true)}
                      download={f.file_name}
                      onClick={(e) => e.stopPropagation()}
                      title="下载原图"
                      className="inline-flex size-5 items-center justify-center rounded bg-white/20 hover:bg-white/30"
                    >
                      <Download size={11} />
                    </a>
                  </div>
                </div>
              </div>
            )
          })}
        </div>
      )}
      {docs.length > 0 && (
        <div className="space-y-1.5">
          {docs.map((f) => {
            const visual = getGroupFileVisualMeta(f.file_name, f.mime_type)
            return (
              <div
                key={f.id}
                role="button"
                tabIndex={0}
                onClick={() => onPreviewFile(f)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter' || e.key === ' ') {
                    e.preventDefault()
                    onPreviewFile(f)
                  }
                }}
                className={`group/doc flex max-w-md cursor-pointer items-center gap-3 rounded-xl border px-3 py-2.5 text-xs transition-all ${
                  mine
                    ? 'border-foreground/15 bg-background/80 hover:border-foreground/30 hover:bg-background'
                    : 'border-border/80 bg-card/85 shadow-[0_1px_2px_rgb(0_0_0/0.03)] hover:border-foreground/25 hover:bg-card'
                }`}
              >
                <div
                  className={`inline-flex size-9 shrink-0 items-center justify-center rounded-lg ${visual.tileClass}`}
                >
                  <GroupFileTypeIcon kind={visual.kind} size={17} />
                </div>
                <div className="min-w-0 flex-1">
                  <div className="truncate text-[12.5px] font-medium text-foreground">
                    {f.file_name}
                  </div>
                  <div className="mt-0.5 flex flex-wrap items-center gap-1.5 text-[10.5px] text-muted-foreground">
                    <span
                      className={`rounded px-1 py-px text-[9.5px] font-semibold leading-tight ${visual.badgeClass}`}
                    >
                      {visual.badge}
                    </span>
                    <span className="tabular-nums">{formatGroupFileBytes(f.size_bytes)}</span>
                    {f.encrypted && (
                      <span className="inline-flex items-center gap-0.5 text-emerald-600 dark:text-emerald-400">
                        <Lock size={9.5} />
                        E2EE
                      </span>
                    )}
                  </div>
                </div>
                <div
                  className="flex shrink-0 items-center gap-1"
                  onClick={(e) => e.stopPropagation()}
                >
                  <button
                    type="button"
                    title="在线预览文件内容"
                    onClick={() => onPreviewFile(f)}
                    className="inline-flex h-7 items-center gap-1 rounded-md border border-border/80 bg-background px-2 text-[11px] font-medium text-foreground transition-colors hover:bg-muted"
                  >
                    <Eye size={11.5} />
                    <span>预览</span>
                  </button>
                  <button
                    type="button"
                    title="引用到对话（可直接 @智能体 分析）"
                    onClick={() => onReuseFile(f)}
                    className="inline-flex size-7 items-center justify-center rounded-md border border-border/80 bg-background text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                  >
                    <Paperclip size={12} />
                  </button>
                  <a
                    href={groupFileContentUrl(groupId, f.id, true)}
                    download={f.file_name}
                    title="下载原文件"
                    className="inline-flex size-7 items-center justify-center rounded-md border border-border/80 bg-background text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                  >
                    <Download size={12} />
                  </a>
                </div>
              </div>
            )
          })}
        </div>
      )}
    </div>
  )
}

function FailedTurnRetryChips({
  turns,
  alignEnd,
  isPending,
  retryingKey,
  onRetry,
}: {
  turns: GroupFailedTurn[]
  alignEnd?: boolean
  isPending: boolean
  retryingKey: string | null
  onRetry: (seq: number, agentId: string) => void
}) {
  if (turns.length === 0) return null
  return (
    <div
      className={`mt-1.5 flex flex-wrap items-center gap-1.5 ${alignEnd ? 'justify-end' : ''}`}
    >
      {turns.map((ft) => (
        <div
          key={`${ft.agent_id}:${ft.trigger_seq}`}
          className="inline-flex items-center gap-1.5 rounded-lg border border-destructive/30 bg-destructive/5 px-2.5 py-1 text-[11.5px] text-destructive"
        >
          <AlertCircle size={12} className="shrink-0" />
          <span className="max-w-[16rem] truncate">
            {ft.agent_name || ft.agent_id} 回复失败：{ft.error}
          </span>
          <button
            type="button"
            disabled={isPending}
            onClick={() => onRetry(ft.trigger_seq, ft.agent_id)}
            className="inline-flex items-center gap-1 rounded-md bg-background/90 px-2 py-0.5 text-[11px] font-medium text-foreground shadow-xs hover:bg-background disabled:opacity-40"
          >
            <RotateCcw
              size={11}
              className={
                retryingKey === `${ft.trigger_seq}:${ft.agent_id}` ? 'animate-spin' : ''
              }
            />
            重试
          </button>
        </div>
      ))}
    </div>
  )
}

function groupAgentDisplayName(agent: {
  nickname?: string | null
  agent_name?: string | null
  agent_id: string
}): string {
  const nick = typeof agent.nickname === 'string' ? agent.nickname.trim() : ''
  if (nick) return nick
  const name = typeof agent.agent_name === 'string' ? agent.agent_name.trim() : ''
  return name || agent.agent_id
}

function triggerModeShortLabel(settings?: GroupAgentSettingsWithCursor): {
  label: string
  tone: 'default' | 'active' | 'muted'
} {
  if (!settings) return { label: '仅 @', tone: 'default' }
  switch (settings.settings.trigger_mode) {
    case 'subscribed':
      return {
        label: `订阅 ${settings.settings.subscriptions.length}`,
        tone: 'active',
      }
    case 'all':
      return { label: '全员监听', tone: 'active' }
    case 'muted':
      return { label: '已静音', tone: 'muted' }
    default:
      return { label: '仅 @', tone: 'default' }
  }
}

function senderMetaOf(
  ev: GroupEventView,
  agentDisplayMap?: Map<string, string>,
) {
  const isAgent = ev.payload?.sender_type === 'agent'
  const hostLabel = ev.sender_name || shortNode(ev.sender_node_id)
  const agentId =
    typeof ev.payload?.sender_agent_id === 'string' ? ev.payload.sender_agent_id.trim() : ''
  const liveLabel =
    isAgent && agentId ? agentDisplayMap?.get(`${ev.sender_node_id}:${agentId}`) : undefined
  const snapNick =
    typeof ev.payload?.sender_agent_nickname === 'string' && ev.payload.sender_agent_nickname.trim()
      ? ev.payload.sender_agent_nickname.trim()
      : ''
  const snapName =
    typeof ev.payload?.sender_agent_name === 'string' && ev.payload.sender_agent_name.trim()
      ? ev.payload.sender_agent_name.trim()
      : ''
  const agentName = liveLabel || snapNick || snapName || agentId || '智能体'
  return {
    isAgent,
    hostLabel,
    agentId,
    label: isAgent ? agentName : hostLabel,
    identityKey: isAgent ? `agent:${ev.sender_node_id}:${agentId}` : `node:${ev.sender_node_id}`,
  }
}

export function CreateGroupDialog({
  open,
  onOpenChange,
  initialKind,
  hostLabel,
  onCreated,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  initialKind?: GroupKind
  hostLabel?: string
  onCreated: (group: GroupView) => void
}) {
  const queryClient = useQueryClient()
  const [groupKind, setGroupKind] = useState<GroupKind>(
    initialKind === 'mesh_e2ee' ? 'mesh_e2ee' : 'local_chat',
  )
  const [name, setName] = useState('')
  const [description, setDescription] = useState('')
  const [visibility, setVisibility] = useState<GroupVisibility>('invite_only')
  const [requireApproval, setRequireApproval] = useState(true)
  const [initialAgentIds, setInitialAgentIds] = useState<string[]>([])
  const [err, setErr] = useState('')

  useEffect(() => {
    if (open) {
      setGroupKind(initialKind === 'mesh_e2ee' ? 'mesh_e2ee' : 'local_chat')
      setErr('')
    }
  }, [open, initialKind])

  const agentsQuery = useQuery({
    queryKey: ['agents'],
    queryFn: listAgents,
    enabled: open,
    staleTime: 15_000,
  })
  const localAgents = agentsQuery.data ?? []

  const toggleInitialAgent = (id: string) => {
    setInitialAgentIds((curr) =>
      curr.includes(id) ? curr.filter((x) => x !== id) : [...curr, id],
    )
  }

  const mutation = useMutation({
    mutationFn: () =>
      createGroup({
        name,
        description,
        groupKind,
        ...(groupKind === 'local_chat' && initialAgentIds.length > 0
          ? { initialAgentIds }
          : {}),
        ...(groupKind === 'mesh_e2ee'
          ? {
              visibility,
              requireApproval: visibility === 'invite_only' ? true : requireApproval,
            }
          : {}),
      }),
    onSuccess: (grp) => {
      setErr('')
      setName('')
      setDescription('')
      setInitialAgentIds([])
      void queryClient.invalidateQueries({ queryKey: ['groups'] })
      onOpenChange(false)
      onCreated(grp)
    },
    onError: (e) => {
      setErr(e instanceof Error ? e.message : String(e))
    },
  })

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-lg">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            {groupKind === 'local_chat' ? (
              <Bot size={16} className="text-emerald-600 dark:text-emerald-400" />
            ) : (
              <Lock size={16} className="text-emerald-600 dark:text-emerald-400" />
            )}
            {groupKind === 'local_chat' ? '新建本地群聊' : '新建端到端群聊'}
          </DialogTitle>
          <DialogDescription>
            {groupKind === 'local_chat'
              ? '本机离线可用的多智能体协作群聊，无需连接 Hub，支持拉入任意本机智能体并 @提及协作。'
              : hostLabel
                ? `将以「${hostLabel}」作为群主创建，并自动生成本地 AES-256-GCM 端到端群密钥（Hub 无法查看明文）。`
                : '创建后自动生成本地 AES-256-GCM 端到端群密钥，中继 Hub 仅转发密文。'}
          </DialogDescription>
        </DialogHeader>
        <div className="space-y-3 py-1">
          <div className="space-y-1.5">
            <label className="text-xs font-medium text-foreground">群聊类型</label>
            <div className="grid grid-cols-2 gap-1.5">
              <button
                type="button"
                onClick={() => setGroupKind('local_chat')}
                className={`rounded-md border px-2.5 py-2 text-left text-xs transition-colors ${
                  groupKind === 'local_chat'
                    ? 'border-foreground bg-muted text-foreground'
                    : 'border-border text-muted-foreground hover:bg-muted/50'
                }`}
              >
                <div className="flex items-center gap-1 font-medium">
                  <Bot size={12.5} />
                  <span>本地群聊</span>
                </div>
                <div className="mt-0.5 text-[10.5px] opacity-80">单机离线多智能体</div>
              </button>
              <button
                type="button"
                onClick={() => setGroupKind('mesh_e2ee')}
                className={`rounded-md border px-2.5 py-2 text-left text-xs transition-colors ${
                  groupKind === 'mesh_e2ee'
                    ? 'border-foreground bg-muted text-foreground'
                    : 'border-border text-muted-foreground hover:bg-muted/50'
                }`}
              >
                <div className="flex items-center gap-1 font-medium">
                  <Lock size={12.5} />
                  <span>端到端群聊</span>
                </div>
                <div className="mt-0.5 text-[10.5px] opacity-80">跨设备 Hub 加密</div>
              </button>
            </div>
          </div>

          <div className="space-y-1">
            <label className="text-xs font-medium text-foreground">群名称</label>
            <input
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder={
                groupKind === 'local_chat'
                  ? '例如：本机写作与代码协作群'
                  : '例如：家庭设备群 / 项目讨论组'
              }
              maxLength={80}
              className="w-full rounded-md border border-border bg-background px-3 py-2 text-sm text-foreground outline-none focus:border-ring"
              onKeyDown={(e) => {
                if (e.key === 'Enter' && name.trim() && !mutation.isPending) {
                  mutation.mutate()
                }
              }}
            />
          </div>
          <div className="space-y-1">
            <label className="text-xs font-medium text-foreground">群简介（可选）</label>
            <input
              value={description}
              onChange={(e) => setDescription(e.target.value)}
              placeholder="简短说明群用途"
              maxLength={200}
              className="w-full rounded-md border border-border bg-background px-3 py-2 text-sm text-foreground outline-none focus:border-ring"
            />
          </div>

          {groupKind === 'local_chat' && (
            <div className="space-y-1.5">
              <label className="text-xs font-medium text-foreground">
                初始拉入的本机智能体（可选）
              </label>
              {localAgents.length === 0 ? (
                <p className="text-[11px] text-muted-foreground">暂无已创建的本机智能体</p>
              ) : (
                <div className="flex max-h-36 flex-wrap gap-1.5 overflow-y-auto rounded-md border border-border/70 bg-muted/20 p-2">
                  {localAgents.map((a) => {
                    const checked = initialAgentIds.includes(a.id)
                    return (
                      <button
                        key={a.id}
                        type="button"
                        onClick={() => toggleInitialAgent(a.id)}
                        className={`inline-flex items-center gap-1 rounded-full border px-2.5 py-1 text-xs transition-colors ${
                          checked
                            ? 'border-foreground bg-foreground text-background'
                            : 'border-border bg-background text-foreground hover:bg-muted'
                        }`}
                      >
                        <Bot size={11.5} />
                        <span>{a.name || a.id}</span>
                      </button>
                    )
                  })}
                </div>
              )}
            </div>
          )}

          {groupKind === 'mesh_e2ee' && (
            <>
              <div className="space-y-1.5">
                <label className="text-xs font-medium text-foreground">可见范围</label>
                <div className="grid grid-cols-2 gap-2">
                  <button
                    type="button"
                    onClick={() => {
                      setVisibility('invite_only')
                      setRequireApproval(true)
                    }}
                    className={`rounded-md border px-3 py-2 text-left text-xs transition-colors ${
                      visibility === 'invite_only'
                        ? 'border-foreground bg-muted text-foreground'
                        : 'border-border text-muted-foreground hover:bg-muted/50'
                    }`}
                  >
                    <div className="font-medium">私密邀请制（推荐）</div>
                    <div className="mt-0.5 text-[11px] opacity-80">凭邀请链接申请，群主审批入群</div>
                  </button>
                  <button
                    type="button"
                    onClick={() => setVisibility('public')}
                    className={`rounded-md border px-3 py-2 text-left text-xs transition-colors ${
                      visibility === 'public'
                        ? 'border-foreground bg-muted text-foreground'
                        : 'border-border text-muted-foreground hover:bg-muted/50'
                    }`}
                  >
                    <div className="font-medium">Hub 公开可见</div>
                    <div className="mt-0.5 text-[11px] opacity-80">同 Hub 设备可在列表发现</div>
                  </button>
                </div>
              </div>
              {visibility === 'public' && (
                <label className="flex items-center gap-2 text-xs text-muted-foreground">
                  <input
                    type="checkbox"
                    checked={requireApproval}
                    onChange={(e) => setRequireApproval(e.target.checked)}
                    className="rounded border-border"
                  />
                  新成员加入前需要群主/管理员审批
                </label>
              )}
            </>
          )}
          {err && <p className="text-xs text-destructive">{err}</p>}
        </div>
        <DialogFooter>
          <button
            type="button"
            onClick={() => onOpenChange(false)}
            className="rounded-md border border-border px-3 py-1.5 text-xs text-muted-foreground hover:bg-muted hover:text-foreground"
          >
            取消
          </button>
          <button
            type="button"
            disabled={!name.trim() || mutation.isPending}
            onClick={() => mutation.mutate()}
            className="rounded-md bg-foreground px-3.5 py-1.5 text-xs font-medium text-background transition-opacity hover:opacity-90 disabled:opacity-40"
          >
            {mutation.isPending ? '创建中…' : '创建群聊'}
          </button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

export function JoinGroupDialog({
  open,
  onOpenChange,
  onJoined,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  onJoined: (groupId: string) => void
}) {
  const queryClient = useQueryClient()
  const [uri, setUri] = useState('')
  const [message, setMessage] = useState('')
  const [statusMsg, setStatusMsg] = useState('')
  const [err, setErr] = useState('')

  const publicGroups = useQuery({
    queryKey: ['groups', 'public'],
    queryFn: () => listGroups('public'),
    enabled: open,
    staleTime: 15_000,
    retry: false,
  })

  const mutation = useMutation({
    mutationFn: (targetUri: string) => joinGroupByInvite(targetUri, message),
    onSuccess: (outcome) => {
      setErr('')
      void queryClient.invalidateQueries({ queryKey: ['groups'] })
      if (outcome.alreadyMember || outcome.joinRequest?.status === 'approved') {
        setUri('')
        setMessage('')
        setStatusMsg('')
        onOpenChange(false)
        if (outcome.groupId) onJoined(outcome.groupId)
      } else {
        setStatusMsg(
          outcome.keyImported
            ? `已导入端到端群密钥并提交入群申请（${outcome.groupId}），待群主批准后即可进入聊天。`
            : `已提交入群申请（${outcome.groupId}），等待群主审核通过（批准时会自动加密下发群密钥）。`,
        )
      }
    },
    onError: (e) => {
      setStatusMsg('')
      setErr(e instanceof Error ? e.message : String(e))
    },
  })

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <UserPlus size={16} />
            加入端到端群聊
          </DialogTitle>
          <DialogDescription>
            粘贴群聊邀请链接（含端到端群密钥）或群 ID；如已在群内，粘贴邀请链接也可直接导入群密钥解锁历史消息。
          </DialogDescription>
        </DialogHeader>
        <div className="space-y-3 py-1">
          <div className="space-y-1">
            <label className="text-xs font-medium text-foreground">邀请链接或群 ID</label>
            <textarea
              rows={2}
              value={uri}
              onChange={(e) => setUri(e.target.value)}
              placeholder="astmora://group-invite?group=grp_...&key=... 或 grp_..."
              className="w-full resize-none rounded-md border border-border bg-background px-3 py-2 font-mono text-xs text-foreground outline-none focus:border-ring"
            />
          </div>
          <div className="space-y-1">
            <label className="text-xs font-medium text-foreground">申请附言（可选）</label>
            <input
              value={message}
              onChange={(e) => setMessage(e.target.value)}
              placeholder="例如：我是手机端 / 我的笔记本"
              maxLength={120}
              className="w-full rounded-md border border-border bg-background px-3 py-2 text-sm text-foreground outline-none focus:border-ring"
            />
          </div>

          {(publicGroups.data?.groups.length ?? 0) > 0 && (
            <div className="space-y-1.5 border-t border-border pt-2.5">
              <div className="text-[11px] font-medium text-muted-foreground">当前 Hub 公开群</div>
              <div className="max-h-36 space-y-1 overflow-y-auto">
                {publicGroups.data!.groups.map((g) => (
                  <div
                    key={g.id}
                    className="flex items-center justify-between gap-2 rounded-md border border-border/70 px-2.5 py-1.5 text-xs"
                  >
                    <div className="min-w-0">
                      <div className="truncate font-medium text-foreground">{g.name}</div>
                      <div className="truncate text-[11px] text-muted-foreground">
                        {g.member_count} 成员 · {g.id}
                      </div>
                    </div>
                    <button
                      type="button"
                      disabled={mutation.isPending}
                      onClick={() => mutation.mutate(g.id)}
                      className="shrink-0 rounded border border-border px-2 py-1 text-[11px] text-foreground hover:bg-muted"
                    >
                      申请加入
                    </button>
                  </div>
                ))}
              </div>
            </div>
          )}

          {statusMsg && (
            <div className="rounded-md border border-emerald-500/30 bg-emerald-500/10 px-3 py-2 text-xs text-emerald-700 dark:text-emerald-300">
              {statusMsg}
            </div>
          )}
          {err && <p className="text-xs text-destructive">{err}</p>}
        </div>
        <DialogFooter>
          <button
            type="button"
            onClick={() => onOpenChange(false)}
            className="rounded-md border border-border px-3 py-1.5 text-xs text-muted-foreground hover:bg-muted hover:text-foreground"
          >
            关闭
          </button>
          <button
            type="button"
            disabled={!uri.trim() || mutation.isPending}
            onClick={() => mutation.mutate(uri)}
            className="rounded-md bg-foreground px-3.5 py-1.5 text-xs font-medium text-background transition-opacity hover:opacity-90 disabled:opacity-40"
          >
            {mutation.isPending ? '提交中…' : '加入群聊'}
          </button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

type MentionTarget = {
  key: string
  label: string
  hostName: string
  role?: string
  nodeId: string
  agentId?: string
  isAgent: boolean
  online: boolean
  isAllAgents?: boolean
}

type ConfirmGroupAction =
  | { kind: 'delete_file'; fileId: string; label: string }
  | { kind: 'remove_agent'; agent: GroupAgentView; label: string }
  | { kind: 'kick_member'; nodeId: string; label: string }

function shouldCollapseLongGroupMessage(body: string): boolean {
  if (!body) return false
  if (body.length > 680) return true
  const lineCount = body.split('\n').length
  return lineCount > 12
}

interface GroupMessageRowProps {
  groupId: string
  ev: GroupEventView
  index: number
  showTimeDivider: boolean
  showUnreadDivider: boolean
  groupedWithPrev: boolean
  mine: boolean
  meta: ReturnType<typeof senderMetaOf>
  replySeq: number | null
  quotedEvent: GroupEventView | null
  quotedMeta: ReturnType<typeof senderMetaOf> | null
  isLocked: boolean
  isHighlighted: boolean
  isFailedAgent: boolean
  isFailedResolved: boolean
  hasLocalAgentMention: boolean
  unmatchedFailedTurns: GroupFailedTurn[]
  attachedFiles: GroupFileView[]
  copiedSeq: number | null
  retryPending: boolean
  retryingKey: string | null
  onNodeRef: (seq: number, node: HTMLDivElement | null) => void
  onJumpToSeq: (seq: number) => void
  onCopyBody: (seq: number, body: string) => void
  onQuoteMessage: (ev: GroupEventView) => void
  onMentionSender: (ev: GroupEventView) => void
  onRetry: (seq: number, agentId?: string) => void
  onPreviewFile: (file: GroupFileView) => void
  onReuseFile: (file: GroupFileView) => void
}

const GroupMessageRow = memo(function GroupMessageRow({
  groupId,
  ev,
  index,
  showTimeDivider,
  showUnreadDivider,
  groupedWithPrev,
  mine,
  meta,
  replySeq,
  quotedEvent,
  quotedMeta,
  isLocked,
  isHighlighted,
  isFailedAgent,
  isFailedResolved,
  hasLocalAgentMention,
  unmatchedFailedTurns,
  attachedFiles,
  copiedSeq,
  retryPending,
  retryingKey,
  onNodeRef,
  onJumpToSeq,
  onCopyBody,
  onQuoteMessage,
  onMentionSender,
  onRetry,
  onPreviewFile,
  onReuseFile,
}: GroupMessageRowProps) {
  const [expanded, setExpanded] = useState(false)
  const isCollapsibleMine = mine && !isLocked && shouldCollapseLongGroupMessage(ev.body)

  if (isSystemEvent(ev)) {
    return (
      <div
        data-seq={ev.seq}
        ref={(node) => onNodeRef(ev.seq, node)}
        className="my-3 flex flex-col items-center gap-2"
      >
        {showUnreadDivider && (
          <div className="my-2 flex w-full items-center gap-3">
            <div className="h-px flex-1 bg-brand/35" />
            <span className="shrink-0 rounded-full bg-brand/12 px-2.5 py-0.5 text-[10.5px] font-medium text-brand dark:bg-brand/18 dark:text-brand-bright">
              以下为新消息
            </span>
            <div className="h-px flex-1 bg-brand/35" />
          </div>
        )}
        {showTimeDivider && (
          <span className="text-[11px] tabular-nums text-muted-foreground/75">
            {formatDividerTime(ev.created_at)}
          </span>
        )}
        <span className="rounded-full bg-muted/40 px-2.5 py-0.5 text-[11px] text-muted-foreground/85">
          {systemEventText(ev)}
        </span>
      </div>
    )
  }

  return (
    <div
      data-seq={ev.seq}
      ref={(node) => onNodeRef(ev.seq, node)}
      className={groupedWithPrev ? 'mt-1.5' : index === 0 ? '' : 'mt-5'}
    >
      {showUnreadDivider && (
        <div className="mb-4 flex items-center gap-3">
          <div className="h-px flex-1 bg-brand/35" />
          <span className="shrink-0 rounded-full bg-brand/12 px-2.5 py-0.5 text-[10.5px] font-medium text-brand dark:bg-brand/18 dark:text-brand-bright">
            以下为新消息
          </span>
          <div className="h-px flex-1 bg-brand/35" />
        </div>
      )}

      {showTimeDivider && (
        <div className="mb-4 flex items-center gap-3">
          <div className="h-px flex-1 bg-gradient-to-r from-transparent via-border/60 to-border/60" />
          <span className="shrink-0 text-[11px] font-medium tabular-nums text-muted-foreground/75">
            {formatDividerTime(ev.created_at)}
          </span>
          <div className="h-px flex-1 bg-gradient-to-l from-transparent via-border/60 to-border/60" />
        </div>
      )}

      {mine ? (
        /* My Message: Aligned with Astmora 1v1 MineBubble + long collapse + unified clock */
        <div className="flex w-full justify-end">
          <div className="group/mine relative flex min-w-0 max-w-[min(84%,42rem)] flex-col items-end">
            <div
              className={`w-fit max-w-full rounded-[18px] rounded-tr-[5px] border px-3.5 py-2.5 text-[14.5px] leading-[1.58] transition-shadow ${
                isHighlighted ? 'ring-2 ring-brand/60' : ''
              } ${
                isLocked
                  ? 'border-amber-500/35 bg-amber-500/10 text-amber-800 dark:text-amber-200'
                  : 'border-user-bubble-border bg-user-bubble text-foreground shadow-[0_1px_2px_rgba(15,23,42,0.04)] dark:shadow-[inset_0_1px_0_rgba(255,255,255,0.03)]'
              }`}
            >
              {replySeq && (
                <button
                  type="button"
                  onClick={() => onJumpToSeq(replySeq)}
                  className="mb-2 flex w-full items-center gap-1.5 rounded-md border-s-2 border-brand/55 bg-black/[0.04] px-2 py-1 text-left text-[11.5px] text-muted-foreground transition-colors hover:bg-black/[0.07] dark:bg-white/[0.05] dark:hover:bg-white/[0.09]"
                >
                  <span className="shrink-0 font-medium text-foreground/80">
                    {quotedMeta ? quotedMeta.label : `#${replySeq}`}
                  </span>
                  <span className="truncate">
                    {quotedEvent ? singleLineExcerpt(quotedEvent.body, 52) : '查看原消息'}
                  </span>
                </button>
              )}
              {isLocked ? (
                <p className="whitespace-pre-wrap break-words text-xs">{ev.body}</p>
              ) : (
                <div className="relative">
                  <div
                    className={
                      isCollapsibleMine && !expanded ? 'max-h-[260px] overflow-hidden' : ''
                    }
                  >
                    <ChatMarkdownBody
                      text={ev.body}
                      mine
                      linkifyWorkspacePaths={false}
                      highlightMentions
                    />
                  </div>
                  {isCollapsibleMine && !expanded && (
                    <div className="chat-user-fade pointer-events-none absolute inset-x-0 bottom-0 h-14" />
                  )}
                  {isCollapsibleMine && (
                    <button
                      type="button"
                      onClick={() => setExpanded((prev) => !prev)}
                      className="mt-1.5 inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[11.5px] font-medium text-brand transition-colors hover:bg-brand/10 dark:text-brand-bright"
                    >
                      {expanded ? (
                        <>
                          <ChevronUp size={12.5} />
                          <span>收起长消息</span>
                        </>
                      ) : (
                        <>
                          <ChevronDown size={12.5} />
                          <span>展开全文</span>
                        </>
                      )}
                    </button>
                  )}
                </div>
              )}
              <GroupMessageFiles
                groupId={groupId}
                files={attachedFiles}
                mine
                onPreviewFile={onPreviewFile}
                onReuseFile={onReuseFile}
              />
            </div>

            {/* Safe inline bottom-end footer: touch-visible, zero left-edge clipping */}
            <div className="mt-1 flex items-center justify-end gap-1 text-muted-foreground">
              <div className="flex items-center gap-0.5 opacity-75 transition-opacity md:opacity-0 md:group-hover/mine:opacity-100 md:focus-within:opacity-100">
                {hasLocalAgentMention && (
                  <button
                    type="button"
                    aria-label="重新触发智能体回复"
                    title="重新触发智能体回复"
                    disabled={retryPending}
                    onClick={() => onRetry(ev.seq)}
                    className="inline-flex size-6 items-center justify-center rounded-md hover:bg-accent hover:text-foreground disabled:opacity-40"
                  >
                    <RotateCcw
                      size={12.5}
                      strokeWidth={1.6}
                      className={retryingKey === `${ev.seq}:` ? 'animate-spin' : ''}
                    />
                  </button>
                )}
                <button
                  type="button"
                  aria-label="引用回复"
                  title="引用回复"
                  onClick={() => onQuoteMessage(ev)}
                  className="inline-flex size-6 items-center justify-center rounded-md hover:bg-accent hover:text-foreground"
                >
                  <CornerUpLeft size={13} strokeWidth={1.5} />
                </button>
                <button
                  type="button"
                  aria-label={copiedSeq === ev.seq ? '已复制' : '复制消息'}
                  title="复制"
                  onClick={() => onCopyBody(ev.seq, ev.body)}
                  className="inline-flex size-6 items-center justify-center rounded-md hover:bg-accent hover:text-foreground"
                >
                  {copiedSeq === ev.seq ? (
                    <Check size={13} strokeWidth={1.5} />
                  ) : (
                    <Copy size={13} strokeWidth={1.5} />
                  )}
                </button>
              </div>
              <span className="px-0.5 text-[11px] tabular-nums text-muted-foreground/70">
                {formatClock(ev.created_at)}
              </span>
            </div>

            <FailedTurnRetryChips
              turns={unmatchedFailedTurns}
              alignEnd
              isPending={retryPending}
              retryingKey={retryingKey}
              onRetry={(seq, agentId) => onRetry(seq, agentId)}
            />
          </div>
        </div>
      ) : meta.isAgent ? (
        /* Agent Reply: Editorial Borderless Astmora 1v1 Flow */
        <div
          className={`group/msg flex w-full items-start gap-3 rounded-xl transition-shadow ${
            isHighlighted ? 'ring-2 ring-brand/60 ring-offset-4 ring-offset-background' : ''
          }`}
        >
          {groupedWithPrev ? (
            <div className="w-7 shrink-0" />
          ) : (
            <button
              type="button"
              onClick={() => onMentionSender(ev)}
              title={`@ ${meta.label}`}
              className="mt-0.5 shrink-0 transition-opacity hover:opacity-80"
            >
              <Face
                name={meta.label}
                seed={meta.agentId || meta.label}
                className="size-7 text-[11px]"
              />
            </button>
          )}

          <div className="min-w-0 flex-1">
            {!groupedWithPrev && (
              <div className="mb-1.5 flex flex-wrap items-center gap-1.5 text-xs">
                <button
                  type="button"
                  onClick={() => onMentionSender(ev)}
                  className="font-semibold text-foreground hover:underline"
                >
                  {meta.label}
                </button>
                <span className="rounded-md bg-muted/70 px-1.5 py-0.5 text-[10.5px] text-muted-foreground">
                  {meta.hostLabel}
                </span>
                {ev.payload?.from_background_fork === true && (
                  <span className="inline-flex items-center gap-1 rounded-md bg-brand/12 px-1.5 py-0.5 text-[10px] font-medium text-brand dark:bg-brand/18 dark:text-brand-bright">
                    <GitBranch size={10} />
                    子窗口交付
                  </span>
                )}
              </div>
            )}

            {replySeq && (
              <button
                type="button"
                onClick={() => onJumpToSeq(replySeq)}
                className="mb-2 inline-flex max-w-full items-center gap-1.5 rounded-md border-s-2 border-brand/50 bg-muted/45 px-2.5 py-1 text-left text-[11.5px] text-muted-foreground transition-colors hover:bg-muted/80"
              >
                <CornerUpLeft size={11} className="shrink-0 opacity-70" />
                <span className="shrink-0 font-medium text-foreground/80">
                  {quotedMeta ? quotedMeta.label : `#${replySeq}`}
                </span>
                <span className="truncate">
                  {quotedEvent ? singleLineExcerpt(quotedEvent.body, 72) : '定位原问题'}
                </span>
              </button>
            )}

            <div className="w-full max-w-full py-0.5 text-[15px] leading-[1.65] text-foreground">
              {isLocked ? (
                <p className="rounded-lg border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-xs text-amber-800 dark:text-amber-200">
                  {ev.body}
                </p>
              ) : isFailedAgent ? (
                <div className="rounded-xl border border-destructive/30 bg-destructive/5 px-3.5 py-2.5 text-xs">
                  <div className="flex items-start gap-2">
                    <AlertCircle size={15} className="mt-0.5 shrink-0 text-destructive" />
                    <div className="min-w-0 flex-1 space-y-2">
                      <p className="whitespace-pre-wrap break-words leading-relaxed text-destructive dark:text-red-300">
                        {ev.body}
                      </p>
                      <div className="flex flex-wrap items-center gap-2">
                        <button
                          type="button"
                          disabled={retryPending}
                          onClick={() => onRetry(replySeq ?? ev.seq, meta.agentId || undefined)}
                          className="inline-flex items-center gap-1 rounded-md border border-destructive/35 bg-background px-2.5 py-1 text-[11.5px] font-medium text-foreground transition-colors hover:bg-muted disabled:opacity-40"
                        >
                          <RotateCcw
                            size={12}
                            className={
                              retryingKey === `${replySeq ?? ev.seq}:${meta.agentId || ''}`
                                ? 'animate-spin'
                                : ''
                            }
                          />
                          <span>重试</span>
                        </button>
                        {isFailedResolved && (
                          <span className="text-[11px] text-emerald-600 dark:text-emerald-400">
                            已重试解决
                          </span>
                        )}
                      </div>
                    </div>
                  </div>
                </div>
              ) : (
                <ChatMarkdownBody
                  text={ev.body}
                  mine={false}
                  linkifyWorkspacePaths={false}
                  highlightMentions
                />
              )}
              <GroupMessageFiles
                groupId={groupId}
                files={attachedFiles}
                onPreviewFile={onPreviewFile}
                onReuseFile={onReuseFile}
              />
            </div>

            {/* Quiet 1v1 TurnFooter-style action bar */}
            <div className="mt-1.5 flex items-center gap-0.5 text-muted-foreground">
              <button
                type="button"
                aria-label={copiedSeq === ev.seq ? '已复制' : '复制消息'}
                title="复制"
                onClick={() => onCopyBody(ev.seq, ev.body)}
                className="inline-flex size-7 items-center justify-center rounded-md hover:bg-accent hover:text-foreground"
              >
                {copiedSeq === ev.seq ? (
                  <Check size={14} strokeWidth={1.5} />
                ) : (
                  <Copy size={14} strokeWidth={1.5} />
                )}
              </button>
              <button
                type="button"
                aria-label="追问 / 引用回复"
                title="追问（引用并自动 @ 该智能体）"
                onClick={() => onQuoteMessage(ev)}
                className="inline-flex size-7 items-center justify-center rounded-md hover:bg-accent hover:text-foreground"
              >
                <CornerUpLeft size={14} strokeWidth={1.5} />
              </button>
              <button
                type="button"
                aria-label={`@ ${meta.label}`}
                title={`@ ${meta.label}`}
                onClick={() => onMentionSender(ev)}
                className="inline-flex size-7 items-center justify-center rounded-md hover:bg-accent hover:text-foreground"
              >
                <AtSign size={13.5} strokeWidth={1.5} />
              </button>
              <span className="px-1.5 text-[11px] tabular-nums text-muted-foreground/75">
                {formatClock(ev.created_at)}
              </span>
            </div>
          </div>
        </div>
      ) : (
        /* Other Human Peer Message */
        <div className="group/msg flex items-start gap-3">
          {groupedWithPrev ? (
            <div className="w-7 shrink-0" />
          ) : (
            <button
              type="button"
              onClick={() => onMentionSender(ev)}
              title={`@ ${meta.label}`}
              className="mt-0.5 shrink-0 transition-opacity hover:opacity-80"
            >
              <Face name={meta.label} seed={ev.sender_node_id} className="size-7 text-[11px]" />
            </button>
          )}

          <div className="min-w-0 max-w-[min(84%,42rem)]">
            {!groupedWithPrev && (
              <div className="mb-1 flex items-center gap-2 text-xs">
                <button
                  type="button"
                  onClick={() => onMentionSender(ev)}
                  className="font-medium text-foreground/90 hover:underline"
                >
                  {meta.label}
                </button>
              </div>
            )}
            <div
              className={`w-fit max-w-full rounded-[16px] rounded-tl-[5px] border px-3.5 py-2.5 text-[14.5px] leading-[1.55] transition-shadow ${
                isHighlighted ? 'ring-2 ring-brand/60' : ''
              } ${
                isLocked
                  ? 'border-amber-500/35 bg-amber-500/10 text-amber-800 dark:text-amber-200'
                  : 'border-border bg-card/75 text-foreground'
              }`}
            >
              {replySeq && (
                <button
                  type="button"
                  onClick={() => onJumpToSeq(replySeq)}
                  className="mb-2 flex w-full items-center gap-1.5 rounded-md border-s-2 border-brand/50 bg-muted/60 px-2 py-1 text-left text-[11.5px] text-muted-foreground transition-colors hover:bg-muted"
                >
                  <span className="shrink-0 font-medium text-foreground/80">
                    {quotedMeta ? quotedMeta.label : `#${replySeq}`}
                  </span>
                  <span className="truncate">
                    {quotedEvent ? singleLineExcerpt(quotedEvent.body, 52) : '查看原消息'}
                  </span>
                </button>
              )}
              {isLocked ? (
                <p className="whitespace-pre-wrap break-words text-xs">{ev.body}</p>
              ) : (
                <ChatMarkdownBody
                  text={ev.body}
                  mine={false}
                  compact
                  linkifyWorkspacePaths={false}
                  highlightMentions
                />
              )}
              <GroupMessageFiles
                groupId={groupId}
                files={attachedFiles}
                onPreviewFile={onPreviewFile}
                onReuseFile={onReuseFile}
              />
            </div>
            <div className="mt-1 flex items-center gap-1 text-muted-foreground">
              <div className="flex items-center gap-0.5 opacity-75 transition-opacity md:opacity-0 md:group-hover/msg:opacity-100 md:focus-within:opacity-100">
                {hasLocalAgentMention && (
                  <button
                    type="button"
                    title="重新触发智能体回复"
                    disabled={retryPending}
                    onClick={() => onRetry(ev.seq)}
                    className="inline-flex size-6 items-center justify-center rounded-md hover:bg-accent hover:text-foreground disabled:opacity-40"
                  >
                    <RotateCcw
                      size={12.5}
                      strokeWidth={1.6}
                      className={retryingKey === `${ev.seq}:` ? 'animate-spin' : ''}
                    />
                  </button>
                )}
                <button
                  type="button"
                  title="引用回复"
                  onClick={() => onQuoteMessage(ev)}
                  className="inline-flex size-6 items-center justify-center rounded-md hover:bg-accent hover:text-foreground"
                >
                  <CornerUpLeft size={13} strokeWidth={1.5} />
                </button>
                <button
                  type="button"
                  title={copiedSeq === ev.seq ? '已复制' : '复制'}
                  onClick={() => onCopyBody(ev.seq, ev.body)}
                  className="inline-flex size-6 items-center justify-center rounded-md hover:bg-accent hover:text-foreground"
                >
                  {copiedSeq === ev.seq ? (
                    <Check size={13} strokeWidth={1.5} />
                  ) : (
                    <Copy size={13} strokeWidth={1.5} />
                  )}
                </button>
              </div>
              <span className="px-0.5 text-[11px] tabular-nums text-muted-foreground/75">
                {formatClock(ev.created_at)}
              </span>
            </div>
            <FailedTurnRetryChips
              turns={unmatchedFailedTurns}
              isPending={retryPending}
              retryingKey={retryingKey}
              onRetry={(seq, agentId) => onRetry(seq, agentId)}
            />
          </div>
        </div>
      )}
    </div>
  )
})

type ReplyTarget = {
  seq: number
  senderLabel: string
  excerpt: string
  isAgent: boolean
  nodeId: string
  agentId?: string
}

type InspectorTab = 'files' | 'agents' | 'members' | 'settings'

type PendingGroupAttachment =
  | {
      kind: 'local'
      key: string
      file: File
      previewUrl?: string
    }
  | {
      kind: 'space'
      key: string
      file: GroupFileView
    }

type InlineMentionState = {
  start: number
  end: number
  query: string
}

type TypingAgentEntry = {
  agentId: string
  agentName: string
  nodeId?: string
  expiresAtMs?: number
  searchCount?: number
  toolCount?: number
  activeTool?: string
  toolPreview?: string
  startedAtMs?: number
}

type ActiveTypingEntry = {
  key: string
  agentId: string
  agentName: string
  nodeId?: string
  isRemote: boolean
  hostName?: string
  searchCount?: number
  toolCount?: number
  activeTool?: string
  toolPreview?: string
  startedAtMs?: number
}

function parseTimestampMs(iso?: string | null): number | undefined {
  if (!iso) return undefined
  const ms = Date.parse(iso)
  return Number.isFinite(ms) && ms > 0 ? ms : undefined
}

function isRemoteTypingNode(
  nodeId: string | null | undefined,
  selfNodeId: string,
): boolean {
  const cleanNode = (nodeId ?? '').trim()
  if (!cleanNode) return false
  return !selfNodeId || cleanNode !== selfNodeId
}

function typingEntryKey(
  nodeId: string | null | undefined,
  agentId: string,
  selfNodeId: string,
): string {
  return isRemoteTypingNode(nodeId, selfNodeId)
    ? `${nodeId!.trim()}:${agentId}`
    : `local:${agentId}`
}

function detectInlineMention(text: string, caret: number): InlineMentionState | null {
  const before = text.slice(0, caret)
  const atIdx = before.lastIndexOf('@')
  if (atIdx < 0) return null
  if (atIdx > 0) {
    const prev = before[atIdx - 1]
    if (!/[\s,，。！？；：()（）【】\n]/.test(prev)) return null
  }
  const query = before.slice(atIdx + 1)
  if (query.length > 28 || /[\s\n]/.test(query)) return null
  return { start: atIdx, end: caret, query }
}

export function GroupChatPane({
  groupId,
  group,
  selfNodeId,
  selfDeviceName,
  rosterOpen,
  onOpenRoster,
  onBackMobile,
  onGroupRemoved,
  embeddedInDock = false,
  dockHeaderActions,
  draftRefAttachment,
}: {
  groupId: string
  group?: GroupView | null
  selfNodeId?: string
  selfDeviceName?: string
  rosterOpen: boolean
  onOpenRoster: () => void
  onBackMobile: () => void
  onGroupRemoved?: () => void
  embeddedInDock?: boolean
  dockHeaderActions?: ReactNode
  draftRefAttachment?: {
    label: string
    headerLine: string
    extraPayload?: Record<string, unknown>
    onClear: () => void
  } | null
}) {
  const groupKind = effectiveGroupKind(group ?? { id: groupId })
  const isLocalChat = groupKind === 'local_chat'
  const isLocalOnly = isLocalChat

  const queryClient = useQueryClient()
  const [draft, setDraft] = useState('')
  const [mentions, setMentions] = useState<MentionTarget[]>([])
  const [replyTo, setReplyTo] = useState<ReplyTarget | null>(null)
  const [typingAgents, setTypingAgents] = useState<Record<string, TypingAgentEntry>>({})
  const [inlineMention, setInlineMention] = useState<InlineMentionState | null>(null)
  const [mentionActiveIdx, setMentionActiveIdx] = useState(0)
  const [inviteOpen, setInviteOpen] = useState(false)
  const [inspectorOpen, setInspectorOpen] = useState(false)
  const [inspectorTab, setInspectorTab] = useState<InspectorTab>('agents')
  const [keyImportOpen, setKeyImportOpen] = useState(false)
  const [keyInput, setKeyInput] = useState('')
  const [keyErr, setKeyErr] = useState('')
  const [copiedInvite, setCopiedInvite] = useState(false)
  const [copiedSeq, setCopiedSeq] = useState<number | null>(null)
  const [highlightedSeq, setHighlightedSeq] = useState<number | null>(null)
  const [retryingKey, setRetryingKey] = useState<string | null>(null)
  const [sendErr, setSendErr] = useState('')
  const [isNearBottom, setIsNearBottom] = useState(true)
  const [unseenCount, setUnseenCount] = useState(0)
  const [pendingAttachments, setPendingAttachments] = useState<PendingGroupAttachment[]>([])
  const [isDraggingFiles, setIsDraggingFiles] = useState(false)
  const [fileSearch, setFileSearch] = useState('')
  const [fileFilter, setFileFilter] = useState<'all' | 'image' | 'doc'>('all')
  const [fileViewMode, setFileViewMode] = useState<'list' | 'grid'>('list')
  const [previewFile, setPreviewFile] = useState<GroupFileView | null>(null)
  const [spaceUploadErr, setSpaceUploadErr] = useState('')
  const [configAgent, setConfigAgent] = useState<GroupAgentView | null>(null)
  const [loadingOlder, setLoadingOlder] = useState(false)
  const [searchOpen, setSearchOpen] = useState(false)
  const [searchKeyword, setSearchKeyword] = useState('')
  const [searchSender, setSearchSender] = useState('')
  const [searchHitIdx, setSearchHitIdx] = useState(0)
  const [jumpingSeq, setJumpingSeq] = useState<number | null>(null)
  const [jumpErr, setJumpErr] = useState('')
  const [announcementDismissed, setAnnouncementDismissed] = useState(false)
  const [initialReadSeq, setInitialReadSeq] = useState<number | null>(null)
  const [confirmAction, setConfirmAction] = useState<ConfirmGroupAction | null>(null)
  const [actionErr, setActionErr] = useState('')

  const latestGroupIdRef = useRef(groupId)
  latestGroupIdRef.current = groupId
  const syncInFlightRef = useRef(false)
  const syncPendingRef = useRef(false)
  const scrollBoxRef = useRef<HTMLDivElement | null>(null)
  const scrollEndRef = useRef<HTMLDivElement | null>(null)
  const textareaRef = useRef<HTMLTextAreaElement | null>(null)
  const searchInputRef = useRef<HTMLInputElement | null>(null)
  const fileInputRef = useRef<HTMLInputElement | null>(null)
  const spaceUploadInputRef = useRef<HTMLInputElement | null>(null)
  const msgNodeMapRef = useRef<Map<number, HTMLDivElement>>(new Map())
  const highlightTimerRef = useRef<number | null>(null)
  const pendingJumpSeqRef = useRef<number | null>(null)
  const lastMarkedSeqRef = useRef<number>(0)
  const prevLatestSeqRef = useRef<number>(0)
  const forceScrollNextRef = useRef<boolean>(true)
  const dragDepthRef = useRef<number>(0)
  const lastCompositionEndRef = useRef<number>(0)
  const pendingAttachmentsRef = useRef<PendingGroupAttachment[]>([])
  pendingAttachmentsRef.current = pendingAttachments

  const eventsQuery = useQuery({
    queryKey: ['group-events', groupId],
    queryFn: async () => {
      const fresh = await getGroupEvents(groupId, 0, 80)
      // Preserve any previously loaded older history so 30s refetches / sends never wipe scroll history.
      const prev = queryClient.getQueryData<GroupEventsPage>(['group-events', groupId])
      if (prev && prev.events.length > 0 && fresh.events.length > 0) {
        const prevOldest = prev.events[0].seq
        const freshOldest = fresh.events[0].seq
        if (prevOldest < freshOldest) {
          const merged = mergeGroupEventsBySeq(prev.events, fresh.events)
          return {
            ...fresh,
            events: merged,
            hasMore: merged.length > 0 && merged[0].seq <= 1 ? false : prev.hasMore,
          }
        }
      }
      return fresh
    },
    enabled: Boolean(groupId),
    staleTime: 10_000,
    refetchInterval: 30_000,
    refetchOnWindowFocus: false,
  })

  const membersQuery = useQuery({
    queryKey: ['group-members', groupId],
    queryFn: () => listGroupMembers(groupId),
    enabled: Boolean(groupId),
    staleTime: 15_000,
  })

  const groupAgentsQuery = useQuery({
    queryKey: ['group-agents', groupId],
    queryFn: () => listGroupAgents(groupId),
    enabled: Boolean(groupId),
    staleTime: 15_000,
  })

  const groupAgentSettingsQuery = useQuery({
    queryKey: ['group-agent-settings', groupId],
    queryFn: () => listGroupAgentSettings(groupId),
    enabled: Boolean(groupId),
    staleTime: 15_000,
  })

  const localAgentsQuery = useQuery({
    queryKey: ['agents'],
    queryFn: listAgents,
    enabled: inspectorOpen,
    staleTime: 15_000,
  })

  const requestsQuery = useQuery({
    queryKey: ['group-join-requests', groupId],
    queryFn: () => listGroupJoinRequests(groupId),
    enabled: Boolean(groupId) && !isLocalOnly,
    staleTime: 15_000,
    retry: false,
  })

  const inviteQuery = useQuery({
    queryKey: ['group-invite', groupId],
    queryFn: () => getGroupInvite(groupId),
    enabled: inviteOpen && Boolean(groupId) && !isLocalOnly,
    staleTime: 60_000,
  })

  const filesQuery = useQuery({
    queryKey: ['group-files', groupId],
    queryFn: () => listGroupFiles(groupId, 200),
    enabled: Boolean(groupId),
    staleTime: 15_000,
  })

  const groupFiles = filesQuery.data?.files ?? []
  const storageBackend = filesQuery.data?.storageBackend ?? 'local'
  const totalGroupBytes = useMemo(
    () => groupFiles.reduce((acc, f) => acc + (Number(f.size_bytes) || 0), 0),
    [groupFiles],
  )
  const groupFileCounts = useMemo(() => {
    let images = 0
    for (const f of groupFiles) {
      if (f.is_image || isImageMime(f.mime_type)) images += 1
    }
    return { all: groupFiles.length, image: images, doc: groupFiles.length - images }
  }, [groupFiles])
  const filteredGroupFiles = useMemo(() => {
    const q = fileSearch.trim().toLowerCase()
    return groupFiles.filter((f) => {
      if (fileFilter === 'image' && !f.is_image && !isImageMime(f.mime_type)) return false
      if (fileFilter === 'doc' && (f.is_image || isImageMime(f.mime_type))) return false
      if (!q) return true
      return (
        f.file_name.toLowerCase().includes(q) ||
        f.uploader_name.toLowerCase().includes(q)
      )
    })
  }, [groupFiles, fileSearch, fileFilter])

  const effectiveSelfNodeId = isLocalOnly
    ? eventsQuery.data?.selfNodeId || 'local-host'
    : eventsQuery.data?.selfNodeId || selfNodeId || ''
  const effectiveSelfName = eventsQuery.data?.selfDeviceName || selfDeviceName || ''
  const members = membersQuery.data ?? []
  const groupAgents = groupAgentsQuery.data ?? []
  const localAgents = localAgentsQuery.data ?? []
  const groupAvatarMembers = useMemo<GroupAvatarMember[]>(() => {
    const out: GroupAvatarMember[] = []
    const seenAgents = new Set<string>()
    const seenNodes = new Set<string>()
    for (const ga of groupAgents) {
      if (out.length >= 9) break
      if (seenAgents.has(ga.agent_id)) continue
      seenAgents.add(ga.agent_id)
      out.push({
        id: ga.agent_id,
        agentId: ga.agent_id,
        name: groupAgentDisplayName(ga),
      })
    }
    for (const m of members) {
      if (out.length >= 9) break
      if (seenNodes.has(m.node_id)) continue
      seenNodes.add(m.node_id)
      const isSelf =
        (Boolean(effectiveSelfNodeId) && m.node_id === effectiveSelfNodeId) ||
        m.node_id === 'local-host'
      out.push({
        id: m.node_id,
        name: m.device_name || m.node_id,
        isSelf,
      })
    }
    return out
  }, [groupAgents, members, effectiveSelfNodeId])

  const agentDisplayMap = useMemo(() => {
    const map = new Map<string, string>()
    for (const ga of groupAgents) {
      map.set(`${ga.node_id}:${ga.agent_id}`, groupAgentDisplayName(ga))
    }
    return map
  }, [groupAgents])

  const settingsByAgentId = useMemo(() => {
    const map = new Map<string, GroupAgentSettingsWithCursor>()
    for (const item of groupAgentSettingsQuery.data ?? []) {
      map.set(item.settings.agent_id, item)
    }
    return map
  }, [groupAgentSettingsQuery.data])

  const addableLocalAgents = useMemo(() => {
    const existing = new Set(
      groupAgents.filter((a) => a.node_id === effectiveSelfNodeId).map((a) => a.agent_id),
    )
    return localAgents.filter((a) => !existing.has(a.id))
  }, [groupAgents, localAgents, effectiveSelfNodeId])

  const sortedMembers = useMemo(
    () =>
      [...members].sort((a, b) => {
        if (a.role === 'owner' && b.role !== 'owner') return -1
        if (b.role === 'owner' && a.role !== 'owner') return 1
        if (a.online !== b.online) return a.online ? -1 : 1
        return (a.device_name || a.node_id).localeCompare(b.device_name || b.node_id)
      }),
    [members],
  )

  const myMember = useMemo(
    () => members.find((m) => m.node_id === effectiveSelfNodeId) ?? null,
    [members, effectiveSelfNodeId],
  )
  const canManage = myMember?.role === 'owner' || myMember?.role === 'admin'
  const pendingRequests = useMemo(
    () => (requestsQuery.data ?? []).filter((r) => r.status === 'pending'),
    [requestsQuery.data],
  )
  const events = eventsQuery.data?.events ?? []
  const failedTurns = eventsQuery.data?.failedTurns ?? []
  const pendingTurns = eventsQuery.data?.pendingTurns ?? []
  const backgroundTasks = eventsQuery.data?.backgroundTasks ?? []
  const hasKey = eventsQuery.data?.hasKey ?? true
  const isOpenPublicGroup = Boolean(
    group?.is_default || (group?.visibility === 'public' && !group?.require_approval),
  )
  const latestSeq = eventsQuery.data?.latestSeq ?? group?.latest_seq ?? 0

  const eventsBySeq = useMemo(() => {
    const map = new Map<number, GroupEventView>()
    for (const ev of events) map.set(ev.seq, ev)
    return map
  }, [events])

  const searchSenderOptions = useMemo(
    () => (searchOpen ? collectGroupSearchSenders(events, agentDisplayMap) : []),
    [searchOpen, events, agentDisplayMap],
  )
  const hasActiveSearchQuery = Boolean(searchKeyword.trim() || searchSender.trim())
  const searchResult = useMemo(
    () =>
      searchOpen
        ? searchGroupMessagesLocally(events, {
            keyword: searchKeyword,
            sender: searchSender,
            agentDisplayMap,
            limit: 100,
          })
        : {
            hits: [],
            totalMatched: 0,
            scannedCount: 0,
            skippedEncryptedCount: 0,
            oldestLoadedSeq: 0,
            newestLoadedSeq: 0,
          },
    [searchOpen, events, searchKeyword, searchSender, agentDisplayMap],
  )

  const activeTypingEntries = useMemo<ActiveTypingEntry[]>(() => {
    const map = new Map<string, ActiveTypingEntry>()
    const resolveHostName = (nodeId?: string, agentId?: string) => {
      if (!nodeId) return undefined
      const ga = groupAgents.find((a) => a.node_id === nodeId && (!agentId || a.agent_id === agentId))
      if (ga?.device_name) return ga.device_name
      return members.find((m) => m.node_id === nodeId)?.device_name || undefined
    }
    const upsert = (
      agentId: string,
      agentName: string,
      nodeId?: string | null,
      activity?: {
        searchCount?: number
        toolCount?: number
        activeTool?: string | null
        toolPreview?: string | null
        startedAtMs?: number
      },
    ) => {
      const cleanNode = nodeId?.trim() || undefined
      const remote = isRemoteTypingNode(cleanNode, effectiveSelfNodeId)
      const key = typingEntryKey(cleanNode, agentId, effectiveSelfNodeId)
      const prev = map.get(key)
      const nextSearch = Math.max(prev?.searchCount ?? 0, activity?.searchCount ?? 0)
      const nextTool = Math.max(prev?.toolCount ?? 0, activity?.toolCount ?? 0)
      const activeTool = activity?.activeTool?.trim() || prev?.activeTool || undefined
      const toolPreview = activity?.toolPreview?.trim() || prev?.toolPreview || undefined
      const startedAtMs =
        prev?.startedAtMs && activity?.startedAtMs
          ? Math.min(prev.startedAtMs, activity.startedAtMs)
          : (activity?.startedAtMs ?? prev?.startedAtMs)
      map.set(key, {
        key,
        agentId,
        agentName: agentName || prev?.agentName || agentId,
        nodeId: cleanNode,
        isRemote: remote,
        hostName: remote ? resolveHostName(cleanNode, agentId) : undefined,
        searchCount: nextSearch,
        toolCount: nextTool,
        activeTool,
        toolPreview,
        startedAtMs,
      })
    }

    for (const p of pendingTurns) {
      upsert(p.agent_id, p.agent_name || p.agent_id, p.node_id, {
        searchCount: p.search_count,
        toolCount: p.tool_count,
        activeTool: p.active_tool,
        toolPreview: p.tool_preview,
        startedAtMs: parseTimestampMs(p.started_at) ?? parseTimestampMs(p.created_at),
      })
    }
    // 工单 #81：后台 fork 与回调回合全周期可见——pending_turns 为空期间，
    // 后台子窗口执行态也并入忙碌名单（顶部 @ 胶囊栏忙碌态 + 底部任务卡）。
    for (const t of backgroundTasks) {
      const key = typingEntryKey(null, t.agent_id, effectiveSelfNodeId)
      if (!map.has(key)) {
        upsert(t.agent_id, t.agent_name || t.agent_id, null)
      }
    }
    for (const t of Object.values(typingAgents)) {
      upsert(t.agentId, t.agentName, t.nodeId, {
        searchCount: t.searchCount,
        toolCount: t.toolCount,
        activeTool: t.activeTool,
        toolPreview: t.toolPreview,
        startedAtMs: t.startedAtMs,
      })
    }
    return Array.from(map.values())
  }, [pendingTurns, backgroundTasks, typingAgents, effectiveSelfNodeId, groupAgents, members])

  const activeTypingByKey = useMemo(() => {
    const map: Record<string, ActiveTypingEntry> = {}
    for (const item of activeTypingEntries) {
      map[item.key] = item
    }
    return map
  }, [activeTypingEntries])

  // 仅来自 backgroundTasks 的本地 agent 不渲染通用「正在思考处理」卡片：
  // 紧随其后的「后台子窗口执行中」卡片（带 goal 与精准 session_id 停止入口）
  // 已完整表达其执行态，避免同一 agent 出现双重状态条。
  const typingOnlyAgents = useMemo(() => {
    const pendingOrTyping = new Set([
      ...pendingTurns.map((p) => typingEntryKey(p.node_id, p.agent_id, effectiveSelfNodeId)),
      ...Object.values(typingAgents).map((t) =>
        typingEntryKey(t.nodeId, t.agentId, effectiveSelfNodeId),
      ),
    ])
    const out: Record<string, string> = {}
    for (const t of backgroundTasks) {
      const key = typingEntryKey(null, t.agent_id, effectiveSelfNodeId)
      if (!pendingOrTyping.has(key)) out[key] = t.agent_name || t.agent_id
    }
    return out
  }, [pendingTurns, typingAgents, backgroundTasks, effectiveSelfNodeId])

  const resolvedReplyKeys = useMemo(() => {
    const set = new Set<string>()
    for (const ev of events) {
      if (ev.payload?.sender_type !== 'agent' || isFailedAgentEvent(ev)) continue
      const aid = typeof ev.payload?.sender_agent_id === 'string' ? ev.payload.sender_agent_id.trim() : ''
      const rseq = typeof ev.payload?.reply_to_seq === 'number' ? ev.payload.reply_to_seq : 0
      if (aid && rseq > 0) set.add(`${aid}:${rseq}`)
    }
    return set
  }, [events])

  const failedNoticeKeys = useMemo(() => {
    const set = new Set<string>()
    for (const ev of events) {
      if (!isFailedAgentEvent(ev)) continue
      const aid = typeof ev.payload?.sender_agent_id === 'string' ? ev.payload.sender_agent_id.trim() : ''
      const rseq = typeof ev.payload?.reply_to_seq === 'number' ? ev.payload.reply_to_seq : 0
      if (aid && rseq > 0) set.add(`${aid}:${rseq}`)
    }
    return set
  }, [events])

  const failedTurnsBySeq = useMemo(() => {
    const map = new Map<number, GroupFailedTurn[]>()
    for (const ft of failedTurns) {
      const k = `${ft.agent_id}:${ft.trigger_seq}`
      if (resolvedReplyKeys.has(k) || failedNoticeKeys.has(k)) continue
      const list = map.get(ft.trigger_seq) ?? []
      list.push(ft)
      map.set(ft.trigger_seq, list)
    }
    return map
  }, [failedTurns, resolvedReplyKeys, failedNoticeKeys])

  useEffect(() => {
    lastMarkedSeqRef.current = 0
    prevLatestSeqRef.current = 0
    forceScrollNextRef.current = true
    setTypingAgents({})
    setReplyTo(null)
    setMentions([])
    setInlineMention(null)
    setUnseenCount(0)
    setIsNearBottom(true)
    setPendingAttachments((curr) => {
      for (const item of curr) {
        if (item.kind === 'local' && item.previewUrl) URL.revokeObjectURL(item.previewUrl)
      }
      return []
    })
    setFileSearch('')
    setFileFilter('all')
    setSpaceUploadErr('')
    setConfigAgent(null)
    setLoadingOlder(false)
    setSearchOpen(false)
    setSearchKeyword('')
    setSearchSender('')
    setSearchHitIdx(0)
    setJumpingSeq(null)
    setJumpErr('')
    setAnnouncementDismissed(false)
    setInitialReadSeq(null)
    setConfirmAction(null)
    setActionErr('')
    dragDepthRef.current = 0
    setIsDraggingFiles(false)
    setHighlightedSeq(null)
    pendingJumpSeqRef.current = null
    if (highlightTimerRef.current !== null) {
      window.clearTimeout(highlightTimerRef.current)
      highlightTimerRef.current = null
    }
    syncInFlightRef.current = false
    syncPendingRef.current = false
    setInspectorTab((curr) => {
      if (isLocalOnly && curr === 'members') return 'agents'
      return curr
    })
  }, [groupId, isLocalOnly])

  // Revoke any remaining local preview blob URLs on unmount.
  useEffect(() => {
    return () => {
      for (const item of pendingAttachmentsRef.current) {
        if (item.kind === 'local' && item.previewUrl) {
          URL.revokeObjectURL(item.previewUrl)
        }
      }
    }
  }, [])

  // Snapshot initial unread boundary once per group visit so we can show "以下为新消息".
  useEffect(() => {
    if (initialReadSeq !== null) return
    const page = eventsQuery.data
    if (!page || page.events.length === 0) return
    const r = page.readSeq ?? 0
    if (r > 0 && r < page.latestSeq) {
      setInitialReadSeq(r)
    } else {
      setInitialReadSeq(0)
    }
  }, [eventsQuery.data, initialReadSeq])

  // Cmd/Ctrl+F opens in-group message search.
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === 'f') {
        e.preventDefault()
        setSearchOpen(true)
        setJumpErr('')
        requestAnimationFrame(() => searchInputRef.current?.focus())
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [])

  useEffect(() => {
    setSearchHitIdx(0)
  }, [searchKeyword, searchSender, searchResult.hits.length])

  useEffect(() => {
    const onTyping = (event: Event) => {
      const detail = (event as CustomEvent<GroupSignalEvent>).detail
      if (!detail || detail.groupId !== groupId || !detail.agentId) return
      const aid = detail.agentId
      const remote = isRemoteTypingNode(detail.nodeId, effectiveSelfNodeId)
      const key = typingEntryKey(detail.nodeId, aid, effectiveSelfNodeId)
      setTypingAgents((curr) => {
        if (detail.typing) {
          const now = Date.now()
          let expiresAtMs: number | undefined
          if (detail.expiresAt) {
            const parsed = Date.parse(detail.expiresAt)
            if (Number.isFinite(parsed)) {
              expiresAtMs = Math.min(Math.max(parsed, now + 5_000), now + 185_000)
            }
          }
          if (expiresAtMs === undefined && remote) {
            expiresAtMs = now + 70_000
          }
          const prev = curr[key]
          const parsedStartedAt = parseTimestampMs(detail.startedAt)
          return {
            ...curr,
            [key]: {
              agentId: aid,
              agentName: detail.agentName || prev?.agentName || aid,
              nodeId: remote ? detail.nodeId?.trim() : undefined,
              expiresAtMs,
              searchCount: detail.searchCount ?? prev?.searchCount,
              toolCount: detail.toolCount ?? prev?.toolCount,
              activeTool: detail.activeTool?.trim() || prev?.activeTool,
              toolPreview: detail.toolPreview?.trim() || prev?.toolPreview,
              startedAtMs: parsedStartedAt ?? prev?.startedAtMs ?? now,
            },
          }
        }
        const next = { ...curr }
        delete next[key]
        if (!remote) {
          delete next[`local:${aid}`]
        }
        return next
      })
    }
    window.addEventListener('astmora:group-typing', onTyping)
    return () => window.removeEventListener('astmora:group-typing', onTyping)
  }, [groupId, effectiveSelfNodeId])

  const hasExpiringTyping = useMemo(
    () => Object.values(typingAgents).some((entry) => entry.expiresAtMs !== undefined),
    [typingAgents],
  )

  useEffect(() => {
    if (!hasExpiringTyping) return
    const timer = window.setInterval(() => {
      const now = Date.now()
      setTypingAgents((curr) => {
        let changed = false
        const next: Record<string, TypingAgentEntry> = {}
        for (const [k, entry] of Object.entries(curr)) {
          if (entry.expiresAtMs !== undefined && entry.expiresAtMs <= now) {
            changed = true
          } else {
            next[k] = entry
          }
        }
        return changed ? next : curr
      })
    }, 5_000)
    return () => window.clearInterval(timer)
  }, [hasExpiringTyping])

  const syncIncrementalEvents = useCallback(async () => {
    const targetGroupId = latestGroupIdRef.current
    if (!targetGroupId) return
    if (syncInFlightRef.current) {
      syncPendingRef.current = true
      return
    }
    syncInFlightRef.current = true
    try {
      const cached = queryClient.getQueryData<GroupEventsPage>(['group-events', targetGroupId])
      if (!cached) {
        await queryClient.invalidateQueries({ queryKey: ['group-events', targetGroupId] })
        return
      }
      const afterSeq =
        cached.events.length > 0
          ? cached.events[cached.events.length - 1].seq
          : cached.latestSeq
      const delta = await getGroupEvents(targetGroupId, Math.max(0, afterSeq), 100)
      if (latestGroupIdRef.current !== targetGroupId) return
      const repliedAgents: Array<{ agentId: string; senderNodeId: string }> = []
      for (const ev of delta.events) {
        if (ev.kind === 'message' && ev.payload?.sender_type === 'agent') {
          const aid =
            typeof ev.payload?.sender_agent_id === 'string'
              ? ev.payload.sender_agent_id.trim()
              : ''
          if (aid) {
            repliedAgents.push({ agentId: aid, senderNodeId: ev.sender_node_id })
          }
        }
      }
      if (repliedAgents.length > 0) {
        setTypingAgents((curr) => {
          if (Object.keys(curr).length === 0) return curr
          let changed = false
          const next = { ...curr }
          for (const { agentId: aid, senderNodeId } of repliedAgents) {
            if (next[`local:${aid}`]) {
              delete next[`local:${aid}`]
              changed = true
            }
            if (senderNodeId && next[`${senderNodeId}:${aid}`]) {
              delete next[`${senderNodeId}:${aid}`]
              changed = true
            }
          }
          return changed ? next : curr
        })
      }
      queryClient.setQueryData<GroupEventsPage>(['group-events', targetGroupId], (prev) => {
        if (!prev) return delta
        const bySeq = new Map<number, GroupEventView>()
        for (const e of prev.events) bySeq.set(e.seq, e)
        for (const e of delta.events) bySeq.set(e.seq, e)
        const merged = Array.from(bySeq.values()).sort((a, b) => a.seq - b.seq)
        return {
          ...delta,
          events: merged,
          hasMore: prev.hasMore,
        }
      })
    } catch {
      // Background poll handles recovery if a transient request fails.
    } finally {
      syncInFlightRef.current = false
      if (syncPendingRef.current) {
        syncPendingRef.current = false
        void syncIncrementalEvents()
      }
    }
  }, [queryClient])

  useEffect(() => {
    const onSignal = (event: Event) => {
      const detail = (event as CustomEvent<GroupSignalEvent>).detail
      if (!detail || detail.groupId !== groupId) return
      if (detail.event === 'voice_room') {
        void queryClient.invalidateQueries({ queryKey: ['group-voice-room', groupId] })
        void syncIncrementalEvents()
        return
      }
      if (detail.event === 'join_request' || detail.event === 'updated') {
        void queryClient.invalidateQueries({ queryKey: ['group-join-requests', groupId] })
        void queryClient.invalidateQueries({ queryKey: ['group-members', groupId] })
        void queryClient.invalidateQueries({ queryKey: ['group-agents', groupId] })
        void queryClient.invalidateQueries({ queryKey: ['group-agent-settings', groupId] })
        void queryClient.invalidateQueries({ queryKey: ['group-files', groupId] })
      }
      if (
        detail.event === 'message' ||
        detail.event === 'updated' ||
        detail.event === 'agent_turn_failed' ||
        (detail.event === 'agent_typing' && detail.typing === false)
      ) {
        void syncIncrementalEvents()
      }
    }
    window.addEventListener('astmora:group-signal', onSignal)
    return () => window.removeEventListener('astmora:group-signal', onSignal)
  }, [groupId, queryClient, syncIncrementalEvents])

  const voiceRoomQuery = useQuery({
    queryKey: ['group-voice-room', groupId],
    queryFn: () => getGroupVoiceRoom(groupId),
    enabled: Boolean(groupId) && !isLocalOnly,
    staleTime: 4_000,
    refetchInterval: 10_000,
    retry: false,
  })
  const activeVoiceRoom = voiceRoomQuery.data ?? null

  const handleLoadOlder = useCallback(async () => {
    const targetGroupId = groupId
    const cached = queryClient.getQueryData<GroupEventsPage>(['group-events', targetGroupId])
    if (!targetGroupId || !cached || !cached.hasMore || cached.events.length === 0 || loadingOlder) {
      return
    }
    const oldestSeq = cached.events[0].seq
    if (oldestSeq <= 1) return
    const scroller = scrollBoxRef.current
    const prevHeight = scroller?.scrollHeight ?? 0
    const prevTop = scroller?.scrollTop ?? 0
    setLoadingOlder(true)
    try {
      const older = await getGroupEvents(targetGroupId, 0, 80, oldestSeq)
      if (latestGroupIdRef.current !== targetGroupId) return
      queryClient.setQueryData<GroupEventsPage>(['group-events', targetGroupId], (prev) => {
        if (!prev) return older
        const bySeq = new Map<number, GroupEventView>()
        for (const e of older.events) bySeq.set(e.seq, e)
        for (const e of prev.events) bySeq.set(e.seq, e)
        const merged = Array.from(bySeq.values()).sort((a, b) => a.seq - b.seq)
        return {
          ...prev,
          latestSeq: Math.max(prev.latestSeq, older.latestSeq),
          hasMore: older.hasMore,
          events: merged,
        }
      })
      requestAnimationFrame(() => {
        if (scroller) {
          scroller.scrollTop = scroller.scrollHeight - prevHeight + prevTop
        }
      })
    } catch (err) {
      if (latestGroupIdRef.current === targetGroupId) {
        setJumpErr(err instanceof Error ? err.message : '加载更早消息失败')
      }
    } finally {
      if (latestGroupIdRef.current === targetGroupId) {
        setLoadingOlder(false)
      }
    }
  }, [groupId, loadingOlder, queryClient])

  const syncMarkReadIfVisible = useCallback(() => {
    if (!groupId || latestSeq <= 0 || !isNearBottom) return
    if (typeof document !== 'undefined' && document.visibilityState !== 'visible') return
    const currentRead = eventsQuery.data?.readSeq ?? 0
    if (latestSeq > currentRead && latestSeq > lastMarkedSeqRef.current) {
      lastMarkedSeqRef.current = latestSeq
      void markGroupRead(groupId, latestSeq).then(() => {
        void queryClient.invalidateQueries({ queryKey: ['groups'] })
      })
    }
  }, [groupId, latestSeq, isNearBottom, eventsQuery.data?.readSeq, queryClient])

  useEffect(() => {
    syncMarkReadIfVisible()
  }, [syncMarkReadIfVisible])

  useEffect(() => {
    const onVis = () => syncMarkReadIfVisible()
    document.addEventListener('visibilitychange', onVis)
    return () => document.removeEventListener('visibilitychange', onVis)
  }, [syncMarkReadIfVisible])

  const scrollToBottom = useCallback((behavior: ScrollBehavior = 'smooth') => {
    scrollEndRef.current?.scrollIntoView({ behavior, block: 'end' })
    setUnseenCount(0)
    setIsNearBottom(true)
  }, [])

  const lastEventSeq = events.length > 0 ? events[events.length - 1].seq : 0
  const typingCount = activeTypingEntries.length
  useEffect(() => {
    if (forceScrollNextRef.current) {
      if (events.length > 0) {
        forceScrollNextRef.current = false
        prevLatestSeqRef.current = lastEventSeq
        requestAnimationFrame(() => scrollToBottom('auto'))
      }
      return
    }
    if (lastEventSeq > prevLatestSeqRef.current) {
      const delta = events.filter((e) => e.seq > prevLatestSeqRef.current).length
      prevLatestSeqRef.current = lastEventSeq
      if (isNearBottom) {
        requestAnimationFrame(() => scrollToBottom('smooth'))
      } else if (delta > 0) {
        setUnseenCount((c) => c + delta)
      }
    }
  }, [events, lastEventSeq, isNearBottom, scrollToBottom])

  useEffect(() => {
    if (typingCount > 0 && isNearBottom) {
      requestAnimationFrame(() => scrollToBottom('smooth'))
    }
  }, [typingCount, isNearBottom, scrollToBottom])

  useEffect(() => {
    const el = textareaRef.current
    if (!el) return
    el.style.height = 'auto'
    el.style.height = `${Math.min(el.scrollHeight, 160)}px`
  }, [draft])

  useEffect(() => {
    if (draftRefAttachment) {
      requestAnimationFrame(() => textareaRef.current?.focus())
    }
  }, [draftRefAttachment])

  const handleScroll = useCallback(() => {
    const el = scrollBoxRef.current
    if (!el) return
    const dist = el.scrollHeight - el.scrollTop - el.clientHeight
    const near = dist < 96
    setIsNearBottom(near)
    if (near) setUnseenCount(0)
  }, [])

  const focusAndHighlightSeq = useCallback((seq: number): boolean => {
    const el = msgNodeMapRef.current.get(seq)
    if (!el) return false
    el.scrollIntoView({ behavior: 'smooth', block: 'center' })
    setHighlightedSeq(seq)
    if (highlightTimerRef.current !== null) {
      window.clearTimeout(highlightTimerRef.current)
    }
    highlightTimerRef.current = window.setTimeout(() => {
      highlightTimerRef.current = null
      setHighlightedSeq((curr) => (curr === seq ? null : curr))
    }, 2200)
    return true
  }, [])

  useEffect(() => {
    return () => {
      if (highlightTimerRef.current !== null) {
        window.clearTimeout(highlightTimerRef.current)
        highlightTimerRef.current = null
      }
    }
  }, [])

  useEffect(() => {
    const targetSeq = pendingJumpSeqRef.current
    if (targetSeq === null) return
    const raf = requestAnimationFrame(() => {
      if (pendingJumpSeqRef.current !== targetSeq) return
      if (focusAndHighlightSeq(targetSeq) || eventsBySeq.has(targetSeq)) {
        pendingJumpSeqRef.current = null
      }
    })
    return () => cancelAnimationFrame(raf)
  }, [events, eventsBySeq, focusAndHighlightSeq])

  const jumpToSeq = useCallback(
    async (seq: number) => {
      if (!Number.isFinite(seq) || seq <= 0) return
      setJumpErr('')
      if (focusAndHighlightSeq(seq)) return

      const targetGroupId = latestGroupIdRef.current
      if (!targetGroupId) return

      pendingJumpSeqRef.current = seq
      setJumpingSeq(seq)
      try {
        const anchorPage = await getGroupEvents(targetGroupId, 0, 80, undefined, seq)
        if (latestGroupIdRef.current !== targetGroupId) return
        const foundInPage = anchorPage.events.some((ev) => ev.seq === seq)
        if (anchorPage.events.length > 0) {
          queryClient.setQueryData<GroupEventsPage>(['group-events', targetGroupId], (prev) => {
            if (!prev) return anchorPage
            const merged = mergeGroupEventsBySeq(prev.events, anchorPage.events)
            const earliestSeq = merged.length > 0 ? merged[0].seq : 0
            return {
              ...prev,
              latestSeq: Math.max(prev.latestSeq, anchorPage.latestSeq),
              hasMore: earliestSeq <= 1 ? false : anchorPage.hasMore || prev.hasMore,
              events: merged,
            }
          })
        }
        if (!foundInPage) {
          pendingJumpSeqRef.current = null
          setJumpErr(`未找到消息 #${seq}，可能尚未同步或超出可见范围`)
        }
      } catch (err) {
        if (latestGroupIdRef.current === targetGroupId) {
          pendingJumpSeqRef.current = null
          setJumpErr(err instanceof Error ? err.message : '拉取锚点消息失败')
        }
      } finally {
        if (latestGroupIdRef.current === targetGroupId) {
          setJumpingSeq((curr) => (curr === seq ? null : curr))
        }
      }
    },
    [focusAndHighlightSeq, queryClient],
  )

  const toggleMessageSearch = useCallback(() => {
    setSearchOpen((prev) => {
      const next = !prev
      if (next) {
        setJumpErr('')
        requestAnimationFrame(() => searchInputRef.current?.focus())
      }
      return next
    })
  }, [])

  const addLocalFilesToComposer = useCallback((fileList: FileList | File[]) => {
    const raw = Array.from(fileList)
    const emptyCount = raw.filter((f) => !f || f.size <= 0).length
    const incoming = raw.filter((f) => f && f.size > 0)
    if (incoming.length === 0) {
      if (emptyCount > 0) setSendErr('已忽略空文件（0 字节），请选择非空文件')
      return
    }
    let overflowed = false
    setPendingAttachments((curr) => {
      const next = [...curr]
      for (const file of incoming) {
        if (next.length >= 6) {
          overflowed = true
          break
        }
        const key = `local:${file.name}:${file.size}:${file.lastModified}:${Math.random().toString(36).slice(2, 6)}`
        const previewUrl = isImageMime(file.type) ? URL.createObjectURL(file) : undefined
        next.push({ kind: 'local', key, file, previewUrl })
      }
      return next
    })
    if (overflowed) {
      setSendErr('单条消息最多附带 6 个文件，超出部分未添加')
    } else if (emptyCount > 0) {
      setSendErr(`已忽略 ${emptyCount} 个空文件`)
    } else {
      setSendErr('')
    }
    requestAnimationFrame(() => textareaRef.current?.focus())
  }, [])

  const attachSpaceFileToComposer = useCallback((file: GroupFileView) => {
    setPendingAttachments((curr) => {
      if (curr.some((x) => x.kind === 'space' && x.file.id === file.id)) return curr
      if (curr.length >= 6) return curr
      return [...curr, { kind: 'space', key: `space:${file.id}`, file }]
    })
    requestAnimationFrame(() => textareaRef.current?.focus())
  }, [])

  const removePendingAttachment = useCallback((key: string) => {
    setPendingAttachments((curr) => {
      const target = curr.find((x) => x.key === key)
      if (target?.kind === 'local' && target.previewUrl) {
        URL.revokeObjectURL(target.previewUrl)
      }
      return curr.filter((x) => x.key !== key)
    })
  }, [])

  const spaceUploadMutation = useMutation({
    mutationFn: async (files: File[]) => {
      for (const f of files) {
        await uploadGroupFile(groupId, f)
      }
    },
    onSuccess: () => {
      setSpaceUploadErr('')
      void queryClient.invalidateQueries({ queryKey: ['group-files', groupId] })
    },
    onError: (e) => {
      setSpaceUploadErr(e instanceof Error ? e.message : String(e))
    },
  })

  const deleteFileMutation = useMutation({
    mutationFn: (fileId: string) => deleteGroupFile(groupId, fileId),
    onSuccess: (_, fileId) => {
      setActionErr('')
      setPreviewFile((curr) => (curr?.id === fileId ? null : curr))
      void queryClient.invalidateQueries({ queryKey: ['group-files', groupId] })
      void queryClient.invalidateQueries({ queryKey: ['group-events', groupId] })
    },
    onError: (e) => {
      setActionErr(e instanceof Error ? e.message : '删除群文件失败')
    },
  })

  const sendMutation = useMutation({
    mutationFn: async () => {
      const submittedDraft = draft
      const text = submittedDraft.trim()
      if (!text && pendingAttachments.length === 0 && !draftRefAttachment) return ''
      const fileIds: string[] = []
      for (const item of pendingAttachments) {
        if (item.kind === 'local') {
          const uploaded = await uploadGroupFile(groupId, item.file)
          fileIds.push(uploaded.id)
        } else {
          fileIds.push(item.file.id)
        }
      }
      const uniqueFileIds = Array.from(new Set(fileIds))
      const mentionPayload: GroupMentionInput[] = mentions.map((m) => ({
        node_id: m.nodeId,
        ...(m.agentId ? { agent_id: m.agentId } : {}),
      }))
      const extraPayload: Record<string, unknown> = {
        ...(draftRefAttachment?.extraPayload ?? {}),
        ...(replyTo ? { reply_to_seq: replyTo.seq } : {}),
        ...(uniqueFileIds.length > 0 ? { file_ids: uniqueFileIds } : {}),
      }
      let finalBody =
        text ||
        (uniqueFileIds.length > 0
          ? uniqueFileIds.length === 1
            ? '发送了 1 个文件'
            : `发送了 ${uniqueFileIds.length} 个文件`
          : '')
      if (draftRefAttachment?.headerLine) {
        finalBody = finalBody
          ? `${draftRefAttachment.headerLine}\n${finalBody}`
          : draftRefAttachment.headerLine
      }
      await postGroupMessage(groupId, finalBody, mentionPayload, extraPayload)
      return submittedDraft
    },
    onSuccess: (submittedDraft) => {
      // Preserve any new text typed while attachments were uploading.
      setDraft((curr) => (curr === submittedDraft ? '' : curr))
      setMentions([])
      setReplyTo(null)
      setInlineMention(null)
      setSendErr('')
      draftRefAttachment?.onClear()
      setPendingAttachments((curr) => {
        for (const item of curr) {
          if (item.kind === 'local' && item.previewUrl) URL.revokeObjectURL(item.previewUrl)
        }
        return []
      })
      forceScrollNextRef.current = true
      void queryClient.invalidateQueries({ queryKey: ['group-events', groupId] })
      void queryClient.invalidateQueries({ queryKey: ['group-files', groupId] })
      void queryClient.invalidateQueries({ queryKey: ['groups'] })
    },
    onError: (e) => {
      setSendErr(e instanceof Error ? e.message : String(e))
    },
  })

  const retryMutation = useMutation({
    mutationFn: async ({ seq, agentId }: { seq: number; agentId?: string }) => {
      const key = `${seq}:${agentId ?? ''}`
      setRetryingKey(key)
      return retryGroupEvent(groupId, seq, agentId)
    },
    onSuccess: (res, vars) => {
      setSendErr('')
      setRetryingKey(null)
      if (vars.agentId) {
        const aid = vars.agentId
        const matched = groupAgents.find(
          (a) => a.node_id === effectiveSelfNodeId && a.agent_id === aid,
        )
        const key = `local:${aid}`
        setTypingAgents((curr) => ({
          ...curr,
          [key]: {
            agentId: aid,
            agentName: matched?.agent_name || aid,
          },
        }))
      } else if (res.retriedAgents.length > 0) {
        setTypingAgents((curr) => {
          const next = { ...curr }
          for (const aid of res.retriedAgents) {
            const matched = groupAgents.find(
              (a) => a.node_id === effectiveSelfNodeId && a.agent_id === aid,
            )
            const key = `local:${aid}`
            next[key] = {
              agentId: aid,
              agentName: matched?.agent_name || aid,
            }
          }
          return next
        })
      }
      void queryClient.invalidateQueries({ queryKey: ['group-events', groupId] })
    },
    onError: (e) => {
      setRetryingKey(null)
      setSendErr(e instanceof Error ? e.message : String(e))
    },
  })

  const stopAgentMutation = useMutation({
    mutationFn: ({ agentId, sessionId }: { agentId: string; sessionId?: string }) =>
      stopGroupAgent(groupId, agentId, sessionId),
    onSuccess: (_, vars) => {
      if (!vars.sessionId) {
        setTypingAgents((curr) => {
          const next = { ...curr }
          delete next[`local:${vars.agentId}`]
          return next
        })
      }
      void queryClient.invalidateQueries({ queryKey: ['group-events', groupId] })
    },
    onError: (e) => {
      setSendErr(e instanceof Error ? e.message : String(e))
    },
  })

  const addAgentMutation = useMutation({
    mutationFn: (a: { id: string; name?: string; role?: string }) =>
      addGroupAgent(groupId, { agentId: a.id, agentName: a.name || a.id, role: a.role }),
    onSuccess: () => {
      setActionErr('')
      void queryClient.invalidateQueries({ queryKey: ['group-agents', groupId] })
    },
    onError: (e) => {
      setActionErr(e instanceof Error ? e.message : '添加智能体失败')
    },
  })

  const removeAgentMutation = useMutation({
    mutationFn: (ga: GroupAgentView) => removeGroupAgent(groupId, ga.node_id, ga.agent_id),
    onSuccess: () => {
      setActionErr('')
      void queryClient.invalidateQueries({ queryKey: ['group-agents', groupId] })
    },
    onError: (e) => {
      setActionErr(e instanceof Error ? e.message : '移出智能体失败')
    },
  })

  const reviewMutation = useMutation({
    mutationFn: ({ reqId, approve }: { reqId: string; approve: boolean }) =>
      reviewGroupJoinRequest(groupId, reqId, approve, 'member'),
    onSuccess: () => {
      setActionErr('')
      void queryClient.invalidateQueries({ queryKey: ['group-join-requests', groupId] })
      void queryClient.invalidateQueries({ queryKey: ['group-members', groupId] })
      void queryClient.invalidateQueries({ queryKey: ['group-events', groupId] })
      void queryClient.invalidateQueries({ queryKey: ['groups'] })
    },
    onError: (e) => {
      setActionErr(e instanceof Error ? e.message : '审批入群申请失败')
    },
  })

  const kickMutation = useMutation({
    mutationFn: (nodeId: string) => removeGroupMember(groupId, nodeId),
    onSuccess: () => {
      setActionErr('')
      void queryClient.invalidateQueries({ queryKey: ['group-members', groupId] })
      void queryClient.invalidateQueries({ queryKey: ['group-agents', groupId] })
      void queryClient.invalidateQueries({ queryKey: ['groups'] })
    },
    onError: (e) => {
      setActionErr(e instanceof Error ? e.message : '移除成员失败')
    },
  })

  const importKeyMutation = useMutation({
    mutationFn: async () => {
      const trimmed = keyInput.trim()
      if (!trimmed) throw new Error('请输入群邀请链接或群密钥')
      if (trimmed.startsWith('astmora://')) {
        await joinGroupByInvite(trimmed, '')
      } else {
        await importGroupKey(groupId, trimmed)
      }
    },
    onSuccess: () => {
      setKeyErr('')
      setKeyInput('')
      setKeyImportOpen(false)
      void queryClient.invalidateQueries({ queryKey: ['group-events', groupId] })
      void queryClient.invalidateQueries({ queryKey: ['groups'] })
    },
    onError: (e) => {
      setKeyErr(e instanceof Error ? e.message : String(e))
    },
  })

  const groupTitle = group?.name || `群聊 ${shortNode(groupId)}`
  const onlineCount = members.filter((m) => m.online).length

  const mentionCandidates = useMemo<MentionTarget[]>(() => {
    const agentTargets: MentionTarget[] = groupAgents.map((a) => ({
      key: `agent:${a.node_id}:${a.agent_id}`,
      label: groupAgentDisplayName(a),
      hostName: a.device_name || shortNode(a.node_id),
      role: a.role,
      nodeId: a.node_id,
      agentId: a.agent_id,
      isAgent: true,
      online: a.online,
    }))
    const allAgentsTarget: MentionTarget[] =
      agentTargets.length >= 2
        ? [
            {
              key: 'all-agents',
              label: '全部智能体',
              hostName: `同时召唤全部 ${agentTargets.length} 个群智能体`,
              nodeId: '',
              isAgent: true,
              online: agentTargets.some((a) => a.online),
              isAllAgents: true,
            },
          ]
        : []
    const peerTargets: MentionTarget[] = sortedMembers
      .filter((m) => m.node_id !== effectiveSelfNodeId)
      .map((m) => ({
        key: `node:${m.node_id}`,
        label: m.device_name || shortNode(m.node_id),
        hostName: '',
        nodeId: m.node_id,
        isAgent: false,
        online: m.online,
      }))
    return [...allAgentsTarget, ...agentTargets, ...peerTargets]
  }, [groupAgents, sortedMembers, effectiveSelfNodeId])

  const mentionMenuOpen = inlineMention !== null
  const filteredMentions = useMemo(() => {
    const q = (inlineMention?.query ?? '').trim().toLowerCase()
    if (!q) return mentionCandidates
    return mentionCandidates.filter(
      (c) =>
        c.label.toLowerCase().includes(q) ||
        c.hostName.toLowerCase().includes(q) ||
        (c.isAllAgents && ('all'.includes(q) || 'all-agents'.includes(q) || '所有人'.includes(q))) ||
        (c.agentId && c.agentId.toLowerCase().includes(q)),
    )
  }, [mentionCandidates, inlineMention])

  useEffect(() => {
    setMentionActiveIdx(0)
  }, [inlineMention?.query, mentionMenuOpen])

  const insertMentionTarget = useCallback(
    (target: MentionTarget, mode: 'replace-inline' | 'append' = 'append') => {
      if (target.isAllAgents) {
        const allAgentTargets = mentionCandidates.filter((c) => c.isAgent && !c.isAllAgents)
        setMentions((curr) => {
          const next = [...curr]
          for (const item of allAgentTargets) {
            if (!next.some((m) => m.key === item.key)) next.push(item)
          }
          return next
        })
      } else {
        setMentions((curr) =>
          curr.some((m) => m.key === target.key) ? curr : [...curr, target],
        )
      }
      const token = `@${target.label} `
      if (mode === 'replace-inline' && inlineMention) {
        const before = draft.slice(0, inlineMention.start)
        const after = draft.slice(inlineMention.end)
        const next = `${before}${token}${after}`
        setDraft(next)
        const nextCaret = before.length + token.length
        requestAnimationFrame(() => {
          textareaRef.current?.focus()
          textareaRef.current?.setSelectionRange(nextCaret, nextCaret)
        })
      } else {
        setDraft((curr) => {
          const exactTokenRe = new RegExp(
            `@${target.label.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}(?=$|[\\s,，。！？；：()（）【】])`,
          )
          if (exactTokenRe.test(curr)) return curr
          const sep = curr.length > 0 && !/\s$/.test(curr) ? ' ' : ''
          return `${curr}${sep}${token}`
        })
        requestAnimationFrame(() => textareaRef.current?.focus())
      }
      setInlineMention(null)
      if (typeof window !== 'undefined' && window.innerWidth < 1024) {
        setInspectorOpen(false)
      }
    },
    [draft, inlineMention, mentionCandidates],
  )

  const removeMentionChip = useCallback((target: MentionTarget) => {
    setMentions((curr) => curr.filter((x) => x.key !== target.key))
    setDraft((curr) => {
      const escaped = target.label.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
      return curr
        .replace(new RegExp(`@${escaped}\\s?`, 'g'), '')
        .replace(/\s{2,}/g, ' ')
    })
  }, [])

  const triggerQuickAtPicker = useCallback(() => {
    const el = textareaRef.current
    if (!el) return
    const pos = el.selectionStart ?? draft.length
    const before = draft.slice(0, pos)
    const after = draft.slice(pos)
    const prefix = before.length > 0 && !/[\s\n]$/.test(before) ? ' @' : '@'
    const next = `${before}${prefix}${after}`
    const nextCaret = before.length + prefix.length
    setDraft(next)
    setInlineMention({ start: nextCaret - 1, end: nextCaret, query: '' })
    requestAnimationFrame(() => {
      el.focus()
      el.setSelectionRange(nextCaret, nextCaret)
    })
  }, [draft])

  const handleCopyMessageBody = useCallback((seq: number, body: string) => {
    void copyTextToClipboard(body)
    setCopiedSeq(seq)
    window.setTimeout(() => setCopiedSeq((curr) => (curr === seq ? null : curr)), 1200)
  }, [])

  const handleMessageNodeRef = useCallback((seq: number, node: HTMLDivElement | null) => {
    if (node) msgNodeMapRef.current.set(seq, node)
    else msgNodeMapRef.current.delete(seq)
  }, [])

  const handleRetryMessage = useCallback(
    (seq: number, agentId?: string) => {
      retryMutation.mutate({ seq, agentId })
    },
    [retryMutation],
  )

  const handleQuoteMessage = useCallback(
    (ev: GroupEventView) => {
      const meta = senderMetaOf(ev, agentDisplayMap)
      setReplyTo({
        seq: ev.seq,
        senderLabel: meta.label,
        excerpt: singleLineExcerpt(ev.body, 80),
        isAgent: meta.isAgent,
        nodeId: ev.sender_node_id,
        agentId: meta.agentId || undefined,
      })
      if (meta.isAgent && meta.agentId) {
        const target = mentionCandidates.find(
          (c) => c.isAgent && c.nodeId === ev.sender_node_id && c.agentId === meta.agentId,
        )
        if (target) {
          setMentions((curr) => (curr.some((m) => m.key === target.key) ? curr : [...curr, target]))
        }
      }
      requestAnimationFrame(() => textareaRef.current?.focus())
    },
    [mentionCandidates, agentDisplayMap],
  )

  const handleMentionSender = useCallback(
    (ev: GroupEventView) => {
      const meta = senderMetaOf(ev, agentDisplayMap)
      const matched = mentionCandidates.find((c) => c.key === meta.identityKey)
      if (matched) {
        insertMentionTarget(matched, 'append')
        return
      }
      if (meta.isAgent && meta.agentId) {
        insertMentionTarget(
          {
            key: meta.identityKey,
            label: meta.label,
            hostName: meta.hostLabel,
            nodeId: ev.sender_node_id,
            agentId: meta.agentId,
            isAgent: true,
            online: true,
          },
          'append',
        )
      } else if (ev.sender_node_id !== effectiveSelfNodeId) {
        insertMentionTarget(
          {
            key: meta.identityKey,
            label: meta.label,
            hostName: '',
            nodeId: ev.sender_node_id,
            isAgent: false,
            online: true,
          },
          'append',
        )
      }
    },
    [effectiveSelfNodeId, insertMentionTarget, mentionCandidates],
  )

  const handleDraftChange = (value: string, caret: number) => {
    setDraft(value)
    setInlineMention(detectInlineMention(value, caret))
    const hasAllAgentsToken = /@全部智能体(?=$|[\s,，。！？；：()（）【】])/.test(value)
    // Keep structured mentions clean if user deletes @Label from text (boundary-safe; preserves @全部智能体 & replyTo agent)
    setMentions((curr) =>
      curr.filter((m) => {
        if (hasAllAgentsToken && m.isAgent) return true
        if (replyTo?.isAgent && replyTo.nodeId === m.nodeId && replyTo.agentId === m.agentId) {
          return true
        }
        const escaped = m.label.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
        return new RegExp(`@${escaped}(?=$|[\\s,，。！？；：()（）【】])`).test(value)
      }),
    )
  }

  const clipboardPaste = useClipboardFilePaste({
    onFiles: addLocalFilesToComposer,
    onError: setSendErr,
    onRestoreText: (text) => insertTextIntoInput(textareaRef.current, text, setDraft),
  })
  const handleComposerKeyDown = (e: ReactKeyboardEvent<HTMLTextAreaElement>) => {
    clipboardPaste.handleKeyDown(e)
    const recentlyComposed = Date.now() - lastCompositionEndRef.current < 120
    if (
      mentionMenuOpen &&
      filteredMentions.length > 0 &&
      !e.nativeEvent.isComposing &&
      !recentlyComposed
    ) {
      if (e.key === 'ArrowDown' || (e.ctrlKey && e.key.toLowerCase() === 'n')) {
        e.preventDefault()
        setMentionActiveIdx((i) => (i + 1) % filteredMentions.length)
        return
      }
      if (e.key === 'ArrowUp' || (e.ctrlKey && e.key.toLowerCase() === 'p')) {
        e.preventDefault()
        setMentionActiveIdx((i) => (i - 1 + filteredMentions.length) % filteredMentions.length)
        return
      }
      if (e.key === 'Enter' || e.key === 'Tab') {
        e.preventDefault()
        const picked = filteredMentions[mentionActiveIdx] ?? filteredMentions[0]
        if (picked) insertMentionTarget(picked, 'replace-inline')
        return
      }
      if (e.key === 'Escape') {
        e.preventDefault()
        setInlineMention(null)
        return
      }
    }
    const isTouchComposer =
      typeof window !== 'undefined' &&
      window.matchMedia &&
      window.matchMedia('(pointer: coarse)').matches
    if (
      e.key === 'Enter' &&
      !e.shiftKey &&
      !isTouchComposer &&
      !e.nativeEvent.isComposing &&
      !recentlyComposed
    ) {
      e.preventDefault()
      if (
        (draft.trim() || pendingAttachments.length > 0 || draftRefAttachment) &&
        !sendMutation.isPending
      ) {
        sendMutation.mutate()
      }
    }
  }

  const handleComposerPaste = clipboardPaste.handlePaste

  const handlePaneDragEnter = (e: ReactDragEvent<HTMLDivElement>) => {
    if (Array.from(e.dataTransfer.types).includes('Files')) {
      e.preventDefault()
      dragDepthRef.current += 1
      if (!isDraggingFiles) setIsDraggingFiles(true)
    }
  }

  const handlePaneDragOver = (e: ReactDragEvent<HTMLDivElement>) => {
    if (Array.from(e.dataTransfer.types).includes('Files')) {
      e.preventDefault()
      if (!isDraggingFiles) setIsDraggingFiles(true)
    }
  }

  const handlePaneDragLeave = (e: ReactDragEvent<HTMLDivElement>) => {
    if (Array.from(e.dataTransfer.types).includes('Files')) {
      dragDepthRef.current = Math.max(0, dragDepthRef.current - 1)
      if (dragDepthRef.current === 0) {
        setIsDraggingFiles(false)
      }
    }
  }

  const handlePaneDrop = (e: ReactDragEvent<HTMLDivElement>) => {
    e.preventDefault()
    dragDepthRef.current = 0
    setIsDraggingFiles(false)
    if (e.dataTransfer?.files && e.dataTransfer.files.length > 0) {
      addLocalFilesToComposer(e.dataTransfer.files)
    }
  }

  const openInspectorTab = (tab: InspectorTab) => {
    if (inspectorOpen && inspectorTab === tab) {
      setInspectorOpen(false)
    } else {
      setInspectorTab(tab)
      setInspectorOpen(true)
    }
  }

  const canSend =
    Boolean(draft.trim() || pendingAttachments.length > 0 || draftRefAttachment) &&
    !sendMutation.isPending
  const DesktopHeaderTag = embeddedInDock ? 'div' : 'header'

  return (
    <section className="flex min-h-0 min-w-0 flex-1 flex-col bg-background">
        {/* Mobile Header */}
        <PhoneBar
          navigation={
            <button
              type="button"
              className="inline-flex size-8 items-center justify-center rounded-md hover:bg-accent"
              aria-label="返回消息列表"
              onClick={onBackMobile}
            >
              <ArrowLeft size={18} strokeWidth={1.5} />
            </button>
          }
          title={groupTitle}
          subtitle={
            group?.is_account_mesh_all
              ? `组网全员 · ${members.length || group?.member_count || 0} 设备 · ${groupAgents.length} 智能体`
              : isLocalChat
                ? `本地群聊 · ${groupAgents.length} 个智能体`
                : `${members.length || group?.member_count || 0} 人${groupAgents.length > 0 ? ` · ${groupAgents.length} 智能体` : ''}`
          }
          actions={
            <div className="flex items-center gap-0.5">
              <button
                type="button"
                aria-label="搜索消息"
                className={`relative inline-flex size-8 items-center justify-center rounded-md hover:bg-accent ${
                  searchOpen ? 'bg-accent text-foreground' : ''
                }`}
                onClick={toggleMessageSearch}
              >
                <Search size={17} strokeWidth={1.5} />
              </button>
              <button
                type="button"
                aria-label="群空间文件"
                className="relative inline-flex size-8 items-center justify-center rounded-md hover:bg-accent"
                onClick={() => openInspectorTab('files')}
              >
                <FolderOpen size={17} strokeWidth={1.5} />
              </button>
              {!isLocalOnly && (
                <button
                  type="button"
                  aria-label={activeVoiceRoom ? '加入群语音通话' : '发起群语音通话'}
                  className={`relative inline-flex size-8 items-center justify-center rounded-md hover:bg-accent ${
                    activeVoiceRoom ? 'text-brand dark:text-brand-bright' : ''
                  }`}
                  onClick={() => {
                    const gname = group?.name || groupId
                    if (activeVoiceRoom) {
                      joinGroupVoiceCall({ groupId, groupName: gname })
                    } else {
                      openGroupVoicePicker({
                        groupId,
                        groupName: gname,
                        selfNodeId: effectiveSelfNodeId,
                        isLocalOnly,
                      })
                    }
                  }}
                >
                  <Phone size={16.5} strokeWidth={1.6} />
                  {activeVoiceRoom && (
                    <span className="absolute end-1.5 top-1.5 size-2 rounded-full bg-brand dark:bg-brand-bright" />
                  )}
                </button>
              )}
              <button
                type="button"
                aria-label="群信息"
                className="relative inline-flex size-8 items-center justify-center rounded-md hover:bg-accent"
                onClick={() =>
                  openInspectorTab(
                    isLocalOnly
                      ? 'agents'
                      : pendingRequests.length > 0
                        ? 'members'
                        : 'agents',
                  )
                }
              >
                <Users size={17} strokeWidth={1.5} />
                {!isLocalOnly && pendingRequests.length > 0 && (
                  <span className="absolute end-1.5 top-1.5 size-2 rounded-full bg-destructive" />
                )}
              </button>
              <button
                type="button"
                aria-label="群设置"
                className={`inline-flex size-8 items-center justify-center rounded-md hover:bg-accent ${
                  inspectorOpen && inspectorTab === 'settings' ? 'bg-accent text-foreground' : ''
                }`}
                onClick={() => openInspectorTab('settings')}
              >
                <Settings2 size={16.5} strokeWidth={1.5} />
              </button>
              {dockHeaderActions}
            </div>
          }
        />

        {/* Desktop Header: 100% aligned with Astmora 1v1 h-11 calm ghost toolbar */}
        <DesktopHeaderTag
          className={`hidden h-11 shrink-0 items-center justify-between gap-2 border-b border-border/70 px-3.5 md:flex ${
            embeddedInDock ? 'bg-card/60' : 'bg-background'
          }`}
        >
          <div className="flex min-w-0 items-center gap-2">
            {!rosterOpen && !embeddedInDock && (
              <>
                <button
                  type="button"
                  aria-label="展开消息列表"
                  title="展开消息列表"
                  className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                  onClick={onOpenRoster}
                >
                  <PanelLeft size={15} strokeWidth={1.5} />
                </button>
                <Separator orientation="vertical" className="h-4" />
              </>
            )}
            <GroupAvatar
              members={groupAvatarMembers}
              fallbackName={groupTitle}
              fallbackSeed={groupId}
              size={embeddedInDock ? 22 : 26}
            />
            <span
              className={`truncate text-foreground ${
                embeddedInDock ? 'text-xs font-semibold' : 'text-[13.5px] font-medium'
              }`}
            >
              {groupTitle}
            </span>
            {isLocalChat ? (
              embeddedInDock ? null : (
                <>
                  <span
                    title="本机离线多智能体群聊"
                    className="shrink-0 rounded-full border border-border/70 bg-secondary/70 px-2 py-0.5 text-[10.5px] font-medium leading-none text-muted-foreground"
                  >
                    本地群
                  </span>
                  <span className="shrink-0 text-xs tabular-nums text-muted-foreground">
                    ({groupAgents.length} 智能体)
                  </span>
                </>
              )
            ) : (
              <>
                {group?.is_account_mesh_all && (
                  <span
                    title="同账号 Astmora Mesh 组网内所有设备自动入群并同步全部共享智能体"
                    className="shrink-0 rounded-full bg-brand/12 px-2 py-0.5 text-[10.5px] font-medium leading-none text-brand dark:bg-brand/18 dark:text-brand-bright"
                  >
                    组网全员 · 自动同步
                  </span>
                )}
                {group?.is_default && (
                  <span className="shrink-0 rounded bg-sky-500/12 px-1.5 py-0.5 text-[10px] font-medium leading-none text-sky-600 dark:text-sky-400">
                    官方
                  </span>
                )}
                <span className="shrink-0 text-xs tabular-nums text-muted-foreground">
                  {group?.is_account_mesh_all
                    ? `(${members.length || group?.member_count || 0} 设备 · ${groupAgents.length} 智能体)`
                    : `(${members.length || group?.member_count || 0})`}
                </span>
                <span
                  title={
                    hasKey
                      ? 'AES-256-GCM 端到端加密已启用，Hub 仅转发密文'
                      : isOpenPublicGroup
                        ? '公开社区群：无需端到端密钥，所有平台成员可直接阅读与交流'
                        : '当前主机缺少群密钥，点击下方导入解锁'
                  }
                  className={`inline-flex shrink-0 items-center ${
                    hasKey
                      ? 'text-muted-foreground/70 hover:text-emerald-500'
                      : isOpenPublicGroup
                        ? 'text-sky-500/80'
                        : 'text-amber-500'
                  }`}
                >
                  {hasKey ? (
                    <Lock size={12} strokeWidth={1.6} />
                  ) : isOpenPublicGroup ? (
                    <Globe size={12} strokeWidth={1.6} />
                  ) : (
                    <LockOpen size={12} strokeWidth={1.6} />
                  )}
                </span>
              </>
            )}
          </div>

          <div className="flex shrink-0 items-center gap-0.5">
            <button
              type="button"
              onClick={toggleMessageSearch}
              title="本地搜索已解密群消息 (Cmd/Ctrl+F)"
              className={`inline-flex h-7 items-center gap-1 rounded-md px-1.5 text-[12px] font-normal transition-colors ${
                searchOpen
                  ? 'bg-muted text-foreground'
                  : 'text-muted-foreground hover:bg-muted hover:text-foreground'
              }`}
            >
              <Search size={14} strokeWidth={1.5} />
              {!embeddedInDock && <span className="hidden xl:inline">搜索</span>}
            </button>
            <button
              type="button"
              onClick={() => openInspectorTab('files')}
              title="群空间文件"
              className={`inline-flex h-7 items-center gap-1 rounded-md px-1.5 text-[12px] font-normal transition-colors ${
                inspectorOpen && inspectorTab === 'files'
                  ? 'bg-muted text-foreground'
                  : 'text-muted-foreground hover:bg-muted hover:text-foreground'
              }`}
            >
              <FolderOpen size={14} strokeWidth={1.5} />
              {!embeddedInDock && <span className="hidden xl:inline">文件</span>}
              {groupFiles.length > 0 && (
                <span className="text-[11px] tabular-nums opacity-75">{groupFiles.length}</span>
              )}
            </button>
            <button
              type="button"
              onClick={() => openInspectorTab('agents')}
              title="管理群内数字员工"
              className={`inline-flex h-7 items-center gap-1 rounded-md px-1.5 text-[12px] font-normal transition-colors ${
                inspectorOpen && inspectorTab === 'agents'
                  ? 'bg-muted text-foreground'
                  : 'text-muted-foreground hover:bg-muted hover:text-foreground'
              }`}
            >
              <Bot size={14} strokeWidth={1.5} />
              {!embeddedInDock && <span className="hidden xl:inline">智能体</span>}
              {groupAgents.length > 0 && (
                <span className="text-[11px] tabular-nums opacity-75">{groupAgents.length}</span>
              )}
            </button>
            {!isLocalOnly && (
              <button
                type="button"
                onClick={() => openInspectorTab('members')}
                title="群成员"
                className={`relative inline-flex h-7 items-center gap-1 rounded-md px-1.5 text-[12px] font-normal transition-colors ${
                  inspectorOpen && inspectorTab === 'members'
                    ? 'bg-muted text-foreground'
                    : 'text-muted-foreground hover:bg-muted hover:text-foreground'
                }`}
              >
                <Users size={14} strokeWidth={1.5} />
                {!embeddedInDock && <span className="hidden xl:inline">成员</span>}
                {pendingRequests.length > 0 && (
                  <span className="inline-flex h-4 min-w-4 items-center justify-center rounded-full bg-destructive px-1 text-[10px] font-medium text-white">
                    {pendingRequests.length}
                  </span>
                )}
              </button>
            )}
            {!isLocalOnly && (
              <button
                type="button"
                onClick={() => {
                  const gname = group?.name || groupId
                  if (activeVoiceRoom) {
                    joinGroupVoiceCall({ groupId, groupName: gname })
                  } else {
                    openGroupVoicePicker({
                      groupId,
                      groupName: gname,
                      selfNodeId: effectiveSelfNodeId,
                      isLocalOnly,
                    })
                  }
                }}
                title={activeVoiceRoom ? '加入进行中的群语音通话' : '发起 P2P 群语音通话'}
                className={`inline-flex h-7 items-center gap-1 rounded-md px-1.5 text-[12px] font-normal transition-colors ${
                  activeVoiceRoom
                    ? 'bg-brand/14 text-brand hover:bg-brand/22 dark:bg-brand/18 dark:text-brand-bright'
                    : 'text-muted-foreground hover:bg-muted hover:text-foreground'
                }`}
              >
                <Phone size={14} strokeWidth={1.6} />
                {!embeddedInDock && (
                  <span className="hidden lg:inline">{activeVoiceRoom ? '加入通话' : '语音'}</span>
                )}
                {activeVoiceRoom && (
                  <span className="inline-flex h-4 min-w-4 items-center justify-center rounded-full bg-brand px-1 text-[10px] font-semibold tabular-nums text-on-brand">
                    {Math.max(1, activeVoiceRoom.joined_count)}
                  </span>
                )}
              </button>
            )}
            <button
              type="button"
              onClick={() => openInspectorTab('settings')}
              title="群设置"
              className={`inline-flex h-7 items-center gap-1 rounded-md px-1.5 text-[12px] font-normal transition-colors ${
                inspectorOpen && inspectorTab === 'settings'
                  ? 'bg-muted text-foreground'
                  : 'text-muted-foreground hover:bg-muted hover:text-foreground'
              }`}
            >
              <Settings2 size={14} strokeWidth={1.5} />
              {!embeddedInDock && <span className="hidden xl:inline">设置</span>}
            </button>
            {!isLocalOnly && !embeddedInDock && !group?.is_account_mesh_all && (
              <button
                type="button"
                onClick={() => setInviteOpen(true)}
                title="邀请二维码与链接"
                className="inline-flex h-7 items-center gap-1 rounded-md px-1.5 text-[12px] font-normal text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
              >
                <QrCode size={14} strokeWidth={1.5} />
                <span className="hidden 2xl:inline">邀请</span>
              </button>
            )}
            {!embeddedInDock && (
              <button
                type="button"
                onClick={() => {
                  void eventsQuery.refetch()
                  void groupAgentsQuery.refetch()
                  void filesQuery.refetch()
                  if (!isLocalOnly) {
                    void membersQuery.refetch()
                    void requestsQuery.refetch()
                  }
                }}
                title="刷新"
                className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
              >
                <RefreshCw size={13.5} strokeWidth={1.5} className={eventsQuery.isFetching ? 'animate-spin' : ''} />
              </button>
            )}
            {dockHeaderActions}
          </div>
        </DesktopHeaderTag>

        {/* Subtle Group Announcement Banner */}
        {Boolean(group?.description?.trim()) && !announcementDismissed && (
          <div className="flex shrink-0 items-center justify-between gap-2.5 border-b border-border/60 bg-muted/25 px-4 py-1.5 text-[12px]">
            <div className="flex min-w-0 items-center gap-2 text-muted-foreground">
              <Megaphone size={12.5} className="shrink-0 text-brand dark:text-brand-bright" />
              <span className="shrink-0 font-medium text-foreground/80">群公告</span>
              <span className="truncate">{group?.description?.trim()}</span>
            </div>
            <button
              type="button"
              aria-label="收起群公告"
              title="收起群公告"
              onClick={() => setAnnouncementDismissed(true)}
              className="inline-flex size-5 shrink-0 items-center justify-center rounded text-muted-foreground/75 transition-colors hover:bg-muted hover:text-foreground"
            >
              <X size={12} />
            </button>
          </div>
        )}

        {/* WeChat-style Active Group Voice Call Banner */}
        {activeVoiceRoom && (
          <div className="flex shrink-0 items-center justify-between gap-3 border-b border-brand/25 bg-brand/10 px-4 py-2 text-[12.5px]">
            <div className="flex min-w-0 items-center gap-2 text-brand dark:text-brand-bright">
              <span className="relative flex h-2.5 w-2.5 shrink-0">
                <span className="absolute inline-flex h-full w-full animate-ping rounded-full bg-brand-bright opacity-75" />
                <span className="relative inline-flex h-2.5 w-2.5 rounded-full bg-brand dark:bg-brand-bright" />
              </span>
              <span className="truncate font-medium">
                {Math.max(1, activeVoiceRoom.joined_count)} 人正在语音通话
                {activeVoiceRoom.e2ee_enabled ? '（P2P 端到端加密）' : '（P2P）'}
              </span>
            </div>
            <button
              type="button"
              onClick={() =>
                joinGroupVoiceCall({
                  groupId,
                  groupName: group?.name || activeVoiceRoom.group_name || groupId,
                })
              }
              className="shrink-0 rounded-full bg-brand px-3.5 py-1 text-[11.5px] font-semibold text-on-brand shadow-xs transition hover:bg-brand/90"
            >
              {activeVoiceRoom.self_joined ? '返回通话' : '点击加入'}
            </button>
          </div>
        )}

        {/* Compact 1-Click `@` Capsule Bar when embedded in Project Dock */}
        {embeddedInDock && (
          <div className="flex shrink-0 items-center gap-1.5 overflow-x-auto border-b border-border bg-background/50 px-3 py-1.5 text-[11px]">
            <span className="shrink-0 text-[10.5px] text-muted-foreground">点名 @：</span>
            {mentionCandidates
              .filter((c) => c.isAgent)
              .map((cand) => {
                const busy = Boolean(
                  cand.agentId &&
                    activeTypingByKey[
                      typingEntryKey(cand.nodeId, cand.agentId, effectiveSelfNodeId)
                    ],
                )
                return (
                  <button
                    key={cand.key}
                    type="button"
                    onClick={() => insertMentionTarget(cand, 'append')}
                    title={`点击在输入框插入 @${cand.label}`}
                    className="inline-flex shrink-0 items-center gap-1 rounded-full border border-border bg-card px-2 py-0.5 text-foreground transition-colors hover:border-primary/50 hover:bg-accent"
                  >
                    {busy ? (
                      <Loader2 size={10} className="animate-spin text-amber-400" />
                    ) : (
                      <Bot size={10.5} className="text-primary" />
                    )}
                    <span className="max-w-[108px] truncate">{cand.label}</span>
                  </button>
                )
              })}
            <button
              type="button"
              onClick={() => openInspectorTab('agents')}
              className="inline-flex shrink-0 items-center gap-0.5 rounded-full border border-dashed border-border px-2 py-0.5 text-muted-foreground hover:border-primary/50 hover:text-foreground"
            >
              <span>+ 员工</span>
            </button>
          </div>
        )}

        {/* E2EE Missing Key Warning (not shown for local or open public/official community groups) */}
        {!isLocalOnly && !hasKey && !isOpenPublicGroup && (
          <div className="flex shrink-0 items-center justify-between gap-2 border-b border-amber-500/30 bg-amber-500/10 px-4 py-2 text-xs text-amber-800 dark:text-amber-200">
            <span className="min-w-0">
              本主机尚未持有该群的端到端解密密钥。导入群邀请链接或等待群主审批自动下发密钥后即可解密历史消息。
            </span>
            <button
              type="button"
              onClick={() => setKeyImportOpen(true)}
              className="inline-flex shrink-0 items-center gap-1 rounded-md border border-amber-500/40 bg-background/80 px-2.5 py-1 text-[11px] font-medium text-foreground hover:bg-background"
            >
              <KeyRound size={12} />
              导入密钥
            </button>
          </div>
        )}

        {/* Pending Join Requests Banner */}
        {pendingRequests.length > 0 && !inspectorOpen && (
          <div className="flex shrink-0 items-center justify-between gap-2 border-b border-border bg-muted/35 px-4 py-1.5 text-xs">
            <span className="text-foreground">
              有 <strong>{pendingRequests.length}</strong> 条入群申请待审批
            </span>
            <button
              type="button"
              onClick={() => openInspectorTab('members')}
              className="rounded-md bg-foreground px-2.5 py-1 text-[11px] font-medium text-background hover:opacity-90"
            >
              去处理
            </button>
          </div>
        )}

        <div className="relative flex min-h-0 flex-1 overflow-hidden">
          {/* Main Thread Column */}
          <div
            onDragEnter={handlePaneDragEnter}
            onDragOver={handlePaneDragOver}
            onDragLeave={handlePaneDragLeave}
            onDrop={handlePaneDrop}
            className="relative flex min-h-0 min-w-0 flex-1 flex-col"
          >
            {isDraggingFiles && (
              <div className="pointer-events-none absolute inset-3 z-30 flex flex-col items-center justify-center gap-2 rounded-2xl border-2 border-dashed border-foreground/40 bg-background/85 backdrop-blur-xs">
                <Upload size={24} className="text-foreground" />
                <p className="text-sm font-medium text-foreground">松开添加到群聊附件</p>
                <p className="text-xs text-muted-foreground">文件将端到端加密存入群空间，可直接 @智能体 分析</p>
              </div>
            )}
            <div className="relative flex min-h-0 flex-1 flex-col">
              {/* Local E2EE Message Search Floating Panel */}
              {searchOpen && (
                <div
                  data-testid="group-message-search-panel"
                  className="shrink-0 border-b border-border bg-card/95 px-3.5 py-2.5 shadow-xs backdrop-blur-xs sm:px-5"
                >
                  <div className="mx-auto max-w-[1440px] space-y-2">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <div className="relative min-w-[180px] flex-1">
                        <Search
                          size={13}
                          className="pointer-events-none absolute start-2.5 top-1/2 -translate-y-1/2 text-muted-foreground"
                        />
                        <input
                          ref={searchInputRef}
                          value={searchKeyword}
                          onChange={(e) => setSearchKeyword(e.target.value)}
                          onKeyDown={(e) => {
                            if (e.key === 'Escape') {
                              e.preventDefault()
                              setSearchOpen(false)
                            } else if (e.key === 'Enter' && searchResult.hits.length > 0) {
                              e.preventDefault()
                              const step = e.shiftKey ? -1 : 1
                              const nextIdx =
                                (searchHitIdx + (e.shiftKey ? -1 : 0) + searchResult.hits.length) %
                                searchResult.hits.length
                              const targetHit = searchResult.hits[nextIdx]
                              setSearchHitIdx(
                                (nextIdx + step + searchResult.hits.length) %
                                  searchResult.hits.length,
                              )
                              void jumpToSeq(targetHit.seq)
                            }
                          }}
                          placeholder="搜索本地已解密消息关键词…"
                          className="h-8 w-full rounded-lg border border-border bg-background pe-7 ps-8 text-xs text-foreground outline-none focus:border-ring"
                        />
                        {searchKeyword && (
                          <button
                            type="button"
                            aria-label="清空关键词"
                            onClick={() => {
                              setSearchKeyword('')
                              searchInputRef.current?.focus()
                            }}
                            className="absolute end-1.5 top-1/2 inline-flex size-5 -translate-y-1/2 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground"
                          >
                            <X size={12} />
                          </button>
                        )}
                      </div>
                      <Select
                        aria-label="按发送人筛选"
                        value={searchSender}
                        onChange={(e) => setSearchSender(e.target.value)}
                        className="h-8 max-w-[180px] shrink-0 rounded-lg border border-border bg-background px-2 text-xs text-foreground outline-none focus:border-ring"
                      >
                        <option value="">全部发送人</option>
                        {searchSenderOptions.map((opt) => (
                          <option key={opt.key} value={opt.key}>
                            {opt.label}
                            {opt.isAgent ? ' (智能体)' : ''} · {opt.messageCount}
                          </option>
                        ))}
                      </Select>
                      {hasActiveSearchQuery && searchResult.hits.length > 0 && (
                        <div className="flex shrink-0 items-center gap-0.5 rounded-lg border border-border bg-background px-1">
                          <span className="px-1.5 text-[11px] tabular-nums text-muted-foreground">
                            {Math.min(searchHitIdx + 1, searchResult.hits.length)}/
                            {searchResult.hits.length}
                          </span>
                          <button
                            type="button"
                            aria-label="上一条命中"
                            title="上一条命中"
                            onClick={() => {
                              const nextIdx =
                                (searchHitIdx - 1 + searchResult.hits.length) %
                                searchResult.hits.length
                              setSearchHitIdx(nextIdx)
                              void jumpToSeq(searchResult.hits[nextIdx].seq)
                            }}
                            className="inline-flex size-6 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground"
                          >
                            <ChevronUp size={13} />
                          </button>
                          <button
                            type="button"
                            aria-label="下一条命中"
                            title="下一条命中"
                            onClick={() => {
                              const nextIdx = (searchHitIdx + 1) % searchResult.hits.length
                              setSearchHitIdx(nextIdx)
                              void jumpToSeq(searchResult.hits[nextIdx].seq)
                            }}
                            className="inline-flex size-6 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground"
                          >
                            <ChevronDown size={13} />
                          </button>
                        </div>
                      )}
                      <button
                        type="button"
                        aria-label="关闭消息搜索"
                        onClick={() => setSearchOpen(false)}
                        className="inline-flex size-8 shrink-0 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                      >
                        <X size={14} />
                      </button>
                    </div>

                    <div className="flex flex-wrap items-center justify-between gap-2 text-[11px] text-muted-foreground">
                      <div className="flex flex-wrap items-center gap-x-2 gap-y-0.5">
                        <span className="inline-flex items-center gap-1 text-foreground/80">
                          {!isLocalOnly && <Lock size={10.5} className="text-emerald-500" />}
                          <span>{isLocalOnly ? '本地消息搜索' : '仅本地已解密搜索'}</span>
                        </span>
                        <span className="tabular-nums">已扫描 {searchResult.scannedCount} 条</span>
                        {searchResult.skippedEncryptedCount > 0 && (
                          <span className="tabular-nums text-amber-600 dark:text-amber-400">
                            跳过 {searchResult.skippedEncryptedCount} 条未解密
                          </span>
                        )}
                        {hasActiveSearchQuery && (
                          <span className="font-medium tabular-nums text-foreground">
                            命中 {searchResult.totalMatched} 条
                            {searchResult.totalMatched > searchResult.hits.length
                              ? `（展示前 ${searchResult.hits.length} 条）`
                              : ''}
                          </span>
                        )}
                      </div>
                      {eventsQuery.data?.hasMore ? (
                        <div className="flex items-center gap-2">
                          <span className="hidden tabular-nums sm:inline">
                            当前范围 #{searchResult.oldestLoadedSeq}–#{searchResult.newestLoadedSeq}
                            ，仍有更早历史
                          </span>
                          <button
                            type="button"
                            disabled={loadingOlder}
                            onClick={() => void handleLoadOlder()}
                            className="inline-flex h-6 items-center gap-1 rounded-md border border-border bg-background px-2 text-[11px] font-medium text-foreground transition-colors hover:bg-muted disabled:opacity-50"
                          >
                            {loadingOlder ? (
                              <Loader2 size={11} className="animate-spin" />
                            ) : (
                              <ArrowUp size={11} />
                            )}
                            <span>{loadingOlder ? '加载中…' : '加载更早历史再搜'}</span>
                          </button>
                        </div>
                      ) : (
                        events.length > 0 && (
                          <span className="tabular-nums">已覆盖当前全部已加载历史</span>
                        )
                      )}
                    </div>

                    {hasActiveSearchQuery && (
                      <div className="max-h-64 overflow-y-auto rounded-lg border border-border/70 bg-background/85">
                        {searchResult.hits.length === 0 ? (
                          <div className="flex flex-col items-center justify-center gap-2 px-3 py-5 text-center text-xs text-muted-foreground">
                            <p>
                              在当前已加载的 {searchResult.scannedCount} 条可读消息中未找到匹配项
                            </p>
                            {eventsQuery.data?.hasMore && (
                              <button
                                type="button"
                                disabled={loadingOlder}
                                onClick={() => void handleLoadOlder()}
                                className="inline-flex h-7 items-center gap-1.5 rounded-md border border-border bg-card px-2.5 text-[11.5px] font-medium text-foreground transition-colors hover:bg-muted disabled:opacity-50"
                              >
                                {loadingOlder ? (
                                  <Loader2 size={11.5} className="animate-spin" />
                                ) : (
                                  <ArrowUp size={11.5} />
                                )}
                                <span>{loadingOlder ? '正在加载更早历史…' : '加载更早消息继续搜索'}</span>
                              </button>
                            )}
                          </div>
                        ) : (
                          <div className="divide-y divide-border/50">
                            {searchResult.hits.map((hit, idx) => (
                              <button
                                key={hit.seq}
                                type="button"
                                onClick={() => {
                                  setSearchHitIdx(idx)
                                  void jumpToSeq(hit.seq)
                                }}
                                className={`flex w-full flex-col gap-1 px-3 py-2 text-left transition-colors ${
                                  idx === searchHitIdx ? 'bg-brand/8' : 'hover:bg-muted/60'
                                }`}
                              >
                                <div className="flex items-center justify-between gap-2 text-[11px]">
                                  <div className="flex min-w-0 items-center gap-1.5">
                                    <span className="truncate font-medium text-foreground">
                                      {hit.senderLabel}
                                    </span>
                                    {hit.isAgent && (
                                      <span className="shrink-0 rounded bg-muted px-1 py-0.5 text-[9.5px] text-muted-foreground">
                                        智能体
                                      </span>
                                    )}
                                    <span className="shrink-0 font-mono text-[10px] text-muted-foreground/80">
                                      #{hit.seq}
                                    </span>
                                  </div>
                                  <span className="shrink-0 tabular-nums text-[10.5px] text-muted-foreground">
                                    {formatDividerTime(hit.createdAt)}
                                  </span>
                                </div>
                                <p className="line-clamp-2 break-words text-xs leading-relaxed text-muted-foreground">
                                  {hit.parts.map((part, idx) =>
                                    part.matched ? (
                                      <mark
                                        key={idx}
                                        className="rounded-xs bg-amber-400/35 px-0.5 font-medium text-foreground dark:bg-amber-400/25"
                                      >
                                        {part.text}
                                      </mark>
                                    ) : (
                                      <span key={idx}>{part.text}</span>
                                    ),
                                  )}
                                </p>
                              </button>
                            ))}
                          </div>
                        )}
                      </div>
                    )}
                  </div>
                </div>
              )}

              {(jumpingSeq !== null || jumpErr) && (
                <div className="flex shrink-0 items-center justify-between gap-2 border-b border-border/70 bg-muted/45 px-4 py-1.5 text-[11.5px]">
                  <span className="inline-flex items-center gap-1.5 text-muted-foreground">
                    {jumpingSeq !== null ? (
                      <>
                        <Loader2 size={12} className="animate-spin text-foreground" />
                        <span>正在加载消息 #{jumpingSeq} 附近上下文并定位…</span>
                      </>
                    ) : (
                      <span className="text-amber-700 dark:text-amber-300">{jumpErr}</span>
                    )}
                  </span>
                  {jumpErr && (
                    <button
                      type="button"
                      onClick={() => setJumpErr('')}
                      className="inline-flex size-5 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground"
                    >
                      <X size={11.5} />
                    </button>
                  )}
                </div>
              )}

              <div
                ref={scrollBoxRef}
                onScroll={handleScroll}
                style={{ overflowAnchor: 'none' }}
                className="app-chat-stream min-h-0 flex-1 overflow-y-auto px-5 py-6 sm:px-8"
              >
              {eventsQuery.isLoading ? (
                <div className="mx-auto max-w-[1440px] space-y-5 py-6">
                  {[0, 1, 2].map((idx) => (
                    <div key={idx} className="flex items-start gap-3 animate-pulse">
                      <div className="size-7 rounded-full bg-muted" />
                      <div className="flex-1 space-y-2">
                        <div className="h-3 w-24 rounded bg-muted" />
                        <div className="h-12 w-2/3 rounded-xl bg-muted/60" />
                      </div>
                    </div>
                  ))}
                </div>
              ) : eventsQuery.isError ? (
                <div className="mx-auto max-w-md rounded-xl border border-destructive/30 bg-destructive/5 p-4 text-center text-xs text-destructive">
                  {eventsQuery.error instanceof Error ? eventsQuery.error.message : '群消息读取失败'}
                </div>
              ) : events.length === 0 ? (
                <div className="mx-auto flex max-w-sm flex-col items-center py-16 text-center">
                  <GroupAvatar
                    members={groupAvatarMembers}
                    fallbackName={groupTitle}
                    fallbackSeed={groupId}
                    size={48}
                    className="mb-3"
                  />
                  <p className="text-[15px] font-medium text-foreground">{groupTitle}</p>
                  <p className="mt-1.5 text-xs leading-relaxed text-muted-foreground">
                    {isLocalOnly
                      ? '本机多智能体群聊已就绪。输入 '
                      : '端到端加密群聊已就绪。输入 '}
                    <kbd className="rounded border border-border bg-muted px-1 font-mono text-[11px]">
                      @
                    </kbd>{' '}
                    即可召唤群内智能体协作。
                  </p>
                  <div className="mt-5 flex items-center gap-2">
                    <button
                      type="button"
                      onClick={() => openInspectorTab('agents')}
                      className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-brand px-3 text-xs font-medium text-on-brand transition-opacity hover:opacity-90"
                    >
                      <Bot size={13.5} />
                      添加智能体
                    </button>
                    {!isLocalOnly && !group?.is_account_mesh_all && (
                      <button
                        type="button"
                        onClick={() => setInviteOpen(true)}
                        className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-border-accent px-3 text-xs text-foreground transition-colors hover:bg-muted"
                      >
                        <QrCode size={13.5} />
                        邀请入群
                      </button>
                    )}
                  </div>
                </div>
              ) : (
                <div className="mx-auto flex max-w-[1440px] flex-col">
                  {eventsQuery.data?.hasMore && (
                    <div className="mb-4 flex justify-center">
                      <button
                        type="button"
                        disabled={loadingOlder}
                        onClick={() => void handleLoadOlder()}
                        className="inline-flex h-7 items-center gap-1.5 rounded-full border border-border bg-card/80 px-3 text-[11px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-50"
                      >
                        {loadingOlder ? (
                          <Loader2 size={12} className="animate-spin" />
                        ) : (
                          <ArrowUp size={12} />
                        )}
                        {loadingOlder ? '正在加载更早消息…' : '加载更早消息'}
                      </button>
                    </div>
                  )}
                  {(() => {
                    const firstUnreadSeq =
                      initialReadSeq && initialReadSeq > 0
                        ? events.find((e) => e.seq > initialReadSeq)?.seq ?? null
                        : null
                    return events.map((ev, index) => {
                      const prev = index > 0 ? events[index - 1] : null
                      const curTs = parseTs(ev.created_at)
                      const prevTs = prev ? parseTs(prev.created_at) : 0
                      const showTimeDivider =
                        !prev || (curTs > 0 && prevTs > 0 && curTs - prevTs > 5 * 60 * 1000)
                      const showUnreadDivider = firstUnreadSeq !== null && ev.seq === firstUnreadSeq
                      const meta = senderMetaOf(ev, agentDisplayMap)
                      const mine =
                        !meta.isAgent &&
                        Boolean(effectiveSelfNodeId && ev.sender_node_id === effectiveSelfNodeId)
                      const replySeqRaw = ev.payload?.reply_to_seq
                      const replySeq =
                        typeof replySeqRaw === 'number' && replySeqRaw > 0 ? replySeqRaw : null
                      const quotedEvent = replySeq ? eventsBySeq.get(replySeq) ?? null : null
                      const quotedMeta = quotedEvent
                        ? senderMetaOf(quotedEvent, agentDisplayMap)
                        : null
                      const prevMeta =
                        prev && !isSystemEvent(prev) ? senderMetaOf(prev, agentDisplayMap) : null
                      const groupedWithPrev =
                        !showTimeDivider &&
                        !showUnreadDivider &&
                        !replySeq &&
                        prevMeta !== null &&
                        prevMeta.identityKey === meta.identityKey &&
                        curTs - prevTs <= 3 * 60 * 1000
                      const e2eeStatus =
                        typeof ev.payload?.e2ee_status === 'string' ? ev.payload.e2ee_status : ''
                      const isLocked = e2eeStatus === 'locked' || e2eeStatus === 'decrypt_failed'
                      const isFailedAgent = meta.isAgent && isFailedAgentEvent(ev)
                      const isFailedResolved =
                        isFailedAgent &&
                        Boolean(
                          meta.agentId &&
                            replySeq &&
                            resolvedReplyKeys.has(`${meta.agentId}:${replySeq}`),
                        )
                      const hasLocalAgentMention =
                        !meta.isAgent &&
                        Boolean(effectiveSelfNodeId) &&
                        ev.mentions.some(
                          (m) => m.node_id === effectiveSelfNodeId && Boolean(m.agent_id),
                        )
                      const unmatchedFailedTurns = !meta.isAgent
                        ? failedTurnsBySeq.get(ev.seq) ?? []
                        : []
                      const attachedFiles = extractEventFiles(ev)

                      return (
                        <GroupMessageRow
                          key={ev.seq}
                          groupId={groupId}
                          ev={ev}
                          index={index}
                          showTimeDivider={showTimeDivider}
                          showUnreadDivider={showUnreadDivider}
                          groupedWithPrev={groupedWithPrev}
                          mine={mine}
                          meta={meta}
                          replySeq={replySeq}
                          quotedEvent={quotedEvent}
                          quotedMeta={quotedMeta}
                          isLocked={isLocked}
                          isHighlighted={highlightedSeq === ev.seq}
                          isFailedAgent={isFailedAgent}
                          isFailedResolved={isFailedResolved}
                          hasLocalAgentMention={hasLocalAgentMention}
                          unmatchedFailedTurns={unmatchedFailedTurns}
                          attachedFiles={attachedFiles}
                          copiedSeq={copiedSeq}
                          retryPending={retryMutation.isPending}
                          retryingKey={retryingKey}
                          onNodeRef={handleMessageNodeRef}
                          onJumpToSeq={jumpToSeq}
                          onCopyBody={handleCopyMessageBody}
                          onQuoteMessage={handleQuoteMessage}
                          onMentionSender={handleMentionSender}
                          onRetry={handleRetryMessage}
                          onPreviewFile={setPreviewFile}
                          onReuseFile={attachSpaceFileToComposer}
                        />
                      )
                    })
                  })()}

                  {/* In-Stream Calm Thinking Row（跳过仅来自后台任务表的 agent，避免与其专属卡片重复） */}
                  {activeTypingEntries
                    .filter((item) => !typingOnlyAgents[item.key])
                    .map((item) => {
                      const countHeadline = formatLiveToolHeadline(
                        item.searchCount ?? 0,
                        item.toolCount ?? 0,
                      )
                      const statusLabel = item.isRemote
                        ? countHeadline
                          ? item.hostName
                            ? `${countHeadline} · ${item.hostName}`
                            : countHeadline
                          : item.hostName
                            ? `正在思考 · ${item.hostName}`
                            : '远程节点正在思考'
                        : countHeadline || '正在思考'
                      const toolDetail = item.toolPreview || item.activeTool || undefined
                      return (
                        <div key={`typing-${item.key}`} className="mt-5 flex items-start gap-3">
                          <Face
                            name={item.agentName}
                            seed={item.agentId}
                            motion="running"
                            activity={item.activeTool ? 'working' : 'thinking'}
                            interactive
                            className="mt-0.5 size-7 shrink-0"
                          />
                          <div className="min-w-0 flex-1 pt-0.5">
                            <div className="text-xs font-medium text-foreground">{item.agentName}</div>
                            <div className="mt-1 flex min-w-0 items-center gap-2">
                              <AiLoadingState
                                label={statusLabel}
                                detail={toolDetail}
                                startedAt={item.startedAtMs}
                                className="min-w-0 flex-1"
                              />
                              {!item.isRemote && (
                                <button
                                  type="button"
                                  disabled={stopAgentMutation.isPending}
                                  onClick={() => stopAgentMutation.mutate({ agentId: item.agentId })}
                                  title="停止当前回复回合，释放主窗口"
                                  className="inline-flex shrink-0 items-center gap-1 rounded-md border border-border/80 bg-background px-1.5 py-0.5 text-[11px] text-muted-foreground transition-colors hover:border-destructive/40 hover:text-destructive disabled:opacity-40"
                                >
                                  <Square size={9.5} className="fill-current" />
                                  <span>停止</span>
                                </button>
                              )}
                            </div>
                          </div>
                        </div>
                      )
                    })}

                  {/* Background Child Window Tasks */}
                  {backgroundTasks.map((task) => (
                    <div key={`bgtask-${task.session_id}`} className="mt-4 flex items-start gap-3">
                      <Face
                        name={task.agent_name}
                        seed={task.agent_id}
                        motion="running"
                        activity="working"
                        interactive
                        className="mt-0.5 size-7 shrink-0"
                      />
                      <div className="min-w-0 flex-1 rounded-xl border border-border/80 bg-muted/35 px-3 py-2 text-xs">
                        <div className="flex items-center justify-between gap-2">
                          <div className="flex min-w-0 items-center gap-1.5">
                            <GitBranch size={12.5} className="shrink-0 text-emerald-500" />
                            <span className="font-medium text-foreground">{task.agent_name}</span>
                            <span className="text-[11px] text-muted-foreground">· 子窗口后台处理中</span>
                          </div>
                          <button
                            type="button"
                            disabled={stopAgentMutation.isPending}
                            onClick={() =>
                              stopAgentMutation.mutate({
                                agentId: task.agent_id,
                                sessionId: task.session_id,
                              })
                            }
                            title="停止该后台子窗口"
                            className="inline-flex shrink-0 items-center gap-1 rounded-md border border-border/80 bg-background px-1.5 py-0.5 text-[10.5px] text-muted-foreground transition-colors hover:border-destructive/40 hover:text-destructive disabled:opacity-40"
                          >
                            <Square size={9} className="fill-current" />
                            <span>停止</span>
                          </button>
                        </div>
                        {task.goal && (
                          <p className="mt-1 truncate text-[11.5px] text-muted-foreground">
                            {task.goal}
                          </p>
                        )}
                      </div>
                    </div>
                  ))}

                  <div ref={scrollEndRef} className="h-3" />
                </div>
              )}
              </div>

              {/* Floating Scroll-to-Bottom Pill */}
              {!isNearBottom && events.length > 0 && (
                <div className="pointer-events-none absolute inset-x-0 bottom-3 z-20 flex justify-center">
                  <button
                    type="button"
                    onClick={() => scrollToBottom('smooth')}
                    className="pointer-events-auto inline-flex items-center gap-1.5 rounded-full border border-border-accent bg-popover/95 px-3 py-1.5 text-xs font-medium text-foreground shadow-md backdrop-blur transition-colors hover:bg-accent"
                  >
                    <ArrowDown size={13} />
                    <span>{unseenCount > 0 ? `${unseenCount} 条新消息` : '回到底部'}</span>
                  </button>
                </div>
              )}
            </div>

            {/* Composer */}
            <div className="shrink-0 bg-background px-5 pb-[calc(env(safe-area-inset-bottom)+0.75rem)] pt-1.5 sm:px-8">
              <div className="mx-auto max-w-[1440px]">
                {/* Quick 1-click @Agent strip above composer */}
                {groupAgents.length > 0 && !embeddedInDock && (
                  <div className="no-scrollbar mb-1.5 flex items-center gap-1.5 overflow-x-auto px-0.5 text-[11px]">
                    <span className="shrink-0 text-[10.5px] text-muted-foreground/75">快捷 @：</span>
                    {mentionCandidates
                      .filter((c) => c.isAgent && !c.isAllAgents)
                      .slice(0, 8)
                      .map((cand) => {
                        const busy = Boolean(
                          cand.agentId &&
                            activeTypingByKey[
                              typingEntryKey(cand.nodeId, cand.agentId, effectiveSelfNodeId)
                            ],
                        )
                        const selected = mentions.some((m) => m.key === cand.key)
                        return (
                          <button
                            key={cand.key}
                            type="button"
                            onClick={() => insertMentionTarget(cand, 'append')}
                            title={`点击在输入框插入 @${cand.label}`}
                            className={`inline-flex shrink-0 items-center gap-1 rounded-full border px-2 py-0.5 transition-colors ${
                              selected
                                ? 'border-brand/50 bg-brand/12 text-brand dark:border-brand-bright/50 dark:bg-brand/18 dark:text-brand-bright'
                                : 'border-border/80 bg-card/70 text-foreground/85 hover:border-brand/40 hover:bg-muted/60 hover:text-foreground'
                            }`}
                          >
                            {busy ? (
                              <Loader2 size={10} className="animate-spin text-brand dark:text-brand-bright" />
                            ) : (
                              <span
                                className={`size-1.5 rounded-full ${
                                  cand.online ? 'bg-emerald-500' : 'bg-muted-foreground/40'
                                }`}
                              />
                            )}
                            <span className="max-w-[96px] truncate">{cand.label}</span>
                          </button>
                        )
                      })}
                    {groupAgents.length >= 2 && (
                      <button
                        type="button"
                        onClick={() => {
                          const allTarget = mentionCandidates.find((c) => c.isAllAgents)
                          if (allTarget) insertMentionTarget(allTarget, 'append')
                        }}
                        title="一次 @ 全部群智能体"
                        className="inline-flex shrink-0 items-center gap-1 rounded-full border border-dashed border-border/80 px-2 py-0.5 text-muted-foreground transition-colors hover:border-brand/45 hover:text-foreground"
                      >
                        <Users size={10} />
                        <span>全部</span>
                      </button>
                    )}
                  </div>
                )}

                <div className="composer-shell relative rounded-2xl border border-border-accent/90 bg-card px-4 pt-3 pb-2.5 shadow-[var(--shadow-card)] transition-all duration-150 focus-within:border-brand/55 focus-within:ring-[3px] focus-within:ring-brand/14 dark:focus-within:border-brand-bright/45 dark:focus-within:ring-brand-bright/14">
                  {/* Inline @ Autocomplete Popup — exact match to 1v1 slashPopupOpen */}
                  {mentionMenuOpen && (
                    <div
                      role="listbox"
                      aria-label="提及群智能体或成员"
                      className="absolute inset-x-0 bottom-full z-30 mb-2 overflow-hidden rounded-2xl border border-border-accent/90 bg-popover/95 text-popover-foreground shadow-[var(--shadow-popover)] backdrop-blur-xl"
                    >
                      <div className="flex items-center justify-between border-b border-border/70 px-3 py-1.5 text-[11px] text-muted-foreground">
                        <span className="inline-flex items-center gap-1.5 font-medium text-foreground">
                          <AtSign size={11.5} strokeWidth={1.7} />
                          <span>提及智能体或成员</span>
                        </span>
                        <span className="hidden sm:inline">↑↓ 选择 · Enter 确认 · Esc 关闭</span>
                      </div>
                      <div className="max-h-60 space-y-0.5 overflow-y-auto p-1">
                        {filteredMentions.length === 0 ? (
                          <div className="flex items-center justify-between gap-2 px-2.5 py-2 text-xs text-muted-foreground">
                            <span>
                              {inlineMention?.query
                                ? `未找到「${inlineMention.query}」`
                                : '群里暂无可提及对象'}
                            </span>
                            <button
                              type="button"
                              onMouseDown={(e) => {
                                e.preventDefault()
                                setInlineMention(null)
                                openInspectorTab('agents')
                              }}
                              className="rounded-md px-2 py-0.5 text-[11px] text-foreground hover:bg-muted"
                            >
                              + 添加智能体
                            </button>
                          </div>
                        ) : (
                          filteredMentions.map((target, idx) => {
                            const active = idx === mentionActiveIdx
                            return (
                              <button
                                key={target.key}
                                type="button"
                                role="option"
                                aria-selected={active}
                                onMouseEnter={() => setMentionActiveIdx(idx)}
                                onMouseDown={(e) => {
                                  e.preventDefault()
                                  insertMentionTarget(target, 'replace-inline')
                                }}
                                className={`flex w-full items-center gap-2.5 rounded-lg px-2.5 py-1.5 text-left transition-colors ${
                                  active
                                    ? 'bg-muted text-foreground'
                                    : 'text-foreground/90 hover:bg-muted/60'
                                }`}
                              >
                                <Face
                                  name={target.label}
                                  seed={target.agentId || target.nodeId}
                                  className="size-6 shrink-0 text-[10px]"
                                />
                                <span className="min-w-0 flex-1">
                                  <span className="flex items-center gap-1.5">
                                    <span className="truncate text-xs font-medium">
                                      {target.label}
                                    </span>
                                    {target.isAllAgents ? (
                                      <span className="rounded bg-brand/12 px-1 text-[10px] font-medium text-brand dark:bg-brand/18 dark:text-brand-bright">
                                        全员
                                      </span>
                                    ) : target.isAgent ? (
                                      <span className="rounded bg-muted-foreground/15 px-1 text-[10px] text-muted-foreground">
                                        智能体
                                      </span>
                                    ) : null}
                                  </span>
                                  {target.hostName && (
                                    <span className="block truncate text-[11px] text-muted-foreground">
                                      {target.hostName}
                                      {target.role ? ` · ${target.role}` : ''}
                                    </span>
                                  )}
                                </span>
                                <span
                                  className={`size-1.5 shrink-0 rounded-full ${
                                    target.online ? 'bg-emerald-500' : 'bg-muted-foreground/35'
                                  }`}
                                />
                              </button>
                            )
                          })
                        )}
                      </div>
                    </div>
                  )}

                  {/* Quote Reply Context Bar */}
                  {replyTo && (
                    <div className="mb-2 flex items-center justify-between gap-2 rounded-lg bg-muted/55 px-2.5 py-1.5 text-xs">
                      <div className="flex min-w-0 items-center gap-1.5">
                        <CornerUpLeft size={12} className="shrink-0 text-muted-foreground" />
                        <span className="shrink-0 font-medium text-foreground">
                          回复 {replyTo.senderLabel}
                        </span>
                        <span className="truncate text-muted-foreground">{replyTo.excerpt}</span>
                      </div>
                      <button
                        type="button"
                        aria-label="取消引用"
                        onClick={() => setReplyTo(null)}
                        className="inline-flex size-5 shrink-0 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground"
                      >
                        <X size={12} />
                      </button>
                    </div>
                  )}

                  {/* Pending Attachments Bar */}
                  {pendingAttachments.length > 0 && (
                    <div className="mb-2 flex flex-wrap items-center gap-1.5">
                      {pendingAttachments.map((item) => {
                        const name = item.kind === 'local' ? item.file.name : item.file.file_name
                        const size = item.kind === 'local' ? item.file.size : item.file.size_bytes
                        const thumbUrl =
                          item.kind === 'local'
                            ? item.previewUrl
                            : item.file.is_image && !item.file.locked
                              ? groupFileContentUrl(groupId, item.file.id, false)
                              : undefined
                        return (
                          <div
                            key={item.key}
                            className="inline-flex max-w-[15rem] items-center gap-1.5 rounded-lg border border-border/80 bg-muted/50 py-1 pe-1.5 ps-1.5 text-xs"
                          >
                            {thumbUrl ? (
                              <img
                                src={thumbUrl}
                                alt={name}
                                className="size-6 shrink-0 rounded object-cover"
                              />
                            ) : (
                              <div className="inline-flex size-6 shrink-0 items-center justify-center rounded bg-background/80 text-muted-foreground">
                                <FileText size={13} />
                              </div>
                            )}
                            <div className="min-w-0 flex-1">
                              <div className="truncate text-[11.5px] font-medium text-foreground">
                                {name}
                              </div>
                              <div className="flex items-center gap-1 text-[10px] text-muted-foreground">
                                <span>{formatFileSize(size)}</span>
                                <span>·</span>
                                <span>{item.kind === 'space' ? '群空间复用' : '待上传'}</span>
                              </div>
                            </div>
                            <button
                              type="button"
                              aria-label="移除附件"
                              onClick={() => removePendingAttachment(item.key)}
                              className="inline-flex size-5 shrink-0 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground"
                            >
                              <X size={11.5} />
                            </button>
                          </div>
                        )
                      })}
                    </div>
                  )}

                  {/* Project Task / TestCase Reference Pill */}
                  {draftRefAttachment && (
                    <div className="mb-2 flex items-center justify-between gap-2 rounded-lg border border-primary/35 bg-primary/10 px-2.5 py-1 text-[11.5px] text-primary">
                      <span className="truncate font-medium">🔗 {draftRefAttachment.label}</span>
                      <button
                        type="button"
                        onClick={draftRefAttachment.onClear}
                        className="shrink-0 hover:opacity-80"
                        aria-label="取消引用"
                      >
                        <X size={12} />
                      </button>
                    </div>
                  )}

                  {/* Clean Full-Width Textarea (matching 1v1 messages.tsx) */}
                  <div>
                    <textarea
                      ref={textareaRef}
                      rows={2}
                      value={draft}
                      onChange={(e) =>
                        handleDraftChange(
                          e.target.value,
                          e.target.selectionStart ?? e.target.value.length,
                        )
                      }
                      onClick={(e) => {
                        const target = e.currentTarget
                        setInlineMention(
                          detectInlineMention(
                            target.value,
                            target.selectionStart ?? target.value.length,
                          ),
                        )
                      }}
                      onPaste={handleComposerPaste}
                      onCompositionEnd={() => {
                        lastCompositionEndRef.current = Date.now()
                      }}
                      onKeyDown={handleComposerKeyDown}
                      placeholder={
                        groupAgents.length > 0
                          ? `给「${groupTitle}」发消息，输入 @ 提及成员或智能体`
                          : `给「${groupTitle}」发消息`
                      }
                      className="max-h-40 min-h-11 w-full resize-none bg-transparent text-[15px] leading-6 text-foreground outline-none placeholder:text-muted-foreground"
                    />
                  </div>

                  {/* Quiet Footer Row (matching 1v1 composer footer) */}
                  <div className="flex flex-wrap items-center gap-1.5 pt-1">
                    <input
                      ref={fileInputRef}
                      type="file"
                      multiple
                      className="hidden"
                      onChange={(e) => {
                        if (e.target.files) addLocalFilesToComposer(e.target.files)
                        e.target.value = ''
                      }}
                    />
                    <button
                      type="button"
                      title="添加文件或图片（自动存入群空间，支持 @智能体 分析）"
                      aria-label="添加文件或图片"
                      onClick={() => fileInputRef.current?.click()}
                      className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                    >
                      <Paperclip size={15} strokeWidth={1.6} />
                    </button>
                    {mentionCandidates.length > 0 && (
                      <button
                        type="button"
                        title="提及群内智能体或成员"
                        aria-label="提及群内智能体或成员"
                        onClick={triggerQuickAtPicker}
                        className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                      >
                        <AtSign size={14.5} strokeWidth={1.7} />
                      </button>
                    )}
                    {mentions.length > 0 ? (
                      mentions.map((m) => (
                        <span
                          key={m.key}
                          className="inline-flex items-center gap-1 rounded-md bg-brand/12 px-2 py-0.5 text-[11.5px] font-medium text-brand dark:bg-brand/18 dark:text-brand-bright"
                        >
                          <span>@{m.label}</span>
                          {m.hostName && (
                            <span className="text-[10.5px] font-normal opacity-75">
                              · {m.hostName}
                            </span>
                          )}
                          <button
                            type="button"
                            aria-label={`移除 @${m.label}`}
                            onClick={() => removeMentionChip(m)}
                            className="opacity-70 hover:opacity-100"
                          >
                            <X size={11} />
                          </button>
                        </span>
                      ))
                    ) : (
                      <span className="text-[11.5px] text-muted-foreground/70">
                        {pendingAttachments.length > 0
                          ? '已附带文件 · 输入 @智能体 即可直接传给智能体分析'
                          : groupAgents.length > 0
                            ? '输入 @ 召唤群智能体 · 粘贴/拖入文件 · Enter 发送'
                            : isLocalOnly
                              ? '本地群聊 · 拖入文件 · Enter 发送'
                              : '端到端加密 · 拖入文件 · Enter 发送'}
                      </span>
                    )}

                    <div className="ms-auto flex items-center gap-1.5">
                      <button
                        type="button"
                        disabled={!canSend}
                        onClick={() => sendMutation.mutate()}
                        aria-label={sendMutation.isPending ? '发送中' : '发送'}
                        className={`inline-flex size-7 items-center justify-center rounded-full transition-all ${
                          canSend
                            ? 'bg-brand text-on-brand shadow-xs hover:bg-brand/90'
                            : 'bg-muted text-muted-foreground opacity-45'
                        }`}
                      >
                        {sendMutation.isPending ? (
                          <Loader2 size={14} className="animate-spin" />
                        ) : (
                          <ArrowUp size={15} strokeWidth={2} />
                        )}
                      </button>
                    </div>
                  </div>
                </div>
                {sendErr && <p className="mt-1.5 px-1 text-xs text-destructive">{sendErr}</p>}
              </div>
            </div>
          </div>

          {/* Right Tabbed Inspector Drawer — overlay with scrim on < lg, inline 332px on lg+ */}
          {inspectorOpen && !embeddedInDock && (
            <div
              aria-hidden="true"
              onClick={() => setInspectorOpen(false)}
              className="absolute inset-0 z-30 bg-black/35 backdrop-blur-[1px] lg:hidden"
            />
          )}
          {inspectorOpen && (
            <aside
              className={
                embeddedInDock
                  ? 'absolute inset-0 z-30 flex w-full flex-col bg-background'
                  : 'absolute inset-y-0 end-0 z-40 flex w-[min(340px,92vw)] flex-col border-l border-border bg-background shadow-2xl lg:static lg:z-auto lg:w-[332px] lg:shrink-0 lg:bg-background/95 lg:shadow-none'
              }
            >
              <div className="flex h-11 shrink-0 items-center justify-between gap-2 border-b border-border px-3">
                <div className="flex flex-1 items-center gap-0.5 rounded-lg bg-muted/60 p-0.5">
                  <button
                    type="button"
                    onClick={() => setInspectorTab('files')}
                    className={`inline-flex h-6 flex-1 items-center justify-center gap-1 rounded-md px-2 text-[11.5px] transition-all ${
                      inspectorTab === 'files'
                        ? 'bg-background font-medium text-foreground shadow-xs'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    <span>文件</span>
                    <span className="text-[10px] tabular-nums opacity-70">{groupFiles.length}</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => setInspectorTab('agents')}
                    className={`inline-flex h-6 flex-1 items-center justify-center gap-1 rounded-md px-2 text-[11.5px] transition-all ${
                      inspectorTab === 'agents'
                        ? 'bg-background font-medium text-foreground shadow-xs'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    <span>智能体</span>
                    <span className="text-[10px] tabular-nums opacity-70">{groupAgents.length}</span>
                  </button>
                  {!isLocalOnly && (
                    <button
                      type="button"
                      onClick={() => setInspectorTab('members')}
                      className={`relative inline-flex h-6 flex-1 items-center justify-center gap-1 rounded-md px-2 text-[11.5px] transition-all ${
                        inspectorTab === 'members'
                          ? 'bg-background font-medium text-foreground shadow-xs'
                          : 'text-muted-foreground hover:text-foreground'
                      }`}
                    >
                      <span>成员</span>
                      <span className="text-[10px] tabular-nums opacity-70">{members.length}</span>
                      {pendingRequests.length > 0 && (
                        <span className="size-1.5 rounded-full bg-destructive" />
                      )}
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={() => setInspectorTab('settings')}
                    title="群设置"
                    className={`inline-flex size-6 shrink-0 items-center justify-center rounded-md transition-all ${
                      inspectorTab === 'settings'
                        ? 'bg-background text-foreground shadow-xs'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    <Settings2 size={12.5} strokeWidth={1.6} />
                  </button>
                </div>
                <button
                  type="button"
                  onClick={() => setInspectorOpen(false)}
                  className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground"
                >
                  <X size={14} />
                </button>
              </div>

              <div className="min-h-0 flex-1 space-y-4 overflow-y-auto p-3.5">
                {inspectorTab === 'files' && (
                  <div className="space-y-3">
                    <input
                      ref={spaceUploadInputRef}
                      type="file"
                      multiple
                      className="hidden"
                      onChange={(e) => {
                        const list = e.target.files ? Array.from(e.target.files) : []
                        if (list.length > 0) spaceUploadMutation.mutate(list)
                        e.target.value = ''
                      }}
                    />
                    {/* Storage Summary Strip */}
                    <div className="flex items-center justify-between gap-2 rounded-xl border border-border/80 bg-muted/30 px-3 py-2.5">
                      <div className="min-w-0">
                        <div className="flex items-center gap-1.5 text-[11.5px] font-medium text-foreground">
                          <Cloud
                            size={13}
                            className={storageBackend === 's3' ? 'text-emerald-500' : 'text-muted-foreground'}
                          />
                          <span>{storageBackend === 's3' ? 'S3 加密云盘' : 'Hub 本地加密'}</span>
                        </div>
                        <div className="mt-0.5 text-[10.5px] tabular-nums text-muted-foreground">
                          {groupFiles.length} 个文件 · {formatGroupFileBytes(totalGroupBytes)} · E2EE
                        </div>
                      </div>
                      <button
                        type="button"
                        disabled={spaceUploadMutation.isPending}
                        onClick={() => spaceUploadInputRef.current?.click()}
                        className="inline-flex h-7 shrink-0 items-center gap-1 rounded-lg bg-foreground px-2.5 text-[11px] font-medium text-background transition-opacity hover:opacity-90 disabled:opacity-40"
                      >
                        <Upload size={11.5} />
                        <span>{spaceUploadMutation.isPending ? '上传中…' : '上传'}</span>
                      </button>
                    </div>

                    {/* Search + Filter + View Mode */}
                    <div className="space-y-2">
                      <div className="flex items-center gap-1.5">
                        <div className="relative flex-1">
                          <Search
                            size={12.5}
                            className="pointer-events-none absolute start-2.5 top-1/2 -translate-y-1/2 text-muted-foreground"
                          />
                          <input
                            value={fileSearch}
                            onChange={(e) => setFileSearch(e.target.value)}
                            placeholder="搜索文件名或上传者…"
                            className="h-7 w-full rounded-lg border border-border bg-background pe-2.5 ps-7 text-xs text-foreground outline-none focus:border-ring"
                          />
                        </div>
                        <div className="flex shrink-0 items-center rounded-lg border border-border bg-muted/35 p-0.5">
                          <button
                            type="button"
                            title="列表视图"
                            onClick={() => setFileViewMode('list')}
                            className={`inline-flex size-6 items-center justify-center rounded-md transition-colors ${
                              fileViewMode === 'list'
                                ? 'bg-background text-foreground shadow-xs'
                                : 'text-muted-foreground hover:text-foreground'
                            }`}
                          >
                            <ListIcon size={12} />
                          </button>
                          <button
                            type="button"
                            title="网格视图"
                            onClick={() => setFileViewMode('grid')}
                            className={`inline-flex size-6 items-center justify-center rounded-md transition-colors ${
                              fileViewMode === 'grid'
                                ? 'bg-background text-foreground shadow-xs'
                                : 'text-muted-foreground hover:text-foreground'
                            }`}
                          >
                            <LayoutGrid size={12} />
                          </button>
                        </div>
                      </div>
                      <div className="flex items-center gap-1 text-[11px]">
                        {(
                          [
                            ['all', `全部 ${groupFileCounts.all}`],
                            ['doc', `表格·文档 ${groupFileCounts.doc}`],
                            ['image', `图片 ${groupFileCounts.image}`],
                          ] as const
                        ).map(([key, label]) => (
                          <button
                            key={key}
                            type="button"
                            onClick={() => setFileFilter(key)}
                            className={`rounded-md px-2 py-0.5 tabular-nums transition-colors ${
                              fileFilter === key
                                ? 'bg-muted font-medium text-foreground'
                                : 'text-muted-foreground hover:bg-muted/50 hover:text-foreground'
                            }`}
                          >
                            {label}
                          </button>
                        ))}
                      </div>
                    </div>

                    {spaceUploadErr && (
                      <p className="text-[11px] text-destructive">{spaceUploadErr}</p>
                    )}

                    {filesQuery.isLoading ? (
                      <p className="py-6 text-center text-xs text-muted-foreground">正在加载群空间…</p>
                    ) : filteredGroupFiles.length === 0 ? (
                      <div className="rounded-xl border border-dashed border-border p-5 text-center text-xs text-muted-foreground">
                        <FolderOpen size={20} className="mx-auto mb-2 opacity-60" />
                        <p className="font-medium text-foreground/80">
                          {groupFiles.length === 0 ? '群空间暂无文件' : '没有匹配的文件'}
                        </p>
                        <p className="mt-1 text-[11px] leading-relaxed">
                          群聊附件与智能体导出的报表都会加密保留在此，支持点击预览、下载或一键引用给智能体
                        </p>
                      </div>
                    ) : fileViewMode === 'grid' ? (
                      <div className="grid grid-cols-2 gap-2">
                        {filteredGroupFiles.map((f) => {
                          const visual = getGroupFileVisualMeta(f.file_name, f.mime_type)
                          const imgOk = (f.is_image || isImageMime(f.mime_type)) && !f.locked
                          return (
                            <div
                              key={f.id}
                              role="button"
                              tabIndex={0}
                              onClick={() => setPreviewFile(f)}
                              onKeyDown={(e) => {
                                if (e.key === 'Enter' || e.key === ' ') {
                                  e.preventDefault()
                                  setPreviewFile(f)
                                }
                              }}
                              className="group/fg flex cursor-pointer flex-col overflow-hidden rounded-xl border border-border/80 bg-card/60 transition-all hover:border-foreground/25 hover:bg-card"
                            >
                              <div className="relative flex h-24 items-center justify-center overflow-hidden bg-muted/35">
                                {imgOk ? (
                                  <img
                                    src={groupFileContentUrl(groupId, f.id, false)}
                                    alt={f.file_name}
                                    loading="lazy"
                                    className="size-full object-cover transition-transform duration-200 group-hover/fg:scale-[1.03]"
                                  />
                                ) : (
                                  <div
                                    className={`inline-flex size-11 items-center justify-center rounded-xl ${visual.tileClass}`}
                                  >
                                    <GroupFileTypeIcon kind={visual.kind} size={22} />
                                  </div>
                                )}
                                <span
                                  className={`absolute end-1.5 top-1.5 rounded px-1.5 py-0.5 text-[9.5px] font-semibold backdrop-blur-xs ${visual.badgeClass}`}
                                >
                                  {visual.badge}
                                </span>
                              </div>
                              <div className="p-2">
                                <div
                                  className="truncate text-[11.5px] font-medium text-foreground"
                                  title={f.file_name}
                                >
                                  {f.file_name}
                                </div>
                                <div className="mt-1 flex items-center justify-between text-[10px] text-muted-foreground">
                                  <span className="tabular-nums">{formatGroupFileBytes(f.size_bytes)}</span>
                                  <button
                                    type="button"
                                    title="引用给智能体"
                                    onClick={(e) => {
                                      e.stopPropagation()
                                      attachSpaceFileToComposer(f)
                                    }}
                                    className="rounded px-1.5 py-0.5 text-foreground hover:bg-muted"
                                  >
                                    引用
                                  </button>
                                </div>
                              </div>
                            </div>
                          )
                        })}
                      </div>
                    ) : (
                      <div className="space-y-1.5">
                        {filteredGroupFiles.map((f) => {
                          const canDelete = canManage || f.uploader_node_id === effectiveSelfNodeId
                          const imgOk = (f.is_image || isImageMime(f.mime_type)) && !f.locked
                          const visual = getGroupFileVisualMeta(f.file_name, f.mime_type)
                          return (
                            <div
                              key={f.id}
                              role="button"
                              tabIndex={0}
                              onClick={() => setPreviewFile(f)}
                              onKeyDown={(e) => {
                                if (e.key === 'Enter' || e.key === ' ') {
                                  e.preventDefault()
                                  setPreviewFile(f)
                                }
                              }}
                              className="group/f cursor-pointer rounded-xl border border-border/80 bg-card/55 p-2.5 text-xs transition-all hover:border-foreground/25 hover:bg-card"
                            >
                              <div className="flex items-start gap-2.5">
                                {imgOk ? (
                                  <div className="size-10 shrink-0 overflow-hidden rounded-lg border border-border/60 bg-muted">
                                    <img
                                      src={groupFileContentUrl(groupId, f.id, false)}
                                      alt={f.file_name}
                                      loading="lazy"
                                      className="size-full object-cover"
                                    />
                                  </div>
                                ) : (
                                  <div
                                    className={`inline-flex size-10 shrink-0 items-center justify-center rounded-lg ${visual.tileClass}`}
                                  >
                                    <GroupFileTypeIcon kind={visual.kind} size={18} />
                                  </div>
                                )}
                                <div className="min-w-0 flex-1">
                                  <div
                                    className="truncate text-[12.5px] font-medium text-foreground"
                                    title={f.file_name}
                                  >
                                    {f.file_name}
                                  </div>
                                  <div className="mt-1 flex flex-wrap items-center gap-x-1.5 text-[10.5px] text-muted-foreground">
                                    <span
                                      className={`rounded px-1 py-px text-[9.5px] font-semibold ${visual.badgeClass}`}
                                    >
                                      {visual.badge}
                                    </span>
                                    <span className="tabular-nums">
                                      {formatGroupFileBytes(f.size_bytes)}
                                    </span>
                                    <span>·</span>
                                    <span className="truncate">
                                      {f.uploader_name || shortNode(f.uploader_node_id)}
                                    </span>
                                    {f.encrypted && <Lock size={9.5} className="text-emerald-500" />}
                                  </div>
                                </div>
                              </div>
                              <div
                                className="mt-2 flex items-center justify-between gap-1 border-t border-border/50 pt-1.5"
                                onClick={(e) => e.stopPropagation()}
                              >
                                <div className="flex items-center gap-1">
                                  <button
                                    type="button"
                                    title="在线预览文件内容"
                                    onClick={() => setPreviewFile(f)}
                                    className="inline-flex h-6 items-center gap-1 rounded-md border border-border-accent bg-background px-2 text-[10.5px] font-medium text-foreground hover:bg-muted"
                                  >
                                    <Eye size={10.5} />
                                    <span>预览</span>
                                  </button>
                                  <button
                                    type="button"
                                    title="引用到输入框（可直接 @智能体 分析）"
                                    onClick={() => attachSpaceFileToComposer(f)}
                                    className="inline-flex h-6 items-center gap-1 rounded-md border border-border/80 bg-background px-2 text-[10.5px] text-muted-foreground hover:bg-muted hover:text-foreground"
                                  >
                                    <Paperclip size={10.5} />
                                    <span>引用</span>
                                  </button>
                                </div>
                                <div className="flex items-center gap-0.5">
                                  <a
                                    href={groupFileContentUrl(groupId, f.id, true)}
                                    download={f.file_name}
                                    title="下载"
                                    className="inline-flex size-6 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground"
                                  >
                                    <Download size={12} />
                                  </a>
                                  {canDelete && (
                                    <button
                                      type="button"
                                      title="从群空间删除"
                                      disabled={deleteFileMutation.isPending}
                                      onClick={() =>
                                        setConfirmAction({
                                          kind: 'delete_file',
                                          fileId: f.id,
                                          label: f.file_name,
                                        })
                                      }
                                      className="inline-flex size-6 items-center justify-center rounded-md text-muted-foreground hover:bg-destructive/10 hover:text-destructive disabled:opacity-40"
                                    >
                                      <Trash2 size={12} />
                                    </button>
                                  )}
                                </div>
                              </div>
                            </div>
                          )
                        })}
                      </div>
                    )}
                  </div>
                )}

                {inspectorTab === 'agents' && (
                  <>
                    <div className="space-y-2">
                      <div className="flex items-center justify-between text-[11px] font-medium text-muted-foreground">
                        <span>群内智能体 ({groupAgents.length})</span>
                        <span>输入 @ 触发</span>
                      </div>
                      {group?.is_account_mesh_all && (
                        <p className="rounded-lg border border-border/70 bg-muted/25 px-2.5 py-2 text-[11px] leading-relaxed text-muted-foreground">
                          同账号组网内所有在线设备的共享智能体会自动同步入群，新建或下线智能体也会自动更新。
                        </p>
                      )}
                      {groupAgents.length === 0 ? (
                        <div className="rounded-lg border border-dashed border-border p-4 text-center text-xs text-muted-foreground">
                          <p>暂未添加智能体</p>
                          <p className="mt-1 text-[11px]">从下方添加当前主机的智能体</p>
                        </div>
                      ) : (
                        <div className="space-y-1.5">
                          {groupAgents.map((ga) => {
                            const isLocalOwned = ga.node_id === effectiveSelfNodeId
                            const canRemove = canManage || isLocalOwned
                            const displayName = groupAgentDisplayName(ga)
                            const hasCustomNick =
                              Boolean(ga.nickname?.trim()) &&
                              ga.nickname?.trim() !== ga.agent_name?.trim()
                            const agentSetting = isLocalOwned
                              ? settingsByAgentId.get(ga.agent_id)
                              : undefined
                            const modeBadge = triggerModeShortLabel(agentSetting)
                            const target: MentionTarget = {
                              key: `agent:${ga.node_id}:${ga.agent_id}`,
                              label: displayName,
                              hostName: ga.device_name || shortNode(ga.node_id),
                              role: ga.role,
                              nodeId: ga.node_id,
                              agentId: ga.agent_id,
                              isAgent: true,
                              online: ga.online,
                            }
                            return (
                              <div
                                key={target.key}
                                className="flex items-center justify-between gap-2 rounded-lg border border-border/80 bg-card/50 px-2.5 py-2 text-xs"
                              >
                                <div className="flex min-w-0 items-center gap-2.5">
                                  <div className="relative shrink-0">
                                    <Face name={target.label} seed={ga.agent_id} className="size-7 text-[11px]" />
                                    <span
                                      className={`absolute -bottom-0.5 -end-0.5 size-2 rounded-full ring-2 ring-background ${
                                        ga.online ? 'bg-emerald-500' : 'bg-muted-foreground/40'
                                      }`}
                                    />
                                  </div>
                                  <div className="min-w-0">
                                    <div className="flex items-center gap-1.5">
                                      <span className="truncate font-medium text-foreground">
                                        {target.label}
                                      </span>
                                      {isLocalOwned && (
                                        <span
                                          className={`shrink-0 rounded px-1 py-0.5 text-[9.5px] font-medium ${
                                            modeBadge.tone === 'active'
                                              ? 'bg-emerald-500/15 text-emerald-600 dark:text-emerald-400'
                                              : modeBadge.tone === 'muted'
                                                ? 'bg-muted text-muted-foreground'
                                                : 'bg-muted/80 text-muted-foreground'
                                          }`}
                                        >
                                          {modeBadge.label}
                                        </span>
                                      )}
                                    </div>
                                    <div className="truncate text-[10.5px] text-muted-foreground">
                                      {hasCustomNick ? `原名 ${ga.agent_name} · ` : ''}
                                      {target.hostName} · {ga.agent_id}
                                    </div>
                                  </div>
                                </div>
                                <div className="flex shrink-0 items-center gap-0.5">
                                  <button
                                    type="button"
                                    title={`@ ${target.label}`}
                                    onClick={() => insertMentionTarget(target, 'append')}
                                    className="inline-flex size-6 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground"
                                  >
                                    <AtSign size={12.5} />
                                  </button>
                                  {isLocalOwned && (
                                    <button
                                      type="button"
                                      title="昵称与订阅配置"
                                      onClick={() => setConfigAgent(ga)}
                                      className="inline-flex size-6 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground"
                                    >
                                      <Settings2 size={12.5} />
                                    </button>
                                  )}
                                  {canRemove && (
                                    <button
                                      type="button"
                                      title="移出群聊"
                                      disabled={removeAgentMutation.isPending}
                                      onClick={() =>
                                        setConfirmAction({
                                          kind: 'remove_agent',
                                          agent: ga,
                                          label: target.label,
                                        })
                                      }
                                      className="inline-flex size-6 items-center justify-center rounded-md text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
                                    >
                                      <X size={12} />
                                    </button>
                                  )}
                                </div>
                              </div>
                            )
                          })}
                        </div>
                      )}
                    </div>

                    <Separator />

                    <div className="space-y-2">
                      <div className="text-[11px] font-medium text-muted-foreground">
                        添加本主机（{effectiveSelfName || '当前主机'}）智能体
                      </div>
                      {addableLocalAgents.length === 0 ? (
                        <p className="text-[11px] text-muted-foreground">
                          本主机所有智能体均已加入本群。
                        </p>
                      ) : (
                        <div className="space-y-1.5">
                          {addableLocalAgents.map((a) => (
                            <div
                              key={a.id}
                              className="flex items-center justify-between gap-2 rounded-lg px-2 py-1.5 text-xs hover:bg-muted/50"
                            >
                              <div className="flex min-w-0 items-center gap-2">
                                <Face name={a.name || a.id} seed={a.id} className="size-6 shrink-0 text-[10px]" />
                                <div className="min-w-0">
                                  <div className="truncate font-medium text-foreground">
                                    {a.name || a.id}
                                  </div>
                                  <div className="truncate text-[10.5px] text-muted-foreground">
                                    {a.id}
                                  </div>
                                </div>
                              </div>
                              <button
                                type="button"
                                disabled={addAgentMutation.isPending}
                                onClick={() =>
                                  addAgentMutation.mutate({
                                    id: a.id,
                                    name: a.name || a.id,
                                  })
                                }
                                className="inline-flex h-6 shrink-0 items-center gap-1 rounded-md border border-border-accent px-2 text-[11px] text-foreground hover:bg-muted disabled:opacity-40"
                              >
                                <Plus size={11} />
                                添加
                              </button>
                            </div>
                          ))}
                        </div>
                      )}
                    </div>
                  </>
                )}

                {inspectorTab === 'members' && (
                  <>
                    {pendingRequests.length > 0 && (
                      <div className="space-y-2">
                        <div className="flex items-center gap-1.5 text-[11px] font-medium text-foreground">
                          <UserCheck size={13} />
                          <span>待审批入群 ({pendingRequests.length})</span>
                        </div>
                        <div className="space-y-2">
                          {pendingRequests.map((req) => (
                            <div
                              key={req.id}
                              className="space-y-2 rounded-lg border border-border bg-card/60 p-2.5 text-xs"
                            >
                              <div>
                                <div className="font-medium text-foreground">
                                  {req.device_name || shortNode(req.node_id)}
                                </div>
                                <div className="font-mono text-[10px] text-muted-foreground">
                                  {shortNode(req.node_id)}
                                </div>
                              </div>
                              {req.message && (
                                <div className="text-[11px] text-muted-foreground">
                                  “{req.message}”
                                </div>
                              )}
                              <div className="flex gap-1.5">
                                <button
                                  type="button"
                                  disabled={reviewMutation.isPending}
                                  onClick={() =>
                                    reviewMutation.mutate({ reqId: req.id, approve: true })
                                  }
                                  className="flex-1 rounded-md bg-foreground px-2 py-1 text-[11px] font-medium text-background hover:opacity-90"
                                >
                                  批准
                                </button>
                                <button
                                  type="button"
                                  disabled={reviewMutation.isPending}
                                  onClick={() =>
                                    reviewMutation.mutate({ reqId: req.id, approve: false })
                                  }
                                  className="rounded-md border border-border px-2.5 py-1 text-[11px] text-muted-foreground hover:bg-muted hover:text-foreground"
                                >
                                  拒绝
                                </button>
                              </div>
                            </div>
                          ))}
                        </div>
                        <Separator />
                      </div>
                    )}

                    <div className="space-y-1.5">
                      <div className="flex items-center justify-between text-[11px] font-medium text-muted-foreground">
                        <span>群成员 ({sortedMembers.length})</span>
                        <span>{onlineCount} 在线</span>
                      </div>
                      <div className="space-y-0.5">
                        {sortedMembers.map((m) => {
                          const isSelf = m.node_id === effectiveSelfNodeId
                          const label = m.device_name || shortNode(m.node_id)
                          return (
                            <div
                              key={m.node_id}
                              className="flex items-center justify-between gap-2 rounded-lg px-2 py-1.5 text-xs hover:bg-muted/50"
                            >
                              <div className="flex min-w-0 items-center gap-2.5">
                                <div className="relative shrink-0">
                                  <Face name={label} seed={m.node_id} className="size-7 text-[11px]" />
                                  <span
                                    className={`absolute -bottom-0.5 -end-0.5 size-2 rounded-full ring-2 ring-background ${
                                      m.online ? 'bg-emerald-500' : 'bg-muted-foreground/40'
                                    }`}
                                  />
                                </div>
                                <div className="min-w-0">
                                  <div className="flex items-center gap-1.5">
                                    <span className="truncate font-medium text-foreground">
                                      {label}
                                    </span>
                                    {m.role === 'owner' && (
                                      <span className="rounded bg-muted px-1 text-[10px] text-muted-foreground">
                                        群主
                                      </span>
                                    )}
                                    {isSelf && (
                                      <span className="rounded bg-muted px-1 text-[10px] text-muted-foreground">
                                        本机
                                      </span>
                                    )}
                                  </div>
                                  <div className="truncate font-mono text-[10px] text-muted-foreground">
                                    {roleLabel(m.role)} · {shortNode(m.node_id)}
                                  </div>
                                </div>
                              </div>

                              <div className="flex shrink-0 items-center gap-0.5">
                                {!isSelf && (
                                  <button
                                    type="button"
                                    title={`@ ${label}`}
                                    onClick={() =>
                                      insertMentionTarget(
                                        {
                                          key: `node:${m.node_id}`,
                                          label,
                                          hostName: '',
                                          nodeId: m.node_id,
                                          isAgent: false,
                                          online: m.online,
                                        },
                                        'append',
                                      )
                                    }
                                    className="inline-flex size-6 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground"
                                  >
                                    <AtSign size={12} />
                                  </button>
                                )}
                                {canManage && !isSelf && m.role !== 'owner' && (
                                  <button
                                    type="button"
                                    title="移除成员"
                                    disabled={kickMutation.isPending}
                                    onClick={() =>
                                      setConfirmAction({
                                        kind: 'kick_member',
                                        nodeId: m.node_id,
                                        label,
                                      })
                                    }
                                    className="inline-flex size-6 items-center justify-center rounded-md text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
                                  >
                                    <UserMinus size={12} />
                                  </button>
                                )}
                              </div>
                            </div>
                          )
                        })}
                      </div>
                    </div>
                  </>
                )}

                {actionErr && (
                  <div className="flex items-center justify-between gap-2 rounded-lg border border-destructive/30 bg-destructive/8 px-2.5 py-1.5 text-[11.5px] text-destructive">
                    <span className="min-w-0 flex-1">{actionErr}</span>
                    <button
                      type="button"
                      aria-label="关闭错误提示"
                      onClick={() => setActionErr('')}
                      className="shrink-0 opacity-75 hover:opacity-100"
                    >
                      <X size={12} />
                    </button>
                  </div>
                )}

                {inspectorTab === 'settings' && (
                  <GroupSettingsPanel
                    groupId={groupId}
                    group={group ?? null}
                    avatarMembers={groupAvatarMembers}
                    hasKey={hasKey}
                    selfName={effectiveSelfName}
                    selfNodeId={effectiveSelfNodeId}
                    onOpenInvite={() => setInviteOpen(true)}
                    onOpenImportKey={() => setKeyImportOpen(true)}
                    onGroupRemoved={onGroupRemoved}
                  />
                )}
              </div>
            </aside>
          )}
        </div>

        {/* Invite Modal */}
        <Dialog open={inviteOpen} onOpenChange={setInviteOpen}>
          <DialogContent className="sm:max-w-md">
            <DialogHeader>
              <DialogTitle className="flex items-center gap-2">
                <QrCode size={16} />
                邀请加入「{groupTitle}」
              </DialogTitle>
              <DialogDescription>
                对方手机扫码或在「消息 → 加入群聊」中粘贴下方邀请链接（已内置端到端加密密钥，不经 Hub 明文传输）。
              </DialogDescription>
            </DialogHeader>
            {inviteQuery.isLoading ? (
              <p className="py-6 text-center text-xs text-muted-foreground">正在生成邀请链接…</p>
            ) : inviteQuery.data ? (
              <div className="space-y-3 py-1">
                {inviteQuery.data.qrSvg && (
                  <div className="mx-auto flex size-52 items-center justify-center overflow-hidden rounded-2xl border border-border bg-white p-3">
                    <img
                      src={`data:image/svg+xml;charset=utf-8,${encodeURIComponent(inviteQuery.data.qrSvg)}`}
                      alt={`邀请加入 ${groupTitle} 二维码`}
                      className="size-full object-contain"
                    />
                  </div>
                )}
                <div className="rounded-lg border border-border bg-muted/40 p-2.5 font-mono text-[11px] break-all text-foreground">
                  {inviteQuery.data.inviteUri}
                </div>
                <div className="flex items-center justify-between text-[11px] text-muted-foreground">
                  <span>
                    {inviteQuery.data.hasKey
                      ? '已包含 AES-256-GCM 群密钥'
                      : '当前主机无群密钥，仅包含群 ID'}
                  </span>
                  <button
                    type="button"
                    onClick={() => {
                      void copyTextToClipboard(inviteQuery.data!.inviteUri)
                      setCopiedInvite(true)
                      window.setTimeout(() => setCopiedInvite(false), 1800)
                    }}
                    className="inline-flex items-center gap-1 rounded-md bg-foreground px-3 py-1.5 text-xs font-medium text-background hover:opacity-90"
                  >
                    {copiedInvite ? <Check size={12} /> : <Copy size={12} />}
                    {copiedInvite ? '已复制' : '复制邀请链接'}
                  </button>
                </div>
              </div>
            ) : (
              <p className="py-4 text-xs text-destructive">生成邀请链接失败</p>
            )}
          </DialogContent>
        </Dialog>

        {/* Import E2EE Key Modal */}
        <Dialog open={keyImportOpen} onOpenChange={setKeyImportOpen}>
          <DialogContent className="sm:max-w-md">
            <DialogHeader>
              <DialogTitle className="flex items-center gap-2">
                <KeyRound size={16} />
                导入端到端群密钥
              </DialogTitle>
              <DialogDescription>
                粘贴完整的群邀请链接（`astmora://group-invite?...`）或 32 字节 Base64URL 群密钥，立即解密历史消息。
              </DialogDescription>
            </DialogHeader>
            <div className="space-y-2 py-1">
              <textarea
                rows={3}
                value={keyInput}
                onChange={(e) => setKeyInput(e.target.value)}
                placeholder="astmora://group-invite?... 或 Base64URL 群密钥"
                className="w-full resize-none rounded-md border border-border bg-background px-3 py-2 font-mono text-xs text-foreground outline-none focus:border-ring"
              />
              {keyErr && <p className="text-xs text-destructive">{keyErr}</p>}
            </div>
            <DialogFooter>
              <button
                type="button"
                onClick={() => setKeyImportOpen(false)}
                className="rounded-md border border-border px-3 py-1.5 text-xs text-muted-foreground hover:bg-muted"
              >
                取消
              </button>
              <button
                type="button"
                disabled={!keyInput.trim() || importKeyMutation.isPending}
                onClick={() => importKeyMutation.mutate()}
                className="rounded-md bg-foreground px-3.5 py-1.5 text-xs font-medium text-background hover:opacity-90 disabled:opacity-40"
              >
                {importKeyMutation.isPending ? '导入中…' : '导入并解密'}
              </button>
            </DialogFooter>
          </DialogContent>
        </Dialog>

        {/* Universal Studio File Preview Modal (Excel / CSV / Word / PPT / PDF / Markdown / Code / Image / Archive) */}
        <GroupFilePreviewDialog
          groupId={groupId}
          file={previewFile}
          onClose={() => setPreviewFile(null)}
          onReuseFile={attachSpaceFileToComposer}
        />

        {/* Per-agent Nickname & Subscription Config Modal */}
        <GroupAgentConfigDialog
          open={Boolean(configAgent)}
          onOpenChange={(nextOpen) => {
            if (!nextOpen) setConfigAgent(null)
          }}
          groupId={groupId}
          agent={configAgent}
          members={members}
          agents={groupAgents}
        />

        {/* Destructive Action Confirmation Modal */}
        <Dialog
          open={Boolean(confirmAction)}
          onOpenChange={(nextOpen) => {
            if (!nextOpen) setConfirmAction(null)
          }}
        >
          <DialogContent className="sm:max-w-sm">
            <DialogHeader>
              <DialogTitle>
                {confirmAction?.kind === 'delete_file'
                  ? '删除群空间文件'
                  : confirmAction?.kind === 'remove_agent'
                    ? '移出群内智能体'
                    : '移除群成员'}
              </DialogTitle>
              <DialogDescription>
                {confirmAction?.kind === 'delete_file'
                  ? `确定从群空间永久删除「${confirmAction.label}」吗？删除后群内消息中的该文件将无法预览或下载。`
                  : confirmAction?.kind === 'remove_agent'
                    ? `确定将智能体「${confirmAction.label}」移出当前群聊吗？之后需要重新添加才能在群内 @ 协作。`
                    : confirmAction
                      ? `确定将成员「${confirmAction.label}」移出当前群聊吗？`
                      : ''}
              </DialogDescription>
            </DialogHeader>
            <DialogFooter>
              <button
                type="button"
                onClick={() => setConfirmAction(null)}
                className="rounded-md border border-border px-3 py-1.5 text-xs text-muted-foreground hover:bg-muted"
              >
                取消
              </button>
              <button
                type="button"
                onClick={() => {
                  const action = confirmAction
                  setConfirmAction(null)
                  if (!action) return
                  if (action.kind === 'delete_file') {
                    deleteFileMutation.mutate(action.fileId)
                  } else if (action.kind === 'remove_agent') {
                    removeAgentMutation.mutate(action.agent)
                  } else if (action.kind === 'kick_member') {
                    kickMutation.mutate(action.nodeId)
                  }
                }}
                className="rounded-md bg-destructive px-3.5 py-1.5 text-xs font-medium text-white hover:bg-destructive/90"
              >
                确认
              </button>
            </DialogFooter>
          </DialogContent>
        </Dialog>
      </section>
  )
}
