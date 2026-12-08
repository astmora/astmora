import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import {
  ArrowLeft,
  Check,
  ExternalLink,
  Link2,
  Loader2,
  Maximize2,
  MessageSquare,
  Minimize2,
  MoreHorizontal,
  Plus,
  RefreshCw,
  X,
} from 'lucide-react'
import {
  useCallback,
  useEffect,
  useMemo,
  useState,
  type MouseEvent as ReactMouseEvent,
} from 'react'

import {
  createGroup,
  effectiveGroupKind,
  listAgents,
  listGroups,
  makeGroupAgentParam,
  type GroupKind,
} from '@/api'
import { GroupChatPane } from '@/components/group-chat-pane'
import { shouldSuspendChatDock } from '@/lib/project-chat-dock'
import {
  updateProjectApi,
  type ProjectChatDraftRef,
  type ProjectRecord,
} from '@/lib/project-api'

export function ProjectGroupChatDock({
  project,
  routeProjectId,
  open,
  width,
  wideMode,
  onChangeWidth,
  onToggleWide,
  onClose,
  draftRefItem,
  onClearDraftRef,
  onOpenTask: _onOpenTask,
  onOpenTestView: _onOpenTestView,
  onProjectUpdated,
}: {
  project: ProjectRecord
  /** 路由层真源 projectId；snapshot 未跟上（project.id !== routeProjectId）时挂起旧群渲染（工单 #79）。 */
  routeProjectId?: string | null
  open: boolean
  width: number
  wideMode: boolean
  onChangeWidth: (nextWidth: number) => void
  onToggleWide: () => void
  onClose: () => void
  draftRefItem: ProjectChatDraftRef | null
  onClearDraftRef: () => void
  onOpenTask: (taskId: string) => void
  onOpenTestView: () => void
  onProjectUpdated: () => void
}) {
  const qc = useQueryClient()
  const navigate = useNavigate()

  const groupId = project.chat_group_id?.trim() || ''

  // Binding / creation state
  const [rebindMode, setRebindMode] = useState(false)
  const [selectedExistingGroupId, setSelectedExistingGroupId] = useState('')
  const [newGroupName, setNewGroupName] = useState('')
  const [newGroupKind, setNewGroupKind] = useState<GroupKind>('local_chat')
  const [checkedAgentIds, setCheckedAgentIds] = useState<Set<string>>(() => new Set())
  const [bindBusy, setBindBusy] = useState(false)
  const [bindErr, setBindErr] = useState('')
  const [menuOpen, setMenuOpen] = useState(false)

  const groupsQuery = useQuery({
    queryKey: ['groups'],
    queryFn: () => listGroups('mine'),
    enabled: open,
    staleTime: 10_000,
    refetchInterval: open ? 15_000 : false,
  })

  const needsSetup = !groupId || rebindMode

  const allAgentsQuery = useQuery({
    queryKey: ['agents'],
    queryFn: listAgents,
    enabled: open && needsSetup,
    staleTime: 20_000,
  })

  const groupObj = useMemo(
    () => (groupsQuery.data?.groups ?? []).find((g) => g.id === groupId) ?? null,
    [groupId, groupsQuery.data?.groups],
  )

  useEffect(() => {
    if (!open) return
    setNewGroupName(`${project.name} 项目群`)
    const initSet = new Set<string>()
    if (project.owner_agent_id) initSet.add(project.owner_agent_id)
    if (project.reviewer_agent_id) initSet.add(project.reviewer_agent_id)
    setCheckedAgentIds(initSet)
    setBindErr('')
  }, [open, project.id, project.name, project.owner_agent_id, project.reviewer_agent_id])

  const allAgents = allAgentsQuery.data ?? []

  const bindableGroups = useMemo(() => {
    const raw = (groupsQuery.data?.groups ?? []).filter(
      (g) => effectiveGroupKind(g) !== 'state_machine',
    )
    const projLower = project.name.toLowerCase()
    return [...raw].sort((a, b) => {
      const aMatch =
        a.name.toLowerCase().includes(projLower) ||
        (projLower === 'nabe' && a.name.includes('纳贝'))
      const bMatch =
        b.name.toLowerCase().includes(projLower) ||
        (projLower === 'nabe' && b.name.includes('纳贝'))
      if (aMatch !== bMatch) return aMatch ? -1 : 1
      return b.updated_at.localeCompare(a.updated_at)
    })
  }, [groupsQuery.data?.groups, project.name])

  // Resize drag handler on desktop left border
  const startResize = useCallback(
    (e: ReactMouseEvent<HTMLDivElement>) => {
      e.preventDefault()
      const startX = e.clientX
      const startW = width
      const onMove = (mv: MouseEvent) => {
        const delta = startX - mv.clientX
        const next = Math.max(320, Math.min(640, startW + delta))
        onChangeWidth(next)
      }
      const onUp = () => {
        window.removeEventListener('mousemove', onMove)
        window.removeEventListener('mouseup', onUp)
      }
      window.addEventListener('mousemove', onMove)
      window.addEventListener('mouseup', onUp)
    },
    [onChangeWidth, width],
  )

  const handleBindExisting = async (targetGroupId: string) => {
    if (!targetGroupId) return
    setBindBusy(true)
    setBindErr('')
    try {
      await updateProjectApi(project.id, { chat_group_id: targetGroupId })
      setRebindMode(false)
      onProjectUpdated()
    } catch (e) {
      setBindErr(e instanceof Error ? e.message : '绑定群聊失败')
    } finally {
      setBindBusy(false)
    }
  }

  const handleCreateAndBind = async () => {
    if (!newGroupName.trim()) {
      setBindErr('请输入项目群名称')
      return
    }
    setBindBusy(true)
    setBindErr('')
    try {
      const created = await createGroup({
        name: newGroupName.trim(),
        description: `项目「${project.name}」专属协同群`,
        groupKind: newGroupKind,
        initialAgentIds: Array.from(checkedAgentIds),
      })
      await updateProjectApi(project.id, { chat_group_id: created.id })
      void qc.invalidateQueries({ queryKey: ['groups'] })
      setRebindMode(false)
      onProjectUpdated()
    } catch (e) {
      setBindErr(e instanceof Error ? e.message : '创建并绑定项目群失败')
    } finally {
      setBindBusy(false)
    }
  }

  const draftRefAttachment = useMemo(() => {
    if (!draftRefItem) return null
    const headerLine =
      draftRefItem.kind === 'task'
        ? `[#任务 ${draftRefItem.id} | ${draftRefItem.title}]`
        : `[#用例 ${draftRefItem.code || draftRefItem.id} | ${draftRefItem.title}]`
    const label = `引用${draftRefItem.kind === 'task' ? '任务' : `用例 ${draftRefItem.code ?? ''}`}：${draftRefItem.title}`
    return {
      label,
      headerLine,
      extraPayload: {
        project_id: project.id,
        project_name: project.name,
        project_ref: {
          kind: draftRefItem.kind,
          id: draftRefItem.id,
          code: draftRefItem.code,
          title: draftRefItem.title,
        },
      },
      onClear: onClearDraftRef,
    }
  }, [draftRefItem, onClearDraftRef, project.id, project.name])

  if (!open) return null

  // 跨项目切换窗口期：project prop 仍是旧项目（snapshot 未 refetch 完成前），
  // 挂起一切旧群内容渲染，只出骨架，绝不渲染旧项目的群聊/成员/标题。
  const stale = shouldSuspendChatDock(project, routeProjectId)

  if (stale) {
    return (
      <aside
        data-testid="group-chat-dock"
        data-dock-project-id={project.id}
        data-dock-stale="true"
        style={{ width: wideMode ? '52vw' : `${width}px` }}
        className="fixed inset-0 z-40 flex flex-col border-s border-border bg-panel/95 backdrop-blur-md md:relative md:inset-auto md:z-10 md:max-w-[65vw] md:min-w-[320px] md:shrink-0"
      >
        {!wideMode && (
          <div
            onMouseDown={startResize}
            title="左右拖拽调整项目群宽度"
            className="absolute inset-y-0 -left-1 z-20 hidden w-2 cursor-col-resize transition-colors hover:bg-primary/40 md:block"
          />
        )}
        <div className="flex h-11 shrink-0 items-center gap-1.5 border-b border-border bg-card/60 px-3 text-xs">
          <MessageSquare size={14} className="shrink-0 text-primary" />
          <span className="truncate font-semibold text-foreground">正在切换项目群…</span>
          <button
            type="button"
            onClick={onClose}
            title="收起项目群 (Ctrl/⌘ + J)"
            className="ms-auto inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-accent hover:text-foreground md:inline-flex"
          >
            <X size={14} />
          </button>
        </div>
        <div className="flex flex-1 items-center justify-center gap-2 text-xs text-muted-foreground">
          <Loader2 size={14} className="animate-spin" />
          <span>正在加载当前项目的项目群…</span>
        </div>
      </aside>
    )
  }

  const dockHeaderActions = (
    <div className="flex shrink-0 items-center gap-0.5">
      <div className="relative">
        <button
          type="button"
          onClick={() => setMenuOpen((v) => !v)}
          title="更多项目群操作"
          className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground"
        >
          <MoreHorizontal size={14} />
        </button>
        {menuOpen && (
          <>
            <div className="fixed inset-0 z-30" onClick={() => setMenuOpen(false)} />
            <div className="absolute right-0 top-8 z-40 w-44 rounded-xl border border-border-accent bg-popover p-1 text-xs shadow-xl">
              <button
                type="button"
                onClick={() => {
                  setMenuOpen(false)
                  void navigate({
                    to: '/',
                    search: { agent: makeGroupAgentParam(groupId), window: '' },
                  })
                }}
                className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left hover:bg-accent"
              >
                <ExternalLink size={12.5} />
                <span>在完整消息页打开</span>
              </button>
              <button
                type="button"
                onClick={() => {
                  setMenuOpen(false)
                  setRebindMode(true)
                }}
                className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left hover:bg-accent"
              >
                <RefreshCw size={12.5} />
                <span>切换 / 新建绑定群</span>
              </button>
              <button
                type="button"
                onClick={async () => {
                  setMenuOpen(false)
                  await updateProjectApi(project.id, { chat_group_id: '' })
                  onProjectUpdated()
                }}
                className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-destructive hover:bg-destructive/15"
              >
                <X size={12.5} />
                <span>解绑当前群聊</span>
              </button>
            </div>
          </>
        )}
      </div>

      <button
        type="button"
        onClick={onToggleWide}
        title={wideMode ? '恢复标准侧栏宽度' : '拓宽阅读区域'}
        className="hidden size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground md:inline-flex"
      >
        {wideMode ? <Minimize2 size={13.5} /> : <Maximize2 size={13.5} />}
      </button>

      <button
        type="button"
        onClick={onClose}
        title="收起项目群 (Ctrl/⌘ + J)"
        className="hidden size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground md:inline-flex"
      >
        <X size={14} />
      </button>
    </div>
  )

  return (
    <aside
      data-testid="group-chat-dock"
      data-dock-project-id={project.id}
      data-dock-stale="false"
      style={{ width: wideMode ? '52vw' : `${width}px` }}
      className="fixed inset-0 z-40 flex flex-col border-s border-border bg-panel/95 backdrop-blur-md md:relative md:inset-auto md:z-10 md:max-w-[65vw] md:min-w-[320px] md:shrink-0"
    >
      {/* Desktop Left Drag Handle */}
      {!wideMode && (
        <div
          onMouseDown={startResize}
          title="左右拖拽调整项目群宽度"
          className="absolute inset-y-0 -left-1 z-20 hidden w-2 cursor-col-resize transition-colors hover:bg-primary/40 md:block"
        />
      )}

      {needsSetup ? (
        <>
          <div className="flex h-11 shrink-0 items-center justify-between gap-2 border-b border-border bg-card/60 px-3 text-xs">
            <div className="flex min-w-0 items-center gap-1.5">
              <button
                type="button"
                onClick={onClose}
                className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-accent md:hidden"
                title="返回项目视图"
              >
                <ArrowLeft size={15} />
              </button>
              <MessageSquare size={14} className="shrink-0 text-primary" />
              <span className="truncate font-semibold text-foreground">
                {`${project.name} · 项目群配置`}
              </span>
            </div>
            <div className="flex shrink-0 items-center gap-1">
              <button
                type="button"
                onClick={onToggleWide}
                title={wideMode ? '恢复标准侧栏宽度' : '拓宽阅读区域'}
                className="hidden size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-accent hover:text-foreground md:inline-flex"
              >
                {wideMode ? <Minimize2 size={13.5} /> : <Maximize2 size={13.5} />}
              </button>
              <button
                type="button"
                onClick={onClose}
                title="收起项目群 (Ctrl/⌘ + J)"
                className="hidden size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-accent hover:text-foreground md:inline-flex"
              >
                <X size={14} />
              </button>
            </div>
          </div>

          <div className="flex-1 space-y-4 overflow-y-auto p-4 text-xs">
            {rebindMode && groupId && (
              <button
                type="button"
                onClick={() => setRebindMode(false)}
                className="inline-flex items-center gap-1 text-muted-foreground hover:text-foreground"
              >
                <ArrowLeft size={12} />
                <span>返回当前项目群</span>
              </button>
            )}

            {bindErr && (
              <div className="rounded-lg border border-destructive/40 bg-destructive/15 px-3 py-2 text-destructive">
                {bindErr}
              </div>
            )}

            {/* Option A: Bind an existing group */}
            {bindableGroups.length > 0 && (
              <div className="space-y-2.5 rounded-xl border border-border bg-card/60 p-3.5">
                <div className="font-semibold text-foreground">方案一：直接绑定已有群聊</div>
                <p className="text-[11.5px] text-muted-foreground">
                  与「消息」页共享同一个群，历史记录与多端消息实时同步。
                </p>
                <div className="space-y-1.5">
                  {bindableGroups.slice(0, 6).map((g) => {
                    const selected = selectedExistingGroupId === g.id
                    return (
                      <button
                        key={g.id}
                        type="button"
                        onClick={() => setSelectedExistingGroupId(g.id)}
                        className={`flex w-full items-center justify-between rounded-lg border px-2.5 py-2 text-left transition-colors ${
                          selected
                            ? 'border-primary bg-primary/12 text-foreground'
                            : 'border-border bg-background/60 text-muted-foreground hover:bg-accent/50 hover:text-foreground'
                        }`}
                      >
                        <div className="min-w-0 flex-1">
                          <div className="truncate font-medium text-foreground">{g.name}</div>
                          {g.description && (
                            <div className="truncate text-[10.5px] text-muted-foreground">
                              {g.description}
                            </div>
                          )}
                        </div>
                        <span className="ms-2 shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10px]">
                          {effectiveGroupKind(g) === 'mesh_e2ee' ? '加密群' : '本机群'}
                        </span>
                      </button>
                    )
                  })}
                </div>
                <button
                  type="button"
                  disabled={!selectedExistingGroupId || bindBusy}
                  onClick={() => void handleBindExisting(selectedExistingGroupId)}
                  className="inline-flex h-8 w-full items-center justify-center gap-1.5 rounded-lg bg-primary px-3 font-medium text-primary-foreground hover:bg-primary/90 disabled:opacity-45"
                >
                  <Link2 size={13} />
                  <span>绑定所选群聊</span>
                </button>
              </div>
            )}

            {/* Option B: One-click create new project group with chosen employees */}
            <div className="space-y-3 rounded-xl border border-border bg-card/60 p-3.5">
              <div className="font-semibold text-foreground">
                {bindableGroups.length > 0 ? '方案二：一键新建专属项目群' : '一键创建专属项目群'}
              </div>

              <div>
                <label className="mb-1 block text-[11px] text-muted-foreground">项目群名称</label>
                <input
                  value={newGroupName}
                  onChange={(e) => setNewGroupName(e.target.value)}
                  className="h-8 w-full rounded-lg border border-border bg-background px-2.5 outline-none focus:border-primary"
                />
              </div>

              <div>
                <label className="mb-1 block text-[11px] text-muted-foreground">群聊模式</label>
                <div className="grid grid-cols-2 gap-2">
                  <button
                    type="button"
                    onClick={() => setNewGroupKind('local_chat')}
                    className={`rounded-lg border px-2.5 py-1.5 text-left ${
                      newGroupKind === 'local_chat'
                        ? 'border-primary bg-primary/12 text-foreground'
                        : 'border-border text-muted-foreground hover:bg-accent/50'
                    }`}
                  >
                    <div className="font-medium">本机项目群</div>
                    <div className="text-[10px] opacity-80">极速响应 · 免配密钥</div>
                  </button>
                  <button
                    type="button"
                    onClick={() => setNewGroupKind('mesh_e2ee')}
                    className={`rounded-lg border px-2.5 py-1.5 text-left ${
                      newGroupKind === 'mesh_e2ee'
                        ? 'border-primary bg-primary/12 text-foreground'
                        : 'border-border text-muted-foreground hover:bg-accent/50'
                    }`}
                  >
                    <div className="font-medium">跨设备加密群</div>
                    <div className="text-[10px] opacity-80">E2EE 端到端加密</div>
                  </button>
                </div>
              </div>

              <div>
                <label className="mb-1 block text-[11px] text-muted-foreground">
                  勾选拉入项目群的数字员工（进群后可直接 `@` 派活）
                </label>
                <div className="max-h-52 space-y-1 overflow-y-auto rounded-lg border border-border bg-background/60 p-1.5">
                  {allAgents.map((ag) => {
                    const checked = checkedAgentIds.has(ag.id)
                    const isOwner = ag.id === project.owner_agent_id
                    const isReviewer = ag.id === project.reviewer_agent_id
                    return (
                      <button
                        key={ag.id}
                        type="button"
                        onClick={() =>
                          setCheckedAgentIds((prev) => {
                            const next = new Set(prev)
                            if (next.has(ag.id)) next.delete(ag.id)
                            else next.add(ag.id)
                            return next
                          })
                        }
                        className={`flex w-full items-center justify-between gap-2 rounded-md px-2 py-1.5 text-left ${
                          checked
                            ? 'bg-primary/12 text-foreground'
                            : 'text-muted-foreground hover:bg-muted/60'
                        }`}
                      >
                        <div className="min-w-0 flex-1">
                          <div className="flex items-center gap-1.5">
                            <span className="truncate font-medium text-foreground">{ag.name}</span>
                            {isOwner && (
                              <span className="rounded bg-violet-500/20 px-1.5 py-0.5 text-[10px] text-violet-300">
                                本项目负责人
                              </span>
                            )}
                            {isReviewer && (
                              <span className="rounded bg-emerald-500/20 px-1.5 py-0.5 text-[10px] text-emerald-300">
                                本项目体验官
                              </span>
                            )}
                          </div>
                          <div className="truncate font-mono text-[10px] text-muted-foreground">
                            @{ag.id}
                          </div>
                        </div>
                        <span
                          className={`inline-flex size-4 shrink-0 items-center justify-center rounded border ${
                            checked
                              ? 'border-primary bg-primary text-primary-foreground'
                              : 'border-border'
                          }`}
                        >
                          {checked && <Check size={11} />}
                        </span>
                      </button>
                    )
                  })}
                </div>
              </div>

              <button
                type="button"
                disabled={bindBusy}
                onClick={() => void handleCreateAndBind()}
                className="inline-flex h-8 w-full items-center justify-center gap-1.5 rounded-lg bg-primary px-3 font-medium text-primary-foreground hover:bg-primary/90 disabled:opacity-45"
              >
                <Plus size={13.5} />
                <span>{bindBusy ? '创建中…' : '创建项目群并开启协作'}</span>
              </button>
            </div>
          </div>
        </>
      ) : (
        <GroupChatPane
          key={groupId}
          embeddedInDock
          groupId={groupId}
          group={groupObj}
          selfNodeId={groupsQuery.data?.selfNodeId}
          selfDeviceName={groupsQuery.data?.selfDeviceName}
          rosterOpen={true}
          onOpenRoster={() => {}}
          onBackMobile={onClose}
          dockHeaderActions={dockHeaderActions}
          draftRefAttachment={draftRefAttachment}
          onGroupRemoved={() => {
            void groupsQuery.refetch()
            onProjectUpdated()
          }}
        />
      )}
    </aside>
  )
}
