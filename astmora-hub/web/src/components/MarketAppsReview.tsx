import {
  Ban,
  CheckCircle2,
  Download,
  ExternalLink,
  FileCode2,
  FolderPen,
  Globe,
  KeyRound,
  Lock,
  Package,
  ShieldAlert,
  Store,
  Trash2,
  XCircle,
} from 'lucide-react'
import { useMemo, useState } from 'react'

import { fmtBytes, fmtTime, type AdminMarketApp, type AdminStorePackage } from '../api'

const STATUS_META: Record<string, { label: string; cls: string }> = {
  pending: {
    label: '待审核',
    cls: 'border-amber-500/30 bg-amber-500/12 text-amber-600 dark:text-amber-400',
  },
  approved: {
    label: '已上架',
    cls: 'border-emerald-500/30 bg-emerald-500/12 text-emerald-600 dark:text-emerald-400',
  },
  rejected: {
    label: '已驳回',
    cls: 'border-rose-500/30 bg-rose-500/12 text-rose-600 dark:text-rose-400',
  },
  suspended: {
    label: '已封禁下架',
    cls: 'border-zinc-500/30 bg-zinc-500/12 text-zinc-600 dark:text-zinc-400',
  },
}

const ACCESS_LABELS: Record<string, string> = {
  open: 'Astmora 免登',
  passcode: '免登 + 口令',
  allowlist: '免登 + 白名单',
}

const RUNTIME_LABELS: Record<string, string> = {
  http_service: '本地托管服务',
  script: '本地脚本',
  frontend_only: '纯前端应用',
}

type StatusFilter = 'all' | 'pending' | 'approved' | 'rejected' | 'suspended'

export function MarketAppsReviewPanel({
  packages,
  apps,
  onApprovePackage,
  onRejectPackage,
  onSuspendPackage,
  onDeletePackage,
  onDownloadPackage,
  onApprove,
  onReject,
  onSuspend,
  onDelete,
}: {
  packages: AdminStorePackage[]
  apps: AdminMarketApp[]
  onApprovePackage: (pkg: AdminStorePackage) => void
  onRejectPackage: (pkg: AdminStorePackage) => void
  onSuspendPackage: (pkg: AdminStorePackage) => void
  onDeletePackage: (pkg: AdminStorePackage) => void
  onDownloadPackage: (pkg: AdminStorePackage) => void
  onApprove: (app: AdminMarketApp) => void
  onReject: (app: AdminMarketApp) => void
  onSuspend: (app: AdminMarketApp) => void
  onDelete: (app: AdminMarketApp) => void
}) {
  const [subTab, setSubTab] = useState<'packages' | 'services'>(() => {
    const pendingPkg = packages.some((p) => p.review_status === 'pending')
    const pendingSvc = apps.some((a) => a.review_status === 'pending')
    if (pendingPkg || (!pendingSvc && packages.length > 0)) return 'packages'
    return 'services'
  })
  const [filter, setFilter] = useState<StatusFilter>('all')
  const [query, setQuery] = useState('')

  const pkgPending = useMemo(
    () => packages.filter((p) => p.review_status === 'pending').length,
    [packages],
  )
  const appPending = useMemo(
    () => apps.filter((a) => a.review_status === 'pending').length,
    [apps],
  )

  const counts = useMemo(() => {
    const list = subTab === 'packages' ? packages : apps
    let pending = 0
    let approved = 0
    let rejected = 0
    let suspended = 0
    for (const item of list) {
      if (item.review_status === 'pending') pending += 1
      else if (item.review_status === 'approved') approved += 1
      else if (item.review_status === 'rejected') rejected += 1
      else if (item.review_status === 'suspended') suspended += 1
    }
    return { all: list.length, pending, approved, rejected, suspended }
  }, [subTab, packages, apps])

  const filteredPackages = useMemo(() => {
    const q = query.trim().toLowerCase()
    return packages.filter((p) => {
      if (filter !== 'all' && p.review_status !== filter) return false
      if (!q) return true
      return `${p.name} ${p.app_id} ${p.version} ${p.description} ${p.owner_handle} ${p.changelog}`
        .toLowerCase()
        .includes(q)
    })
  }, [packages, filter, query])

  const filteredApps = useMemo(() => {
    const q = query.trim().toLowerCase()
    return apps.filter((a) => {
      if (filter !== 'all' && a.review_status !== filter) return false
      if (!q) return true
      return `${a.name} ${a.description} ${a.owner_handle} ${a.host_device_name} ${a.subdomain} ${a.access_url || ''}`
        .toLowerCase()
        .includes(q)
    })
  }, [apps, filter, query])

  return (
    <div className="space-y-4">
      <div className="rounded-2xl border border-line bg-elevated p-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div>
            <h2 className="flex items-center gap-2 text-sm font-semibold text-fg">
              <Store className="size-4 text-brand" />
              <span>Astmora 开放平台 · 应用审核</span>
            </h2>
            <p className="mt-0.5 text-xs text-fg-muted">
              {subTab === 'packages'
                ? '开发者整包上传的本地应用（.tar.gz），审核通过后进入「应用商店」，用户可一键下载并在本机独立运行。'
                : '开发者托管在自有设备上的在线协作应用，审核通过后进入「在线应用」，成员无需安装即可通过 Astmora 账号免登使用。'}
            </p>
          </div>
          <input
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={
              subTab === 'packages'
                ? '搜索应用名、ID、版本、发布者...'
                : '搜索应用名、发布者、域名...'
            }
            className="h-8 w-64 rounded-xl border border-line bg-bg px-3 text-xs text-fg outline-none focus:border-brand"
          />
        </div>

        {/* Sub-tabs: Local Packages vs Online Services */}
        <div className="mt-3 flex flex-wrap items-center justify-between gap-2 border-b border-line pb-3">
          <div className="inline-flex rounded-xl border border-line bg-bg p-1">
            <button
              type="button"
              onClick={() => {
                setSubTab('packages')
                setFilter('all')
              }}
              className={`inline-flex items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-medium transition-colors ${
                subTab === 'packages'
                  ? 'bg-brand/15 text-brand'
                  : 'text-fg-secondary hover:text-fg'
              }`}
            >
              <Package className="size-3.5" />
              <span>本地应用包</span>
              <span className="font-mono text-[10.5px] opacity-80">{packages.length}</span>
              {pkgPending > 0 && (
                <span className="rounded-full bg-amber-500/20 px-1.5 py-0.5 font-mono text-[10px] font-semibold text-amber-600 dark:text-amber-400">
                  {pkgPending} 待审
                </span>
              )}
            </button>
            <button
              type="button"
              onClick={() => {
                setSubTab('services')
                setFilter('all')
              }}
              className={`inline-flex items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-medium transition-colors ${
                subTab === 'services'
                  ? 'bg-brand/15 text-brand'
                  : 'text-fg-secondary hover:text-fg'
              }`}
            >
              <Globe className="size-3.5" />
              <span>在线应用</span>
              <span className="font-mono text-[10.5px] opacity-80">{apps.length}</span>
              {appPending > 0 && (
                <span className="rounded-full bg-amber-500/20 px-1.5 py-0.5 font-mono text-[10px] font-semibold text-amber-600 dark:text-amber-400">
                  {appPending} 待审
                </span>
              )}
            </button>
          </div>

          <div className="flex flex-wrap gap-1.5">
            {(
              [
                ['all', '全部'],
                ['pending', '待审核'],
                ['approved', '已上架'],
                ['rejected', '已驳回'],
                ['suspended', '已封禁'],
              ] as const
            ).map(([id, label]) => (
              <button
                key={id}
                type="button"
                onClick={() => setFilter(id)}
                className={`inline-flex items-center gap-1.5 rounded-xl border px-2.5 py-1 text-xs font-medium transition-colors ${
                  filter === id
                    ? 'border-brand/40 bg-brand/12 text-brand'
                    : 'border-line bg-bg/60 text-fg-secondary hover:text-fg'
                }`}
              >
                <span>{label}</span>
                <span className="font-mono text-[10.5px] opacity-80">{counts[id]}</span>
              </button>
            ))}
          </div>
        </div>
      </div>

      {/* Sub-tab 1: Local App Packages */}
      {subTab === 'packages' ? (
        filteredPackages.length === 0 ? (
          <div className="rounded-2xl border border-line bg-elevated p-10 text-center text-xs text-fg-muted">
            当前筛选条件下暂无本地应用包审核记录。
          </div>
        ) : (
          <div className="grid grid-cols-1 gap-3">
            {filteredPackages.map((pkg) => {
              const st = STATUS_META[pkg.review_status] ?? {
                label: pkg.review_status,
                cls: 'border-line bg-subtle text-fg-muted',
              }
              const perms = pkg.permissions || {
                network_domains: [],
                filesystem_write: false,
                exec_scripts: false,
                credential_kinds: [],
                bridge_scopes: [],
              }
              const hasWildcardNet = perms.network_domains.includes('*')
              const hasVaultAccess =
                perms.credential_kinds.length > 0 ||
                perms.bridge_scopes.some((s) => s.startsWith('credentials:'))

              return (
                <div
                  key={pkg.id}
                  className="rounded-2xl border border-line bg-elevated p-4 transition-colors hover:border-line-strong"
                >
                  <div className="flex flex-wrap items-start justify-between gap-3">
                    <div className="min-w-0 flex-1 space-y-2">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="text-sm font-semibold text-fg">{pkg.name}</span>
                        <span className="rounded-md bg-brand/12 px-1.5 py-0.5 font-mono text-[11px] font-medium text-brand">
                          v{pkg.version}
                        </span>
                        <span
                          className={`rounded-full border px-2 py-0.5 text-[10.5px] font-medium ${st.cls}`}
                        >
                          {st.label}
                        </span>
                        <code className="rounded-md bg-subtle px-2 py-0.5 font-mono text-[10.5px] text-fg-secondary">
                          {pkg.app_id}
                        </code>
                        <span className="rounded-md bg-subtle px-2 py-0.5 text-[10.5px] text-fg-secondary">
                          {RUNTIME_LABELS[pkg.runtime_kind] || pkg.runtime_kind}
                          {pkg.has_native_ui ? ' · 原生零 iframe' : ''}
                        </span>
                        <span className="rounded-md bg-subtle px-2 py-0.5 font-mono text-[10.5px] text-fg-muted">
                          {fmtBytes(pkg.package_size_bytes)}
                        </span>
                      </div>

                      {pkg.description && (
                        <p className="text-xs leading-relaxed text-fg-secondary">
                          {pkg.description}
                        </p>
                      )}

                      {/* Security & Permission Audit Strip */}
                      <div className="flex flex-wrap items-center gap-1.5 pt-0.5">
                        <span className="text-[11px] font-medium text-fg-muted">权限审计：</span>
                        {hasVaultAccess && (
                          <span className="inline-flex items-center gap-1 rounded-full border border-amber-500/35 bg-amber-500/12 px-2 py-0.5 text-[10.5px] font-medium text-amber-700 dark:text-amber-300">
                            <KeyRound className="size-3" />
                            Vault 凭证
                            {perms.credential_kinds.length > 0
                              ? ` (${perms.credential_kinds.join(', ')})`
                              : ''}
                          </span>
                        )}
                        {perms.exec_scripts && (
                          <span className="inline-flex items-center gap-1 rounded-full border border-amber-500/35 bg-amber-500/12 px-2 py-0.5 text-[10.5px] font-medium text-amber-700 dark:text-amber-300">
                            <FileCode2 className="size-3" />
                            本地脚本执行
                          </span>
                        )}
                        {perms.filesystem_write && (
                          <span className="inline-flex items-center gap-1 rounded-full border border-amber-500/35 bg-amber-500/12 px-2 py-0.5 text-[10.5px] font-medium text-amber-700 dark:text-amber-300">
                            <FolderPen className="size-3" />
                            文件写入
                          </span>
                        )}
                        {hasWildcardNet ? (
                          <span className="inline-flex items-center gap-1 rounded-full border border-rose-500/35 bg-rose-500/12 px-2 py-0.5 text-[10.5px] font-medium text-rose-600 dark:text-rose-400">
                            <ShieldAlert className="size-3" />
                            任意网络访问 (*)
                          </span>
                        ) : perms.network_domains.length > 0 ? (
                          <span className="inline-flex items-center gap-1 rounded-full border border-sky-500/30 bg-sky-500/10 px-2 py-0.5 text-[10.5px] text-sky-600 dark:text-sky-400">
                            <Globe className="size-3" />
                            网络白名单 ({perms.network_domains.length} 个域名)
                          </span>
                        ) : null}
                        {!hasVaultAccess &&
                          !perms.exec_scripts &&
                          !perms.filesystem_write &&
                          perms.network_domains.length === 0 && (
                            <span className="rounded-full border border-emerald-500/30 bg-emerald-500/10 px-2 py-0.5 text-[10.5px] text-emerald-600 dark:text-emerald-400">
                              零敏感系统权限
                            </span>
                          )}
                      </div>

                      {perms.bridge_scopes.length > 0 && (
                        <div className="flex flex-wrap items-center gap-1 text-[10.5px] text-fg-muted">
                          <span>平台能力范围：</span>
                          {perms.bridge_scopes.map((s) => (
                            <code
                              key={s}
                              className="rounded bg-bg px-1.5 py-0.5 font-mono text-[10px] text-fg-secondary"
                            >
                              {s}
                            </code>
                          ))}
                        </div>
                      )}

                      {pkg.changelog && (
                        <p className="rounded-lg border border-line bg-bg/70 px-2.5 py-1.5 text-[11px] text-fg-secondary">
                          更新说明：{pkg.changelog}
                        </p>
                      )}

                      <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-[11px] text-fg-muted">
                        <span>
                          开发者：
                          <strong className="text-fg-secondary">
                            {pkg.owner_display_name || pkg.owner_handle} (@{pkg.owner_handle})
                          </strong>
                        </span>
                        <span title={pkg.package_sha256}>
                          SHA-256：
                          <code className="font-mono text-fg-secondary">
                            {pkg.package_sha256.slice(0, 16)}…
                          </code>
                        </span>
                        {pkg.min_core_version && <span>最低核心版本：v{pkg.min_core_version}</span>}
                        <span>提交时间：{fmtTime(pkg.updated_at)}</span>
                      </div>

                      {pkg.review_note && (
                        <p className="rounded-lg border border-line bg-bg/70 px-2.5 py-1.5 text-[11px] text-fg-secondary">
                          审核备注：{pkg.review_note}
                        </p>
                      )}
                    </div>

                    <div className="flex shrink-0 flex-wrap items-center gap-1.5">
                      <button
                        type="button"
                        onClick={() => onDownloadPackage(pkg)}
                        title="下载 .tar.gz 原包进行人工代码审查"
                        className="inline-flex h-8 items-center gap-1 rounded-xl border border-line bg-bg/70 px-2.5 text-xs font-medium text-fg-secondary transition-colors hover:border-brand/40 hover:text-brand"
                      >
                        <Download className="size-3.5" />
                        <span>下载审计</span>
                      </button>
                      {pkg.review_status !== 'approved' && (
                        <button
                          type="button"
                          onClick={() => onApprovePackage(pkg)}
                          className="inline-flex h-8 items-center gap-1 rounded-xl bg-emerald-600 px-3 text-xs font-medium text-white transition-colors hover:bg-emerald-500"
                        >
                          <CheckCircle2 className="size-3.5" />
                          <span>通过上架</span>
                        </button>
                      )}
                      {pkg.review_status === 'pending' && (
                        <button
                          type="button"
                          onClick={() => onRejectPackage(pkg)}
                          className="inline-flex h-8 items-center gap-1 rounded-xl border border-amber-500/40 bg-amber-500/10 px-3 text-xs font-medium text-amber-600 transition-colors hover:bg-amber-500/20 dark:text-amber-400"
                        >
                          <XCircle className="size-3.5" />
                          <span>驳回</span>
                        </button>
                      )}
                      {pkg.review_status === 'approved' && (
                        <button
                          type="button"
                          onClick={() => onSuspendPackage(pkg)}
                          className="inline-flex h-8 items-center gap-1 rounded-xl border border-rose-500/40 bg-rose-500/10 px-3 text-xs font-medium text-rose-600 transition-colors hover:bg-rose-500/20 dark:text-rose-400"
                        >
                          <Ban className="size-3.5" />
                          <span>下架封禁</span>
                        </button>
                      )}
                      <button
                        type="button"
                        onClick={() => onDeletePackage(pkg)}
                        title="永久删除应用包及文件"
                        className="inline-flex size-8 items-center justify-center rounded-xl border border-line bg-bg/60 text-fg-muted hover:border-rose-500/40 hover:text-rose-500"
                      >
                        <Trash2 className="size-3.5" />
                      </button>
                    </div>
                  </div>
                </div>
              )
            })}
          </div>
        )
      ) : filteredApps.length === 0 ? (
        <div className="rounded-2xl border border-line bg-elevated p-10 text-center text-xs text-fg-muted">
          当前筛选条件下暂无在线应用审核记录。
        </div>
      ) : (
        /* Sub-tab 2: Online Hosted Services */
        <div className="grid grid-cols-1 gap-3">
          {filteredApps.map((app) => {
            const st = STATUS_META[app.review_status] ?? {
              label: app.review_status,
              cls: 'border-line bg-subtle text-fg-muted',
            }
            return (
              <div
                key={app.id}
                className="rounded-2xl border border-line bg-elevated p-4 transition-colors hover:border-line-strong"
              >
                <div className="flex flex-wrap items-start justify-between gap-3">
                  <div className="min-w-0 flex-1 space-y-1.5">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="text-sm font-semibold text-fg">{app.name}</span>
                      <span
                        className={`rounded-full border px-2 py-0.5 text-[10.5px] font-medium ${st.cls}`}
                      >
                        {st.label}
                      </span>
                      <span className="rounded-md bg-subtle px-2 py-0.5 text-[10.5px] text-fg-secondary">
                        {app.category || 'general'}
                      </span>
                      <span className="rounded-md bg-subtle px-2 py-0.5 text-[10.5px] text-fg-secondary">
                        {ACCESS_LABELS[app.access_mode] || app.access_mode} · 默认{' '}
                        {app.default_role}
                      </span>
                      <span
                        className={`inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[10.5px] ${
                          app.host_online
                            ? 'bg-emerald-500/10 text-emerald-600 dark:text-emerald-400'
                            : 'bg-zinc-500/10 text-fg-muted'
                        }`}
                      >
                        <span
                          className={`size-1.5 rounded-full ${
                            app.host_online ? 'bg-emerald-500' : 'bg-zinc-400'
                          }`}
                        />
                        {app.host_online ? '宿主机在线' : '宿主机离线'}
                      </span>
                      {!app.host_hubnet_allow_inbound && (
                        <span className="inline-flex items-center gap-1 rounded-full bg-amber-500/12 px-2 py-0.5 text-[10.5px] text-amber-600 dark:text-amber-400">
                          <ShieldAlert className="size-3" />
                          宿主机未开组网入站
                        </span>
                      )}
                    </div>

                    {app.description && (
                      <p className="text-xs leading-relaxed text-fg-secondary">{app.description}</p>
                    )}

                    <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-[11px] text-fg-muted">
                      <span>
                        发布者：
                        <strong className="text-fg-secondary">
                          {app.owner_display_name || app.owner_handle} (@{app.owner_handle})
                        </strong>
                      </span>
                      <span>
                        托管设备：
                        <code className="font-mono text-fg-secondary">{app.host_device_name}</code>
                        {app.host_mesh_ip ? ` (${app.host_mesh_ip})` : ''}
                      </span>
                      <span>
                        应用 ID：<code className="font-mono">{app.plugin_id}</code>
                      </span>
                      <span>更新：{fmtTime(app.updated_at)}</span>
                    </div>

                    {app.access_url && (
                      <div className="flex items-center gap-2 pt-0.5">
                        <Globe className="size-3.5 text-brand" />
                        <a
                          href={app.access_url}
                          target="_blank"
                          rel="noreferrer"
                          className="inline-flex items-center gap-1 font-mono text-xs text-brand hover:underline"
                        >
                          <span>{app.access_url}</span>
                          <ExternalLink className="size-3" />
                        </a>
                      </div>
                    )}

                    {(app.review_account || app.review_instructions) && (
                      <div className="mt-1.5 rounded-xl border border-amber-500/30 bg-amber-500/8 px-3 py-2 text-[11px] space-y-1">
                        <div className="flex items-center gap-1.5 font-medium text-amber-700 dark:text-amber-300">
                          <Lock className="size-3" />
                          <span>审核专用信息（仅管理员可见，不会对普通用户展示）</span>
                        </div>
                        {app.review_account && (
                          <div className="text-fg-secondary">
                            <span className="text-fg-muted">体验账号 / 口令：</span>
                            <code className="rounded bg-bg px-1.5 py-0.5 font-mono text-fg">
                              {app.review_account}
                            </code>
                          </div>
                        )}
                        {app.review_instructions && (
                          <div className="text-fg-secondary leading-relaxed">
                            <span className="text-fg-muted">审核说明：</span>
                            <span>{app.review_instructions}</span>
                          </div>
                        )}
                      </div>
                    )}

                    {app.review_note && (
                      <p className="rounded-lg border border-line bg-bg/70 px-2.5 py-1.5 text-[11px] text-fg-secondary">
                        审核备注：{app.review_note}
                      </p>
                    )}
                  </div>

                  <div className="flex shrink-0 flex-wrap items-center gap-1.5">
                    {app.review_status !== 'approved' && (
                      <button
                        type="button"
                        onClick={() => onApprove(app)}
                        className="inline-flex h-8 items-center gap-1 rounded-xl bg-emerald-600 px-3 text-xs font-medium text-white transition-colors hover:bg-emerald-500"
                      >
                        <CheckCircle2 className="size-3.5" />
                        <span>通过上架</span>
                      </button>
                    )}
                    {app.review_status === 'pending' && (
                      <button
                        type="button"
                        onClick={() => onReject(app)}
                        className="inline-flex h-8 items-center gap-1 rounded-xl border border-amber-500/40 bg-amber-500/10 px-3 text-xs font-medium text-amber-600 transition-colors hover:bg-amber-500/20 dark:text-amber-400"
                      >
                        <XCircle className="size-3.5" />
                        <span>驳回</span>
                      </button>
                    )}
                    {app.review_status === 'approved' && (
                      <button
                        type="button"
                        onClick={() => onSuspend(app)}
                        className="inline-flex h-8 items-center gap-1 rounded-xl border border-rose-500/40 bg-rose-500/10 px-3 text-xs font-medium text-rose-600 transition-colors hover:bg-rose-500/20 dark:text-rose-400"
                      >
                        <Ban className="size-3.5" />
                        <span>下架封禁</span>
                      </button>
                    )}
                    <button
                      type="button"
                      onClick={() => onDelete(app)}
                      title="永久删除记录"
                      className="inline-flex size-8 items-center justify-center rounded-xl border border-line bg-bg/60 text-fg-muted hover:border-rose-500/40 hover:text-rose-500"
                    >
                      <Trash2 className="size-3.5" />
                    </button>
                  </div>
                </div>
              </div>
            )
          })}
        </div>
      )}
    </div>
  )
}
