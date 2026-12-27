import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { Check, Puzzle, Search } from 'lucide-react'
import { useMemo, useState } from 'react'

import { fetchPlugins } from '@/components/plugins/api'
import { categoryLabel } from '@/lib/categories'
import { isExtensionPlugin, isWorkbenchAppPlugin } from '@/lib/plugin-kind'

export function AgentPluginSelector({
  selected,
  onToggle,
}: {
  selected: string[]
  onToggle: (pluginId: string) => void
}) {
  const [filter, setFilter] = useState('')
  const pluginsQuery = useQuery({
    queryKey: ['plugins'],
    queryFn: fetchPlugins,
    staleTime: 10_000,
    retry: false,
  })

  const allPlugins = pluginsQuery.data?.plugins ?? []
  const enabledPlugins = useMemo(
    () => allPlugins.filter((p) => p.status.enabled),
    [allPlugins],
  )
  const selectedSet = useMemo(
    () => new Set(selected.map((s) => s.toLowerCase())),
    [selected],
  )

  const needle = filter.trim().toLowerCase()
  const sorted = useMemo(() => {
    const filtered = enabledPlugins.filter((rec) => {
      if (!needle) return true
      return (
        rec.manifest.id.toLowerCase().includes(needle) ||
        rec.manifest.name.toLowerCase().includes(needle) ||
        rec.manifest.description.toLowerCase().includes(needle)
      )
    })
    return filtered.sort((a, b) => {
      const aSel = selectedSet.has(a.manifest.id.toLowerCase()) ? 0 : 1
      const bSel = selectedSet.has(b.manifest.id.toLowerCase()) ? 0 : 1
      if (aSel !== bSel) return aSel - bSel
      return a.manifest.id.localeCompare(b.manifest.id)
    })
  }, [enabledPlugins, needle, selectedSet])

  return (
    <div className="space-y-2 rounded-lg border border-border bg-muted/20 p-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-1.5 text-xs font-medium text-foreground">
          <Puzzle size={13} className="text-muted-foreground" />
          <span>装配技能与应用能力</span>
          <span className="rounded bg-muted px-1.5 py-0.5 text-[10.5px] font-normal tabular-nums text-muted-foreground">
            已选 {selected.length} · 可用 {enabledPlugins.length}
          </span>
        </div>
        <Link
          to="/plugins"
          className="text-[11px] text-muted-foreground underline-offset-4 hover:text-foreground hover:underline"
        >
          能力中心
        </Link>
      </div>

      {enabledPlugins.length > 6 && (
        <label className="flex h-7 items-center rounded-md border border-border bg-card px-2 focus-within:border-border-accent">
          <Search size={12} className="me-1.5 shrink-0 text-muted-foreground" />
          <input
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
            placeholder="筛选技能、应用能力或 ID…"
            className="w-full bg-transparent text-xs text-foreground placeholder:text-muted-foreground outline-none"
          />
        </label>
      )}

      {pluginsQuery.isLoading ? (
        <p className="text-xs text-muted-foreground">正在加载可用能力…</p>
      ) : sorted.length === 0 ? (
        <p className="text-xs text-muted-foreground">
          {enabledPlugins.length === 0
            ? '暂无已启用的技能或应用能力，请先前往「能力中心」或「应用中心」安装启用。'
            : '没有匹配的已启用能力。'}
        </p>
      ) : (
        <div className="grid max-h-52 gap-1.5 overflow-y-auto pr-0.5 sm:grid-cols-2">
          {sorted.map((rec) => {
            const checked = selectedSet.has(rec.manifest.id.toLowerCase())
            return (
              <button
                key={rec.manifest.id}
                type="button"
                onClick={() => onToggle(rec.manifest.id)}
                className={`flex items-start gap-2 rounded-md border px-2.5 py-1.5 text-left transition-colors ${
                  checked
                    ? 'border-foreground bg-foreground/5 text-foreground'
                    : 'border-border bg-card text-foreground/85 hover:border-border-accent'
                }`}
              >
                <span
                  className={`mt-0.5 flex size-4 shrink-0 items-center justify-center rounded border ${
                    checked
                      ? 'border-foreground bg-foreground text-background'
                      : 'border-border bg-background'
                  }`}
                >
                  {checked && <Check size={10} />}
                </span>
                <span className="min-w-0 flex-1">
                  <span className="flex items-center gap-1.5">
                    <span className="truncate text-xs font-medium">{rec.manifest.name}</span>
                    {isWorkbenchAppPlugin(rec) ? (
                      <span className="shrink-0 rounded bg-brand/10 px-1 py-0.25 text-[10px] font-medium text-brand dark:text-brand-bright">
                        应用能力
                      </span>
                    ) : isExtensionPlugin(rec) ? (
                      <span className="shrink-0 rounded bg-amber-500/12 px-1 py-0.25 text-[10px] font-medium text-amber-700 dark:text-amber-300">
                        扩展
                      </span>
                    ) : (
                      <span className="shrink-0 rounded bg-muted px-1 py-0.25 text-[10px] text-muted-foreground">
                        {categoryLabel(rec.manifest.category)}
                      </span>
                    )}
                  </span>
                  <span className="block truncate font-mono text-[10.5px] text-muted-foreground">
                    {rec.manifest.id}
                  </span>
                </span>
              </button>
            )
          })}
        </div>
      )}
    </div>
  )
}
