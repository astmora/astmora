import { useCallback, useEffect, useState } from 'react'

export const THEME_STORAGE = 'astmora_hub_theme_v1'
const NAV_EVENT = 'astmora-hub-navigate'

export function readInitialDark(): boolean {
  try {
    return localStorage.getItem(THEME_STORAGE) !== 'light'
  } catch {
    return true
  }
}

export function applyThemeDom(dark: boolean): void {
  if (typeof document === 'undefined') return
  document.documentElement.classList.toggle('dark', dark)
  const meta = document.querySelector('meta[name="theme-color"]')
  if (meta) {
    meta.setAttribute('content', dark ? '#121515' : '#f6f8fa')
  }
}

export function useTheme() {
  const [dark, setDark] = useState<boolean>(readInitialDark)

  useEffect(() => {
    applyThemeDom(dark)
    try {
      localStorage.setItem(THEME_STORAGE, dark ? 'dark' : 'light')
    } catch {
      // ignore storage quota/privacy errors
    }
  }, [dark])

  useEffect(() => {
    const onStorage = (e: StorageEvent) => {
      if (e.key === THEME_STORAGE) {
        setDark(e.newValue !== 'light')
      }
    }
    window.addEventListener('storage', onStorage)
    return () => window.removeEventListener('storage', onStorage)
  }, [])

  const toggleTheme = useCallback(() => setDark((d) => !d), [])
  return { dark, setDark, toggleTheme }
}

export function navigateSpa(to: string, replace = false): void {
  if (typeof window === 'undefined') return
  const targetUrl = new URL(to, window.location.origin)
  const next = targetUrl.pathname + targetUrl.search + targetUrl.hash
  const cur = window.location.pathname + window.location.search + window.location.hash
  if (next === cur) return
  if (replace) {
    window.history.replaceState(null, '', next)
  } else {
    window.history.pushState(null, '', next)
  }
  window.dispatchEvent(new Event(NAV_EVENT))
}

export function useSpaLocation() {
  const [loc, setLoc] = useState(() => ({
    pathname: typeof window !== 'undefined' ? window.location.pathname : '/',
    search: typeof window !== 'undefined' ? window.location.search : '',
  }))

  useEffect(() => {
    const sync = () =>
      setLoc({
        pathname: window.location.pathname,
        search: window.location.search,
      })
    window.addEventListener('popstate', sync)
    window.addEventListener(NAV_EVENT, sync)
    return () => {
      window.removeEventListener('popstate', sync)
      window.removeEventListener(NAV_EVENT, sync)
    }
  }, [])

  return loc
}

/**
 * Extracts a clean remote invite code from raw user input or a pasted full URL
 * like `https://hub.astmora.ai/remote?code=RC1-ABC-DEF-GHI`.
 */
export function normalizeRemoteCodeInput(raw: string): string {
  const trimmed = raw.trim()
  if (!trimmed) return ''
  try {
    if (trimmed.includes('://') || trimmed.includes('code=')) {
      const url = new URL(
        trimmed.includes('://') ? trimmed : `https://hub.local/?${trimmed.replace(/^\?/, '')}`,
      )
      const q = url.searchParams.get('code')
      if (q) return q.trim().toUpperCase().replace(/\s+/g, '')
    }
  } catch {
    // fall through to raw cleanup
  }
  return trimmed.toUpperCase().replace(/\s+/g, '')
}
