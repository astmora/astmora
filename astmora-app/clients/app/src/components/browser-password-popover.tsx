import { useNavigate } from '@tanstack/react-router'
import {
  Check,
  Copy,
  FileUp,
  KeyRound,
  Loader2,
  RefreshCw,
  Save,
  ShieldCheck,
  Sparkles,
  Wand2,
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState, type FormEvent } from 'react'

import { PasswordCsvImportModal } from '@/components/password-csv-import-modal'
import {
  autofillBrowserPassword,
  detectBrowserLoginForm,
  extractHostForPasswordMatch,
  fillGeneratedBrowserPassword,
  formatTotpDisplay,
  fetchBrowserPasswordMatches,
  isBrowserPasswordSupportedUrl,
  saveBrowserCurrentPassword,
  type BrowserLoginFormInfo,
  type BrowserPasswordMatch,
} from '@/lib/password-manager-api'

type PopoverTab = 'fill' | 'save' | 'generate'

export function BrowserPasswordPopover({
  url,
  agentId,
  tabId,
  enabled,
  align = 'end',
  onFeedback,
}: {
  url: string
  agentId?: string
  tabId?: string
  enabled: boolean
  align?: 'start' | 'end'
  onFeedback?: (message: string, isError?: boolean) => void
}) {
  const navigate = useNavigate()
  const rootRef = useRef<HTMLDivElement | null>(null)
  const [open, setOpen] = useState(false)
  const [activeTab, setActiveTab] = useState<PopoverTab>('fill')
  const [matches, setMatches] = useState<BrowserPasswordMatch[]>([])
  const [liveHost, setLiveHost] = useState('')
  const [loadingMatches, setLoadingMatches] = useState(false)
  const [formInfo, setFormInfo] = useState<BrowserLoginFormInfo | null>(null)
  const [busyId, setBusyId] = useState<string | null>(null)
  const [statusMsg, setStatusMsg] = useState<{ text: string; isError: boolean } | null>(null)
  const [copiedId, setCopiedId] = useState<string | null>(null)
  const [csvModalOpen, setCsvModalOpen] = useState(false)

  // Save tab form
  const [saveName, setSaveName] = useState('')
  const [saveUsername, setSaveUsername] = useState('')
  const [savePassword, setSavePassword] = useState('')
  const [saveTotpSecret, setSaveTotpSecret] = useState('')
  const [saveAllowAgent, setSaveAllowAgent] = useState(false)
  const [saving, setSaving] = useState(false)

  // Generate tab form
  const [genLength, setGenLength] = useState(20)
  const [genSymbols, setGenSymbols] = useState(true)
  const [genSaveToVault, setGenSaveToVault] = useState(true)
  const [genUsername, setGenUsername] = useState('')
  const [generating, setGenerating] = useState(false)

  const urlHost = useMemo(() => extractHostForPasswordMatch(url), [url])
  const supported = enabled && isBrowserPasswordSupportedUrl(url)

  const notify = useCallback(
    (text: string, isError = false) => {
      setStatusMsg({ text, isError })
      onFeedback?.(text, isError)
    },
    [onFeedback],
  )

  const refreshMatches = useCallback(async () => {
    if (!supported) {
      setMatches([])
      setLiveHost('')
      return
    }
    setLoadingMatches(true)
    try {
      const res = await fetchBrowserPasswordMatches({ url, agentId, tabId })
      setMatches(res.matches)
      setLiveHost(res.host || urlHost)
    } catch {
      // Keep previous list on transient network failure.
    } finally {
      setLoadingMatches(false)
    }
  }, [agentId, supported, tabId, url, urlHost])

  const refreshFormInfo = useCallback(async () => {
    if (!supported) {
      setFormInfo(null)
      return
    }
    try {
      const info = await detectBrowserLoginForm({ agentId, tabId })
      setFormInfo(info)
      if (info.username) {
        setSaveUsername((prev) => prev || info.username)
        setGenUsername((prev) => prev || info.username)
      }
      if (info.host) {
        setLiveHost(info.host)
      }
    } catch {
      setFormInfo(null)
    }
  }, [agentId, supported, tabId])

  // Auto-match accounts whenever URL host changes.
  useEffect(() => {
    if (!supported) {
      setMatches([])
      setLiveHost('')
      return
    }
    const timer = window.setTimeout(() => {
      void refreshMatches()
    }, 180)
    return () => window.clearTimeout(timer)
  }, [refreshMatches, supported, urlHost])

  // Detect login form fields & live TOTP countdown when popover is open.
  useEffect(() => {
    if (!open) return
    setStatusMsg(null)
    void refreshMatches()
    void refreshFormInfo()
  }, [open, refreshFormInfo, refreshMatches])

  const hasAnyTotp = useMemo(() => matches.some((m) => Boolean(m.totp)), [matches])

  useEffect(() => {
    if (!open || !hasAnyTotp) return
    const timer = window.setInterval(() => {
      let rolledOver = false
      setMatches((prev) =>
        prev.map((m) => {
          if (!m.totp) return m
          if (m.totp.remaining_secs <= 1) {
            rolledOver = true
            return m
          }
          return {
            ...m,
            totp: { ...m.totp, remaining_secs: m.totp.remaining_secs - 1 },
          }
        }),
      )
      if (rolledOver) {
        void refreshMatches()
      }
    }, 1000)
    return () => window.clearInterval(timer)
  }, [hasAnyTotp, open, refreshMatches])

  // Close popover on outside click / Escape (but stay quiet while CSV dialog is open).
  useEffect(() => {
    if (!open || csvModalOpen) return
    const onPointerDown = (e: PointerEvent) => {
      const target = e.target as HTMLElement | null
      if (!target) return
      if (rootRef.current?.contains(target)) return
      if (target.closest('[role="dialog"]')) return
      setOpen(false)
    }
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setOpen(false)
    }
    window.addEventListener('pointerdown', onPointerDown)
    window.addEventListener('keydown', onKeyDown)
    return () => {
      window.removeEventListener('pointerdown', onPointerDown)
      window.removeEventListener('keydown', onKeyDown)
    }
  }, [csvModalOpen, open])

  const handleFill = async (
    credId: string,
    mode: 'login' | 'username' | 'password' | 'totp',
    submit = false,
  ) => {
    setBusyId(`${credId}:${mode}:${submit ? '1' : '0'}`)
    setStatusMsg(null)
    try {
      const res = await autofillBrowserPassword({
        credentialId: credId,
        agentId,
        tabId,
        mode,
        submit,
      })
      const fieldLabel = res.filled_fields.join(' / ')
      notify(submit ? `已填入 ${fieldLabel} 并提交` : `已安全填入 ${fieldLabel}`)
      void refreshMatches()
      if (submit || mode === 'login') {
        window.setTimeout(() => setOpen(false), 350)
      }
    } catch (err) {
      notify(err instanceof Error ? err.message : '自动填充失败', true)
    } finally {
      setBusyId(null)
    }
  }

  const handleCopyTotp = async (credId: string, code: string) => {
    try {
      await navigator.clipboard.writeText(code)
      setCopiedId(credId)
      window.setTimeout(() => setCopiedId((cur) => (cur === credId ? null : cur)), 1400)
    } catch {
      notify('复制验证码失败', true)
    }
  }

  const handleSaveSubmit = async (e: FormEvent) => {
    e.preventDefault()
    if (saving) return
    setSaving(true)
    setStatusMsg(null)
    try {
      const res = await saveBrowserCurrentPassword({
        agentId,
        tabId,
        name: saveName.trim() || undefined,
        username: saveUsername.trim() || undefined,
        password: savePassword || undefined,
        totpSecret: saveTotpSecret.trim() || undefined,
        allowAgentAutofill: saveAllowAgent,
      })
      setSavePassword('')
      setSaveTotpSecret('')
      notify(res.updated ? `已更新「${res.credential.name}」` : `已保存「${res.credential.name}」到凭证库`)
      await refreshMatches()
      setActiveTab('fill')
    } catch (err) {
      notify(err instanceof Error ? err.message : '保存密码失败', true)
    } finally {
      setSaving(false)
    }
  }

  const handleGenerateFill = async () => {
    if (generating) return
    setGenerating(true)
    setStatusMsg(null)
    try {
      const res = await fillGeneratedBrowserPassword({
        agentId,
        tabId,
        length: genLength,
        includeSymbols: genSymbols,
        saveToVault: genSaveToVault,
        username: genUsername.trim() || undefined,
        allowAgentAutofill: false,
      })
      notify(
        genSaveToVault
          ? `已生成强密码并填入 ${res.filled_count} 个输入框（已绑定 ${res.host} 入库）`
          : `已生成强密码并填入 ${res.filled_count} 个输入框`,
      )
      if (genSaveToVault) {
        await refreshMatches()
      }
    } catch (err) {
      notify(err instanceof Error ? err.message : '生成密码失败', true)
    } finally {
      setGenerating(false)
    }
  }

  const displayHost = liveHost || urlHost

  return (
    <div ref={rootRef} className="relative shrink-0">
      <button
        type="button"
        disabled={!supported}
        aria-label="密码管理器"
        aria-expanded={open}
        title={
          supported
            ? matches.length > 0
              ? `密码管理器：${displayHost} 匹配 ${matches.length} 个已保存账号`
              : `密码管理器（${displayHost}）`
            : '请先在托管内核中打开 http/https 网页'
        }
        onClick={() => setOpen((v) => !v)}
        className={`relative inline-flex h-7 items-center gap-1 rounded-md border px-2 text-[11.5px] transition-colors disabled:pointer-events-none disabled:opacity-35 ${
          open
            ? 'border-primary/45 bg-primary/12 text-primary'
            : matches.length > 0
              ? 'border-emerald-500/35 bg-emerald-500/10 text-emerald-500 hover:bg-emerald-500/15'
              : 'border-border/80 bg-background/70 text-muted-foreground hover:bg-accent hover:text-foreground'
        }`}
      >
        <KeyRound size={13} />
        {matches.length > 0 && (
          <span className="font-mono text-[10.5px] font-semibold tabular-nums">
            {matches.length}
          </span>
        )}
      </button>

      {open && (
        <div
          data-native-overlay="browser-password"
          className={`absolute top-full z-40 mt-1.5 w-[336px] rounded-xl border border-border-accent bg-popover p-3 text-popover-foreground shadow-[var(--shadow-popover)] ${
            align === 'start' ? 'left-0' : 'right-0'
          }`}
        >
          {/* Header */}
          <div className="mb-2.5 flex items-center justify-between gap-2">
            <div className="flex min-w-0 items-center gap-1.5">
              <ShieldCheck size={14} className="shrink-0 text-emerald-500" />
              <span className="truncate text-[12.5px] font-medium text-foreground">
                {displayHost || '当前网页'}
              </span>
            </div>
            <button
              type="button"
              onClick={() => {
                void refreshMatches()
                void refreshFormInfo()
              }}
              title="重新匹配当前站点"
              className="inline-flex size-6 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground"
            >
              <RefreshCw size={12} className={loadingMatches ? 'animate-spin' : ''} />
            </button>
          </div>

          {/* Live page password capture banner */}
          {formInfo?.has_password_value && activeTab !== 'save' && (
            <div className="mb-2.5 flex items-center justify-between gap-2 rounded-lg border border-primary/30 bg-primary/8 px-2.5 py-1.5 text-[11px]">
              <span className="truncate text-foreground">
                检测到已输入密码{formInfo.username ? ` (${formInfo.username})` : ''}
              </span>
              <button
                type="button"
                onClick={() => setActiveTab('save')}
                className="shrink-0 rounded bg-primary px-2 py-0.5 text-[10.5px] font-medium text-primary-foreground hover:bg-primary/90"
              >
                保存/更新
              </button>
            </div>
          )}

          {/* Mode tabs */}
          <div className="mb-2.5 grid grid-cols-3 rounded-lg border border-border/80 bg-muted/40 p-0.5 text-[11.5px]">
            {(
              [
                ['fill', `填充 (${matches.length})`],
                ['save', '保存当前'],
                ['generate', '强密码'],
              ] as const
            ).map(([id, label]) => (
              <button
                key={id}
                type="button"
                onClick={() => {
                  setStatusMsg(null)
                  setActiveTab(id)
                }}
                className={`rounded-md py-1 font-medium transition-colors ${
                  activeTab === id
                    ? 'bg-background text-foreground shadow-2xs'
                    : 'text-muted-foreground hover:text-foreground'
                }`}
              >
                {label}
              </button>
            ))}
          </div>

          {statusMsg && (
            <div
              className={`mb-2.5 rounded-md border px-2.5 py-1.5 text-[11px] ${
                statusMsg.isError
                  ? 'border-destructive/30 bg-destructive/10 text-destructive'
                  : 'border-emerald-500/30 bg-emerald-500/10 text-emerald-500'
              }`}
            >
              {statusMsg.text}
            </div>
          )}

          {/* Tab 1: Autofill */}
          {activeTab === 'fill' && (
            <div className="max-h-72 space-y-2 overflow-y-auto pr-0.5">
              {loadingMatches && matches.length === 0 ? (
                <div className="flex items-center justify-center gap-2 py-6 text-[12px] text-muted-foreground">
                  <Loader2 size={14} className="animate-spin" />
                  <span>正在匹配加密凭证库…</span>
                </div>
              ) : matches.length === 0 ? (
                <div className="space-y-2.5 rounded-lg border border-border/70 bg-muted/20 p-3 text-center">
                  <p className="text-[12px] text-muted-foreground">
                    尚未找到绑定 <span className="font-mono text-foreground">{displayHost}</span> 的账号
                  </p>
                  <div className="flex flex-wrap justify-center gap-1.5">
                    <button
                      type="button"
                      onClick={() => setActiveTab('save')}
                      className="inline-flex h-7 items-center gap-1 rounded-md bg-primary px-2.5 text-[11px] font-medium text-primary-foreground hover:bg-primary/90"
                    >
                      <Save size={11.5} />
                      保存当前账号
                    </button>
                    <button
                      type="button"
                      onClick={() => setCsvModalOpen(true)}
                      className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-background px-2.5 text-[11px] text-foreground hover:bg-accent"
                    >
                      <FileUp size={11.5} />
                      导入 Chrome CSV
                    </button>
                  </div>
                </div>
              ) : (
                matches.map((m) => (
                  <div
                    key={m.id}
                    className="space-y-2 rounded-lg border border-border/80 bg-card/70 p-2.5"
                  >
                    <div className="flex items-start justify-between gap-2">
                      <div className="min-w-0 flex-1">
                        <div className="truncate text-[12.5px] font-medium text-foreground">
                          {m.name}
                        </div>
                        <div className="truncate font-mono text-[11px] text-muted-foreground">
                          {m.username || '(无用户名)'}
                        </div>
                      </div>
                      <span
                        className={`shrink-0 rounded px-1.5 py-0.5 text-[10px] ${
                          m.require_approval
                            ? 'bg-muted text-muted-foreground'
                            : 'bg-sky-500/12 text-sky-400'
                        }`}
                        title={
                          m.require_approval
                            ? '仅人工可一键填充'
                            : '已授权 Agent 可零泄露自动填充'
                        }
                      >
                        {m.require_approval ? '仅人工' : 'Agent 可用'}
                      </span>
                    </div>

                    <div className="flex flex-wrap items-center gap-1.5">
                      <button
                        type="button"
                        disabled={busyId !== null}
                        onClick={() => void handleFill(m.id, 'login', false)}
                        className="inline-flex h-7 flex-1 items-center justify-center gap-1 rounded-md bg-primary px-2 text-[11px] font-medium text-primary-foreground hover:bg-primary/90 disabled:opacity-50"
                      >
                        {busyId === `${m.id}:login:0` ? (
                          <Loader2 size={11.5} className="animate-spin" />
                        ) : (
                          <Sparkles size={11.5} />
                        )}
                        <span>一键填充</span>
                      </button>
                      <button
                        type="button"
                        disabled={busyId !== null}
                        onClick={() => void handleFill(m.id, 'login', true)}
                        className="inline-flex h-7 items-center justify-center rounded-md border border-border bg-background px-2 text-[11px] text-foreground hover:bg-accent disabled:opacity-50"
                      >
                        填充并登录
                      </button>
                      {m.has_password && (
                        <button
                          type="button"
                          disabled={busyId !== null}
                          title="只填充当前密码框"
                          onClick={() => void handleFill(m.id, 'password', false)}
                          className="inline-flex h-7 items-center justify-center rounded-md border border-border bg-background px-2 text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground disabled:opacity-50"
                        >
                          仅密码
                        </button>
                      )}
                    </div>

                    {m.totp && (
                      <div className="flex items-center justify-between gap-2 rounded-md border border-border/70 bg-muted/35 px-2 py-1.5">
                        <div className="flex items-center gap-2">
                          <span className="rounded bg-primary/15 px-1.5 py-0.5 text-[10px] font-medium text-primary">
                            2FA
                          </span>
                          <span className="font-mono text-[13px] font-semibold tracking-wider text-foreground tabular-nums">
                            {formatTotpDisplay(m.totp.code)}
                          </span>
                          <span className="text-[10.5px] text-muted-foreground tabular-nums">
                            {m.totp.remaining_secs}s
                          </span>
                        </div>
                        <div className="flex items-center gap-1">
                          <button
                            type="button"
                            onClick={() => void handleCopyTotp(m.id, m.totp!.code)}
                            title="复制动态验证码"
                            className="inline-flex size-6 items-center justify-center rounded text-muted-foreground hover:bg-accent hover:text-foreground"
                          >
                            {copiedId === m.id ? (
                              <Check size={12} className="text-emerald-500" />
                            ) : (
                              <Copy size={12} />
                            )}
                          </button>
                          <button
                            type="button"
                            disabled={busyId !== null}
                            onClick={() => void handleFill(m.id, 'totp', false)}
                            className="inline-flex h-6 items-center rounded border border-border bg-background px-2 text-[10.5px] font-medium text-foreground hover:bg-accent"
                          >
                            填入 2FA
                          </button>
                        </div>
                      </div>
                    )}
                  </div>
                ))
              )}
            </div>
          )}

          {/* Tab 2: Quick Save / Update */}
          {activeTab === 'save' && (
            <form onSubmit={handleSaveSubmit} className="space-y-2.5 text-[12px]">
              <div className="space-y-1">
                <label className="text-[11px] text-muted-foreground">名称（可选）</label>
                <input
                  type="text"
                  value={saveName}
                  onChange={(e) => setSaveName(e.target.value)}
                  placeholder={displayHost || '例如：公司后台'}
                  className="h-7.5 w-full rounded-md border border-input bg-background px-2.5 text-[12px] text-foreground outline-none focus:border-ring"
                />
              </div>
              <div className="space-y-1">
                <label className="text-[11px] text-muted-foreground">用户名 / 邮箱</label>
                <input
                  type="text"
                  value={saveUsername}
                  onChange={(e) => setSaveUsername(e.target.value)}
                  placeholder={formInfo?.username || '留空则自动读取页面已填用户名'}
                  className="h-7.5 w-full rounded-md border border-input bg-background px-2.5 text-[12px] text-foreground outline-none focus:border-ring"
                />
              </div>
              <div className="space-y-1">
                <label className="text-[11px] text-muted-foreground">
                  密码 {formInfo?.has_password_value ? '（页面已填写，留空将直采入库）' : ''}
                </label>
                <input
                  type="password"
                  value={savePassword}
                  onChange={(e) => setSavePassword(e.target.value)}
                  placeholder={
                    formInfo?.has_password_value
                      ? '留空直接加密保存页面中的密码'
                      : '输入要加密保存的密码'
                  }
                  className="h-7.5 w-full rounded-md border border-input bg-background px-2.5 text-[12px] text-foreground outline-none focus:border-ring"
                />
              </div>
              <div className="space-y-1">
                <label className="text-[11px] text-muted-foreground">
                  2FA TOTP 密钥（可选，支持 Base32 或 otpauth://）
                </label>
                <input
                  type="text"
                  value={saveTotpSecret}
                  onChange={(e) => setSaveTotpSecret(e.target.value)}
                  placeholder="例如：JBSWY3DPEHPK3PXP"
                  className="h-7.5 w-full rounded-md border border-input bg-background px-2.5 font-mono text-[11.5px] text-foreground outline-none focus:border-ring"
                />
              </div>
              <label className="flex cursor-pointer items-center gap-2 text-[11px] text-muted-foreground">
                <input
                  type="checkbox"
                  checked={saveAllowAgent}
                  onChange={(e) => setSaveAllowAgent(e.target.checked)}
                  className="size-3.5 accent-[var(--brand)]"
                />
                <span>允许 Agent 在此域名免审批零泄露自动登录</span>
              </label>
              <button
                type="submit"
                disabled={saving}
                className="inline-flex h-8 w-full items-center justify-center gap-1.5 rounded-md bg-primary text-[12px] font-medium text-primary-foreground hover:bg-primary/90 disabled:opacity-50"
              >
                {saving ? <Loader2 size={13} className="animate-spin" /> : <Save size={13} />}
                <span>加密保存到 Astmora 凭证库</span>
              </button>
            </form>
          )}

          {/* Tab 3: Strong Password Generator */}
          {activeTab === 'generate' && (
            <div className="space-y-2.5 text-[12px]">
              <div className="flex items-center justify-between gap-2">
                <span className="text-[11.5px] text-muted-foreground">密码长度：{genLength} 位</span>
                <input
                  type="range"
                  min={12}
                  max={32}
                  value={genLength}
                  onChange={(e) => setGenLength(Number(e.target.value))}
                  className="w-36 accent-[var(--brand)]"
                />
              </div>
              <label className="flex cursor-pointer items-center gap-2 text-[11.5px] text-foreground">
                <input
                  type="checkbox"
                  checked={genSymbols}
                  onChange={(e) => setGenSymbols(e.target.checked)}
                  className="size-3.5 accent-[var(--brand)]"
                />
                <span>包含特殊符号（!@#$%^&*-_=+?）</span>
              </label>
              <label className="flex cursor-pointer items-center gap-2 text-[11.5px] text-foreground">
                <input
                  type="checkbox"
                  checked={genSaveToVault}
                  onChange={(e) => setGenSaveToVault(e.target.checked)}
                  className="size-3.5 accent-[var(--brand)]"
                />
                <span>填入当前页面密码框并自动加密保存到凭证库</span>
              </label>
              {genSaveToVault && (
                <input
                  type="text"
                  value={genUsername}
                  onChange={(e) => setGenUsername(e.target.value)}
                  placeholder="关联用户名 / 邮箱（可选，留空自动识别）"
                  className="h-7.5 w-full rounded-md border border-input bg-background px-2.5 text-[12px] text-foreground outline-none focus:border-ring"
                />
              )}
              <button
                type="button"
                disabled={generating}
                onClick={() => void handleGenerateFill()}
                className="inline-flex h-8 w-full items-center justify-center gap-1.5 rounded-md bg-primary text-[12px] font-medium text-primary-foreground hover:bg-primary/90 disabled:opacity-50"
              >
                {generating ? <Loader2 size={13} className="animate-spin" /> : <Wand2 size={13} />}
                <span>生成强密码并填入密码框</span>
              </button>
              <p className="text-[10.5px] leading-relaxed text-muted-foreground">
                强密码由服务端安全随机数生成后直注网页密码框，全程不经页面明文回传。
              </p>
            </div>
          )}

          {/* Footer */}
          <div className="mt-3 flex items-center justify-between border-t border-border/70 pt-2 text-[11px]">
            <button
              type="button"
              onClick={() => setCsvModalOpen(true)}
              className="inline-flex items-center gap-1 text-muted-foreground hover:text-foreground"
            >
              <FileUp size={12} />
              <span>导入 Chrome CSV</span>
            </button>
            <button
              type="button"
              onClick={() => {
                setOpen(false)
                void navigate({ to: '/credentials' })
              }}
              className="font-medium text-primary hover:underline"
            >
              管理全部凭证 →
            </button>
          </div>
        </div>
      )}

      <PasswordCsvImportModal
        open={csvModalOpen}
        onOpenChange={setCsvModalOpen}
        onImported={(_, toast) => {
          notify(toast)
          void refreshMatches()
        }}
      />
    </div>
  )
}
