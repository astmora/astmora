import { Select } from '@/components/ui/select'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Check, FolderOpen, ShieldCheck, Upload, X } from 'lucide-react'
import { useEffect, useMemo, useState, type FormEvent } from 'react'

import {
  APP_STORE_QUERY_KEY,
  WORKBENCH_APPS_QUERY_KEY,
  fetchAppStore,
  fetchWorkbenchApps,
  publishAppStoreItem,
  type PublishAppStoreResult,
} from '@/components/apps/workbench-api'
import type { PluginRecord } from '@/components/plugins/api'

function bumpPatchVersion(version: string): string {
  const m = /^(\d+)\.(\d+)\.(\d+)(.*)$/.exec(version.trim())
  if (!m) return version.trim() || '1.0.1'
  return `${m[1]}.${m[2]}.${Number(m[3]) + 1}`
}

export function PublishAppModal({
  open,
  initialApp = null,
  onClose,
  onPublished,
  onAddSource,
}: {
  open: boolean
  initialApp?: PluginRecord | null
  onClose: () => void
  onPublished?: (result: PublishAppStoreResult) => void
  onAddSource?: () => void
}) {
  const queryClient = useQueryClient()
  const appsQuery = useQuery({
    queryKey: WORKBENCH_APPS_QUERY_KEY,
    queryFn: fetchWorkbenchApps,
    enabled: open && !initialApp,
    staleTime: 10_000,
    retry: false,
  })
  const storeQuery = useQuery({
    queryKey: APP_STORE_QUERY_KEY,
    queryFn: fetchAppStore,
    enabled: open,
    staleTime: 10_000,
    retry: false,
  })

  const candidateApps = useMemo(() => {
    if (initialApp) return [initialApp]
    return (appsQuery.data?.apps ?? []).filter(
      (rec) => rec.manifest.origin !== 'builtin' && rec.manifest.origin !== 'external',
    )
  }, [appsQuery.data?.apps, initialApp])

  const writableSources = useMemo(
    () => (storeQuery.data?.sources ?? []).filter((s) => Boolean(s.writable)),
    [storeQuery.data?.sources],
  )

  const [selectedId, setSelectedId] = useState('')
  const [sourceId, setSourceId] = useState('')
  const [version, setVersion] = useState('')
  const [error, setError] = useState('')
  const [publishedResult, setPublishedResult] = useState<PublishAppStoreResult | null>(null)

  const activeRecord = useMemo(
    () =>
      initialApp ??
      candidateApps.find((a) => a.manifest.id === selectedId) ??
      candidateApps[0] ??
      null,
    [candidateApps, initialApp, selectedId],
  )

  useEffect(() => {
    if (!open) return
    setError('')
    setPublishedResult(null)
    if (initialApp) {
      setSelectedId(initialApp.manifest.id)
      setVersion(initialApp.manifest.version || '1.0.0')
    } else if (candidateApps[0]) {
      setSelectedId(candidateApps[0].manifest.id)
      setVersion(candidateApps[0].manifest.version || '1.0.0')
    } else {
      setSelectedId('')
      setVersion('1.0.0')
    }
  }, [open, initialApp, candidateApps.length])

  useEffect(() => {
    if (!open || !activeRecord) return
    setVersion(activeRecord.manifest.version || '1.0.0')
  }, [open, activeRecord?.manifest.id])

  useEffect(() => {
    if (!open) return
    if (writableSources.length > 0 && !writableSources.some((s) => s.id === sourceId)) {
      setSourceId(writableSources[0].id)
    }
  }, [open, sourceId, writableSources])

  const publishMutation = useMutation({
    mutationFn: () => {
      if (!activeRecord) throw new Error('请选择要发布的本地应用')
      return publishAppStoreItem({
        id: activeRecord.manifest.id,
        source_id: sourceId || undefined,
        version: version.trim() || undefined,
      })
    },
    onSuccess: async (res) => {
      setError('')
      setPublishedResult(res)
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: APP_STORE_QUERY_KEY }),
        queryClient.invalidateQueries({ queryKey: WORKBENCH_APPS_QUERY_KEY }),
        queryClient.invalidateQueries({ queryKey: ['plugins'] }),
      ])
      onPublished?.(res)
    },
    onError: (err: Error) => {
      setError(err.message)
    },
  })

  if (!open) return null

  const targetSource = writableSources.find((s) => s.id === sourceId)
  const isLegacyManifest = activeRecord?.manifest.manifest_file === 'PLUGIN.yaml'

  const handleSubmit = (e: FormEvent) => {
    e.preventDefault()
    publishMutation.mutate()
  }

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-4 backdrop-blur-[2px]"
      onClick={onClose}
    >
      <form
        className="w-full max-w-lg space-y-4 rounded-xl border border-border bg-background p-5 shadow-2xl"
        onClick={(e) => e.stopPropagation()}
        onSubmit={handleSubmit}
      >
        <div className="flex items-start justify-between gap-2">
          <div className="space-y-0.5">
            <h2 className="flex items-center gap-1.5 text-sm font-medium text-foreground">
              <Upload size={14} className="text-brand dark:text-brand-bright" />
              <span>发布到本地应用商店</span>
            </h2>
            <p className="text-[11.5px] text-muted-foreground">
              以独立 <code className="font-mono text-foreground">APP.yaml</code> 规范打包，经零信任扫描与 SHA-256 签名后上架到应用商店仓库。
            </p>
          </div>
          <button
            type="button"
            aria-label="关闭"
            onClick={onClose}
            className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-muted"
          >
            <X size={15} />
          </button>
        </div>

        {publishedResult ? (
          <div className="space-y-3 rounded-xl border border-emerald-500/35 bg-emerald-500/8 p-4 text-xs">
            <div className="flex items-center gap-2 font-medium text-emerald-700 dark:text-emerald-300">
              <Check size={14} />
              <span>
                已成功发布应用「{publishedResult.name}」v{publishedResult.version} 到「
                {publishedResult.source_name}」
              </span>
            </div>
            <div className="space-y-1 text-[11px] text-muted-foreground">
              <p>
                清单规范：<code className="font-mono text-foreground">{publishedResult.manifest_file}</code>（独立应用商店索引）
              </p>
              <p className="truncate font-mono">SHA-256: {publishedResult.tree_sha256}</p>
              <p className="truncate font-mono">目录: {publishedResult.store_path}</p>
            </div>
            <div className="flex justify-end gap-2 pt-1">
              <button
                type="button"
                onClick={onClose}
                className="h-8 rounded-lg bg-brand px-3.5 text-xs font-medium text-on-brand hover:bg-brand/90"
              >
                完成
              </button>
            </div>
          </div>
        ) : (
          <>
            {initialApp ? (
              <div className="flex items-center justify-between gap-2 rounded-lg border border-border bg-card px-3 py-2.5 text-xs">
                <div className="min-w-0">
                  <div className="truncate font-medium text-foreground">
                    {initialApp.manifest.name}
                  </div>
                  <div className="truncate font-mono text-[11px] text-muted-foreground">
                    {initialApp.manifest.id}
                  </div>
                </div>
                <span className="shrink-0 rounded-md bg-brand/12 px-2 py-0.5 font-mono text-[11px] font-medium text-brand dark:text-brand-bright">
                  {initialApp.manifest.manifest_file || 'APP.yaml'}
                </span>
              </div>
            ) : candidateApps.length === 0 ? (
              <div className="rounded-lg border border-dashed border-border bg-muted/30 p-4 text-xs text-muted-foreground">
                暂无可发布的本地工作台应用。你可以点击「新建应用」创建，或使用{' '}
                <code className="font-mono text-foreground">scripts/astmora_app_tool.py init</code> 在{' '}
                <code className="font-mono text-foreground">_ai/apps/&lt;id&gt;/</code> 下开发新应用。
              </div>
            ) : (
              <label className="block space-y-1 text-xs text-muted-foreground">
                <span>选择要发布的本地工作台应用</span>
                <Select
                  value={activeRecord?.manifest.id ?? ''}
                  onChange={(e) => setSelectedId(e.target.value)}
                  className="h-8.5 w-full rounded-lg border border-border-accent bg-card px-2.5 text-xs text-foreground outline-none"
                >
                  {candidateApps.map((rec) => (
                    <option key={rec.manifest.id} value={rec.manifest.id}>
                      {rec.manifest.name} ({rec.manifest.id} · v{rec.manifest.version})
                    </option>
                  ))}
                </Select>
              </label>
            )}

            {activeRecord && (
              <div className="grid gap-3 sm:grid-cols-2">
                <label className="block space-y-1 text-xs text-muted-foreground">
                  <span className="flex items-center justify-between">
                    <span>发布版本号 (SemVer)</span>
                    <button
                      type="button"
                      onClick={() => setVersion((v) => bumpPatchVersion(v))}
                      className="font-mono text-[10.5px] text-brand hover:underline dark:text-brand-bright"
                    >
                      +0.0.1
                    </button>
                  </span>
                  <input
                    required
                    value={version}
                    onChange={(e) => setVersion(e.target.value)}
                    placeholder="1.0.0"
                    className="h-8.5 w-full rounded-lg border border-border bg-card px-2.5 font-mono text-xs text-foreground outline-none focus:border-border-accent"
                  />
                </label>

                <label className="block space-y-1 text-xs text-muted-foreground">
                  <span>目标应用商店源（本机目录）</span>
                  {writableSources.length > 0 ? (
                    <Select
                      value={sourceId}
                      onChange={(e) => setSourceId(e.target.value)}
                      className="h-8.5 w-full rounded-lg border border-border bg-card px-2.5 text-xs text-foreground outline-none focus:border-border-accent"
                    >
                      {writableSources.map((src) => (
                        <option key={src.id} value={src.id}>
                          {src.name} ({src.id})
                        </option>
                      ))}
                    </Select>
                  ) : (
                    <div className="flex h-8.5 items-center justify-between rounded-lg border border-dashed border-border bg-muted/30 px-2.5 text-[11px] text-muted-foreground">
                      <span>暂无本机可写商店源</span>
                      {onAddSource && (
                        <button
                          type="button"
                          onClick={() => {
                            onClose()
                            onAddSource()
                          }}
                          className="font-medium text-brand hover:underline dark:text-brand-bright"
                        >
                          去添加源
                        </button>
                      )}
                    </div>
                  )}
                </label>
              </div>
            )}

            {targetSource && (
              <div className="flex items-center gap-1.5 rounded-lg border border-border/70 bg-muted/25 px-3 py-2 text-[11px] text-muted-foreground">
                <FolderOpen size={12} className="shrink-0" />
                <span className="truncate font-mono">{targetSource.location}</span>
              </div>
            )}

            <div className="flex items-start gap-2 rounded-lg border border-border/80 bg-muted/20 px-3 py-2 text-[11px] leading-4.5 text-muted-foreground">
              <ShieldCheck size={13} className="mt-0.5 shrink-0 text-status-online" />
              <span>
                {isLegacyManifest
                  ? '检测到该应用当前使用旧版 PLUGIN.yaml，发布时将自动无损升级为标准 APP.yaml（schema_version: 1），执行零信任静态安全扫描并写入 astmora-apps 仓库。'
                  : '发布前将自动执行零信任静态安全扫描（拦截硬编码密钥、符号链接与危险命令）、计算 tree_sha256 并更新应用商店 registry.json（保留版本历史供一键回滚）。'}
              </span>
            </div>

            {error && (
              <p className="rounded-lg border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive">
                {error}
              </p>
            )}

            <div className="flex justify-end gap-2">
              <button
                type="button"
                onClick={onClose}
                className="h-8 rounded-lg border border-border px-3 text-xs text-foreground hover:bg-muted"
              >
                取消
              </button>
              <button
                type="submit"
                disabled={
                  publishMutation.isPending || !activeRecord || writableSources.length === 0
                }
                className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-brand px-3.5 text-xs font-medium text-on-brand shadow-xs hover:bg-brand/90 disabled:opacity-50"
              >
                <Upload size={12} />
                <span>{publishMutation.isPending ? '扫描并发布中…' : '发布到应用商店'}</span>
              </button>
            </div>
          </>
        )}
      </form>
    </div>
  )
}
