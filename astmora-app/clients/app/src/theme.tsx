import { createContext, useContext, useEffect, useState, type ReactNode } from 'react'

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

function storedTheme(): Theme {
  const saved = localStorage.getItem(KEY)
  if (saved && VALID_THEMES.has(saved)) return saved as Theme
  return 'system'
}

function applyTheme(theme: Theme) {
  const dark = resolveIsDarkTheme(
    theme,
    window.matchMedia('(prefers-color-scheme: dark)').matches,
  )
  document.documentElement.classList.toggle('dark', dark)
  document.documentElement.dataset.theme = theme
  delete document.documentElement.dataset.palette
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

  useEffect(() => {
    applyTheme(theme)
    localStorage.setItem(KEY, theme)
    localStorage.removeItem('astmora-palette')
    if (theme !== 'system') return
    const media = window.matchMedia('(prefers-color-scheme: dark)')
    const onChange = () => applyTheme('system')
    media.addEventListener('change', onChange)
    return () => media.removeEventListener('change', onChange)
  }, [theme])

  return <ThemeContext.Provider value={{ theme, setTheme }}>{children}</ThemeContext.Provider>
}

export function useTheme() {
  return useContext(ThemeContext)
}
