import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import {
  ArrowDown,
  ArrowUp,
  Bot,
  Check,
  Download,
  ExternalLink,
  GitBranch,
  Plus,
  RefreshCw,
  Trash2,
  Upload,
  X,
} from 'lucide-react'
import { useState } from 'react'

import { listAgents } from '@/api'
import {
  DEFAULT_WORKSPACE_ID,
  isExternalProjectDir,
  APP_VIEW_META,
  bootstrapProjectOwnerApi,
  copyProjectApi,
  deleteProjectApi,
  exportProjectHref,
  importProjectTasksApi,
  initProjectOwnerApi,
  PROJECT_COVERS,
  safeExternalGitHref,
  TAG_COLORS,
  tagStyle,
  updateProjectApi,
  type CustomFieldDef,
  type CustomFieldType,
  type FinishType,
  type ProjectAppType,
  type ProjectGroup,
  type ProjectMeta,
  type ProjectRecord,
  type ProjectTag,
  type ProjectWorkspace,
  type StatusOption,
} from '@/lib/project-api'

type SettingsTab = 'basic' | 'apps' | 'status' | 'tags' | 'fields' | 'advanced'

export function ProjectSettingsDialog({
  project,
  workspaces = [],
  groups,
  onClose,
  onUpdated,
  onDeleted,
  onOpenProject,
}: {
  project: ProjectRecord
  workspaces?: ProjectWorkspace[]
  groups: ProjectGroup[]
  onClose: () => void
  onUpdated: () => void
  onDeleted: () => void
  onOpenProject: (projectId: string) => void
}) {
  const navigate = useNavigate()
  const qc = useQueryClient()
  const [tab, setTab] = useState<SettingsTab>('basic')
  const [name, setName] = useState(project.name)
  const [desc, setDesc] = useState(project.description)
  const [workspaceId, setWorkspaceId] = useState(project.workspace_id || DEFAULT_WORKSPACE_ID)
  const [groupId, setGroupId] = useState(project.group_id)
  const [cover, setCover] = useState(project.cover)
  const [wsDir, setWsDir] = useState(project.workspace_dir)
  const [gitUrl, setGitUrl] = useState(project.git_url || '')
  const [ownerAgentId, setOwnerAgentId] = useState(project.owner_agent_id || '')
  const [ownerBusy, setOwnerBusy] = useState(false)
  const [meta, setMeta] = useState<ProjectMeta>(() => JSON.parse(JSON.stringify(project.meta)))
  const [saving, setSaving] = useState(false)
  const [msg, setMsg] = useState('')
  const [err, setErr] = useState('')
  const [importFmt, setImportFmt] = useState<'csv' | 'json'>('csv')
  const [importData, setImportData] = useState('')

  const agentsQuery = useQuery({ queryKey: ['agents'], queryFn: listAgents, staleTime: 30_000 })
  const agents = agentsQuery.data ?? []

  const visibleGroups = groups.filter((g) => !g.workspace_id || g.workspace_id === workspaceId)

  const saveAll = async () => {
    setSaving(true)
    setErr('')
    setMsg('')
    try {
      await updateProjectApi(project.id, {
        name: name.trim() || project.name,
        workspace_id: project.is_todo ? undefined : workspaceId,
        description: desc,
        group_id: groupId,
        cover,
        workspace_dir: wsDir.trim(),
        git_url: gitUrl.trim(),
        init_workspace_dir: Boolean(wsDir.trim()) && !isExternalProjectDir(wsDir.trim()),
        owner_agent_id: ownerAgentId,
        meta,
      })
      void qc.invalidateQueries({ queryKey: ['agents'] })
      onUpdated()
      setMsg('已保存项目设置')
    } catch (e) {
      setErr(e instanceof Error ? e.message : '保存失败')
    } finally {
      setSaving(false)
    }
  }

  const allAppTypes: ProjectAppType[] = [
    'board',
    'list',
    'gantt',
    'calendar',
    'file',
    'testcase',
    'analysis',
    'roadmap',
    'activity',
  ]

  const toggleApp = (appType: ProjectAppType) => {
    const exists = meta.apps.some((a) => a.app_type === appType)
    if (exists) {
      if (meta.apps.length <= 1) return
      setMeta({ ...meta, apps: meta.apps.filter((a) => a.app_type !== appType) })
    } else {
      setMeta({
        ...meta,
        apps: [...meta.apps, { app_type: appType, label: APP_VIEW_META[appType].defaultLabel }],
      })
    }
  }

  const moveApp = (idx: number, dir: -1 | 1) => {
    const nextIdx = idx + dir
    if (nextIdx < 0 || nextIdx >= meta.apps.length) return
    const copy = [...meta.apps]
    const [item] = copy.splice(idx, 1)
    copy.splice(nextIdx, 0, item)
    setMeta({ ...meta, apps: copy })
  }

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-4" onClick={onClose}>
      <div
        onClick={(e) => e.stopPropagation()}
        className="flex max-h-[88vh] w-full max-w-3xl flex-col overflow-hidden rounded-2xl border border-border-accent bg-popover text-xs shadow-2xl"
      >
        <div className="flex h-12 shrink-0 items-center justify-between border-b border-border px-5">
          <h3 className="text-sm font-semibold text-foreground">项目设置 · {project.name}</h3>
          <button
            type="button"
            onClick={onClose}
            className="inline-flex size-7 items-center justify-center rounded text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <X size={15} />
          </button>
        </div>

        <div className="flex shrink-0 gap-1 overflow-x-auto border-b border-border bg-card/40 px-4 py-2">
          {(
            [
              ['basic', '基本信息'],
              ['apps', '应用视图'],
              ['status', '任务状态'],
              ['tags', '标签管理'],
              ['fields', '自定义字段'],
              ['advanced', '导入导出与高级'],
            ] as const
          ).map(([id, label]) => (
            <button
              key={id}
              type="button"
              onClick={() => setTab(id)}
              className={`shrink-0 rounded-md px-3 py-1 font-medium transition-colors ${
                tab === id
                  ? 'bg-accent text-foreground'
                  : 'text-muted-foreground hover:text-foreground'
              }`}
            >
              {label}
            </button>
          ))}
        </div>

        <div className="min-h-0 flex-1 overflow-y-auto p-5">
          {tab === 'basic' && (
            <div className="space-y-4">
              <label className="block space-y-1">
                <span className="text-muted-foreground">项目名称</span>
                <input
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                  className="h-9 w-full rounded-lg border border-border bg-background px-3 text-sm outline-none"
                />
              </label>
              <label className="block space-y-1">
                <span className="text-muted-foreground">项目描述</span>
                <textarea
                  rows={3}
                  value={desc}
                  onChange={(e) => setDesc(e.target.value)}
                  className="w-full rounded-lg border border-border bg-background p-2.5 outline-none"
                />
              </label>
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
                <label className="block space-y-1">
                  <span className="text-muted-foreground">所属工作空间</span>
                  <select
                    value={workspaceId}
                    disabled={project.is_todo}
                    onChange={(e) => {
                      const nextWs = e.target.value
                      setWorkspaceId(nextWs)
                      if (!groups.some((g) => g.id === groupId && g.workspace_id === nextWs)) {
                        setGroupId('')
                      }
                    }}
                    className="h-9 w-full rounded-lg border border-border bg-background px-2 outline-none disabled:opacity-60"
                  >
                    {workspaces.length === 0 ? (
                      <option value={workspaceId}>{workspaceId}</option>
                    ) : (
                      workspaces.map((ws) => (
                        <option key={ws.id} value={ws.id}>
                          {ws.name}
                        </option>
                      ))
                    )}
                  </select>
                </label>
                <label className="block space-y-1">
                  <span className="text-muted-foreground">所属分组</span>
                  <select
                    value={groupId}
                    onChange={(e) => setGroupId(e.target.value)}
                    className="h-9 w-full rounded-lg border border-border bg-background px-2 outline-none"
                  >
                    <option value="">不分组</option>
                    {visibleGroups.map((g) => (
                      <option key={g.id} value={g.id}>
                        {g.name}
                      </option>
                    ))}
                  </select>
                </label>
                <label className="block space-y-1">
                  <span className="text-muted-foreground">项目目录（相对或本机绝对路径）</span>
                  <input
                    value={wsDir}
                    onChange={(e) => setWsDir(e.target.value)}
                    placeholder="/path/to/workspace/projects/my-app"
                    className="h-9 w-full rounded-lg border border-border bg-background px-3 font-mono outline-none"
                  />
                </label>
              </div>
              <label className="block space-y-1">
                <span className="inline-flex items-center gap-1 text-muted-foreground">
                  <GitBranch size={12} />
                  <span>Git 仓库地址（可选）</span>
                </span>
                <div className="flex items-center gap-1.5">
                  <input
                    value={gitUrl}
                    onChange={(e) => setGitUrl(e.target.value)}
                    placeholder="https://github.com/org/repo.git 或 git@github.com:org/repo.git"
                    className="h-9 min-w-0 flex-1 rounded-lg border border-border bg-background px-3 font-mono outline-none"
                  />
                  {safeExternalGitHref(gitUrl) && (
                    <a
                      href={safeExternalGitHref(gitUrl)!}
                      target="_blank"
                      rel="noopener noreferrer"
                      title="在新标签页打开 Git 仓库"
                      className="inline-flex h-9 shrink-0 items-center gap-1 rounded-lg border border-border bg-panel px-2.5 text-muted-foreground hover:bg-accent hover:text-foreground"
                    >
                      <ExternalLink size={13} />
                      <span>打开</span>
                    </a>
                  )}
                </div>
              </label>
              {/* Project Owner Binding */}
              {!project.is_todo && !project.is_template && (
                <div className="space-y-2.5 rounded-xl border border-violet-500/30 bg-violet-500/[0.05] p-3.5">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex items-center gap-1.5 font-medium text-foreground">
                      <Bot size={14} className="text-violet-400" />
                      <span>项目负责人（一人成军 Owner）</span>
                    </div>
                    <div className="flex flex-wrap items-center gap-1.5">
                      {!ownerAgentId ? (
                        <button
                          type="button"
                          disabled={ownerBusy}
                          onClick={async () => {
                            setOwnerBusy(true)
                            setErr('')
                            setMsg('')
                            try {
                              const res = await bootstrapProjectOwnerApi(project.id, { auto_init: true })
                              setOwnerAgentId(res.owner_agent.id)
                              void qc.invalidateQueries({ queryKey: ['agents'] })
                              onUpdated()
                              setMsg(`已创建专属负责人「${res.owner_agent.name}」并启动项目初始化`)
                            } catch (e) {
                              setErr(e instanceof Error ? e.message : '创建负责人失败')
                            } finally {
                              setOwnerBusy(false)
                            }
                          }}
                          className="inline-flex h-7 items-center gap-1 rounded-md bg-primary px-2.5 text-[11px] font-medium text-primary-foreground hover:bg-primary/90 disabled:opacity-50"
                        >
                          <Plus size={12} />
                          <span>{ownerBusy ? '创建中…' : '一键创建并初始化'}</span>
                        </button>
                      ) : (
                        <>
                          <button
                            type="button"
                            disabled={ownerBusy}
                            onClick={async () => {
                              setOwnerBusy(true)
                              setErr('')
                              try {
                                const res = await initProjectOwnerApi(project.id)
                                onClose()
                                void navigate({
                                  to: '/',
                                  search: { agent: res.owner_agent_id, window: res.session_id },
                                })
                              } catch (e) {
                                setErr(e instanceof Error ? e.message : '触发初始化失败')
                              } finally {
                                setOwnerBusy(false)
                              }
                            }}
                            className="inline-flex h-7 items-center gap-1 rounded-md border border-border px-2 text-[11px] text-foreground hover:bg-accent disabled:opacity-50"
                          >
                            <RefreshCw size={11.5} className={ownerBusy ? 'animate-spin' : ''} />
                            <span>重新初始化项目</span>
                          </button>
                          <button
                            type="button"
                            onClick={() => {
                              onClose()
                              void navigate({
                                to: '/',
                                search: { agent: ownerAgentId, window: '' },
                              })
                            }}
                            className="inline-flex h-7 items-center gap-1 rounded-md bg-violet-600/80 px-2.5 text-[11px] font-medium text-white hover:bg-violet-600"
                          >
                            <Bot size={11.5} />
                            <span>进入负责人对话</span>
                          </button>
                        </>
                      )}
                    </div>
                  </div>
                  <div className="flex flex-col gap-1">
                    <select
                      value={ownerAgentId}
                      onChange={(e) => setOwnerAgentId(e.target.value)}
                      className="h-9 w-full rounded-lg border border-border bg-background px-2.5 outline-none"
                    >
                      <option value="">暂未绑定项目负责人</option>
                      {agents.map((ag) => (
                        <option key={ag.id} value={ag.id}>
                          {ag.name} ({ag.id})
                        </option>
                      ))}
                    </select>
                    <p className="text-[11px] text-muted-foreground">
                      负责人默认锁定本项目的看板、任务、文件与专属记忆域，支持多窗口并发推进研发与运维任务。
                    </p>
                  </div>
                </div>
              )}

              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                <label className="block space-y-1">
                  <span className="text-muted-foreground">任务详情默认打开方式</span>
                  <select
                    value={meta.card_open_type}
                    onChange={(e) =>
                      setMeta({
                        ...meta,
                        card_open_type: e.target.value === 'drawer' ? 'drawer' : 'dialog',
                      })
                    }
                    className="h-9 w-full rounded-lg border border-border bg-background px-2 outline-none"
                  >
                    <option value="dialog">居中弹窗打开</option>
                    <option value="drawer">右侧边栏展开</option>
                  </select>
                </label>
                <div className="flex flex-col justify-end gap-2 pb-1">
                  <label className="flex items-center gap-2 text-foreground">
                    <input
                      type="checkbox"
                      checked={meta.enable_level}
                      onChange={(e) => setMeta({ ...meta, enable_level: e.target.checked })}
                    />
                    <span>启用任务优先级标记</span>
                  </label>
                  <label className="flex items-center gap-2 text-foreground">
                    <input
                      type="checkbox"
                      checked={meta.enable_comments}
                      onChange={(e) => setMeta({ ...meta, enable_comments: e.target.checked })}
                    />
                    <span>允许任务评论</span>
                  </label>
                </div>
              </div>
              <div className="space-y-1.5">
                <span className="text-muted-foreground">封面配色</span>
                <div className="grid grid-cols-4 gap-2">
                  {PROJECT_COVERS.map((c) => (
                    <button
                      key={c.id}
                      type="button"
                      onClick={() => setCover(c.id)}
                      className={`h-9 rounded-lg border ${
                        cover === c.id ? 'border-white ring-2 ring-primary' : 'border-transparent'
                      }`}
                      style={{ background: c.css }}
                    >
                      {cover === c.id && <Check size={14} className="mx-auto text-white drop-shadow" />}
                    </button>
                  ))}
                </div>
              </div>
            </div>
          )}

          {tab === 'apps' && (
            <div className="space-y-4">
              <div className="space-y-2">
                <p className="font-medium text-foreground">已开启应用视图与顶部顺序</p>
                <div className="space-y-1.5">
                  {meta.apps.map((app, idx) => (
                    <div
                      key={app.app_type}
                      className="flex items-center gap-2 rounded-lg border border-border bg-card/55 px-3 py-2"
                    >
                      <span className="w-16 font-mono text-[11px] text-muted-foreground">
                        {app.app_type}
                      </span>
                      <input
                        value={app.label || APP_VIEW_META[app.app_type].defaultLabel}
                        onChange={(e) => {
                          const next = [...meta.apps]
                          next[idx] = { ...app, label: e.target.value }
                          setMeta({ ...meta, apps: next })
                        }}
                        className="h-7 flex-1 rounded border border-border bg-background px-2 outline-none"
                      />
                      <button
                        type="button"
                        disabled={idx === 0}
                        onClick={() => moveApp(idx, -1)}
                        className="rounded border border-border p-1 hover:bg-accent disabled:opacity-35"
                      >
                        <ArrowUp size={12} />
                      </button>
                      <button
                        type="button"
                        disabled={idx === meta.apps.length - 1}
                        onClick={() => moveApp(idx, 1)}
                        className="rounded border border-border p-1 hover:bg-accent disabled:opacity-35"
                      >
                        <ArrowDown size={12} />
                      </button>
                      <button
                        type="button"
                        disabled={meta.apps.length <= 1}
                        onClick={() => toggleApp(app.app_type)}
                        className="rounded border border-border px-2 py-1 text-muted-foreground hover:text-destructive disabled:opacity-35"
                      >
                        停用
                      </button>
                    </div>
                  ))}
                </div>
              </div>

              <div className="space-y-2">
                <p className="font-medium text-foreground">未开启的应用</p>
                <div className="flex flex-wrap gap-2">
                  {allAppTypes
                    .filter((t) => !meta.apps.some((a) => a.app_type === t))
                    .map((t) => (
                      <button
                        key={t}
                        type="button"
                        onClick={() => toggleApp(t)}
                        className="inline-flex items-center gap-1 rounded-lg border border-border bg-card px-3 py-1.5 hover:bg-accent"
                      >
                        <Plus size={12} />
                        <span>{APP_VIEW_META[t].defaultLabel}</span>
                      </button>
                    ))}
                </div>
              </div>
            </div>
          )}

          {tab === 'status' && (
            <div className="space-y-4">
              <div className="space-y-2">
                <span className="font-medium text-foreground">任务完成状态模式</span>
                <div className="grid grid-cols-2 gap-2.5 sm:grid-cols-4">
                  {(
                    [
                      ['taskCheck', '勾选完成', '未勾选 / 已完成'],
                      ['taskStatus', '通用任务状态', '未开始 / 进行中 / 已完成 / 已关闭'],
                      ['taskBug', 'Bug 跟踪流转', '待处理 / 已确认 / 已处理 / 已关闭'],
                      ['custom', '自定义状态流', '完全自定义名称、色标与完成态'],
                    ] as const
                  ).map(([ft, lbl, sub]) => (
                    <button
                      key={ft}
                      type="button"
                      onClick={() => setMeta({ ...meta, finish_type: ft as FinishType })}
                      className={`rounded-xl border p-3 text-left transition-colors ${
                        meta.finish_type === ft
                          ? 'border-primary bg-primary/10'
                          : 'border-border bg-card/45 hover:bg-accent/40'
                      }`}
                    >
                      <div className="font-medium text-foreground">{lbl}</div>
                      <div className="mt-1 text-[10.5px] text-muted-foreground">{sub}</div>
                    </button>
                  ))}
                </div>
              </div>

              {meta.finish_type === 'custom' && (
                <div className="space-y-2">
                  <div className="flex items-center justify-between">
                    <span className="font-medium text-foreground">自定义状态项</span>
                    <button
                      type="button"
                      onClick={() => {
                        const opt: StatusOption = {
                          id: `st_${Date.now().toString(36)}`,
                          name: '新状态',
                          color: 'blue',
                          is_default: meta.custom_statuses.length === 0,
                          is_done: false,
                        }
                        setMeta({ ...meta, custom_statuses: [...meta.custom_statuses, opt] })
                      }}
                      className="inline-flex items-center gap-1 rounded border border-border px-2 py-1 hover:bg-accent"
                    >
                      <Plus size={12} />
                      <span>添加状态</span>
                    </button>
                  </div>
                  {meta.custom_statuses.map((st, idx) => (
                    <div key={st.id} className="flex flex-wrap items-center gap-2 rounded-lg border border-border bg-card/45 p-2">
                      <input
                        value={st.name}
                        onChange={(e) => {
                          const next = [...meta.custom_statuses]
                          next[idx] = { ...st, name: e.target.value }
                          setMeta({ ...meta, custom_statuses: next })
                        }}
                        className="h-7 flex-1 rounded border border-border bg-background px-2 outline-none"
                      />
                      <select
                        value={st.color}
                        onChange={(e) => {
                          const next = [...meta.custom_statuses]
                          next[idx] = { ...st, color: e.target.value }
                          setMeta({ ...meta, custom_statuses: next })
                        }}
                        className="h-7 rounded border border-border bg-background px-2 outline-none"
                      >
                        {Object.entries(TAG_COLORS).map(([k, v]) => (
                          <option key={k} value={k}>
                            {v.label}
                          </option>
                        ))}
                      </select>
                      <label className="flex items-center gap-1">
                        <input
                          type="checkbox"
                          checked={st.is_done}
                          onChange={(e) => {
                            const next = [...meta.custom_statuses]
                            next[idx] = { ...st, is_done: e.target.checked }
                            setMeta({ ...meta, custom_statuses: next })
                          }}
                        />
                        <span>视为已完成</span>
                      </label>
                      <button
                        type="button"
                        onClick={() =>
                          setMeta({
                            ...meta,
                            custom_statuses: meta.custom_statuses.filter((_, i) => i !== idx),
                          })
                        }
                        className="rounded p-1 text-muted-foreground hover:text-destructive"
                      >
                        <Trash2 size={12.5} />
                      </button>
                    </div>
                  ))}
                </div>
              )}
            </div>
          )}

          {tab === 'tags' && (
            <div className="space-y-3">
              <div className="flex items-center justify-between">
                <span className="font-medium text-foreground">项目标签库 ({meta.tags.length})</span>
                <button
                  type="button"
                  onClick={() => {
                    const tg: ProjectTag = {
                      id: `tag_${Date.now().toString(36)}`,
                      name: '新标签',
                      color: 'blue',
                    }
                    setMeta({ ...meta, tags: [...meta.tags, tg] })
                  }}
                  className="inline-flex items-center gap-1 rounded border border-border px-2.5 py-1 hover:bg-accent"
                >
                  <Plus size={12} />
                  <span>添加标签</span>
                </button>
              </div>
              <div className="space-y-2">
                {meta.tags.map((tg, idx) => (
                  <div key={tg.id} className="flex items-center gap-2 rounded-lg border border-border bg-card/45 p-2">
                    <span className={`size-3 rounded-full ${tagStyle(tg.color).dot}`} />
                    <input
                      value={tg.name}
                      onChange={(e) => {
                        const next = [...meta.tags]
                        next[idx] = { ...tg, name: e.target.value }
                        setMeta({ ...meta, tags: next })
                      }}
                      className="h-7 flex-1 rounded border border-border bg-background px-2 outline-none"
                    />
                    <select
                      value={tg.color}
                      onChange={(e) => {
                        const next = [...meta.tags]
                        next[idx] = { ...tg, color: e.target.value }
                        setMeta({ ...meta, tags: next })
                      }}
                      className="h-7 rounded border border-border bg-background px-2 outline-none"
                    >
                      {Object.entries(TAG_COLORS).map(([k, v]) => (
                        <option key={k} value={k}>
                          {v.label}
                        </option>
                      ))}
                    </select>
                    <button
                      type="button"
                      onClick={() =>
                        setMeta({ ...meta, tags: meta.tags.filter((_, i) => i !== idx) })
                      }
                      className="rounded p-1 text-muted-foreground hover:text-destructive"
                    >
                      <Trash2 size={13} />
                    </button>
                  </div>
                ))}
              </div>
            </div>
          )}

          {tab === 'fields' && (
            <div className="space-y-3">
              <div className="flex items-center justify-between">
                <span className="font-medium text-foreground">
                  自定义任务字段 ({meta.custom_fields.length})
                </span>
                <button
                  type="button"
                  onClick={() => {
                    const cf: CustomFieldDef = {
                      id: `cf_${Date.now().toString(36)}`,
                      name: '新字段',
                      field_type: 'text',
                      description: '',
                      show_card: true,
                      suffix: '',
                      options: [],
                      enabled: true,
                    }
                    setMeta({ ...meta, custom_fields: [...meta.custom_fields, cf] })
                  }}
                  className="inline-flex items-center gap-1 rounded border border-border px-2.5 py-1 hover:bg-accent"
                >
                  <Plus size={12} />
                  <span>添加字段</span>
                </button>
              </div>
              {meta.custom_fields.map((cf, idx) => (
                <div key={cf.id} className="space-y-2 rounded-xl border border-border bg-card/50 p-3">
                  <div className="grid grid-cols-1 gap-2 sm:grid-cols-4">
                    <input
                      value={cf.name}
                      onChange={(e) => {
                        const next = [...meta.custom_fields]
                        next[idx] = { ...cf, name: e.target.value }
                        setMeta({ ...meta, custom_fields: next })
                      }}
                      placeholder="字段名"
                      className="h-8 rounded border border-border bg-background px-2 outline-none"
                    />
                    <select
                      value={cf.field_type}
                      onChange={(e) => {
                        const next = [...meta.custom_fields]
                        next[idx] = { ...cf, field_type: e.target.value as CustomFieldType }
                        setMeta({ ...meta, custom_fields: next })
                      }}
                      className="h-8 rounded border border-border bg-background px-2 outline-none"
                    >
                      <option value="text">文本</option>
                      <option value="number">数字</option>
                      <option value="date">日期</option>
                      <option value="select">单选</option>
                      <option value="multi_select">多选</option>
                      <option value="user">成员 / 智能体</option>
                      <option value="file">工作区文件</option>
                    </select>
                    <input
                      value={cf.suffix}
                      onChange={(e) => {
                        const next = [...meta.custom_fields]
                        next[idx] = { ...cf, suffix: e.target.value }
                        setMeta({ ...meta, custom_fields: next })
                      }}
                      placeholder="后缀单位（如 pt / 元）"
                      className="h-8 rounded border border-border bg-background px-2 outline-none"
                    />
                    <div className="flex items-center justify-between gap-2">
                      <label className="flex items-center gap-1">
                        <input
                          type="checkbox"
                          checked={cf.show_card}
                          onChange={(e) => {
                            const next = [...meta.custom_fields]
                            next[idx] = { ...cf, show_card: e.target.checked }
                            setMeta({ ...meta, custom_fields: next })
                          }}
                        />
                        <span>卡片外显</span>
                      </label>
                      <button
                        type="button"
                        onClick={() =>
                          setMeta({
                            ...meta,
                            custom_fields: meta.custom_fields.filter((_, i) => i !== idx),
                          })
                        }
                        className="rounded p-1 text-muted-foreground hover:text-destructive"
                      >
                        <Trash2 size={13} />
                      </button>
                    </div>
                  </div>
                  {(cf.field_type === 'select' || cf.field_type === 'multi_select') && (
                    <div className="space-y-1.5 border-t border-border/50 pt-2">
                      <div className="flex items-center justify-between text-[11px] text-muted-foreground">
                        <span>选项列表</span>
                        <button
                          type="button"
                          onClick={() => {
                            const next = [...meta.custom_fields]
                            next[idx] = {
                              ...cf,
                              options: [
                                ...cf.options,
                                {
                                  id: `opt_${Date.now().toString(36)}`,
                                  label: '新选项',
                                  color: 'blue',
                                },
                              ],
                            }
                            setMeta({ ...meta, custom_fields: next })
                          }}
                          className="text-brand hover:underline"
                        >
                          + 添加选项
                        </button>
                      </div>
                      <div className="flex flex-wrap gap-1.5">
                        {cf.options.map((opt, oi) => (
                          <div key={opt.id} className="flex items-center gap-1 rounded border border-border bg-background px-1.5 py-0.5">
                            <input
                              value={opt.label}
                              onChange={(e) => {
                                const opts = [...cf.options]
                                opts[oi] = { ...opt, label: e.target.value }
                                const next = [...meta.custom_fields]
                                next[idx] = { ...cf, options: opts }
                                setMeta({ ...meta, custom_fields: next })
                              }}
                              className="w-20 bg-transparent text-[11px] outline-none"
                            />
                            <button
                              type="button"
                              onClick={() => {
                                const opts = cf.options.filter((_, k) => k !== oi)
                                const next = [...meta.custom_fields]
                                next[idx] = { ...cf, options: opts }
                                setMeta({ ...meta, custom_fields: next })
                              }}
                              className="text-muted-foreground hover:text-destructive"
                            >
                              <X size={10} />
                            </button>
                          </div>
                        ))}
                      </div>
                    </div>
                  )}
                </div>
              ))}
            </div>
          )}

          {tab === 'advanced' && (
            <div className="space-y-5">
              <div className="space-y-2 rounded-xl border border-border bg-card/50 p-4">
                <h4 className="font-medium text-foreground">导出任务数据</h4>
                <div className="flex flex-wrap gap-2">
                  <a
                    href={exportProjectHref(project.id, 'json')}
                    className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-border px-3 hover:bg-accent"
                  >
                    <Download size={13} />
                    <span>导出完整 JSON（含列表与配置）</span>
                  </a>
                  <a
                    href={exportProjectHref(project.id, 'csv')}
                    className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-border px-3 hover:bg-accent"
                  >
                    <Download size={13} />
                    <span>导出 Excel / CSV 表格</span>
                  </a>
                </div>
              </div>

              <div className="space-y-2 rounded-xl border border-border bg-card/50 p-4">
                <h4 className="font-medium text-foreground">导入任务（CSV / JSON）</h4>
                <div className="flex items-center gap-2">
                  <select
                    value={importFmt}
                    onChange={(e) => setImportFmt(e.target.value as 'csv' | 'json')}
                    className="h-8 rounded border border-border bg-background px-2 outline-none"
                  >
                    <option value="csv">CSV 格式（表头含「标题」「列表」等）</option>
                    <option value="json">JSON 格式</option>
                  </select>
                  <label className="inline-flex h-8 cursor-pointer items-center gap-1 rounded border border-border px-2.5 hover:bg-accent">
                    <Upload size={12.5} />
                    <span>读取本地文件…</span>
                    <input
                      type="file"
                      accept=".csv,.json,.txt"
                      className="hidden"
                      onChange={async (e) => {
                        const f = e.target.files?.[0]
                        if (!f) return
                        setImportFmt(f.name.toLowerCase().endsWith('.json') ? 'json' : 'csv')
                        setImportData(await f.text())
                        e.target.value = ''
                      }}
                    />
                  </label>
                </div>
                <textarea
                  rows={4}
                  value={importData}
                  onChange={(e) => setImportData(e.target.value)}
                  placeholder="粘贴 CSV 或 JSON 内容，或点击上方读取本地文件…"
                  className="w-full rounded-lg border border-border bg-background p-2.5 font-mono text-[11px] outline-none"
                />
                <button
                  type="button"
                  disabled={!importData.trim()}
                  onClick={async () => {
                    try {
                      const res = await importProjectTasksApi(project.id, importFmt, importData)
                      setImportData('')
                      onUpdated()
                      setMsg(`导入成功：新建 ${res.created_lists} 个列表，导入 ${res.imported_tasks} 条任务`)
                    } catch (e) {
                      setErr(e instanceof Error ? e.message : '导入失败')
                    }
                  }}
                  className="h-8 rounded-lg bg-primary px-3 font-medium text-primary-foreground disabled:opacity-45"
                >
                  开始导入到当前项目
                </button>
              </div>

              {!project.is_todo && (
                <div className="space-y-2 rounded-xl border border-border bg-card/50 p-4">
                  <h4 className="font-medium text-foreground">项目复制与生命周期</h4>
                  <div className="flex flex-wrap gap-2">
                    <button
                      type="button"
                      onClick={async () => {
                        const copied = await copyProjectApi(project.id, {})
                        onUpdated()
                        onOpenProject(copied.id)
                        onClose()
                      }}
                      className="h-8 rounded-lg border border-border px-3 hover:bg-accent"
                    >
                      复制整个项目
                    </button>
                    <button
                      type="button"
                      onClick={async () => {
                        await copyProjectApi(project.id, { as_template: true })
                        setMsg('已保存为自定义项目模板')
                        onUpdated()
                      }}
                      className="h-8 rounded-lg border border-border px-3 hover:bg-accent"
                    >
                      另存为项目模板
                    </button>
                    <button
                      type="button"
                      onClick={async () => {
                        await updateProjectApi(project.id, {
                          status: project.status === 'archived' ? 'active' : 'archived',
                        })
                        onUpdated()
                      }}
                      className="h-8 rounded-lg border border-border px-3 hover:bg-accent"
                    >
                      {project.status === 'archived' ? '取消归档' : '归档项目'}
                    </button>
                    <button
                      type="button"
                      onClick={async () => {
                        await deleteProjectApi(project.id, project.status === 'recycle')
                        onDeleted()
                        onClose()
                      }}
                      className="h-8 rounded-lg border border-destructive/40 px-3 text-destructive hover:bg-destructive/10"
                    >
                      {project.status === 'recycle' ? '彻底删除项目' : '移到回收站'}
                    </button>
                  </div>
                </div>
              )}
            </div>
          )}
        </div>

        <div className="flex h-12 shrink-0 items-center justify-between border-t border-border bg-card/40 px-5">
          <div className="text-xs">
            {err ? (
              <span className="text-destructive">{err}</span>
            ) : msg ? (
              <span className="text-emerald-400">{msg}</span>
            ) : null}
          </div>
          <div className="flex gap-2">
            <button
              type="button"
              onClick={onClose}
              className="h-8 rounded-lg border border-border px-3 text-muted-foreground hover:bg-muted"
            >
              关闭
            </button>
            <button
              type="button"
              disabled={saving}
              onClick={() => void saveAll()}
              className="h-8 rounded-lg bg-primary px-4 font-medium text-primary-foreground hover:bg-primary/90 disabled:opacity-45"
            >
              {saving ? '保存中…' : '保存更改'}
            </button>
          </div>
        </div>
      </div>
    </div>
  )
}
