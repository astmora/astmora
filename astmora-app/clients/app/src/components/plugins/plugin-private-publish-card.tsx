import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import {
  AlertTriangle,
  Check,
  Copy,
  ExternalLink,
  Globe,
  Loader2,
  Lock,
  Package,
  Send,
  ShieldCheck,
  Store,
  Trash2,
  Upload,
} from 'lucide-react'
import { useEffect, useState } from 'react'

import { openExternalUrl } from '@/components/apps/api'
import { APP_STORE_QUERY_KEY } from '@/components/apps/workbench-api'
import {
  fetchPluginPublish,
  savePluginPublish,
  submitPluginToHubMarket,
  uploadPluginPackageToHub,
  withdrawPluginFromHubMarket,
  withdrawPluginPackageFromHub,
  type AppAccessMode,
  type AppPublishScope,
} from '@/components/plugins/api'
import { ToggleSwitch } from '@/components/plugins/plugin-visuals'
import { updateMeshExitNetwork, writeDesktopClipboardText } from '@/server-base'

function formatSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B'
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`
}

const PKG_STATUS_BADGE: Record<string, { label: string; cls: string }> = {
  approved: {
    label: '已审核上架',
    cls: 'bg-emerald-500/12 text-emerald-600 dark:text-emerald-400',
  },
  pending: {
    label: '待管理员审核',
    cls: 'bg-amber-500/12 text-amber-600 dark:text-amber-400',
  },
  rejected: {
    label: '已驳回',
    cls: 'bg-destructive/12 text-destructive',
  },
  suspended: {
    label: '已封禁下架',
    cls: 'bg-muted text-muted-foreground',
  },
}

export function PluginPrivatePublishCard({
  pluginId,
  pluginEnabled,
}: {
  pluginId: string
  pluginEnabled: boolean
}) {
  const queryClient = useQueryClient()
  const publishQuery = useQuery({
    queryKey: ['plugin-publish', pluginId],
    queryFn: () => fetchPluginPublish(pluginId),
    staleTime: 5000,
    retry: false,
  })

  // Local package upload state
  const [changelog, setChangelog] = useState('')
  const [pkgFeedback, setPkgFeedback] = useState('')
  const [pkgError, setPkgError] = useState('')

  // Online service publish state
  const [subdomain, setSubdomain] = useState('')
  const [scope, setScope] = useState<AppPublishScope>('hubnet')
  const [accessMode, setAccessMode] = useState<AppAccessMode>('open')
  const [passcode, setPasscode] = useState('')
  const [allowedText, setAllowedText] = useState('')
  const [defaultRole, setDefaultRole] = useState('member')
  const [marketName, setMarketName] = useState('')
  const [marketDesc, setMarketDesc] = useState('')
  const [reviewAccount, setReviewAccount] = useState('')
  const [reviewInstructions, setReviewInstructions] = useState('')
  const [copiedKey, setCopiedKey] = useState('')
  const [feedback, setFeedback] = useState('')
  const [errorMsg, setErrorMsg] = useState('')

  useEffect(() => {
    const entry = publishQuery.data?.entry
    const listing = publishQuery.data?.market_listing
    if (!entry) return
    setSubdomain(entry.subdomain)
    setScope(entry.scope)
    setAccessMode(entry.access_mode)
    setAllowedText(entry.allowed_accounts.join(', '))
    setDefaultRole(entry.default_role || 'member')
    setMarketName(listing?.name || entry.plugin_name || '')
    setMarketDesc(listing?.description || '')
    setReviewAccount(listing?.review_account || '')
    setReviewInstructions(listing?.review_instructions || '')
  }, [
    publishQuery.data?.entry.plugin_id,
    publishQuery.data?.entry.updated_at,
    publishQuery.data?.entry.subdomain,
    publishQuery.data?.market_listing?.updated_at,
  ])

  const uploadPackageMutation = useMutation({
    mutationFn: () => uploadPluginPackageToHub(pluginId, changelog.trim()),
    onSuccess: (res) => {
      setChangelog('')
      setPkgError('')
      setPkgFeedback(
        `已打包上传 v${res.package.version}（${formatSize(res.package.package_size_bytes)}），等待 Hub 管理员审核通过后上架「应用商店」`,
      )
      void publishQuery.refetch()
      void queryClient.invalidateQueries({ queryKey: APP_STORE_QUERY_KEY })
      window.setTimeout(() => setPkgFeedback(''), 5000)
    },
    onError: (err) => {
      setPkgFeedback('')
      setPkgError(err instanceof Error ? err.message : '打包上传应用失败')
    },
  })

  const withdrawPackageMutation = useMutation({
    mutationFn: (pkgId: string) => withdrawPluginPackageFromHub(pluginId, pkgId),
    onSuccess: () => {
      setPkgError('')
      setPkgFeedback('已撤回该版本的应用包提交')
      void publishQuery.refetch()
      void queryClient.invalidateQueries({ queryKey: APP_STORE_QUERY_KEY })
      window.setTimeout(() => setPkgFeedback(''), 3200)
    },
    onError: (err) => {
      setPkgError(err instanceof Error ? err.message : '撤回应用包提交失败')
    },
  })

  const saveMutation = useMutation({
    mutationFn: (overrideEnabled?: boolean) => {
      const targetEnabled =
        typeof overrideEnabled === 'boolean'
          ? overrideEnabled
          : Boolean(publishQuery.data?.entry.enabled)
      const allowedAccounts = allowedText
        .split(/[\s,;，；]+/)
        .map((s) => s.trim().replace(/^@+/, '').toLowerCase())
        .filter(Boolean)
      return savePluginPublish(pluginId, {
        enabled: targetEnabled,
        subdomain: subdomain.trim().toLowerCase(),
        scope,
        access_mode: accessMode,
        passcode: passcode.trim() || undefined,
        allowed_accounts: allowedAccounts,
        default_role: defaultRole,
      })
    },
    onSuccess: (res) => {
      queryClient.setQueryData(['plugin-publish', pluginId], (prev: typeof res | undefined) => ({
        ...res,
        package_listings: prev?.package_listings ?? res.package_listings,
      }))
      setPasscode('')
      setErrorMsg('')
      setFeedback(
        res.entry.enabled
          ? '已保存并上线在线访问入口（成员打开链接自动以 Astmora 账号免登）'
          : '已关闭该应用的在线访问入口',
      )
      window.setTimeout(() => setFeedback(''), 3200)
    },
    onError: (err) => {
      setFeedback('')
      setErrorMsg(err instanceof Error ? err.message : '保存在线应用配置失败')
    },
  })

  const enableInboundMutation = useMutation({
    mutationFn: () => updateMeshExitNetwork({ hubnet_allow_inbound: true }),
    onSuccess: () => {
      void publishQuery.refetch()
      setFeedback('已开启「允许组网成员访问本机开放的应用」')
      window.setTimeout(() => setFeedback(''), 3500)
    },
    onError: (err) => {
      setErrorMsg(err instanceof Error ? err.message : '开启组网入站失败')
    },
  })

  const submitMarketMutation = useMutation({
    mutationFn: () =>
      submitPluginToHubMarket(pluginId, {
        subdomain: subdomain.trim().toLowerCase() || undefined,
        name: marketName.trim() || undefined,
        description: marketDesc.trim() || undefined,
        review_account: reviewAccount.trim() || undefined,
        review_instructions: reviewInstructions.trim() || undefined,
        auto_enable_inbound: true,
        auto_claim_domain: true,
      }),
    onSuccess: (res) => {
      queryClient.setQueryData(['plugin-publish', pluginId], (prev: typeof res | undefined) => ({
        ...res,
        package_listings: prev?.package_listings ?? res.package_listings,
      }))
      void queryClient.invalidateQueries({ queryKey: ['hub-market-apps'] })
      setErrorMsg('')
      const st = res.market_listing?.review_status
      setFeedback(
        st === 'approved'
          ? '已同步更新并保持在「在线应用」中展示'
          : '已提交至 Hub 管理员审核（并自动就绪访问入口），审核通过后将展示在全网「在线应用」中',
      )
      window.setTimeout(() => setFeedback(''), 4500)
    },
    onError: (err) => {
      setFeedback('')
      setErrorMsg(err instanceof Error ? err.message : '提交在线应用审核失败')
    },
  })

  const withdrawMarketMutation = useMutation({
    mutationFn: () => withdrawPluginFromHubMarket(pluginId),
    onSuccess: () => {
      void publishQuery.refetch()
      void queryClient.invalidateQueries({ queryKey: ['hub-market-apps'] })
      setErrorMsg('')
      setFeedback('已从全网「在线应用」撤回（本机私密链接仍可独立控制）')
      window.setTimeout(() => setFeedback(''), 3200)
    },
    onError: (err) => {
      setErrorMsg(err instanceof Error ? err.message : '撤回展示失败')
    },
  })

  if (publishQuery.isLoading || publishQuery.isError || !publishQuery.data) {
    return null
  }

  const { entry, gateway, market_listing: marketListing, package_listings: packageListings = [] } =
    publishQuery.data

  const copyUrl = async (key: string, url: string) => {
    const ok = await writeDesktopClipboardText(url)
    if (ok) {
      setCopiedKey(key)
      window.setTimeout(() => setCopiedKey((cur) => (cur === key ? '' : cur)), 1600)
    }
  }

  return (
    <div className="space-y-3">
      {/* Card 1: Local App Package Upload to Hub App Store (Available for ALL installed apps) */}
      <div className="space-y-2.5 rounded-lg border border-border/80 bg-muted/20 p-3 text-xs">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <Package size={14} className="text-brand" />
            <span className="font-medium text-foreground">发布到应用商店</span>
            <span className="rounded-full bg-brand/10 px-2 py-0.5 text-[10.5px] font-medium text-brand dark:text-brand-bright">
              本地应用包 · 整包审核
            </span>
          </div>
          {packageListings.some((p) => p.review_status === 'approved') && (
            <span className="rounded-full bg-emerald-500/12 px-2 py-0.5 text-[10.5px] font-medium text-emerald-600 dark:text-emerald-400">
              已在商店上架
            </span>
          )}
        </div>

        <p className="text-[11px] leading-relaxed text-muted-foreground">
          将当前应用完整打包上传至 Hub 审核；审核通过后将展示在「应用商店」，其他成员可一键下载并在自己设备独立运行，数据与 Vault 凭证全程留在用户本机。
        </p>

        <div className="flex flex-wrap items-center gap-2">
          <input
            type="text"
            value={changelog}
            onChange={(e) => setChangelog(e.target.value)}
            placeholder="本次版本更新说明（选填，例如：新增集群终端与 Vault 自动同步）"
            className="h-7 min-w-48 flex-1 rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none focus:border-brand"
          />
          <button
            type="button"
            disabled={uploadPackageMutation.isPending}
            onClick={() => uploadPackageMutation.mutate()}
            className="inline-flex h-7 shrink-0 items-center gap-1.5 rounded-md bg-brand px-3 text-[11.5px] font-medium text-brand-foreground transition-colors hover:bg-brand/90 disabled:opacity-50"
          >
            {uploadPackageMutation.isPending ? (
              <Loader2 size={11} className="animate-spin" />
            ) : (
              <Upload size={11} />
            )}
            <span>打包并提交审核</span>
          </button>
        </div>

        {(pkgFeedback || pkgError) && (
          <div className="text-[11px]">
            {pkgFeedback && <span className="text-emerald-600 dark:text-emerald-400">{pkgFeedback}</span>}
            {pkgError && <span className="text-destructive">{pkgError}</span>}
          </div>
        )}

        {packageListings.length > 0 && (
          <div className="space-y-1.5 pt-1">
            {packageListings.map((pkg) => {
              const badge = PKG_STATUS_BADGE[pkg.review_status] ?? {
                label: pkg.review_status,
                cls: 'bg-muted text-muted-foreground',
              }
              return (
                <div
                  key={pkg.id}
                  className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border/70 bg-background/70 px-2.5 py-1.5 text-[11px]"
                >
                  <div className="min-w-0 flex-1 space-y-0.5">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="font-mono font-semibold text-foreground">v{pkg.version}</span>
                      <span className={`rounded-full px-1.5 py-0.5 text-[10px] font-medium ${badge.cls}`}>
                        {badge.label}
                      </span>
                      <span className="font-mono text-[10px] text-muted-foreground">
                        {formatSize(pkg.package_size_bytes)} · {pkg.package_sha256.slice(0, 10)}
                      </span>
                    </div>
                    {pkg.review_note && (
                      <div className="text-[10.5px] text-amber-700 dark:text-amber-300">
                        审核意见：{pkg.review_note}
                      </div>
                    )}
                  </div>
                  {pkg.review_status !== 'suspended' && (
                    <button
                      type="button"
                      disabled={withdrawPackageMutation.isPending}
                      onClick={() => withdrawPackageMutation.mutate(pkg.id)}
                      title="撤回该版本提交"
                      className="inline-flex h-6 items-center gap-1 rounded border border-border bg-background px-2 text-[10.5px] text-muted-foreground hover:border-destructive/40 hover:text-destructive disabled:opacity-50"
                    >
                      <Trash2 size={10} />
                      <span>撤回</span>
                    </button>
                  )}
                </div>
              )
            })}
          </div>
        )}
      </div>

      {/* Card 2: Hosted Online App (Only shown for standalone multi-user HTTP apps like astmora-pm) */}
      {entry.publishable && (
        <div className="space-y-3 rounded-lg border border-border/80 bg-muted/20 p-3 text-xs">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <Globe size={14} className="text-brand" />
              <span className="font-medium text-foreground">开放为在线应用</span>
              {entry.enabled ? (
                <span className="rounded-full bg-emerald-500/12 px-2 py-0.5 text-[10.5px] font-medium text-emerald-600 dark:text-emerald-400">
                  {gateway.running ? `在线服务中 · 端口 ${gateway.port ?? 80}` : '待组网就绪'}
                </span>
              ) : (
                <span className="rounded-full bg-muted px-2 py-0.5 text-[10.5px] text-muted-foreground">
                  仅本机使用
                </span>
              )}
            </div>

            <ToggleSwitch
              checked={entry.enabled}
              disabled={!pluginEnabled || saveMutation.isPending}
              onChange={() => saveMutation.mutate(!entry.enabled)}
              label="开关开放为在线应用"
            />
          </div>

          <p className="text-[11px] leading-relaxed text-muted-foreground">
            开启后，组网成员无需安装，打开链接即可通过 Astmora 账号自动免登协作；你的工作台、AI 与本地文件全程安全隔离。
          </p>

          {entry.enabled && (entry.hubnet_url || entry.personal_url) && (
            <div className="space-y-1.5 rounded-md border border-emerald-500/30 bg-emerald-500/[0.05] p-2.5">
              {entry.hubnet_url && (
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="min-w-0">
                    <span className="mr-1.5 text-[10.5px] text-muted-foreground">在线地址：</span>
                    <span className="font-mono text-[11.5px] font-medium text-emerald-700 dark:text-emerald-300">
                      {entry.hubnet_url}
                    </span>
                  </div>
                  <div className="flex items-center gap-1">
                    <button
                      type="button"
                      onClick={() => void copyUrl('hubnet', entry.hubnet_url!)}
                      className="inline-flex h-6 items-center gap-1 rounded border border-border bg-background px-2 text-[10.5px] text-foreground hover:bg-muted"
                    >
                      {copiedKey === 'hubnet' ? <Check size={10} /> : <Copy size={10} />}
                      复制
                    </button>
                    <button
                      type="button"
                      onClick={() => void openExternalUrl(entry.hubnet_url!)}
                      className="inline-flex h-6 items-center gap-1 rounded border border-border bg-background px-2 text-[10.5px] text-foreground hover:bg-muted"
                    >
                      <ExternalLink size={10} />
                      打开
                    </button>
                  </div>
                </div>
              )}
              {entry.personal_url && (
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="min-w-0">
                    <span className="mr-1.5 text-[10.5px] text-muted-foreground">个人组网：</span>
                    <span className="font-mono text-[11.5px] text-foreground">
                      {entry.personal_url}
                    </span>
                  </div>
                  <div className="flex items-center gap-1">
                    <button
                      type="button"
                      onClick={() => void copyUrl('personal', entry.personal_url!)}
                      className="inline-flex h-6 items-center gap-1 rounded border border-border bg-background px-2 text-[10.5px] text-foreground hover:bg-muted"
                    >
                      {copiedKey === 'personal' ? <Check size={10} /> : <Copy size={10} />}
                      复制
                    </button>
                    <button
                      type="button"
                      onClick={() => void openExternalUrl(entry.personal_url!)}
                      className="inline-flex h-6 items-center gap-1 rounded border border-border bg-background px-2 text-[10.5px] text-foreground hover:bg-muted"
                    >
                      <ExternalLink size={10} />
                      打开
                    </button>
                  </div>
                </div>
              )}
            </div>
          )}

          {entry.enabled && scope === 'hubnet' && !gateway.hubnet_allow_inbound && (
            <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-amber-500/35 bg-amber-500/10 px-2.5 py-2 text-[11px] text-amber-700 dark:text-amber-300">
              <div className="flex items-center gap-1.5">
                <AlertTriangle size={13} className="shrink-0" />
                <span>本机当前未开启「允许组网成员访问本机开放的应用」，开启后其他成员即可直接访问。</span>
              </div>
              <button
                type="button"
                disabled={enableInboundMutation.isPending}
                onClick={() => enableInboundMutation.mutate()}
                className="inline-flex h-6 items-center gap-1 rounded bg-amber-600 px-2 text-[10.5px] font-medium text-white hover:bg-amber-500 disabled:opacity-50"
              >
                {enableInboundMutation.isPending ? (
                  <Loader2 size={10} className="animate-spin" />
                ) : (
                  <ShieldCheck size={11} />
                )}
                一键开启
              </button>
            </div>
          )}

          {gateway.last_error && entry.enabled && (
            <p className="text-[11px] text-amber-600 dark:text-amber-400">
              网关状态：{gateway.last_error}
            </p>
          )}

          <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
            <label className="space-y-1">
              <span className="block text-[11px] text-muted-foreground">应用子域名</span>
              <div className="flex items-center overflow-hidden rounded-md border border-border bg-background">
                <input
                  type="text"
                  value={subdomain}
                  onChange={(e) => setSubdomain(e.target.value)}
                  placeholder="pm"
                  className="h-7 w-full bg-transparent px-2 font-mono text-xs text-foreground outline-none"
                />
                <span className="shrink-0 border-l border-border bg-muted/40 px-2 py-1 font-mono text-[10.5px] text-muted-foreground">
                  .{gateway.self_mesh_domain || 'device'}.{gateway.hubnet_domain_suffix || 'mora'}
                </span>
              </div>
            </label>

            <label className="space-y-1">
              <span className="block text-[11px] text-muted-foreground">可见范围</span>
              <select
                value={scope}
                onChange={(e) => setScope(e.target.value as AppPublishScope)}
                className="h-7 w-full rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none"
              >
                <option value="hubnet">全网成员（所有 Astmora 组网用户）</option>
                <option value="personal">仅我的设备与同组成员</option>
              </select>
            </label>

            <label className="space-y-1">
              <span className="block text-[11px] text-muted-foreground">访问方式</span>
              <select
                value={accessMode}
                onChange={(e) => setAccessMode(e.target.value as AppAccessMode)}
                className="h-7 w-full rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none"
              >
                <option value="open">Astmora 账号免登直入</option>
                <option value="passcode">Astmora 免登 + 访问口令</option>
                <option value="allowlist">Astmora 免登 + 账号白名单</option>
              </select>
            </label>

            <label className="space-y-1">
              <span className="block text-[11px] text-muted-foreground">新成员默认角色</span>
              <select
                value={defaultRole}
                onChange={(e) => setDefaultRole(e.target.value)}
                className="h-7 w-full rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none"
              >
                <option value="member">协作成员（可创建/编辑/评论）</option>
                <option value="viewer">只读访客（仅查看）</option>
              </select>
            </label>
          </div>

          {accessMode === 'passcode' && (
            <label className="block space-y-1">
              <span className="block text-[11px] text-muted-foreground">
                应用访问口令{entry.has_passcode ? '（已设置，留空保持不变）' : '（至少 4 位）'}
              </span>
              <input
                type="password"
                value={passcode}
                onChange={(e) => setPasscode(e.target.value)}
                placeholder={entry.has_passcode ? '留空保持原口令' : '输入访问口令'}
                className="h-7 w-full rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none"
              />
            </label>
          )}

          {accessMode === 'allowlist' && (
            <label className="block space-y-1">
              <span className="block text-[11px] text-muted-foreground">
                允许访问的 Astmora 账号（逗号或空格分隔，本机主人默认放行）
              </span>
              <input
                type="text"
                value={allowedText}
                onChange={(e) => setAllowedText(e.target.value)}
                placeholder="例如：alice, bob"
                className="h-7 w-full rounded-md border border-border bg-background px-2 font-mono text-xs text-foreground outline-none"
              />
            </label>
          )}

          <div className="flex flex-wrap items-center justify-between gap-2 pt-0.5">
            <div className="min-w-0 text-[11px]">
              {feedback && <span className="text-emerald-600 dark:text-emerald-400">{feedback}</span>}
              {errorMsg && <span className="text-destructive">{errorMsg}</span>}
            </div>
            <button
              type="button"
              disabled={saveMutation.isPending || !pluginEnabled}
              onClick={() => saveMutation.mutate(undefined)}
              className="inline-flex h-7 items-center gap-1.5 rounded-md bg-brand px-3 text-[11.5px] font-medium text-brand-foreground transition-colors hover:bg-brand/90 disabled:opacity-50"
            >
              {saveMutation.isPending ? (
                <Loader2 size={11} className="animate-spin" />
              ) : (
                <Check size={11} />
              )}
              保存设置
            </button>
          </div>

          {/* Hub Online Apps Listing & Admin Review Section */}
          <div className="space-y-2 rounded-md border border-border/75 bg-background/70 p-2.5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-1.5 font-medium text-foreground">
                <Store size={13} className="text-brand" />
                <span>提交上架到「在线应用」（需管理员审核）</span>
              </div>
              {marketListing ? (
                <span
                  className={`rounded-full px-2 py-0.5 text-[10.5px] font-medium ${
                    marketListing.review_status === 'approved'
                      ? 'bg-emerald-500/12 text-emerald-600 dark:text-emerald-400'
                      : marketListing.review_status === 'pending'
                        ? 'bg-amber-500/12 text-amber-600 dark:text-amber-400'
                        : 'bg-destructive/12 text-destructive'
                  }`}
                >
                  {marketListing.review_status === 'approved'
                    ? '已审核上架 · 全网可见'
                    : marketListing.review_status === 'pending'
                      ? '待管理员审核'
                      : marketListing.review_status === 'rejected'
                        ? '已驳回（修改后可重提）'
                        : '已被管理员封禁下架'}
                </span>
              ) : (
                <span className="rounded-full bg-muted px-2 py-0.5 text-[10.5px] text-muted-foreground">
                  未上架（仅链接直连）
                </span>
              )}
            </div>

            <p className="text-[11px] leading-relaxed text-muted-foreground">
              仅分享链接给熟人时无需审核；如需展示在全网「在线应用」广场供所有成员发现，请提交给管理员审核。
            </p>

            {marketListing?.review_note && (
              <div className="rounded border border-amber-500/30 bg-amber-500/10 px-2 py-1 text-[11px] text-amber-700 dark:text-amber-300">
                管理员审核意见：{marketListing.review_note}
              </div>
            )}

            <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
              <input
                type="text"
                value={marketName}
                onChange={(e) => setMarketName(e.target.value)}
                placeholder="展示名称（留空用应用原名）"
                className="h-7 rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none"
              />
              <input
                type="text"
                value={marketDesc}
                onChange={(e) => setMarketDesc(e.target.value)}
                placeholder="一句话简介（展示在在线应用卡片）"
                className="h-7 rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none"
              />
            </div>

            {/* Admin-only Review Credentials & Instructions */}
            <div className="space-y-1.5 rounded-md border border-border/60 bg-muted/25 p-2">
              <div className="flex items-center gap-1 text-[10.5px] font-medium text-muted-foreground">
                <Lock size={10.5} />
                <span>供审核员体验（仅管理员可见，绝不会对普通用户展示）</span>
              </div>
              <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                <input
                  type="text"
                  value={reviewAccount}
                  onChange={(e) => setReviewAccount(e.target.value)}
                  placeholder="审核体验账号 / 口令（免登应用可留空）"
                  className="h-7 rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none"
                />
                <input
                  type="text"
                  value={reviewInstructions}
                  onChange={(e) => setReviewInstructions(e.target.value)}
                  placeholder="审核说明（选填，例如演示路径与功能点）"
                  className="h-7 rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none"
                />
              </div>
            </div>

            <div className="flex flex-wrap items-center justify-end gap-2">
              {marketListing && marketListing.review_status !== 'suspended' && (
                <button
                  type="button"
                  disabled={withdrawMarketMutation.isPending}
                  onClick={() => withdrawMarketMutation.mutate()}
                  className="inline-flex h-7 items-center rounded-md border border-border bg-background px-2.5 text-[11px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-50"
                >
                  撤回上架
                </button>
              )}
              <button
                type="button"
                disabled={
                  submitMarketMutation.isPending ||
                  !pluginEnabled ||
                  !gateway.hubnet_enabled ||
                  marketListing?.review_status === 'suspended'
                }
                onClick={() => submitMarketMutation.mutate()}
                className="inline-flex h-7 items-center gap-1.5 rounded-md border border-brand/40 bg-brand/12 px-3 text-[11.5px] font-medium text-brand transition-colors hover:bg-brand/20 disabled:opacity-50 dark:text-brand-bright"
              >
                {submitMarketMutation.isPending ? (
                  <Loader2 size={11} className="animate-spin" />
                ) : (
                  <Send size={11} />
                )}
                <span>
                  {marketListing?.review_status === 'approved'
                    ? '更新在线应用资料'
                    : marketListing?.review_status === 'pending'
                      ? '更新并重新排队审核'
                      : '提交在线应用审核'}
                </span>
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  )
}
