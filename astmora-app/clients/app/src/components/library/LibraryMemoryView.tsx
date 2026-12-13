import {
  Code2,
  FileText,
  FolderOpen,
  History,
  ListChecks,
  Pencil,
  Pin,
  PinOff,
  Plus,
  RefreshCw,
  Save,
  Search,
  Sparkles,
  Trash2,
} from 'lucide-react'
import { Link } from '@tanstack/react-router'
import { useCallback, useEffect, useMemo, useState } from 'react'
import ReactMarkdown from 'react-markdown'
import remarkGfm from 'remark-gfm'

import {
  api,
  saveMemoryVaultMarkdown,
  syncMemoryVaultFromDisk,
  type CoreMemoryRecord,
  type CoreMemoryStats,
  type MemoryVaultFile,
} from './api'

type Props = {
  vaultPath?: string
  initialTab?: 'records' | 'markdown'
  refreshKey: number
  onSelectPath?: (path: string) => void
  onNotify: (tone: 'ok' | 'err', text: string) => void
  onChanged: () => void
}

export function LibraryMemoryView({
  vaultPath = '_ai/memory/INDEX.md',
  initialTab = 'records',
  refreshKey,
  onSelectPath,
  onNotify,
  onChanged,
}: Props) {
  const [tab, setTab] = useState<'records' | 'markdown'>(initialTab)
  const [files, setFiles] = useState<MemoryVaultFile[]>([])
  const [activeVaultPath, setActiveVaultPath] = useState(vaultPath)
  const [markdown, setMarkdown] = useState('')
  const [editMode, setEditMode] = useState(false)
  const [savingMd, setSavingMd] = useState(false)
  const [syncingDisk, setSyncingDisk] = useState(false)

  const [records, setRecords] = useState<CoreMemoryRecord[]>([])
  const [stats, setStats] = useState<CoreMemoryStats | null>(null)
  const [includeHistorical, setIncludeHistorical] = useState(false)
  const [scopeFilter, setScopeFilter] = useState('ALL')
  const [kindFilter, setKindFilter] = useState('ALL')
  const [tierFilter, setTierFilter] = useState('ALL')
  const [pinnedOnly, setPinnedOnly] = useState(false)
  const [recallQuery, setRecallQuery] = useState('')
  const [recallMode, setRecallMode] = useState<string | null>(null)
  const [recallResults, setRecallResults] = useState<CoreMemoryRecord[] | null>(null)

  const [showWrite, setShowWrite] = useState(false)
  const [newScope, setNewScope] = useState('user')
  const [newKind, setNewKind] = useState('rule')
  const [newTier, setNewTier] = useState('hot')
  const [newPinned, setNewPinned] = useState(false)
  const [newTags, setNewTags] = useState('')
  const [newContent, setNewContent] = useState('')
  const [supersedeId, setSupersedeId] = useState<string | null>(null)
  const [loading, setLoading] = useState(false)

  useEffect(() => {
    setTab(initialTab)
  }, [initialTab])

  useEffect(() => {
    setActiveVaultPath(vaultPath)
    setEditMode(false)
  }, [vaultPath])

  const loadAll = useCallback(async () => {
    setLoading(true)
    try {
      const [vaultRes, itemsRes] = await Promise.all([
        api<{ files: MemoryVaultFile[] }>('/api/library/core-memory/vault'),
        api<{ records: CoreMemoryRecord[]; stats?: CoreMemoryStats }>(
          `/api/library/core-memory/items?include_historical=${includeHistorical}&limit=300`,
        ),
      ])
      setFiles(vaultRes.files ?? [])
      setRecords(itemsRes.records ?? [])
      setStats(itemsRes.stats ?? null)
    } catch (e) {
      onNotify('err', `加载记忆库失败：${(e as Error).message}`)
    } finally {
      setLoading(false)
    }
  }, [includeHistorical, onNotify])

  const loadMarkdown = useCallback(async (path: string) => {
    try {
      const res = await api<{ markdown: string }>(
        `/api/library/core-memory/vault/${encodeURIComponent(path).replace(/%2F/g, '/')}`,
      )
      setMarkdown(res.markdown ?? '')
    } catch {
      setMarkdown('')
    }
  }, [])

  useEffect(() => {
    void loadAll()
  }, [loadAll, refreshKey])

  useEffect(() => {
    if (activeVaultPath) void loadMarkdown(activeVaultPath)
  }, [activeVaultPath, files, loadMarkdown])

  const handleSyncFromDisk = async () => {
    setSyncingDisk(true)
    try {
      const res = await syncMemoryVaultFromDisk()
      await loadAll()
      await loadMarkdown(activeVaultPath)
      onChanged()
      onNotify(
        'ok',
        `已从 Markdown 真源同步索引：新增 ${res.report.added}、更新 ${res.report.updated}、移除 ${res.report.removed}、重算向量 ${res.reembedded}`,
      )
    } catch (e) {
      onNotify('err', `从磁盘同步失败：${(e as Error).message}`)
    } finally {
      setSyncingDisk(false)
    }
  }

  const handleSaveMarkdown = async () => {
    if (
      !activeVaultPath.endsWith('.md') ||
      activeVaultPath === '_ai/memory/INDEX.md' ||
      activeVaultPath === 'memory/INDEX.md'
    )
      return
    setSavingMd(true)
    try {
      const res = await saveMemoryVaultMarkdown(activeVaultPath, markdown)
      setMarkdown(res.markdown)
      setEditMode(false)
      await loadAll()
      onChanged()
      onNotify(
        'ok',
        `已保存真源 Markdown 并增量同步索引（新增 ${res.report.added} / 更新 ${res.report.updated} / 移除 ${res.report.removed} / 重算向量 ${res.reembedded}）`,
      )
    } catch (e) {
      onNotify('err', `保存 Markdown 失败：${(e as Error).message}`)
    } finally {
      setSavingMd(false)
    }
  }

  const handleWrite = async () => {
    const content = newContent.trim()
    if (!content) return
    const parsedTags = newTags
      .split(/[,，\s]+/)
      .map((t) => t.trim().replace(/^#/, ''))
      .filter(Boolean)
    try {
      const res = await api<{ action: string }>('/api/library/core-memory/items', {
        method: 'POST',
        body: JSON.stringify({
          scope: newScope.trim() || 'user',
          kind: newKind,
          tier: newTier,
          pinned: newPinned,
          tags: parsedTags.length > 0 ? parsedTags : undefined,
          content,
          supersede_id: supersedeId,
        }),
      })
      setNewContent('')
      setNewTags('')
      setSupersedeId(null)
      setShowWrite(false)
      await loadAll()
      await loadMarkdown(activeVaultPath)
      onChanged()
      onNotify('ok', `已写入记忆 (${res.action}) 并同步 Markdown 真源与语义向量`)
    } catch (e) {
      onNotify('err', `写入失败：${(e as Error).message}`)
    }
  }

  const handlePin = async (rec: CoreMemoryRecord) => {
    try {
      await api(`/api/library/core-memory/items/${encodeURIComponent(rec.id)}/pin`, {
        method: 'POST',
        body: JSON.stringify({ pinned: !rec.pinned }),
      })
      await loadAll()
      onChanged()
    } catch (e) {
      onNotify('err', (e as Error).message)
    }
  }

  const handleForget = async (rec: CoreMemoryRecord) => {
    try {
      await api(`/api/library/core-memory/items/${encodeURIComponent(rec.id)}`, {
        method: 'DELETE',
      })
      await loadAll()
      onChanged()
      onNotify('ok', '已遗忘该记忆并同步更新 Markdown 真源')
    } catch (e) {
      onNotify('err', (e as Error).message)
    }
  }

  const handleRecall = async () => {
    const q = recallQuery.trim()
    if (!q) {
      setRecallResults(null)
      setRecallMode(null)
      return
    }
    try {
      const res = await api<{ retrieval_mode: string; records: CoreMemoryRecord[] }>(
        '/api/library/core-memory/recall',
        {
          method: 'POST',
          body: JSON.stringify({
            query: q,
            include_historical: includeHistorical,
            limit: 20,
          }),
        },
      )
      setRecallMode(res.retrieval_mode)
      setRecallResults(res.records ?? [])
      setTab('records')
    } catch (e) {
      onNotify('err', `语义检索失败：${(e as Error).message}`)
    }
  }

  const availableScopes = useMemo(
    () => Array.from(new Set(records.map((r) => r.scope))).sort(),
    [records],
  )

  const displayedRecords = useMemo(() => {
    const base = recallResults ?? records
    return base.filter((r) => {
      if (scopeFilter !== 'ALL' && r.scope !== scopeFilter) return false
      if (kindFilter !== 'ALL' && r.kind !== kindFilter) return false
      if (tierFilter !== 'ALL' && r.tier !== tierFilter) return false
      if (pinnedOnly && !r.pinned) return false
      return true
    })
  }, [recallResults, records, scopeFilter, kindFilter, tierFilter, pinnedOnly])

  const canEditActiveMd =
    activeVaultPath.endsWith('.md') &&
    activeVaultPath !== '_ai/memory/INDEX.md' &&
    activeVaultPath !== 'memory/INDEX.md'

  return (
    <div className="flex h-full min-h-0 flex-1 flex-col bg-background">
      {/* Top Tabs & Actions (Zero JSONL) */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border bg-panel/60 px-5 py-2.5">
        <div className="flex items-center gap-1 rounded-full bg-panel p-0.5 ring-1 ring-border">
          <button
            type="button"
            onClick={() => setTab('records')}
            className={`inline-flex items-center gap-1.5 rounded-full px-3 py-1 text-xs transition ${
              tab === 'records'
                ? 'bg-background font-medium text-foreground shadow-xs dark:bg-muted'
                : 'text-muted-foreground hover:text-foreground'
            }`}
          >
            <ListChecks className="size-3.5" />
            <span>
              结构化记忆 ({stats ? stats.active_hot + stats.active_archive : records.length})
            </span>
          </button>
          <button
            type="button"
            onClick={() => setTab('markdown')}
            className={`inline-flex items-center gap-1.5 rounded-full px-3 py-1 text-xs transition ${
              tab === 'markdown'
                ? 'bg-background font-medium text-foreground shadow-xs dark:bg-muted'
                : 'text-muted-foreground hover:text-foreground'
            }`}
          >
            <FileText className="size-3.5" />
            <span>Markdown 真源（可编辑）</span>
          </button>
        </div>

        <div className="flex items-center gap-2">
          <div className="flex h-8 items-center rounded-full border border-border bg-background px-3 text-xs">
            <Search className="mr-1.5 size-3.5 text-muted-foreground" />
            <input
              value={recallQuery}
              onChange={(e) => {
                setRecallQuery(e.target.value)
                if (!e.target.value.trim()) {
                  setRecallResults(null)
                  setRecallMode(null)
                }
              }}
              onKeyDown={(e) => {
                if (e.key === 'Enter') void handleRecall()
              }}
              placeholder="回车混合语义召回..."
              className="w-40 bg-transparent text-foreground outline-none placeholder:text-muted-foreground"
            />
          </div>
          <button
            type="button"
            title="从磁盘 memory-vault/*.md 同步索引"
            disabled={syncingDisk}
            onClick={() => void handleSyncFromDisk()}
            className="inline-flex size-8 items-center justify-center rounded-full border border-border bg-background text-muted-foreground hover:text-foreground disabled:opacity-50"
          >
            <RefreshCw className={`size-3.5 ${loading || syncingDisk ? 'animate-spin' : ''}`} />
          </button>
          <button
            type="button"
            onClick={() => setShowWrite((v) => !v)}
            className="inline-flex h-8 items-center gap-1.5 rounded-full bg-[var(--brand)] px-3.5 text-xs font-medium text-white hover:opacity-90"
          >
            <Plus className="size-3.5" />
            <span>记一条</span>
          </button>
        </div>
      </div>

      {/* Inline Write Form */}
      {showWrite && (
        <div className="border-b border-border bg-panel px-5 py-3 text-xs">
          <div className="mb-2 flex flex-wrap items-center gap-2">
            <input
              value={newScope}
              onChange={(e) => setNewScope(e.target.value)}
              placeholder="scope (user / domain:astmora)"
              className="w-44 rounded-lg border border-border bg-background px-2.5 py-1 text-foreground outline-none"
            />
            <select
              value={newKind}
              onChange={(e) => setNewKind(e.target.value)}
              className="h-7 rounded-lg border border-border bg-background px-2 text-xs text-foreground outline-none"
            >
              <option value="rule">规范 rule</option>
              <option value="fact">事实 fact</option>
              <option value="todo">待办 todo</option>
            </select>
            <select
              value={newTier}
              onChange={(e) => setNewTier(e.target.value)}
              className="h-7 rounded-lg border border-border bg-background px-2 text-xs text-foreground outline-none"
            >
              <option value="hot">Hot 常驻</option>
              <option value="archive">Archive 归档召回</option>
            </select>
            <input
              value={newTags}
              onChange={(e) => setNewTags(e.target.value)}
              placeholder="标签（如：发布, rust）"
              className="w-40 rounded-lg border border-border bg-background px-2.5 py-1 text-foreground outline-none"
            />
            <label className="flex items-center gap-1.5 text-muted-foreground">
              <input
                type="checkbox"
                checked={newPinned}
                onChange={(e) => setNewPinned(e.target.checked)}
              />
              <span>置顶 Pinned</span>
            </label>
            {supersedeId && (
              <span className="rounded-full bg-[var(--brand)]/15 px-2.5 py-0.5 text-[11px] text-[var(--brand-bright)]">
                替代旧记忆：{supersedeId}
                <button
                  type="button"
                  onClick={() => setSupersedeId(null)}
                  className="ml-1.5 underline"
                >
                  取消
                </button>
              </span>
            )}
          </div>
          <div className="flex gap-2">
            <textarea
              rows={2}
              value={newContent}
              onChange={(e) => setNewContent(e.target.value)}
              placeholder="输入长期记忆内容（自动写入 memory-vault/*.md 真源并同步 2560 维向量索引）..."
              className="flex-1 rounded-lg border border-border bg-background px-3 py-2 text-foreground outline-none"
            />
            <button
              type="button"
              onClick={() => void handleWrite()}
              className="self-end rounded-lg bg-[var(--brand)] px-4 py-2 text-xs font-medium text-white"
            >
              保存
            </button>
          </div>
        </div>
      )}

      {/* Tab 1: Structured Records + Faceted Filter Chips */}
      {tab === 'records' && (
        <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
          <div className="flex flex-wrap items-center gap-2 border-b border-border/60 px-5 py-2 text-xs">
            <select
              value={scopeFilter}
              onChange={(e) => setScopeFilter(e.target.value)}
              className="h-7 rounded-lg border border-border bg-background px-2 text-xs text-foreground outline-none"
            >
              <option value="ALL">全部 Scope</option>
              {availableScopes.map((s) => (
                <option key={s} value={s}>
                  {s}
                </option>
              ))}
            </select>

            <div className="flex items-center gap-1">
              {(['ALL', 'rule', 'fact', 'todo'] as const).map((k) => (
                <button
                  key={k}
                  type="button"
                  onClick={() => setKindFilter(k)}
                  className={`rounded-full px-2.5 py-0.5 text-[11px] transition ${
                    kindFilter === k
                      ? 'bg-primary font-medium text-primary-foreground'
                      : 'bg-panel text-muted-foreground hover:text-foreground'
                  }`}
                >
                  {k === 'ALL' ? '全部类型' : k}
                </button>
              ))}
            </div>

            <select
              value={tierFilter}
              onChange={(e) => setTierFilter(e.target.value)}
              className="h-7 rounded-lg border border-border bg-background px-2 text-xs text-foreground outline-none"
            >
              <option value="ALL">全部 Tier</option>
              <option value="hot">Hot 常驻</option>
              <option value="archive">Archive 归档</option>
            </select>

            <button
              type="button"
              onClick={() => setPinnedOnly((v) => !v)}
              className={`inline-flex h-7 items-center gap-1 rounded-lg border px-2 text-xs transition ${
                pinnedOnly
                  ? 'border-[var(--brand)] bg-[var(--brand)]/15 text-[var(--brand-bright)]'
                  : 'border-border bg-background text-muted-foreground hover:text-foreground'
              }`}
            >
              <Pin className="size-3" />
              <span>仅置顶</span>
            </button>

            <label className="flex items-center gap-1.5 text-muted-foreground">
              <input
                type="checkbox"
                checked={includeHistorical}
                onChange={(e) => setIncludeHistorical(e.target.checked)}
              />
              <span>含历史演化</span>
            </label>

            {recallMode && (
              <span className="inline-flex items-center gap-1 rounded-full bg-[var(--brand)]/15 px-2.5 py-0.5 text-[11px] text-[var(--brand-bright)]">
                <Sparkles className="size-3" />
                <span>召回：{recallMode}</span>
                <button
                  type="button"
                  onClick={() => {
                    setRecallQuery('')
                    setRecallResults(null)
                    setRecallMode(null)
                  }}
                  className="ml-1 underline"
                >
                  清空
                </button>
              </span>
            )}

            <span className="ml-auto text-[11px] text-muted-foreground">
              共 {displayedRecords.length} 条
            </span>
          </div>

          <div className="flex-1 overflow-y-auto px-6 py-5">
            {displayedRecords.length === 0 ? (
              <div className="py-16 text-center text-sm text-muted-foreground">
                暂无符合条件的记忆条目
              </div>
            ) : (
              <div className="mx-auto max-w-4xl space-y-2.5">
                {displayedRecords.map((rec) => (
                  <div
                    key={rec.id}
                    className={`rounded-xl border border-border bg-card px-4 py-3 text-xs ${
                      rec.status !== 'active' ? 'opacity-60' : ''
                    }`}
                  >
                    <div className="mb-1.5 flex flex-wrap items-center gap-1.5">
                      {rec.pinned && (
                        <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-amber-600 dark:text-amber-400">
                          ★ PINNED
                        </span>
                      )}
                      <span className="rounded bg-panel px-2 py-0.5 font-mono text-[10.5px] text-foreground">
                        {rec.scope}
                      </span>
                      <span className="text-[11px] text-muted-foreground">
                        {rec.tier} · {rec.kind} · {rec.origin} · 命中 {rec.hit_count} 次
                      </span>
                      <div className="ml-auto flex items-center gap-1">
                        {rec.status === 'active' && (
                          <>
                            <button
                              type="button"
                              onClick={() => void handlePin(rec)}
                              title={rec.pinned ? '取消置顶' : '置顶'}
                              className="rounded p-1 text-muted-foreground hover:bg-muted hover:text-foreground"
                            >
                              {rec.pinned ? (
                                <PinOff className="size-3.5" />
                              ) : (
                                <Pin className="size-3.5" />
                              )}
                            </button>
                            <button
                              type="button"
                              onClick={() => {
                                setNewScope(rec.scope)
                                setNewKind(rec.kind)
                                setNewTier(rec.tier)
                                setNewTags((rec.tags ?? []).join(', '))
                                setSupersedeId(rec.id)
                                setShowWrite(true)
                              }}
                              title="用新版本替代"
                              className="rounded p-1 text-muted-foreground hover:bg-muted hover:text-foreground"
                            >
                              <History className="size-3.5" />
                            </button>
                            <button
                              type="button"
                              onClick={() => void handleForget(rec)}
                              title="遗忘"
                              className="rounded p-1 text-muted-foreground hover:bg-muted hover:text-destructive"
                            >
                              <Trash2 className="size-3.5" />
                            </button>
                          </>
                        )}
                      </div>
                    </div>
                    <div className="text-[13.5px] leading-relaxed text-foreground">
                      {rec.content}
                    </div>
                    {rec.tags && rec.tags.length > 0 && (
                      <div className="mt-2 flex flex-wrap gap-1">
                        {rec.tags.map((t) => (
                          <span
                            key={t}
                            className="rounded-md bg-muted px-1.5 py-0.5 text-[10.5px] text-muted-foreground"
                          >
                            #{t}
                          </span>
                        ))}
                      </div>
                    )}
                  </div>
                ))}
              </div>
            )}
          </div>
        </div>
      )}

      {/* Tab 2: Editable Markdown SSOT (_ai/memory and projects) */}
      {tab === 'markdown' && (
        <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
          <div className="flex items-center justify-between gap-2 border-b border-border/60 px-5 py-1.5 text-[11.5px] text-muted-foreground">
            <div className="flex items-center gap-1.5 overflow-x-auto">
              {files.map((f) => (
                <button
                  key={f.path}
                  type="button"
                  onClick={() => {
                    setActiveVaultPath(f.path)
                    setEditMode(false)
                    onSelectPath?.(f.path)
                  }}
                  className={`shrink-0 rounded-md px-2 py-0.5 transition ${
                    activeVaultPath === f.path
                      ? 'bg-muted font-medium text-foreground'
                      : 'hover:bg-muted/60 hover:text-foreground'
                  }`}
                >
                  {f.scope ?? f.title}
                </button>
              ))}
            </div>
            <div className="flex shrink-0 items-center gap-1.5">
              <Link
                to="/files"
                search={{ path: '_ai/memory', client: '' }}
                title="在文件管理中打开 _ai/memory"
                className="inline-flex items-center gap-1 rounded-md px-2 py-0.5 hover:bg-muted hover:text-foreground"
              >
                <FolderOpen className="size-3.5" />
                <span className="hidden sm:inline">在文件管理中打开</span>
              </Link>
              {canEditActiveMd && !editMode && (
                <button
                  type="button"
                  onClick={() => setEditMode(true)}
                  className="inline-flex items-center gap-1 rounded-md bg-[var(--brand)]/15 px-2.5 py-0.5 font-medium text-[var(--brand-bright)] hover:bg-[var(--brand)]/25"
                >
                  <Pencil className="size-3" />
                  <span>编辑真源</span>
                </button>
              )}
              {canEditActiveMd && editMode && (
                <>
                  <button
                    type="button"
                    onClick={() => {
                      setEditMode(false)
                      void loadMarkdown(activeVaultPath)
                    }}
                    className="rounded-md px-2 py-0.5 hover:bg-muted hover:text-foreground"
                  >
                    取消
                  </button>
                  <button
                    type="button"
                    disabled={savingMd}
                    onClick={() => void handleSaveMarkdown()}
                    className="inline-flex items-center gap-1 rounded-md bg-[var(--brand)] px-2.5 py-0.5 font-medium text-white disabled:opacity-50"
                  >
                    <Save className="size-3" />
                    <span>{savingMd ? '同步中...' : '保存并同步索引'}</span>
                  </button>
                </>
              )}
              {!canEditActiveMd && (
                <span className="inline-flex items-center gap-1 rounded-md px-2 py-0.5 text-[11px] opacity-75">
                  <Code2 className="size-3" />
                  <span>总览只读（选择作用域文件可编辑）</span>
                </span>
              )}
            </div>
          </div>

          <div className="flex-1 overflow-y-auto px-8 py-6">
            {editMode && canEditActiveMd ? (
              <textarea
                value={markdown}
                onChange={(e) => setMarkdown(e.target.value)}
                onKeyDown={(e) => {
                  if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 's') {
                    e.preventDefault()
                    void handleSaveMarkdown()
                  }
                }}
                spellCheck={false}
                className="mx-auto block h-full min-h-[480px] w-full max-w-4xl resize-none rounded-xl border border-border bg-code-bg p-4 font-mono text-xs leading-relaxed text-foreground outline-none focus:border-[var(--brand)]"
              />
            ) : (
              <article className="library-prose mx-auto max-w-4xl text-[14px]">
                <ReactMarkdown remarkPlugins={[remarkGfm]}>
                  {markdown ||
                    '# 记忆库总览\n\n点击右上角「记一条」或选择具体作用域文件直接编辑 Markdown 真源。'}
                </ReactMarkdown>
              </article>
            )}
          </div>
        </div>
      )}
    </div>
  )
}
