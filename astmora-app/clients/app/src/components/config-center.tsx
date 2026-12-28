import { Select } from '@/components/ui/select'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import {
  AlertTriangle,
  Check,
  Copy,
  Download,
  FileText,
  KeyRound,
  Pencil,
  Plus,
  RotateCcw,
  Search,
  SlidersHorizontal,
  Trash2,
  Upload,
} from 'lucide-react'
import { useMemo, useState } from 'react'

import {
  deleteConfigItem,
  exportConfigSnapshot,
  importConfigDotenv,
  loadConfigCenter,
  upsertConfigItem,
  type ConfigItemView,
} from '@/api'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { SYSTEM_CAPABILITIES_QUERY_KEY } from '@/lib/system-capabilities'

const SOURCE_LABELS: Record<ConfigItemView['source'], { text: string; tone: string }> = {
  database: { text: '已保存', tone: 'bg-status-online/15 text-status-online' },
  env_override: { text: '外部 ENV 覆盖', tone: 'bg-amber-500/15 text-amber-500' },
  env_only: { text: '仅进程 ENV', tone: 'bg-sky-500/15 text-sky-500' },
  default: { text: '默认值', tone: 'bg-muted text-muted-foreground' },
  unset: { text: '未配置', tone: 'bg-muted text-muted-foreground' },
}

export function ConfigCenter() {
  const queryClient = useQueryClient()
  const configQuery = useQuery({
    queryKey: ['config-center'],
    queryFn: () => loadConfigCenter(),
    staleTime: 10_000,
  })

  const [activeCategory, setActiveCategory] = useState('all')
  const [search, setSearch] = useState('')
  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')

  // Add/Edit item modal
  const [editOpen, setEditOpen] = useState(false)
  const [editingBuiltin, setEditingBuiltin] = useState(false)
  const [editingExistingSecret, setEditingExistingSecret] = useState(false)
  const [formKey, setFormKey] = useState('')
  const [formValue, setFormValue] = useState('')
  const [formCategory, setFormCategory] = useState('custom')
  const [formDescription, setFormDescription] = useState('')
  const [formIsSecret, setFormIsSecret] = useState(false)
  const [formInjectEnv, setFormInjectEnv] = useState(true)
  const [formEnabled, setFormEnabled] = useState(true)

  // Dotenv import modal
  const [importOpen, setImportOpen] = useState(false)
  const [dotenvText, setDotenvText] = useState('')
  const [importOverwrite, setImportOverwrite] = useState(true)

  // Export modal
  const [exportOpen, setExportOpen] = useState(false)
  const [exportText, setExportText] = useState('')
  const [exportIncludeSecrets, setExportIncludeSecrets] = useState(false)
  const [copied, setCopied] = useState(false)

  const invalidate = async () => {
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: ['config-center'] }),
      queryClient.invalidateQueries({ queryKey: ['model-catalog'] }),
      queryClient.invalidateQueries({ queryKey: SYSTEM_CAPABILITIES_QUERY_KEY }),
    ])
  }

  const saveMutation = useMutation({
    mutationFn: upsertConfigItem,
    onSuccess: async (saved) => {
      setError('')
      setEditOpen(false)
      setNotice(
        saved.restartPending
          ? `${saved.key} 已保存并注入当前进程环境（该项为启动参数，重启后对初始化阶段完全生效）`
          : `${saved.key} 已保存${saved.activeInEnv ? '并注入进程环境变量' : ''}`,
      )
      await invalidate()
    },
    onError: (err: Error) => setError(err.message),
  })

  const deleteMutation = useMutation({
    mutationFn: deleteConfigItem,
    onSuccess: async (_, key) => {
      setError('')
      setNotice(`已清除 ${key} 的持久化配置`)
      await invalidate()
    },
    onError: (err: Error) => setError(err.message),
  })

  const importMutation = useMutation({
    mutationFn: importConfigDotenv,
    onSuccess: async (res) => {
      setError('')
      setImportOpen(false)
      setDotenvText('')
      const skippedHint = res.skipped.length > 0 ? `，跳过 ${res.skipped.length} 项` : ''
      setNotice(`已导入 ${res.imported} 条环境变量并注入当前进程${skippedHint}`)
      await invalidate()
    },
    onError: (err: Error) => setError(err.message),
  })

  function openNewItem() {
    setEditingBuiltin(false)
    setEditingExistingSecret(false)
    setFormKey('')
    setFormValue('')
    setFormCategory(activeCategory === 'all' ? 'custom' : activeCategory)
    setFormDescription('')
    setFormIsSecret(false)
    setFormInjectEnv(true)
    setFormEnabled(true)
    setError('')
    setEditOpen(true)
  }

  function openEditItem(item: ConfigItemView) {
    setEditingBuiltin(item.isBuiltin)
    setEditingExistingSecret(item.isSecret && item.hasValue)
    setFormKey(item.key)
    setFormValue(item.isSecret ? '' : item.hasValue ? item.value : '')
    setFormCategory(item.category)
    setFormDescription(item.description)
    setFormIsSecret(item.isSecret)
    setFormInjectEnv(item.injectEnv)
    setFormEnabled(item.enabled)
    setError('')
    setEditOpen(true)
  }

  async function openExport(includeSecrets: boolean) {
    setError('')
    setCopied(false)
    setExportIncludeSecrets(includeSecrets)
    try {
      const res = await exportConfigSnapshot(includeSecrets)
      setExportText(res.dotenv)
      setExportOpen(true)
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : '导出配置失败')
    }
  }

  const data = configQuery.data
  const categories = data?.categories ?? []
  const items = data?.items ?? []
  const summary = data?.summary

  const filteredItems = useMemo(() => {
    const q = search.trim().toLowerCase()
    return items.filter((item) => {
      if (activeCategory !== 'all' && item.category !== activeCategory) return false
      if (!q) return true
      return (
        item.key.toLowerCase().includes(q) ||
        item.label.toLowerCase().includes(q) ||
        item.description.toLowerCase().includes(q)
      )
    })
  }, [items, activeCategory, search])

  return (
    <section className="space-y-4" aria-label="系统配置中心">
      <div className="flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
        <div className="min-w-0 flex-1 space-y-1">
          <h2 className="inline-flex flex-wrap items-center gap-1.5 text-sm font-medium text-foreground">
            <SlidersHorizontal size={14} strokeWidth={1.7} className="text-muted-foreground" />
            <span>系统配置中心</span>
            {summary && (
              <span className="rounded bg-muted px-1.5 py-0.5 text-[10.5px] font-normal text-muted-foreground tabular-nums">
                {summary.configuredCount} / {summary.total} 已配置 · {summary.injectedCount} 已注入 ENV
              </span>
            )}
          </h2>
          <p className="text-xs leading-5 text-muted-foreground">
            统一管理服务端运行参数、代理、自定义环境变量与安全策略；持久化在共享 SQLite，服务启动时自动加载并注入进程环境变量。
          </p>
        </div>
        <div className="flex shrink-0 flex-wrap items-center gap-1.5">
          <button
            type="button"
            onClick={() => {
              setError('')
              setImportOpen(true)
            }}
            className="inline-flex h-7 items-center gap-1.5 rounded-md border border-border-accent px-2.5 text-xs text-foreground transition-colors hover:bg-muted"
          >
            <Upload size={12} strokeWidth={1.6} />
            <span>导入 .env</span>
          </button>
          <button
            type="button"
            onClick={() => void openExport(false)}
            className="inline-flex h-7 items-center gap-1.5 rounded-md border border-border-accent px-2.5 text-xs text-foreground transition-colors hover:bg-muted"
          >
            <Download size={12} strokeWidth={1.6} />
            <span>导出</span>
          </button>
          <button
            type="button"
            onClick={openNewItem}
            className="inline-flex h-7 items-center gap-1 rounded-md bg-foreground px-2.5 text-xs font-medium text-background transition-opacity hover:opacity-90"
          >
            <Plus size={12.5} strokeWidth={1.8} />
            <span>新增环境变量</span>
          </button>
        </div>
      </div>

      {summary && summary.restartPendingCount > 0 && (
        <div className="flex items-center gap-2 rounded-lg border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-xs text-foreground">
          <AlertTriangle size={13} className="shrink-0 text-amber-500" />
          <span>
            有 {summary.restartPendingCount} 项启动级配置被修改（已注入当前进程环境），重启服务端后将作用于初始化阶段。
          </span>
        </div>
      )}

      {notice && (
        <div className="flex items-center gap-2 rounded-lg border border-border bg-card px-3 py-2 text-xs text-foreground">
          <Check size={13} className="shrink-0 text-status-online" />
          <span>{notice}</span>
        </div>
      )}
      {error && <p className="text-xs text-destructive">{error}</p>}

      {/* Category tabs + search */}
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-1">
          <button
            type="button"
            onClick={() => setActiveCategory('all')}
            className={`h-7 rounded-md px-2.5 text-xs transition-colors ${
              activeCategory === 'all'
                ? 'bg-muted font-medium text-foreground'
                : 'text-muted-foreground hover:bg-muted/50 hover:text-foreground'
            }`}
          >
            全部 ({items.length})
          </button>
          {categories.map((cat) => {
            const count = items.filter((item) => item.category === cat.id).length
            return (
              <button
                key={cat.id}
                type="button"
                onClick={() => setActiveCategory(cat.id)}
                className={`h-7 rounded-md px-2.5 text-xs transition-colors ${
                  activeCategory === cat.id
                    ? 'bg-muted font-medium text-foreground'
                    : 'text-muted-foreground hover:bg-muted/50 hover:text-foreground'
                }`}
              >
                {cat.label} ({count})
              </button>
            )
          })}
        </div>
        <div className="relative w-full sm:w-56">
          <Search
            size={12.5}
            className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-muted-foreground"
          />
          <Input
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            placeholder="搜索 Key 或说明…"
            className="h-7 pl-7 text-xs"
          />
        </div>
      </div>

      {/* Config items table/card */}
      <div className="overflow-hidden rounded-lg border border-border bg-card">
        {configQuery.isLoading ? (
          <p className="px-3.5 py-6 text-xs text-muted-foreground">正在加载配置中心…</p>
        ) : filteredItems.length === 0 ? (
          <div className="px-3.5 py-6 text-center text-xs text-muted-foreground">
            没有匹配的配置项，可点击上方「新增环境变量」或「导入 .env」。
          </div>
        ) : (
          <ul className="divide-y divide-border">
            {filteredItems.map((item) => {
              const badge = SOURCE_LABELS[item.source]
              return (
                <li
                  key={item.key}
                  className="flex flex-col gap-2 px-3.5 py-2.5 transition-colors hover:bg-muted/35 sm:flex-row sm:items-center"
                >
                  <div className="min-w-0 flex-1 space-y-0.5">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <code className="font-mono text-xs font-medium text-foreground">
                        {item.key}
                      </code>
                      {item.label && item.label !== item.key && (
                        <span className="text-xs text-muted-foreground">· {item.label}</span>
                      )}
                      {item.isSecret && (
                        <span
                          title="敏感密钥（自动脱敏）"
                          className="inline-flex items-center gap-0.5 rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground"
                        >
                          <KeyRound size={9.5} />
                          密钥
                        </span>
                      )}
                      <span className={`rounded px-1.5 py-0.5 text-[10px] ${badge.tone}`}>
                        {badge.text}
                      </span>
                      {item.activeInEnv && item.injectEnv && (
                        <span className="rounded bg-emerald-500/12 px-1.5 py-0.5 text-[10px] text-emerald-500">
                          ENV 生效
                        </span>
                      )}
                      {!item.enabled && (
                        <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                          已停用
                        </span>
                      )}
                      {item.restartPending && (
                        <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] text-amber-500">
                          待重启
                        </span>
                      )}
                    </div>
                    {item.description && (
                      <p className="text-[11px] text-muted-foreground">{item.description}</p>
                    )}
                    <div className="flex flex-wrap items-center gap-2 pt-0.5 font-mono text-[11px]">
                      {item.hasValue ? (
                        <span className="max-w-full truncate text-foreground/90">{item.value}</span>
                      ) : item.defaultValue ? (
                        <span className="text-muted-foreground">默认: {item.defaultValue}</span>
                      ) : (
                        <span className="text-muted-foreground/60">（未设置）</span>
                      )}
                    </div>
                  </div>
                  <div className="flex shrink-0 items-center gap-1 self-end sm:self-center">
                    <button
                      type="button"
                      aria-label={`编辑 ${item.key}`}
                      onClick={() => openEditItem(item)}
                      className="inline-flex h-7 items-center gap-1 rounded-md border border-border px-2 text-[11px] text-foreground transition-colors hover:bg-muted"
                    >
                      <Pencil size={11} strokeWidth={1.6} />
                      <span>配置</span>
                    </button>
                    {item.source === 'database' && (
                      <button
                        type="button"
                        aria-label={item.isBuiltin ? `重置 ${item.key}` : `删除 ${item.key}`}
                        title={item.isBuiltin ? '清除持久化配置并恢复默认' : '删除自定义变量'}
                        disabled={deleteMutation.isPending}
                        onClick={() => deleteMutation.mutate(item.key)}
                        className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-destructive/10 hover:text-destructive disabled:opacity-40"
                      >
                        {item.isBuiltin ? (
                          <RotateCcw size={12} strokeWidth={1.6} />
                        ) : (
                          <Trash2 size={12} strokeWidth={1.6} />
                        )}
                      </button>
                    )}
                  </div>
                </li>
              )
            })}
          </ul>
        )}
      </div>

      {/* Edit / Add Config Dialog */}
      <Dialog open={editOpen} onOpenChange={setEditOpen}>
        <DialogContent className="sm:max-w-md">
          <DialogHeader>
            <DialogTitle>{editingBuiltin ? `配置 ${formKey}` : formKey ? `编辑 ${formKey}` : '新增环境变量'}</DialogTitle>
            <DialogDescription>
              保存后自动写入共享 SQLite；勾选「注入环境变量」后将同步写入当前进程并在每次重启时自动注入。
            </DialogDescription>
          </DialogHeader>
          <form
            className="space-y-3"
            onSubmit={(e) => {
              e.preventDefault()
              saveMutation.mutate({
                key: formKey.trim(),
                value: formValue,
                category: formCategory,
                description: formDescription.trim(),
                is_secret: formIsSecret,
                inject_env: formInjectEnv,
                enabled: formEnabled,
                preserve_secret_if_empty: editingExistingSecret,
              })
            }}
          >
            <div className="space-y-1">
              <label className="text-xs font-medium text-foreground">环境变量名 (Key)</label>
              <Input
                required
                disabled={editingBuiltin}
                value={formKey}
                onChange={(e) => setFormKey(e.target.value)}
                placeholder="例如 ARK_API_KEY 或 HTTPS_PROXY"
                className="font-mono text-xs"
              />
            </div>
            <div className="space-y-1">
              <label className="text-xs font-medium text-foreground">配置值 (Value)</label>
              <Input
                type={formIsSecret ? 'password' : 'text'}
                value={formValue}
                onChange={(e) => setFormValue(e.target.value)}
                placeholder={editingExistingSecret ? '已配置密钥，留空则保持原值不变' : '输入配置值'}
                className="font-mono text-xs"
              />
            </div>
            <div className="grid grid-cols-2 gap-2">
              <div className="space-y-1">
                <label className="text-xs font-medium text-foreground">分类</label>
                <Select value={formCategory}
                disabled={editingBuiltin}
                onChange={(e) => setFormCategory(e.target.value)}
                className="block h-9 w-full rounded-lg border border-border-accent/90 bg-card/85 px-2.5 text-xs text-foreground outline-none dark:bg-input/70"><option value="llm">LLM 默认配置</option>
                <option value="runtime">运行时与调度</option>
                <option value="server">服务与网关</option>
                <option value="network">网络与代理</option>
                <option value="custom">自定义环境变量</option></Select>
              </div>
              <div className="space-y-1">
                <label className="text-xs font-medium text-foreground">说明（可选）</label>
                <Input
                  value={formDescription}
                  onChange={(e) => setFormDescription(e.target.value)}
                  placeholder="用途说明"
                  className="text-xs"
                />
              </div>
            </div>
            <div className="space-y-2 rounded-md border border-border bg-muted/30 p-2.5 text-xs">
              <label className="flex cursor-pointer items-center justify-between gap-2">
                <span>启动与运行时注入进程环境变量 (ENV)</span>
                <input
                  type="checkbox"
                  checked={formInjectEnv}
                  onChange={(e) => setFormInjectEnv(e.target.checked)}
                  className="size-3.5 accent-foreground"
                />
              </label>
              <label className="flex cursor-pointer items-center justify-between gap-2">
                <span>标记为敏感密钥（界面自动掩码脱敏）</span>
                <input
                  type="checkbox"
                  checked={formIsSecret}
                  onChange={(e) => setFormIsSecret(e.target.checked)}
                  className="size-3.5 accent-foreground"
                />
              </label>
              <label className="flex cursor-pointer items-center justify-between gap-2">
                <span>启用该配置</span>
                <input
                  type="checkbox"
                  checked={formEnabled}
                  onChange={(e) => setFormEnabled(e.target.checked)}
                  className="size-3.5 accent-foreground"
                />
              </label>
            </div>
            <DialogFooter>
              <button
                type="button"
                onClick={() => setEditOpen(false)}
                className="inline-flex h-8 items-center rounded-md border border-border px-3 text-xs text-foreground hover:bg-muted"
              >
                取消
              </button>
              <button
                type="submit"
                disabled={saveMutation.isPending || !formKey.trim()}
                className="inline-flex h-8 items-center rounded-md bg-foreground px-3 text-xs font-medium text-background hover:opacity-90 disabled:opacity-40"
              >
                {saveMutation.isPending ? '保存中…' : '保存并生效'}
              </button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      {/* Import .env Dialog */}
      <Dialog open={importOpen} onOpenChange={setImportOpen}>
        <DialogContent className="sm:max-w-lg">
          <DialogHeader>
            <DialogTitle className="inline-flex items-center gap-1.5">
              <FileText size={15} />
              批量导入 .env 环境变量
            </DialogTitle>
            <DialogDescription>
              支持标准 KEY=VALUE 与 export KEY="VALUE" 格式；含 KEY / TOKEN / SECRET 的条目会自动标记为敏感密钥。
            </DialogDescription>
          </DialogHeader>
          <div className="space-y-3">
            <textarea
              value={dotenvText}
              onChange={(e) => setDotenvText(e.target.value)}
              rows={8}
              placeholder={'# 粘贴 .env 内容\nASTMORA_NEXT_LLM_ENDPOINT=https://api.openai.com/v1\nASTMORA_NEXT_LLM_API_KEY=sk-...\nHTTPS_PROXY=http://127.0.0.1:7890'}
              className="w-full rounded-md border border-input bg-background p-2.5 font-mono text-xs text-foreground outline-none focus:border-foreground"
            />
            <label className="flex cursor-pointer items-center gap-2 text-xs text-foreground">
              <input
                type="checkbox"
                checked={importOverwrite}
                onChange={(e) => setImportOverwrite(e.target.checked)}
                className="size-3.5 accent-foreground"
              />
              <span>覆盖已存在的同名配置</span>
            </label>
          </div>
          <DialogFooter>
            <button
              type="button"
              onClick={() => setImportOpen(false)}
              className="inline-flex h-8 items-center rounded-md border border-border px-3 text-xs text-foreground hover:bg-muted"
            >
              取消
            </button>
            <button
              type="button"
              disabled={importMutation.isPending || !dotenvText.trim()}
              onClick={() =>
                importMutation.mutate({ dotenv: dotenvText, overwrite: importOverwrite })
              }
              className="inline-flex h-8 items-center rounded-md bg-foreground px-3 text-xs font-medium text-background hover:opacity-90 disabled:opacity-40"
            >
              {importMutation.isPending ? '导入中…' : '导入并注入 ENV'}
            </button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* Export Dialog */}
      <Dialog open={exportOpen} onOpenChange={setExportOpen}>
        <DialogContent className="sm:max-w-lg">
          <DialogHeader>
            <DialogTitle>导出配置快照 (.env)</DialogTitle>
            <DialogDescription>默认已对敏感密钥脱敏，便于安全备份或迁移。</DialogDescription>
          </DialogHeader>
          <div className="space-y-2.5">
            <label className="flex cursor-pointer items-center gap-2 text-xs text-foreground">
              <input
                type="checkbox"
                checked={exportIncludeSecrets}
                onChange={(e) => void openExport(e.target.checked)}
                className="size-3.5 accent-foreground"
              />
              <span>包含明文密钥（仅在本地可信环境备份时勾选）</span>
            </label>
            <textarea
              readOnly
              value={exportText}
              rows={9}
              className="w-full rounded-md border border-input bg-muted/30 p-2.5 font-mono text-xs text-foreground"
            />
          </div>
          <DialogFooter>
            <button
              type="button"
              onClick={async () => {
                await navigator.clipboard.writeText(exportText)
                setCopied(true)
              }}
              className="inline-flex h-8 items-center gap-1.5 rounded-md bg-foreground px-3 text-xs font-medium text-background hover:opacity-90"
            >
              {copied ? <Check size={12.5} /> : <Copy size={12.5} />}
              <span>{copied ? '已复制' : '复制内容'}</span>
            </button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </section>
  )
}
