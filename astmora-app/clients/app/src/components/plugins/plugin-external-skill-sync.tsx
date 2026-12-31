import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import {
  ArrowUpCircle,
  Check,
  ChevronDown,
  ChevronUp,
  Download,
  FolderPlus,
  Laptop,
  Loader2,
  RefreshCw,
  Server,
  Share2,
  Trash2,
} from 'lucide-react'
import { useEffect, useMemo, useRef, useState } from 'react'

import {
  fetchPluginExternalSkills,
  installPluginExternalSkills,
  uninstallPluginExternalSkills,
  type ExternalSkillOpItem,
  type ExternalSkillRequestOptions,
  type ExternalSkillTargetHost,
  type ExternalSkillTargetView,
  type InstallExternalSkillInput,
} from '@/components/plugins/api'
import { isConnectedToRemoteHost } from '@/server-base'

function formatOpSummary(
  results: ExternalSkillOpItem[],
  remoteMode: boolean,
  targetHost: ExternalSkillTargetHost,
): string {
  const installed = results.filter((r) => r.action === 'installed')
  const updated = results.filter((r) => r.action === 'updated')
  const unchanged = results.filter((r) => r.action === 'unchanged')
  const uninstalled = results.filter((r) => r.action === 'uninstalled')

  const wherePrefix = remoteMode
    ? targetHost === 'local'
      ? '本机：'
      : '远端主机：'
    : ''

  const parts: string[] = []
  if (installed.length > 0) {
    parts.push(`已安装到${wherePrefix}${installed.map((r) => r.target_name).join('、')}`)
  }
  if (updated.length > 0) {
    parts.push(`已更新（${wherePrefix}${updated.map((r) => r.target_name).join('、')}）`)
  }
  if (uninstalled.length > 0) {
    parts.push(`已从${wherePrefix}移除 ${uninstalled.map((r) => r.target_name).join('、')}`)
  }
  if (parts.length === 0 && unchanged.length > 0) {
    parts.push(`已是最新版本（${wherePrefix}${unchanged.map((r) => r.target_name).join('、')}）`)
  }
  if (parts.length === 0) return '操作已完成'
  const hint =
    remoteMode && targetHost === 'local' && (installed.length > 0 || updated.length > 0)
      ? '重开对应工具新会话生效，astmora CLI 会自动复用当前远端主机'
      : '新开对应工具会话即生效'
  return `${parts.join('；')}（${hint}）`
}

function formatUpdatedAt(iso?: string): string {
  if (!iso) return ''
  const dt = new Date(iso)
  if (Number.isNaN(dt.getTime())) return ''
  return dt.toLocaleString('zh-CN', {
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
  })
}

export function PluginExternalSkillSyncBar({
  pluginId,
  pluginName,
  description,
  sourceVersion,
  skillBody,
  skillLoading = false,
}: {
  pluginId: string
  pluginName?: string
  description?: string
  sourceVersion?: string
  skillBody?: string
  skillLoading?: boolean
}) {
  const queryClient = useQueryClient()
  const remoteMode = isConnectedToRemoteHost()
  // When attached to a remote host from a local desktop client, default to installing into the
  // user's current local machine (e.g. Windows Codex / Claude Code) while offering 1-click toggle
  // to the connected remote host.
  const [targetHost, setTargetHost] = useState<ExternalSkillTargetHost>('local')
  const effectiveTargetHost: ExternalSkillTargetHost = remoteMode ? targetHost : 'remote'
  const queryKey = [
    'plugin-external-skills',
    pluginId,
    effectiveTargetHost,
    effectiveTargetHost === 'local' ? (skillBody?.length ?? 0) : 0,
  ] as const
  const [showAllTargets, setShowAllTargets] = useState(false)
  const [showCustomInput, setShowCustomInput] = useState(false)
  const [customDir, setCustomDir] = useState('')
  const [busyKey, setBusyKey] = useState('')
  const [feedback, setFeedback] = useState('')
  const [errorMsg, setErrorMsg] = useState('')
  const feedbackTimerRef = useRef<number | null>(null)

  const requestOptions: ExternalSkillRequestOptions = useMemo(
    () => ({
      targetHost: effectiveTargetHost,
      source: {
        plugin_id: pluginId,
        plugin_name: pluginName,
        description,
        version: sourceVersion,
        skill_body: skillBody,
      },
    }),
    [description, effectiveTargetHost, pluginId, pluginName, skillBody, sourceVersion],
  )

  const scheduleClearFeedback = (ms: number) => {
    if (feedbackTimerRef.current !== null) {
      window.clearTimeout(feedbackTimerRef.current)
    }
    feedbackTimerRef.current = window.setTimeout(() => {
      feedbackTimerRef.current = null
      setFeedback('')
    }, ms)
  }

  useEffect(() => {
    setFeedback('')
    setErrorMsg('')
    setShowCustomInput(false)
    setCustomDir('')
    return () => {
      if (feedbackTimerRef.current !== null) {
        window.clearTimeout(feedbackTimerRef.current)
        feedbackTimerRef.current = null
      }
    }
  }, [pluginId, effectiveTargetHost])

  const waitingLocalSkillBody =
    remoteMode && effectiveTargetHost === 'local' && skillLoading && !skillBody

  const statusQuery = useQuery({
    queryKey,
    queryFn: () => fetchPluginExternalSkills(pluginId, requestOptions),
    enabled: !waitingLocalSkillBody,
    staleTime: 10_000,
    retry: false,
  })

  const installMutation = useMutation({
    mutationFn: ({
      key,
      input,
    }: {
      key: string
      input: InstallExternalSkillInput
    }) => {
      setBusyKey(key)
      return installPluginExternalSkills(pluginId, input, requestOptions)
    },
    onSuccess: (res) => {
      setBusyKey('')
      setErrorMsg('')
      queryClient.setQueryData(queryKey, res.status)
      setFeedback(formatOpSummary(res.results, remoteMode, effectiveTargetHost))
      if (res.results.some((r) => r.target_id === 'custom')) {
        setCustomDir('')
        setShowCustomInput(false)
      }
      scheduleClearFeedback(6500)
    },
    onError: (err) => {
      setBusyKey('')
      setFeedback('')
      setErrorMsg(err instanceof Error ? err.message : '安装或更新外部 Skill 失败')
    },
  })

  const uninstallMutation = useMutation({
    mutationFn: ({ targetId }: { targetId: string }) => {
      setBusyKey(`uninstall:${targetId}`)
      return uninstallPluginExternalSkills(pluginId, { targets: [targetId] }, requestOptions)
    },
    onSuccess: (res) => {
      setBusyKey('')
      setErrorMsg('')
      queryClient.setQueryData(queryKey, res.status)
      setFeedback(formatOpSummary(res.results, remoteMode, effectiveTargetHost))
      scheduleClearFeedback(4500)
    },
    onError: (err) => {
      setBusyKey('')
      setFeedback('')
      setErrorMsg(err instanceof Error ? err.message : '卸载外部 Skill 失败')
    },
  })

  const data = statusQuery.data
  const anyBusy = installMutation.isPending || uninstallMutation.isPending

  const { primaryTargets, extraTargets, uninstalledDetectedCount } = useMemo(() => {
    const all = data?.targets ?? []
    const primary: ExternalSkillTargetView[] = []
    const extra: ExternalSkillTargetView[] = []
    let uninstalledDetected = 0
    for (const item of all) {
      if (item.detected && !item.installed) {
        uninstalledDetected += 1
      }
      if (item.detected || item.installed) {
        primary.push(item)
      } else {
        extra.push(item)
      }
    }
    // If nothing is detected yet on a fresh host, show all known targets directly.
    if (primary.length === 0) {
      return {
        primaryTargets: all,
        extraTargets: [] as ExternalSkillTargetView[],
        uninstalledDetectedCount: 0,
      }
    }
    return {
      primaryTargets: primary,
      extraTargets: extra,
      uninstalledDetectedCount: uninstalledDetected,
    }
  }, [data?.targets])

  const visibleTargets = showAllTargets
    ? [...primaryTargets, ...extraTargets]
    : primaryTargets

  return (
    <div className="space-y-2.5 border-b border-border/70 bg-muted/15 px-4 py-3 text-xs">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 flex-wrap items-center gap-1.5">
          <Share2 size={12.5} className="shrink-0 text-brand dark:text-brand-bright" />
          <span className="font-medium text-foreground">外部 AI 工具 Skill 分发</span>
          {sourceVersion ? (
            <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
              v{sourceVersion}
            </span>
          ) : null}
          {remoteMode ? (
            <div
              className="inline-flex items-center rounded-md border border-border/80 bg-background/80 p-0.5"
              role="group"
              aria-label="Skill 安装目标主机"
            >
              <button
                type="button"
                disabled={anyBusy}
                onClick={() => setTargetHost('local')}
                className={`inline-flex h-5 items-center gap-1 rounded px-2 text-[10.5px] font-medium transition-colors ${
                  effectiveTargetHost === 'local'
                    ? 'bg-brand text-on-brand shadow-2xs'
                    : 'text-muted-foreground hover:text-foreground'
                }`}
                title="安装到当前这台电脑上的 Codex / Claude Code / AGY / Cursor 等外部工具目录"
              >
                <Laptop size={10.5} />
                <span>本机</span>
              </button>
              <button
                type="button"
                disabled={anyBusy}
                onClick={() => setTargetHost('remote')}
                className={`inline-flex h-5 items-center gap-1 rounded px-2 text-[10.5px] font-medium transition-colors ${
                  effectiveTargetHost === 'remote'
                    ? 'bg-sky-600 text-white shadow-2xs'
                    : 'text-muted-foreground hover:text-foreground'
                }`}
                title="安装到所连接的远端主机上的外部 AI 工具目录"
              >
                <Server size={10.5} />
                <span>远端主机</span>
              </button>
            </div>
          ) : null}
          {data && data.installed_count > 0 ? (
            <span className="rounded bg-emerald-500/12 px-1.5 py-0.5 text-[10.5px] font-medium text-emerald-700 dark:text-emerald-300">
              已同步 {data.installed_count}
            </span>
          ) : null}
          {data && data.outdated_count > 0 ? (
            <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-[10.5px] font-medium text-amber-700 dark:text-amber-300">
              {data.outdated_count} 个待更新
            </span>
          ) : null}
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          {data && data.outdated_count > 0 ? (
            <button
              type="button"
              disabled={anyBusy}
              onClick={() =>
                installMutation.mutate({
                  key: 'batch:update',
                  input: { update_installed: true },
                })
              }
              className="inline-flex h-6.5 items-center gap-1 rounded-md bg-amber-500 px-2.5 text-[11px] font-medium text-white shadow-2xs transition-colors hover:bg-amber-500/90 disabled:opacity-50"
            >
              {busyKey === 'batch:update' ? (
                <Loader2 size={11} className="animate-spin" />
              ) : (
                <ArrowUpCircle size={11} />
              )}
              <span>一键更新 ({data.outdated_count})</span>
            </button>
          ) : null}

          {data && data.detected_count > 0 ? (
            <button
              type="button"
              disabled={anyBusy}
              onClick={() =>
                installMutation.mutate({
                  key: 'batch:detected',
                  input: { all_detected: true },
                })
              }
              className={`inline-flex h-6.5 items-center gap-1 rounded-md px-2.5 text-[11px] font-medium transition-colors disabled:opacity-50 ${
                uninstalledDetectedCount > 0
                  ? 'bg-brand text-on-brand shadow-2xs hover:bg-brand/90'
                  : 'border border-border bg-background text-foreground hover:bg-muted'
              }`}
              title="将当前 SKILL.md 一次性安装/更新到所有已检测到的外部工具目录"
            >
              {busyKey === 'batch:detected' ? (
                <Loader2 size={11} className="animate-spin" />
              ) : (
                <Download size={11} />
              )}
              <span>
                {uninstalledDetectedCount > 0
                  ? `一键安装到已检测 (${uninstalledDetectedCount})`
                  : '全部重新同步'}
              </span>
            </button>
          ) : null}

          <button
            type="button"
            disabled={anyBusy}
            onClick={() => setShowCustomInput((v) => !v)}
            className={`inline-flex h-6.5 items-center gap-1 rounded-md border px-2 text-[11px] transition-colors disabled:opacity-50 ${
              showCustomInput
                ? 'border-brand/50 bg-brand/10 text-brand dark:text-brand-bright'
                : 'border-border bg-background text-muted-foreground hover:bg-muted hover:text-foreground'
            }`}
            title="安装到指定自定义目录（例如项目内 .agents/skills）"
          >
            <FolderPlus size={11} />
            <span>自定义目录</span>
          </button>

          <button
            type="button"
            disabled={statusQuery.isFetching || anyBusy}
            onClick={() => void statusQuery.refetch()}
            className="inline-flex size-6.5 items-center justify-center rounded-md border border-border bg-background text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-50"
            title="刷新外部工具安装状态"
            aria-label="刷新外部工具安装状态"
          >
            <RefreshCw size={11} className={statusQuery.isFetching ? 'animate-spin' : ''} />
          </button>
        </div>
      </div>

      {(waitingLocalSkillBody || (statusQuery.isLoading && !data)) ? (
        <div className="flex items-center gap-1.5 text-[11px] text-muted-foreground">
          <Loader2 size={11} className="animate-spin" />
          <span>
            正在检测{remoteMode ? (effectiveTargetHost === 'local' ? '本机' : '远端主机') : ''} Codex / Claude Code / Grok / AGY / Pi 等外部工具…
          </span>
        </div>
      ) : statusQuery.isError ? (
        <div className="flex flex-wrap items-center gap-2 text-[11px] text-destructive">
          <span>{(statusQuery.error as Error)?.message || '检测外部 AI 工具失败'}</span>
          {remoteMode ? (
            <button
              type="button"
              onClick={() =>
                setTargetHost(effectiveTargetHost === 'local' ? 'remote' : 'local')
              }
              className="inline-flex h-5.5 items-center rounded border border-border bg-background px-2 text-[10.5px] font-medium text-foreground transition-colors hover:bg-muted"
            >
              切换为{effectiveTargetHost === 'local' ? '远端主机' : '本机'}
            </button>
          ) : null}
        </div>
      ) : data && !data.has_skill_doc ? (
        <p className="text-[11px] text-muted-foreground">当前应用暂无可导出的 SKILL.md 正文</p>
      ) : (
        <>
          <div className="grid grid-cols-1 gap-1.5 sm:grid-cols-2 lg:grid-cols-3">
            {visibleTargets.map((target) => {
              const isInstalling = busyKey === `install:${target.id}`
              const isUninstalling = busyKey === `uninstall:${target.id}`
              const updatedLabel = formatUpdatedAt(target.installed_updated_at)
              const tooltip = [
                `${target.name} · ${target.short_path}`,
                `目标文件：${target.skill_file}`,
                updatedLabel ? `上次写入：${updatedLabel}` : '',
              ]
                .filter(Boolean)
                .join('\n')

              return (
                <div
                  key={target.id}
                  title={tooltip}
                  className={`flex items-center justify-between gap-2 rounded-lg border px-2.5 py-1.5 transition-colors ${
                    target.state === 'outdated'
                      ? 'border-amber-500/45 bg-amber-500/[0.06]'
                      : target.state === 'up_to_date'
                        ? 'border-emerald-500/30 bg-emerald-500/[0.04]'
                        : target.detected
                          ? 'border-border/80 bg-background/80'
                          : 'border-border/55 bg-background/40 opacity-80'
                  }`}
                >
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-1.5">
                      <span
                        className={`size-1.5 shrink-0 rounded-full ${
                          target.state === 'up_to_date'
                            ? 'bg-emerald-500'
                            : target.state === 'outdated'
                              ? 'bg-amber-500'
                              : target.detected
                                ? 'bg-muted-foreground/60'
                                : 'bg-muted-foreground/25'
                        }`}
                      />
                      <span className="truncate text-[11.5px] font-medium text-foreground">
                        {target.name}
                      </span>
                    </div>
                    <div className="mt-0.5 flex items-center gap-1.5 truncate font-mono text-[10px] text-muted-foreground">
                      <span className="truncate">{target.short_path}</span>
                    </div>
                  </div>

                  <div className="flex shrink-0 items-center gap-1">
                    {target.state === 'outdated' ? (
                      <button
                        type="button"
                        disabled={anyBusy}
                        onClick={() =>
                          installMutation.mutate({
                            key: `install:${target.id}`,
                            input: { targets: [target.id] },
                          })
                        }
                        className="inline-flex h-6 items-center gap-1 rounded bg-amber-500/18 px-2 text-[10.5px] font-medium text-amber-700 transition-colors hover:bg-amber-500/28 disabled:opacity-50 dark:text-amber-300"
                      >
                        {isInstalling ? (
                          <Loader2 size={10} className="animate-spin" />
                        ) : (
                          <ArrowUpCircle size={10} />
                        )}
                        <span>更新</span>
                      </button>
                    ) : target.state === 'up_to_date' ? (
                      <button
                        type="button"
                        disabled={anyBusy}
                        onClick={() =>
                          installMutation.mutate({
                            key: `install:${target.id}`,
                            input: { targets: [target.id] },
                          })
                        }
                        className="inline-flex h-6 items-center gap-1 rounded bg-emerald-500/12 px-2 text-[10.5px] font-medium text-emerald-700 transition-colors hover:bg-emerald-500/20 disabled:opacity-50 dark:text-emerald-300"
                        title="已是最新版本（点击可再次校验同步）"
                      >
                        {isInstalling ? (
                          <Loader2 size={10} className="animate-spin" />
                        ) : (
                          <Check size={10} />
                        )}
                        <span>已最新</span>
                      </button>
                    ) : (
                      <button
                        type="button"
                        disabled={anyBusy}
                        onClick={() =>
                          installMutation.mutate({
                            key: `install:${target.id}`,
                            input: { targets: [target.id] },
                          })
                        }
                        className="inline-flex h-6 items-center gap-1 rounded border border-border bg-background px-2 text-[10.5px] font-medium text-foreground transition-colors hover:bg-muted disabled:opacity-50"
                      >
                        {isInstalling ? (
                          <Loader2 size={10} className="animate-spin" />
                        ) : (
                          <Download size={10} />
                        )}
                        <span>安装</span>
                      </button>
                    )}

                    {target.installed ? (
                      <button
                        type="button"
                        disabled={anyBusy}
                        onClick={() => uninstallMutation.mutate({ targetId: target.id })}
                        className="inline-flex size-6 items-center justify-center rounded text-muted-foreground transition-colors hover:bg-destructive/10 hover:text-destructive disabled:opacity-50"
                        title={`从 ${target.name} 卸载此 Skill`}
                        aria-label={`从 ${target.name} 卸载此 Skill`}
                      >
                        {isUninstalling ? (
                          <Loader2 size={10.5} className="animate-spin" />
                        ) : (
                          <Trash2 size={10.5} />
                        )}
                      </button>
                    ) : null}
                  </div>
                </div>
              )
            })}
          </div>

          {extraTargets.length > 0 ? (
            <div className="flex items-center justify-between pt-0.5">
              <button
                type="button"
                onClick={() => setShowAllTargets((v) => !v)}
                className="inline-flex items-center gap-1 text-[11px] text-muted-foreground transition-colors hover:text-foreground"
              >
                {showAllTargets ? <ChevronUp size={12} /> : <ChevronDown size={12} />}
                <span>
                  {showAllTargets
                    ? '收起未检测到的工具'
                    : `显示其余 ${extraTargets.length} 个未检测工具（${extraTargets.map((t) => t.name).join(' / ')}）`}
                </span>
              </button>
            </div>
          ) : null}
        </>
      )}

      {showCustomInput ? (
        <div className="flex flex-wrap items-center gap-1.5 rounded-lg border border-border/80 bg-background/80 p-2">
          <input
            type="text"
            value={customDir}
            onChange={(e) => setCustomDir(e.target.value)}
            placeholder="输入目标 skills 目录，例如 ~/my-repo/.agents/skills"
            spellCheck={false}
            className="h-7 min-w-[220px] flex-1 rounded-md border border-border bg-background px-2.5 font-mono text-[11px] text-foreground outline-none focus:border-foreground/50"
          />
          <button
            type="button"
            disabled={anyBusy || !customDir.trim()}
            onClick={() =>
              installMutation.mutate({
                key: 'install:custom',
                input: { custom_dir: customDir.trim() },
              })
            }
            className="inline-flex h-7 items-center gap-1 rounded-md bg-brand px-2.5 text-[11px] font-medium text-on-brand shadow-2xs transition-colors hover:bg-brand/90 disabled:opacity-50"
          >
            {busyKey === 'install:custom' ? (
              <Loader2 size={11} className="animate-spin" />
            ) : (
              <Download size={11} />
            )}
            <span>安装 / 更新到此目录</span>
          </button>
        </div>
      ) : null}

      {feedback ? (
        <p className="flex items-center gap-1.5 text-[11px] text-emerald-700 dark:text-emerald-300">
          <Check size={12} className="shrink-0" />
          <span>{feedback}</span>
        </p>
      ) : null}

      {errorMsg ? (
        <p className="text-[11px] text-destructive" role="alert">
          {errorMsg}
        </p>
      ) : null}
    </div>
  )
}
