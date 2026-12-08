export type Theme =
  | 'light'
  | 'ivory'
  | 'dark'
  | 'system'
  | 'zinc'
  | 'midnight'
  | 'cyber'
  | 'terracotta'
  | 'slate'
  | 'pureBlack'

export type WorkbenchThemeEntry = {
  id: Theme
  label: string
  group: 'primary' | 'variant'
  tone?: 'light' | 'dark'
  swatch?: string
}

export const WORKBENCH_THEMES: WorkbenchThemeEntry[] = [
  { id: 'light', label: '浅色', group: 'primary', tone: 'light', swatch: '#ffffff' },
  { id: 'dark', label: '深色', group: 'primary', tone: 'dark', swatch: '#2D8B62' },
  { id: 'system', label: '跟随系统', group: 'primary' },
  { id: 'ivory', label: '暖纸', group: 'variant', tone: 'light', swatch: '#F5EFE4' },
  { id: 'zinc', label: '冷灰', group: 'variant', tone: 'dark', swatch: '#808080' },
  { id: 'midnight', label: '午夜', group: 'variant', tone: 'dark', swatch: '#4A6BA8' },
  { id: 'cyber', label: '赛博霓虹', group: 'variant', tone: 'dark', swatch: '#22d3ee' },
  { id: 'terracotta', label: '暖陶', group: 'variant', tone: 'dark', swatch: '#D97757' },
  { id: 'slate', label: '雾蓝', group: 'variant', tone: 'dark', swatch: '#8caaee' },
  { id: 'pureBlack', label: '纯黑', group: 'variant', tone: 'dark', swatch: '#000000' },
]

export const VALID_THEMES = new Set<string>(WORKBENCH_THEMES.map((item) => item.id))

export function isLightTheme(theme: Theme): boolean {
  return theme === 'light' || theme === 'ivory'
}

export function resolveIsDarkTheme(theme: Theme, prefersDark: boolean): boolean {
  if (isLightTheme(theme)) return false
  if (theme === 'system') return prefersDark
  return true
}

export function nextCycleTheme(theme: Theme): Theme {
  if (isLightTheme(theme)) return 'dark'
  if (theme === 'system') return 'light'
  return 'system'
}
