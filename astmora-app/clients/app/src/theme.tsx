import { createContext, useContext, useEffect, useState, type ReactNode } from 'react'

export type Theme =
  | 'light'
  | 'dark'
  | 'system'
  | 'zinc'
  | 'midnight'
  | 'terracotta'
  | 'slate'
  | 'pureBlack'

export const WORKBENCH_THEMES: Array<{
  id: Theme
  label: string
  group: 'primary' | 'variant'
  swatch?: string
}> = [
  { id: 'light', label: '浅色', group: 'primary', swatch: '#ffffff' },
  { id: 'dark', label: '深色', group: 'primary', swatch: '#2D8B62' },
  { id: 'system', label: '跟随系统', group: 'primary' },
  { id: 'zinc', label: '冷灰', group: 'variant', swatch: '#808080' },
  { id: 'midnight', label: '午夜', group: 'variant', swatch: '#4A6BA8' },
  { id: 'terracotta', label: '暖陶', group: 'variant', swatch: '#D97757' },
  { id: 'slate', label: '雾蓝', group: 'variant', swatch: '#8caaee' },
  { id: 'pureBlack', label: '纯黑', group: 'variant', swatch: '#000000' },
]

const VALID_THEMES = new Set<string>(WORKBENCH_THEMES.map((item) => item.id))
const KEY = 'astmora-theme'

function storedTheme(): Theme {
  const saved = localStorage.getItem(KEY)
  if (saved && VALID_THEMES.has(saved)) return saved as Theme
  return 'system'
}

function applyTheme(theme: Theme) {
  const dark =
    theme !== 'light' &&
    (theme !== 'system' || window.matchMedia('(prefers-color-scheme: dark)').matches)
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
