import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import {
  Activity,
  AlertCircle,
  ArrowUpDown,
  ChevronDown,
  ChevronRight,
  Loader2,
  Pencil,
  Plus,
  Trash2,
} from 'lucide-react'
import { useMemo, useState } from 'react'

import {
  deleteLlmModelGroup,
  listLlmModelGroups,
  fetchRuntimeOverview,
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
  const quotaExhausted = (h.last_error ?? '').includes('quota')
    || (h.last_error ?? '').includes('余额')
    || (h.last_error ?? '').includes('insufficient')
  if (quotaExhausted) {
    return {
      label: '配额耗尽',
      cls: 'text-rose-400',
      title: h.last_error ?? 'quota/billing exhausted',
    }
  }
  if (h.degraded) {
    return {
      label: `降级 ${(h.ok_1h / Math.max(h.total_1h, 1) * 100).toFixed(0)}%`,
      cls: 'text-amber-500',
      title: h.last_error ?? 'degraded',
    }
  }
  if (h.total_1h > 0) {
    return { label: `健康 ${h.ok_1h}/${h.total_1h}`, cls: 'text-emerald-500', title: '近 1 小时成功/总调用' }
  }
  return { label: '无数据', cls: 'text-muted-foreground', title: '近 1 小时无调用' }
}

type GroupDraft = {
  id: string
  name: string
  description: string
  members: string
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
    members: group.members.join('\n'),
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
  members: '',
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

  const groupsQuery = useQuery({
    queryKey: ['llm-model-groups'],
    queryFn: listLlmModelGroups,
  })
  const runtimeQuery = useQuery({
    queryKey: ['runtime-overview-llm-health'],
    queryFn: fetchRuntimeOverview,
  })

  const healthByModel = useMemo(() => {
    const map = new Map<string, RuntimeModelHealth>()
    for (const h of runtimeQuery.data?.llm_health?.models ?? []) {
      map.set(h.model_id, h)
    }
    return map
  }, [runtimeQuery.data])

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
      await qc.invalidateQueries({ queryKey: ['llm-model-groups'] })
    },
  })

  const openCreate = () => {
    setEditing(false)
    setDraft(EMPTY_DRAFT)
    setDialogOpen(true)
  }
  const openEdit = (group: LlmModelGroup) => {
    setEditing(true)
    setDraft(draftFromGroup(group))
    setDialogOpen(true)
  }

  const submit = (e: React.FormEvent) => {
    e.preventDefault()
    saveMutation.mutate({
      id: draft.id.trim(),
      name: draft.name.trim(),
      description: draft.description.trim(),
      members: draft.members
        .split('\n')
        .map((m) => m.trim())
        .filter(Boolean),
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

  return (
    <section className="space-y-2.5" aria-label="模型能力分组管理" data-testid="model-groups-card">
      <div className="flex flex-col gap-0.5">
        <h2 className="flex items-center gap-1.5 text-sm font-medium text-foreground">
          <ArrowUpDown size={14} className="text-primary" />
          模型能力分组
        </h2>
        <p className="text-xs text-muted-foreground">
          将同能力档位的模型编入一组：主模型配额打满或不可达时，按组内顺序自动切换到健康备选；
          默认仅同组转移，不会静默降级到弱模型。
        </p>
      </div>

      <div className="flex items-center justify-between">
        <span className="text-xs text-muted-foreground">
          {groupsQuery.isLoading ? '读取中…' : `共 ${groups.length} 组`}
        </span>
        <button
          type="button"
          onClick={openCreate}
          className="inline-flex h-7 items-center gap-1 rounded-md bg-foreground px-2.5 text-xs font-medium text-background hover:opacity-90"
          data-testid="model-group-create"
        >
          <Plus size={12.5} />
          <span>新建分组</span>
        </button>
      </div>

      {groupsQuery.error && (
        <p className="flex items-center gap-1.5 rounded-lg border border-border bg-muted/40 px-3 py-2 text-xs text-rose-400">
          <AlertCircle size={12.5} />
          {(groupsQuery.error as Error).message || '能力分组读取失败'}
        </p>
      )}

      <div className="space-y-1.5">
        {groups.map((group) => {
          const isExpanded = expanded[group.id] ?? false
          return (
            <div
              key={group.id}
              className="rounded-xl border border-border bg-card/60"
              data-testid={`model-group-row-${group.id}`}
            >
              <button
                type="button"
                onClick={() => setExpanded((v) => ({ ...v, [group.id]: !isExpanded }))}
                className="flex w-full items-center gap-2 px-3 py-2 text-left"
              >
                {isExpanded ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                <span className="min-w-0 flex-1 truncate text-xs font-medium text-foreground">
                  {group.name || group.id}
                </span>
                <span className="shrink-0 text-[10.5px] text-muted-foreground">
                  {FALLBACK_POLICY_LABELS[group.fallback_policy]} · {group.members.length} 模型
                </span>
                {!group.enabled && (
                  <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                    已停用
                  </span>
                )}
              </button>
              {isExpanded && (
                <div className="space-y-1.5 px-3 pb-2.5 text-xs">
                  {group.description && (
                    <p className="text-[11px] text-muted-foreground">{group.description}</p>
                  )}
                  <ol className="space-y-1">
                    {group.members.map((m, idx) => {
                      const badge = memberHealthBadge(m, healthByModel)
                      return (
                        <li
                          key={`${group.id}-${m}-${idx}`}
                          className="flex items-center gap-2 rounded-lg bg-muted/30 px-2.5 py-1.5"
                        >
                          <span className="w-4 shrink-0 text-[10px] text-muted-foreground">
                            {idx + 1}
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
                  <div className="flex items-center gap-2 pt-0.5">
                    <button
                      type="button"
                      onClick={() => openEdit(group)}
                      className="inline-flex h-6.5 items-center gap-1 rounded border border-border px-2 text-[11px] text-foreground hover:bg-muted"
                    >
                      <Pencil size={10.5} />
                      <span>编辑</span>
                    </button>
                    <button
                      type="button"
                      disabled={deleteMutation.isPending}
                      onClick={() => deleteMutation.mutate(group.id)}
                      className="inline-flex h-6.5 items-center gap-1 rounded border border-border px-2 text-[11px] text-muted-foreground hover:border-rose-400/40 hover:text-rose-400 disabled:opacity-40"
                    >
                      <Trash2 size={10.5} />
                      <span>删除</span>
                    </button>
                    <span className="ml-auto inline-flex items-center gap-1 text-[10px] text-muted-foreground">
                      <Activity size={10} />
                      成员顺序 = 同组故障转移优先级
                    </span>
                  </div>
                </div>
              )}
            </div>
          )
        })}
        {!groupsQuery.isLoading && groups.length === 0 && (
          <p className="rounded-xl border border-dashed border-border px-3 py-4 text-center text-xs text-muted-foreground">
            还没有能力分组。新建一个（如 coding-strong），把同档位模型按优先级排序即可启用同组容灾。
          </p>
        )}
      </div>

      <Dialog open={dialogOpen} onOpenChange={setDialogOpen}>
        <DialogContent className="max-w-lg">
          <DialogHeader>
            <DialogTitle>{editing ? '编辑能力分组' : '新建能力分组'}</DialogTitle>
            <DialogDescription>
              成员按顺序作为同组故障转移优先级；保存时会校验模型存在性与配置无环。
            </DialogDescription>
          </DialogHeader>
          <form className="space-y-3" onSubmit={submit}>
            <div className="grid grid-cols-2 gap-2.5">
              <label className="space-y-1 text-xs">
                <span className="text-muted-foreground">分组 ID</span>
                <Input
                  value={draft.id}
                  disabled={editing}
                  onChange={(e) => setDraft((d) => ({ ...d, id: e.target.value }))}
                  placeholder="coding-strong"
                  className="h-8 font-mono text-xs"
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
            <label className="block space-y-1 text-xs">
              <span className="text-muted-foreground">成员模型（每行一个，顺序即优先级）</span>
              <textarea
                value={draft.members}
                onChange={(e) => setDraft((d) => ({ ...d, members: e.target.value }))}
                placeholder={'glm-4.7\nkimi-k2\nmini-max-m2'}
                rows={4}
                className="w-full rounded-md border border-border bg-background px-2.5 py-2 font-mono text-xs text-foreground outline-none focus:border-ring"
              />
            </label>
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
                      className={`inline-flex h-6.5 items-center rounded-full border px-2.5 font-mono text-[10.5px] ${
                        active
                          ? 'border-primary/50 bg-primary/10 text-primary'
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
                <select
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
                </select>
              </label>
              {draft.fallback_policy === 'fallback_group' && (
                <label className="space-y-1 text-xs">
                  <span className="text-muted-foreground">兜底分组 ID</span>
                  <Input
                    value={draft.fallback_group}
                    onChange={(e) => setDraft((d) => ({ ...d, fallback_group: e.target.value }))}
                    placeholder="fast-lite"
                    className="h-8 font-mono text-xs"
                  />
                </label>
              )}
            </div>
            <label className="flex items-center gap-2 text-xs">
              <input
                type="checkbox"
                checked={draft.enabled}
                onChange={(e) => setDraft((d) => ({ ...d, enabled: e.target.checked }))}
                className="size-3.5"
              />
              <span className="text-muted-foreground">启用该分组</span>
            </label>
            {saveMutation.error && (
              <p className="flex items-center gap-1.5 text-xs text-rose-400">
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
                  saveMutation.isPending || !draft.id.trim() || !draft.members.trim()
                }
                className="inline-flex h-8 items-center gap-1 rounded-lg bg-foreground px-3 text-xs font-medium text-background hover:opacity-90 disabled:opacity-40"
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
