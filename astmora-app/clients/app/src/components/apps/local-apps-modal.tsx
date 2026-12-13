import { Check, Loader2, Monitor, Play, Plus, RefreshCw, Search } from 'lucide-react'
import { useCallback, useEffect, useMemo, useState } from 'react'

import {
  discoverLocalDesktopApps,
  launchLocalDesktopApp,
  type AppGroup,
  type AppItem,
  type DiscoveredLocalApp,
  type UpsertAppItemInput,
} from '@/components/apps/api'
import { AppTileIcon } from '@/components/apps/app-icon'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'

export function LocalAppsModal({
  open,
  onOpenChange,
  groups,
  existingItems,
  onAddApp,
  onNotify,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  groups: AppGroup[]
  existingItems: AppItem[]
  onAddApp: (input: UpsertAppItemInput) => Promise<void>
  onNotify: (msg: string, isError?: boolean) => void
}) {
  const [apps, setApps] = useState<DiscoveredLocalApp[]>([])
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState('')
  const [query, setQuery] = useState('')
  const [category, setCategory] = useState('全部')
  const [targetGroupId, setTargetGroupId] = useState('')
  const [addingId, setAddingId] = useState<string | null>(null)

  useEffect(() => {
    if (!targetGroupId && groups.length > 0) {
      setTargetGroupId(groups[0].id)
    }
  }, [groups, targetGroupId])

  const scan = useCallback(async () => {
    setLoading(true)
    setError('')
    try {
      const list = await discoverLocalDesktopApps()
      setApps(list)
    } catch (err) {
      setError(err instanceof Error ? err.message : '扫描本机应用失败')
    } finally {
      setLoading(false)
    }
  }, [])

  useEffect(() => {
    if (!open) return
    setQuery('')
    setCategory('全部')
    if (apps.length === 0) {
      void scan()
    }
  }, [apps.length, open, scan])

  const existingTargets = useMemo(() => {
    const set = new Set<string>()
    for (const item of existingItems) {
      if (item.kind === 'local') {
        set.add(item.target.trim().toLowerCase())
      }
    }
    return set
  }, [existingItems])

  const categories = useMemo(() => {
    const counts = new Map<string, number>()
    for (const app of apps) {
      counts.set(app.category, (counts.get(app.category) ?? 0) + 1)
    }
    return ['全部', ...Array.from(counts.keys())]
  }, [apps])

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase()
    return apps.filter((app) => {
      if (category !== '全部' && app.category !== category) return false
      if (!q) return true
      return (
        app.name.toLowerCase().includes(q) ||
        app.subtitle.toLowerCase().includes(q) ||
        app.id.toLowerCase().includes(q) ||
        app.target.toLowerCase().includes(q)
      )
    })
  }, [apps, category, query])

  const isAdded = (app: DiscoveredLocalApp) => {
    const targetLow = app.target.trim().toLowerCase()
    const idLow = app.id.trim().toLowerCase()
    return (
      existingTargets.has(targetLow) ||
      existingTargets.has(idLow) ||
      (idLow.includes('wechat') && existingTargets.has('wechat'))
    )
  }

  const handleAdd = async (app: DiscoveredLocalApp) => {
    setAddingId(app.id)
    try {
      await onAddApp({
        group_id: targetGroupId || groups[0]?.id || '',
        title: app.name,
        subtitle: app.subtitle || '本机桌面应用',
        kind: 'local',
        target: app.target,
        open_mode: 'external',
        icon_kind: app.icon_data_url ? 'image' : 'lucide',
        icon_value: app.icon_data_url || 'app-window',
        accent_color: '#07c160',
        os_hint: (app.os as 'linux' | 'windows' | 'macos') || 'all',
        pinned: false,
      })
      onNotify(`已添加本机应用：${app.name}`)
    } catch (err) {
      onNotify(err instanceof Error ? err.message : '添加失败', true)
    } finally {
      setAddingId(null)
    }
  }

  const handleTestLaunch = async (app: DiscoveredLocalApp) => {
    try {
      await launchLocalDesktopApp(app.target)
      onNotify(`已拉起：${app.name}`)
    } catch (err) {
      onNotify(err instanceof Error ? err.message : `拉起 ${app.name} 失败`, true)
    }
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="flex max-h-[85vh] flex-col overflow-hidden sm:max-w-[680px]">
        <DialogHeader className="shrink-0">
          <DialogTitle className="flex items-center gap-2 text-[15px]">
            <Monitor size={16} className="text-muted-foreground" />
            <span>扫描本机已安装应用</span>
            {apps.length > 0 && (
              <span className="rounded-full bg-muted px-2 py-0.5 text-[11px] font-normal text-muted-foreground tabular-nums">
                共发现 {apps.length} 个
              </span>
            )}
          </DialogTitle>
          <DialogDescription className="text-[12.5px]">
            一键将本机安装的软件（如浏览器、编辑器、终端等）固定到 Astmora 应用启动台。
          </DialogDescription>
        </DialogHeader>

        {/* Controls */}
        <div className="flex shrink-0 flex-wrap items-center gap-2">
          <div className="relative min-w-[200px] flex-1">
            <Search
              size={14}
              className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-muted-foreground"
            />
            <Input
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="搜索软件名称（如 Code、Chrome、Terminal…）"
              className="h-8 pl-8 text-[12.5px]"
            />
          </div>

          <select
            value={targetGroupId}
            onChange={(e) => setTargetGroupId(e.target.value)}
            aria-label="添加到分组"
            className="h-8 rounded-lg border border-border-accent/90 bg-card/85 px-2 text-[12px] text-foreground outline-none dark:bg-input/70"
          >
            {groups.map((g) => (
              <option key={g.id} value={g.id}>
                加入：{g.name}
              </option>
            ))}
          </select>

          <button
            type="button"
            onClick={() => void scan()}
            disabled={loading}
            className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-background px-2.5 text-[12px] text-muted-foreground transition-colors hover:bg-accent hover:text-foreground disabled:opacity-50"
          >
            <RefreshCw size={13} className={loading ? 'animate-spin' : ''} />
            重新扫描
          </button>
        </div>

        {/* Category Pills */}
        {categories.length > 1 && (
          <div className="flex shrink-0 flex-wrap gap-1.5">
            {categories.map((cat) => (
              <button
                key={cat}
                type="button"
                onClick={() => setCategory(cat)}
                className={`rounded-full px-2.5 py-0.5 text-[11.5px] transition-colors ${
                  category === cat
                    ? 'bg-foreground text-background font-medium'
                    : 'bg-muted/60 text-muted-foreground hover:bg-accent hover:text-foreground'
                }`}
              >
                {cat}
              </button>
            ))}
          </div>
        )}

        {/* List */}
        <div className="min-h-[260px] flex-1 overflow-y-auto pr-1">
          {loading ? (
            <div className="flex h-52 items-center justify-center gap-2 text-[13px] text-muted-foreground">
              <Loader2 size={16} className="animate-spin" />
              正在扫描本机应用程序…
            </div>
          ) : error ? (
            <div className="flex h-52 flex-col items-center justify-center gap-2 text-center">
              <p className="max-w-md text-[12.5px] text-destructive">{error}</p>
            </div>
          ) : filtered.length === 0 ? (
            <div className="flex h-52 items-center justify-center text-[13px] text-muted-foreground">
              没有找到匹配的本机应用
            </div>
          ) : (
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
              {filtered.map((app) => {
                const added = isAdded(app)
                const busy = addingId === app.id
                return (
                  <div
                    key={app.target}
                    className="group flex items-center gap-2.5 rounded-lg border border-border/75 bg-card/70 p-2.5 transition-colors hover:border-border-accent hover:bg-card"
                  >
                    <AppTileIcon
                      item={{
                        title: app.name,
                        kind: 'local',
                        target: app.target,
                        lan_url: '',
                        icon_kind: app.icon_data_url ? 'image' : 'lucide',
                        icon_value: app.icon_data_url || 'app-window',
                        accent_color: '',
                      }}
                      size="md"
                    />
                    <div className="min-w-0 flex-1">
                      <div className="truncate text-[13px] font-medium text-foreground">
                        {app.name}
                      </div>
                      <div className="truncate text-[11px] text-muted-foreground">
                        {app.subtitle || app.target}
                      </div>
                    </div>
                    <div className="flex shrink-0 items-center gap-1">
                      <button
                        type="button"
                        title="试运行"
                        onClick={() => void handleTestLaunch(app)}
                        className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground opacity-0 transition-all hover:bg-accent hover:text-foreground group-hover:opacity-100"
                      >
                        <Play size={12} />
                      </button>
                      <button
                        type="button"
                        disabled={added || busy}
                        onClick={() => void handleAdd(app)}
                        className={`inline-flex h-7 items-center gap-1 rounded-md px-2.5 text-[11.5px] font-medium transition-colors ${
                          added
                            ? 'bg-emerald-500/12 text-emerald-500'
                            : 'border border-border bg-background text-foreground hover:bg-accent'
                        }`}
                      >
                        {added ? (
                          <>
                            <Check size={12} />
                            已添加
                          </>
                        ) : busy ? (
                          <Loader2 size={12} className="animate-spin" />
                        ) : (
                          <>
                            <Plus size={12} />
                            添加
                          </>
                        )}
                      </button>
                    </div>
                  </div>
                )
              })}
            </div>
          )}
        </div>
      </DialogContent>
    </Dialog>
  )
}
