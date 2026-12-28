import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import {
  Activity,
  AlertCircle,
  ArrowDown,
  ArrowUp,
  ArrowUpDown,
  ChevronDown,
  ChevronRight,
  Loader2,
  Pencil,
  Plus,
  Search,
  Trash2,
  X,
} from 'lucide-react'
import { useMemo, useState } from 'react'

import {
  deleteLlmModelGroup,
  fetchRuntimeOverview,
  isOfficialProviderId,
  listLlmModelGroups,
  loadModelCatalog,
  upsertLlmModelGroup,
  type LlmModelGroup,
  type RuntimeModelHealth,
} from '@/api'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { Select } from '@/components/ui/select'

const FALLBACK_POLICY_LABELS: Record<LlmModelGroup['fallback_policy'], string> = {
  same_group_only: '仅同组',
  allow_cross_group: '允许跨组',
  fallback_group: '指定兜底组',
}

const CAPABILITY_TAG_OPTIONS = ['vision', 'tools', 'no_tools', 'text_only'] as const

function memberHealthBadge(
  modelId: string,
  healthByModel: Map<string, RuntimeModelHealth>,
): { label: string; cls: string; title: string } {
  const h = healthByModel.get(modelId)
  if (!h) return { label: '无数据', cls: 'text-muted-foreground', title: '近 1 小时无调用' }
  const quotaExhausted =
    (h.last_error ?? '').includes('quota') ||
    (h.last_error ?? '').includes('余额') ||
    (h.last_error ?? '').includes('insufficient')
  if (quotaExhausted) {
    return {
      label: '配额耗尽',
      cls: 'text-rose-400',
      title: h.last_error ?? 'quota/billing exhausted',
    }
  }
  if (h.degraded) {
    return {
      label: `降级 ${((h.ok_1h / Math.max(h.total_1h, 1)) * 100).toFixed(0)}%`,
      cls: 'text-amber-500',
      title: h.last_error ?? 'degraded',
    }
  }
  if (h.total_1h > 0) {
    return {
      label: `健康 ${h.ok_1h}/${h.total_1h}`,
      cls: 'text-emerald-500',
      title: '近 1 小时成功/总调用',
    }
  }
  return { label: '无数据', cls: 'text-muted-foreground', title: '近 1 小时无调用' }
}

type GroupDraft = {
  id: string
  name: string
  description: string
  members: string[]
  capability_tags: string[]
  fallback_policy: LlmModelGroup['fallback_policy']
  fallback_group: string
  enabled: boolean
}

function draftFromGroup(group: LlmModelGroup): GroupDraft {
  return {
    id: group.id,
    name: group.name,
    description: group.description,
    members: [...group.members],
    capability_tags: [...group.capability_tags],
    fallback_policy: group.fallback_policy,
    fallback_group: group.fallback_group,
    enabled: group.enabled,
  }
}

const EMPTY_DRAFT: GroupDraft = {
  id: '',
  name: '',
  description: '',
  members: [],
  capability_tags: [],
  fallback_policy: 'same_group_only',
  fallback_group: '',
  enabled: true,
}

export function ModelGroupsCard() {
  const qc = useQueryClient()
  const [dialogOpen, setDialogOpen] = useState(false)
  const [draft, setDraft] = useState<GroupDraft>(EMPTY_DRAFT)
  const [editing, setEditing] = useState(false)
  const [expanded, setExpanded] = useState<Record<string, boolean>>({})
  const [confirmDeleteId, setConfirmDeleteId] = useState('')
  const [memberSearch, setMemberSearch] = useState('')
  const [manualMemberId, setManualMemberId] = useState('')

  const groupsQuery = useQuery({
    queryKey: ['llm-model-groups'],
    queryFn: listLlmModelGroups,
  })
  const runtimeQuery = useQuery({
    queryKey: ['runtime-overview'],
    queryFn: fetchRuntimeOverview,
    staleTime: 4_000,
  })
  const catalogQuery = useQuery({
    queryKey: ['model-catalog'],
    queryFn: () => loadModelCatalog(),
    staleTime: 15_000,
  })

  const healthByModel = useMemo(() => {
    const map = new Map<string, RuntimeModelHealth>()
    for (const h of runtimeQuery.data?.llm_health?.models ?? []) {
      map.set(h.model_id, h)
    }
    return map
  }, [runtimeQuery.data])

  const catalogApiModels = catalogQuery.data?.apiModels ?? []

  const availableModelChoices = useMemo(() => {
    const selectedSet = new Set(draft.members)
    const needle = memberSearch.trim().toLowerCase()
    const seen = new Set<string>()
    const out: Array<{ id: string; providerLabel: string }> = []
    for (const m of catalogApiModels) {
      if (selectedSet.has(m.id) || seen.has(m.id)) continue
      const pLabel = isOfficialProviderId(m.providerId) ? '官方渠道' : m.providerId
      if (
        needle &&
        !m.id.toLowerCase().includes(needle) &&
        !pLabel.toLowerCase().includes(needle)
      ) {
        continue
      }
      seen.add(m.id)
      out.push({ id: m.id, providerLabel: pLabel })
    }
    return out
  }, [catalogApiModels, draft.members, memberSearch])

  const saveMutation = useMutation({
    mutationFn: upsertLlmModelGroup,
    onSuccess: async () => {
      await qc.invalidateQueries({ queryKey: ['llm-model-groups'] })
      setDialogOpen(false)
    },
  })
  const deleteMutation = useMutation({
    mutationFn: deleteLlmModelGroup,
    onSuccess: async () => {
      setConfirmDeleteId('')
      await qc.invalidateQueries({ queryKey: ['llm-model-groups'] })
    },
  })

  const openCreate = () => {
    setEditing(false)
    setDraft(EMPTY_DRAFT)
    setMemberSearch('')
    setManualMemberId('')
    saveMutation.reset()
    setDialogOpen(true)
  }
  const openEdit = (group: LlmModelGroup) => {
    setEditing(true)
    setDraft(draftFromGroup(group))
    setMemberSearch('')
    setManualMemberId('')
    saveMutation.reset()
    setDialogOpen(true)
  }

  const addMember = (modelId: string) => {
    const clean = modelId.trim()
    if (!clean) return
    setDraft((d) =>
      d.members.includes(clean) ? d : { ...d, members: [...d.members, clean] },
    )
  }

  const removeMember = (modelId: string) => {
    setDraft((d) => ({ ...d, members: d.members.filter((m) => m !== modelId) }))
  }

  const moveMember = (index: number, delta: -1 | 1) => {
    setDraft((d) => {
      const target = index + delta
      if (target < 0 || target >= d.members.length) return d
      const next = [...d.members]
      const [moved] = next.splice(index, 1)
      next.splice(target, 0, moved)
      return { ...d, members: next }
    })
  }

  const submit = (e: React.FormEvent) => {
    e.preventDefault()
    saveMutation.mutate({
      id: draft.id.trim(),
      name: draft.name.trim(),
      description: draft.description.trim(),
      members: draft.members.map((m) => m.trim()).filter(Boolean),
      capability_tags: draft.capability_tags,
      fallback_policy: draft.fallback_policy,
      // Task #88: only submit fallback_group under the fallback_group policy;
      // any stale value under other policies is trimmed to empty so it can
      // never land in the DB as a dormant cycle / dangling reference.
      fallback_group:
        draft.fallback_policy === 'fallback_group' ? draft.fallback_group.trim() : '',
      enabled: draft.enabled,
    })
  }

  const groups = groupsQuery.data ?? []
  const otherGroupOptions = useMemo(
    () => groups.filter((g) => g.id !== draft.id.trim()),
    [groups, draft.id],
  )

  return (
    <section
      className="space-y-4 rounded-xl border border-border bg-card p-4"
      aria-label="模型能力分组管理"
      data-testid="model-groups-card"
    >
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0 flex-1 space-y-1">
          <div className="flex items-center gap-2">
            <ArrowUpDown size={14.5} className="shrink-0 text-muted-foreground" />
            <h2 className="text-sm font-medium text-foreground">模型能力分组</h2>
            <span className="rounded-full bg-muted px-2 py-0.5 text-[11px] tabular-nums text-muted-foreground">
              {groupsQuery.isLoading ? '读取中…' : `共 ${groups.length} 组`}
            </span>
          </div>
          <p className="text-xs leading-relaxed text-muted-foreground">
            将同能力档位的模型编入一组：主模型配额打满或不可达时，按组内顺序自动切换到健康备选；默认仅同组转移，不会静默降级到弱模型。
          </p>
        </div>

        <button
          type="button"
          onClick={openCreate}
          className="inline-flex h-8 shrink-0 items-center gap-1.5 rounded-lg bg-brand px-3 text-xs font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90"
          data-testid="model-group-create"
        >
          <Plus size={13} strokeWidth={1.8} />
          <span>新建分组</span>
        </button>
      </div>

      {groupsQuery.error && (
        <p className="flex items-center gap-1.5 rounded-lg border border-destructive/30 bg-destructive/10 px-3 py-2 text-xs text-destructive">
          <AlertCircle size={12.5} />
          {(groupsQuery.error as Error).message || '能力分组读取失败'}
        </p>
      )}

      {deleteMutation.error && (
        <p className="flex items-center gap-1.5 rounded-lg border border-destructive/30 bg-destructive/10 px-3 py-2 text-xs text-destructive">
          <AlertCircle size={12.5} />
          {(deleteMutation.error as Error).message || '删除分组失败'}
        </p>
      )}

      <div className="space-y-2">
        {groups.map((group) => {
          const isExpanded = expanded[group.id] ?? false
          const confirmingDelete = confirmDeleteId === group.id
          return (
            <div
              key={group.id}
              className="rounded-lg border border-border bg-background/60"
              data-testid={`model-group-row-${group.id}`}
            >
              <button
                type="button"
                onClick={() => setExpanded((v) => ({ ...v, [group.id]: !isExpanded }))}
                className="flex w-full items-center gap-2 px-3.5 py-2.5 text-left transition-colors hover:bg-muted/35"
              >
                {isExpanded ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                <span className="min-w-0 flex-1 truncate text-xs font-medium text-foreground">
                  {group.name || group.id}
                </span>
                {group.name && group.name !== group.id && (
                  <span className="hidden font-mono text-[10.5px] text-muted-foreground sm:inline">
                    {group.id}
                  </span>
                )}
                <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10.5px] text-muted-foreground">
                  {FALLBACK_POLICY_LABELS[group.fallback_policy]} · {group.members.length} 模型
                </span>
                {!group.enabled && (
                  <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                    已停用
                  </span>
                )}
              </button>
              {isExpanded && (
                <div className="space-y-2 border-t border-border/70 px-3.5 py-2.5 text-xs">
                  {group.description && (
                    <p className="text-[11px] text-muted-foreground">{group.description}</p>
                  )}
                  <ol className="space-y-1">
                    {group.members.map((m, idx) => {
                      const badge = memberHealthBadge(m, healthByModel)
                      return (
                        <li
                          key={`${group.id}-${m}-${idx}`}
                          className="flex items-center gap-2 rounded-md bg-muted/35 px-2.5 py-1.5"
                        >
                          <span className="w-5 shrink-0 font-mono text-[10px] text-muted-foreground">
                            #{idx + 1}
                          </span>
                          <span className="min-w-0 flex-1 truncate font-mono text-[11px] text-foreground">
                            {m}
                          </span>
                          <span
                            className={`shrink-0 text-[10px] ${badge.cls}`}
                            title={badge.title}
                          >
                            {badge.label}
                          </span>
                        </li>
                      )
                    })}
                  </ol>
                  {group.fallback_policy === 'fallback_group' && group.fallback_group && (
                    <p className="text-[11px] text-muted-foreground">
                      兜底分组：<span className="font-mono">{group.fallback_group}</span>
                    </p>
                  )}
                  <div className="flex flex-wrap items-center gap-2 pt-1">
                    <button
                      type="button"
                      onClick={() => openEdit(group)}
                      className="inline-flex h-7 items-center gap-1 rounded-md border border-border px-2.5 text-[11px] text-foreground hover:bg-muted"
                    >
                      <Pencil size={10.5} />
                      <span>编辑</span>
                    </button>
                    {confirmingDelete ? (
                      <div className="flex items-center gap-1">
                        <button
                          type="button"
                          disabled={deleteMutation.isPending}
                          onClick={() => deleteMutation.mutate(group.id)}
                          className="inline-flex h-7 items-center gap-1 rounded-md bg-destructive px-2.5 text-[11px] font-medium text-white hover:opacity-90 disabled:opacity-40"
                        >
                          {deleteMutation.isPending ? '删除中…' : '确认删除'}
                        </button>
                        <button
                          type="button"
                          onClick={() => setConfirmDeleteId('')}
                          className="inline-flex h-7 items-center rounded-md border border-border px-2 text-[11px] text-muted-foreground hover:bg-muted"
                        >
                          取消
                        </button>
                      </div>
                    ) : (
                      <button
                        type="button"
                        onClick={() => setConfirmDeleteId(group.id)}
                        className="inline-flex h-7 items-center gap-1 rounded-md border border-border px-2.5 text-[11px] text-muted-foreground hover:border-destructive/40 hover:bg-destructive/10 hover:text-destructive"
                      >
                        <Trash2 size={10.5} />
                        <span>删除</span>
                      </button>
                    )}
                    <span className="ml-auto inline-flex items-center gap-1 text-[10.5px] text-muted-foreground">
                      <Activity size={10.5} />
                      成员顺序 = 同组故障转移优先级
                    </span>
                  </div>
                </div>
              )}
            </div>
          )
        })}
        {!groupsQuery.isLoading && groups.length === 0 && (
          <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-dashed border-border px-3.5 py-4 text-xs text-muted-foreground">
            <span>
              还没有能力分组。新建一个（如 coding-strong），把同档位模型按优先级排序即可启用同组容灾。
            </span>
            <button
              type="button"
              onClick={openCreate}
              className="shrink-0 font-medium text-foreground hover:underline"
            >
              立即新建
            </button>
          </div>
        )}
      </div>

      <Dialog open={dialogOpen} onOpenChange={setDialogOpen}>
        <DialogContent className="max-h-[90vh] overflow-y-auto sm:max-w-lg">
          <DialogHeader>
            <DialogTitle>{editing ? '编辑能力分组' : '新建能力分组'}</DialogTitle>
            <DialogDescription>
              成员按顺序作为同组故障转移优先级；保存时会校验模型存在性与配置无环。
            </DialogDescription>
          </DialogHeader>
          <form className="space-y-3.5" onSubmit={submit}>
            <div className="grid grid-cols-2 gap-2.5">
              <label className="space-y-1 text-xs">
                <span className="text-muted-foreground">分组 ID</span>
                <Input
                  value={draft.id}
                  disabled={editing}
                  onChange={(e) => setDraft((d) => ({ ...d, id: e.target.value }))}
                  placeholder="coding-strong"
                  className="h-8 font-mono text-xs"
                  required
                />
              </label>
              <label className="space-y-1 text-xs">
                <span className="text-muted-foreground">名称</span>
                <Input
                  value={draft.name}
                  onChange={(e) => setDraft((d) => ({ ...d, name: e.target.value }))}
                  placeholder="研发强档"
                  className="h-8 text-xs"
                />
              </label>
            </div>
            <label className="block space-y-1 text-xs">
              <span className="text-muted-foreground">描述</span>
              <Input
                value={draft.description}
                onChange={(e) => setDraft((d) => ({ ...d, description: e.target.value }))}
                placeholder="同组优先故障转移：旗舰研发模型"
                className="h-8 text-xs"
              />
            </label>

            {/* Priority-ordered member picker */}
            <div className="space-y-2 text-xs">
              <div className="flex items-center justify-between">
                <span className="text-muted-foreground">
                  成员模型（顺序即优先级，已选 {draft.members.length} 个）
                </span>
              </div>

              {draft.members.length > 0 ? (
                <ol className="space-y-1 rounded-lg border border-border bg-muted/20 p-2">
                  {draft.members.map((m, idx) => (
                    <li
                      key={`${m}-${idx}`}
                      className="flex items-center gap-1.5 rounded-md border border-border/70 bg-background px-2.5 py-1.5"
                    >
                      <span className="w-6 shrink-0 font-mono text-[10.5px] text-muted-foreground">
                        #{idx + 1}
                      </span>
                      <span className="min-w-0 flex-1 truncate font-mono text-[11px] text-foreground">
                        {m}
                      </span>
                      {idx === 0 && (
                        <span className="shrink-0 rounded bg-brand/12 px-1.5 py-0.5 text-[9.5px] font-medium text-brand dark:text-brand-bright">
                          主模型
                        </span>
                      )}
                      <button
                        type="button"
                        disabled={idx === 0}
                        onClick={() => moveMember(idx, -1)}
                        aria-label={`上移 ${m}`}
                        className="inline-flex size-5.5 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-30"
                      >
                        <ArrowUp size={11} />
                      </button>
                      <button
                        type="button"
                        disabled={idx === draft.members.length - 1}
                        onClick={() => moveMember(idx, 1)}
                        aria-label={`下移 ${m}`}
                        className="inline-flex size-5.5 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-30"
                      >
                        <ArrowDown size={11} />
                      </button>
                      <button
                        type="button"
                        onClick={() => removeMember(m)}
                        aria-label={`移除 ${m}`}
                        className="inline-flex size-5.5 items-center justify-center rounded text-muted-foreground hover:bg-destructive/10 hover:text-destructive"
                      >
                        <X size={11} />
                      </button>
                    </li>
                  ))}
                </ol>
              ) : (
                <p className="rounded-lg border border-dashed border-border px-3 py-2.5 text-[11px] text-muted-foreground">
                  请从下方已就绪模型中点击添加，或手动输入模型 ID。
                </p>
              )}

              {/* Search & click to add from ready models */}
              <div className="space-y-1.5 rounded-lg border border-border bg-muted/20 p-2.5">
                <div className="relative">
                  <Search
                    size={11.5}
                    className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-muted-foreground"
                  />
                  <Input
                    value={memberSearch}
                    onChange={(e) => setMemberSearch(e.target.value)}
                    placeholder="从已就绪模型中搜索并点击添加…"
                    className="h-7 pl-7 text-[11px]"
                  />
                </div>
                {availableModelChoices.length > 0 ? (
                  <div className="flex max-h-28 flex-wrap gap-1 overflow-y-auto pr-0.5">
                    {availableModelChoices.slice(0, 60).map((choice) => (
                      <button
                        key={choice.id}
                        type="button"
                        onClick={() => addMember(choice.id)}
                        title={`${choice.id} (${choice.providerLabel})`}
                        className="inline-flex max-w-full items-center gap-1 rounded border border-border-accent bg-background px-1.5 py-0.5 font-mono text-[10.5px] text-foreground transition-colors hover:border-brand/40 hover:bg-muted"
                      >
                        <Plus size={10} className="shrink-0 text-muted-foreground" />
                        <span className="truncate">{choice.id}</span>
                      </button>
                    ))}
                  </div>
                ) : (
                  <p className="text-[10.5px] text-muted-foreground">
                    {catalogApiModels.length === 0
                      ? '暂未扫描到已就绪模型，可在下方直接输入模型 ID。'
                      : '没有更多匹配的未选模型。'}
                  </p>
                )}

                <div className="flex items-center gap-1.5 pt-1">
                  <Input
                    value={manualMemberId}
                    onChange={(e) => setManualMemberId(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === 'Enter') {
                        e.preventDefault()
                        addMember(manualMemberId)
                        setManualMemberId('')
                      }
                    }}
                    placeholder="或手动输入模型 ID 后点添加…"
                    className="h-7 flex-1 font-mono text-[11px]"
                  />
                  <button
                    type="button"
                    disabled={!manualMemberId.trim()}
                    onClick={() => {
                      addMember(manualMemberId)
                      setManualMemberId('')
                    }}
                    className="inline-flex h-7 shrink-0 items-center rounded-md border border-border-accent bg-background px-2 text-[11px] text-foreground hover:bg-muted disabled:opacity-40"
                  >
                    添加
                  </button>
                </div>
              </div>
            </div>

            <div className="space-y-1 text-xs">
              <span className="text-muted-foreground">能力标签</span>
              <div className="flex flex-wrap gap-1.5">
                {CAPABILITY_TAG_OPTIONS.map((tag) => {
                  const active = draft.capability_tags.includes(tag)
                  return (
                    <button
                      key={tag}
                      type="button"
                      onClick={() =>
                        setDraft((d) => ({
                          ...d,
                          capability_tags: active
                            ? d.capability_tags.filter((t) => t !== tag)
                            : [...d.capability_tags, tag],
                        }))
                      }
                      className={`inline-flex h-6.5 items-center rounded-full border px-2.5 font-mono text-[10.5px] transition-colors ${
                        active
                          ? 'border-brand/45 bg-brand/12 text-brand dark:text-brand-bright'
                          : 'border-border text-muted-foreground hover:text-foreground'
                      }`}
                    >
                      {tag}
                    </button>
                  )
                })}
              </div>
            </div>

            <div className="grid grid-cols-2 gap-2.5">
              <label className="space-y-1 text-xs">
                <span className="text-muted-foreground">故障转移策略</span>
                <Select
                  value={draft.fallback_policy}
                  onChange={(e) =>
                    setDraft((d) => ({
                      ...d,
                      fallback_policy: e.target.value as LlmModelGroup['fallback_policy'],
                    }))
                  }
                  className="h-8 w-full rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none focus:border-ring"
                >
                  <option value="same_group_only">仅同组（默认，防降级）</option>
                  <option value="allow_cross_group">允许跨组（沿用环境变量兜底）</option>
                  <option value="fallback_group">指定兜底组</option>
                </Select>
              </label>
              {draft.fallback_policy === 'fallback_group' && (
                <label className="space-y-1 text-xs">
                  <span className="text-muted-foreground">兜底分组</span>
                  {otherGroupOptions.length > 0 ? (
                    <Select
                      value={draft.fallback_group}
                      onChange={(e) =>
                        setDraft((d) => ({ ...d, fallback_group: e.target.value }))
                      }
                      className="h-8 w-full rounded-md border border-border bg-background px-2 font-mono text-xs text-foreground outline-none focus:border-ring"
                    >
                      <option value="">请选择兜底分组…</option>
                      {otherGroupOptions.map((g) => (
                        <option key={g.id} value={g.id}>
                          {g.name ? `${g.name} (${g.id})` : g.id}
                        </option>
                      ))}
                    </Select>
                  ) : (
                    <Input
                      value={draft.fallback_group}
                      onChange={(e) =>
                        setDraft((d) => ({ ...d, fallback_group: e.target.value }))
                      }
                      placeholder="fast-lite"
                      className="h-8 font-mono text-xs"
                    />
                  )}
                </label>
              )}
            </div>

            <label className="flex items-center gap-2 text-xs">
              <input
                type="checkbox"
                checked={draft.enabled}
                onChange={(e) => setDraft((d) => ({ ...d, enabled: e.target.checked }))}
                className="size-3.5 accent-brand"
              />
              <span className="text-muted-foreground">启用该分组</span>
            </label>

            {saveMutation.error && (
              <p className="flex items-center gap-1.5 text-xs text-destructive">
                <AlertCircle size={12} />
                {(saveMutation.error as Error).message || '保存失败'}
              </p>
            )}

            <DialogFooter className="gap-2 pt-1">
              <button
                type="button"
                onClick={() => setDialogOpen(false)}
                className="inline-flex h-8 items-center rounded-lg border border-border-accent px-3 text-xs text-foreground hover:bg-muted"
              >
                取消
              </button>
              <button
                type="submit"
                disabled={
                  saveMutation.isPending || !draft.id.trim() || draft.members.length === 0
                }
                className="inline-flex h-8 items-center gap-1 rounded-lg bg-brand px-3 text-xs font-medium text-on-brand shadow-xs hover:bg-brand/90 disabled:opacity-40"
              >
                {saveMutation.isPending ? <Loader2 size={12} className="animate-spin" /> : null}
                {saveMutation.isPending ? '保存中…' : '保存分组'}
              </button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>
    </section>
  )
}
