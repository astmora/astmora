import {
  Activity,
  AlertTriangle,
  Bot,
  Database,
  FilePlus2,
  FolderOpen,
  FolderSync,
  Lightbulb,
  Play,
  RefreshCw,
  ShieldCheck,
  Sparkles,
  Wrench,
} from 'lucide-react'
import { Link } from '@tanstack/react-router'
import { useCallback, useEffect, useState } from 'react'

import {
  analyzePendingMedia,
  api,
  fetchConflicts,
  fetchEnduranceStatus,
  fetchKbGaps,
  fetchLoopSuggestions,
  rebuildAllFromDisk,
  resolveConflict,
  runEnduranceMaintenance,
  syncAgentSessions,
  syncKbDirectory,
  triggerLoopRun,
  type EnduranceStatus,
  type EngineStats,
  type KbCollection,
  type KbGap,
  type LoopConflict,
  type OrganizeSuggestion,
  type ReindexVectorsReport,
} from './api'
import { LibraryMemoryView } from './LibraryMemoryView'
import type { LibrarySection } from './LibrarySidebar'

type Props = {
  initialTab?: 'health' | 'mirror' | 'index'
  collections: KbCollection[]
  engineStats: EngineStats | null
  embedderLabel: string
  refreshKey: number
  onNavigate: (section: LibrarySection) => void
  onChanged: () => void
  onNotify: (tone: 'ok' | 'err', text: string) => void
}

export function LibraryMaintenanceView({
  initialTab = 'health',
  collections,
  engineStats,
  embedderLabel,
  refreshKey,
  onNavigate,
  onChanged,
  onNotify,
}: Props) {
  const [tab, setTab] = useState<'health' | 'mirror' | 'index'>(initialTab)
  const [conflicts, setConflicts] = useState<LoopConflict[]>([])
  const [gaps, setGaps] = useState<KbGap[]>([])
  const [suggestions, setSuggestions] = useState<OrganizeSuggestion[]>([])
  const [loading, setLoading] = useState(false)
  const [runningLoop, setRunningLoop] = useState(false)
  const [reindexing, setReindexing] = useState(false)
  const [analyzingMedia, setAnalyzingMedia] = useState(false)
  const [syncColId, setSyncColId] = useState(collections[0]?.id ?? 'default')
  const [syncDir, setSyncDir] = useState('')
  const [syncingDir, setSyncingDir] = useState(false)
  const [syncingSessions, setSyncingSessions] = useState(false)
  const [rebuildingDisk, setRebuildingDisk] = useState(false)
  const [endurance, setEndurance] = useState<EnduranceStatus | null>(null)
  const [runningMaintenance, setRunningMaintenance] = useState(false)

  useEffect(() => {
    setTab(initialTab)
  }, [initialTab])

  useEffect(() => {
    if (!collections.some((c) => c.id === syncColId) && collections[0]?.id) {
      setSyncColId(collections[0].id)
    }
  }, [collections, syncColId])

  const loadHealth = useCallback(async () => {
    setLoading(true)
    try {
      const [cRes, gRes, sRes, eRes] = await Promise.all([
        fetchConflicts('open').catch(() => [] as LoopConflict[]),
        fetchKbGaps().catch(() => [] as KbGap[]),
        fetchLoopSuggestions().catch(() => [] as OrganizeSuggestion[]),
        fetchEnduranceStatus().catch(() => null),
      ])
      setConflicts(cRes)
      setGaps(gRes)
      setSuggestions(sRes)
      setEndurance(eRes)
    } finally {
      setLoading(false)
    }
  }, [])

  useEffect(() => {
    void loadHealth()
  }, [loadHealth, refreshKey])

  const handleResolveConflict = async (
    id: string,
    action: 'supersede_memory' | 'keep_memory' | 'dismiss',
  ) => {
    try {
      await resolveConflict(id, action)
      setConflicts((prev) => prev.filter((c) => c.id !== id))
      onChanged()
      onNotify('ok', '已处理冲突状态')
    } catch (e) {
      onNotify('err', (e as Error).message)
    }
  }

  const handleRunLoop = async () => {
    setRunningLoop(true)
    try {
      await triggerLoopRun()
      await loadHealth()
      onChanged()
      onNotify('ok', '知识闭环巡检完成')
    } catch (e) {
      onNotify('err', `巡检失败：${(e as Error).message}`)
    } finally {
      setRunningLoop(false)
    }
  }

  const handleReindex = async (force: boolean) => {
    setReindexing(true)
    try {
      const rep = await api<ReindexVectorsReport>('/api/library/reindex-vectors', {
        method: 'POST',
        body: JSON.stringify({ force }),
      })
      onChanged()
      onNotify(
        'ok',
        `向量重算完成 (${rep.target_dim}d)：文档章节 ${rep.kb_sections_reindexed}，媒体 ${rep.media_assets_reindexed}，记忆 ${rep.memories_reindexed}`,
      )
    } catch (e) {
      onNotify('err', `重算向量失败：${(e as Error).message}`)
    } finally {
      setReindexing(false)
    }
  }

  const handleAnalyzePending = async () => {
    setAnalyzingMedia(true)
    try {
      const rep = await analyzePendingMedia(30)
      onChanged()
      onNotify(
        'ok',
        `批量处理 ${rep.checked} 项：本地 OCR ${rep.indexed_local}，VLM ${rep.indexed_vlm}`,
      )
    } catch (e) {
      onNotify('err', `批量识别失败：${(e as Error).message}`)
    } finally {
      setAnalyzingMedia(false)
    }
  }

  const handleRebuildFromDisk = async () => {
    setRebuildingDisk(true)
    try {
      const rep = await rebuildAllFromDisk()
      onChanged()
      onNotify(
        'ok',
        `已从磁盘 .md 全量重建索引：文档 ${rep.docs.added_or_updated}/${rep.docs.scanned}，经验卡 ${rep.experiences.indexed}，记忆更新 ${rep.memory.added + rep.memory.updated}（重算向量 ${rep.memory_reembedded}）`,
      )
    } catch (e) {
      onNotify('err', `从磁盘重建失败：${(e as Error).message}`)
    } finally {
      setRebuildingDisk(false)
    }
  }

  const handleRunMaintenance = async (vacuum: boolean) => {
    setRunningMaintenance(true)
    try {
      const rep = await runEnduranceMaintenance(vacuum)
      const st = await fetchEnduranceStatus().catch(() => null)
      if (st) setEndurance(st)
      onChanged()
      const cleared = rep.llm_logs?.bodies_cleared ?? 0
      const healed = rep.vectors.core_memory_healed + rep.vectors.experiences_healed
      onNotify(
        'ok',
        `自维护完成 (${rep.duration_ms}ms)：清理旧日志体 ${cleared} 条，回写经验命中 ${rep.experience_hits_flushed} 条，修复向量 ${healed} 条${rep.llm_logs?.vacuumed ? '，已完成 VACUUM 瘦身' : ''}`,
      )
    } catch (e) {
      onNotify('err', `运行自维护失败：${(e as Error).message}`)
    } finally {
      setRunningMaintenance(false)
    }
  }

  const handleSyncSessions = async (includeUnregistered = false) => {
    setSyncingSessions(true)
    try {
      const rep = await syncAgentSessions({ include_unregistered: includeUnregistered })
      onChanged()
      onNotify(
        'ok',
        `智能体会话同步完成：新增/更新 ${rep.synced} 篇，未变化 ${rep.unchanged} 篇，跳过 ${rep.skipped} 篇`,
      )
    } catch (e) {
      onNotify('err', `同步智能体会话失败：${(e as Error).message}`)
    } finally {
      setSyncingSessions(false)
    }
  }

  const handleSyncDir = async () => {
    if (!syncDir.trim()) return
    setSyncingDir(true)
    try {
      const res = await syncKbDirectory(syncColId, syncDir.trim())
      const rep = res.report
      onChanged()
      onNotify(
        'ok',
        `同步完成：新增/更新 ${String(rep.added_or_updated ?? 0)} 篇，未变化 ${String(
          rep.unchanged ?? 0,
        )} 篇`,
      )
      setSyncDir('')
    } catch (e) {
      onNotify('err', `目录同步失败：${(e as Error).message}`)
    } finally {
      setSyncingDir(false)
    }
  }

  return (
    <div className="flex h-full min-h-0 flex-1 flex-col bg-background">
      {/* Header & Tabs */}
      <div className="shrink-0 border-b border-border bg-panel/40 px-6 py-3.5">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2">
            <Wrench className="size-4 text-muted-foreground" />
            <h1 className="text-base font-semibold text-foreground">知识维护与高级工具</h1>
            <span className="text-xs text-muted-foreground">
              冲突仲裁 · 知识缺口 · Markdown 真源 · 自动巡检与向量自愈
            </span>
          </div>

          <div className="inline-flex rounded-full bg-panel p-0.5 ring-1 ring-border">
            <button
              type="button"
              onClick={() => setTab('health')}
              className={`inline-flex items-center gap-1.5 rounded-full px-3 py-1 text-xs transition ${
                tab === 'health'
                  ? 'bg-background font-medium text-foreground shadow-xs'
                  : 'text-muted-foreground hover:text-foreground'
              }`}
            >
              <ShieldCheck className="size-3.5" />
              <span>知识体检 ({conflicts.length + gaps.length})</span>
            </button>
            <button
              type="button"
              onClick={() => setTab('mirror')}
              className={`inline-flex items-center gap-1.5 rounded-full px-3 py-1 text-xs transition ${
                tab === 'mirror'
                  ? 'bg-background font-medium text-foreground shadow-xs'
                  : 'text-muted-foreground hover:text-foreground'
              }`}
            >
              <Activity className="size-3.5" />
              <span>记忆 Markdown 真源</span>
            </button>
            <button
              type="button"
              onClick={() => setTab('index')}
              className={`inline-flex items-center gap-1.5 rounded-full px-3 py-1 text-xs transition ${
                tab === 'index'
                  ? 'bg-background font-medium text-foreground shadow-xs'
                  : 'text-muted-foreground hover:text-foreground'
              }`}
            >
              <Database className="size-3.5" />
              <span>索引与目录同步</span>
            </button>
          </div>
        </div>
      </div>

      {/* Tab 1: Knowledge Governance & Health */}
      {tab === 'health' && (
        <div className="flex-1 space-y-6 overflow-y-auto px-6 py-5">
          <div className="mx-auto max-w-4xl space-y-6">
            <div className="flex flex-wrap items-center justify-between gap-3 rounded-2xl border border-border bg-card p-4">
              <div className="flex flex-wrap gap-6 text-xs">
                <div>
                  <div className="text-muted-foreground">待解记忆冲突</div>
                  <div className="mt-1 text-xl font-semibold text-foreground">{conflicts.length}</div>
                </div>
                <div>
                  <div className="text-muted-foreground">检索知识缺口</div>
                  <div className="mt-1 text-xl font-semibold text-foreground">{gaps.length}</div>
                </div>
                <div>
                  <div className="text-muted-foreground">待复核文档</div>
                  <div className="mt-1 text-xl font-semibold text-foreground">
                    {engineStats?.kb_needs_review_docs ?? 0}
                  </div>
                </div>
                <div>
                  <div className="text-muted-foreground">整理建议</div>
                  <div className="mt-1 text-xl font-semibold text-foreground">{suggestions.length}</div>
                </div>
              </div>
              <button
                type="button"
                disabled={runningLoop}
                onClick={() => void handleRunLoop()}
                className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-[var(--brand)] px-3.5 text-xs font-medium text-white hover:opacity-90 disabled:opacity-50"
              >
                <Play className="size-3.5" />
                <span>{runningLoop ? '巡检中...' : '立即运行知识巡检'}</span>
              </button>
            </div>

            {/* Conflicts */}
            <section>
              <div className="mb-2.5 flex items-center justify-between">
                <h2 className="flex items-center gap-1.5 text-sm font-semibold text-foreground">
                  <AlertTriangle className="size-4 text-rose-500" />
                  <span>权威文档与记忆冲突 ({conflicts.length})</span>
                </h2>
                <button
                  type="button"
                  onClick={() => void loadHealth()}
                  className="text-xs text-muted-foreground hover:text-foreground"
                >
                  <RefreshCw className={`inline size-3.5 ${loading ? 'animate-spin' : ''}`} />
                </button>
              </div>
              {conflicts.length === 0 ? (
                <div className="rounded-xl border border-dashed border-border p-5 text-center text-xs text-muted-foreground">
                  暂无未解决的知识冲突
                </div>
              ) : (
                <div className="space-y-2.5">
                  {conflicts.map((c) => (
                    <div
                      key={c.id}
                      className="rounded-xl border border-border bg-card p-3.5 text-xs"
                    >
                      <div className="font-medium text-foreground">{c.summary}</div>
                      <div className="mt-1 text-[11px] text-muted-foreground">
                        类型：{c.kind} · 创建时间：{new Date(c.created_at).toLocaleString()}
                      </div>
                      <div className="mt-2.5 flex flex-wrap gap-2">
                        <button
                          type="button"
                          onClick={() => void handleResolveConflict(c.id, 'supersede_memory')}
                          className="rounded-md bg-[var(--brand)] px-2.5 py-1 text-[11px] font-medium text-white"
                        >
                          以权威文档为准（遗忘旧记忆）
                        </button>
                        <button
                          type="button"
                          onClick={() => void handleResolveConflict(c.id, 'keep_memory')}
                          className="rounded-md border border-border bg-background px-2.5 py-1 text-[11px] text-foreground hover:bg-muted"
                        >
                          保留该记忆
                        </button>
                        <button
                          type="button"
                          onClick={() => void handleResolveConflict(c.id, 'dismiss')}
                          className="rounded-md px-2.5 py-1 text-[11px] text-muted-foreground hover:text-foreground"
                        >
                          忽略
                        </button>
                      </div>
                    </div>
                  ))}
                </div>
              )}
            </section>

            {/* Knowledge Gaps */}
            <section>
              <h2 className="mb-2.5 flex items-center gap-1.5 text-sm font-semibold text-foreground">
                <Lightbulb className="size-4 text-amber-500" />
                <span>未命中知识缺口 ({gaps.length})</span>
              </h2>
              {gaps.length === 0 ? (
                <div className="rounded-xl border border-dashed border-border p-5 text-center text-xs text-muted-foreground">
                  暂无检索未命中的知识缺口记录
                </div>
              ) : (
                <div className="space-y-2">
                  {gaps.map((g) => (
                    <div
                      key={g.id}
                      className="flex items-center justify-between gap-3 rounded-xl border border-border bg-card px-4 py-3 text-xs"
                    >
                      <div>
                        <div className="font-medium text-foreground">“{g.query}”</div>
                        <div className="mt-0.5 text-[11px] text-muted-foreground">
                          Scope: {g.scope} · 未命中次数: {g.miss_count}
                        </div>
                      </div>
                      <button
                        type="button"
                        onClick={() =>
                          onNavigate({
                            kind: 'new-doc',
                            collectionId: collections[0]?.id ?? 'default',
                            initialTitle: g.query,
                            initialContent: `# ${g.query}\n\n> 补充自知识缺口追踪（未命中 ${g.miss_count} 次）\n\n## 核心结论\n\n`,
                          })
                        }
                        className="inline-flex shrink-0 items-center gap-1 rounded-lg border border-border bg-background px-2.5 py-1.5 text-[11px] text-foreground hover:bg-muted"
                      >
                        <FilePlus2 className="size-3.5 text-[var(--brand-bright)]" />
                        <span>据此新建文档</span>
                      </button>
                    </div>
                  ))}
                </div>
              )}
            </section>

            {/* Organize Suggestions */}
            {suggestions.length > 0 && (
              <section>
                <h2 className="mb-2.5 text-sm font-semibold text-foreground">
                  整理建议 ({suggestions.length})
                </h2>
                <div className="space-y-2">
                  {suggestions.map((s) => (
                    <div
                      key={s.id}
                      className="rounded-xl border border-border bg-card px-4 py-3 text-xs"
                    >
                      <div className="flex items-center gap-2 font-medium text-foreground">
                        <span className="rounded bg-panel px-1.5 py-0.5 text-[10px] uppercase text-muted-foreground">
                          {s.priority}
                        </span>
                        <span>{s.title}</span>
                      </div>
                      <p className="mt-1 text-muted-foreground">{s.description}</p>
                    </div>
                  ))}
                </div>
              </section>
            )}
          </div>
        </div>
      )}

      {/* Tab 2: Markdown Vault & JSONL Mirror */}
      {tab === 'mirror' && (
        <div className="flex min-h-0 flex-1 overflow-hidden">
          <LibraryMemoryView
            initialTab="markdown"
            refreshKey={refreshKey}
            onNotify={onNotify}
            onChanged={onChanged}
          />
        </div>
      )}

      {/* Tab 3: Vector Reindex, Batch Media AI & Directory Sync */}
      {tab === 'index' && (
        <div className="flex-1 space-y-5 overflow-y-auto px-6 py-5">
          <div className="mx-auto max-w-3xl space-y-4">
            <div className="rounded-2xl border border-border bg-card p-5 text-xs">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div>
                  <h3 className="text-sm font-semibold text-foreground">
                    从磁盘 Markdown 真源一键重建全部索引
                  </h3>
                  <p className="mt-1 text-muted-foreground">
                    扫描 <span className="font-mono text-foreground">vault/</span>（含项目文档、工作、学习、生活、经验卡、记忆与媒体{' '}
                    <span className="font-mono text-foreground">_meta/*.md</span>），
                    自动将外部编辑器修改同步回 SQLite FTS5 与 2560 维语义向量（删库也能 100% 恢复）。
                  </p>
                </div>
                <button
                  type="button"
                  disabled={rebuildingDisk}
                  onClick={() => void handleRebuildFromDisk()}
                  className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-[var(--brand)] px-3.5 font-medium text-white disabled:opacity-50"
                >
                  <RefreshCw className={`size-3.5 ${rebuildingDisk ? 'animate-spin' : ''}`} />
                  <span>{rebuildingDisk ? '重建中...' : '从磁盘 .md 重建索引'}</span>
                </button>
              </div>
            </div>

            <div className="rounded-2xl border border-border bg-card p-5 text-xs">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div>
                  <h3 className="text-sm font-semibold text-foreground">长期运行自维护 · 实时监听与防膨胀瘦身</h3>
                  <p className="mt-1 text-muted-foreground">
                    实时 Markdown 文件监听：
                    <span className="font-medium text-foreground">
                      {endurance?.watcher.active
                        ? `运行中（监听 ${endurance.watcher.watched_dirs.length} 个目录）`
                        : '初始化中'}
                    </span>
                    {' · '}后台每 6 小时自动清理旧 LLM 日志体、WAL 截断、回写经验命中次数并修复降级向量。
                  </p>
                </div>
                <div className="flex items-center gap-2">
                  <button
                    type="button"
                    disabled={runningMaintenance}
                    onClick={() => void handleRunMaintenance(false)}
                    className="h-8 rounded-lg border border-border bg-background px-3 text-foreground hover:bg-muted disabled:opacity-50"
                  >
                    常规自维护
                  </button>
                  <button
                    type="button"
                    disabled={runningMaintenance}
                    onClick={() => void handleRunMaintenance(true)}
                    className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-[var(--brand)] px-3.5 font-medium text-white disabled:opacity-50"
                  >
                    <ShieldCheck className="size-3.5" />
                    <span>{runningMaintenance ? '巡检中...' : '自维护 + VACUUM 瘦身'}</span>
                  </button>
                </div>
              </div>
            </div>

            <div className="rounded-2xl border border-border bg-card p-5 text-xs">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div>
                  <h3 className="text-sm font-semibold text-foreground">向量索引重建</h3>
                  <p className="mt-1 text-muted-foreground">
                    当前嵌入引擎：<span className="font-mono text-foreground">{embedderLabel}</span> ·
                    为缺失或变更维度的文档章节、媒体摘要与记忆重算向量。
                  </p>
                </div>
                <div className="flex items-center gap-2">
                  <button
                    type="button"
                    disabled={reindexing}
                    onClick={() => void handleReindex(false)}
                    className="h-8 rounded-lg border border-border bg-background px-3 text-foreground hover:bg-muted disabled:opacity-50"
                  >
                    增量补齐
                  </button>
                  <button
                    type="button"
                    disabled={reindexing}
                    onClick={() => void handleReindex(true)}
                    className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-[var(--brand)] px-3 font-medium text-white disabled:opacity-50"
                  >
                    <Database className="size-3.5" />
                    <span>{reindexing ? '重算中...' : '全量重算'}</span>
                  </button>
                </div>
              </div>
            </div>

            <div className="rounded-2xl border border-border bg-card p-5 text-xs">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div>
                  <h3 className="text-sm font-semibold text-foreground">待索引媒体 AI / OCR 批处理</h3>
                  <p className="mt-1 text-muted-foreground">
                    按每个媒体库隐私策略执行本地 OCR 或视觉大模型摘要生成。
                  </p>
                </div>
                <button
                  type="button"
                  disabled={analyzingMedia}
                  onClick={() => void handleAnalyzePending()}
                  className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-border bg-background px-3 font-medium text-foreground hover:bg-muted disabled:opacity-50"
                >
                  <Sparkles className="size-3.5 text-[var(--brand-bright)]" />
                  <span>{analyzingMedia ? '分析中...' : '处理待分析素材'}</span>
                </button>
              </div>
            </div>

            <div className="rounded-2xl border border-border bg-card p-5 text-xs">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div>
                  <h3 className="text-sm font-semibold text-foreground">智能体会话自动归档为知识库 Markdown</h3>
                  <p className="mt-1 text-muted-foreground">
                    每轮智能体对话结束后自动写入{' '}
                    <span className="font-mono text-foreground">_ai/sessions/</span>{' '}
                    并同步到「智能体会话」知识库与向量索引，也可随时手动全量补齐。
                  </p>
                </div>
                <div className="flex flex-wrap items-center gap-2">
                  <Link
                    to="/files"
                    search={{ path: '_ai/sessions', client: '' }}
                    className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-border bg-background px-3 text-foreground hover:bg-muted"
                  >
                    <FolderOpen className="size-3.5 text-muted-foreground" />
                    <span>浏览 .md 目录</span>
                  </Link>
                  <button
                    type="button"
                    disabled={syncingSessions}
                    onClick={() => void handleSyncSessions(false)}
                    className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-[var(--brand)] px-3 font-medium text-white disabled:opacity-50"
                  >
                    <Bot className="size-3.5" />
                    <span>{syncingSessions ? '同步中...' : '立即同步会话'}</span>
                  </button>
                </div>
              </div>
            </div>

            <div className="rounded-2xl border border-border bg-card p-5 text-xs">
              <h3 className="text-sm font-semibold text-foreground">同步本地磁盘目录到文档集合</h3>
              <p className="mt-1 text-muted-foreground">
                指定一个本机目录，将其中 Markdown 与文本文件增量摄入到资料集合并触发逆向冲突校验。
              </p>
              <div className="mt-3 flex flex-wrap gap-2">
                <select
                  value={syncColId}
                  onChange={(e) => setSyncColId(e.target.value)}
                  className="h-8 rounded-lg border border-border bg-background px-2.5 text-xs text-foreground outline-none"
                >
                  {collections.map((c) => (
                    <option key={c.id} value={c.id}>
                      {c.name}
                    </option>
                  ))}
                </select>
                <input
                  value={syncDir}
                  onChange={(e) => setSyncDir(e.target.value)}
                  placeholder="/path/to/local/docs"
                  className="min-w-[220px] flex-1 rounded-lg border border-border bg-background px-3 py-1.5 font-mono text-foreground outline-none focus:border-foreground/40"
                />
                <button
                  type="button"
                  disabled={syncingDir || !syncDir.trim()}
                  onClick={() => void handleSyncDir()}
                  className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-[var(--brand)] px-3.5 font-medium text-white disabled:opacity-50"
                >
                  <FolderSync className="size-3.5" />
                  <span>{syncingDir ? '同步中...' : '开始同步'}</span>
                </button>
              </div>
            </div>
          </div>
        </div>
      )}
    </div>
  )
}
