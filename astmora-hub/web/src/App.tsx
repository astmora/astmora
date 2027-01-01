import { Loader2 } from 'lucide-react'
import { lazy, Suspense, useCallback, useState } from 'react'

import {
  adminApi,
  loginAdminWithPassword,
  type AdminAuthProfile,
  type AdminOverview,
} from './api'
import { LoginGate } from './components/LoginGate'
import { useTheme } from './lib/theme'

const AdminConsole = lazy(() =>
  import('./components/AdminConsole').then((m) => ({ default: m.AdminConsole })),
)

const KEY_STORAGE = 'astmora_hub_admin_key_v1'

export function App() {
  const { dark, toggleTheme } = useTheme()

  const [adminKey, setAdminKey] = useState<string>(() => {
    try {
      return sessionStorage.getItem(KEY_STORAGE) || localStorage.getItem(KEY_STORAGE) || ''
    } catch {
      return ''
    }
  })
  const [adminProfile, setAdminProfile] = useState<AdminAuthProfile | null>(null)
  const [loginBusy, setLoginBusy] = useState(false)
  const [loginError, setLoginError] = useState('')

  const clearAuth = useCallback((reason = '') => {
    try {
      sessionStorage.removeItem(KEY_STORAGE)
      localStorage.removeItem(KEY_STORAGE)
    } catch {
      // ignore
    }
    setAdminProfile(null)
    setAdminKey('')
    setLoginError(reason)
  }, [])

  const persistCredential = useCallback((cred: string, remember: boolean) => {
    try {
      sessionStorage.setItem(KEY_STORAGE, cred)
      // Never persist static master key in localStorage; only session tokens (`admsess.*`).
      if (remember && cred.startsWith('admsess.')) {
        localStorage.setItem(KEY_STORAGE, cred)
      } else {
        localStorage.removeItem(KEY_STORAGE)
      }
    } catch {
      // ignore
    }
    setAdminKey(cred)
  }, [])

  const handlePasswordLogin = async (username: string, password: string, remember: boolean) => {
    setLoginBusy(true)
    setLoginError('')
    try {
      const resp = await loginAdminWithPassword(username, password)
      setAdminProfile({
        username: resp.username,
        is_default_password: resp.is_default_password,
        auth_mode: 'session',
        updated_at: new Date().toISOString(),
      })
      persistCredential(resp.token, remember)
    } catch (caught) {
      setLoginError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setLoginBusy(false)
    }
  }

  const handleKeyLogin = async (key: string) => {
    setLoginBusy(true)
    setLoginError('')
    try {
      await adminApi<AdminOverview>(key, '/api/v1/admin/overview')
      persistCredential(key, false)
    } catch (caught) {
      setLoginError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setLoginBusy(false)
    }
  }

  const handleLogout = useCallback(async () => {
    if (adminKey.startsWith('admsess.')) {
      try {
        await adminApi(adminKey, '/api/v1/admin/auth/logout', { method: 'POST' })
      } catch {
        // ignore network errors on logout
      }
    }
    clearAuth('')
  }, [adminKey, clearAuth])

  if (!adminKey) {
    return (
      <LoginGate
        error={loginError}
        busy={loginBusy}
        dark={dark}
        onToggleTheme={toggleTheme}
        onSubmitPassword={(u, p, rem) => void handlePasswordLogin(u, p, rem)}
        onSubmitKey={(k) => void handleKeyLogin(k)}
      />
    )
  }

  return (
    <Suspense
      fallback={
        <div className="flex min-h-screen items-center justify-center bg-bg text-xs text-fg-muted">
          <div className="flex items-center gap-2">
            <Loader2 className="size-4 animate-spin text-brand" />
            <span>正在加载管理控制台…</span>
          </div>
        </div>
      }
    >
      <AdminConsole
        adminKey={adminKey}
        initialProfile={adminProfile}
        dark={dark}
        onToggleTheme={toggleTheme}
        onPersistCredential={persistCredential}
        onLogout={handleLogout}
        onAuthExpired={clearAuth}
      />
    </Suspense>
  )
}
