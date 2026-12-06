import { useMutation, useQueryClient } from '@tanstack/react-query'
import { ChevronRight, Cpu, GitFork, Lock, Plus, Search, Zap } from 'lucide-react'
import { useMemo, useState } from 'react'

import {
  grantSkills,
  type AgentSkills,
  type CapabilityCatalog,
  type CapabilityPackSummary,
} from '@/api'
import { Face } from '@/face'
import { CANONICAL_CATEGORIES, categoryLabel, categoryMeta, normalizeCategorySlug } from '@/lib/categories'

import { HUB_ID, messageOf, packBaseId } from './utils'

export function PackChecklist({
  agent,
  packs,
  activePackId,
  onOpen,
  onCreateSop,
}: {
  agent: AgentSkills
  packs: CapabilityPackSummary[]
  activePackId: string
  onOpen: (packId: string) => void
  onCreateSop?: () => void
}) {
  const queryClient = useQueryClient()
  const [filter, setFilter] = useState('')
  const [categoryFilter, setCategoryFilter] = useState('all')
  const [error, setError] = useState('')
  const isHub = agent.id === HUB_ID

  const grant = useMutation({
    mutationFn: (nextPacks: string[]) => grantSkills(agent.id, nextPacks),
    onMutate: async (nextPacks) => {
      setError('')
      await queryClient.cancelQueries({ queryKey: ['capability-catalog'] })
      const previous = queryClient.getQueryData<CapabilityCatalog>(['capability-catalog'])
      queryClient.setQueryData<CapabilityCatalog>(['capability-catalog'], (current) => {
        if (!current) return current
        return {
          ...current,
          agents: current.agents.map((item) =>
            item.id === agent.id ? { ...item, grantedSkills: nextPacks } : item,
          ),
        }
      })
      return { previous }
    },
    onError: (reason, _nextPacks, context) => {
      if (context?.previous) queryClient.setQueryData(['capability-catalog'], context.previous)
      setError(messageOf(reason, '没有保存能力包配置'))
    },
    onSuccess: (saved) => {
      queryClient.setQueryData<CapabilityCatalog>(['capability-catalog'], (current) => {
        if (!current) return current
        return {
          ...current,
          agents: current.agents.map((item) =>
            item.id === agent.id ? { ...item, grantedSkills: saved } : item,
          ),
        }
      })
      void queryClient.invalidateQueries({ queryKey: ['agents'] })
    },
  })

  function mountedSpecFor(packId: string): string | undefined {
    return agent.grantedSkills.find((entry) => packBaseId(entry) === packId)
  }

  function toggle(pack: CapabilityPackSummary) {
    if (grant.isPending) return
    const locked = pack.reserved && !isHub
    if (locked) return
    const existing = mountedSpecFor(pack.id)
    const next = existing
      ? agent.grantedSkills.filter((entry) => packBaseId(entry) !== pack.id)
      : [...agent.grantedSkills, pack.id]
    grant.mutate(next)
  }

  const needle = filter.trim().toLowerCase()
  const categoryCounts = useMemo(() => {
    const counts = new Map<string, number>()
    for (const p of packs) {
      const slug = normalizeCategorySlug(p.category)
      counts.set(slug, (counts.get(slug) ?? 0) + 1)
    }
    return counts
  }, [packs])

  const visible = packs.filter((pack) => {
    const slug = normalizeCategorySlug(pack.category)
    if (categoryFilter !== 'all' && slug !== categoryFilter) return false
    if (!needle) return true
    return (
      pack.id.toLowerCase().includes(needle) ||
      pack.name.toLowerCase().includes(needle) ||
      pack.description.toLowerCase().includes(needle) ||
      slug.includes(needle) ||
      categoryLabel(slug).toLowerCase().includes(needle) ||
      pack.tags.some((t) => t.toLowerCase().includes(needle)) ||
      pack.mainSkills.some((s) => s.toLowerCase().includes(needle)) ||
      pack.forkSkills.some((s) => s.toLowerCase().includes(needle))
    )
  })

  const groupedByCategory = useMemo(() => {
    const buckets = new Map<string, CapabilityPackSummary[]>()
    for (const p of visible) {
      const slug = normalizeCategorySlug(p.category)
      const list = buckets.get(slug) ?? []
      list.push(p)
      buckets.set(slug, list)
    }
    const ordered: { slug: string; title: string; subtitle: string; items: CapabilityPackSummary[] }[] = []
    for (const meta of CANONICAL_CATEGORIES) {
      const items = buckets.get(meta.slug)
      if (items && items.length > 0) {
        ordered.push({ slug: meta.slug, title: meta.label, subtitle: meta.subtitle, items })
        buckets.delete(meta.slug)
      }
    }
    for (const [slug, items] of buckets.entries()) {
      const meta = categoryMeta(slug)
      ordered.push({ slug, title: meta.label, subtitle: meta.subtitle, items })
    }
    return ordered
  }, [visible])

  const renderGroup = (title: string, subtitle: string, items: CapabilityPackSummary[]) => {
    if (items.length === 0) return null
    const gridClass = activePackId
      ? 'grid gap-2.5 2xl:grid-cols-2'
      : 'grid gap-3 md:grid-cols-2 2xl:grid-cols-3'
    return (
      <section className="space-y-2.5">
        <div className="flex items-baseline justify-between gap-2 px-0.5">
          <h3 className="text-xs font-medium text-muted-foreground">
            {title}
            <span className="ms-1.5 tabular-nums">· {items.length}</span>
          </h3>
          <span className="text-[11px] text-muted-foreground">{subtitle}</span>
        </div>
        <ul className={gridClass}>
          {items.map((pack) => {
            const mountedSpec = mountedSpecFor(pack.id)
            const checked = Boolean(mountedSpec)
            const isSelective = Boolean(mountedSpec && mountedSpec.includes('['))
            const locked = pack.reserved && !isHub
            const focused = activePackId === pack.id
            return (
              <li
                key={pack.id}
                className={`flex flex-col rounded-lg border px-3.5 py-3 transition-colors ${
                  focused
                    ? 'border-border-accent bg-muted/70'
                    : locked
                      ? 'border-border bg-card opacity-60'
                      : 'border-border bg-card hover:border-border-accent hover:bg-muted/30'
                }`}
              >
                <div className="flex items-start gap-2.5">
                  <input
                    type="checkbox"
                    className="mt-0.5 size-4 shrink-0 cursor-pointer accent-foreground disabled:cursor-not-allowed"
                    aria-label={pack.name}
                    checked={checked}
                    disabled={locked || grant.isPending}
                    onChange={() => toggle(pack)}
                  />
                  <div className="min-w-0 flex-1">
                    <div className="flex min-w-0 items-center gap-1.5">
                      <button
                        type="button"
                        className="truncate text-left text-sm font-medium text-foreground hover:underline"
                        onClick={() => onOpen(pack.id)}
                      >
                        {pack.name}
                      </button>
                      {pack.reserved && (
                        <span className="inline-flex shrink-0 items-center gap-1 rounded bg-muted px-1.5 py-0.5 text-[10.5px] text-muted-foreground">
                          <Lock size={10} strokeWidth={1.5} aria-hidden="true" />
                          中枢专属
                        </span>
                      )}
                      {isSelective && mountedSpec && (
                        <span
                          title={mountedSpec}
                          className="shrink-0 rounded border border-border bg-background px-1.5 py-0.5 font-mono text-[10px] text-foreground"
                        >
                          精选子集
                        </span>
                      )}
                    </div>
                    <div className="mt-0.5 flex flex-wrap items-center gap-1.5 text-[11px] text-muted-foreground">
                      <span className="font-mono">{pack.id}</span>
                      <span>·</span>
                      <span className="tabular-nums">{pack.skillCount} 技能</span>
                      <span>·</span>
                      <span className="font-mono">v{pack.version}</span>
                    </div>
                  </div>
                  <button
                    type="button"
                    className="inline-flex h-6.5 shrink-0 items-center gap-0.5 rounded-md px-1.5 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                    onClick={() => onOpen(pack.id)}
                  >
                    <span>详情</span>
                    <ChevronRight size={13} strokeWidth={1.5} />
                  </button>
                </div>

                {pack.description && (
                  <p className="mt-1.5 flex-1 text-xs leading-5 text-muted-foreground">{pack.description}</p>
                )}

                <div className="mt-2.5 flex flex-wrap items-center gap-1.5 border-t border-border/60 pt-2">
                  {pack.mainSkills.length > 0 && (
                    <span className="inline-flex items-center gap-1 rounded border border-border/80 bg-background px-1.5 py-0.5 text-[11px] text-muted-foreground">
                      <Zap size={10} className="text-amber-500" />
                      <span>常驻 {pack.mainSkills.length}</span>
                      <span className="font-mono text-[10px] opacity-80">
                        {pack.mainSkills.slice(0, 2).join(' · ')}
                        {pack.mainSkills.length > 2 ? ' …' : ''}
                      </span>
                    </span>
                  )}
                  {pack.forkSkills.length > 0 && (
                    <span className="inline-flex items-center gap-1 rounded border border-border/80 bg-background px-1.5 py-0.5 text-[11px] text-muted-foreground">
                      <GitFork size={10} className="text-sky-500" />
                      <span>按需 {pack.forkSkills.length}</span>
                      <span className="font-mono text-[10px] opacity-80">
                        {pack.forkSkills.slice(0, 2).join(' · ')}
                        {pack.forkSkills.length > 2 ? ' …' : ''}
                      </span>
                    </span>
                  )}
                  {pack.tags.slice(0, 3).map((tag) => (
                    <span
                      key={tag}
                      className="rounded bg-muted/60 px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground"
                    >
                      #{tag}
                    </span>
                  ))}
                </div>
              </li>
            )
          })}
        </ul>
      </section>
    )
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col" aria-label="能力包配置">
      <div className="hidden h-11 shrink-0 items-center justify-between gap-3 border-b border-border px-5 md:flex">
        <div className="flex min-w-0 items-center gap-2">
          <Face name={agent.name || agent.id} seed={agent.id} className="size-5 text-[10px]" />
          <h2 className="truncate text-sm font-medium text-foreground">{agent.name || agent.id}</h2>
          <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-[11px] text-muted-foreground">
            {agent.id}
          </span>
        </div>
        <div className="flex shrink-0 items-center gap-2">
          <span className="me-1 text-xs tabular-nums text-muted-foreground">
            {isHub && agent.grantedSkills.length === 0
              ? '按需全局编排'
              : `已挂载 ${agent.grantedSkills.length} 个能力包`}
          </span>
          <label className="flex h-7 w-48 items-center rounded-md border border-border bg-card px-2 focus-within:border-border-accent">
            <Search size={12.5} strokeWidth={1.5} className="me-1.5 shrink-0 text-muted-foreground" />
            <input
              aria-label="筛选能力包或子技能"
              value={filter}
              placeholder="筛选能力包或子技能"
              onChange={(event) => setFilter(event.target.value)}
              className="w-full bg-transparent text-xs text-foreground placeholder:text-muted-foreground outline-none"
            />
          </label>
          {onCreateSop && (
            <button
              type="button"
              onClick={onCreateSop}
              className="inline-flex h-7 shrink-0 items-center gap-1 rounded-md bg-foreground px-2.5 text-xs font-medium text-background transition-opacity hover:opacity-90"
            >
              <Plus size={12.5} />
              <span>新建技能包</span>
            </button>
          )}
        </div>
      </div>

      <div className="px-3 pt-3 md:hidden">
        <label className="flex h-8 items-center rounded-md border border-border bg-card px-2.5 focus-within:border-border-accent">
          <Search size={14} strokeWidth={1.5} className="me-2 shrink-0 text-muted-foreground" />
          <input
            aria-label="筛选能力包"
            value={filter}
            placeholder="筛选能力包或子技能"
            onChange={(event) => setFilter(event.target.value)}
            className="w-full bg-transparent text-sm outline-none"
          />
        </label>
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto px-4 py-4 md:px-6 md:py-5">
        <div className="w-full max-w-6xl space-y-5">
          {isHub && (
            <div className="flex items-start gap-2.5 rounded-lg border border-border bg-muted/40 px-3.5 py-2.5 text-xs leading-5 text-muted-foreground">
              <Cpu size={14} className="mt-0.5 shrink-0 text-foreground" />
              <p>
                <strong className="font-medium text-foreground">智能中枢</strong> 负责全局统筹与按需调度专家，默认保持极轻；你仍可点击任意能力包查看详情，或按需勾选挂载。
              </p>
            </div>
          )}
          <div className="flex flex-wrap items-center gap-1.5" role="group" aria-label="按领域分类筛选">
            <button
              type="button"
              onClick={() => setCategoryFilter('all')}
              className={`inline-flex h-6.5 items-center gap-1 rounded-full border px-2.5 text-xs transition-colors ${
                categoryFilter === 'all'
                  ? 'border-foreground bg-foreground text-background'
                  : 'border-border bg-card text-muted-foreground hover:border-border-accent hover:text-foreground'
              }`}
            >
              <span>全部</span>
              <span className="tabular-nums opacity-75">{packs.length}</span>
            </button>
            {CANONICAL_CATEGORIES.filter((c) => (categoryCounts.get(c.slug) ?? 0) > 0).map((cat) => {
              const count = categoryCounts.get(cat.slug) ?? 0
              const active = categoryFilter === cat.slug
              return (
                <button
                  key={cat.slug}
                  type="button"
                  onClick={() => setCategoryFilter(active ? 'all' : cat.slug)}
                  className={`inline-flex h-6.5 items-center gap-1 rounded-full border px-2.5 text-xs transition-colors ${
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
          {error && (
            <p className="text-sm text-destructive" role="alert">
              {error}
            </p>
          )}
          {visible.length === 0 && (
            <p className="text-sm text-muted-foreground">没有匹配的能力包或子技能。</p>
          )}
          {groupedByCategory.map((group) => (
            <div key={group.slug}>{renderGroup(group.title, group.subtitle, group.items)}</div>
          ))}
        </div>
      </div>
    </div>
  )
}
