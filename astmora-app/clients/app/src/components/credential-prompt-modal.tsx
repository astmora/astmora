import { useQuery, useQueryClient } from '@tanstack/react-query'
import { KeyRound, Lock, ShieldCheck, Terminal, X } from 'lucide-react'
import { useEffect, useMemo, useState } from 'react'

import {
  cancelCredentialRequest,
  listCredentialRequests,
  listCredentials,
  submitCredentialRequest,
  type CredentialKind,
  type DecisionPushDetail,
  type PendingCredentialRequest,
} from '@/api'
import {
  dismissDecisionNotification,
  notifyDecision,
} from '@/lib/decision-notifications'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'

const OPEN_MODAL_EVENT = 'astmora:open-credential-prompt'

export function openCredentialPromptModal(requestId?: string) {
  window.dispatchEvent(new CustomEvent(OPEN_MODAL_EVENT, { detail: { requestId } }))
}

const KIND_TITLES: Record<CredentialKind, string> = {
  ssh_key: 'SSH 服务器凭证',
  database: '数据库连接凭证',
  bearer_token: 'Bearer / PAT 令牌',
  api_key: 'API Key',
  basic_auth: '外部系统账号密码',
  oauth2: 'OAuth2 应用凭证',
  cookie: '会话 Cookie',
  custom: '外部系统凭证',
}

/**
 * Global interactive modal mounted in `Shell`.
 * Whenever any agent needs an unconfigured external credential (e.g. SSH host/user/key/password,
 * DB DSN, API Token), this modal opens automatically so the user can fill and encrypt it directly
 * into the Vault without ever pasting plaintext secrets into chat!
 */
export function GlobalCredentialPromptModal() {
  const queryClient = useQueryClient()
  const [minimizedIds, setMinimizedIds] = useState<Record<string, true>>({})
  const [forcedRequestId, setForcedRequestId] = useState<string>('')

  const requestsQuery = useQuery({
    queryKey: ['credential-requests'],
    queryFn: () => listCredentialRequests(),
    refetchInterval: 4_000,
    staleTime: 1_500,
  })

  useEffect(() => {
    const onPush = (ev: Event) => {
      const detail = (ev as CustomEvent<DecisionPushDetail | null | undefined>).detail
      if (detail?.id) {
        if (detail.action === 'resolved') {
          dismissDecisionNotification(`credential:${detail.id}`)
          setMinimizedIds((prev) => {
            if (!prev[detail.id]) return prev
            const next = { ...prev }
            delete next[detail.id]
            return next
          })
          setForcedRequestId((curr) => (curr === detail.id ? '' : curr))
        } else if (detail.action === 'created') {
          if (detail.routing && !detail.routing.should_popup) {
            setMinimizedIds((prev) => ({ ...prev, [detail.id]: true }))
          } else {
            setMinimizedIds((prev) => {
              if (!prev[detail.id]) return prev
              const next = { ...prev }
              delete next[detail.id]
              return next
            })
          }
          if (detail.routing?.should_notify) {
            notifyDecision({
              key: `credential:${detail.id}`,
              title: detail.title,
              body: detail.summary || '请填写并加密保存外部系统凭证',
              critical: true,
              onOpen: () => openCredentialPromptModal(detail.id),
            })
          }
        }
      }
      void queryClient.invalidateQueries({ queryKey: ['credential-requests'] })
    }
    const onOpen = (ev: Event) => {
      const detail = (ev as CustomEvent<{ requestId?: string }>).detail
      if (detail?.requestId) {
        setMinimizedIds((prev) => {
          const next = { ...prev }
          delete next[detail.requestId!]
          return next
        })
        setForcedRequestId(detail.requestId)
      } else {
        setMinimizedIds({})
        setForcedRequestId('')
      }
      void queryClient.invalidateQueries({ queryKey: ['credential-requests'] })
    }
    window.addEventListener('astmora:credential-request', onPush)
    window.addEventListener(OPEN_MODAL_EVENT, onOpen)
    return () => {
      window.removeEventListener('astmora:credential-request', onPush)
      window.removeEventListener(OPEN_MODAL_EVENT, onOpen)
    }
  }, [queryClient])

  const pending = requestsQuery.data?.items ?? []

  useEffect(() => {
    const activeIds = new Set(pending.map((item) => item.id))
    setMinimizedIds((prev) => {
      const stale = Object.keys(prev).filter((id) => !activeIds.has(id))
      if (stale.length === 0) return prev
      const next = { ...prev }
      for (const id of stale) delete next[id]
      return next
    })
  }, [pending])

  const activeRequest = useMemo(() => {
    if (pending.length === 0) return null
    if (forcedRequestId) {
      const exact = pending.find((r) => r.id === forcedRequestId)
      if (exact) return exact
    }
    return pending.find((r) => !minimizedIds[r.id]) ?? null
  }, [pending, forcedRequestId, minimizedIds])

  useEffect(() => {
    const isOpen = Boolean(activeRequest)
    window.dispatchEvent(
      new CustomEvent('astmora:credential-modal-state', { detail: { open: isOpen } }),
    )
    return () => {
      if (isOpen) {
        window.dispatchEvent(
          new CustomEvent('astmora:credential-modal-state', { detail: { open: false } }),
        )
      }
    }
  }, [activeRequest])

  const existingCredsQuery = useQuery({
    queryKey: ['credentials'],
    queryFn: () => listCredentials({ includeDisabled: false }),
    enabled: Boolean(activeRequest?.allowChooseExisting),
    staleTime: 10_000,
  })

  if (!activeRequest) return null

  return (
    <CredentialPromptDialogInner
      key={activeRequest.id}
      request={activeRequest}
      totalPending={pending.length}
      existingCredentials={existingCredsQuery.data?.items ?? []}
      onMinimize={() => {
        setForcedRequestId('')
        setMinimizedIds((prev) => ({ ...prev, [activeRequest.id]: true }))
      }}
      onResolved={() => {
        setForcedRequestId('')
        void queryClient.invalidateQueries({ queryKey: ['credential-requests'] })
        void queryClient.invalidateQueries({ queryKey: ['credentials'] })
        void queryClient.invalidateQueries({ queryKey: ['credential-audit'] })
      }}
    />
  )
}

function CredentialPromptDialogInner({
  request,
  totalPending,
  existingCredentials,
  onMinimize,
  onResolved,
}: {
  request: PendingCredentialRequest
  totalPending: number
  existingCredentials: Awaited<ReturnType<typeof listCredentials>>['items']
  onMinimize: () => void
  onResolved: () => void
}) {
  const [mode, setMode] = useState<'fill' | 'existing'>('fill')
  const [credId, setCredId] = useState(request.credentialId || 'external-cred')
  const [credName, setCredName] = useState(request.name || request.credentialId)
  const [baseUrl, setBaseUrl] = useState(request.baseUrl || '')
  const [requireApproval, setRequireApproval] = useState(false)
  const [sshAuthMode, setSshAuthMode] = useState<'key' | 'password'>('key')
  const [values, setValues] = useState<Record<string, string>>(() => {
    const init: Record<string, string> = {}
    for (const f of request.fields) {
      init[f.key] = f.defaultValue ?? ''
    }
    return init
  })
  const [selectedExistingId, setSelectedExistingId] = useState<string>(() => {
    const sameKind = existingCredentials.find((c) => c.kind === request.kind && c.enabled && !c.isExpired)
    return sameKind?.id ?? existingCredentials[0]?.id ?? ''
  })
  const [submitting, setSubmitting] = useState(false)
  const [error, setError] = useState('')

  const matchingExisting = useMemo(() => {
    const enabled = existingCredentials.filter((c) => c.enabled && !c.isExpired)
    const sameKind = enabled.filter((c) => c.kind === request.kind)
    const others = enabled.filter((c) => c.kind !== request.kind)
    return [...sameKind, ...others]
  }, [existingCredentials, request.kind])

  const effectiveExistingId = selectedExistingId || matchingExisting[0]?.id || ''

  const visibleFields = useMemo(() => {
    if (request.kind !== 'ssh_key') return request.fields
    return request.fields.filter((f) => {
      if (sshAuthMode === 'key') return f.key !== 'password'
      return f.key !== 'private_key' && f.key !== 'passphrase'
    })
  }, [request.fields, request.kind, sshAuthMode])

  async function handleSubmit(e: React.FormEvent) {
    e.preventDefault()
    if (submitting) return
    setError('')

    if (mode === 'existing') {
      if (!effectiveExistingId) {
        setError('请选择一个已保存的凭证')
        return
      }
      setSubmitting(true)
      try {
        await submitCredentialRequest(request.id, { use_existing_id: effectiveExistingId })
        onResolved()
      } catch (err) {
        setError(err instanceof Error ? err.message : '绑定已有凭证失败')
      } finally {
        setSubmitting(false)
      }
      return
    }

    const cleanId = credId.trim()
    if (!cleanId) {
      setError('凭证 ID 不能为空')
      return
    }

    const publicFields: Record<string, string> = {}
    const secrets: Record<string, string> = {}
    const envMapping: Record<string, string> = { ...request.envMapping }

    for (const field of visibleFields) {
      const raw = values[field.key] ?? ''
      const trimmed = field.multiline ? raw.trim() : raw.trim()
      if (field.required && !trimmed) {
        setError(`请填写必填项：${field.label}`)
        return
      }
      if (!trimmed) continue
      if (field.secret) {
        secrets[field.key] = trimmed
      } else {
        publicFields[field.key] = trimmed
      }
      if (field.envVar && !envMapping[field.key]) {
        envMapping[field.key] = field.envVar
      }
    }

    if (request.kind === 'ssh_key' && Object.keys(secrets).length === 0) {
      setError(sshAuthMode === 'key' ? '请粘贴 SSH 私钥内容' : '请填写 SSH 登录密码')
      return
    }

    setSubmitting(true)
    try {
      await submitCredentialRequest(request.id, {
        credential: {
          id: cleanId,
          name: credName.trim() || cleanId,
          kind: request.kind,
          system: request.system,
          base_url: baseUrl.trim(),
          allowed_hosts: request.allowedHosts,
          scope: request.scope || 'global',
          public_fields: publicFields,
          secrets,
          merge_secrets: true,
          env_mapping: envMapping,
          require_approval: requireApproval,
          enabled: true,
        },
      })
      onResolved()
    } catch (err) {
      setError(err instanceof Error ? err.message : '加密保存凭证失败')
    } finally {
      setSubmitting(false)
    }
  }

  async function handleCancel() {
    if (submitting) return
    setSubmitting(true)
    setError('')
    try {
      await cancelCredentialRequest(request.id, '用户暂不提供凭证')
      onResolved()
    } catch (err) {
      setError(err instanceof Error ? err.message : '取消失败')
    } finally {
      setSubmitting(false)
    }
  }

  return (
    <Dialog open={true} onOpenChange={(open) => !open && onMinimize()}>
      <DialogContent className="max-h-[90vh] overflow-y-auto sm:max-w-lg">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2 text-base">
            {request.kind === 'ssh_key' ? (
              <Terminal size={16} className="text-foreground" />
            ) : (
              <KeyRound size={16} className="text-foreground" />
            )}
            <span>需要填写{KIND_TITLES[request.kind] ?? '外部凭证'}</span>
            {totalPending > 1 && (
              <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-[10.5px] font-normal text-amber-500">
                共 {totalPending} 项待填
              </span>
            )}
          </DialogTitle>
          <DialogDescription className="space-y-1 pt-0.5 text-xs">
            <span className="block text-foreground/90">
              <strong className="font-medium">{request.agentName || request.agentId}</strong>：
              {request.reason}
            </span>
          </DialogDescription>
        </DialogHeader>

        <div className="flex items-center gap-2 rounded-md border border-status-online/30 bg-status-online/10 px-2.5 py-2 text-[11px] text-foreground">
          <ShieldCheck size={14} className="shrink-0 text-status-online" />
          <span>明文直接加密写入本地 AES-256-GCM 凭证库，不会进入对话记录或发给大模型。</span>
        </div>

        {request.allowChooseExisting && matchingExisting.length > 0 && (
          <div className="inline-grid grid-cols-2 gap-1 rounded-lg border border-border bg-muted/40 p-1 text-xs">
            <button
              type="button"
              onClick={() => setMode('fill')}
              className={`h-7 rounded-md transition-colors ${
                mode === 'fill'
                  ? 'bg-background font-medium text-foreground shadow-xs'
                  : 'text-muted-foreground hover:text-foreground'
              }`}
            >
              填写并保存新凭证
            </button>
            <button
              type="button"
              onClick={() => setMode('existing')}
              className={`h-7 rounded-md transition-colors ${
                mode === 'existing'
                  ? 'bg-background font-medium text-foreground shadow-xs'
                  : 'text-muted-foreground hover:text-foreground'
              }`}
            >
              选用已有凭证 ({matchingExisting.length})
            </button>
          </div>
        )}

        <form className="space-y-3" onSubmit={handleSubmit}>
          {mode === 'existing' ? (
            <div className="space-y-2">
              <label className="text-xs font-medium text-foreground">选择已保存的凭证</label>
              <div className="max-h-56 space-y-1.5 overflow-y-auto pr-1">
                {matchingExisting.map((item) => {
                  const active = effectiveExistingId === item.id
                  return (
                    <button
                      key={item.id}
                      type="button"
                      onClick={() => setSelectedExistingId(item.id)}
                      className={`flex w-full items-center justify-between gap-2 rounded-lg border px-3 py-2 text-left text-xs transition-colors ${
                        active
                          ? 'border-foreground bg-muted/60 text-foreground'
                          : 'border-border bg-card text-foreground hover:bg-muted/30'
                      }`}
                    >
                      <div className="min-w-0">
                        <div className="flex items-center gap-1.5">
                          <span className="font-medium">{item.name}</span>
                          <code className="rounded bg-muted px-1 py-0.5 font-mono text-[10.5px] text-muted-foreground">
                            {item.id}
                          </code>
                        </div>
                        <p className="mt-0.5 truncate text-[11px] text-muted-foreground">
                          {item.kind}
                          {item.system ? ` · ${item.system}` : ''}
                          {item.publicFields.host ? ` · ${item.publicFields.host}` : ''}
                          {item.baseUrl ? ` · ${item.baseUrl}` : ''}
                        </p>
                      </div>
                      {active && <span className="text-[11px] font-medium">已选</span>}
                    </button>
                  )
                })}
              </div>
            </div>
          ) : (
            <>
              <div className="grid gap-2.5 sm:grid-cols-2">
                <div className="space-y-1">
                  <label className="text-xs font-medium text-foreground">凭证 ID</label>
                  <Input
                    required
                    value={credId}
                    onChange={(e) => setCredId(e.target.value)}
                    placeholder="例如 prod-ssh"
                    className="h-8 font-mono text-xs"
                  />
                </div>
                <div className="space-y-1">
                  <label className="text-xs font-medium text-foreground">显示名称</label>
                  <Input
                    value={credName}
                    onChange={(e) => setCredName(e.target.value)}
                    placeholder="例如 生产 SSH 服务器"
                    className="h-8 text-xs"
                  />
                </div>
              </div>

              {request.kind === 'ssh_key' && (
                <div className="flex items-center justify-between gap-2 rounded-md border border-border bg-muted/25 px-2.5 py-1.5 text-xs">
                  <span className="text-muted-foreground">SSH 认证方式</span>
                  <div className="inline-flex gap-1">
                    <button
                      type="button"
                      onClick={() => setSshAuthMode('key')}
                      className={`h-6 rounded px-2 text-[11px] transition-colors ${
                        sshAuthMode === 'key'
                          ? 'bg-foreground font-medium text-background'
                          : 'bg-background text-muted-foreground hover:text-foreground'
                      }`}
                    >
                      私钥认证 (推荐)
                    </button>
                    <button
                      type="button"
                      onClick={() => setSshAuthMode('password')}
                      className={`h-6 rounded px-2 text-[11px] transition-colors ${
                        sshAuthMode === 'password'
                          ? 'bg-foreground font-medium text-background'
                          : 'bg-background text-muted-foreground hover:text-foreground'
                      }`}
                    >
                      密码认证
                    </button>
                  </div>
                </div>
              )}

              {(request.baseUrl ||
                request.kind === 'bearer_token' ||
                request.kind === 'api_key' ||
                request.kind === 'basic_auth' ||
                request.kind === 'oauth2' ||
                request.kind === 'cookie') && (
                <div className="space-y-1">
                  <label className="text-xs font-medium text-foreground">Base URL（可选）</label>
                  <Input
                    value={baseUrl}
                    onChange={(e) => setBaseUrl(e.target.value)}
                    placeholder="https://api.example.com"
                    className="h-8 font-mono text-xs"
                  />
                </div>
              )}

              <div className="space-y-2.5">
                {visibleFields.map((field) => (
                  <div key={field.key} className="space-y-1">
                    <div className="flex items-center justify-between text-xs">
                      <label className="font-medium text-foreground">
                        {field.label}
                        {field.required && <span className="ms-0.5 text-destructive">*</span>}
                      </label>
                      <span className="font-mono text-[10.5px] text-muted-foreground">
                        {field.secret ? '加密存储' : '元信息'}
                        {field.envVar ? ` · $${field.envVar}` : ''}
                      </span>
                    </div>
                    {field.multiline ? (
                      <textarea
                        rows={4}
                        required={field.required}
                        value={values[field.key] ?? ''}
                        onChange={(e) =>
                          setValues((prev) => ({ ...prev, [field.key]: e.target.value }))
                        }
                        placeholder={field.placeholder ?? ''}
                        className="w-full rounded-md border border-input bg-background p-2 font-mono text-xs text-foreground outline-none focus:border-foreground"
                      />
                    ) : (
                      <Input
                        type={field.secret ? 'password' : 'text'}
                        required={field.required}
                        value={values[field.key] ?? ''}
                        onChange={(e) =>
                          setValues((prev) => ({ ...prev, [field.key]: e.target.value }))
                        }
                        placeholder={field.placeholder ?? ''}
                        className="h-8 font-mono text-xs"
                      />
                    )}
                  </div>
                ))}
              </div>

              <label className="flex cursor-pointer items-center gap-2 rounded-md border border-border bg-muted/20 px-2.5 py-2 text-xs text-foreground">
                <input
                  type="checkbox"
                  checked={requireApproval}
                  onChange={(e) => setRequireApproval(e.target.checked)}
                  className="size-3.5 accent-foreground"
                />
                <Lock size={12} className="text-muted-foreground" />
                <span>后续每次使用该凭证前再次弹窗确认</span>
              </label>
            </>
          )}

          {error && <p className="text-xs text-destructive">{error}</p>}

          <DialogFooter className="flex flex-wrap items-center justify-between gap-2 pt-1 sm:justify-between">
            <div className="flex items-center gap-1.5">
              <button
                type="button"
                disabled={submitting}
                onClick={() => void handleCancel()}
                className="inline-flex h-8 items-center gap-1 rounded-md border border-destructive/40 bg-destructive/10 px-2.5 text-xs text-destructive hover:bg-destructive/15 disabled:opacity-40"
              >
                <X size={12} />
                <span>暂不填写</span>
              </button>
              <button
                type="button"
                disabled={submitting}
                onClick={onMinimize}
                className="inline-flex h-8 items-center rounded-md border border-border px-2.5 text-xs text-muted-foreground hover:bg-muted hover:text-foreground"
              >
                稍后填写
              </button>
            </div>
            <button
              type="submit"
              disabled={submitting}
              className="inline-flex h-8 items-center gap-1.5 rounded-md bg-foreground px-3.5 text-xs font-medium text-background hover:opacity-90 disabled:opacity-40"
            >
              <KeyRound size={12.5} />
              <span>
                {submitting
                  ? '保存中…'
                  : mode === 'existing'
                    ? '使用该凭证并继续'
                    : '加密保存并继续执行'}
              </span>
            </button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}

/**
 * Compact inline banner displayed above the chat composer whenever there is a pending credential
 * request (useful if the user minimized the modal or wants to see status inside the chat thread).
 */
export function CredentialRequestBannerStack({
  requests,
  onChanged,
}: {
  requests: PendingCredentialRequest[]
  onChanged: () => void
}) {
  if (requests.length === 0) return null
  return (
    <div className="mx-auto w-full max-w-[1440px] space-y-2 px-3 pb-2 md:px-4">
      {requests.map((req) => (
        <div
          key={req.id}
          className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-sky-500/40 bg-card/95 px-3.5 py-2.5 shadow-sm backdrop-blur-sm"
        >
          <div className="flex min-w-0 items-center gap-2.5">
            <span className="inline-flex size-7 shrink-0 items-center justify-center rounded-lg bg-sky-500/15 text-sky-400">
              {req.kind === 'ssh_key' ? <Terminal size={14} /> : <KeyRound size={14} />}
            </span>
            <div className="min-w-0">
              <p className="truncate text-xs font-medium text-foreground">
                等待填写凭证 · {req.name || req.credentialId}{' '}
                <code className="rounded bg-muted px-1 py-0.5 font-mono text-[10px] text-muted-foreground">
                  {req.credentialId}
                </code>
              </p>
              <p className="truncate text-[11px] text-muted-foreground">{req.reason}</p>
            </div>
          </div>
          <div className="flex shrink-0 items-center gap-1.5">
            <button
              type="button"
              onClick={() => openCredentialPromptModal(req.id)}
              className="inline-flex h-7 items-center gap-1 rounded-md bg-foreground px-2.5 text-xs font-medium text-background hover:opacity-90"
            >
              <KeyRound size={11.5} />
              <span>立即填写</span>
            </button>
            <button
              type="button"
              onClick={() => {
                void cancelCredentialRequest(req.id, '用户取消填写').finally(onChanged)
              }}
              className="inline-flex h-7 items-center rounded-md border border-border px-2 text-xs text-muted-foreground hover:text-destructive"
            >
              取消
            </button>
          </div>
        </div>
      ))}
    </div>
  )
}
