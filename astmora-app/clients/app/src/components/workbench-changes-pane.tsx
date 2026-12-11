import { useQuery, useQueryClient } from '@tanstack/react-query'
import {
  AlertTriangle,
  Check,
  ChevronDown,
  ChevronRight,
  FileDiff,
  GitBranch,
  GitMerge,
  History,
  Loader2,
  RefreshCw,
  RotateCcw,
  Trash2,
} from 'lucide-react'
import { useState } from 'react'

import {
  discardWorktree,
  getCheckpointDiff,
  getWorktreeDiff,
  listCheckpointsState,
  listWorktrees,
  mergeWorktree,
  rewindCheckpoint,
  undoLastRewind,
  type CheckpointSummary,
  type GitDiffFile,
  type WorktreeRecord,
} from '@/api'
import { DiffBlock } from '@/components/diff-view'
import { gitDiffFileToLines } from '@/lib/git-diff'

export type ChangesSection = 'worktrees' | 'checkpoints'

function shortStamp(iso: string) {
  const date = new Date(iso)
  if (Number.isNaN(date.getTime())) return ''
  return date.toLocaleString('zh-CN', {
    month: 'numeric',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
    hour12: false,
  })
}

function worktreeStatusLabel(status: WorktreeRecord['status']) {
  if (status === 'active') return '运行中'
  if (status === 'ready_for_review') return '待审阅'
  if (status === 'merged') return '已合并'
  return '已丢弃'
}

function worktreeStatusClass(status: WorktreeRecord['status']) {
  if (status === 'active') return 'bg-brand/15 text-brand-bright'
  if (status === 'ready_for_review') {
    return 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
  }
  return 'bg-muted text-muted-foreground'
}

function DiffFilesList({
  files,
  loading,
  error,
  emptyText,
}: {
  files?: GitDiffFile[]
  loading?: boolean
  error?: string
  emptyText: string
}) {
  if (loading) {
    return (
      <div className="flex items-center gap-1.5 py-2 text-[11px] text-muted-foreground">
        <Loader2 size={12} className="animate-spin" />
        <span>正在读取差异…</span>
      </div>
    )
  }
  if (error) {
    return <p className="py-1 text-[11px] text-destructive">{error}</p>
  }
  if (!files || files.length === 0) {
    return <p className="py-1 text-[11px] text-muted-foreground">{emptyText}</p>
  }
  return (
    <div className="space-y-2 pt-1">
      {files.map((file) => {
        const rendered = gitDiffFileToLines(file)
        return (
          <div key={file.path} className="space-y-1">
            <DiffBlock path={file.path} lines={rendered.lines} />
            {rendered.truncated ? (
              <p className="px-1 text-[10.5px] text-muted-foreground">
                该文件差异较长，已截断展示前 400 行。
              </p>
            ) : null}
          </div>
        )
      })}
    </div>
  )
}

export function WorkbenchChangesPane({
  agentId,
  sessionId,
  visible,
  section = 'worktrees',
  onSectionChange,
  onRewound,
  onWorktreesChanged,
}: {
  agentId: string
  sessionId: string
  visible: boolean
  section?: ChangesSection
  onSectionChange?: (next: ChangesSection) => void
  onRewound?: () => void
  onWorktreesChanged?: () => void
}) {
  const queryClient = useQueryClient()
  const [localSection, setLocalSection] = useState<ChangesSection>(section)
  const activeSection = onSectionChange ? section : localSection
  const setSection = (next: ChangesSection) => {
    setLocalSection(next)
    onSectionChange?.(next)
  }

  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')
  const [busyKey, setBusyKey] = useState('')

  const [expandedWtId, setExpandedWtId] = useState('')
  const [wtDiffs, setWtDiffs] = useState<Record<string, GitDiffFile[]>>({})
  const [wtDiffLoading, setWtDiffLoading] = useState('')
  const [wtDiffError, setWtDiffError] = useState<Record<string, string>>({})
  const [confirmDiscardId, setConfirmDiscardId] = useState('')

  const [expandedCpId, setExpandedCpId] = useState('')
  const [cpDiffs, setCpDiffs] = useState<Record<string, GitDiffFile[]>>({})
  const [cpDiffLoading, setCpDiffLoading] = useState('')
  const [cpDiffError, setCpDiffError] = useState<Record<string, string>>({})
  const [confirmRewindId, setConfirmRewindId] = useState('')

  const worktreesQuery = useQuery({
    queryKey: ['worktrees', agentId],
    queryFn: () => listWorktrees(agentId),
    enabled: Boolean(agentId) && visible,
    staleTime: 8_000,
  })

  const checkpointsQuery = useQuery({
    queryKey: ['checkpoints', agentId, sessionId],
    queryFn: () => listCheckpointsState(agentId, sessionId),
    enabled: Boolean(agentId && sessionId) && visible,
    staleTime: 8_000,
  })

  const worktrees = worktreesQuery.data ?? []
  const openWorktreesCount = worktrees.filter(
    (w) => w.status === 'active' || w.status === 'ready_for_review',
  ).length
  const checkpoints = checkpointsQuery.data?.checkpoints ?? []
  const rewindUndo = checkpointsQuery.data?.rewindUndo ?? null

  async function refreshAll() {
    setError('')
    await Promise.all([worktreesQuery.refetch(), checkpointsQuery.refetch()])
  }

  async function toggleWorktreeDiff(wt: WorktreeRecord) {
    if (expandedWtId === wt.id) {
      setExpandedWtId('')
      return
    }
    setExpandedWtId(wt.id)
    if (wtDiffs[wt.id] || (wt.status !== 'active' && wt.status !== 'ready_for_review')) {
      return
    }
    setWtDiffLoading(wt.id)
    setWtDiffError((curr) => ({ ...curr, [wt.id]: '' }))
    try {
      const res = await getWorktreeDiff(wt.id)
      setWtDiffs((curr) => ({ ...curr, [wt.id]: res.files }))
    } catch (caught) {
      const msg = caught instanceof Error ? caught.message : '读取 Worktree 差异失败'
      setWtDiffError((curr) => ({ ...curr, [wt.id]: msg }))
    } finally {
      setWtDiffLoading((curr) => (curr === wt.id ? '' : curr))
    }
  }

  async function handleMergeWorktree(wt: WorktreeRecord, squash: boolean) {
    setBusyKey(`merge:${wt.id}`)
    setError('')
    setNotice('')
    try {
      const res = await mergeWorktree(wt.id, squash)
      setNotice(res.summary || `已合并 ${wt.branch}`)
      setExpandedWtId('')
      setConfirmDiscardId('')
      await queryClient.invalidateQueries({ queryKey: ['worktrees'] })
      onWorktreesChanged?.()
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : '合并 Worktree 失败')
    } finally {
      setBusyKey('')
    }
  }

  async function handleDiscardWorktree(wt: WorktreeRecord, force: boolean) {
    setBusyKey(`discard:${wt.id}`)
    setError('')
    setNotice('')
    try {
      const res = await discardWorktree(wt.id, force)
      setConfirmDiscardId('')
      setExpandedWtId('')
      setNotice(
        res.snapshot_patch
          ? `已丢弃 Worktree ${wt.id}，恢复补丁已保存至 ${res.snapshot_patch}`
          : `已清理 Worktree ${wt.id}`,
      )
      await queryClient.invalidateQueries({ queryKey: ['worktrees'] })
      onWorktreesChanged?.()
    } catch (caught) {
      const msg = caught instanceof Error ? caught.message : '丢弃 Worktree 失败'
      if (!force && (msg.includes('force') || msg.includes('未合并'))) {
        setConfirmDiscardId(wt.id)
      } else {
        setError(msg)
      }
    } finally {
      setBusyKey('')
    }
  }

  async function toggleCheckpointDiff(cp: CheckpointSummary) {
    if (expandedCpId === cp.id) {
      setExpandedCpId('')
      return
    }
    setExpandedCpId(cp.id)
    if (cpDiffs[cp.id]) return
    setCpDiffLoading(cp.id)
    setCpDiffError((curr) => ({ ...curr, [cp.id]: '' }))
    try {
      const res = await getCheckpointDiff(agentId, cp.id, sessionId)
      setCpDiffs((curr) => ({ ...curr, [cp.id]: res.files }))
    } catch (caught) {
      const msg = caught instanceof Error ? caught.message : '读取快照差异失败'
      setCpDiffError((curr) => ({ ...curr, [cp.id]: msg }))
    } finally {
      setCpDiffLoading((curr) => (curr === cp.id ? '' : curr))
    }
  }

  async function handleRewind(cp: CheckpointSummary, rewindConversation: boolean) {
    setBusyKey(`rewind:${cp.id}`)
    setError('')
    setNotice('')
    try {
      const report = await rewindCheckpoint(agentId, {
        sessionId,
        checkpointId: cp.id,
        rewindConversation,
      })
      setConfirmRewindId('')
      setExpandedCpId('')
      setNotice(
        `已回滚 ${report.rolled_back_checkpoints} 个回合：恢复 ${report.restored_files.length} 个文件` +
          (report.deleted_files.length > 0
            ? `，删除 ${report.deleted_files.length} 个新建文件`
            : '') +
          (report.chat_rewound ? '（对话已同步退回）' : '') +
          (report.undo_available ? ' · 已自动保留回滚前备份' : ''),
      )
      await queryClient.invalidateQueries({ queryKey: ['checkpoints', agentId, sessionId] })
      onRewound?.()
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : '回滚快照失败')
    } finally {
      setBusyKey('')
    }
  }

  async function handleUndoRewind() {
    setBusyKey('undo-rewind')
    setError('')
    setNotice('')
    try {
      const report = await undoLastRewind(agentId, sessionId)
      const restoredLabel = `还原 ${report.restored_files.length} 个文件`
      const deletedLabel =
        report.deleted_files.length > 0 ? `，清理 ${report.deleted_files.length} 个文件` : ''
      setNotice(
        `已恢复回滚前的文件改动：${restoredLabel}${deletedLabel}，恢复 ${report.restored_checkpoints} 个回合快照`,
      )
      await queryClient.invalidateQueries({ queryKey: ['checkpoints', agentId, sessionId] })
      onRewound?.()
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : '恢复回滚前文件失败')
    } finally {
      setBusyKey('')
    }
  }

  const refreshing = worktreesQuery.isFetching || checkpointsQuery.isFetching

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex items-center justify-between gap-2 border-b border-border/70 px-2.5 py-2">
        <div className="inline-flex rounded-md border border-border-accent p-0.5 text-[11px]">
          <button
            type="button"
            onClick={() => setSection('worktrees')}
            className={`inline-flex items-center gap-1 rounded px-2 py-0.5 transition-colors ${
              activeSection === 'worktrees'
                ? 'bg-muted font-medium text-foreground'
                : 'text-muted-foreground hover:text-foreground'
            }`}
          >
            <GitBranch size={11.5} />
            <span>Worktree</span>
            {openWorktreesCount > 0 ? (
              <span className="rounded bg-background/80 px-1 font-mono text-[10px] tabular-nums">
                {openWorktreesCount}
              </span>
            ) : null}
          </button>
          <button
            type="button"
            onClick={() => setSection('checkpoints')}
            className={`inline-flex items-center gap-1 rounded px-2 py-0.5 transition-colors ${
              activeSection === 'checkpoints'
                ? 'bg-muted font-medium text-foreground'
                : 'text-muted-foreground hover:text-foreground'
            }`}
          >
            <History size={11.5} />
            <span>回合快照</span>
            {checkpoints.length > 0 ? (
              <span className="rounded bg-background/80 px-1 font-mono text-[10px] tabular-nums">
                {checkpoints.length}
              </span>
            ) : null}
          </button>
        </div>

        <button
          type="button"
          aria-label="刷新变更列表"
          onClick={() => void refreshAll()}
          disabled={refreshing}
          className="inline-flex size-6 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-40"
        >
          <RefreshCw size={12.5} className={refreshing ? 'animate-spin' : ''} />
        </button>
      </div>

      {notice && (
        <div className="mx-2.5 mt-2 flex items-start gap-1.5 rounded-lg border border-border bg-card px-2.5 py-1.5 text-[11px] text-foreground">
          <Check size={12.5} className="mt-0.5 shrink-0 text-status-online" />
          <span className="min-w-0 flex-1 break-words">{notice}</span>
        </div>
      )}
      {error && (
        <div className="mx-2.5 mt-2 flex items-start gap-1.5 rounded-lg border border-destructive/35 bg-destructive/10 px-2.5 py-1.5 text-[11px] text-destructive">
          <AlertTriangle size={12.5} className="mt-0.5 shrink-0" />
          <span className="min-w-0 flex-1 break-words">{error}</span>
        </div>
      )}

      <div className="min-h-0 flex-1 space-y-2 overflow-y-auto px-2.5 py-2.5">
        {activeSection === 'worktrees' ? (
          worktreesQuery.isLoading ? (
            <div className="flex items-center gap-1.5 px-1 py-4 text-xs text-muted-foreground">
              <Loader2 size={13} className="animate-spin" />
              <span>正在加载 Worktree…</span>
            </div>
          ) : worktrees.length === 0 ? (
            <div className="rounded-lg border border-dashed border-border p-3 text-xs leading-5 text-muted-foreground">
              <p className="font-medium text-foreground/90">暂无隔离 Git Worktree</p>
              <p className="mt-1">
                新建对话窗口时勾选「在隔离 Git Worktree 分支中运行」，或派发带{' '}
                <code className="rounded bg-muted px-1 font-mono text-[11px]">worktree: true</code>{' '}
                的并行 Fork 任务，完成后可在此直接审阅 Diff 并一键 Squash 合并回主分支。
              </p>
            </div>
          ) : (
            worktrees.map((wt) => {
              const expanded = expandedWtId === wt.id
              const actionable = wt.status === 'active' || wt.status === 'ready_for_review'
              const discardingConfirm = confirmDiscardId === wt.id
              const isBusy = busyKey === `merge:${wt.id}` || busyKey === `discard:${wt.id}`
              return (
                <div
                  key={wt.id}
                  className="overflow-hidden rounded-lg border border-border bg-card"
                >
                  <button
                    type="button"
                    onClick={() => void toggleWorktreeDiff(wt)}
                    className="flex w-full items-start gap-1.5 px-2.5 py-2 text-left transition-colors hover:bg-muted/50"
                  >
                    {expanded ? (
                      <ChevronDown size={13} className="mt-0.5 shrink-0 text-muted-foreground" />
                    ) : (
                      <ChevronRight size={13} className="mt-0.5 shrink-0 text-muted-foreground" />
                    )}
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-1.5">
                        <span className="truncate font-mono text-[11.5px] font-medium text-foreground">
                          {wt.branch}
                        </span>
                        <span
                          className={`rounded px-1.5 py-0.2 text-[10px] ${worktreeStatusClass(wt.status)}`}
                        >
                          {worktreeStatusLabel(wt.status)}
                        </span>
                      </div>
                      {wt.goal ? (
                        <p className="mt-0.5 line-clamp-2 text-[11px] text-muted-foreground">
                          {wt.goal}
                        </p>
                      ) : null}
                      <div className="mt-1 flex flex-wrap items-center gap-2 font-mono text-[10.5px] text-muted-foreground tabular-nums">
                        <span>{wt.changed_files.length} 个文件</span>
                        {wt.additions > 0 ? (
                          <span className="text-[#1a7f37] dark:text-[#7ee787]">
                            +{wt.additions}
                          </span>
                        ) : null}
                        {wt.deletions > 0 ? (
                          <span className="text-[#cf222e] dark:text-[#ffa198]">
                            -{wt.deletions}
                          </span>
                        ) : null}
                        <span className="ms-auto font-sans">{shortStamp(wt.updated_at)}</span>
                      </div>
                    </div>
                  </button>

                  {actionable && (
                    <div className="flex flex-wrap items-center gap-1.5 border-t border-border/60 bg-muted/25 px-2.5 py-1.5">
                      <button
                        type="button"
                        disabled={isBusy}
                        onClick={() => void handleMergeWorktree(wt, true)}
                        className="inline-flex h-6 items-center gap-1 rounded bg-foreground px-2 text-[11px] font-medium text-background hover:opacity-90 disabled:opacity-40"
                      >
                        <GitMerge size={11} />
                        <span>Squash 合并</span>
                      </button>
                      <button
                        type="button"
                        disabled={isBusy}
                        onClick={() => void handleMergeWorktree(wt, false)}
                        className="inline-flex h-6 items-center gap-1 rounded border border-border-accent px-2 text-[11px] text-foreground hover:bg-muted disabled:opacity-40"
                      >
                        <span>普通合并</span>
                      </button>
                      <button
                        type="button"
                        disabled={isBusy}
                        onClick={() => void handleDiscardWorktree(wt, false)}
                        className="ms-auto inline-flex h-6 items-center gap-1 rounded border border-border-accent px-2 text-[11px] text-muted-foreground hover:border-destructive/40 hover:text-destructive disabled:opacity-40"
                      >
                        <Trash2 size={11} />
                        <span>丢弃</span>
                      </button>
                    </div>
                  )}

                  {discardingConfirm && (
                    <div className="space-y-1.5 border-t border-destructive/30 bg-destructive/5 px-2.5 py-2 text-[11px]">
                      <p className="text-destructive">
                        该 Worktree 含有未合并改动；强制丢弃前会自动备份完整{' '}
                        <code className="font-mono">.patch</code> 快照至{' '}
                        <code className="font-mono">worktree-snapshots/</code>。
                      </p>
                      <div className="flex items-center gap-1.5">
                        <button
                          type="button"
                          disabled={isBusy}
                          onClick={() => void handleDiscardWorktree(wt, true)}
                          className="inline-flex h-6 items-center rounded bg-destructive px-2 text-[11px] font-medium text-destructive-foreground hover:opacity-90 disabled:opacity-40"
                        >
                          确认强制丢弃
                        </button>
                        <button
                          type="button"
                          disabled={isBusy}
                          onClick={() => setConfirmDiscardId('')}
                          className="inline-flex h-6 items-center rounded border border-border-accent px-2 text-[11px] text-foreground hover:bg-muted"
                        >
                          取消
                        </button>
                      </div>
                    </div>
                  )}

                  {expanded && (
                    <div className="border-t border-border/60 bg-background/50 px-2 py-2">
                      {actionable ? (
                        <DiffFilesList
                          files={wtDiffs[wt.id]}
                          loading={wtDiffLoading === wt.id}
                          error={wtDiffError[wt.id]}
                          emptyText="该 Worktree 暂无相对基线的新增改动。"
                        />
                      ) : (
                        <p className="px-1 text-[11px] text-muted-foreground">
                          Worktree 状态为「{worktreeStatusLabel(wt.status)}」，共涉及{' '}
                          {wt.changed_files.length} 个文件。
                        </p>
                      )}
                    </div>
                  )}
                </div>
              )
            })
          )
        ) : checkpointsQuery.isLoading ? (
          <div className="flex items-center gap-1.5 px-1 py-4 text-xs text-muted-foreground">
            <Loader2 size={13} className="animate-spin" />
            <span>正在加载回合快照…</span>
          </div>
        ) : (
          <>
            {rewindUndo && (
              <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border-accent bg-card px-2.5 py-2 text-[11px]">
                <div className="min-w-0 flex-1">
                  <p className="font-medium text-foreground">
                    上次已回滚，已自动保留回滚前备份
                  </p>
                  <p className="mt-0.5 text-[10.5px] text-muted-foreground tabular-nums">
                    涉及 {rewindUndo.file_count} 个文件 · {rewindUndo.checkpoint_count} 个回合快照
                  </p>
                </div>
                <button
                  type="button"
                  disabled={busyKey === 'undo-rewind'}
                  onClick={() => void handleUndoRewind()}
                  className="inline-flex h-6 shrink-0 items-center gap-1 rounded border border-border-accent bg-secondary/70 px-2 text-[11px] font-medium text-foreground transition-colors hover:bg-muted disabled:opacity-40"
                >
                  <RotateCcw size={11} />
                  <span>{busyKey === 'undo-rewind' ? '正在恢复…' : '恢复回滚前文件'}</span>
                </button>
              </div>
            )}
            {checkpoints.length === 0 ? (
              <div className="rounded-lg border border-dashed border-border p-3 text-xs leading-5 text-muted-foreground">
                <p className="font-medium text-foreground/90">当前窗口暂无回合文件快照</p>
                <p className="mt-1">
                  当智能体使用文件编辑或终端改动代码并完成回合后，每轮会自动记录前后差异快照，支持在此审阅 Diff 并一键回滚文件。
                </p>
              </div>
            ) : (
              checkpoints.map((cp) => {
            const expanded = expandedCpId === cp.id
            const confirming = confirmRewindId === cp.id
            const isBusy = busyKey === `rewind:${cp.id}`
            return (
              <div
                key={cp.id}
                className="overflow-hidden rounded-lg border border-border bg-card"
              >
                <button
                  type="button"
                  onClick={() => void toggleCheckpointDiff(cp)}
                  className="flex w-full items-start gap-1.5 px-2.5 py-2 text-left transition-colors hover:bg-muted/50"
                >
                  {expanded ? (
                    <ChevronDown size={13} className="mt-0.5 shrink-0 text-muted-foreground" />
                  ) : (
                    <ChevronRight size={13} className="mt-0.5 shrink-0 text-muted-foreground" />
                  )}
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-1.5">
                      <span className="truncate text-xs font-medium text-foreground">
                        {cp.user_prompt || '代码修改回合'}
                      </span>
                      <span className="shrink-0 rounded bg-muted px-1.5 py-0.2 font-mono text-[10px] text-muted-foreground">
                        {cp.engine || 'api'}
                      </span>
                    </div>
                    <div className="mt-1 flex items-center gap-2 text-[10.5px] text-muted-foreground">
                      <span className="inline-flex items-center gap-1 tabular-nums">
                        <FileDiff size={11} />
                        {cp.file_paths.length} 个文件
                      </span>
                      <span className="ms-auto tabular-nums">{shortStamp(cp.created_at)}</span>
                    </div>
                  </div>
                </button>

                <div className="flex items-center justify-end border-t border-border/60 bg-muted/25 px-2.5 py-1.5">
                  <button
                    type="button"
                    disabled={isBusy}
                    onClick={() =>
                      setConfirmRewindId((curr) => (curr === cp.id ? '' : cp.id))
                    }
                    className="inline-flex h-6 items-center gap-1 rounded border border-border-accent px-2 text-[11px] text-foreground hover:bg-muted disabled:opacity-40"
                  >
                    <RotateCcw size={11} />
                    <span>回滚到此轮之前</span>
                  </button>
                </div>

                {confirming && (
                  <div className="space-y-1.5 border-t border-amber-500/30 bg-amber-500/10 px-2.5 py-2 text-[11px]">
                    <p className="text-foreground">
                      将恢复此回合及之后所有修改过的文件（新建文件会被删除）：
                    </p>
                    <div className="flex flex-wrap items-center gap-1.5">
                      <button
                        type="button"
                        disabled={isBusy}
                        onClick={() => void handleRewind(cp, false)}
                        className="inline-flex h-6 items-center rounded bg-foreground px-2 text-[11px] font-medium text-background hover:opacity-90 disabled:opacity-40"
                      >
                        仅恢复文件
                      </button>
                      <button
                        type="button"
                        disabled={isBusy}
                        onClick={() => void handleRewind(cp, true)}
                        className="inline-flex h-6 items-center rounded border border-border-accent px-2 text-[11px] text-foreground hover:bg-muted disabled:opacity-40"
                      >
                        文件 + 对话回退
                      </button>
                      <button
                        type="button"
                        disabled={isBusy}
                        onClick={() => setConfirmRewindId('')}
                        className="inline-flex h-6 items-center rounded px-2 text-[11px] text-muted-foreground hover:text-foreground"
                      >
                        取消
                      </button>
                    </div>
                  </div>
                )}

                {expanded && (
                  <div className="border-t border-border/60 bg-background/50 px-2 py-2">
                    <DiffFilesList
                      files={cpDiffs[cp.id]}
                      loading={cpDiffLoading === cp.id}
                      error={cpDiffError[cp.id]}
                      emptyText={
                        cp.file_paths.length > 0
                          ? `涉及文件：${cp.file_paths.join(', ')}`
                          : '该快照无文件差异记录。'
                      }
                    />
                  </div>
                )}
              </div>
            )
              })
            )}
          </>
        )}
      </div>
    </div>
  )
}
