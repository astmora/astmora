import { useEffect, useMemo, useState } from 'react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import {
  AlertTriangle,
  BellOff,
  Bot,
  Check,
  Cloud,
  Copy,
  FolderCog,
  GitBranch,
  Globe,
  HardDrive,
  KeyRound,
  Lock,
  LogOut,
  Pin,
  QrCode,
  RotateCcw,
  Save,
  ShieldCheck,
  Sparkles,
  Trash2,
} from 'lucide-react'
import {
  clearGroupCache,
  deleteGroup,
  effectiveGroupKind,
  getGroupSettings,
  leaveGroup,
  updateGroup,
  updateGroupPolicy,
  type GroupView,
  type LocalGroupPolicy,
} from '@/api'
import { GroupAvatar } from '@/face'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { copyTextToClipboard } from '@/components/markdown-code'

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B'
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`
}

function shortId(id: string): string {
  if (!id) return ''
  return id.length <= 16 ? id : `${id.slice(0, 8)}…${id.slice(-6)}`
}

function ToggleSwitch({
  checked,
  disabled,
  onChange,
  label,
}: {
  checked: boolean
  disabled?: boolean
  onChange: (next: boolean) => void
  label: string
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className={`relative inline-flex h-5 w-9 shrink-0 items-center rounded-full border transition-colors duration-150 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50 ${
        checked
          ? 'border-emerald-500/80 bg-emerald-500'
          : 'border-border bg-muted/90 hover:bg-muted'
      }`}
    >
      <span
        className={`pointer-events-none block size-3.5 rounded-full bg-white shadow-sm transition-transform duration-150 ${
          checked ? 'translate-x-[18px]' : 'translate-x-[2px]'
        }`}
      />
    </button>
  )
}

export interface GroupSettingsPanelProps {
  groupId: string
  group: GroupView | null
  hasKey: boolean
  selfName?: string
  selfNodeId?: string
  onOpenInvite: () => void
  onOpenImportKey: () => void
  onGroupRemoved?: () => void
}

export function GroupSettingsPanel({
  groupId,
  group,
  hasKey,
  selfName,
  selfNodeId,
  onOpenInvite,
  onOpenImportKey,
  onGroupRemoved,
}: GroupSettingsPanelProps) {
  const queryClient = useQueryClient()

  const settingsQuery = useQuery({
    queryKey: ['group-settings', groupId],
    queryFn: () => getGroupSettings(groupId),
    enabled: Boolean(groupId),
    staleTime: 10_000,
  })

  const overview = settingsQuery.data
  const effectiveGroup = overview?.group ?? group
  const policy = overview?.policy
  const myRole = overview?.my_role ?? null
  const isOwner =
    myRole === 'owner' ||
    (Boolean(effectiveGroup?.owner_node_id) &&
      effectiveGroup?.owner_node_id === (overview?.self_node_id || selfNodeId))
  const canEditGroup = isOwner || myRole === 'admin'

  // Editable group profile fields
  const [nameDraft, setNameDraft] = useState('')
  const [descDraft, setDescDraft] = useState('')
  const [visibilityDraft, setVisibilityDraft] = useState<'private' | 'public'>('private')
  const [requireApprovalDraft, setRequireApprovalDraft] = useState(true)
  const [customDirDraft, setCustomDirDraft] = useState('')
  const [wakeLimitDraft, setWakeLimitDraft] = useState(20)

  const [statusBanner, setStatusBanner] = useState<{ kind: 'ok' | 'err'; text: string } | null>(
    null,
  )
  const [copiedKey, setCopiedKey] = useState<'id' | 'dir' | null>(null)
  const [leaveConfirmOpen, setLeaveConfirmOpen] = useState(false)
  const [dissolveConfirmOpen, setDissolveConfirmOpen] = useState(false)
  const [dissolveNameInput, setDissolveNameInput] = useState('')

  useEffect(() => {
    if (!effectiveGroup) return
    setNameDraft(effectiveGroup.name || '')
    setDescDraft(effectiveGroup.description || '')
    setVisibilityDraft(effectiveGroup.visibility === 'public' ? 'public' : 'private')
    setRequireApprovalDraft(Boolean(effectiveGroup.require_approval))
  }, [
    effectiveGroup?.id,
    effectiveGroup?.name,
    effectiveGroup?.description,
    effectiveGroup?.visibility,
    effectiveGroup?.require_approval,
  ])

  useEffect(() => {
    if (!policy) return
    setCustomDirDraft(policy.custom_space_dir ?? '')
    setWakeLimitDraft(policy.daily_wake_limit || 20)
  }, [policy?.custom_space_dir, policy?.daily_wake_limit])

  const showBanner = (kind: 'ok' | 'err', text: string) => {
    setStatusBanner({ kind, text })
    window.setTimeout(() => {
      setStatusBanner((cur) => (cur?.text === text ? null : cur))
    }, 3200)
  }

  const profileDirty = useMemo(() => {
    if (!effectiveGroup) return false
    return (
      nameDraft.trim() !== (effectiveGroup.name || '').trim() ||
      descDraft.trim() !== (effectiveGroup.description || '').trim() ||
      visibilityDraft !== (effectiveGroup.visibility === 'public' ? 'public' : 'private') ||
      requireApprovalDraft !== Boolean(effectiveGroup.require_approval)
    )
  }, [effectiveGroup, nameDraft, descDraft, visibilityDraft, requireApprovalDraft])

  const updateGroupMutation = useMutation({
    mutationFn: () =>
      updateGroup(groupId, {
        name: nameDraft.trim(),
        description: descDraft.trim(),
        visibility: visibilityDraft,
        require_approval: requireApprovalDraft,
      }),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: ['group-settings', groupId] })
      void queryClient.invalidateQueries({ queryKey: ['groups'] })
      showBanner('ok', '群基本信息已同步更新')
    },
    onError: (err) => {
      showBanner('err', err instanceof Error ? err.message : '更新群信息失败')
    },
  })

  const updatePolicyMutation = useMutation({
    mutationFn: (nextPolicy: LocalGroupPolicy) => updateGroupPolicy(groupId, nextPolicy),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: ['group-settings', groupId] })
      void queryClient.invalidateQueries({ queryKey: ['groups'] })
    },
    onError: (err) => {
      showBanner('err', err instanceof Error ? err.message : '保存本机偏好失败')
    },
  })

  const clearCacheMutation = useMutation({
    mutationFn: () => clearGroupCache(groupId),
    onSuccess: (res) => {
      void queryClient.invalidateQueries({ queryKey: ['group-settings', groupId] })
      showBanner(
        'ok',
        res.cleared_files > 0
          ? `已清理 ${res.cleared_files} 个本机缓存文件（释放 ${formatBytes(res.cleared_bytes)}）`
          : '本机缓存已是空的',
      )
    },
    onError: (err) => {
      showBanner('err', err instanceof Error ? err.message : '清理缓存失败')
    },
  })

  const leaveMutation = useMutation({
    mutationFn: () => leaveGroup(groupId),
    onSuccess: () => {
      setLeaveConfirmOpen(false)
      void queryClient.invalidateQueries({ queryKey: ['groups'] })
      onGroupRemoved?.()
    },
    onError: (err) => {
      showBanner('err', err instanceof Error ? err.message : '退出群聊失败')
    },
  })

  const dissolveMutation = useMutation({
    mutationFn: () => deleteGroup(groupId),
    onSuccess: () => {
      setDissolveConfirmOpen(false)
      void queryClient.invalidateQueries({ queryKey: ['groups'] })
      onGroupRemoved?.()
    },
    onError: (err) => {
      showBanner('err', err instanceof Error ? err.message : '解散群聊失败')
    },
  })

  const patchPolicy = (partial: Partial<LocalGroupPolicy>, okMessage?: string) => {
    const base: LocalGroupPolicy = policy ?? {
      speak_policy: 'mention_only',
      daily_wake_limit: 20,
      wakes_today: 0,
      wakes_date: '',
      approval_timeout_secs: 300,
      auto_upload_exports: true,
      custom_space_dir: null,
      pinned: false,
      muted: false,
    }
    updatePolicyMutation.mutate(
      { ...base, ...partial },
      okMessage ? { onSuccess: () => showBanner('ok', okMessage) } : undefined,
    )
  }

  const effectiveHasKey = overview?.has_key ?? hasKey
  const groupKind = effectiveGroupKind(effectiveGroup ?? { id: groupId })
  const isStateMachine = groupKind === 'state_machine'
  const isLocalOnly = groupKind !== 'mesh_e2ee'
  const isSystemStateMachine = isStateMachine && Boolean(effectiveGroup?.is_default)
  const isOpenPublicGroup = Boolean(
    effectiveGroup?.is_default ||
      (effectiveGroup?.visibility === 'public' && !effectiveGroup?.require_approval),
  )
  const effectiveSelfName = overview?.self_device_name || selfName
  const effectiveSelfNode = overview?.self_node_id || selfNodeId

  const roleBadgeLabel =
    myRole === 'owner' ? '群主' : myRole === 'admin' ? '管理员' : myRole ? '成员' : null

  return (
    <div className="space-y-4 text-xs">
      {statusBanner && (
        <div
          className={`flex items-center gap-2 rounded-lg border px-3 py-2 text-[11.5px] ${
            statusBanner.kind === 'ok'
              ? 'border-emerald-500/30 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300'
              : 'border-destructive/30 bg-destructive/10 text-destructive'
          }`}
        >
          {statusBanner.kind === 'ok' ? (
            <Check size={13} className="shrink-0" />
          ) : (
            <AlertTriangle size={13} className="shrink-0" />
          )}
          <span className="min-w-0 flex-1">{statusBanner.text}</span>
        </div>
      )}

      {/* 1. Group Profile */}
      <section className="space-y-3 rounded-xl border border-border/80 bg-card/60 p-3.5">
        <div className="flex items-center justify-between gap-2">
          <div className="flex min-w-0 items-center gap-2.5">
            <GroupAvatar
              members={[]}
              fallbackSeed={groupId}
              fallbackName={effectiveGroup?.name || '群聊'}
              size={36}
            />
            <div className="min-w-0">
              <div className="flex items-center gap-1.5">
                <span className="truncate text-[13px] font-medium text-foreground">
                  {effectiveGroup?.name || '端到端群聊'}
                </span>
                {roleBadgeLabel && (
                  <span className="shrink-0 rounded-full border border-border/80 bg-muted/70 px-1.5 py-0.5 text-[10px] font-medium text-muted-foreground">
                    {roleBadgeLabel}
                  </span>
                )}
              </div>
              <p className="text-[11px] text-muted-foreground">
                {isStateMachine
                  ? '状态机协作群 · 固定三方角色（审校 / 守门 / 实作）'
                  : isLocalOnly
                    ? '本地群聊 · 仅本机落盘，无需 Hub'
                    : `${effectiveGroup?.member_count ?? 0} 位成员 · ${effectiveGroup?.visibility === 'public' ? '公开可发现' : '私密仅邀请'}`}
              </p>
            </div>
          </div>
        </div>

        <div className="space-y-2.5 pt-1">
          <div className="space-y-1">
            <label className="block text-[11px] font-medium text-muted-foreground">群名称</label>
            <input
              type="text"
              value={nameDraft}
              disabled={!canEditGroup || updateGroupMutation.isPending}
              onChange={(e) => setNameDraft(e.target.value)}
              maxLength={80}
              placeholder="输入群名称"
              className="h-8 w-full rounded-lg border border-border/80 bg-background/80 px-2.5 text-[12px] text-foreground outline-none transition-colors focus:border-foreground/40 disabled:cursor-not-allowed disabled:opacity-65"
            />
          </div>

          <div className="space-y-1">
            <label className="block text-[11px] font-medium text-muted-foreground">
              群简介 / 公告
            </label>
            <textarea
              value={descDraft}
              disabled={!canEditGroup || updateGroupMutation.isPending}
              onChange={(e) => setDescDraft(e.target.value)}
              rows={2}
              maxLength={500}
              placeholder={canEditGroup ? '填写群目标、协作约定或公告…' : '暂无群公告'}
              className="w-full resize-none rounded-lg border border-border/80 bg-background/80 px-2.5 py-1.5 text-[12px] leading-relaxed text-foreground outline-none transition-colors focus:border-foreground/40 disabled:cursor-not-allowed disabled:opacity-65"
            />
          </div>

          {!isLocalOnly && (
            <>
              <div className="flex items-center justify-between gap-2 rounded-lg border border-border/60 bg-muted/20 px-2.5 py-2">
                <div className="min-w-0">
                  <div className="text-[11.5px] font-medium text-foreground">入群需群主/管理员审批</div>
                  <div className="text-[10.5px] text-muted-foreground">
                    关闭后持有邀请链接即可直接加入
                  </div>
                </div>
                <ToggleSwitch
                  checked={requireApprovalDraft}
                  disabled={!canEditGroup || updateGroupMutation.isPending}
                  onChange={setRequireApprovalDraft}
                  label="入群审批开关"
                />
              </div>

              <div className="flex items-center justify-between gap-2 rounded-lg border border-border/60 bg-muted/20 px-2.5 py-2">
                <div className="min-w-0">
                  <div className="text-[11.5px] font-medium text-foreground">群可见性</div>
                  <div className="text-[10.5px] text-muted-foreground">
                    {visibilityDraft === 'public' ? '公开广场可见' : '私密群，仅邀请链接可入'}
                  </div>
                </div>
                <div className="inline-flex rounded-md border border-border/80 bg-background p-0.5">
                  <button
                    type="button"
                    disabled={!canEditGroup || updateGroupMutation.isPending}
                    onClick={() => setVisibilityDraft('private')}
                    className={`inline-flex items-center gap-1 rounded px-2 py-0.5 text-[11px] transition-colors disabled:opacity-60 ${
                      visibilityDraft === 'private'
                        ? 'bg-foreground font-medium text-background'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    <Lock size={10} />
                    私密
                  </button>
                  <button
                    type="button"
                    disabled={!canEditGroup || updateGroupMutation.isPending}
                    onClick={() => setVisibilityDraft('public')}
                    className={`inline-flex items-center gap-1 rounded px-2 py-0.5 text-[11px] transition-colors disabled:opacity-60 ${
                      visibilityDraft === 'public'
                        ? 'bg-foreground font-medium text-background'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    <Globe size={10} />
                    公开
                  </button>
                </div>
              </div>
            </>
          )}

          {canEditGroup && profileDirty && (
            <button
              type="button"
              disabled={!nameDraft.trim() || updateGroupMutation.isPending}
              onClick={() => updateGroupMutation.mutate()}
              className="inline-flex h-8 w-full items-center justify-center gap-1.5 rounded-lg bg-foreground px-3 text-[12px] font-medium text-background transition-opacity hover:opacity-90 disabled:opacity-50"
            >
              <Save size={13} />
              {updateGroupMutation.isPending
                ? isLocalOnly
                  ? '正在保存…'
                  : '正在同步到群成员…'
                : '保存群信息修改'}
            </button>
          )}
        </div>
      </section>

      {/* 2. Local Preferences & Agent Behavior */}
      <section className="space-y-2.5 rounded-xl border border-border/80 bg-card/60 p-3.5">
        <div className="flex items-center gap-1.5 text-[11px] font-semibold tracking-wide text-muted-foreground uppercase">
          <Sparkles size={12} />
          <span>本机偏好与智能体策略</span>
        </div>

        <div className="flex items-center justify-between gap-2 rounded-lg border border-border/60 bg-muted/20 px-2.5 py-2">
          <div className="flex min-w-0 items-center gap-2">
            <Pin size={13} className="shrink-0 text-muted-foreground" />
            <div className="min-w-0">
              <div className="text-[11.5px] font-medium text-foreground">置顶此群聊</div>
              <div className="text-[10.5px] text-muted-foreground">始终显示在左侧群聊列表顶部</div>
            </div>
          </div>
          <ToggleSwitch
            checked={Boolean(policy?.pinned)}
            disabled={updatePolicyMutation.isPending}
            onChange={(next) => patchPolicy({ pinned: next }, next ? '已置顶群聊' : '已取消置顶')}
            label="置顶群聊"
          />
        </div>

        <div className="flex items-center justify-between gap-2 rounded-lg border border-border/60 bg-muted/20 px-2.5 py-2">
          <div className="flex min-w-0 items-center gap-2">
            <BellOff size={13} className="shrink-0 text-muted-foreground" />
            <div className="min-w-0">
              <div className="text-[11.5px] font-medium text-foreground">消息免打扰</div>
              <div className="text-[10.5px] text-muted-foreground">
                未读数弱提醒，不触发声音弹窗
              </div>
            </div>
          </div>
          <ToggleSwitch
            checked={Boolean(policy?.muted)}
            disabled={updatePolicyMutation.isPending}
            onChange={(next) =>
              patchPolicy({ muted: next }, next ? '已开启免打扰' : '已恢复消息提醒')
            }
            label="消息免打扰"
          />
        </div>

        {!isStateMachine && (
          <div className="space-y-1.5 rounded-lg border border-border/60 bg-muted/20 px-2.5 py-2">
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-1.5 text-[11.5px] font-medium text-foreground">
                <Bot size={13} className="text-muted-foreground" />
                <span>本机智能体响应模式</span>
              </div>
            </div>
            <div className="grid grid-cols-3 gap-1 rounded-md border border-border/70 bg-background p-0.5">
              {(
                [
                  ['mention_only', '仅 @提及'],
                  ['free', '全员主动'],
                  ['read_only', '仅只读'],
                ] as const
              ).map(([val, label]) => {
                const active = (policy?.speak_policy || 'mention_only') === val
                return (
                  <button
                    key={val}
                    type="button"
                    disabled={updatePolicyMutation.isPending}
                    onClick={() => patchPolicy({ speak_policy: val }, `已切换为「${label}」`)}
                    className={`rounded py-1 text-[11px] transition-colors ${
                      active
                        ? 'bg-foreground font-medium text-background'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    {label}
                  </button>
                )
              })}
            </div>
            <div className="flex items-center justify-between gap-2 pt-1 text-[11px]">
              <span className="text-muted-foreground">
                每日自动唤醒上限（今日已用 {policy?.wakes_today ?? 0}）
              </span>
              <div className="flex items-center gap-1">
                <input
                  type="number"
                  min={1}
                  max={500}
                  value={wakeLimitDraft}
                  onChange={(e) => setWakeLimitDraft(Math.max(1, Number(e.target.value) || 20))}
                  onBlur={() => {
                    if (policy && wakeLimitDraft !== policy.daily_wake_limit) {
                      patchPolicy({ daily_wake_limit: wakeLimitDraft }, '已更新唤醒上限')
                    }
                  }}
                  className="h-6 w-14 rounded border border-border bg-background px-1.5 text-right text-[11px] tabular-nums text-foreground outline-none focus:border-foreground/40"
                />
                <span className="text-[10.5px] text-muted-foreground">次/天</span>
              </div>
            </div>
          </div>
        )}
      </section>

      {/* 3. Group Space Storage & Local Cache */}
      <section className="space-y-2.5 rounded-xl border border-border/80 bg-card/60 p-3.5">
        <div className="flex items-center gap-1.5 text-[11px] font-semibold tracking-wide text-muted-foreground uppercase">
          <FolderCog size={12} />
          <span>文件与群空间存储</span>
        </div>

        <div className={`grid gap-2 ${isLocalOnly ? 'grid-cols-1' : 'grid-cols-2'}`}>
          {!isLocalOnly && (
            <div className="rounded-lg border border-border/70 bg-background/70 p-2.5">
              <div className="flex items-center gap-1 text-[10.5px] text-muted-foreground">
                <Cloud size={11} className="text-sky-500" />
                <span>云端 S3 (E2EE)</span>
              </div>
              <div className="mt-1 text-[13px] font-semibold tabular-nums text-foreground">
                {overview ? formatBytes(overview.cloud_bytes) : '…'}
              </div>
              <div className="text-[10.5px] tabular-nums text-muted-foreground">
                {overview?.cloud_files ?? 0} 个共享文件
              </div>
            </div>
          )}

          <div className="rounded-lg border border-border/70 bg-background/70 p-2.5">
            <div className="flex items-center gap-1 text-[10.5px] text-muted-foreground">
              <HardDrive size={11} className="text-emerald-500" />
              <span>{isLocalOnly ? '本机群空间存储' : '本机解密缓存'}</span>
            </div>
            <div className="mt-1 text-[13px] font-semibold tabular-nums text-foreground">
              {overview ? formatBytes(overview.local_cache_bytes) : '…'}
            </div>
            <div className="text-[10.5px] tabular-nums text-muted-foreground">
              {overview?.local_cache_files ?? 0} 个{isLocalOnly ? '本地文件' : '缓存文件'}
            </div>
          </div>
        </div>

        <div className="flex items-center justify-between gap-2 rounded-lg border border-border/60 bg-muted/20 px-2.5 py-2">
          <div className="min-w-0">
            <div className="text-[11.5px] font-medium text-foreground">
              智能体导出自动上传至群空间
            </div>
            <div className="text-[10.5px] text-muted-foreground">
              导出 Excel/PDF/报告后自动加密供全员预览下载
            </div>
          </div>
          <ToggleSwitch
            checked={policy?.auto_upload_exports ?? true}
            disabled={updatePolicyMutation.isPending}
            onChange={(next) =>
              patchPolicy(
                { auto_upload_exports: next },
                next ? '已开启导出自动入群空间' : '已关闭导出自动上传',
              )
            }
            label="智能体导出自动上传"
          />
        </div>

        <div className="space-y-1.5 rounded-lg border border-border/60 bg-muted/20 p-2.5">
          <div className="flex items-center justify-between gap-2">
            <span className="text-[11px] font-medium text-foreground">本机群空间缓存目录</span>
            {overview?.space_dir && (
              <button
                type="button"
                onClick={() => {
                  void copyTextToClipboard(overview.space_dir)
                  setCopiedKey('dir')
                  window.setTimeout(() => setCopiedKey(null), 1500)
                }}
                className="inline-flex items-center gap-1 text-[10.5px] text-muted-foreground hover:text-foreground"
              >
                {copiedKey === 'dir' ? (
                  <Check size={10.5} className="text-emerald-500" />
                ) : (
                  <Copy size={10.5} />
                )}
                复制路径
              </button>
            )}
          </div>
          <div className="break-all rounded bg-background/80 px-2 py-1 font-mono text-[10.5px] text-muted-foreground">
            {overview?.space_dir || '读取中…'}
          </div>
          <div className="flex items-center gap-1.5 pt-1">
            <input
              type="text"
              value={customDirDraft}
              onChange={(e) => setCustomDirDraft(e.target.value)}
              placeholder="自定义绝对路径（留空使用默认）"
              className="h-7 min-w-0 flex-1 rounded-md border border-border bg-background px-2 font-mono text-[10.5px] text-foreground outline-none focus:border-foreground/40"
            />
            <button
              type="button"
              disabled={updatePolicyMutation.isPending}
              onClick={() => {
                const trimmed = customDirDraft.trim()
                if (trimmed && !trimmed.startsWith('/') && !/^[A-Za-z]:[\\/]/.test(trimmed)) {
                  showBanner('err', '请输入有效的绝对路径（例如 /home/... 或 D:\\...）')
                  return
                }
                patchPolicy(
                  { custom_space_dir: trimmed || null },
                  trimmed ? '已切换群空间缓存目录' : '已恢复默认目录',
                )
              }}
              className="h-7 shrink-0 rounded-md border border-border bg-background px-2 text-[11px] font-medium text-foreground hover:bg-muted"
            >
              应用
            </button>
            {policy?.custom_space_dir && (
              <button
                type="button"
                title="恢复默认目录"
                disabled={updatePolicyMutation.isPending}
                onClick={() => {
                  setCustomDirDraft('')
                  patchPolicy({ custom_space_dir: null }, '已恢复默认目录')
                }}
                className="inline-flex size-7 shrink-0 items-center justify-center rounded-md border border-border bg-background text-muted-foreground hover:bg-muted hover:text-foreground"
              >
                <RotateCcw size={11.5} />
              </button>
            )}
          </div>
          <div className="flex items-center justify-between gap-2 pt-1">
            <span className="text-[10.5px] text-muted-foreground">
              清理仅删除本机缓存，不影响云端文件
            </span>
            <button
              type="button"
              disabled={clearCacheMutation.isPending || (overview?.local_cache_files ?? 0) === 0}
              onClick={() => clearCacheMutation.mutate()}
              className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md border border-border bg-background px-2 text-[11px] text-foreground transition-colors hover:bg-muted disabled:opacity-45"
            >
              <Trash2 size={11} />
              {clearCacheMutation.isPending ? '清理中…' : '清理缓存'}
            </button>
          </div>
        </div>
      </section>

      {/* 4. Local Isolation OR E2EE Security & Identity */}
      {isLocalOnly ? (
        <section className="space-y-2.5 rounded-xl border border-border/80 bg-card/60 p-3.5">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-1.5 font-medium text-foreground">
              <GitBranch
                size={14}
                className={
                  isStateMachine
                    ? 'text-violet-600 dark:text-violet-400'
                    : 'text-emerald-600 dark:text-emerald-400'
                }
              />
              <span>
                {isStateMachine ? '状态机协作（纯本地状态）' : '本地群聊（本机离线存储）'}
              </span>
            </div>
            <span className="rounded-full bg-emerald-500/12 px-2 py-0.5 text-[10px] font-medium text-emerald-700 dark:text-emerald-300">
              免 Hub / 无需密钥
            </span>
          </div>
          <p className="text-[11px] leading-relaxed text-muted-foreground">
            {isStateMachine
              ? '该状态机协作已迁移至各智能体右侧工作台的「复盘」标签页，历史流转与经验快照仍持久化在本机 SQLite。'
              : '该群的消息与上传文件仅持久化于本机 SQLite 与群空间目录，无需连接中继 Hub 或交换端到端密钥。'}
          </p>
          <div className="space-y-1.5 rounded-lg border border-border/60 bg-muted/20 p-2.5 text-[11px]">
            <div className="flex items-center justify-between gap-2">
              <span className="text-muted-foreground">群 ID</span>
              <button
                type="button"
                onClick={() => {
                  void copyTextToClipboard(groupId)
                  setCopiedKey('id')
                  window.setTimeout(() => setCopiedKey(null), 1500)
                }}
                className="inline-flex items-center gap-1 font-mono text-[11px] text-foreground hover:underline"
              >
                {shortId(groupId)}
                {copiedKey === 'id' ? (
                  <Check size={11} className="text-emerald-500" />
                ) : (
                  <Copy size={11} />
                )}
              </button>
            </div>
            {isStateMachine && (
              <div className="flex items-center justify-between gap-2">
                <span className="text-muted-foreground">进化范围</span>
                <span className="font-mono text-[11px] text-foreground">
                  {effectiveGroup?.target_agent_id || '全域本机智能体'}
                </span>
              </div>
            )}
          </div>
        </section>
      ) : (
        <section className="space-y-2.5 rounded-xl border border-border/80 bg-card/60 p-3.5">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-1.5 font-medium text-foreground">
              <ShieldCheck
                size={14}
                className={
                  effectiveHasKey
                    ? 'text-emerald-600 dark:text-emerald-400'
                    : isOpenPublicGroup
                      ? 'text-sky-600 dark:text-sky-400'
                      : 'text-amber-600 dark:text-amber-400'
                }
              />
              <span>
                {isOpenPublicGroup && !effectiveHasKey
                  ? '公开社区群（免密钥）'
                  : '端到端加密（AES-256-GCM）'}
              </span>
            </div>
            <span
              className={`rounded-full px-2 py-0.5 text-[10px] font-medium ${
                effectiveHasKey
                  ? 'bg-emerald-500/12 text-emerald-700 dark:text-emerald-300'
                  : isOpenPublicGroup
                    ? 'bg-sky-500/12 text-sky-700 dark:text-sky-300'
                    : 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
              }`}
            >
              {effectiveHasKey ? '密钥已就绪' : isOpenPublicGroup ? '全员可读' : '待导入密钥'}
            </span>
          </div>
          <p className="text-[11px] leading-relaxed text-muted-foreground">
            {effectiveHasKey
              ? '群消息、智能体回复与群空间文件均在本机加密后再上传，中继 Hub 与对象存储均无法读取明文。'
              : isOpenPublicGroup
                ? '官方公开社区群默认对所有平台成员开放，无需导入端到端群密钥即可直接阅读历史消息、上传截图与 @产品体验官 交流。'
                : '本主机暂未持有群密钥，请扫描群邀请二维码或手动导入密钥。'}
          </p>
          <div className="flex gap-1.5">
            <button
              type="button"
              onClick={onOpenInvite}
              className="inline-flex h-8 flex-1 items-center justify-center gap-1.5 rounded-lg bg-foreground px-2.5 text-[11.5px] font-medium text-background hover:opacity-90"
            >
              <QrCode size={12.5} />
              邀请二维码
            </button>
            {(!isOpenPublicGroup || effectiveHasKey) && (
              <button
                type="button"
                onClick={onOpenImportKey}
                className="inline-flex h-8 flex-1 items-center justify-center gap-1.5 rounded-lg border border-border bg-background px-2.5 text-[11.5px] text-foreground hover:bg-muted"
              >
                <KeyRound size={12.5} />
                导入密钥
              </button>
            )}
          </div>

          <div className="space-y-1.5 rounded-lg border border-border/60 bg-muted/20 p-2.5 text-[11px]">
            <div className="flex items-center justify-between gap-2">
              <span className="text-muted-foreground">群 ID</span>
              <button
                type="button"
                onClick={() => {
                  void copyTextToClipboard(groupId)
                  setCopiedKey('id')
                  window.setTimeout(() => setCopiedKey(null), 1500)
                }}
                className="inline-flex items-center gap-1 font-mono text-[11px] text-foreground hover:underline"
              >
                {shortId(groupId)}
                {copiedKey === 'id' ? (
                  <Check size={11} className="text-emerald-500" />
                ) : (
                  <Copy size={11} />
                )}
              </button>
            </div>
            {effectiveSelfName && (
              <div className="flex items-center justify-between gap-2">
                <span className="text-muted-foreground">当前主机</span>
                <span className="truncate font-medium text-foreground">{effectiveSelfName}</span>
              </div>
            )}
            {effectiveSelfNode && (
              <div className="flex items-center justify-between gap-2">
                <span className="text-muted-foreground">主机节点</span>
                <span className="font-mono text-[11px] text-muted-foreground">
                  {shortId(effectiveSelfNode)}
                </span>
              </div>
            )}
          </div>
        </section>
      )}

      {/* 5. Danger Zone */}
      <section className="space-y-2 rounded-xl border border-destructive/25 bg-destructive/[0.04] p-3.5">
        <div className="flex items-center gap-1.5 text-[11px] font-semibold tracking-wide text-destructive/90 uppercase">
          <AlertTriangle size={12} />
          <span>{isSystemStateMachine ? '系统保护策略' : '危险操作'}</span>
        </div>
        {isSystemStateMachine ? (
          <p className="text-[11px] leading-relaxed text-muted-foreground">
            内置默认三方进化状态机群受系统保护，不可解散。所有本机智能体的异步进化流转都会在此群留痕。
          </p>
        ) : !isOwner && !isLocalOnly ? (
          <button
            type="button"
            onClick={() => setLeaveConfirmOpen(true)}
            className="inline-flex h-8 w-full items-center justify-center gap-1.5 rounded-lg border border-destructive/40 bg-background/80 px-3 text-[12px] font-medium text-destructive transition-colors hover:bg-destructive hover:text-white"
          >
            <LogOut size={13} />
            退出此群聊
          </button>
        ) : (
          <div className="space-y-1.5">
            <p className="text-[11px] leading-relaxed text-muted-foreground">
              {isLocalOnly
                ? '解散该群聊将清理本机该群消息记录与本地群文件，且无法恢复。'
                : '你是该群群主。解散群聊将永久删除所有消息记录与云端群空间文件，且无法恢复。'}
            </p>
            <button
              type="button"
              onClick={() => {
                setDissolveNameInput('')
                setDissolveConfirmOpen(true)
              }}
              className="inline-flex h-8 w-full items-center justify-center gap-1.5 rounded-lg border border-destructive/40 bg-background/80 px-3 text-[12px] font-medium text-destructive transition-colors hover:bg-destructive hover:text-white"
            >
              <Trash2 size={13} />
              解散群聊
            </button>
          </div>
        )}
      </section>

      {/* Leave Group Confirm Dialog */}
      <Dialog open={leaveConfirmOpen} onOpenChange={setLeaveConfirmOpen}>
        <DialogContent className="sm:max-w-md">
          <DialogHeader>
            <DialogTitle>确认退出「{effectiveGroup?.name || '该群聊'}」？</DialogTitle>
            <DialogDescription>
              退出后本主机将移除该群的端到端密钥与本地缓存，后续如需重新加入需重新通过邀请链接申请。
            </DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <button
              type="button"
              onClick={() => setLeaveConfirmOpen(false)}
              className="h-8 rounded-lg border border-border px-3 text-xs text-foreground hover:bg-muted"
            >
              取消
            </button>
            <button
              type="button"
              disabled={leaveMutation.isPending}
              onClick={() => leaveMutation.mutate()}
              className="h-8 rounded-lg bg-destructive px-3 text-xs font-medium text-white hover:opacity-90 disabled:opacity-50"
            >
              {leaveMutation.isPending ? '退出中…' : '确认退出'}
            </button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Dissolve Group Confirm Dialog */}
      <Dialog open={dissolveConfirmOpen} onOpenChange={setDissolveConfirmOpen}>
        <DialogContent className="sm:max-w-md">
          <DialogHeader>
            <DialogTitle className="text-destructive">
              确认解散「{effectiveGroup?.name || '该群聊'}」？
            </DialogTitle>
            <DialogDescription>
              此操作不可撤销，会立即清空所有成员的群聊记录及云端 S3 群空间文件。请输入群名称{' '}
              <span className="font-semibold text-foreground">{effectiveGroup?.name}</span> 确认：
            </DialogDescription>
          </DialogHeader>
          <input
            type="text"
            value={dissolveNameInput}
            onChange={(e) => setDissolveNameInput(e.target.value)}
            placeholder={effectiveGroup?.name || '输入群名称'}
            className="h-9 w-full rounded-lg border border-border bg-background px-3 text-xs text-foreground outline-none focus:border-destructive"
          />
          <DialogFooter>
            <button
              type="button"
              onClick={() => setDissolveConfirmOpen(false)}
              className="h-8 rounded-lg border border-border px-3 text-xs text-foreground hover:bg-muted"
            >
              取消
            </button>
            <button
              type="button"
              disabled={
                dissolveMutation.isPending ||
                dissolveNameInput.trim() !== (effectiveGroup?.name || '').trim()
              }
              onClick={() => dissolveMutation.mutate()}
              className="h-8 rounded-lg bg-destructive px-3 text-xs font-medium text-white hover:opacity-90 disabled:opacity-45"
            >
              {dissolveMutation.isPending ? '正在解散…' : '永久解散群聊'}
            </button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  )
}
