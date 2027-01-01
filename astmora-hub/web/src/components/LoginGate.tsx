import {
  ArrowLeft,
  ArrowRight,
  Eye,
  EyeOff,
  KeyRound,
  Loader2,
  Lock,
  MonitorPlay,
  Moon,
  ShieldCheck,
  Sun,
  User,
} from 'lucide-react'
import { useEffect, useState, type FormEvent } from 'react'

import { fetchPublicHubInfo, type PublicHubInfo } from '../api'
import { navigateSpa } from '../lib/theme'
import { AstmoraLogo, Badge } from './ui'

export function LoginGate({
  error,
  busy,
  dark,
  onToggleTheme,
  onSubmitPassword,
  onSubmitKey,
}: {
  error: string
  busy: boolean
  dark: boolean
  onToggleTheme: () => void
  onSubmitPassword: (username: string, password: string, remember: boolean) => void
  onSubmitKey: (key: string, remember: boolean) => void
}) {
  const [authTab, setAuthTab] = useState<'password' | 'key'>('password')
  const [username, setUsername] = useState('')
  const [password, setPassword] = useState('')
  const [showPass, setShowPass] = useState(false)
  const [keyInput, setKeyInput] = useState('')
  const [showKey, setShowKey] = useState(false)
  const [remember, setRemember] = useState(true)
  const [hubInfo, setHubInfo] = useState<PublicHubInfo | null>(null)

  useEffect(() => {
    void fetchPublicHubInfo()
      .then(setHubInfo)
      .catch(() => {})
  }, [])

  const handleSubmit = (e: FormEvent) => {
    e.preventDefault()
    if (authTab === 'password') {
      const u = username.trim()
      if (!u || !password) return
      onSubmitPassword(u, password, remember)
      return
    }
    const trimmed = keyInput.trim()
    if (!trimmed) return
    // Static master key is kept in sessionStorage only for tighter browser security.
    onSubmitKey(trimmed, false)
  }

  const submitDisabled =
    busy ||
    (authTab === 'password' ? !username.trim() || !password : !keyInput.trim())

  const relayCount = 1 + (hubInfo?.extra_relays?.length ?? 0)

  return (
    <div className="relative flex min-h-screen flex-col overflow-hidden bg-bg text-fg">
      <div className="ambient-halo pointer-events-none fixed inset-0" />
      <div className="ambient-grid pointer-events-none fixed inset-0" />

      {/* Minimal Frosted Header */}
      <header className="nav-glass relative z-10 border-b border-line">
        <div className="mx-auto flex h-14 max-w-[1120px] items-center justify-between gap-3 px-4 sm:px-6">
          <div className="flex min-w-0 items-center gap-2.5">
            <button
              type="button"
              onClick={() => navigateSpa('/')}
              className="group flex shrink-0 items-center gap-2.5 text-left"
              title="返回 Hub 首页"
            >
              <div className="flex size-8 shrink-0 items-center justify-center rounded-xl border border-line-strong bg-elevated text-brand shadow-xs transition-colors group-hover:border-brand/40">
                <AstmoraLogo className="size-4" />
              </div>
              <span className="whitespace-nowrap text-sm font-semibold tracking-tight text-fg">
                Astmora Hub
              </span>
            </button>
            {hubInfo && (
              <span className="hidden sm:inline-flex">
                <Badge tone="jade" dot="on">
                  v{hubInfo.version} · {relayCount} 中继在线
                </Badge>
              </span>
            )}
          </div>

          <div className="flex shrink-0 items-center gap-1.5 sm:gap-2">
            <button
              type="button"
              onClick={() => navigateSpa('/')}
              className="inline-flex h-8 items-center gap-1.5 rounded-full px-2.5 text-xs font-medium whitespace-nowrap text-fg-secondary transition-colors hover:bg-subtle hover:text-fg sm:px-3"
            >
              <ArrowLeft className="size-3.5" />
              <span className="hidden sm:inline">Hub 首页</span>
            </button>
            <button
              type="button"
              onClick={() => navigateSpa('/remote')}
              className="inline-flex h-8 shrink-0 items-center gap-1.5 rounded-full border border-line bg-elevated px-3 text-xs font-medium whitespace-nowrap text-fg-secondary transition-colors hover:border-line-strong hover:text-fg"
            >
              <MonitorPlay className="size-3.5 text-brand" />
              <span>Web 远控</span>
            </button>
            <button
              type="button"
              onClick={onToggleTheme}
              aria-label={dark ? '切换浅色外观' : '切换深色外观'}
              className="inline-flex size-8 items-center justify-center rounded-full border border-line bg-elevated text-fg-secondary transition-colors hover:border-line-strong hover:text-fg"
            >
              {dark ? <Sun className="size-3.5" /> : <Moon className="size-3.5" />}
            </button>
          </div>
        </div>
      </header>

      {/* Main Centered Editorial Card */}
      <main className="relative z-10 flex flex-1 items-center justify-center px-4 py-10">
        <div className="animate-tab-enter w-full max-w-[436px] space-y-6">
          <div className="space-y-2.5 text-center">
            <div className="mx-auto inline-flex items-center gap-1.5 rounded-full border border-line bg-elevated/85 px-3 py-1 text-[11px] font-medium text-fg-secondary backdrop-blur-xs">
              <ShieldCheck className="size-3.5 text-brand" />
              <span>管理员控制面认证</span>
            </div>
            <h1 className="font-[var(--font-display)] text-2xl font-semibold tracking-tight text-fg sm:text-[26px]">
              Astmora Hub 管理控制台
            </h1>
            <p className="mx-auto max-w-[400px] text-xs leading-relaxed text-fg-secondary text-balance">
              统一管控全球中继池、Mesh 组网、AI 网关、应用审核与公网域名路由
            </p>
          </div>

          <div className="rounded-2xl border border-line-strong bg-elevated/95 p-6 shadow-[var(--shadow-card)] backdrop-blur-md">
            {/* Mode Switcher */}
            <div className="mb-5 grid grid-cols-2 gap-1 rounded-xl border border-line bg-bg/70 p-1">
              <button
                type="button"
                onClick={() => setAuthTab('password')}
                className={`rounded-lg py-1.5 text-xs font-medium transition-colors ${
                  authTab === 'password'
                    ? 'bg-elevated text-fg shadow-xs ring-1 ring-line'
                    : 'text-fg-secondary hover:text-fg'
                }`}
              >
                管理员账号登录
              </button>
              <button
                type="button"
                onClick={() => setAuthTab('key')}
                className={`rounded-lg py-1.5 text-xs font-medium transition-colors ${
                  authTab === 'key'
                    ? 'bg-elevated text-fg shadow-xs ring-1 ring-line'
                    : 'text-fg-secondary hover:text-fg'
                }`}
              >
                管理密钥登录
              </button>
            </div>

            <form onSubmit={handleSubmit} className="space-y-4">
              {authTab === 'password' ? (
                <>
                  <div className="space-y-1.5">
                    <label
                      htmlFor="hub-admin-user"
                      className="block text-xs font-medium text-fg-secondary"
                    >
                      管理员账号
                    </label>
                    <div className="relative">
                      <User className="pointer-events-none absolute top-1/2 left-3.5 size-4 -translate-y-1/2 text-fg-muted" />
                      <input
                        id="hub-admin-user"
                        type="text"
                        autoFocus
                        autoComplete="username"
                        required
                        value={username}
                        onChange={(e) => setUsername(e.target.value)}
                        placeholder="输入管理员用户名"
                        className="h-10 w-full rounded-xl border border-line-strong bg-bg pr-3.5 pl-10 text-xs text-fg placeholder:text-fg-muted outline-none transition-colors focus:border-brand"
                      />
                    </div>
                  </div>

                  <div className="space-y-1.5">
                    <label
                      htmlFor="hub-admin-pass"
                      className="block text-xs font-medium text-fg-secondary"
                    >
                      管理员密码
                    </label>
                    <div className="relative">
                      <Lock className="pointer-events-none absolute top-1/2 left-3.5 size-4 -translate-y-1/2 text-fg-muted" />
                      <input
                        id="hub-admin-pass"
                        type={showPass ? 'text' : 'password'}
                        autoComplete="current-password"
                        required
                        value={password}
                        onChange={(e) => setPassword(e.target.value)}
                        placeholder="输入管理员密码"
                        className="h-10 w-full rounded-xl border border-line-strong bg-bg pr-10 pl-10 text-xs text-fg placeholder:text-fg-muted outline-none transition-colors focus:border-brand"
                      />
                      <button
                        type="button"
                        tabIndex={-1}
                        onClick={() => setShowPass((v) => !v)}
                        aria-label={showPass ? '隐藏密码' : '显示密码'}
                        className="absolute top-1/2 right-2.5 -translate-y-1/2 rounded-md p-1 text-fg-muted hover:text-fg"
                      >
                        {showPass ? <EyeOff className="size-4" /> : <Eye className="size-4" />}
                      </button>
                    </div>
                  </div>

                  <label className="flex cursor-pointer items-center gap-2 text-xs text-fg-secondary select-none">
                    <input
                      type="checkbox"
                      checked={remember}
                      onChange={(e) => setRemember(e.target.checked)}
                      className="size-3.5 rounded accent-emerald-500"
                    />
                    <span>在本浏览器保持 7 天登录会话</span>
                  </label>
                </>
              ) : (
                <div className="space-y-2">
                  <label
                    htmlFor="hub-admin-key"
                    className="flex items-center justify-between text-xs font-medium text-fg-secondary"
                  >
                    <span>Hub 管理密钥</span>
                    <span className="font-mono text-[10.5px] text-fg-muted">
                      ASTMORA_HUB_ADMIN_KEY
                    </span>
                  </label>
                  <div className="relative">
                    <KeyRound className="pointer-events-none absolute top-1/2 left-3.5 size-4 -translate-y-1/2 text-fg-muted" />
                    <input
                      id="hub-admin-key"
                      type={showKey ? 'text' : 'password'}
                      autoFocus
                      autoComplete="off"
                      required
                      value={keyInput}
                      onChange={(e) => setKeyInput(e.target.value)}
                      placeholder="粘贴服务端配置的管理密钥…"
                      className="h-10 w-full rounded-xl border border-line-strong bg-bg pr-10 pl-10 font-mono text-xs text-fg placeholder:font-sans placeholder:text-fg-muted outline-none transition-colors focus:border-brand"
                    />
                    <button
                      type="button"
                      tabIndex={-1}
                      onClick={() => setShowKey((v) => !v)}
                      aria-label={showKey ? '隐藏密钥' : '显示密钥'}
                      className="absolute top-1/2 right-2.5 -translate-y-1/2 rounded-md p-1 text-fg-muted hover:text-fg"
                    >
                      {showKey ? <EyeOff className="size-4" /> : <Eye className="size-4" />}
                    </button>
                  </div>
                  <p className="text-[11px] text-fg-muted">
                    出于安全策略，静态管理密钥仅保存在当前标签页会话中，关闭标签页自动清除。
                  </p>
                </div>
              )}

              <button
                type="submit"
                disabled={submitDisabled}
                className="pill-primary h-10 w-full px-4 text-xs"
              >
                {busy ? (
                  <>
                    <Loader2 className="size-4 animate-spin" />
                    <span>正在验证身份…</span>
                  </>
                ) : (
                  <>
                    <span>进入管理控制台</span>
                    <ArrowRight className="size-4" />
                  </>
                )}
              </button>

              {error && (
                <div className="rounded-xl border border-rose-500/25 bg-rose-500/10 px-3.5 py-2.5 text-xs text-rose-600 dark:text-rose-300">
                  {error}
                </div>
              )}
            </form>

            <div className="mt-5 flex flex-wrap items-center justify-between gap-2 border-t border-line pt-4 text-[11px] text-fg-muted">
              <span className="inline-flex items-center gap-1.5">
                <ShieldCheck className="size-3.5 text-brand" />
                <span>Ed25519 签名会话 · 全操作审计保护</span>
              </span>
              <span className="font-mono">{window.location.host}</span>
            </div>
          </div>

          <p className="text-center text-[11px] text-fg-muted">
            首次私有化部署的初始凭据请查阅服务端启动日志或环境变量配置
          </p>
        </div>
      </main>
    </div>
  )
}
