import {
  ArrowRight,
  Eye,
  EyeOff,
  KeyRound,
  Loader2,
  Lock,
  Moon,
  ShieldCheck,
  Sun,
  User,
} from 'lucide-react'
import { useEffect, useState, type FormEvent } from 'react'

import { fetchPublicHubInfo, type PublicHubInfo } from '../api'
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
  const [username, setUsername] = useState('admin')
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
    onSubmitKey(trimmed, remember)
  }

  const providers = hubInfo?.auth_providers
  const submitDisabled =
    busy ||
    (authTab === 'password' ? !username.trim() || !password : !keyInput.trim())

  return (
    <div className="relative flex min-h-screen flex-col overflow-hidden bg-bg text-fg">
      <div className="ambient-halo pointer-events-none fixed inset-0" />
      <div className="ambient-grid pointer-events-none fixed inset-0" />

      {/* Minimal top header */}
      <header className="relative z-10 flex items-center justify-between px-6 py-4 sm:px-8">
        <div className="flex items-center gap-2.5">
          <div className="flex size-8 items-center justify-center rounded-xl border border-line-strong bg-elevated text-fg shadow-xs">
            <AstmoraLogo className="size-4 text-brand" />
          </div>
          <span className="text-sm font-semibold tracking-tight">Astmora Hub</span>
          {hubInfo && (
            <Badge tone="jade" dot="on">
              v{hubInfo.version} · 在线
            </Badge>
          )}
        </div>
        <button
          type="button"
          onClick={onToggleTheme}
          aria-label="切换外观"
          className="inline-flex size-8 items-center justify-center rounded-lg border border-line bg-elevated text-fg-secondary transition-colors hover:border-line-strong hover:text-fg"
        >
          {dark ? <Sun className="size-4" /> : <Moon className="size-4" />}
        </button>
      </header>

      {/* Main centered editorial card */}
      <main className="relative z-10 flex flex-1 items-center justify-center px-4 py-10">
        <div className="w-full max-w-[440px] space-y-6">
          <div className="space-y-2 text-center">
            <div className="mx-auto inline-flex items-center gap-1.5 rounded-full border border-line bg-elevated/80 px-3 py-1 text-[11px] font-medium text-fg-secondary backdrop-blur-xs">
              <ShieldCheck className="size-3.5 text-brand" />
              <span>控制面与中继管理中心</span>
            </div>
            <h1 className="text-2xl font-semibold tracking-tight text-fg">
              Astmora Hub 管理控制台
            </h1>
            <p className="text-xs leading-relaxed text-fg-secondary">
              集中管理全球中继池、出口节点、10.123.45.x 虚拟组网 IP、账号体系与公网域名路由
            </p>
          </div>

          <div className="rounded-2xl border border-line-strong bg-elevated/95 p-6 shadow-[var(--shadow-card)] backdrop-blur-md">
            {/* Mode Switcher */}
            <div className="mb-4 grid grid-cols-2 gap-1 rounded-xl border border-line bg-bg/70 p-1">
              <button
                type="button"
                onClick={() => setAuthTab('password')}
                className={`rounded-lg py-1.5 text-xs font-medium transition-colors ${
                  authTab === 'password'
                    ? 'bg-elevated text-fg shadow-xs'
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
                    ? 'bg-elevated text-fg shadow-xs'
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
                      className="flex items-center justify-between text-xs font-medium text-fg-secondary"
                    >
                      <span>管理员账号</span>
                      <span className="font-mono text-[10.5px] text-fg-muted">
                        初始默认：admin
                      </span>
                    </label>
                    <div className="relative">
                      <User className="pointer-events-none absolute top-1/2 left-3.5 size-4 -translate-y-1/2 text-fg-muted" />
                      <input
                        id="hub-admin-user"
                        type="text"
                        autoComplete="username"
                        required
                        value={username}
                        onChange={(e) => setUsername(e.target.value)}
                        placeholder="admin"
                        className="h-10 w-full rounded-xl border border-line-strong bg-bg pr-3.5 pl-10 text-xs text-fg outline-none transition-colors focus:border-brand"
                      />
                    </div>
                  </div>

                  <div className="space-y-1.5">
                    <label
                      htmlFor="hub-admin-pass"
                      className="flex items-center justify-between text-xs font-medium text-fg-secondary"
                    >
                      <span>管理员密码</span>
                      <span className="font-mono text-[10.5px] text-fg-muted">
                        初始默认：admin123
                      </span>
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
                        placeholder="输入管理员密码（初始 admin123）…"
                        className="h-10 w-full rounded-xl border border-line-strong bg-bg pr-10 pl-10 text-xs text-fg outline-none transition-colors focus:border-brand"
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
                </>
              ) : (
                <div className="space-y-1.5">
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
                      autoComplete="current-password"
                      required
                      value={keyInput}
                      onChange={(e) => setKeyInput(e.target.value)}
                      placeholder="输入管理员密钥…"
                      className="h-10 w-full rounded-xl border border-line-strong bg-bg pr-10 pl-10 font-mono text-xs text-fg outline-none transition-colors focus:border-brand"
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
                </div>
              )}

              <label className="flex cursor-pointer items-center gap-2 text-xs text-fg-secondary select-none">
                <input
                  type="checkbox"
                  checked={remember}
                  onChange={(e) => setRemember(e.target.checked)}
                  className="size-3.5 rounded accent-emerald-500"
                />
                <span>在本浏览器保持登录状态</span>
              </label>

              <button
                type="submit"
                disabled={submitDisabled}
                className="inline-flex h-10 w-full items-center justify-center gap-2 rounded-xl bg-cta px-4 text-xs font-semibold text-cta-fg transition-opacity hover:opacity-90 disabled:opacity-50"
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

            {hubInfo && (
              <div className="mt-5 border-t border-line pt-4">
                <div className="mb-2 flex items-center justify-between text-[11px] text-fg-muted">
                  <span>当前 Hub 账号认证能力</span>
                  <span className="font-mono">{window.location.host}</span>
                </div>
                <div className="flex flex-wrap gap-1.5">
                  <Badge tone="jade">密码登录</Badge>
                  <Badge tone={providers?.email_code ? 'jade' : 'neutral'}>
                    邮箱验证码{providers?.email_code ? '已启用' : '未配置'}
                  </Badge>
                  <Badge tone={providers?.google ? 'jade' : 'neutral'}>
                    Google{providers?.google ? '已启用' : '未配置'}
                  </Badge>
                  <Badge tone={providers?.github ? 'jade' : 'neutral'}>
                    GitHub{providers?.github ? '已启用' : '未配置'}
                  </Badge>
                </div>
              </div>
            )}
          </div>

          <p className="text-center text-[11px] text-fg-muted">
            登录后可在右上角随时修改管理员账号与密码
          </p>
        </div>
      </main>
    </div>
  )
}
