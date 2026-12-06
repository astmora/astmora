import { RefreshCw, Shield, ShieldAlert, ShieldCheck, Webhook, X } from 'lucide-react'
import { useEffect, useState } from 'react'

import {
  getSecurityPolicy,
  reloadSecurityPolicy,
  updateSecurityPolicy,
  type SecurityPermissionMode,
  type SecurityPolicySnapshot,
} from '../api'

const MODE_OPTIONS: Array<{
  id: SecurityPermissionMode
  label: string
  hint: string
}> = [
  { id: 'read_only', label: '只读', hint: '仅允许读取与只读命令' },
  { id: 'workspace_write', label: '工作区写入', hint: '推荐：隔离写入 + 高危审批' },
  { id: 'danger_full_access', label: '完全放行', hint: '关闭沙箱限制（仅限隔离环境）' },
]

export function SecurityPolicyManager() {
  const [snapshot, setSnapshot] = useState<SecurityPolicySnapshot | null>(null)
  const [loading, setLoading] = useState(true)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState('')

  useEffect(() => {
    let active = true
    void (async () => {
      try {
        const data = await getSecurityPolicy()
        if (active) setSnapshot(data)
      } catch (err) {
        if (active) setError(err instanceof Error ? err.message : '加载安全策略失败')
      } finally {
        if (active) setLoading(false)
      }
    })()
    return () => {
      active = false
    }
  }, [])

  async function patchPolicy(payload: Parameters<typeof updateSecurityPolicy>[0]) {
    if (saving) return
    setSaving(true)
    setError('')
    try {
      const next = await updateSecurityPolicy(payload)
      setSnapshot(next)
    } catch (err) {
      setError(err instanceof Error ? err.message : '更新安全策略失败')
    } finally {
      setSaving(false)
    }
  }

  async function handleReload() {
    if (saving) return
    setSaving(true)
    setError('')
    try {
      const next = await reloadSecurityPolicy()
      setSnapshot(next)
    } catch (err) {
      setError(err instanceof Error ? err.message : '重载项目策略失败')
    } finally {
      setSaving(false)
    }
  }

  async function removeAllowKey(key: string) {
    if (!snapshot) return
    const nextKeys = (snapshot.policy.allow_approval_keys ?? []).filter((item) => item !== key)
    await patchPolicy({ allow_approval_keys: nextKeys })
  }

  const policy = snapshot?.policy
  const sandbox = snapshot?.sandbox
  const hooks = snapshot?.hooks ?? []
  const allowKeys = policy?.allow_approval_keys ?? []
  const denyRules = policy?.deny_rules ?? []

  return (
    <section className="space-y-3" aria-label="安全护栏与项目策略">
      <div className="flex items-start justify-between gap-2">
        <div className="flex flex-col gap-1">
          <div className="flex items-center gap-2">
            <h2 className="text-sm font-medium text-foreground">安全护栏与项目策略</h2>
            {sandbox && (
              <span
                className={`inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[10px] font-medium ${
                  sandbox.enforced
                    ? 'border-emerald-500/40 bg-emerald-500/10 text-emerald-400'
                    : 'border-border bg-muted text-muted-foreground'
                }`}
              >
                <ShieldCheck size={11} />
                <span>
                  {sandbox.backend}
                  {sandbox.abi_version ? ` v${sandbox.abi_version}` : ''}
                </span>
              </span>
            )}
          </div>
          <p className="text-xs text-muted-foreground">
            分层权限档位、OS 沙箱隔离与 <span className="font-mono">.astmora/policy.yaml</span> 确定性 Hooks。
          </p>
        </div>
        <button
          type="button"
          disabled={saving || loading}
          onClick={() => void handleReload()}
          title="重新加载 .astmora/policy.yaml 与 Hooks"
          className="inline-flex h-7 shrink-0 items-center gap-1.5 rounded-md border border-border bg-card px-2.5 text-xs text-muted-foreground transition-colors hover:border-border-accent hover:text-foreground disabled:opacity-50"
        >
          <RefreshCw size={12} className={saving ? 'animate-spin' : ''} />
          <span>重载策略</span>
        </button>
      </div>

      <div className="divide-y divide-border overflow-hidden rounded-lg border border-border bg-card">
        {loading ? (
          <div className="px-4 py-4 text-xs text-muted-foreground">正在读取内核安全状态…</div>
        ) : !policy ? (
          <div className="px-4 py-4 text-xs text-muted-foreground">暂未连接到安全策略接口。</div>
        ) : (
          <>
            <div className="flex flex-col gap-3 px-4 py-3 sm:flex-row sm:items-center sm:justify-between">
              <div>
                <p className="text-sm font-normal text-foreground">权限档位</p>
                <p className="text-xs text-muted-foreground">
                  {MODE_OPTIONS.find((m) => m.id === policy.mode)?.hint}
                </p>
              </div>
              <div className="inline-grid grid-cols-3 gap-0.5 rounded-lg border border-border bg-background p-0.5">
                {MODE_OPTIONS.map((item) => {
                  const selected = policy.mode === item.id
                  const danger = item.id === 'danger_full_access'
                  return (
                    <button
                      key={item.id}
                      type="button"
                      disabled={saving}
                      aria-pressed={selected}
                      onClick={() => void patchPolicy({ mode: item.id })}
                      className={`inline-flex h-7 items-center justify-center gap-1 rounded-md px-2.5 text-xs transition-colors disabled:opacity-50 ${
                        selected
                          ? danger
                            ? 'bg-destructive/20 font-medium text-destructive'
                            : 'bg-muted font-medium text-foreground'
                          : 'font-normal text-muted-foreground hover:text-foreground'
                      }`}
                    >
                      {danger ? <ShieldAlert size={11} /> : <Shield size={11} />}
                      <span>{item.label}</span>
                    </button>
                  )
                })}
              </div>
            </div>

            <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-3">
              <div>
                <p className="text-sm font-normal text-foreground">防护开关</p>
                <p className="text-xs text-muted-foreground">控制子进程 OS 写沙箱与高危命令人工审批。</p>
              </div>
              <div className="flex flex-wrap gap-2">
                <button
                  type="button"
                  disabled={saving || policy.mode === 'danger_full_access'}
                  onClick={() => void patchPolicy({ enable_os_sandbox: !policy.enable_os_sandbox })}
                  className={`inline-flex h-7 items-center gap-1.5 rounded-md border px-2.5 text-xs transition-colors disabled:opacity-50 ${
                    policy.enable_os_sandbox
                      ? 'border-emerald-500/40 bg-emerald-500/10 font-medium text-emerald-400'
                      : 'border-border bg-background text-muted-foreground'
                  }`}
                >
                  <span>OS 沙箱：{policy.enable_os_sandbox ? '开启' : '关闭'}</span>
                </button>
                <button
                  type="button"
                  disabled={saving}
                  onClick={() =>
                    void patchPolicy({
                      allow_interactive_approvals: !policy.allow_interactive_approvals,
                    })
                  }
                  className={`inline-flex h-7 items-center gap-1.5 rounded-md border px-2.5 text-xs transition-colors disabled:opacity-50 ${
                    policy.allow_interactive_approvals
                      ? 'border-brand/40 bg-brand/10 font-medium text-brand-bright'
                      : 'border-border bg-background text-muted-foreground'
                  }`}
                >
                  <span>交互审批：{policy.allow_interactive_approvals ? '开启' : '关闭'}</span>
                </button>
              </div>
            </div>

            <div className="space-y-2 px-4 py-3">
              <div className="flex items-center justify-between gap-2">
                <p className="text-xs font-medium text-foreground">
                  项目持久化放行键 ({allowKeys.length}) · 禁用规则 ({denyRules.length})
                </p>
                {snapshot?.project_policy_path && (
                  <span className="truncate font-mono text-[10px] text-muted-foreground">
                    {snapshot.project_policy_path}
                  </span>
                )}
              </div>
              {allowKeys.length === 0 && denyRules.length === 0 ? (
                <p className="text-xs text-muted-foreground">
                  暂无持久化规则；审批时点「本项目永久允许」会自动写入 .astmora/policy.yaml。
                </p>
              ) : (
                <div className="flex flex-wrap gap-1.5">
                  {allowKeys.map((key) => (
                    <span
                      key={key}
                      className="inline-flex items-center gap-1 rounded-md border border-violet-500/30 bg-violet-500/10 px-2 py-0.5 font-mono text-[11px] text-violet-300"
                    >
                      <span>allow:{key}</span>
                      <button
                        type="button"
                        disabled={saving}
                        aria-label={`移除放行键 ${key}`}
                        onClick={() => void removeAllowKey(key)}
                        className="rounded hover:text-foreground disabled:opacity-50"
                      >
                        <X size={11} />
                      </button>
                    </span>
                  ))}
                  {denyRules.map((rule) => (
                    <span
                      key={rule}
                      className="inline-flex items-center rounded-md border border-destructive/30 bg-destructive/10 px-2 py-0.5 font-mono text-[11px] text-destructive"
                    >
                      deny:{rule}
                    </span>
                  ))}
                </div>
              )}
            </div>

            <div className="space-y-2 px-4 py-3">
              <div className="flex items-center gap-1.5">
                <Webhook size={13} className="text-muted-foreground" />
                <p className="text-xs font-medium text-foreground">
                  已加载项目 Hooks ({hooks.length})
                </p>
              </div>
              {hooks.length === 0 ? (
                <p className="text-xs text-muted-foreground">
                  未配置工具钩子；在项目目录运行 <span className="font-mono">/policy init</span> 可生成模板。
                </p>
              ) : (
                <div className="space-y-1.5">
                  {hooks.map((hook) => (
                    <div
                      key={hook.id}
                      className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border bg-background/60 px-2.5 py-1.5 text-xs"
                    >
                      <div className="flex min-w-0 items-center gap-2">
                        <span className="font-mono font-medium text-foreground">{hook.id}</span>
                        <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
                          {hook.event}
                        </span>
                        {hook.blocking && (
                          <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] text-amber-400">
                            blocking
                          </span>
                        )}
                      </div>
                      <span className="truncate font-mono text-[11px] text-muted-foreground">
                        {hook.tools?.length ? hook.tools.join(',') : '*'}
                        {hook.path_globs?.length ? ` · ${hook.path_globs.join(',')}` : ''}
                      </span>
                    </div>
                  ))}
                </div>
              )}
            </div>
          </>
        )}
      </div>

      {error && <p className="text-xs text-destructive">{error}</p>}
    </section>
  )
}
