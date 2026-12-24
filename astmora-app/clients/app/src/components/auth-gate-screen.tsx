import {
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  ExternalLink,
  KeyRound,
  Loader2,
  Mail,
  Server,
  ShieldCheck,
  UserPlus,
} from 'lucide-react'
import { useCallback, useEffect, useRef, useState } from 'react'

import { AstmoraLogo } from '@/components/icons/astmora-icons'
import { useDesktopWindowDrag } from '@/lib/window-drag'
import {
  authenticateMeshHub,
  controlCurrentDesktopWindow,
  DEFAULT_MESH_HUB_URL,
  fetchAuthProviders,
  isTauriDesktop,
  loginWithHubEmailCode,
  pollHubOAuth,
  registerHubAccount,
  sendHubEmailCode,
  startHubOAuth,
  type AuthProvidersResponse,
} from '@/server-base'

type AuthTab = 'email' | 'password' | 'register'

type PendingOAuth = {
  provider: 'google' | 'github'
  authUrl: string
  pollId: string
  pollSecret: string
  hubUrl: string
}

function openExternalAuthUrl(url: string) {
  if (isTauriDesktop()) {
    const win = window as unknown as {
      __TAURI__?: { core?: { invoke?: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> } }
      __TAURI_INTERNALS__?: { invoke?: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> }
    }
    const invoke = win.__TAURI__?.core?.invoke ?? win.__TAURI_INTERNALS__?.invoke
    if (typeof invoke === 'function') {
      void invoke('open_external_url', { url }).catch(() => {
        window.open(url, '_blank', 'noopener,noreferrer')
      })
      return
    }
  }
  window.open(url, '_blank', 'noopener,noreferrer')
}

function GoogleIcon({ className = 'size-4' }: { className?: string }) {
  return (
    <svg viewBox="0 0 24 24" className={className} aria-hidden="true">
      <path
        fill="#4285F4"
        d="M23.49 12.27c0-.79-.07-1.55-.2-2.27H12v4.3h6.45c-.28 1.49-1.12 2.75-2.38 3.6v2.99h3.85c2.25-2.07 3.57-5.12 3.57-8.62z"
      />
      <path
        fill="#34A853"
        d="M12 24c3.24 0 5.95-1.07 7.93-2.91l-3.85-2.99c-1.07.72-2.44 1.15-4.08 1.15-3.14 0-5.8-2.12-6.75-4.97H1.27v3.08C3.24 21.29 7.3 24 12 24z"
      />
      <path
        fill="#FBBC05"
        d="M5.25 14.28A7.18 7.18 0 0 1 4.87 12c0-.79.14-1.56.38-2.28V6.64H1.27A11.99 11.99 0 0 0 0 12c0 1.94.46 3.77 1.27 5.36l3.98-3.08z"
      />
      <path
        fill="#EA4335"
        d="M12 4.75c1.76 0 3.34.61 4.59 1.8l3.44-3.44C17.95 1.19 15.24 0 12 0 7.3 0 3.24 2.71 1.27 6.64l3.98 3.08c.95-2.85 3.61-4.97 6.75-4.97z"
      />
    </svg>
  )
}

function GithubIcon({ className = 'size-4' }: { className?: string }) {
  return (
    <svg viewBox="0 0 24 24" fill="currentColor" className={className} aria-hidden="true">
      <path d="M12 .5C5.65.5.5 5.65.5 12c0 5.08 3.29 9.39 7.86 10.91.57.11.78-.25.78-.55 0-.27-.01-1.17-.02-2.12-3.2.7-3.87-1.36-3.87-1.36-.52-1.33-1.28-1.69-1.28-1.69-1.05-.71.08-.7.08-.7 1.16.08 1.77 1.19 1.77 1.19 1.03 1.77 2.7 1.26 3.36.96.1-.75.4-1.26.73-1.55-2.55-.29-5.24-1.28-5.24-5.69 0-1.26.45-2.29 1.19-3.1-.12-.29-.52-1.46.11-3.05 0 0 .97-.31 3.18 1.18a11.08 11.08 0 0 1 5.79 0c2.21-1.49 3.18-1.18 3.18-1.18.63 1.59.23 2.76.11 3.05.74.81 1.19 1.84 1.19 3.1 0 4.42-2.69 5.39-5.26 5.68.42.36.79 1.07.79 2.16 0 1.56-.01 2.82-.01 3.2 0 .31.21.67.79.55A11.51 11.51 0 0 0 23.5 12C23.5 5.65 18.35.5 12 .5z" />
    </svg>
  )
}

export function AuthGateScreen({
  initialHubUrl,
  onAuthenticated,
}: {
  initialHubUrl?: string
  onAuthenticated: () => void
}) {
  const isDesktop = isTauriDesktop()
  const dragHandlers = useDesktopWindowDrag({
    enabled: isDesktop,
    onStartDrag: () => controlCurrentDesktopWindow('start_dragging'),
    onToggleMaximize: () => controlCurrentDesktopWindow('toggle_maximize'),
  })

  const [tab, setTab] = useState<AuthTab>('email')
  const [hubUrl, setHubUrl] = useState<string>(
    () => initialHubUrl?.trim() || DEFAULT_MESH_HUB_URL || 'https://hub.astmora.ai',
  )
  const [serverConfigOpen, setServerConfigOpen] = useState(false)
  const [providersInfo, setProvidersInfo] = useState<AuthProvidersResponse | null>(null)
  const [probingHub, setProbingHub] = useState(false)

  // Email OTP login fields
  const [otpEmail, setOtpEmail] = useState('')
  const [otpCode, setOtpCode] = useState('')
  const [otpCooldown, setOtpCooldown] = useState(0)
  const [sendingOtp, setSendingOtp] = useState(false)

  // Password login fields
  const [loginIdent, setLoginIdent] = useState('')
  const [loginPassword, setLoginPassword] = useState('')

  // Register fields
  const [regEmail, setRegEmail] = useState('')
  const [regCode, setRegCode] = useState('')
  const [regHandle, setRegHandle] = useState('')
  const [regPassword, setRegPassword] = useState('')
  const [regConfirm, setRegConfirm] = useState('')
  const [regCooldown, setRegCooldown] = useState(0)
  const [sendingRegCode, setSendingRegCode] = useState(false)

  // OAuth pending flow
  const [pendingOAuth, setPendingOAuth] = useState<PendingOAuth | null>(null)
  const [oauthStarting, setOauthStarting] = useState<'google' | 'github' | null>(null)
  const oauthPollTimerRef = useRef<number | null>(null)

  const [submitting, setSubmitting] = useState(false)
  const [error, setError] = useState('')
  const [notice, setNotice] = useState('')

  const probeProviders = useCallback(async (targetHub: string) => {
    setProbingHub(true)
    try {
      const info = await fetchAuthProviders(targetHub)
      setProvidersInfo(info)
    } catch {
      setProvidersInfo(null)
    } finally {
      setProbingHub(false)
    }
  }, [])

  useEffect(() => {
    void probeProviders(hubUrl)
  }, [hubUrl, probeProviders])

  useEffect(() => {
    if (otpCooldown <= 0 && regCooldown <= 0) return
    const timer = window.setInterval(() => {
      setOtpCooldown((prev) => (prev > 0 ? prev - 1 : 0))
      setRegCooldown((prev) => (prev > 0 ? prev - 1 : 0))
    }, 1000)
    return () => window.clearInterval(timer)
  }, [otpCooldown > 0, regCooldown > 0])

  const clearOAuthPolling = useCallback(() => {
    if (oauthPollTimerRef.current !== null) {
      window.clearInterval(oauthPollTimerRef.current)
      oauthPollTimerRef.current = null
    }
  }, [])

  useEffect(() => {
    if (!pendingOAuth) {
      clearOAuthPolling()
      return
    }
    let busy = false
    const tick = async () => {
      if (busy) return
      busy = true
      try {
        const res = await pollHubOAuth({
          hub_url: pendingOAuth.hubUrl,
          poll_id: pendingOAuth.pollId,
          poll_secret: pendingOAuth.pollSecret,
        })
        if (res.status === 'completed') {
          clearOAuthPolling()
          setPendingOAuth(null)
          setNotice('登录成功，正在进入 Astmora 工作台…')
          onAuthenticated()
          return
        }
        if (res.status === 'failed' || res.status === 'expired') {
          clearOAuthPolling()
          setPendingOAuth(null)
          setError(res.error || '第三方登录未完成或已超时，请重试')
        }
      } catch (caught) {
        clearOAuthPolling()
        setPendingOAuth(null)
        setError(caught instanceof Error ? caught.message : String(caught))
      } finally {
        busy = false
      }
    }
    oauthPollTimerRef.current = window.setInterval(() => {
      void tick()
    }, 1500)
    return () => clearOAuthPolling()
  }, [clearOAuthPolling, onAuthenticated, pendingOAuth])

  const handleSendOtp = async (purpose: 'login' | 'register') => {
    const email = (purpose === 'register' ? regEmail : otpEmail).trim()
    if (!email || !email.includes('@')) {
      setError('请输入有效的邮箱地址')
      return
    }
    setError('')
    setNotice('')
    if (purpose === 'register') setSendingRegCode(true)
    else setSendingOtp(true)
    try {
      const resp = await sendHubEmailCode({
        hub_url: hubUrl,
        email,
        purpose,
      })
      const cooldown = Math.max(15, Number(resp.cooldown_secs || 60))
      if (purpose === 'register') {
        setRegCooldown(cooldown)
        if (resp.debug_code) setRegCode(resp.debug_code)
      } else {
        setOtpCooldown(cooldown)
        if (resp.debug_code) setOtpCode(resp.debug_code)
      }
      setNotice(
        resp.debug_code
          ? `开发调试验证码：${resp.debug_code}（已自动填入，10 分钟内有效）`
          : `验证码已发送至 ${email}，请在 10 分钟内查收邮件（如未收到请检查垃圾箱）。`,
      )
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      if (purpose === 'register') setSendingRegCode(false)
      else setSendingOtp(false)
    }
  }

  const handleEmailOtpSubmit = async () => {
    const email = otpEmail.trim()
    const code = otpCode.trim()
    if (!email || !email.includes('@')) {
      setError('请输入有效的邮箱地址')
      return
    }
    if (code.length !== 6) {
      setError('请输入 6 位数字验证码')
      return
    }
    setSubmitting(true)
    setError('')
    setNotice('')
    try {
      await loginWithHubEmailCode({
        hub_url: hubUrl,
        email,
        code,
      })
      onAuthenticated()
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setSubmitting(false)
    }
  }

  const handlePasswordSubmit = async () => {
    const ident = loginIdent.trim()
    if (!ident || loginPassword.length < 6) {
      setError('请输入邮箱/用户名，且密码至少 6 位')
      return
    }
    setSubmitting(true)
    setError('')
    setNotice('')
    try {
      await authenticateMeshHub({
        register: false,
        hub_url: hubUrl,
        handle: ident,
        password: loginPassword,
      })
      onAuthenticated()
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setSubmitting(false)
    }
  }

  const handleRegisterSubmit = async () => {
    const email = regEmail.trim()
    const code = regCode.trim()
    const handle = regHandle.trim()
    if (!email || !email.includes('@')) {
      setError('请输入有效的注册邮箱')
      return
    }
    if (code.length !== 6) {
      setError('请输入 6 位邮箱验证码')
      return
    }
    if (regPassword.length < 6) {
      setError('密码长度至少需要 6 位')
      return
    }
    if (regPassword !== regConfirm) {
      setError('两次输入的密码不一致')
      return
    }
    setSubmitting(true)
    setError('')
    setNotice('')
    try {
      await registerHubAccount({
        hub_url: hubUrl,
        email,
        code,
        handle: handle || undefined,
        password: regPassword,
      })
      onAuthenticated()
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setSubmitting(false)
    }
  }

  const handleStartOAuth = async (provider: 'google' | 'github') => {
    setOauthStarting(provider)
    setError('')
    setNotice('')
    try {
      const started = await startHubOAuth({
        hub_url: hubUrl,
        provider,
        client_kind: isDesktop ? 'desktop' : 'web',
      })
      setPendingOAuth({
        provider,
        authUrl: started.auth_url,
        pollId: started.poll_id,
        pollSecret: started.poll_secret,
        hubUrl: started.hub_url || hubUrl,
      })
      openExternalAuthUrl(started.auth_url)
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setOauthStarting(null)
    }
  }

  const googleConfigured = providersInfo ? providersInfo.auth_providers.google : true
  const githubConfigured = providersInfo ? providersInfo.auth_providers.github : true
  const emailCodeConfigured = providersInfo ? providersInfo.auth_providers.email_code : true

  return (
    <div className="flex h-[var(--app-height,100svh)] w-full flex-col overflow-hidden bg-background text-foreground">
      {/* Desktop draggable titlebar */}
      <div
        className="flex h-[38px] w-full shrink-0 items-center justify-between border-b border-border/50 px-3 select-none"
        onMouseDown={dragHandlers.onMouseDown}
        onDoubleClick={dragHandlers.onDoubleClick}
      >
        <div className="flex items-center gap-2 text-xs font-medium text-muted-foreground">
          <AstmoraLogo className="size-4 text-brand" />
          <span>Astmora</span>
        </div>
        {isDesktop && (
          <div className="flex items-center gap-1" data-no-window-drag="true">
            <button
              type="button"
              aria-label="最小化"
              onClick={() => void controlCurrentDesktopWindow('minimize')}
              className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
            >
              —
            </button>
            <button
              type="button"
              aria-label="关闭"
              onClick={() => void controlCurrentDesktopWindow('close')}
              className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-destructive/15 hover:text-destructive"
            >
              ×
            </button>
          </div>
        )}
      </div>

      {/* Centered auth container */}
      <div className="relative flex flex-1 items-center justify-center overflow-y-auto px-4 py-8">
        <div
          className="pointer-events-none absolute inset-0 opacity-60"
          style={{
            background:
              'radial-gradient(60% 45% at 50% 0%, color-mix(in oklab, var(--brand) 14%, transparent), transparent 72%)',
          }}
          aria-hidden="true"
        />

        <div className="relative z-10 w-full max-w-[430px] space-y-5">
          {/* Brand header */}
          <div className="flex flex-col items-center text-center">
            <div className="mb-3 inline-flex size-12 items-center justify-center rounded-2xl border border-brand/25 bg-brand/10 text-brand shadow-sm">
              <AstmoraLogo className="size-6" />
            </div>
            <h1 className="text-xl font-semibold tracking-tight text-foreground">
              登录 Astmora 账号
            </h1>
            <p className="mt-1 text-xs text-muted-foreground">
              登录后即可使用工作台，并自动接入你的同账号多设备加密组网
            </p>
          </div>

          {/* Auth card */}
          <div className="rounded-2xl border border-border bg-card p-5 shadow-[var(--shadow-card)]">
            {pendingOAuth ? (
              <div className="space-y-4 py-3 text-center">
                <div className="mx-auto inline-flex size-12 items-center justify-center rounded-full bg-brand/12 text-brand">
                  <Loader2 size={22} className="animate-spin" />
                </div>
                <div className="space-y-1">
                  <h2 className="text-sm font-semibold text-foreground">
                    正在等待 {pendingOAuth.provider === 'google' ? 'Google' : 'GitHub'} 浏览器授权…
                  </h2>
                  <p className="text-xs leading-relaxed text-muted-foreground">
                    请在刚刚打开的浏览器页面中完成授权，授权完成后客户端将自动登录进入工作台。
                  </p>
                </div>
                <div className="flex items-center justify-center gap-2 pt-1">
                  <button
                    type="button"
                    onClick={() => openExternalAuthUrl(pendingOAuth.authUrl)}
                    className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-border bg-background px-3 text-xs font-medium text-foreground transition-colors hover:bg-muted"
                  >
                    <ExternalLink size={13} />
                    <span>重新打开授权页</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      clearOAuthPolling()
                      setPendingOAuth(null)
                    }}
                    className="inline-flex h-8 items-center rounded-lg px-3 text-xs font-medium text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                  >
                    取消
                  </button>
                </div>
              </div>
            ) : (
              <div className="space-y-4">
                {/* Mode switcher */}
                <div className="grid grid-cols-3 rounded-xl border border-border/80 bg-muted/40 p-1 text-xs">
                  <button
                    type="button"
                    onClick={() => {
                      setTab('email')
                      setError('')
                    }}
                    className={`rounded-lg py-1.5 font-medium transition-colors ${
                      tab === 'email'
                        ? 'bg-background text-foreground shadow-xs'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    邮箱验证码
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      setTab('password')
                      setError('')
                    }}
                    className={`rounded-lg py-1.5 font-medium transition-colors ${
                      tab === 'password'
                        ? 'bg-background text-foreground shadow-xs'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    密码登录
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      setTab('register')
                      setError('')
                    }}
                    className={`rounded-lg py-1.5 font-medium transition-colors ${
                      tab === 'register'
                        ? 'bg-background text-foreground shadow-xs'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    注册账号
                  </button>
                </div>

                {/* Tab 1: Email OTP login */}
                {tab === 'email' && (
                  <div className="space-y-3">
                    {!emailCodeConfigured && providersInfo?.reachable && (
                      <div className="rounded-lg border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-[11px] text-amber-700 dark:text-amber-300">
                        当前认证服务器尚未配置发信服务（SMTP / Resend），请使用密码或第三方账号登录，或在 Hub 配置发信参数。
                      </div>
                    )}
                    <div className="space-y-1.5">
                      <label className="text-[11px] font-medium text-muted-foreground">
                        邮箱地址
                      </label>
                      <div className="relative">
                        <Mail
                          size={14}
                          className="pointer-events-none absolute top-1/2 left-3 -translate-y-1/2 text-muted-foreground"
                        />
                        <input
                          type="email"
                          autoComplete="email"
                          value={otpEmail}
                          onChange={(e) => setOtpEmail(e.target.value)}
                          placeholder="name@example.com"
                          className="h-9 w-full rounded-lg border border-border bg-background pr-3 pl-9 text-xs text-foreground outline-none focus:border-brand/60"
                        />
                      </div>
                    </div>

                    <div className="space-y-1.5">
                      <label className="text-[11px] font-medium text-muted-foreground">
                        邮箱验证码
                      </label>
                      <div className="flex gap-2">
                        <input
                          type="text"
                          inputMode="numeric"
                          maxLength={6}
                          value={otpCode}
                          onChange={(e) =>
                            setOtpCode(e.target.value.replace(/\D/g, '').slice(0, 6))
                          }
                          onKeyDown={(e) => {
                            if (e.key === 'Enter') void handleEmailOtpSubmit()
                          }}
                          placeholder="6 位数字验证码"
                          className="h-9 min-w-0 flex-1 rounded-lg border border-border bg-background px-3 font-mono text-xs tracking-widest text-foreground outline-none focus:border-brand/60"
                        />
                        <button
                          type="button"
                          disabled={sendingOtp || otpCooldown > 0 || !otpEmail.trim()}
                          onClick={() => void handleSendOtp('login')}
                          className="inline-flex h-9 shrink-0 items-center justify-center rounded-lg border border-border bg-secondary px-3 text-xs font-medium text-foreground transition-colors hover:bg-accent disabled:opacity-50"
                        >
                          {sendingOtp ? (
                            <Loader2 size={13} className="animate-spin" />
                          ) : otpCooldown > 0 ? (
                            `${otpCooldown}s 后重发`
                          ) : (
                            '获取验证码'
                          )}
                        </button>
                      </div>
                    </div>

                    <button
                      type="button"
                      disabled={submitting || !otpEmail.trim() || otpCode.trim().length !== 6}
                      onClick={() => void handleEmailOtpSubmit()}
                      className="inline-flex h-9 w-full items-center justify-center gap-1.5 rounded-lg bg-brand text-xs font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90 disabled:opacity-50"
                    >
                      {submitting ? (
                        <Loader2 size={14} className="animate-spin" />
                      ) : (
                        <ShieldCheck size={14} />
                      )}
                      <span>验证并登录（未注册自动创建账号）</span>
                    </button>
                  </div>
                )}

                {/* Tab 2: Password login */}
                {tab === 'password' && (
                  <div className="space-y-3">
                    <div className="space-y-1.5">
                      <label className="text-[11px] font-medium text-muted-foreground">
                        邮箱或用户名
                      </label>
                      <input
                        type="text"
                        autoComplete="username"
                        value={loginIdent}
                        onChange={(e) => setLoginIdent(e.target.value)}
                        placeholder="name@example.com 或用户名"
                        className="h-9 w-full rounded-lg border border-border bg-background px-3 text-xs text-foreground outline-none focus:border-brand/60"
                      />
                    </div>
                    <div className="space-y-1.5">
                      <label className="text-[11px] font-medium text-muted-foreground">
                        密码
                      </label>
                      <input
                        type="password"
                        autoComplete="current-password"
                        value={loginPassword}
                        onChange={(e) => setLoginPassword(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === 'Enter') void handlePasswordSubmit()
                        }}
                        placeholder="输入密码（至少 6 位）"
                        className="h-9 w-full rounded-lg border border-border bg-background px-3 text-xs text-foreground outline-none focus:border-brand/60"
                      />
                    </div>
                    <button
                      type="button"
                      disabled={submitting || !loginIdent.trim() || loginPassword.length < 6}
                      onClick={() => void handlePasswordSubmit()}
                      className="inline-flex h-9 w-full items-center justify-center gap-1.5 rounded-lg bg-brand text-xs font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90 disabled:opacity-50"
                    >
                      {submitting ? (
                        <Loader2 size={14} className="animate-spin" />
                      ) : (
                        <KeyRound size={14} />
                      )}
                      <span>登录</span>
                    </button>
                  </div>
                )}

                {/* Tab 3: Account registration */}
                {tab === 'register' && (
                  <div className="space-y-2.5">
                    <div className="space-y-1">
                      <label className="text-[11px] font-medium text-muted-foreground">
                        邮箱地址
                      </label>
                      <input
                        type="email"
                        autoComplete="email"
                        value={regEmail}
                        onChange={(e) => setRegEmail(e.target.value)}
                        placeholder="name@example.com"
                        className="h-9 w-full rounded-lg border border-border bg-background px-3 text-xs text-foreground outline-none focus:border-brand/60"
                      />
                    </div>
                    <div className="space-y-1">
                      <label className="text-[11px] font-medium text-muted-foreground">
                        邮箱验证码
                      </label>
                      <div className="flex gap-2">
                        <input
                          type="text"
                          inputMode="numeric"
                          maxLength={6}
                          value={regCode}
                          onChange={(e) =>
                            setRegCode(e.target.value.replace(/\D/g, '').slice(0, 6))
                          }
                          placeholder="6 位数字验证码"
                          className="h-9 min-w-0 flex-1 rounded-lg border border-border bg-background px-3 font-mono text-xs tracking-widest text-foreground outline-none focus:border-brand/60"
                        />
                        <button
                          type="button"
                          disabled={sendingRegCode || regCooldown > 0 || !regEmail.trim()}
                          onClick={() => void handleSendOtp('register')}
                          className="inline-flex h-9 shrink-0 items-center justify-center rounded-lg border border-border bg-secondary px-3 text-xs font-medium text-foreground transition-colors hover:bg-accent disabled:opacity-50"
                        >
                          {sendingRegCode ? (
                            <Loader2 size={13} className="animate-spin" />
                          ) : regCooldown > 0 ? (
                            `${regCooldown}s 后重发`
                          ) : (
                            '发送验证码'
                          )}
                        </button>
                      </div>
                    </div>
                    <div className="space-y-1">
                      <label className="text-[11px] font-medium text-muted-foreground">
                        用户名（可选，留空自动按邮箱生成）
                      </label>
                      <input
                        type="text"
                        value={regHandle}
                        onChange={(e) => setRegHandle(e.target.value)}
                        placeholder="如 alice（支持字母/数字/._-）"
                        className="h-9 w-full rounded-lg border border-border bg-background px-3 text-xs text-foreground outline-none focus:border-brand/60"
                      />
                    </div>
                    <div className="grid grid-cols-2 gap-2">
                      <div className="space-y-1">
                        <label className="text-[11px] font-medium text-muted-foreground">
                          设置密码
                        </label>
                        <input
                          type="password"
                          autoComplete="new-password"
                          value={regPassword}
                          onChange={(e) => setRegPassword(e.target.value)}
                          placeholder="至少 6 位"
                          className="h-9 w-full rounded-lg border border-border bg-background px-3 text-xs text-foreground outline-none focus:border-brand/60"
                        />
                      </div>
                      <div className="space-y-1">
                        <label className="text-[11px] font-medium text-muted-foreground">
                          确认密码
                        </label>
                        <input
                          type="password"
                          autoComplete="new-password"
                          value={regConfirm}
                          onChange={(e) => setRegConfirm(e.target.value)}
                          onKeyDown={(e) => {
                            if (e.key === 'Enter') void handleRegisterSubmit()
                          }}
                          placeholder="再次输入密码"
                          className="h-9 w-full rounded-lg border border-border bg-background px-3 text-xs text-foreground outline-none focus:border-brand/60"
                        />
                      </div>
                    </div>
                    <button
                      type="button"
                      disabled={
                        submitting ||
                        !regEmail.trim() ||
                        regCode.trim().length !== 6 ||
                        regPassword.length < 6
                      }
                      onClick={() => void handleRegisterSubmit()}
                      className="inline-flex h-9 w-full items-center justify-center gap-1.5 rounded-lg bg-brand text-xs font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90 disabled:opacity-50"
                    >
                      {submitting ? (
                        <Loader2 size={14} className="animate-spin" />
                      ) : (
                        <UserPlus size={14} />
                      )}
                      <span>完成注册并登录</span>
                    </button>
                  </div>
                )}

                {/* Feedback notices */}
                {error && (
                  <div className="rounded-lg border border-destructive/30 bg-destructive/10 px-3 py-2 text-xs text-destructive">
                    {error}
                  </div>
                )}
                {notice && (
                  <div className="flex items-start gap-2 rounded-lg border border-emerald-500/30 bg-emerald-500/10 px-3 py-2 text-xs text-emerald-700 dark:text-emerald-300">
                    <CheckCircle2 size={14} className="mt-0.5 shrink-0" />
                    <span>{notice}</span>
                  </div>
                )}

                {/* Divider */}
                <div className="relative flex items-center py-1">
                  <div className="h-px flex-1 bg-border" />
                  <span className="px-3 text-[11px] text-muted-foreground">或使用第三方账号登录</span>
                  <div className="h-px flex-1 bg-border" />
                </div>

                {/* Google & GitHub OAuth buttons */}
                <div className="grid grid-cols-2 gap-2.5">
                  <button
                    type="button"
                    disabled={oauthStarting !== null || submitting}
                    title={
                      googleConfigured
                        ? '使用 Google 账号登录'
                        : '当前认证服务器暂未配置 Google OAuth'
                    }
                    onClick={() => void handleStartOAuth('google')}
                    className={`inline-flex h-9 items-center justify-center gap-2 rounded-lg border border-border bg-background px-3 text-xs font-medium text-foreground transition-colors hover:bg-muted disabled:opacity-50 ${
                      !googleConfigured ? 'opacity-65' : ''
                    }`}
                  >
                    {oauthStarting === 'google' ? (
                      <Loader2 size={14} className="animate-spin" />
                    ) : (
                      <GoogleIcon className="size-4" />
                    )}
                    <span>Google</span>
                  </button>

                  <button
                    type="button"
                    disabled={oauthStarting !== null || submitting}
                    title={
                      githubConfigured
                        ? '使用 GitHub 账号登录'
                        : '当前认证服务器暂未配置 GitHub OAuth'
                    }
                    onClick={() => void handleStartOAuth('github')}
                    className={`inline-flex h-9 items-center justify-center gap-2 rounded-lg border border-border bg-background px-3 text-xs font-medium text-foreground transition-colors hover:bg-muted disabled:opacity-50 ${
                      !githubConfigured ? 'opacity-65' : ''
                    }`}
                  >
                    {oauthStarting === 'github' ? (
                      <Loader2 size={14} className="animate-spin" />
                    ) : (
                      <GithubIcon className="size-4" />
                    )}
                    <span>GitHub</span>
                  </button>
                </div>
              </div>
            )}
          </div>

          {/* Collapsible Hub server selector */}
          <div className="rounded-xl border border-border/70 bg-card/60 px-3.5 py-2.5 text-[11px]">
            <button
              type="button"
              onClick={() => setServerConfigOpen((v) => !v)}
              className="flex w-full items-center justify-between gap-2 text-muted-foreground hover:text-foreground"
            >
              <span className="flex min-w-0 items-center gap-2">
                <Server size={12.5} className="shrink-0" />
                <span className="truncate">认证服务器：{hubUrl}</span>
                {probingHub ? (
                  <Loader2 size={11} className="shrink-0 animate-spin" />
                ) : providersInfo ? (
                  <span
                    className={`size-1.5 shrink-0 rounded-full ${
                      providersInfo.reachable ? 'bg-emerald-500' : 'bg-amber-500'
                    }`}
                    title={providersInfo.reachable ? '认证服务器在线' : '暂无法连接认证服务器'}
                  />
                ) : null}
              </span>
              {serverConfigOpen ? <ChevronUp size={13} /> : <ChevronDown size={13} />}
            </button>
            {serverConfigOpen && (
              <div className="mt-2.5 flex items-center gap-2">
                <input
                  type="url"
                  value={hubUrl}
                  onChange={(e) => setHubUrl(e.target.value)}
                  placeholder="https://hub.astmora.ai"
                  className="h-8 min-w-0 flex-1 rounded-md border border-border bg-background px-2.5 font-mono text-[11px] text-foreground outline-none focus:border-brand/60"
                />
                <button
                  type="button"
                  onClick={() => setHubUrl(DEFAULT_MESH_HUB_URL || 'https://hub.astmora.ai')}
                  className="inline-flex h-8 shrink-0 items-center rounded-md border border-border bg-secondary px-2.5 text-[11px] text-foreground hover:bg-accent"
                >
                  恢复默认
                </button>
              </div>
            )}
          </div>
        </div>
      </div>
    </div>
  )
}
