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
  PanelLeft,
  Paperclip,
  Phone,
  Plus,
  QrCode,
  RefreshCw,
  RotateCcw,
  Search,
  Settings2,
  ShieldCheck,
  Sparkles,
  Square,
  Trash2,
  Upload,
  UserCheck,
  UserMinus,
  UserPlus,
  Users,
  Wrench,
  X,
} from 'lucide-react'
import { ThemeProvider as BlocksThemeProvider, theme as blocksTheme } from 'reablocks'
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ClipboardEvent as ReactClipboardEvent,
  type DragEvent as ReactDragEvent,
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactNode,
} from 'react'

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
  isGovernanceAgentId,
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
import {
  getGlobalTriadOverview,
  phaseLabelZh,
  roleLabelZh,
  rollbackTriadProposal,
} from '@/components/triad-panel'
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
  if (ev.kind === 'triad.run_start') return ev.body || '启动三方进化状态机'
  if (ev.kind === 'triad.noop') return ev.body || '本轮审校无高杠杆变更'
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
}

type ReplyTarget = {
  seq: number
  senderLabel: string
  excerpt: string
  isAgent: boolean
  nodeId: string
  agentId?: string
}

type InspectorTab = 'state_machine' | 'files' | 'agents' | 'members' | 'settings'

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
  const isStateMachine = groupKind === 'state_machine'
  const isLocalChat = groupKind === 'local_chat'
  const isLocalOnly = isStateMachine || isLocalChat

  const queryClient = useQueryClient()
  const [draft, setDraft] = useState('')
  const [mentions, setMentions] = useState<MentionTarget[]>([])
  const [replyTo, setReplyTo] = useState<ReplyTarget | null>(null)
  const [typingAgents, setTypingAgents] = useState<Record<string, TypingAgentEntry>>({})
  const [inlineMention, setInlineMention] = useState<InlineMentionState | null>(null)
  const [mentionActiveIdx, setMentionActiveIdx] = useState(0)
  const [inviteOpen, setInviteOpen] = useState(false)
  const [inspectorOpen, setInspectorOpen] = useState(false)
  const [inspectorTab, setInspectorTab] = useState<InspectorTab>(() =>
    isStateMachine ? 'state_machine' : 'agents',
  )
  const [smTargetAgentId, setSmTargetAgentId] = useState(group?.target_agent_id || '')
  const [smComposerOpen, setSmComposerOpen] = useState(false)
  const [smRollbackKey, setSmRollbackKey] = useState<string | null>(null)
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
  const [jumpingSeq, setJumpingSeq] = useState<number | null>(null)
  const [jumpErr, setJumpErr] = useState('')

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

  const eventsQuery = useQuery({
    queryKey: ['group-events', groupId],
    queryFn: () => getGroupEvents(groupId, 0, 80),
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
    enabled: Boolean(groupId) && !isStateMachine,
    staleTime: 15_000,
  })

  const localAgentsQuery = useQuery({
    queryKey: ['agents'],
    queryFn: listAgents,
    enabled: inspectorOpen || isStateMachine,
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

  const triadGlobalQuery = useQuery({
    queryKey: ['triad-global', group?.target_agent_id || 'all'],
    queryFn: () => getGlobalTriadOverview(group?.target_agent_id || undefined),
    enabled: isStateMachine,
    staleTime: 4_000,
    refetchInterval: (q) =>
      q.state.data?.agents?.some((a) => a.baton?.active) ? 3_500 : 8_000,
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
  const smAgents = useMemo(
    () =>
      (triadGlobalQuery.data?.agents ?? []).filter(
        (a) => !isGovernanceAgentId(a.agent_id),
      ),
    [triadGlobalQuery.data?.agents],
  )
  const selectableLocalAgents = useMemo(
    () => localAgents.filter((a) => !isGovernanceAgentId(a.id)),
    [localAgents],
  )
  const effectiveSmTargetId =
    group?.target_agent_id ||
    (smAgents.some((a) => a.agent_id === smTargetAgentId) ? smTargetAgentId : '') ||
    smAgents[0]?.agent_id ||
    selectableLocalAgents[0]?.id ||
    'intelligence-hub'
  const activeSmAgent = useMemo(
    () =>
      smAgents.find((a) => a.agent_id === effectiveSmTargetId && a.baton?.active) ??
      smAgents.find((a) => a.baton?.active) ??
      null,
    [smAgents, effectiveSmTargetId],
  )
  const activeSmBaton = activeSmAgent?.baton ?? null
  const smCircuitOpenCount = useMemo(
    () => smAgents.filter((a) => a.guard_status?.circuit_open).length,
    [smAgents],
  )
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
    setJumpingSeq(null)
    setJumpErr('')
    setHighlightedSeq(null)
    pendingJumpSeqRef.current = null
    if (highlightTimerRef.current !== null) {
      window.clearTimeout(highlightTimerRef.current)
      highlightTimerRef.current = null
    }
    syncInFlightRef.current = false
    syncPendingRef.current = false
    setSmTargetAgentId(group?.target_agent_id || '')
    setSmComposerOpen(false)
    setInspectorTab((curr) => {
      if (isStateMachine && (curr === 'agents' || curr === 'members' || curr === 'files')) {
        return 'state_machine'
      }
      if (!isStateMachine && curr === 'state_machine') return 'agents'
      if (isLocalOnly && curr === 'members') return 'agents'
      return curr
    })
  }, [groupId, isStateMachine, isLocalOnly, group?.target_agent_id])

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
    enabled: Boolean(groupId),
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
    } finally {
      if (latestGroupIdRef.current === targetGroupId) {
        setLoadingOlder(false)
      }
    }
  }, [groupId, loadingOlder, queryClient])

  useEffect(() => {
    if (!groupId || latestSeq <= 0) return
    const currentRead = eventsQuery.data?.readSeq ?? 0
    if (latestSeq > currentRead && latestSeq > lastMarkedSeqRef.current) {
      lastMarkedSeqRef.current = latestSeq
      void markGroupRead(groupId, latestSeq).then(() => {
        void queryClient.invalidateQueries({ queryKey: ['groups'] })
      })
    }
  }, [groupId, latestSeq, eventsQuery.data?.readSeq, queryClient])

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
    const incoming = Array.from(fileList).filter((f) => f && f.size > 0)
    if (incoming.length === 0) return
    setPendingAttachments((curr) => {
      const next = [...curr]
      for (const file of incoming) {
        if (next.length >= 6) break
        const key = `local:${file.name}:${file.size}:${file.lastModified}:${Math.random().toString(36).slice(2, 6)}`
        const previewUrl = isImageMime(file.type) ? URL.createObjectURL(file) : undefined
        next.push({ kind: 'local', key, file, previewUrl })
      }
      return next
    })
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
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: ['group-files', groupId] })
      void queryClient.invalidateQueries({ queryKey: ['group-events', groupId] })
    },
  })

  const sendMutation = useMutation({
    mutationFn: async () => {
      const text = draft.trim()
      if (!text && pendingAttachments.length === 0 && !draftRefAttachment) return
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
      const smExplicitTargetId =
        group?.target_agent_id || (replyTo?.agentId ? replyTo.agentId : '')
      const extraPayload: Record<string, unknown> = {
        ...(draftRefAttachment?.extraPayload ?? {}),
        ...(replyTo ? { reply_to_seq: replyTo.seq } : {}),
        ...(uniqueFileIds.length > 0 ? { file_ids: uniqueFileIds } : {}),
        ...(isStateMachine && smExplicitTargetId ? { target_agent_id: smExplicitTargetId } : {}),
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
    },
    onSuccess: () => {
      setDraft('')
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
      if (isStateMachine) {
        setSmComposerOpen(false)
        void queryClient.invalidateQueries({ queryKey: ['triad-global'] })
      }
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
      void queryClient.invalidateQueries({ queryKey: ['group-agents', groupId] })
    },
  })

  const removeAgentMutation = useMutation({
    mutationFn: (ga: GroupAgentView) => removeGroupAgent(groupId, ga.node_id, ga.agent_id),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: ['group-agents', groupId] })
    },
  })

  const reviewMutation = useMutation({
    mutationFn: ({ reqId, approve }: { reqId: string; approve: boolean }) =>
      reviewGroupJoinRequest(groupId, reqId, approve, 'member'),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: ['group-join-requests', groupId] })
      void queryClient.invalidateQueries({ queryKey: ['group-members', groupId] })
      void queryClient.invalidateQueries({ queryKey: ['group-events', groupId] })
      void queryClient.invalidateQueries({ queryKey: ['groups'] })
    },
  })

  const kickMutation = useMutation({
    mutationFn: (nodeId: string) => removeGroupMember(groupId, nodeId),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: ['group-members', groupId] })
      void queryClient.invalidateQueries({ queryKey: ['group-agents', groupId] })
      void queryClient.invalidateQueries({ queryKey: ['groups'] })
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
    if (isStateMachine) {
      if (group?.target_agent_id) return []
      const list =
        smAgents.length > 0
          ? smAgents.map((a) => ({ id: a.agent_id, name: a.agent_name || a.agent_id }))
          : selectableLocalAgents.map((a) => ({ id: a.id, name: a.name || a.id }))
      const nodeId = effectiveSelfNodeId || 'local-host'
      return list.map((a) => ({
        key: `agent:${nodeId}:${a.id}`,
        label: a.name,
        hostName: '',
        role: a.id,
        nodeId,
        agentId: a.id,
        isAgent: true,
        online: true,
      }))
    }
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
    return [...agentTargets, ...peerTargets]
  }, [
    isStateMachine,
    group?.target_agent_id,
    smAgents,
    selectableLocalAgents,
    groupAgents,
    sortedMembers,
    effectiveSelfNodeId,
  ])

  const mentionMenuOpen = inlineMention !== null && (!isStateMachine || mentionCandidates.length > 0)
  const filteredMentions = useMemo(() => {
    const q = (inlineMention?.query ?? '').trim().toLowerCase()
    if (!q) return mentionCandidates
    return mentionCandidates.filter(
      (c) =>
        c.label.toLowerCase().includes(q) ||
        c.hostName.toLowerCase().includes(q) ||
        (c.agentId && c.agentId.toLowerCase().includes(q)),
    )
  }, [mentionCandidates, inlineMention])

  useEffect(() => {
    setMentionActiveIdx(0)
  }, [inlineMention?.query, mentionMenuOpen])

  const insertMentionTarget = useCallback(
    (target: MentionTarget, mode: 'replace-inline' | 'append' = 'append') => {
      setMentions((curr) =>
        curr.some((m) => m.key === target.key) ? curr : [...curr, target],
      )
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
          if (curr.includes(`@${target.label}`)) return curr
          const sep = curr.length > 0 && !/\s$/.test(curr) ? ' ' : ''
          return `${curr}${sep}${token}`
        })
        requestAnimationFrame(() => textareaRef.current?.focus())
      }
      setInlineMention(null)
    },
    [draft, inlineMention],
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
    // Keep structured mentions clean if user deletes @Label from text (except active replyTo agent)
    setMentions((curr) =>
      curr.filter(
        (m) =>
          value.includes(`@${m.label}`) ||
          (replyTo?.isAgent && replyTo.nodeId === m.nodeId && replyTo.agentId === m.agentId),
      ),
    )
  }

  const handleComposerKeyDown = (e: ReactKeyboardEvent<HTMLTextAreaElement>) => {
    if (mentionMenuOpen && filteredMentions.length > 0 && !e.nativeEvent.isComposing) {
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
    if (e.key === 'Escape' && isStateMachine && !draft.trim()) {
      e.preventDefault()
      setSmComposerOpen(false)
      setReplyTo(null)
      return
    }
    if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
      e.preventDefault()
      if ((draft.trim() || pendingAttachments.length > 0) && !sendMutation.isPending) {
        sendMutation.mutate()
      }
    }
  }

  const handleComposerPaste = (e: ReactClipboardEvent<HTMLTextAreaElement>) => {
    if (isStateMachine) return
    const files = e.clipboardData?.files
    if (files && files.length > 0) {
      e.preventDefault()
      addLocalFilesToComposer(files)
    }
  }

  const handlePaneDragOver = (e: ReactDragEvent<HTMLDivElement>) => {
    if (isStateMachine) return
    if (Array.from(e.dataTransfer.types).includes('Files')) {
      e.preventDefault()
      if (!isDraggingFiles) setIsDraggingFiles(true)
    }
  }

  const handlePaneDragLeave = (e: ReactDragEvent<HTMLDivElement>) => {
    if (isStateMachine) return
    if (e.currentTarget === e.target) {
      setIsDraggingFiles(false)
    }
  }

  const handlePaneDrop = (e: ReactDragEvent<HTMLDivElement>) => {
    if (isStateMachine) return
    e.preventDefault()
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
  const showFullComposer =
    !isStateMachine || smComposerOpen || Boolean(replyTo) || Boolean(draft.trim())
  const DesktopHeaderTag = embeddedInDock ? 'div' : 'header'

  return (
    <BlocksThemeProvider theme={blocksTheme}>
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
            isStateMachine
              ? group?.target_agent_id
                ? `定向目标 · ${localAgents.find((a) => a.id === group.target_agent_id)?.name || group.target_agent_id}`
                : '全域三方进化状态机'
              : isLocalChat
                ? `本地群聊 · ${groupAgents.length} 个智能体`
                : `${members.length || group?.member_count || 0} 人${groupAgents.length > 0 ? ` · ${groupAgents.length} 智能体` : ''}`
          }
          actions={
            <div className="flex items-center gap-0.5">
              {!isStateMachine && (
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
              )}
              {!isStateMachine && (
                <button
                  type="button"
                  aria-label="群空间文件"
                  className="relative inline-flex size-8 items-center justify-center rounded-md hover:bg-accent"
                  onClick={() => openInspectorTab('files')}
                >
                  <FolderOpen size={17} strokeWidth={1.5} />
                </button>
              )}
              {!isLocalOnly && (
                <button
                  type="button"
                  aria-label="邀请入群"
                  className="inline-flex size-8 items-center justify-center rounded-md hover:bg-accent"
                  onClick={() => setInviteOpen(true)}
                >
                  <QrCode size={17} strokeWidth={1.5} />
                </button>
              )}
              <button
                type="button"
                aria-label="群信息"
                className="relative inline-flex size-8 items-center justify-center rounded-md hover:bg-accent"
                onClick={() =>
                  openInspectorTab(
                    isStateMachine
                      ? 'state_machine'
                      : isLocalOnly
                        ? 'agents'
                        : pendingRequests.length > 0
                          ? 'members'
                          : 'agents',
                  )
                }
              >
                {isStateMachine ? (
                  <GitBranch size={17} strokeWidth={1.5} />
                ) : (
                  <Users size={17} strokeWidth={1.5} />
                )}
                {!isLocalOnly && pendingRequests.length > 0 && (
                  <span className="absolute end-1.5 top-1.5 size-2 rounded-full bg-destructive" />
                )}
              </button>
              {dockHeaderActions}
            </div>
          }
        />

        {/* Desktop Header: 100% aligned with Astmora 1v1 h-11 calm ghost toolbar */}
        <DesktopHeaderTag
          className={`hidden h-11 shrink-0 items-center justify-between gap-2 border-b border-border px-3 md:flex ${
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
            {isStateMachine ? (
              <>
                <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10.5px] font-medium leading-none text-muted-foreground">
                  {group?.target_agent_id
                    ? `定向 · ${localAgents.find((a) => a.id === group.target_agent_id)?.name || group.target_agent_id}`
                    : '三方状态机 · A→B→C'}
                </span>
                {activeSmBaton?.active && activeSmBaton.active_phase && (
                  <span className="inline-flex shrink-0 items-center gap-1 rounded bg-status-running/12 px-1.5 py-0.5 text-[10.5px] font-medium text-status-running">
                    <Loader2 size={10.5} className="animate-spin" />
                    <span className="max-w-44 truncate">
                      {activeSmAgent?.agent_name ? `${activeSmAgent.agent_name} · ` : ''}
                      {phaseLabelZh(activeSmBaton.active_phase)}
                    </span>
                  </span>
                )}
              </>
            ) : isLocalChat ? (
              embeddedInDock ? null : (
                <>
                  <span className="shrink-0 rounded bg-emerald-500/12 px-1.5 py-0.5 text-[10px] font-medium leading-none text-emerald-700 dark:text-emerald-300">
                    本地群聊 · 离线可用
                  </span>
                  <span className="shrink-0 text-xs tabular-nums text-muted-foreground">
                    ({groupAgents.length} 智能体)
                  </span>
                </>
              )
            ) : (
              <>
                {group?.is_default && (
                  <span className="shrink-0 rounded bg-sky-500/12 px-1.5 py-0.5 text-[10px] font-medium leading-none text-sky-600 dark:text-sky-400">
                    官方
                  </span>
                )}
                <span className="shrink-0 text-xs tabular-nums text-muted-foreground">
                  ({members.length || group?.member_count || 0})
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
            {isStateMachine && (
              <>
                <button
                  type="button"
                  onClick={() => {
                    setSmComposerOpen(true)
                    requestAnimationFrame(() => textareaRef.current?.focus())
                  }}
                  title="下达进化方向或手动触发一轮进化"
                  className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-background px-2 text-[12px] font-medium text-foreground transition-colors hover:bg-muted"
                >
                  <Plus size={13} strokeWidth={1.7} />
                  <span>发起进化</span>
                </button>
                <button
                  type="button"
                  onClick={() => openInspectorTab('state_machine')}
                  title="三方进化状态机面板"
                  className={`relative inline-flex h-7 items-center gap-1 rounded-md px-2 text-[12.5px] font-normal transition-colors ${
                    inspectorOpen && inspectorTab === 'state_machine'
                      ? 'bg-muted text-foreground'
                      : 'text-muted-foreground hover:bg-muted hover:text-foreground'
                  }`}
                >
                  <GitBranch size={14} strokeWidth={1.5} />
                  <span>状态机</span>
                  {smCircuitOpenCount > 0 && (
                    <span
                      title={`${smCircuitOpenCount} 个智能体已熔断`}
                      className="size-1.5 rounded-full bg-amber-500"
                    />
                  )}
                </button>
              </>
            )}
            {!isStateMachine && (
              <button
                type="button"
                onClick={toggleMessageSearch}
                title="本地搜索已解密群消息"
                className={`inline-flex h-7 items-center gap-1 rounded-md px-1.5 text-[12px] font-normal transition-colors ${
                  searchOpen
                    ? 'bg-muted text-foreground'
                    : 'text-muted-foreground hover:bg-muted hover:text-foreground'
                }`}
              >
                <Search size={14} strokeWidth={1.5} />
                {!embeddedInDock && <span>搜索</span>}
              </button>
            )}
            {!isStateMachine && (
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
                {!embeddedInDock && <span>文件</span>}
                {groupFiles.length > 0 && (
                  <span className="text-[11px] tabular-nums opacity-75">{groupFiles.length}</span>
                )}
              </button>
            )}
            {!isStateMachine && (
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
                {!embeddedInDock && <span>智能体</span>}
                {groupAgents.length > 0 && (
                  <span className="text-[11px] tabular-nums opacity-75">{groupAgents.length}</span>
                )}
              </button>
            )}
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
                {!embeddedInDock && <span>成员</span>}
                {pendingRequests.length > 0 && (
                  <span className="inline-flex h-4 min-w-4 items-center justify-center rounded-full bg-destructive px-1 text-[10px] font-medium text-white">
                    {pendingRequests.length}
                  </span>
                )}
              </button>
            )}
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
                  ? 'bg-emerald-500/15 text-emerald-500 hover:bg-emerald-500/25'
                  : 'text-muted-foreground hover:bg-muted hover:text-foreground'
              }`}
            >
              <Phone size={14} strokeWidth={1.6} />
              {!embeddedInDock && <span>{activeVoiceRoom ? '加入通话' : '语音'}</span>}
              {activeVoiceRoom && (
                <span className="inline-flex h-4 min-w-4 items-center justify-center rounded-full bg-emerald-500 px-1 text-[10px] font-semibold tabular-nums text-white">
                  {Math.max(1, activeVoiceRoom.joined_count)}
                </span>
              )}
            </button>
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
              {!embeddedInDock && (
                <span className={isStateMachine ? 'hidden lg:inline' : ''}>设置</span>
              )}
            </button>
            {!isLocalOnly && !embeddedInDock && (
              <button
                type="button"
                onClick={() => setInviteOpen(true)}
                title="邀请二维码与链接"
                className="inline-flex h-7 items-center gap-1 rounded-md px-2 text-[12.5px] font-normal text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
              >
                <QrCode size={14} strokeWidth={1.5} />
                <span className="hidden lg:inline">邀请</span>
              </button>
            )}
            {!embeddedInDock && (
              <button
                type="button"
                onClick={() => {
                  void eventsQuery.refetch()
                  void groupAgentsQuery.refetch()
                  void filesQuery.refetch()
                  if (isStateMachine) {
                    void triadGlobalQuery.refetch()
                  }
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
        {embeddedInDock && !isStateMachine && (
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
              {!isStateMachine && searchOpen && (
                <div
                  data-testid="group-message-search-panel"
                  className="shrink-0 border-b border-border bg-card/95 px-3.5 py-2.5 shadow-xs backdrop-blur-xs sm:px-5"
                >
                  <div className="mx-auto max-w-3xl space-y-2">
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
                              const firstHit = searchResult.hits[0]
                              setSearchOpen(false)
                              void jumpToSeq(firstHit.seq)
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
                            {searchResult.hits.map((hit) => (
                              <button
                                key={hit.seq}
                                type="button"
                                onClick={() => {
                                  setSearchOpen(false)
                                  void jumpToSeq(hit.seq)
                                }}
                                className="flex w-full flex-col gap-1 px-3 py-2 text-left transition-colors hover:bg-muted/60"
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
                className="min-h-0 flex-1 overflow-y-auto px-4 py-6 sm:px-6"
              >
              {eventsQuery.isLoading ? (
                <div
                  className={`mx-auto space-y-5 py-6 ${
                    isStateMachine ? 'max-w-4xl' : 'max-w-3xl'
                  }`}
                >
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
              ) : events.length === 0 && !isStateMachine ? (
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
                    端到端加密群聊已就绪。输入 <kbd className="rounded border border-border bg-muted px-1 font-mono text-[11px]">@</kbd> 即可召唤群内智能体协作。
                  </p>
                  <div className="mt-5 flex items-center gap-2">
                    <button
                      type="button"
                      onClick={() => openInspectorTab('agents')}
                      className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-foreground px-3 text-xs font-medium text-background transition-opacity hover:opacity-90"
                    >
                      <Bot size={13.5} />
                      添加智能体
                    </button>
                    <button
                      type="button"
                      onClick={() => setInviteOpen(true)}
                      className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-border-accent px-3 text-xs text-foreground transition-colors hover:bg-muted"
                    >
                      <QrCode size={13.5} />
                      邀请入群
                    </button>
                  </div>
                </div>
              ) : (
                <div
                  className={`mx-auto flex flex-col ${
                    isStateMachine ? 'max-w-4xl' : 'max-w-3xl'
                  }`}
                >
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
                  {isStateMachine ? (
                    <div className="mx-auto my-8 max-w-md rounded-xl border border-border bg-card p-5 text-center text-xs text-muted-foreground">
                      <p className="text-sm font-medium text-foreground">三方群聊已升级为智能体内置复盘状态机</p>
                      <p className="mt-1.5 leading-relaxed">
                        现在可在任意智能体对话页右侧工作台的「复盘」标签中直接查看该智能体的实时状态机、流转记录、经验法则与一键回滚。
                      </p>
                    </div>
                  ) : (
                    events.map((ev, index) => {
                      const prev = index > 0 ? events[index - 1] : null
                    const curTs = parseTs(ev.created_at)
                    const prevTs = prev ? parseTs(prev.created_at) : 0
                    const showTimeDivider =
                      !prev || (curTs > 0 && prevTs > 0 && curTs - prevTs > 5 * 60 * 1000)

                    if (isSystemEvent(ev)) {
                      const targetAgentLabel =
                        typeof ev.payload?.target_agent_name === 'string' &&
                        ev.payload.target_agent_name
                          ? ev.payload.target_agent_name
                          : typeof ev.payload?.target_agent_id === 'string'
                            ? ev.payload.target_agent_id
                            : ''
                      return (
                        <div key={ev.seq} className="my-3 flex flex-col items-center gap-2">
                          {showTimeDivider && (
                            <span className="text-[11px] tabular-nums text-muted-foreground/75">
                              {formatDividerTime(ev.created_at)}
                            </span>
                          )}
                          {ev.kind === 'triad.run_start' ? (
                            <div className="inline-flex flex-wrap items-center gap-1.5 rounded-full border border-violet-500/30 bg-violet-500/10 px-3 py-1 text-[11px] text-violet-700 dark:text-violet-300">
                              <GitBranch size={11.5} />
                              <span className="font-medium">状态机启动</span>
                              {targetAgentLabel && (
                                <span className="rounded bg-background/70 px-1.5 py-0.5 text-[10px]">
                                  目标：{targetAgentLabel}
                                </span>
                              )}
                              <span>{ev.body}</span>
                            </div>
                          ) : ev.kind === 'triad.noop' ? (
                            <div className="inline-flex flex-wrap items-center gap-1.5 rounded-full border border-border/70 bg-muted/45 px-3 py-1 text-[11px] text-muted-foreground">
                              {targetAgentLabel && (
                                <span className="rounded bg-background/80 px-1.5 py-0.5 text-[10px] text-foreground/80">
                                  {targetAgentLabel}
                                </span>
                              )}
                              <span>{ev.body || '本轮审校无高杠杆变更'}</span>
                            </div>
                          ) : (
                            <span className="text-[11.5px] text-muted-foreground/80">
                              {systemEventText(ev)}
                            </span>
                          )}
                        </div>
                      )
                    }

                    const meta = senderMetaOf(ev, agentDisplayMap)
                    const mine =
                      !meta.isAgent &&
                      Boolean(effectiveSelfNodeId && ev.sender_node_id === effectiveSelfNodeId)
                    const replySeqRaw = ev.payload?.reply_to_seq
                    const replySeq =
                      typeof replySeqRaw === 'number' && replySeqRaw > 0 ? replySeqRaw : null
                    const quotedEvent = replySeq ? eventsBySeq.get(replySeq) ?? null : null
                    const quotedMeta = quotedEvent ? senderMetaOf(quotedEvent, agentDisplayMap) : null

                    const prevMeta = prev && !isSystemEvent(prev) ? senderMetaOf(prev, agentDisplayMap) : null
                    const groupedWithPrev =
                      !showTimeDivider &&
                      !replySeq &&
                      prevMeta !== null &&
                      prevMeta.identityKey === meta.identityKey &&
                      curTs - prevTs <= 3 * 60 * 1000

                    const e2eeStatus =
                      typeof ev.payload?.e2ee_status === 'string' ? ev.payload.e2ee_status : ''
                    const isLocked = e2eeStatus === 'locked' || e2eeStatus === 'decrypt_failed'
                    const isHighlighted = highlightedSeq === ev.seq
                    const isFailedAgent = meta.isAgent && isFailedAgentEvent(ev)
                    const isFailedResolved =
                      isFailedAgent &&
                      Boolean(meta.agentId && replySeq && resolvedReplyKeys.has(`${meta.agentId}:${replySeq}`))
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
                      <div
                        key={ev.seq}
                        data-seq={ev.seq}
                        ref={(node) => {
                          if (node) msgNodeMapRef.current.set(ev.seq, node)
                          else msgNodeMapRef.current.delete(ev.seq)
                        }}
                        className={groupedWithPrev ? 'mt-1.5' : index === 0 ? '' : 'mt-6'}
                      >
                        {showTimeDivider && (
                          <div className="mb-5 flex items-center gap-3">
                            <div className="h-px flex-1 bg-gradient-to-r from-transparent via-border/70 to-border/70" />
                            <span className="shrink-0 rounded-full border border-border/60 bg-muted/35 px-2.5 py-0.5 text-[10.5px] font-medium tabular-nums text-muted-foreground/85">
                              {formatDividerTime(ev.created_at)}
                            </span>
                            <div className="h-px flex-1 bg-gradient-to-l from-transparent via-border/70 to-border/70" />
                          </div>
                        )}

                        {mine ? (
                          /* My Message: Exact Astmora 1v1 MineBubble */
                          <div className="flex w-full justify-end">
                            <div className="group/mine relative flex min-w-0 max-w-[min(86%,40rem)] flex-col items-end">
                              <div
                                className={`w-fit max-w-full rounded-[16px] rounded-tr-[5px] border px-3.5 py-2.5 text-[14.5px] leading-[1.58] transition-shadow ${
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
                                    onClick={() => jumpToSeq(replySeq)}
                                    className="mb-2 flex w-full items-center gap-1.5 rounded-md border-s-2 border-foreground/35 bg-black/[0.04] px-2 py-1 text-left text-[11.5px] text-muted-foreground transition-colors hover:bg-black/[0.07] dark:bg-white/[0.05] dark:hover:bg-white/[0.09]"
                                  >
                                    <span className="shrink-0 font-medium text-foreground/80">
                                      {quotedMeta ? quotedMeta.label : `#${replySeq}`}
                                    </span>
                                    <span className="truncate">
                                      {quotedEvent
                                        ? singleLineExcerpt(quotedEvent.body, 52)
                                        : '查看原消息'}
                                    </span>
                                  </button>
                                )}
                                {isLocked ? (
                                  <p className="whitespace-pre-wrap break-words text-xs">{ev.body}</p>
                                ) : (
                                  <ChatMarkdownBody
                                    text={ev.body}
                                    mine
                                    linkifyWorkspacePaths={false}
                                    highlightMentions
                                  />
                                )}
                                <GroupMessageFiles
                                  groupId={groupId}
                                  files={attachedFiles}
                                  mine
                                  onPreviewFile={setPreviewFile}
                                  onReuseFile={attachSpaceFileToComposer}
                                />
                              </div>
                              {/* Subtle 1v1-style hover actions tucked to the left */}
                              <div
                                className={`mt-1 flex items-center gap-0.5 text-muted-foreground opacity-0 transition-opacity group-hover/mine:opacity-100 focus-within:opacity-100 ${
                                  hasLocalAgentMention ? 'md:-start-20' : 'md:-start-14'
                                } md:absolute md:bottom-0.5 md:mt-0`}
                              >
                                {hasLocalAgentMention && (
                                  <button
                                    type="button"
                                    aria-label="重新触发智能体回复"
                                    title="重新触发智能体回复"
                                    disabled={retryMutation.isPending}
                                    onClick={() => retryMutation.mutate({ seq: ev.seq })}
                                    className="inline-flex size-6 items-center justify-center rounded-md hover:bg-accent hover:text-foreground disabled:opacity-40"
                                  >
                                    <RotateCcw
                                      size={12.5}
                                      strokeWidth={1.6}
                                      className={
                                        retryingKey === `${ev.seq}:` ? 'animate-spin' : ''
                                      }
                                    />
                                  </button>
                                )}
                                <button
                                  type="button"
                                  aria-label="引用回复"
                                  title="引用回复"
                                  onClick={() => handleQuoteMessage(ev)}
                                  className="inline-flex size-6 items-center justify-center rounded-md hover:bg-accent hover:text-foreground"
                                >
                                  <CornerUpLeft size={13} strokeWidth={1.5} />
                                </button>
                                <button
                                  type="button"
                                  aria-label={copiedSeq === ev.seq ? '已复制' : '复制消息'}
                                  title="复制"
                                  onClick={() => {
                                    void copyTextToClipboard(ev.body)
                                    setCopiedSeq(ev.seq)
                                    window.setTimeout(() => setCopiedSeq(null), 1200)
                                  }}
                                  className="inline-flex size-6 items-center justify-center rounded-md hover:bg-accent hover:text-foreground"
                                >
                                  {copiedSeq === ev.seq ? (
                                    <Check size={13} strokeWidth={1.5} />
                                  ) : (
                                    <Copy size={13} strokeWidth={1.5} />
                                  )}
                                </button>
                              </div>
                              <FailedTurnRetryChips
                                turns={unmatchedFailedTurns}
                                alignEnd
                                isPending={retryMutation.isPending}
                                retryingKey={retryingKey}
                                onRetry={(seq, agentId) => retryMutation.mutate({ seq, agentId })}
                              />
                            </div>
                          </div>
                        ) : meta.isAgent ? (
                          /* Agent Reply: Editorial Borderless Astmora 1v1 Flow — lets GFM tables & code shine */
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
                                onClick={() => handleMentionSender(ev)}
                                title={`@ ${meta.label}`}
                                className="mt-0.5 shrink-0 transition-opacity hover:opacity-80"
                              >
                                <Face name={meta.label} seed={meta.agentId || meta.label} className="size-7 text-[11px]" />
                              </button>
                            )}

                            <div className="min-w-0 flex-1">
                              {(() => {
                                const triadMeta =
                                  ev.payload?.triad_meta && typeof ev.payload.triad_meta === 'object'
                                    ? (ev.payload.triad_meta as Record<string, unknown>)
                                    : null
                                const triadRole =
                                  typeof triadMeta?.role === 'string' ? triadMeta.role : ''
                                const triadDecision =
                                  typeof triadMeta?.decision === 'string' ? triadMeta.decision : ''
                                const triadTargetId =
                                  typeof triadMeta?.target_agent_id === 'string'
                                    ? triadMeta.target_agent_id
                                    : ''
                                const triadTargetName =
                                  typeof triadMeta?.target_agent_name === 'string'
                                    ? triadMeta.target_agent_name
                                    : triadTargetId
                                const triadProposalKind =
                                  typeof triadMeta?.proposal_kind === 'string'
                                    ? triadMeta.proposal_kind
                                    : ''
                                const triadRunId =
                                  typeof triadMeta?.run_id === 'string' ? triadMeta.run_id : ''
                                const triadUpstreamFault =
                                  typeof triadMeta?.upstream_fault === 'string'
                                    ? triadMeta.upstream_fault.trim()
                                    : ''
                                const triadLessonUpdated = triadMeta?.lesson_updated === true
                                const triadLessonNote =
                                  typeof triadMeta?.lesson_note === 'string'
                                    ? triadMeta.lesson_note.trim()
                                    : ''
                                const triadWorktreeBranch =
                                  typeof triadMeta?.worktree_branch === 'string'
                                    ? triadMeta.worktree_branch
                                    : ''
                                const triadTestExit =
                                  typeof triadMeta?.test_exit_code === 'number'
                                    ? triadMeta.test_exit_code
                                    : null
                                const triadCanRollback = triadMeta?.can_rollback === true
                                const matchedRun = triadRunId
                                  ? triadGlobalQuery.data?.runs?.find((r) => r.id === triadRunId)
                                  : undefined
                                const rollbackAvailable = Boolean(
                                  triadDecision === 'promote' &&
                                    triadCanRollback &&
                                    triadRunId &&
                                    triadTargetId &&
                                    (!matchedRun || (matchedRun.can_rollback && !matchedRun.rolled_back)),
                                )

                                return (
                                  <>
                                    {!groupedWithPrev && (
                                      <div className="mb-1.5 flex flex-wrap items-center gap-1.5 text-xs">
                                        <button
                                          type="button"
                                          onClick={() => handleMentionSender(ev)}
                                          className="font-semibold text-foreground hover:underline"
                                        >
                                          {meta.label}
                                        </button>
                                        <span className="rounded-md bg-muted/70 px-1.5 py-0.5 text-[10.5px] text-muted-foreground">
                                          {meta.hostLabel}
                                        </span>
                                        {triadRole && (
                                          <span
                                            className={`inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[10px] font-medium ${
                                              triadRole === 'builder'
                                                ? 'bg-emerald-500/12 text-emerald-700 dark:text-emerald-300'
                                                : triadRole === 'guardian'
                                                  ? 'bg-amber-500/12 text-amber-700 dark:text-amber-300'
                                                  : 'bg-violet-500/12 text-violet-700 dark:text-violet-300'
                                            }`}
                                          >
                                            {triadRole === 'builder' ? (
                                              <Wrench size={10} />
                                            ) : triadRole === 'guardian' ? (
                                              <ShieldCheck size={10} />
                                            ) : (
                                              <Sparkles size={10} />
                                            )}
                                            {roleLabelZh(triadRole)}
                                          </span>
                                        )}
                                        {triadDecision && (
                                          <span className="rounded-md bg-muted px-1.5 py-0.5 font-mono text-[10px] text-foreground/80">
                                            {triadDecision}
                                          </span>
                                        )}
                                        {triadTargetName && (
                                          <span className="rounded-md border border-border/70 bg-background px-1.5 py-0.5 text-[10px] text-muted-foreground">
                                            目标：{triadTargetName}
                                          </span>
                                        )}
                                        {triadProposalKind && (
                                          <span className="rounded-md bg-muted/60 px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
                                            {triadProposalKind}
                                          </span>
                                        )}
                                        {ev.payload?.from_background_fork === true && (
                                          <span className="inline-flex items-center gap-1 rounded-md bg-emerald-500/10 px-1.5 py-0.5 text-[10px] font-medium text-emerald-600 dark:text-emerald-400">
                                            <GitBranch size={10} />
                                            子窗口交付
                                          </span>
                                        )}
                                      </div>
                                    )}

                                    {replySeq && (
                                      <button
                                        type="button"
                                        onClick={() => jumpToSeq(replySeq)}
                                        className="mb-2 inline-flex max-w-full items-center gap-1.5 rounded-md border-s-2 border-border-accent bg-muted/45 px-2.5 py-1 text-left text-[11.5px] text-muted-foreground transition-colors hover:bg-muted/80"
                                      >
                                        <CornerUpLeft size={11} className="shrink-0 opacity-70" />
                                        <span className="shrink-0 font-medium text-foreground/80">
                                          {quotedMeta ? quotedMeta.label : `#${replySeq}`}
                                        </span>
                                        <span className="truncate">
                                          {quotedEvent
                                            ? singleLineExcerpt(quotedEvent.body, 72)
                                            : '定位原问题'}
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
                                            <AlertCircle
                                              size={15}
                                              className="mt-0.5 shrink-0 text-destructive"
                                            />
                                            <div className="min-w-0 flex-1 space-y-2">
                                              <p className="whitespace-pre-wrap break-words leading-relaxed text-destructive dark:text-red-300">
                                                {ev.body}
                                              </p>
                                              <div className="flex flex-wrap items-center gap-2">
                                                <button
                                                  type="button"
                                                  disabled={retryMutation.isPending}
                                                  onClick={() =>
                                                    retryMutation.mutate({
                                                      seq: replySeq ?? ev.seq,
                                                      agentId: meta.agentId || undefined,
                                                    })
                                                  }
                                                  className="inline-flex items-center gap-1 rounded-md border border-destructive/35 bg-background px-2.5 py-1 text-[11.5px] font-medium text-foreground transition-colors hover:bg-muted disabled:opacity-40"
                                                >
                                                  <RotateCcw
                                                    size={12}
                                                    className={
                                                      retryingKey ===
                                                      `${replySeq ?? ev.seq}:${meta.agentId || ''}`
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
                                      {triadUpstreamFault && (
                                        <div className="mt-2 rounded-lg border border-amber-500/35 bg-amber-500/10 px-3 py-1.5 text-xs text-amber-800 dark:text-amber-200">
                                          上游追责：{triadUpstreamFault}
                                        </div>
                                      )}
                                      {triadLessonUpdated && (
                                        <div className="mt-2 rounded-lg border border-brand/30 bg-brand/10 px-3 py-1.5 text-xs text-foreground">
                                          已自省更新角色经验{triadLessonNote ? `：${triadLessonNote}` : ''}
                                        </div>
                                      )}
                                      {(triadWorktreeBranch || rollbackAvailable || matchedRun?.rolled_back) && (
                                        <div className="mt-2 flex flex-wrap items-center gap-2 text-xs">
                                          {triadWorktreeBranch && (
                                            <span className="inline-flex items-center gap-1 rounded-md bg-muted px-2 py-0.5 font-mono text-[11px] text-muted-foreground">
                                              <GitBranch size={11} />
                                              {triadWorktreeBranch}
                                              {triadTestExit !== null ? ` (exit ${triadTestExit})` : ''}
                                            </span>
                                          )}
                                          {rollbackAvailable && (
                                            <button
                                              type="button"
                                              disabled={smRollbackKey === triadRunId}
                                              onClick={async () => {
                                                setSmRollbackKey(triadRunId)
                                                try {
                                                  await rollbackTriadProposal(triadTargetId, triadRunId)
                                                  void queryClient.invalidateQueries({ queryKey: ['triad-global'] })
                                                  void queryClient.invalidateQueries({ queryKey: ['triad'] })
                                                  void queryClient.invalidateQueries({ queryKey: ['group-events', groupId] })
                                                } catch (e) {
                                                  setSendErr(e instanceof Error ? e.message : String(e))
                                                } finally {
                                                  setSmRollbackKey(null)
                                                }
                                              }}
                                              className="inline-flex items-center gap-1 rounded-md border border-border bg-background px-2.5 py-0.5 text-[11px] font-medium text-foreground hover:bg-muted disabled:opacity-50"
                                            >
                                              <RotateCcw size={11} />
                                              <span>{smRollbackKey === triadRunId ? '回滚中…' : '一键回滚'}</span>
                                            </button>
                                          )}
                                          {matchedRun?.rolled_back && (
                                            <span className="rounded-md bg-amber-500/12 px-2 py-0.5 text-[11px] text-amber-700 dark:text-amber-300">
                                              该晋升已回滚
                                            </span>
                                          )}
                                        </div>
                                      )}
                                      <GroupMessageFiles
                                        groupId={groupId}
                                        files={attachedFiles}
                                        onPreviewFile={setPreviewFile}
                                        onReuseFile={attachSpaceFileToComposer}
                                      />
                                    </div>
                                  </>
                                )
                              })()}

                              {/* Quiet 1v1 TurnFooter-style action bar */}
                              <div className="mt-1.5 flex items-center gap-0.5 text-muted-foreground">
                                <button
                                  type="button"
                                  aria-label={copiedSeq === ev.seq ? '已复制' : '复制消息'}
                                  title="复制"
                                  onClick={() => {
                                    void copyTextToClipboard(ev.body)
                                    setCopiedSeq(ev.seq)
                                    window.setTimeout(() => setCopiedSeq(null), 1200)
                                  }}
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
                                  onClick={() => handleQuoteMessage(ev)}
                                  className="inline-flex size-7 items-center justify-center rounded-md hover:bg-accent hover:text-foreground"
                                >
                                  <CornerUpLeft size={14} strokeWidth={1.5} />
                                </button>
                                <button
                                  type="button"
                                  aria-label={`@ ${meta.label}`}
                                  title={`@ ${meta.label}`}
                                  onClick={() => handleMentionSender(ev)}
                                  className="inline-flex size-7 items-center justify-center rounded-md hover:bg-accent hover:text-foreground"
                                >
                                  <AtSign size={13.5} strokeWidth={1.5} />
                                </button>
                                <span className="px-1.5 text-xs tabular-nums text-muted-foreground/80">
                                  {formatClock(ev.created_at)}
                                </span>
                              </div>
                            </div>
                          </div>
                        ) : (
                          /* Other Human Peer Message: Clean peer message layout */
                          <div className="group/msg flex items-start gap-3">
                            {groupedWithPrev ? (
                              <div className="w-7 shrink-0" />
                            ) : (
                              <button
                                type="button"
                                onClick={() => handleMentionSender(ev)}
                                title={`@ ${meta.label}`}
                                className="mt-0.5 shrink-0 transition-opacity hover:opacity-80"
                              >
                                <Face name={meta.label} seed={ev.sender_node_id} className="size-7 text-[11px]" />
                              </button>
                            )}

                            <div className="min-w-0 max-w-[min(82%,38rem)]">
                              {!groupedWithPrev && (
                                <div className="mb-1 flex items-center gap-2 text-xs">
                                  <button
                                    type="button"
                                    onClick={() => handleMentionSender(ev)}
                                    className="font-medium text-foreground/90 hover:underline"
                                  >
                                    {meta.label}
                                  </button>
                                  <span className="text-[11px] tabular-nums text-muted-foreground/80">
                                    {formatClock(ev.created_at)}
                                  </span>
                                </div>
                              )}
                              <div className="flex items-end gap-1.5">
                                <div
                                  className={`min-w-0 rounded-[14px] border px-3.5 py-2.5 text-[14.5px] leading-[1.55] transition-shadow ${
                                    isHighlighted ? 'ring-2 ring-brand/60' : ''
                                  } ${
                                    isLocked
                                      ? 'border-amber-500/35 bg-amber-500/10 text-amber-800 dark:text-amber-200'
                                      : 'border-border bg-card/70 text-foreground'
                                  }`}
                                >
                                  {replySeq && (
                                    <button
                                      type="button"
                                      onClick={() => jumpToSeq(replySeq)}
                                      className="mb-2 flex w-full items-center gap-1.5 rounded-md border-s-2 border-foreground/30 bg-muted/60 px-2 py-1 text-left text-[11.5px] text-muted-foreground transition-colors hover:bg-muted"
                                    >
                                      <span className="shrink-0 font-medium text-foreground/80">
                                        {quotedMeta ? quotedMeta.label : `#${replySeq}`}
                                      </span>
                                      <span className="truncate">
                                        {quotedEvent
                                          ? singleLineExcerpt(quotedEvent.body, 52)
                                          : '查看原消息'}
                                      </span>
                                    </button>
                                  )}
                                  {isLocked ? (
                                    <p className="whitespace-pre-wrap break-words text-xs">
                                      {ev.body}
                                    </p>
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
                                    onPreviewFile={setPreviewFile}
                                    onReuseFile={attachSpaceFileToComposer}
                                  />
                                </div>
                                <div className="flex shrink-0 items-center gap-0.5 text-muted-foreground opacity-0 transition-opacity group-hover/msg:opacity-100 focus-within:opacity-100">
                                  {hasLocalAgentMention && (
                                    <button
                                      type="button"
                                      title="重新触发智能体回复"
                                      disabled={retryMutation.isPending}
                                      onClick={() => retryMutation.mutate({ seq: ev.seq })}
                                      className="inline-flex size-6 items-center justify-center rounded-md hover:bg-accent hover:text-foreground disabled:opacity-40"
                                    >
                                      <RotateCcw
                                        size={12.5}
                                        strokeWidth={1.6}
                                        className={
                                          retryingKey === `${ev.seq}:` ? 'animate-spin' : ''
                                        }
                                      />
                                    </button>
                                  )}
                                  <button
                                    type="button"
                                    title="引用回复"
                                    onClick={() => handleQuoteMessage(ev)}
                                    className="inline-flex size-6 items-center justify-center rounded-md hover:bg-accent hover:text-foreground"
                                  >
                                    <CornerUpLeft size={13} strokeWidth={1.5} />
                                  </button>
                                  <button
                                    type="button"
                                    title={copiedSeq === ev.seq ? '已复制' : '复制'}
                                    onClick={() => {
                                      void copyTextToClipboard(ev.body)
                                      setCopiedSeq(ev.seq)
                                      window.setTimeout(() => setCopiedSeq(null), 1200)
                                    }}
                                    className="inline-flex size-6 items-center justify-center rounded-md hover:bg-accent hover:text-foreground"
                                  >
                                    {copiedSeq === ev.seq ? (
                                      <Check size={13} strokeWidth={1.5} />
                                    ) : (
                                      <Copy size={13} strokeWidth={1.5} />
                                    )}
                                  </button>
                                </div>
                              </div>
                              <FailedTurnRetryChips
                                turns={unmatchedFailedTurns}
                                isPending={retryMutation.isPending}
                                retryingKey={retryingKey}
                                onRetry={(seq, agentId) => retryMutation.mutate({ seq, agentId })}
                              />
                            </div>
                          </div>
                        )}
                      </div>
                      )
                    })
                  )}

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
                            className="mt-0.5 size-8 shrink-0"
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
                        className="mt-0.5 size-8 shrink-0"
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

            {/* Composer: Sleek 1-line collapsed trigger for state_machine, full shell otherwise */}
            <div className="shrink-0 bg-background px-4 pb-[calc(env(safe-area-inset-bottom)+0.75rem)] pt-1.5 sm:px-6">
              <div className={`mx-auto ${isStateMachine ? 'max-w-4xl' : 'max-w-3xl'}`}>
                {!showFullComposer ? (
                  <div className="flex h-10 items-center gap-2 rounded-xl border border-border-accent bg-card/85 px-3 transition-colors hover:border-muted-foreground/40 hover:bg-card">
                    <button
                      type="button"
                      onClick={() => {
                        setSmComposerOpen(true)
                        requestAnimationFrame(() => textareaRef.current?.focus())
                      }}
                      className="flex min-w-0 flex-1 items-center gap-2 text-left text-[13px] text-muted-foreground transition-colors hover:text-foreground"
                    >
                      <Sparkles size={13.5} className="shrink-0 text-brand-bright" />
                      <span className="truncate">
                        {group?.target_agent_id
                          ? '下达进化方向或复盘焦点…'
                          : '下达进化方向，或输入 @ 指定智能体复盘…'}
                      </span>
                    </button>
                    {!group?.target_agent_id && (
                      <button
                        type="button"
                        onClick={() => {
                          setSmComposerOpen(true)
                          setDraft('@')
                          setInlineMention({ start: 0, end: 1, query: '' })
                          requestAnimationFrame(() => {
                            const el = textareaRef.current
                            if (el) {
                              el.focus()
                              el.setSelectionRange(1, 1)
                            }
                          })
                        }}
                        className="inline-flex h-6 shrink-0 items-center gap-1 rounded-md border border-border bg-background px-2 text-[11px] font-medium text-foreground transition-colors hover:bg-muted"
                      >
                        <AtSign size={11} />
                        <span>选对象</span>
                      </button>
                    )}
                  </div>
                ) : (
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
                          <span>{isStateMachine ? '选择进化目标智能体' : '提及智能体或成员'}</span>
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
                            {!isStateMachine && (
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
                            )}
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
                                    {target.isAgent && (
                                      <span className="rounded bg-muted-foreground/15 px-1 text-[10px] text-muted-foreground">
                                        智能体
                                      </span>
                                    )}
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
                      onKeyDown={handleComposerKeyDown}
                      placeholder={
                        isStateMachine
                          ? group?.target_agent_id
                            ? '输入进化方向或复盘焦点，Enter 发送'
                            : '输入 @目标智能体 与进化方向（或点击「回复本楼」），Enter 发送'
                          : groupAgents.length > 0
                            ? `给「${groupTitle}」发消息，输入 @ 提及成员或智能体`
                            : `给「${groupTitle}」发消息`
                      }
                      className="max-h-40 min-h-11 w-full resize-none bg-transparent text-[15px] leading-6 text-foreground outline-none placeholder:text-muted-foreground"
                    />
                  </div>

                  {/* Quiet Footer Row (matching 1v1 composer footer) */}
                  <div className="flex flex-wrap items-center gap-1.5 pt-1">
                    {!isStateMachine && (
                      <>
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
                      </>
                    )}
                    {mentions.length > 0 ? (
                      mentions.map((m) => (
                        <span
                          key={m.key}
                          className="inline-flex items-center gap-1 rounded-md bg-muted px-2 py-0.5 text-[11.5px] text-foreground"
                        >
                          <span>@{m.label}</span>
                          {m.hostName && (
                            <span className="text-[10.5px] text-muted-foreground">
                              · {m.hostName}
                            </span>
                          )}
                          <button
                            type="button"
                            onClick={() =>
                              setMentions((curr) => curr.filter((x) => x.key !== m.key))
                            }
                            className="text-muted-foreground hover:text-foreground"
                          >
                            <X size={11} />
                          </button>
                        </span>
                      ))
                    ) : (
                      <span className="text-[11.5px] text-muted-foreground/70">
                        {isStateMachine
                          ? group?.target_agent_id
                            ? 'Enter 发送 · Shift+Enter 换行 · 右上角「状态机」可手动触发'
                            : '输入 @ 选择目标智能体，或点击「回复本楼」 · 右上角「状态机」可管理调度'
                          : pendingAttachments.length > 0
                            ? '已附带文件 · 输入 @智能体 即可直接传给智能体分析'
                            : groupAgents.length > 0
                              ? '输入 @ 召唤群智能体 · 粘贴/拖入文件 · Enter 发送'
                              : '端到端加密 · 拖入文件 · Enter 发送'}
                      </span>
                    )}

                    <div className="ms-auto flex items-center gap-1.5">
                      {isStateMachine && (
                        <button
                          type="button"
                          onClick={() => {
                            setSmComposerOpen(false)
                            setReplyTo(null)
                            setInlineMention(null)
                          }}
                          className="rounded-md px-2 py-1 text-[11px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                        >
                          收起
                        </button>
                      )}
                      <button
                        type="button"
                        disabled={!canSend}
                        onClick={() => sendMutation.mutate()}
                        aria-label="发送"
                        className={`inline-flex size-7 items-center justify-center rounded-full transition-opacity ${
                          canSend
                            ? 'bg-foreground text-background hover:opacity-90'
                            : 'bg-muted text-muted-foreground opacity-40'
                        }`}
                      >
                        <ArrowUp size={15} strokeWidth={2} />
                      </button>
                    </div>
                  </div>
                </div>
                )}
                {sendErr && <p className="mt-1.5 px-1 text-xs text-destructive">{sendErr}</p>}
              </div>
            </div>
          </div>

          {/* Right Tabbed Inspector Drawer */}
          {inspectorOpen && (
            <aside
              className={
                embeddedInDock
                  ? 'absolute inset-0 z-30 flex w-full flex-col bg-background'
                  : 'flex w-[332px] shrink-0 flex-col border-l border-border bg-background/95'
              }
            >
              <div className="flex h-11 shrink-0 items-center justify-between gap-2 border-b border-border px-3">
                <div className="flex flex-1 items-center gap-0.5 rounded-lg bg-muted/60 p-0.5">
                  {isStateMachine && (
                    <button
                      type="button"
                      onClick={() => setInspectorTab('state_machine')}
                      className={`inline-flex h-6 flex-1 items-center justify-center gap-1 rounded-md px-2 text-[11.5px] transition-all ${
                        inspectorTab === 'state_machine'
                          ? 'bg-background font-medium text-foreground shadow-xs'
                          : 'text-muted-foreground hover:text-foreground'
                      }`}
                    >
                      <span>状态机</span>
                    </button>
                  )}
                  {!isStateMachine && (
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
                  )}
                  {!isStateMachine && (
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
                  )}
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
                {inspectorTab === 'state_machine' && isStateMachine && (
                  <p className="text-xs text-muted-foreground">
                    复盘状态机已迁移至每个智能体右侧工作台的「复盘」标签。
                  </p>
                )}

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
                                      onClick={() => deleteFileMutation.mutate(f.id)}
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
                                      {isLocalOwned && !isStateMachine && (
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
                                  {isLocalOwned && !isStateMachine && (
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
                                      onClick={() => removeAgentMutation.mutate(ga)}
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
                                    onClick={() => kickMutation.mutate(m.node_id)}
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

                {inspectorTab === 'settings' && (
                  <GroupSettingsPanel
                    groupId={groupId}
                    group={group ?? null}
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
                  <div
                    className="mx-auto flex size-52 items-center justify-center overflow-hidden rounded-2xl border border-border bg-white p-3 [&>svg]:size-full"
                    dangerouslySetInnerHTML={{ __html: inviteQuery.data.qrSvg }}
                  />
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
      </section>
    </BlocksThemeProvider>
  )
}
