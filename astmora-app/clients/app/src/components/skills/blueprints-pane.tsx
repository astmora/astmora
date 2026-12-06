import { useMutation, useQueryClient } from '@tanstack/react-query'
import { useNavigate } from '@tanstack/react-router'
import { Check, Plus } from 'lucide-react'
import { useMemo, useState } from 'react'

import {
  createEmpoweredAgent,
  type CapabilityBlueprint,
  type CapabilityPackSummary,
} from '@/api'
import { CANONICAL_CATEGORIES, categoryLabel, normalizeCategorySlug } from '@/lib/categories'

import { messageOf, packBaseId, triggerLabel } from './utils'

export function BlueprintsPane({
  blueprints,
  packs,
  existingAgentIds,
  onOpenPack,
}: {
  blueprints: CapabilityBlueprint[]
  packs: CapabilityPackSummary[]
  existingAgentIds: Set<string>
  onOpenPack: (packId: string) => void
}) {
  const navigate = useNavigate()
  const queryClient = useQueryClient()
  const [spawningId, setSpawningId] = useState<string>('')
  const [customId, setCustomId] = useState('')
  const [customName, setCustomName] = useState('')
  const [categoryFilter, setCategoryFilter] = useState('all')
  const [error, setError] = useState('')

  const packNameMap = useMemo(() => new Map(packs.map((p) => [p.id, p.name])), [packs])
  const bpCategoryCounts = useMemo(() => {
    const counts = new Map<string, number>()
    for (const bp of blueprints) {
      const slug = normalizeCategorySlug(bp.category)
      counts.set(slug, (counts.get(slug) ?? 0) + 1)
    }
    return counts
  }, [blueprints])
  const visibleBlueprints = useMemo(
    () =>
      categoryFilter === 'all'
        ? blueprints
        : blueprints.filter((bp) => normalizeCategorySlug(bp.category) === categoryFilter),
    [blueprints, categoryFilter],
  )

  const spawn = useMutation({
    mutationFn: async (bp: CapabilityBlueprint) => {
      const id = customId.trim() || bp.id
      const name = customName.trim() || bp.name
      return createEmpoweredAgent({
        id,
        name,
        description: bp.description,
        category: bp.category,
        empowerment: {
          preset: bp.id,
          category: bp.category,
          persona: bp.persona,
          workflow: bp.workflow,
          skill_packs: bp.capabilityPacks,
          trigger: bp.trigger,
        },
      })
    },
    onSuccess: (created) => {
      setSpawningId('')
      setError('')
      void queryClient.invalidateQueries({ queryKey: ['agents'] })
      void queryClient.invalidateQueries({ queryKey: ['capability-catalog'] })
      void navigate({ to: '/', search: { agent: created.id, window: 'main' } })
    },
    onError: (reason) => {
      setError(messageOf(reason, '按模板创建智能体失败'))
    },
  })

  function openSpawnForm(bp: CapabilityBlueprint) {
    setError('')
    let candidate = bp.id
    let suffix = 2
    while (existingAgentIds.has(candidate)) {
      candidate = `${bp.id}-${suffix}`
      suffix += 1
    }
    setCustomId(candidate)
    setCustomName(bp.name)
    setSpawningId(bp.id)
  }

  return (
    <div className="min-h-0 flex-1 overflow-y-auto px-4 py-4 md:px-6 md:py-5">
      <div className="w-full max-w-6xl space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-1.5" role="group" aria-label="按领域筛选角色模板">
            <button
              type="button"
              onClick={() => setCategoryFilter('all')}
              className={`inline-flex h-7 items-center gap-1 rounded-full border px-2.5 text-xs transition-colors ${
                categoryFilter === 'all'
                  ? 'border-foreground bg-foreground text-background'
                  : 'border-border bg-card text-muted-foreground hover:border-border-accent hover:text-foreground'
              }`}
            >
              <span>全部</span>
              <span className="tabular-nums opacity-75">{blueprints.length}</span>
            </button>
            {CANONICAL_CATEGORIES.filter((c) => (bpCategoryCounts.get(c.slug) ?? 0) > 0).map((cat) => {
              const count = bpCategoryCounts.get(cat.slug) ?? 0
              const active = categoryFilter === cat.slug
              return (
                <button
                  key={cat.slug}
                  type="button"
                  onClick={() => setCategoryFilter(active ? 'all' : cat.slug)}
                  className={`inline-flex h-7 items-center gap-1 rounded-full border px-2.5 text-xs transition-colors ${
                    active
                      ? 'border-foreground bg-foreground text-background'
                      : 'border-border bg-card text-muted-foreground hover:border-border-accent hover:text-foreground'
                  }`}
                >
                  <span>{cat.label}</span>
                  <span className="tabular-nums opacity-75">{count}</span>
                </button>
              )
            })}
          </div>
          <span className="text-xs text-muted-foreground">选择模板即可一键创建预配好能力包的智能体</span>
        </div>
        <div className="grid w-full gap-3 sm:grid-cols-2 lg:grid-cols-3">
          {visibleBlueprints.map((bp) => {
            const isFormOpen = spawningId === bp.id
            const alreadyExists = existingAgentIds.has(bp.id)
            return (
              <div
                key={bp.id}
                className="flex flex-col rounded-lg border border-border bg-card p-4 transition-colors hover:border-border-accent"
              >
                <div className="flex items-start justify-between gap-2">
                  <div className="min-w-0">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <h3 className="truncate text-sm font-medium text-foreground">{bp.name}</h3>
                      <span className="rounded bg-muted px-1.5 py-0.5 text-[10.5px] text-muted-foreground">
                        {categoryLabel(bp.category)}
                      </span>
                    </div>
                    <p className="font-mono text-[11px] text-muted-foreground">{bp.id}</p>
                  </div>
                  <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[11px] text-muted-foreground">
                    {triggerLabel(bp.trigger)}
                  </span>
                </div>

                <p className="mt-2 flex-1 text-xs leading-5 text-muted-foreground">{bp.description}</p>

                <div className="mt-3 flex flex-wrap gap-1">
                  {bp.capabilityPacks.map((spec) => {
                    const base = packBaseId(spec)
                    const label = packNameMap.get(base)
                    const hasSubset = spec.includes('[')
                    return (
                      <button
                        key={spec}
                        type="button"
                        title={spec}
                        onClick={() => onOpenPack(base)}
                        className="rounded border border-border bg-background px-1.5 py-0.5 font-mono text-[11px] text-foreground transition-colors hover:bg-muted"
                      >
                        {label ? `${base}` : base}
                        {hasSubset ? ' ✦' : ''}
                      </button>
                    )
                  })}
                </div>

                <div className="mt-3 flex items-center justify-between gap-2 border-t border-border/70 pt-3">
                  <span className="truncate font-mono text-[11px] text-muted-foreground">
                    {bp.persona} / {bp.workflow}
                  </span>
                  {!isFormOpen && (
                    <button
                      type="button"
                      onClick={() => openSpawnForm(bp)}
                      className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md bg-foreground px-2.5 text-xs font-normal text-background transition-opacity hover:opacity-90"
                    >
                      <Plus size={12} />
                      <span>{alreadyExists ? '再建一个' : '按模板创建'}</span>
                    </button>
                  )}
                </div>

                {isFormOpen && (
                  <form
                    className="mt-3 space-y-2 rounded-md border border-border bg-muted/30 p-2.5"
                    onSubmit={(event) => {
                      event.preventDefault()
                      spawn.mutate(bp)
                    }}
                  >
                    <div className="grid grid-cols-2 gap-2">
                      <label className="space-y-1 text-[11px] text-muted-foreground">
                        <span>专家 ID</span>
                        <input
                          required
                          value={customId}
                          onChange={(e) => setCustomId(e.target.value)}
                          className="h-7 w-full rounded border border-border bg-background px-2 font-mono text-xs text-foreground outline-none focus:border-border-accent"
                        />
                      </label>
                      <label className="space-y-1 text-[11px] text-muted-foreground">
                        <span>显示名称</span>
                        <input
                          required
                          value={customName}
                          onChange={(e) => setCustomName(e.target.value)}
                          className="h-7 w-full rounded border border-border bg-background px-2 text-xs text-foreground outline-none focus:border-border-accent"
                        />
                      </label>
                    </div>
                    {error && <p className="text-xs text-destructive">{error}</p>}
                    <div className="flex items-center justify-end gap-1.5">
                      <button
                        type="button"
                        onClick={() => setSpawningId('')}
                        className="h-7 rounded-md border border-border px-2.5 text-xs text-muted-foreground hover:bg-muted"
                      >
                        取消
                      </button>
                      <button
                        type="submit"
                        disabled={spawn.isPending}
                        className="inline-flex h-7 items-center gap-1 rounded-md bg-foreground px-2.5 text-xs text-background disabled:opacity-50"
                      >
                        <Check size={12} />
                        <span>{spawn.isPending ? '创建中…' : '确认创建并对话'}</span>
                      </button>
                    </div>
                  </form>
                )}
              </div>
            )
          })}
        </div>
      </div>
    </div>
  )
}
