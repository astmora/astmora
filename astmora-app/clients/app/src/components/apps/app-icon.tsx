import {
  AppWindow,
  BookOpen,
  Bookmark,
  Bot,
  Briefcase,
  Cloud,
  Code,
  Compass,
  Cpu,
  Database,
  Flame,
  Folder,
  FolderKanban,
  GitBranch,
  Globe,
  HardDrive,
  Home,
  LayoutGrid,
  Mail,
  MessageCircle,
  MessageSquare,
  MonitorSmartphone,
  Music,
  Newspaper,
  Radar,
  Send,
  Server,
  Shield,
  Sparkles,
  Star,
  Terminal,
  Tv,
  Video,
  Wrench,
  Zap,
  type LucideIcon,
} from 'lucide-react'
import { useEffect, useState } from 'react'

import { appFaviconUrl, type AppItem } from '@/components/apps/api'
import { apiUrl, appendActiveDeviceToken } from '@/server-base'

export const LUCIDE_ICON_MAP: Record<string, LucideIcon> = {
  'message-circle': MessageCircle,
  'message-square': MessageSquare,
  send: Send,
  github: GitBranch,
  sparkles: Sparkles,
  brain: Cpu,
  tv: Tv,
  folder: Folder,
  'folder-kanban': FolderKanban,
  'book-open': BookOpen,
  'monitor-smartphone': MonitorSmartphone,
  globe: Globe,
  terminal: Terminal,
  code: Code,
  mail: Mail,
  music: Music,
  video: Video,
  cloud: Cloud,
  server: Server,
  database: Database,
  shield: Shield,
  compass: Compass,
  bot: Bot,
  'layout-grid': LayoutGrid,
  'app-window': AppWindow,
  star: Star,
  bookmark: Bookmark,
  wrench: Wrench,
  cpu: Cpu,
  'hard-drive': HardDrive,
  home: Home,
  briefcase: Briefcase,
  flame: Flame,
  zap: Zap,
  newspaper: Newspaper,
  radar: Radar,
}

export const PICKABLE_LUCIDE_ICONS: Array<{ id: string; label: string }> = [
  { id: 'globe', label: '网页' },
  { id: 'message-circle', label: '聊天' },
  { id: 'send', label: '传输' },
  { id: 'app-window', label: '软件' },
  { id: 'code', label: '开发' },
  { id: 'terminal', label: '终端' },
  { id: 'sparkles', label: 'AI' },
  { id: 'bot', label: '智能体' },
  { id: 'folder', label: '文件' },
  { id: 'folder-kanban', label: '项目' },
  { id: 'book-open', label: '文档' },
  { id: 'server', label: '服务' },
  { id: 'hard-drive', label: 'NAS' },
  { id: 'cloud', label: '云端' },
  { id: 'database', label: '数据' },
  { id: 'tv', label: '视频' },
  { id: 'music', label: '音乐' },
  { id: 'mail', label: '邮箱' },
  { id: 'shield', label: '安全' },
  { id: 'monitor-smartphone', label: '设备' },
  { id: 'star', label: '收藏' },
  { id: 'zap', label: '效率' },
  { id: 'newspaper', label: '资讯' },
  { id: 'radar', label: '雷达' },
]

function fallbackAccent(seed: string): string {
  const palette = [
    '#3370ff',
    '#07c160',
    '#0ea5e9',
    '#8b5cf6',
    '#f59e0b',
    '#ec4899',
    '#14b8a6',
    '#f97316',
  ]
  let hash = 0
  for (let i = 0; i < seed.length; i += 1) {
    hash = (hash * 31 + seed.charCodeAt(i)) | 0
  }
  return palette[Math.abs(hash) % palette.length] ?? '#3370ff'
}

export function AppTileIcon({
  item,
  size = 'md',
}: {
  item: Pick<
    AppItem,
    'title' | 'kind' | 'target' | 'lan_url' | 'icon_kind' | 'icon_value' | 'accent_color'
  >
  size?: 'sm' | 'md' | 'lg'
}) {
  const [imgFailed, setImgFailed] = useState(false)
  const accent = item.accent_color?.trim() || fallbackAccent(item.title || item.target)

  const imageSrc = (() => {
    if (item.icon_kind === 'image' && item.icon_value.trim()) {
      const raw = item.icon_value.trim()
      return raw.startsWith('/api/') ? appendActiveDeviceToken(apiUrl(raw)) : raw
    }
    if (
      (item.icon_kind === 'auto' || item.icon_kind === 'favicon') &&
      item.kind === 'web'
    ) {
      const candidate = item.target.trim() || item.lan_url.trim()
      return appFaviconUrl(candidate)
    }
    return ''
  })()

  useEffect(() => {
    setImgFailed(false)
  }, [imageSrc])

  const boxClass =
    size === 'sm'
      ? 'size-7 rounded-lg text-[12px]'
      : size === 'lg'
        ? 'size-12 rounded-2xl text-[18px]'
        : 'size-10 rounded-xl text-[15px]'

  const iconPx = size === 'sm' ? 14 : size === 'lg' ? 22 : 18

  // 1. Direct data URL / image or proxied favicon / bundled app SVG icon
  if (imageSrc && !imgFailed) {
    const isFullBleedAppIcon =
      imageSrc.includes('/api/apps/store/icon/') ||
      imageSrc.includes('/api/apps/workbench/') ||
      imageSrc.startsWith('data:image/svg+xml')
    const isDataImg = imageSrc.startsWith('data:image/')
    if (isFullBleedAppIcon) {
      return (
        <div
          className={`relative flex shrink-0 items-center justify-center overflow-hidden shadow-xs ring-1 ring-black/10 dark:ring-white/12 ${boxClass}`}
        >
          <img
            src={imageSrc}
            alt=""
            loading="lazy"
            draggable={false}
            onError={() => setImgFailed(true)}
            className="size-full object-cover"
          />
        </div>
      )
    }
    return (
      <div
        className={`relative flex shrink-0 items-center justify-center overflow-hidden border shadow-xs ${boxClass} ${
          isDataImg
            ? 'border-border/60 bg-background/70'
            : 'border-border/70 bg-white/95 dark:border-white/15 dark:bg-zinc-100/92'
        }`}
      >
        <img
          src={imageSrc}
          alt=""
          loading="lazy"
          draggable={false}
          onError={() => setImgFailed(true)}
          className={
            isDataImg
              ? 'size-[82%] object-contain'
              : size === 'lg'
                ? 'size-7 object-contain'
                : size === 'sm'
                  ? 'size-4 object-contain'
                  : 'size-5 object-contain'
          }
        />
      </div>
    )
  }

  // 2. Explicit text / emoji badge
  if (item.icon_kind === 'text' && item.icon_value.trim()) {
    return (
      <div
        className={`flex shrink-0 items-center justify-center border font-semibold tracking-tight select-none ${boxClass}`}
        style={{
          backgroundColor: `${accent}1c`,
          borderColor: `${accent}38`,
          color: accent,
        }}
      >
        {item.icon_value.trim().slice(0, 2)}
      </div>
    )
  }

  // 3. Explicit Lucide icon or smart kind-based fallback
  const lucideKey =
    item.icon_kind === 'lucide' && item.icon_value.trim()
      ? item.icon_value.trim()
      : item.icon_value.trim() && LUCIDE_ICON_MAP[item.icon_value.trim()]
        ? item.icon_value.trim()
        : item.kind === 'local'
          ? 'app-window'
          : item.kind === 'agent'
            ? 'bot'
            : item.kind === 'route'
              ? 'layout-grid'
              : ''

  const LucideComp = lucideKey ? LUCIDE_ICON_MAP[lucideKey] : undefined
  if (LucideComp) {
    return (
      <div
        className={`flex shrink-0 items-center justify-center shadow-xs ring-1 ring-black/10 dark:ring-white/12 ${boxClass}`}
        style={{
          background: `linear-gradient(135deg, ${accent}, color-mix(in srgb, ${accent} 72%, #000000))`,
          color: '#ffffff',
        }}
      >
        <LucideComp size={iconPx} strokeWidth={2} />
      </div>
    )
  }

  // 4. Clean monogram fallback (e.g. favicon unreachable)
  const initial = (item.title.trim() || 'A').slice(0, 1).toUpperCase()
  return (
    <div
      className={`flex shrink-0 items-center justify-center font-semibold shadow-xs ring-1 ring-black/10 select-none dark:ring-white/12 ${boxClass}`}
      style={{
        background: `linear-gradient(135deg, ${accent}, color-mix(in srgb, ${accent} 72%, #000000))`,
        color: '#ffffff',
      }}
    >
      {initial}
    </div>
  )
}
