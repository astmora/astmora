import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import {
  AlertTriangle,
  ExternalLink,
  Globe,
  Loader2,
  Lock,
  Pin,
  Power,
  RefreshCw,
  Search,
  ShieldCheck,
  Store,
  Users,
} from 'lucide-react'
import { useMemo, useState } from 'react'

import { openExternalUrl } from '@/components/apps/api'
import { fetchHubMarketApps, type HubMarketAppView } from '@/components/plugins/api'
import { setMeshTunEnabled } from '@/server-base'

const ACCESS_LABEL: Record<string, string> = {
  open: 'Astmora 免登',
  passcode: '免登 + 口令',
  allowlist: '白名单',
}

const REVIEW_LABEL: Record<string, { text: string; cls: string }> = {
  pending: {
    text: '待管理员审核',
    cls: 'bg-amber-500/12 text-amber-600 dark:text-amber-400',
  },
  rejected: {
    text: '已驳回',
    cls: 'bg-destructive/12 text-destructive',
  },
  suspended: {
    text: '已封禁下架',
    cls: 'bg-muted text-muted-foreground',
  },
}

export function HubNetMarketPane({
  onOpenApp,
  onPinApp,
  pinnedUrls,
}: {
  onOpenApp: (app: HubMarketAppView) => void
  onPinApp: (app: HubMarketAppView) => Promise<void>
  pinnedUrls: Set<string>
}) {
  const queryClient = useQueryClient()
  const [search, setSearch] = useState('')
  const [onlineOnly, setOnlineOnly] = useState(false)
  const [pinningId, setPinningId] = useState('')

  const marketQuery = useQuery({
    queryKey: ['hub-market-apps'],
    queryFn: fetchHubMarketApps,
    staleTime: 10_000,
    retry: false,
  })

  const enableTunMutation = useMutation({
    mutationFn: () => setMeshTunEnabled(true),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: ['hub-market-apps'] })
    },
  })

  const data = marketQuery.data
  const approvedApps = useMemo(() => {
    const q = search.trim().toLowerCase()
    return (data?.apps ?? []).filter((a) => {
      if (a.review_status !== 'approved') return false
      if (onlineOnly && !a.host_online) return false
      if (!q) return true
      return `${a.name} ${a.description} ${a.owner_handle} ${a.host_device_name} ${a.category} ${a.access_url || ''}`
        .toLowerCase()
        .includes(q)
    })
  }, [data?.apps, onlineOnly, search])

  const myPendingApps = useMemo(() => {
    const myAcct = data?.self_account_id
    if (!myAcct) return []
    return (data?.apps ?? []).filter(
      (a) => a.owner_account_id === myAcct && a.review_status !== 'approved',
    )
  }, [data?.apps, data?.self_account_id])

  const handlePin = async (app: HubMarketAppView) => {
    setPinningId(app.id)
    try {
      await onPinApp(app)
    } finally {
      setPinningId('')
    }
  }

  return (
    <div className="min-h-0 flex-1 overflow-y-auto px-4 py-4 sm:px-6">
      <div className="mx-auto max-w-6xl space-y-5">
        {/* Header Bar */}
        <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-border bg-card p-4">
          <div className="space-y-1">
            <div className="flex flex-wrap items-center gap-2">
              <Globe size={16} className="text-brand" />
              <h2 className="text-sm font-semibold text-foreground">在线应用</h2>
              <span className="rounded-full bg-brand/12 px-2 py-0.5 text-[11px] font-medium text-brand dark:text-brand-bright">
                {approvedApps.length} 个已审核上架
              </span>
            </div>
            <p className="text-xs text-muted-foreground">
              由组网成员托管在自有设备上的在线协作应用，经平台审核上架。无需本地安装，点开即通过 Astmora 账号自动免登使用。
            </p>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <div className="relative">
              <Search
                size={13}
                className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-muted-foreground"
              />
              <input
                type="text"
                value={search}
                onChange={(e) => setSearch(e.target.value)}
                placeholder="搜索应用、发布者或域名…"
                className="h-8 w-52 rounded-lg border border-border bg-background pr-2.5 pl-8 text-xs text-foreground outline-none focus:border-brand"
              />
            </div>

            <button
              type="button"
              onClick={() => setOnlineOnly((v) => !v)}
              className={`inline-flex h-8 items-center gap-1.5 rounded-lg border px-2.5 text-xs transition-colors ${
                onlineOnly
                  ? 'border-emerald-500/40 bg-emerald-500/12 text-emerald-700 dark:text-emerald-300'
                  : 'border-border bg-background text-muted-foreground hover:text-foreground'
              }`}
            >
              <span className="size-1.5 rounded-full bg-emerald-500" />
              仅看在线
            </button>

            <button
              type="button"
              onClick={() => void marketQuery.refetch()}
              disabled={marketQuery.isFetching}
              className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-border bg-background px-2.5 text-xs text-foreground transition-colors hover:bg-muted disabled:opacity-50"
            >
              <RefreshCw size={12.5} className={marketQuery.isFetching ? 'animate-spin' : ''} />
              刷新
            </button>
          </div>
        </div>

        {/* Prerequisite Banner: Virtual NIC (TUN) */}
        {data && data.mesh_ready && !data.tun_running && (
          <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-amber-500/35 bg-amber-500/10 px-4 py-3 text-xs text-amber-800 dark:text-amber-300">
            <div className="flex items-center gap-2">
              <AlertTriangle size={15} className="shrink-0" />
              <span>
                当前设备尚未开启虚拟网卡，开启后即可直连所有{' '}
                <code className="font-mono">*.{data.hubnet.domain_suffix || 'mora'}</code> 在线应用。
              </span>
            </div>
            <button
              type="button"
              disabled={enableTunMutation.isPending}
              onClick={() => enableTunMutation.mutate()}
              className="inline-flex h-7 items-center gap-1.5 rounded-lg bg-amber-600 px-3 text-xs font-medium text-white hover:bg-amber-500 disabled:opacity-50"
            >
              {enableTunMutation.isPending ? (
                <Loader2 size={12} className="animate-spin" />
              ) : (
                <Power size={12} />
              )}
              一键开启虚拟网卡
            </button>
          </div>
        )}

        {/* Loading / Error / Empty States */}
        {marketQuery.isLoading ? (
          <div className="flex items-center justify-center gap-2 py-16 text-xs text-muted-foreground">
            <Loader2 size={15} className="animate-spin" />
            <span>正在加载在线应用…</span>
          </div>
        ) : marketQuery.isError ? (
          <div className="rounded-xl border border-destructive/30 bg-destructive/10 p-4 text-xs text-destructive">
            加载在线应用失败：{marketQuery.error instanceof Error ? marketQuery.error.message : '未知错误'}
          </div>
        ) : !data?.mesh_ready ? (
          <div className="rounded-xl border border-border bg-card p-10 text-center text-xs text-muted-foreground">
            请先在「设置 → 设备管理」登录 Astmora 账号并加入组网，即可浏览和免登使用在线应用。
          </div>
        ) : approvedApps.length === 0 ? (
          <div className="rounded-xl border border-border bg-card p-10 text-center">
            <Store size={28} className="mx-auto mb-2 text-muted-foreground/60" />
            <p className="text-sm font-medium text-foreground">暂无已审核上架的在线应用</p>
            <p className="mt-1 text-xs text-muted-foreground">
              你可以打开任意支持多人协作的本地应用（如「Astmora 项目管理」），在详情页点击「开放为在线应用」提交审核。
            </p>
          </div>
        ) : (
          <div className="grid grid-cols-1 gap-3.5 md:grid-cols-2 lg:grid-cols-3">
            {approvedApps.map((app) => {
              const url = app.access_url || ''
              const isPinned = Boolean(url && pinnedUrls.has(url))
              return (
                <div
                  key={app.id}
                  className="flex flex-col justify-between gap-3 rounded-xl border border-border bg-card p-4 transition-colors hover:border-brand/45"
                >
                  <div className="space-y-2.5">
                    <div className="flex items-start justify-between gap-2">
                      <div className="min-w-0">
                        <div className="flex items-center gap-2">
                          <h3 className="truncate text-sm font-semibold text-foreground">
                            {app.name}
                          </h3>
                          <span
                            className={`inline-flex shrink-0 items-center gap-1 rounded-full px-1.5 py-0.5 text-[10px] font-medium ${
                              app.host_online
                                ? 'bg-emerald-500/12 text-emerald-600 dark:text-emerald-400'
                                : 'bg-muted text-muted-foreground'
                            }`}
                          >
                            <span
                              className={`size-1.5 rounded-full ${
                                app.host_online ? 'bg-emerald-500' : 'bg-zinc-400'
                              }`}
                            />
                            {app.host_online ? '在线' : '离线'}
                          </span>
                        </div>
                        <div className="mt-0.5 flex flex-wrap items-center gap-1.5 text-[11px] text-muted-foreground">
                          <span className="inline-flex items-center gap-1">
                            <Users size={11} />
                            {app.owner_display_name || app.owner_handle}
                          </span>
                          <span>·</span>
                          <span className="font-mono">{app.host_device_name}</span>
                        </div>
                      </div>

                      <span className="inline-flex shrink-0 items-center gap-1 rounded-md border border-border bg-muted/40 px-1.5 py-0.5 text-[10.5px] text-muted-foreground">
                        {app.access_mode === 'open' ? (
                          <ShieldCheck size={10.5} className="text-emerald-500" />
                        ) : (
                          <Lock size={10.5} className="text-amber-500" />
                        )}
                        {ACCESS_LABEL[app.access_mode] || app.access_mode}
                      </span>
                    </div>

                    {app.description && (
                      <p className="line-clamp-2 text-xs leading-relaxed text-muted-foreground">
                        {app.description}
                      </p>
                    )}

                    {url && (
                      <div className="truncate rounded-md bg-muted/40 px-2 py-1 font-mono text-[11px] text-brand dark:text-brand-bright">
                        {url}
                      </div>
                    )}
                  </div>

                  <div className="flex items-center justify-between gap-2 border-t border-border/60 pt-2.5">
                    <button
                      type="button"
                      disabled={!url || isPinned || pinningId === app.id}
                      onClick={() => void handlePin(app)}
                      className="inline-flex h-7 items-center gap-1 rounded-lg border border-border bg-background px-2.5 text-[11.5px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-50"
                    >
                      {pinningId === app.id ? (
                        <Loader2 size={11} className="animate-spin" />
                      ) : (
                        <Pin size={11} />
                      )}
                      <span>{isPinned ? '已固定到应用页' : '固定到应用页'}</span>
                    </button>

                    <div className="flex items-center gap-1.5">
                      {url && (
                        <button
                          type="button"
                          onClick={() => void openExternalUrl(url)}
                          title="在系统浏览器打开"
                          className="inline-flex size-7 items-center justify-center rounded-lg border border-border bg-background text-muted-foreground hover:bg-muted hover:text-foreground"
                        >
                          <ExternalLink size={12} />
                        </button>
                      )}
                      <button
                        type="button"
                        disabled={!url || !app.host_online}
                        onClick={() => onOpenApp(app)}
                        className="inline-flex h-7 items-center gap-1 rounded-lg bg-brand px-3 text-[11.5px] font-medium text-brand-foreground transition-colors hover:bg-brand/90 disabled:opacity-50"
                      >
                        <span>打开使用</span>
                      </button>
                    </div>
                  </div>
                </div>
              )
            })}
          </div>
        )}

        {/* My Pending / Rejected Submissions */}
        {myPendingApps.length > 0 && (
          <div className="space-y-2 rounded-xl border border-border bg-card p-4">
            <h3 className="text-xs font-semibold text-foreground">我的上架申请（仅自己可见）</h3>
            <div className="space-y-2">
              {myPendingApps.map((app) => {
                const st = REVIEW_LABEL[app.review_status] ?? {
                  text: app.review_status,
                  cls: 'bg-muted text-muted-foreground',
                }
                return (
                  <div
                    key={app.id}
                    className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border/70 bg-muted/20 px-3 py-2 text-xs"
                  >
                    <div className="min-w-0">
                      <span className="font-medium text-foreground">{app.name}</span>
                      {app.access_url && (
                        <span className="ml-2 font-mono text-[11px] text-muted-foreground">
                          {app.access_url}
                        </span>
                      )}
                      {app.review_note && (
                        <p className="mt-0.5 text-[11px] text-amber-600 dark:text-amber-400">
                          审核备注：{app.review_note}
                        </p>
                      )}
                    </div>
                    <span className={`rounded-full px-2 py-0.5 text-[10.5px] font-medium ${st.cls}`}>
                      {st.text}
                    </span>
                  </div>
                )
              })}
            </div>
          </div>
        )}
      </div>
    </div>
  )
}
