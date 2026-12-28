import { Select } from '@/components/ui/select'
import { useQuery } from '@tanstack/react-query'
import {
  AppWindow,
  Bot,
  Compass,
  ExternalLink,
  Globe,
  LayoutGrid,
  Monitor,
  PanelLeft,
  Pin,
  Sparkles,
  Wifi,
} from 'lucide-react'
import { useEffect, useState, type FormEvent } from 'react'

import { listAgents } from '@/api'
import {
  ACCENT_SWATCHES,
  APP_PRESETS,
  type AppGroup,
  type AppIconKind,
  type AppItem,
  type AppKind,
  type AppOpenMode,
  type AppOsHint,
  type AppPreset,
  type UpsertAppItemInput,
} from '@/components/apps/api'
import { AppTileIcon, LUCIDE_ICON_MAP, PICKABLE_LUCIDE_ICONS } from '@/components/apps/app-icon'
import { Button } from '@/components/ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { displayName, sortAgents } from '@/people'

const WORKSPACE_ROUTES: Array<{ path: string; label: string; icon: string; color: string }> = [
  { path: '/tasks', label: '任务中心', icon: 'check-square', color: '#20744a' },
  { path: '/files', label: '文件工作区', icon: 'folder', color: '#0ea5e9' },
  { path: '/projects', label: '项目管理', icon: 'folder-kanban', color: '#8b5cf6' },
  { path: '/library', label: '资料库', icon: 'book-open', color: '#10b981' },
  { path: '/plugins', label: '能力中心', icon: 'sparkles', color: '#ec4899' },
  { path: '/triggers', label: '触发器', icon: 'zap', color: '#f59e0b' },
  { path: '/settings?tab=devices', label: '设备管理', icon: 'monitor-smartphone', color: '#14b8a6' },
  { path: '/credentials', label: '凭证管理', icon: 'shield', color: '#64748b' },
  { path: '/settings', label: '系统设置', icon: 'wrench', color: '#64748b' },
]

export function AppItemModal({
  open,
  onOpenChange,
  groups,
  defaultGroupId,
  defaultKind,
  defaultPinToSidebar = false,
  editingItem,
  onSubmit,
  onOpenLocalScanner,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  groups: AppGroup[]
  defaultGroupId?: string
  defaultKind?: AppKind
  defaultPinToSidebar?: boolean
  editingItem: AppItem | null
  onSubmit: (input: UpsertAppItemInput, editingId?: string) => Promise<void>
  onOpenLocalScanner?: () => void
}) {
  const [kind, setKind] = useState<AppKind>('web')
  const [groupId, setGroupId] = useState('')
  const [title, setTitle] = useState('')
  const [subtitle, setSubtitle] = useState('')
  const [target, setTarget] = useState('')
  const [lanUrl, setLanUrl] = useState('')
  const [openMode, setOpenMode] = useState<AppOpenMode>('embed')
  const [iconKind, setIconKind] = useState<AppIconKind>('auto')
  const [iconValue, setIconValue] = useState('')
  const [accentColor, setAccentColor] = useState('#3370ff')
  const [osHint, setOsHint] = useState<AppOsHint>('all')
  const [pinned, setPinned] = useState(false)
  const [pinToSidebar, setPinToSidebar] = useState(false)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState('')

  const agentsQuery = useQuery({
    queryKey: ['agents'],
    queryFn: listAgents,
    enabled: open && kind === 'agent',
    staleTime: 15_000,
  })
  const agents = sortAgents(agentsQuery.data ?? [])

  useEffect(() => {
    if (!open) return
    setError('')
    setSaving(false)
    if (editingItem) {
      setKind(editingItem.kind)
      setGroupId(editingItem.group_id)
      setTitle(editingItem.title)
      setSubtitle(editingItem.subtitle)
      setTarget(editingItem.target)
      setLanUrl(editingItem.lan_url)
      setOpenMode(editingItem.open_mode)
      setIconKind(editingItem.icon_kind)
      setIconValue(editingItem.icon_value)
      setAccentColor(editingItem.accent_color || '#3370ff')
      setOsHint(editingItem.os_hint || 'all')
      setPinned(editingItem.pinned)
      setPinToSidebar(Boolean(editingItem.pin_to_sidebar))
    } else {
      const initialKind = defaultKind ?? 'web'
      setKind(initialKind)
      setGroupId(defaultGroupId || groups[0]?.id || '')
      setTitle('')
      setSubtitle('')
      setTarget('')
      setLanUrl('')
      setOpenMode(initialKind === 'local' ? 'external' : 'embed')
      setIconKind('auto')
      setIconValue('')
      setAccentColor(initialKind === 'local' ? '#07c160' : '#3370ff')
      setOsHint('all')
      setPinned(false)
      setPinToSidebar(defaultPinToSidebar)
    }
  }, [defaultGroupId, defaultKind, defaultPinToSidebar, editingItem, groups, open])

  const applyPreset = (preset: AppPreset) => {
    setKind(preset.kind)
    setTitle(preset.title)
    setSubtitle(preset.subtitle)
    setTarget(preset.target)
    setLanUrl(preset.lan_url ?? '')
    setOpenMode(preset.open_mode)
    setIconKind(preset.icon_kind)
    setIconValue(preset.icon_value)
    setAccentColor(preset.accent_color)
    setError('')
  }

  const handleKindChange = (next: AppKind) => {
    setKind(next)
    if (next === 'local') {
      setOpenMode('external')
      if (iconKind === 'auto' || iconKind === 'favicon') {
        setIconKind('lucide')
        if (!iconValue) setIconValue('app-window')
      }
    } else if (next === 'web') {
      setOpenMode('embed')
      if (!iconValue) setIconKind('auto')
    } else if (next === 'route') {
      setOpenMode('embed')
      if (!target.startsWith('/')) {
        const first = WORKSPACE_ROUTES[0]
        setTarget(first.path)
        if (!title) setTitle(first.label)
        setIconKind('lucide')
        setIconValue(first.icon)
        setAccentColor(first.color)
      }
    } else if (next === 'agent') {
      setOpenMode('embed')
      setIconKind('lucide')
      if (!iconValue) setIconValue('bot')
    }
  }

  const handleSubmit = async (e: FormEvent) => {
    e.preventDefault()
    if (!title.trim()) {
      setError('请填写应用名称')
      return
    }
    if (!target.trim()) {
      setError(
        kind === 'web'
          ? '请填写网址（例如 https://github.com）'
          : kind === 'local'
            ? '请填写本机启动命令、.desktop 文件或协议地址（如 code）'
            : kind === 'route'
              ? '请选择工作台页面路径'
              : '请选择目标智能体',
      )
      return
    }
    setSaving(true)
    setError('')
    try {
      await onSubmit(
        {
          group_id: groupId || groups[0]?.id || '',
          title: title.trim(),
          subtitle: subtitle.trim(),
          kind,
          target: target.trim(),
          lan_url: kind === 'web' ? lanUrl.trim() : '',
          open_mode: kind === 'local' ? 'external' : openMode,
          icon_kind: iconKind,
          icon_value: iconValue.trim(),
          accent_color: accentColor,
          os_hint: osHint,
          pinned,
          pin_to_sidebar: pinToSidebar,
        },
        editingItem?.id,
      )
      onOpenChange(false)
    } catch (err) {
      setError(err instanceof Error ? err.message : '保存失败')
    } finally {
      setSaving(false)
    }
  }

  const previewItem = {
    title: title || '应用预览',
    kind,
    target,
    lan_url: lanUrl,
    icon_kind: iconKind,
    icon_value: iconValue,
    accent_color: accentColor,
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="flex max-h-[86vh] flex-col gap-0 overflow-hidden p-0 sm:max-w-[580px]">
        <DialogHeader className="shrink-0 border-b border-border/70 px-5 py-4">
          <DialogTitle className="flex items-center gap-2.5 text-[15px]">
            <AppTileIcon item={previewItem} size="sm" />
            <span>{editingItem ? '编辑应用' : '添加常用应用或网页'}</span>
          </DialogTitle>
          <DialogDescription className="text-[12.5px]">
            支持固定本机桌面软件（如 VS Code、终端）、常用网页/内网服务、以及 Astmora 内置模块。
          </DialogDescription>
        </DialogHeader>

        <form onSubmit={handleSubmit} className="flex min-h-0 flex-1 flex-col overflow-hidden">
          <div className="min-h-0 flex-1 space-y-3.5 overflow-y-auto px-5 py-4">
          {/* Quick Presets (Create mode only) */}
          {!editingItem && (
            <div className="space-y-1.5">
              <div className="flex items-center justify-between">
                <span className="text-[11.5px] font-medium text-muted-foreground">快捷模板</span>
                {onOpenLocalScanner && (
                  <button
                    type="button"
                    onClick={() => {
                      onOpenChange(false)
                      onOpenLocalScanner()
                    }}
                    className="inline-flex items-center gap-1 text-[11.5px] text-[var(--link)] hover:underline"
                  >
                    <Monitor size={12} />
                    直接扫描本机已装软件 →
                  </button>
                )}
              </div>
              <div className="flex flex-wrap gap-1.5">
                {APP_PRESETS.slice(0, 10).map((preset) => (
                  <button
                    key={preset.title}
                    type="button"
                    onClick={() => applyPreset(preset)}
                    className="inline-flex items-center gap-1.5 rounded-md border border-border/80 bg-muted/40 px-2 py-1 text-[11.5px] text-foreground/90 transition-colors hover:border-border-accent hover:bg-accent"
                  >
                    <span
                      className="size-2 rounded-full"
                      style={{ backgroundColor: preset.accent_color }}
                    />
                    <span>{preset.title}</span>
                  </button>
                ))}
              </div>
            </div>
          )}

          {/* App Kind Tabs */}
          <div className="grid grid-cols-4 gap-1.5 rounded-lg border border-border/80 bg-muted/35 p-1">
            {(
              [
                { id: 'web', label: '常用网页', icon: Globe },
                { id: 'local', label: '本机软件', icon: AppWindow },
                { id: 'route', label: '工作台页', icon: LayoutGrid },
                { id: 'agent', label: '智能体', icon: Bot },
              ] as const
            ).map((opt) => {
              const Icon = opt.icon
              const active = kind === opt.id
              return (
                <button
                  key={opt.id}
                  type="button"
                  onClick={() => handleKindChange(opt.id)}
                  className={`flex h-8 items-center justify-center gap-1.5 rounded-md text-[12px] font-medium transition-colors ${
                    active
                      ? 'bg-background text-foreground shadow-xs'
                      : 'text-muted-foreground hover:text-foreground'
                  }`}
                >
                  <Icon size={13} />
                  <span>{opt.label}</span>
                </button>
              )
            })}
          </div>

          {/* Core Info */}
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <div className="space-y-1.5">
              <label className="text-[12px] font-medium text-foreground/90">名称 *</label>
              <Input
                value={title}
                onChange={(e) => setTitle(e.target.value)}
                placeholder={kind === 'local' ? '例如：VS Code' : '例如：GitHub'}
                className="h-9 text-[13px]"
              />
            </div>
            <div className="space-y-1.5">
              <label className="text-[12px] font-medium text-foreground/90">所属分组</label>
              <Select value={groupId}
              onChange={(e) => setGroupId(e.target.value)}
              className="block h-9 w-full rounded-lg border border-border-accent/90 bg-card/85 px-2.5 text-[13px] text-foreground outline-none dark:bg-input/70">{groups.map((g) => (
                <option key={g.id} value={g.id}>
                  {g.name}
                </option>
              ))}</Select>
            </div>
          </div>

          <div className="space-y-1.5">
            <label className="text-[12px] font-medium text-foreground/90">简介 / 备注</label>
            <Input
              value={subtitle}
              onChange={(e) => setSubtitle(e.target.value)}
              placeholder="简短描述用途（可选）"
              className="h-9 text-[13px]"
            />
          </div>

          {/* Kind-specific Target */}
          {kind === 'web' && (
            <div className="space-y-3 rounded-lg border border-border/75 bg-muted/20 p-3">
              <div className="space-y-1.5">
                <label className="flex items-center gap-1.5 text-[12px] font-medium text-foreground/90">
                  <Globe size={13} className="text-muted-foreground" />
                  主网址 / 外网地址 *
                </label>
                <Input
                  value={target}
                  onChange={(e) => setTarget(e.target.value)}
                  placeholder="https://github.com/ 或 http://192.168.1.10:5000"
                  className="h-9 font-mono text-[12.5px]"
                />
              </div>

              <div className="space-y-1.5">
                <label className="flex items-center gap-1.5 text-[12px] font-medium text-foreground/90">
                  <Wifi size={13} className="text-emerald-500" />
                  局域网 / 内网地址（可选，Sun-Panel 风格双链）
                </label>
                <Input
                  value={lanUrl}
                  onChange={(e) => setLanUrl(e.target.value)}
                  placeholder="例如：http://192.168.1.10:5000（开启「内网」或本机访问时自动优先）"
                  className="h-9 font-mono text-[12.5px]"
                />
              </div>

              <div className="flex items-center justify-between gap-2 pt-0.5">
                <span className="text-[12px] text-muted-foreground">默认打开方式</span>
                <div className="inline-flex rounded-md border border-border bg-background p-0.5 text-[11.5px]">
                  <button
                    type="button"
                    onClick={() => setOpenMode('embed')}
                    className={`inline-flex items-center gap-1 rounded px-2.5 py-1 transition-colors ${
                      openMode === 'embed'
                        ? 'bg-accent font-medium text-foreground'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    <Compass size={12} />
                    工作台内嵌标签
                  </button>
                  <button
                    type="button"
                    onClick={() => setOpenMode('external')}
                    className={`inline-flex items-center gap-1 rounded px-2.5 py-1 transition-colors ${
                      openMode === 'external'
                        ? 'bg-accent font-medium text-foreground'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    <ExternalLink size={12} />
                    系统浏览器打开
                  </button>
                </div>
              </div>
            </div>
          )}

          {kind === 'local' && (
            <div className="space-y-3 rounded-lg border border-border/75 bg-muted/20 p-3">
              <div className="space-y-1.5">
                <label className="text-[12px] font-medium text-foreground/90">
                  启动目标（命令 / desktop 条目 / 协议）*
                </label>
                <Input
                  value={target}
                  onChange={(e) => setTarget(e.target.value)}
                  placeholder="例如：code、desktop:code.desktop 或 /usr/bin/code"
                  className="h-9 font-mono text-[12.5px]"
                />
                <p className="text-[11px] text-muted-foreground">
                  Linux 支持 `.desktop` 别名或 `desktop:xxx.desktop`；Windows/macOS 支持应用名、快捷方式路径或 `vscode://` 等协议。
                </p>
              </div>
              <div className="flex items-center justify-between gap-2">
                <span className="text-[12px] text-muted-foreground">适用平台标记</span>
                <div className="inline-flex rounded-md border border-border bg-background p-0.5 text-[11.5px]">
                  {(
                    [
                      { id: 'all', label: '全平台' },
                      { id: 'linux', label: 'Linux' },
                      { id: 'windows', label: 'Windows' },
                      { id: 'macos', label: 'macOS' },
                    ] as const
                  ).map((opt) => (
                    <button
                      key={opt.id}
                      type="button"
                      onClick={() => setOsHint(opt.id)}
                      className={`rounded px-2 py-1 transition-colors ${
                        osHint === opt.id
                          ? 'bg-accent font-medium text-foreground'
                          : 'text-muted-foreground hover:text-foreground'
                      }`}
                    >
                      {opt.label}
                    </button>
                  ))}
                </div>
              </div>
            </div>
          )}

          {kind === 'route' && (
            <div className="space-y-2 rounded-lg border border-border/75 bg-muted/20 p-3">
              <label className="text-[12px] font-medium text-foreground/90">选择工作台页面 *</label>
              <div className="grid grid-cols-2 gap-1.5 sm:grid-cols-4">
                {WORKSPACE_ROUTES.map((r) => (
                  <button
                    key={r.path}
                    type="button"
                    onClick={() => {
                      setTarget(r.path)
                      if (!title) setTitle(r.label)
                      setIconKind('lucide')
                      setIconValue(r.icon)
                      setAccentColor(r.color)
                    }}
                    className={`rounded-md border px-2 py-1.5 text-left text-[12px] transition-colors ${
                      target === r.path || (r.path === '/settings?tab=devices' && target === '/devices')
                        ? 'border-foreground/40 bg-accent font-medium text-foreground'
                        : 'border-border/70 bg-background/60 text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    {r.label}
                  </button>
                ))}
              </div>
            </div>
          )}

          {kind === 'agent' && (
            <div className="space-y-2 rounded-lg border border-border/75 bg-muted/20 p-3">
              <label className="text-[12px] font-medium text-foreground/90">选择目标智能体 *</label>
              <Select value={target}
              onChange={(e) => {
                const id = e.target.value
                setTarget(id)
                const matched = agents.find((a) => a.id === id)
                if (matched && !title) setTitle(displayName(matched))
              }}
              className="block h-9 w-full rounded-lg border border-border-accent/90 bg-card/85 px-2.5 text-[13px] text-foreground outline-none dark:bg-input/70"><option value="">请选择一个智能体…</option>
              {agents.map((a) => (
                <option key={a.id} value={a.id}>
                  {displayName(a)} ({a.id})
                </option>
              ))}</Select>
            </div>
          )}

          {/* Icon & Accent */}
          <div className="space-y-2.5 rounded-lg border border-border/75 bg-muted/15 p-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="text-[12px] font-medium text-foreground/90">图标与配色</span>
              <div className="inline-flex rounded-md border border-border bg-background p-0.5 text-[11px]">
                {(
                  [
                    ...(kind === 'web' ? [{ id: 'auto' as const, label: '自动图标' }] : []),
                    { id: 'lucide' as const, label: '图标库' },
                    { id: 'text' as const, label: '文字/Emoji' },
                    { id: 'image' as const, label: '图片地址' },
                  ] as const
                ).map((opt) => (
                  <button
                    key={opt.id}
                    type="button"
                    onClick={() => setIconKind(opt.id)}
                    className={`rounded px-2 py-0.5 transition-colors ${
                      iconKind === opt.id
                        ? 'bg-accent font-medium text-foreground'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    {opt.label}
                  </button>
                ))}
              </div>
            </div>

            {iconKind === 'lucide' && (
              <div className="flex flex-wrap gap-1.5">
                {PICKABLE_LUCIDE_ICONS.map((entry) => {
                  const Icon = LUCIDE_ICON_MAP[entry.id] ?? Sparkles
                  const selected = iconValue === entry.id
                  return (
                    <button
                      key={entry.id}
                      type="button"
                      title={entry.label}
                      onClick={() => setIconValue(entry.id)}
                      className={`inline-flex size-8 items-center justify-center rounded-md border transition-colors ${
                        selected
                          ? 'border-foreground/50 bg-accent text-foreground'
                          : 'border-border/60 bg-background/70 text-muted-foreground hover:bg-accent/70 hover:text-foreground'
                      }`}
                    >
                      <Icon size={15} />
                    </button>
                  )
                })}
              </div>
            )}

            {iconKind === 'text' && (
              <Input
                value={iconValue}
                onChange={(e) => setIconValue(e.target.value)}
                placeholder="输入 1~2 个字符或 Emoji（例如：微、🚀、AI）"
                maxLength={4}
                className="h-8 text-[12.5px]"
              />
            )}

            {iconKind === 'image' && (
              <Input
                value={iconValue}
                onChange={(e) => setIconValue(e.target.value)}
                placeholder="粘贴图片 URL 或 data:image/... 地址"
                className="h-8 font-mono text-[12px]"
              />
            )}

            <div className="flex flex-wrap items-center gap-1.5 pt-0.5">
              {ACCENT_SWATCHES.map((hex) => (
                <button
                  key={hex}
                  type="button"
                  onClick={() => setAccentColor(hex)}
                  aria-label={`配色 ${hex}`}
                  className={`size-5 rounded-full transition-transform ${
                    accentColor === hex
                      ? 'scale-110 ring-2 ring-foreground ring-offset-2 ring-offset-background'
                      : 'opacity-80 hover:opacity-100'
                  }`}
                  style={{ backgroundColor: hex }}
                />
              ))}
            </div>
          </div>

          {/* Pin Toggles */}
          <div className="space-y-2">
            <label className="flex cursor-pointer items-center justify-between rounded-lg border border-border/75 bg-muted/15 px-3 py-2">
              <span className="flex items-center gap-2 text-[12.5px] text-foreground/90">
                <Pin size={14} className="text-muted-foreground" />
                固定到顶部「置顶常用」快捷栏
              </span>
              <input
                type="checkbox"
                checked={pinned}
                onChange={(e) => setPinned(e.target.checked)}
                className="size-4 accent-[var(--brand)]"
              />
            </label>
            <label className="flex cursor-pointer items-center justify-between rounded-lg border border-border/75 bg-muted/15 px-3 py-2">
              <span className="flex items-center gap-2 text-[12.5px] text-foreground/90">
                <PanelLeft size={14} className="text-muted-foreground" />
                固定到左侧主导航栏（点击直接以嵌入式应用打开）
              </span>
              <input
                type="checkbox"
                checked={pinToSidebar}
                onChange={(e) => setPinToSidebar(e.target.checked)}
                className="size-4 accent-[var(--brand)]"
              />
            </label>
          </div>

          {error && <p className="text-[12px] text-destructive">{error}</p>}
          </div>

          <DialogFooter className="shrink-0 gap-2 border-t border-border/70 bg-muted/20 px-5 py-3">
            <Button type="button" variant="outline" size="sm" onClick={() => onOpenChange(false)}>
              取消
            </Button>
            <Button type="submit" size="sm" disabled={saving}>
              {saving ? '保存中…' : editingItem ? '保存修改' : '添加到应用'}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}
