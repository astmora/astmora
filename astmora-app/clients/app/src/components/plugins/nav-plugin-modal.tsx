import { Select } from '@/components/ui/select'
import { useMutation, useQueryClient } from '@tanstack/react-query'
import {
  AppWindow,
  ChevronDown,
  ChevronRight,
  Code2,
  Compass,
  ExternalLink,
  FileUp,
  Globe,
  PanelLeft,
  ShieldCheck,
  Sparkles,
  X,
} from 'lucide-react'
import { useEffect, useRef, useState, type ChangeEvent, type FormEvent } from 'react'

import { ACCENT_SWATCHES, normalizeWebUrl } from '@/components/apps/api'
import { AppTileIcon, LUCIDE_ICON_MAP, PICKABLE_LUCIDE_ICONS } from '@/components/apps/app-icon'
import { WORKBENCH_APPS_QUERY_KEY, upsertWorkbenchApp } from '@/components/apps/workbench-api'
import { fetchPluginDetail, type PluginRecord } from '@/components/plugins/api'
import { CANONICAL_CATEGORIES, normalizeCategorySlug } from '@/lib/categories'
import {
  PLUGIN_BRIDGE_SCOPES,
  STARTER_HTML_PLUGIN_TEMPLATE,
  type PluginBridgeScope,
} from '@/lib/plugin-html-bridge'
import { inferPluginIconSpec, isSafeHttpUrl, suggestPluginSlug } from '@/lib/sidebar-nav'

type IconPickMode = 'auto' | 'lucide' | 'text' | 'image'
type NavPluginMode = 'url' | 'html'

export function NavPluginModal({
  open,
  editingPlugin = null,
  defaultMode = 'html',
  onClose,
  onCreated,
  onSaved,
}: {
  open: boolean
  editingPlugin?: PluginRecord | null
  defaultMode?: NavPluginMode
  onClose: () => void
  onCreated?: (plugin: PluginRecord) => void
  onSaved?: (plugin: PluginRecord) => void
}) {
  const queryClient = useQueryClient()
  const isEditing = Boolean(editingPlugin)
  const fileInputRef = useRef<HTMLInputElement | null>(null)

  const [pluginMode, setPluginMode] = useState<NavPluginMode>('url')
  const [name, setName] = useState('')
  const [pluginId, setPluginId] = useState('')
  const [idTouched, setIdTouched] = useState(false)
  const [url, setUrl] = useState('')
  const [lanUrl, setLanUrl] = useState('')
  const [htmlEntry, setHtmlEntry] = useState('ui/index.html')
  const [htmlBody, setHtmlBody] = useState('')
  const [bridgeScopes, setBridgeScopes] = useState<PluginBridgeScope[]>(['storage', 'agents:read'])
  const [description, setDescription] = useState('')
  const [category, setCategory] = useState('operations')
  const [iconMode, setIconMode] = useState<IconPickMode>('auto')
  const [iconValue, setIconValue] = useState('')
  const [accentColor, setAccentColor] = useState('#3370ff')
  const [openMode, setOpenMode] = useState<'embed' | 'external'>('embed')
  const [showInSidebar, setShowInSidebar] = useState(true)
  const [appChrome, setAppChrome] = useState(true)
  const [showAdvancedSkill, setShowAdvancedSkill] = useState(false)
  const [skillTools, setSkillTools] = useState('')
  const [skillBody, setSkillBody] = useState('')
  const [loadingSkillBody, setLoadingSkillBody] = useState(false)
  const [error, setError] = useState('')

  useEffect(() => {
    if (!open) return
    setError('')
    setLoadingSkillBody(false)

    if (editingPlugin) {
      const { manifest, status } = editingPlugin
      const nav = status.nav_entry
      const isHtmlPlugin = Boolean(manifest.has_bundled_ui || nav?.html_entry)
      const rawNavIcon = nav?.icon ?? ''
      const inferred = inferPluginIconSpec(rawNavIcon)
      const nextIconMode: IconPickMode =
        inferred.iconKind === 'lucide'
          ? 'lucide'
          : inferred.iconKind === 'text'
            ? 'text'
            : inferred.iconKind === 'image'
              ? 'image'
              : 'auto'

      setPluginMode(isHtmlPlugin ? 'html' : 'url')
      setName(nav?.title?.trim() || manifest.name || manifest.id)
      setPluginId(manifest.id)
      setIdTouched(true)
      setUrl(nav?.url ?? String(status.config_values.nav_url ?? ''))
      setLanUrl(nav?.lan_url ?? String(status.config_values.nav_lan_url ?? ''))
      setHtmlEntry(nav?.html_entry || 'ui/index.html')
      setHtmlBody(editingPlugin.html_body ?? '')
      const scopes = (nav?.bridge_scopes ?? ['storage']).filter((s): s is PluginBridgeScope =>
        PLUGIN_BRIDGE_SCOPES.some((item) => item.id === s),
      )
      setBridgeScopes(scopes.length > 0 ? scopes : ['storage'])
      setDescription(manifest.description ?? '')
      setCategory(normalizeCategorySlug(manifest.category) || 'operations')
      setIconMode(nextIconMode)
      setIconValue(nextIconMode === 'auto' ? '' : inferred.iconValue)
      setAccentColor(nav?.accent_color?.trim() || '#3370ff')
      setOpenMode(isHtmlPlugin ? 'embed' : nav?.open_mode === 'external' ? 'external' : 'embed')
      setShowInSidebar(nav ? nav.show_in_sidebar : true)
      setAppChrome(nav ? nav.app_chrome : true)

      const existingTools = manifest.tools ?? []
      setSkillTools(existingTools.join(', '))
      const initialBody = editingPlugin.skill_body ?? ''
      setSkillBody(initialBody)
      const hasSkill = Boolean(manifest.has_skill_doc || existingTools.length > 0 || initialBody.trim())
      setShowAdvancedSkill(hasSkill)

      const needsSkillFetch = manifest.has_skill_doc && !initialBody
      const needsHtmlFetch = isHtmlPlugin && !editingPlugin.html_body
      if (needsSkillFetch || needsHtmlFetch) {
        let cancelled = false
        setLoadingSkillBody(true)
        void fetchPluginDetail(manifest.id)
          .then((detail) => {
            if (!cancelled) {
              if (needsSkillFetch) setSkillBody(detail.skill_body ?? '')
              if (needsHtmlFetch) setHtmlBody(detail.html_body ?? '')
            }
          })
          .catch(() => {})
          .finally(() => {
            if (!cancelled) setLoadingSkillBody(false)
          })
        return () => {
          cancelled = true
        }
      }
      return
    }

    setPluginMode(defaultMode)
    setName('')
    setPluginId('')
    setIdTouched(false)
    setUrl('')
    setLanUrl('')
    setHtmlEntry('ui/index.html')
    setHtmlBody('')
    setBridgeScopes(['storage', 'agents:read'])
    setDescription('')
    setCategory('operations')
    setIconMode('auto')
    setIconValue('')
    setAccentColor('#3370ff')
    setOpenMode('embed')
    setShowInSidebar(true)
    setAppChrome(true)
    setShowAdvancedSkill(false)
    setSkillTools('')
    setSkillBody('')
  }, [defaultMode, editingPlugin, open])

  useEffect(() => {
    if (!open || isEditing || idTouched) return
    if (!name.trim() && !url.trim()) {
      setPluginId('')
      return
    }
    setPluginId(suggestPluginSlug(name, pluginMode === 'url' ? url : ''))
  }, [idTouched, isEditing, name, open, pluginMode, url])

  const toggleScope = (scope: PluginBridgeScope) => {
    setBridgeScopes((prev) =>
      prev.includes(scope) ? prev.filter((item) => item !== scope) : [...prev, scope],
    )
  }

  const handleImportHtmlFile = (e: ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0]
    e.target.value = ''
    if (!file) return
    if (file.size > 1024 * 1024) {
      setError('导入的 HTML 文件超过 1 MB 上限')
      return
    }
    const reader = new FileReader()
    reader.onload = () => {
      if (typeof reader.result === 'string') {
        setHtmlBody(reader.result)
        setError('')
        if (!name.trim()) {
          setName(file.name.replace(/\.(?:html|htm)$/i, ''))
        }
      }
    }
    reader.readAsText(file)
  }

  const saveMutation = useMutation({
    mutationFn: async () => {
      const cleanName = name.trim()
      if (!cleanName) {
        throw new Error('请填写应用名称')
      }

      const resolvedIcon = iconMode === 'auto' ? undefined : iconValue.trim() || undefined

      // Preserve any extra non-nav config_schema fields when editing an existing plugin
      const preservedSchema = (editingPlugin?.manifest.config_schema ?? []).filter(
        (field) =>
          ![
            'nav_url',
            'nav_lan_url',
            'nav_title',
            'nav_icon',
            'nav_show_in_sidebar',
            'nav_open_mode',
            'nav_app_chrome',
          ].includes(field.key),
      )

      if (pluginMode === 'html') {
        const trimmedHtml = htmlBody.trim()
        if (!trimmedHtml) {
          throw new Error('请填写 HTML 页面代码或导入 .html 文件')
        }
        const cleanId = isEditing
          ? editingPlugin!.manifest.id
          : (pluginId.trim() || suggestPluginSlug(cleanName)).toLowerCase()
        const scopes = bridgeScopes.length > 0 ? bridgeScopes : (['storage'] as PluginBridgeScope[])
        return upsertWorkbenchApp({
          id: cleanId,
          name: cleanName,
          version: editingPlugin?.manifest.version,
          kind: 'app',
          category,
          icon: resolvedIcon,
          description: description.trim() || `自定义交互工作台应用：${cleanName}`,
          tools: skillTools
            .split(',')
            .map((s) => s.trim())
            .filter(Boolean),
          body: skillBody.trim(),
          html_body: htmlBody,
          ...(preservedSchema.length > 0 ? { config_schema: preservedSchema } : {}),
          nav_entry: {
            url: '',
            html_entry: htmlEntry || 'ui/index.html',
            bridge_scopes: scopes,
            title: cleanName,
            ...(resolvedIcon ? { icon: resolvedIcon } : {}),
            open_mode: 'embed',
            show_in_sidebar: showInSidebar,
            app_chrome: appChrome,
            accent_color: accentColor,
          },
        })
      }

      const normalizedUrl = normalizeWebUrl(url.trim())
      if (!isSafeHttpUrl(normalizedUrl)) {
        throw new Error('请填写有效的 http:// 或 https:// 外部链接地址')
      }
      const rawLan = lanUrl.trim()
      const normalizedLan = rawLan ? normalizeWebUrl(rawLan) : ''
      if (normalizedLan && !isSafeHttpUrl(normalizedLan)) {
        throw new Error('内网直连地址格式无效，须为 http:// 或 https://')
      }
      const cleanId = isEditing
        ? editingPlugin!.manifest.id
        : (pluginId.trim() || suggestPluginSlug(cleanName, normalizedUrl)).toLowerCase()

      return upsertWorkbenchApp({
        id: cleanId,
        name: cleanName,
        version: editingPlugin?.manifest.version,
        kind: 'app',
        category,
        icon: resolvedIcon,
        description:
          description.trim() || `嵌入工作台的外部应用：${normalizedUrl}`,
        tools: skillTools
          .split(',')
          .map((s) => s.trim())
          .filter(Boolean),
        body: skillBody.trim(),
        ...(preservedSchema.length > 0 ? { config_schema: preservedSchema } : {}),
        nav_entry: {
          url: normalizedUrl,
          ...(normalizedLan ? { lan_url: normalizedLan } : {}),
          title: cleanName,
          ...(resolvedIcon ? { icon: resolvedIcon } : {}),
          open_mode: openMode,
          show_in_sidebar: showInSidebar,
          app_chrome: appChrome,
          accent_color: accentColor,
        },
      })
    },
    onSuccess: async (res) => {
      const saved = res.app
      setError('')
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: WORKBENCH_APPS_QUERY_KEY }),
        queryClient.invalidateQueries({ queryKey: ['plugins'] }),
        queryClient.invalidateQueries({ queryKey: ['plugin-detail', saved.manifest.id] }),
        queryClient.invalidateQueries({ queryKey: ['plugin-ui-bundle', saved.manifest.id] }),
        queryClient.invalidateQueries({ queryKey: ['capability-catalog'] }),
      ])
      if (isEditing) {
        onSaved?.(saved)
      } else {
        onCreated?.(saved)
        onSaved?.(saved)
      }
    },
    onError: (err: Error) => {
      setError(err.message)
    },
  })

  if (!open) return null

  const previewUrl = url.trim() ? normalizeWebUrl(url.trim()) : ''
  const previewIconKind =
    iconMode === 'auto' ? 'auto' : iconMode === 'lucide' ? 'lucide' : iconMode === 'text' ? 'text' : 'image'

  const handleSubmit = (e: FormEvent) => {
    e.preventDefault()
    saveMutation.mutate()
  }

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-4 backdrop-blur-[2px]"
      onClick={onClose}
    >
      <form
        className="flex max-h-[88vh] w-full max-w-xl flex-col overflow-hidden rounded-xl border border-border bg-background shadow-2xl"
        onClick={(e) => e.stopPropagation()}
        onSubmit={handleSubmit}
      >
        <div className="flex shrink-0 items-center justify-between border-b border-border px-5 py-3.5">
          <div className="flex items-center gap-2">
            <AppTileIcon
              size="sm"
              item={{
                title: name || '导航',
                kind: 'web',
                target: previewUrl,
                lan_url: lanUrl.trim(),
                icon_kind: previewIconKind,
                icon_value: iconMode === 'auto' ? '' : iconValue.trim(),
                accent_color: accentColor,
              }}
            />
            <div>
              <h2 className="text-sm font-medium text-foreground">
                {isEditing ? '编辑工作台应用' : '新建自定义工作台应用'}
              </h2>
              <p className="text-[11px] text-muted-foreground">
                {isEditing
                  ? '修改应用名称、页面源码或链接、图标与侧栏配置，保存后立即同步'
                  : '编写或导入本地 HTML 交互应用并挂载到工作台与侧边栏（纯网址建议直接在「应用 → 网页书签」固定）'}
              </p>
            </div>
          </div>
          <button
            type="button"
            aria-label="关闭"
            onClick={onClose}
            className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-muted"
          >
            <X size={15} />
          </button>
        </div>

        <div className="min-h-0 flex-1 space-y-3.5 overflow-y-auto px-5 py-4">
          {/* App Mode Toggle */}
          <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border/80 bg-muted/20 px-3 py-2">
            <span className="text-xs font-medium text-foreground">应用界面形式</span>
            <div className="inline-flex rounded-md border border-border bg-background p-0.5 text-[11px]">
              <button
                type="button"
                onClick={() => setPluginMode('html')}
                className={`inline-flex items-center gap-1 rounded px-2.5 py-1 transition-colors ${
                  pluginMode === 'html'
                    ? 'bg-accent font-medium text-foreground'
                    : 'text-muted-foreground hover:text-foreground'
                }`}
              >
                <Code2 size={11} />
                <span>本地 HTML 应用</span>
              </button>
              <button
                type="button"
                onClick={() => setPluginMode('url')}
                className={`inline-flex items-center gap-1 rounded px-2.5 py-1 transition-colors ${
                  pluginMode === 'url'
                    ? 'bg-accent font-medium text-foreground'
                    : 'text-muted-foreground hover:text-foreground'
                }`}
              >
                <Globe size={11} />
                <span>外部链接应用</span>
              </button>
            </div>
          </div>

          {/* Core Name & URL (or Category in HTML mode) */}
          <div className="grid gap-3 sm:grid-cols-2">
            <label className="block text-xs text-muted-foreground">
              应用名称 *
              <input
                autoFocus
                required
                value={name}
                onChange={(e) => setName(e.target.value)}
                placeholder={pluginMode === 'html' ? '例如：我的项目看板、日报统计' : '例如：Grafana 监控、禅道、Notion'}
                className="mt-1 h-8.5 w-full rounded-lg border border-border bg-card px-2.5 text-xs text-foreground outline-none focus:border-border-accent"
              />
            </label>
            {pluginMode === 'url' ? (
              <label className="block text-xs text-muted-foreground">
                外部链接地址 *
                <input
                  required
                  value={url}
                  onChange={(e) => setUrl(e.target.value)}
                  placeholder="https://example.com"
                  spellCheck={false}
                  className="mt-1 h-8.5 w-full rounded-lg border border-border bg-card px-2.5 font-mono text-xs text-foreground outline-none focus:border-border-accent"
                />
              </label>
            ) : (
              <label className="block text-xs text-muted-foreground">
                所属领域
                <Select value={category}
                onChange={(e) => setCategory(e.target.value)}
                className="mt-1 h-8.5 w-full rounded-lg border border-border bg-card px-2 text-xs text-foreground outline-none focus:border-border-accent">{CANONICAL_CATEGORIES.map((c) => (
                  <option key={c.slug} value={c.slug}>
                    {c.label}
                  </option>
                ))}</Select>
              </label>
            )}
          </div>

          {pluginMode === 'url' && (
            <div className="grid gap-3 sm:grid-cols-3">
              <label className="block text-xs text-muted-foreground sm:col-span-2">
                内网直连地址（可选）
                <input
                  value={lanUrl}
                  onChange={(e) => setLanUrl(e.target.value)}
                  placeholder="http://192.168.1.10:3000（局域网自动优先）"
                  spellCheck={false}
                  className="mt-1 h-8 w-full rounded-lg border border-border bg-card px-2.5 font-mono text-xs text-foreground outline-none focus:border-border-accent"
                />
              </label>
              <label className="block text-xs text-muted-foreground">
                所属领域
                <Select value={category}
                onChange={(e) => setCategory(e.target.value)}
                className="mt-1 h-8 w-full rounded-lg border border-border bg-card px-2 text-xs text-foreground outline-none focus:border-border-accent">{CANONICAL_CATEGORIES.map((c) => (
                  <option key={c.slug} value={c.slug}>
                    {c.label}
                  </option>
                ))}</Select>
              </label>
            </div>
          )}

          {pluginMode === 'html' && (
            <div className="space-y-3 rounded-lg border border-border/80 bg-muted/15 p-3">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="inline-flex items-center gap-1.5 text-xs font-medium text-foreground">
                  <Code2 size={13} className="text-muted-foreground" />
                  <span>HTML 源码（{htmlEntry}）</span>
                </span>
                <div className="flex flex-wrap items-center gap-1.5">
                  <input
                    ref={fileInputRef}
                    type="file"
                    accept=".html,.htm,text/html"
                    onChange={handleImportHtmlFile}
                    className="hidden"
                  />
                  <button
                    type="button"
                    onClick={() => fileInputRef.current?.click()}
                    className="inline-flex h-6.5 items-center gap-1 rounded border border-border bg-background px-2 text-[11px] text-foreground hover:bg-muted"
                  >
                    <FileUp size={11} />
                    <span>导入 .html</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => setHtmlBody(STARTER_HTML_PLUGIN_TEMPLATE)}
                    className="inline-flex h-6.5 items-center gap-1 rounded border border-border bg-background px-2 text-[11px] text-foreground hover:bg-muted"
                  >
                    <Sparkles size={11} />
                    <span>载入示例模板</span>
                  </button>
                </div>
              </div>
              <textarea
                rows={8}
                value={htmlBody}
                disabled={loadingSkillBody}
                onChange={(e) => setHtmlBody(e.target.value)}
                placeholder={
                  loadingSkillBody
                    ? '正在加载现有 HTML 源码…'
                    : '粘贴完整 HTML 页面，可使用 window.astmora.storage / queues / agents 与 var(--astmora-*) 主题变量…'
                }
                spellCheck={false}
                className="w-full rounded-md border border-border bg-code-bg p-2.5 font-mono text-[11.5px] leading-relaxed text-foreground outline-none focus:border-border-accent disabled:opacity-60"
              />
              <div className="space-y-1.5">
                <div className="flex items-center gap-1.5 text-[11.5px] font-medium text-foreground">
                  <ShieldCheck size={12.5} className="text-emerald-600 dark:text-emerald-400" />
                  <span>沙箱桥接权限（window.astmora）</span>
                </div>
                <div className="grid gap-1.5 sm:grid-cols-2">
                  {PLUGIN_BRIDGE_SCOPES.map((scope) => {
                    const checked = bridgeScopes.includes(scope.id)
                    return (
                      <label
                        key={scope.id}
                        title={scope.description}
                        className="flex cursor-pointer items-start gap-2 rounded-md border border-border/70 bg-background/70 px-2.5 py-1.5 text-[11px]"
                      >
                        <input
                          type="checkbox"
                          checked={checked}
                          onChange={() => toggleScope(scope.id)}
                          className="mt-0.5 size-3.5 accent-foreground"
                        />
                        <span className="min-w-0">
                          <span className="block font-medium text-foreground">{scope.label}</span>
                          <span className="block truncate text-[10px] text-muted-foreground">
                            {scope.id}
                          </span>
                        </span>
                      </label>
                    )
                  })}
                </div>
              </div>
            </div>
          )}

          <div className="grid gap-3 sm:grid-cols-2">
            <label className="block text-xs text-muted-foreground">
              插件 ID {isEditing ? '（只读）' : '*'}
              <input
                required
                readOnly={isEditing}
                value={pluginId}
                onChange={(e) => {
                  if (isEditing) return
                  setIdTouched(true)
                  setPluginId(e.target.value)
                }}
                placeholder="grafana-panel"
                spellCheck={false}
                className={`mt-1 h-8 w-full rounded-lg border border-border px-2.5 font-mono text-xs outline-none ${
                  isEditing
                    ? 'cursor-not-allowed bg-muted/50 text-muted-foreground'
                    : 'bg-card text-foreground focus:border-border-accent'
                }`}
              />
            </label>
            <label className="block text-xs text-muted-foreground">
              简短说明（可选）
              <input
                value={description}
                onChange={(e) => setDescription(e.target.value)}
                placeholder="悬停提示与插件列表说明"
                className="mt-1 h-8 w-full rounded-lg border border-border bg-card px-2.5 text-xs text-foreground outline-none focus:border-border-accent"
              />
            </label>
          </div>

          {/* Display & Behavior */}
          <div className="space-y-2.5 rounded-lg border border-border/80 bg-muted/20 p-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="text-xs font-medium text-foreground">打开方式与外观</span>
              {pluginMode === 'url' ? (
                <div className="inline-flex rounded-md border border-border bg-background p-0.5 text-[11px]">
                  <button
                    type="button"
                    onClick={() => setOpenMode('embed')}
                    className={`inline-flex items-center gap-1 rounded px-2 py-0.5 transition-colors ${
                      openMode === 'embed'
                        ? 'bg-accent font-medium text-foreground'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    <Compass size={11} />
                    <span>工作台内嵌应用</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => setOpenMode('external')}
                    className={`inline-flex items-center gap-1 rounded px-2 py-0.5 transition-colors ${
                      openMode === 'external'
                        ? 'bg-accent font-medium text-foreground'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    <ExternalLink size={11} />
                    <span>外部浏览器</span>
                  </button>
                </div>
              ) : (
                <span className="rounded bg-emerald-500/12 px-2 py-0.5 text-[11px] font-medium text-emerald-700 dark:text-emerald-300">
                  工作台隔离沙箱内嵌
                </span>
              )}
            </div>

            <div className="grid gap-2 sm:grid-cols-2">
              <label className="flex cursor-pointer items-center justify-between rounded-md border border-border/70 bg-background/70 px-2.5 py-2 text-xs text-foreground">
                <span className="inline-flex items-center gap-1.5">
                  <PanelLeft size={13} className="text-muted-foreground" />
                  <span>显示在左侧导航栏</span>
                </span>
                <input
                  type="checkbox"
                  checked={showInSidebar}
                  onChange={(e) => setShowInSidebar(e.target.checked)}
                  className="size-3.5 accent-foreground"
                />
              </label>

              {(pluginMode === 'html' || openMode === 'embed') && (
                <label className="flex cursor-pointer items-center justify-between rounded-md border border-border/70 bg-background/70 px-2.5 py-2 text-xs text-foreground">
                  <span className="inline-flex items-center gap-1.5">
                    <AppWindow size={13} className="text-muted-foreground" />
                    <span>纯净应用模式</span>
                  </span>
                  <input
                    type="checkbox"
                    checked={appChrome}
                    onChange={(e) => setAppChrome(e.target.checked)}
                    className="size-3.5 accent-foreground"
                  />
                </label>
              )}
            </div>
          </div>

          {/* Icon Picker */}
          <div className="space-y-2.5 rounded-lg border border-border/80 bg-muted/15 p-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="inline-flex items-center gap-1.5 text-xs font-medium text-foreground">
                <Globe size={12.5} className="text-muted-foreground" />
                <span>导航栏图标</span>
              </span>
              <div className="inline-flex rounded-md border border-border bg-background p-0.5 text-[11px]">
                {(
                  [
                    { id: 'auto', label: '自动抓站徽' },
                    { id: 'lucide', label: '图标库' },
                    { id: 'text', label: '文字/Emoji' },
                    { id: 'image', label: '图片地址' },
                  ] as const
                ).map((opt) => (
                  <button
                    key={opt.id}
                    type="button"
                    onClick={() => {
                      setIconMode(opt.id)
                      if (opt.id === 'lucide' && !LUCIDE_ICON_MAP[iconValue]) {
                        setIconValue('globe')
                      }
                    }}
                    className={`rounded px-2 py-0.5 transition-colors ${
                      iconMode === opt.id
                        ? 'bg-accent font-medium text-foreground'
                        : 'text-muted-foreground hover:text-foreground'
                    }`}
                  >
                    {opt.label}
                  </button>
                ))}
              </div>
            </div>

            {iconMode === 'lucide' && (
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
                      className={`inline-flex size-7.5 items-center justify-center rounded-md border transition-colors ${
                        selected
                          ? 'border-foreground/50 bg-accent text-foreground'
                          : 'border-border/60 bg-background/70 text-muted-foreground hover:bg-accent/70 hover:text-foreground'
                      }`}
                    >
                      <Icon size={14} />
                    </button>
                  )
                })}
              </div>
            )}

            {iconMode === 'text' && (
              <input
                value={iconValue}
                onChange={(e) => setIconValue(e.target.value)}
                placeholder="输入 1~2 个字符或 Emoji（如：监、🚀、AI）"
                maxLength={4}
                className="h-8 w-full rounded-md border border-border bg-background px-2.5 text-xs text-foreground outline-none"
              />
            )}

            {iconMode === 'image' && (
              <input
                value={iconValue}
                onChange={(e) => setIconValue(e.target.value)}
                placeholder="https://example.com/icon.png 或 data:image/..."
                spellCheck={false}
                className="h-8 w-full rounded-md border border-border bg-background px-2.5 font-mono text-xs text-foreground outline-none"
              />
            )}

            <div className="flex flex-wrap items-center gap-1.5 pt-0.5">
              {ACCENT_SWATCHES.map((hex) => (
                <button
                  key={hex}
                  type="button"
                  aria-label={`配色 ${hex}`}
                  onClick={() => setAccentColor(hex)}
                  className={`size-4.5 rounded-full transition-transform ${
                    accentColor === hex
                      ? 'scale-110 ring-2 ring-foreground ring-offset-2 ring-offset-background'
                      : 'opacity-80 hover:opacity-100'
                  }`}
                  style={{ backgroundColor: hex }}
                />
              ))}
            </div>
          </div>

          {/* Optional AI Skill Extension */}
          <div className="rounded-lg border border-border/75 bg-card/40">
            <button
              type="button"
              onClick={() => setShowAdvancedSkill((v) => !v)}
              className="flex w-full items-center justify-between px-3 py-2 text-left text-xs text-muted-foreground hover:text-foreground"
            >
              <span>可选：同时附加 AI 技能指导（SKILL.md）与工具</span>
              {showAdvancedSkill ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
            </button>
            {showAdvancedSkill && (
              <div className="space-y-2.5 border-t border-border/70 px-3 py-3">
                <label className="block text-xs text-muted-foreground">
                  允许工具（逗号分隔，留空表示纯 UI 应用）
                  <input
                    value={skillTools}
                    onChange={(e) => setSkillTools(e.target.value)}
                    placeholder="例如 read, bash"
                    className="mt-1 h-8 w-full rounded-md border border-border bg-background px-2.5 font-mono text-xs text-foreground outline-none"
                  />
                </label>
                <label className="block text-xs text-muted-foreground">
                  SKILL.md 指导正文（留空则不注入智能体技能池）
                  <textarea
                    rows={4}
                    value={skillBody}
                    disabled={loadingSkillBody}
                    onChange={(e) => setSkillBody(e.target.value)}
                    placeholder={
                      loadingSkillBody
                        ? '正在加载现有 SKILL.md 内容…'
                        : '可选：说明智能体应如何配合此外部系统完成查询或操作…'
                    }
                    className="mt-1 w-full rounded-md border border-border bg-code-bg p-2 font-mono text-xs text-foreground outline-none disabled:opacity-60"
                  />
                </label>
              </div>
            )}
          </div>

          {error && (
            <p className="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive">
              {error}
            </p>
          )}
        </div>

        <div className="flex shrink-0 items-center justify-end gap-2 border-t border-border bg-muted/20 px-5 py-3">
          <button
            type="button"
            onClick={onClose}
            className="h-8 rounded-lg border border-border px-3 text-xs text-foreground hover:bg-muted"
          >
            取消
          </button>
          <button
            type="submit"
            disabled={
              saveMutation.isPending ||
              loadingSkillBody ||
              !name.trim() ||
              (pluginMode === 'url' ? !url.trim() : !htmlBody.trim())
            }
            className="h-8 rounded-lg bg-foreground px-3.5 text-xs font-medium text-background transition-opacity hover:opacity-90 disabled:opacity-50"
          >
            {saveMutation.isPending
              ? '保存中…'
              : isEditing
                ? '保存修改'
                : '创建并挂载到导航栏'}
          </button>
        </div>
      </form>
    </div>
  )
}
