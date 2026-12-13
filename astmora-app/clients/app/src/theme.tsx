import { createContext, useContext, useEffect, useRef, useState, type ReactNode } from 'react'

import {
  VALID_THEMES,
  WORKBENCH_THEMES,
  isLightTheme,
  nextCycleTheme,
  resolveIsDarkTheme,
  type Theme,
  type WorkbenchThemeEntry,
} from '@/lib/theme-presets'

export { WORKBENCH_THEMES, isLightTheme, nextCycleTheme, resolveIsDarkTheme }
export type { Theme, WorkbenchThemeEntry }

const KEY = 'astmora-theme'

type TauriInvoke = (cmd: string, args?: Record<string, unknown>) => Promise<unknown>

function getTauriInvoke(): TauriInvoke | null {
  if (typeof window === 'undefined') return null
  const w = window as unknown as {
    __TAURI__?: { core?: { invoke?: TauriInvoke } }
    __TAURI_INTERNALS__?: { invoke?: TauriInvoke }
  }
  return w.__TAURI__?.core?.invoke ?? w.__TAURI_INTERNALS__?.invoke ?? null
}

function syncNativeWindowTheme(theme: Theme, dark: boolean) {
  const invoke = getTauriInvoke()
  if (!invoke) return
  const action =
    theme === 'system' ? 'set_theme_system' : dark ? 'set_theme_dark' : 'set_theme_light'
  void invoke('desktop_window_control', { action }).catch(() => {})
}

function storedTheme(): Theme {
  const saved = localStorage.getItem(KEY)
  if (saved && VALID_THEMES.has(saved)) return saved as Theme
  return 'system'
}

function applyThemeDom(theme: Theme): boolean {
  const dark = resolveIsDarkTheme(
    theme,
    window.matchMedia('(prefers-color-scheme: dark)').matches,
  )
  document.documentElement.classList.toggle('dark', dark)
  document.documentElement.dataset.theme = theme
  delete document.documentElement.dataset.palette
  syncNativeWindowTheme(theme, dark)
  return dark
}

function applyTheme(theme: Theme, animate: boolean) {
  const doc = document as Document & {
    startViewTransition?: (cb: () => void) => { finished: Promise<void> }
  }
  const prefersReducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)').matches

  if (animate && !prefersReducedMotion && typeof doc.startViewTransition === 'function') {
    try {
      doc.startViewTransition(() => {
        applyThemeDom(theme)
      })
      return
    } catch {
      // Fall through to atomic swap if view transition is busy or unavailable
    }
  }

  if (animate) {
    document.documentElement.classList.add('theme-switching')
    applyThemeDom(theme)
    requestAnimationFrame(() => {
      requestAnimationFrame(() => {
        document.documentElement.classList.remove('theme-switching')
      })
    })
    return
  }

  applyThemeDom(theme)
}

const ThemeContext = createContext<{
  theme: Theme
  setTheme: (theme: Theme) => void
}>({
  theme: 'system',
  setTheme: () => {},
})

export function ThemeProvider({ children }: { children: ReactNode }) {
  const [theme, setTheme] = useState<Theme>(storedTheme)
  const mountedRef = useRef(false)

  useEffect(() => {
    const animate = mountedRef.current
    mountedRef.current = true
    applyTheme(theme, animate)
    localStorage.setItem(KEY, theme)
    localStorage.removeItem('astmora-palette')
    if (theme !== 'system') return
    const media = window.matchMedia('(prefers-color-scheme: dark)')
    const onChange = () => applyTheme('system', true)
    media.addEventListener('change', onChange)
    return () => media.removeEventListener('change', onChange)
  }, [theme])

  return <ThemeContext.Provider value={{ theme, setTheme }}>{children}</ThemeContext.Provider>
}

export function useTheme() {
  return useContext(ThemeContext)
}
