import {
  Activity,
  Code2,
  Compass,
  Cpu,
  Database,
  FileText,
  Film,
  Puzzle,
  Server,
  Sparkles,
} from 'lucide-react'

import type { PluginOrigin, PluginStatusSnapshot } from '@/components/plugins/api'
import { normalizeCategorySlug } from '@/lib/categories'

const DOMAIN_BADGE_STYLES: Record<string, string> = {
  engineering:
    'bg-indigo-500/12 text-indigo-600 ring-indigo-500/20 dark:bg-indigo-400/15 dark:text-indigo-300 dark:ring-indigo-400/25',
  office:
    'bg-blue-500/12 text-blue-600 ring-blue-500/20 dark:bg-blue-400/15 dark:text-blue-300 dark:ring-blue-400/25',
  media:
    'bg-violet-500/12 text-violet-600 ring-violet-500/20 dark:bg-violet-400/15 dark:text-violet-300 dark:ring-violet-400/25',
  creative:
    'bg-amber-500/12 text-amber-600 ring-amber-500/20 dark:bg-amber-400/15 dark:text-amber-300 dark:ring-amber-400/25',
  data:
    'bg-cyan-500/12 text-cyan-600 ring-cyan-500/20 dark:bg-cyan-400/15 dark:text-cyan-300 dark:ring-cyan-400/25',
  operations:
    'bg-emerald-500/12 text-emerald-600 ring-emerald-500/20 dark:bg-emerald-400/15 dark:text-emerald-300 dark:ring-emerald-400/25',
  life:
    'bg-orange-500/12 text-orange-600 ring-orange-500/20 dark:bg-orange-400/15 dark:text-orange-300 dark:ring-orange-400/25',
  meta:
    'bg-slate-500/12 text-slate-600 ring-slate-500/20 dark:bg-slate-400/15 dark:text-slate-300 dark:ring-slate-400/25',
}

export function DomainIconBadge({
  category,
  origin,
  size = 'md',
}: {
  category?: string
  origin?: PluginOrigin
  size?: 'sm' | 'md'
}) {
  const slug = normalizeCategorySlug(category)
  const iconSize = size === 'sm' ? 14 : 16
  const boxClass = size === 'sm' ? 'size-7 rounded-md' : 'size-9 rounded-lg'
  const colorClass =
    origin === 'external'
      ? 'bg-sky-500/12 text-sky-600 ring-sky-500/20 dark:bg-sky-400/15 dark:text-sky-300 dark:ring-sky-400/25'
      : (DOMAIN_BADGE_STYLES[slug] ?? DOMAIN_BADGE_STYLES.engineering)

  const icon =
    origin === 'external' ? (
      <Server size={iconSize} strokeWidth={1.75} />
    ) : slug === 'office' ? (
      <FileText size={iconSize} strokeWidth={1.75} />
    ) : slug === 'media' ? (
      <Film size={iconSize} strokeWidth={1.75} />
    ) : slug === 'creative' ? (
      <Sparkles size={iconSize} strokeWidth={1.75} />
    ) : slug === 'data' ? (
      <Database size={iconSize} strokeWidth={1.75} />
    ) : slug === 'engineering' ? (
      <Code2 size={iconSize} strokeWidth={1.75} />
    ) : slug === 'operations' ? (
      <Activity size={iconSize} strokeWidth={1.75} />
    ) : slug === 'life' ? (
      <Compass size={iconSize} strokeWidth={1.75} />
    ) : slug === 'meta' ? (
      <Cpu size={iconSize} strokeWidth={1.75} />
    ) : (
      <Puzzle size={iconSize} strokeWidth={1.75} />
    )

  return (
    <span
      className={`inline-flex shrink-0 items-center justify-center ring-1 ring-inset ${boxClass} ${colorClass}`}
      aria-hidden="true"
    >
      {icon}
    </span>
  )
}

export function ToggleSwitch({
  checked,
  disabled,
  onChange,
  label,
}: {
  checked: boolean
  disabled?: boolean
  onChange: () => void
  label: string
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      disabled={disabled}
      onClick={onChange}
      className={`relative inline-flex h-5 w-9 shrink-0 cursor-pointer items-center rounded-full transition-colors focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none disabled:cursor-not-allowed disabled:opacity-50 ${
        checked ? 'bg-brand dark:bg-brand-bright' : 'bg-surface-3'
      }`}
    >
      <span
        className={`pointer-events-none inline-block size-3.5 rounded-full bg-white shadow-xs transition-transform dark:bg-zinc-950 ${
          checked ? 'translate-x-4.5' : 'translate-x-0.5'
        }`}
      />
    </button>
  )
}

export function pluginOriginLabel(origin: PluginOrigin) {
  switch (origin) {
    case 'market':
      return '市场安装'
    case 'custom':
      return '自定义'
    case 'external':
      return '外部服务'
    case 'builtin':
    default:
      return '系统内置'
  }
}

export function originPillClass(origin: PluginOrigin) {
  switch (origin) {
    case 'market':
    case 'external':
      return 'bg-sky-500/12 text-sky-600 dark:bg-sky-400/15 dark:text-sky-300'
    case 'custom':
      return 'bg-emerald-500/12 text-emerald-600 dark:bg-emerald-400/15 dark:text-emerald-300'
    case 'builtin':
    default:
      return 'bg-muted text-muted-foreground'
  }
}

export function statusDotClass(tone: PluginStatusSnapshot['tone']) {
  switch (tone) {
    case 'online':
      return 'bg-status-online'
    case 'warning':
      return 'bg-amber-500'
    case 'detected':
      return 'bg-sky-500'
    case 'idle':
    default:
      return 'bg-muted-foreground/40'
  }
}
