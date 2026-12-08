import { Link } from '@tanstack/react-router'
import {
  BookOpen,
  Camera,
  CircleDot,
  Copy,
  History,
  Info,
  Link2,
  Lock,
  Plus,
  RotateCcw,
  Share2,
  Star,
  Tag,
  Unlock,
  X,
} from 'lucide-react'
import { useCallback, useEffect, useState } from 'react'

import {
  acquireFileLockApi,
  createFileSnapshotApi,
  fetchFileMetaApi,
  listFileSharesApi,
  listFileVersionsApi,
  readFileVersionApi,
  releaseFileLockApi,
  restoreFileVersionApi,
  revokeFileShareApi,
  updateFileMetaApi,
  type FileMetaDetails,
  type FileShareInfo,
  type FileVersionInfo,
} from '@/lib/file-ops'

type InspectorTab = 'props' | 'versions' | 'relations' | 'shares'

function formatSize(bytes: number) {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / 1024 / 1024).toFixed(2)} MB`
}

function formatTime(iso: string) {
  if (!iso) return '—'
  const d = new Date(iso)
  if (Number.isNaN(d.getTime())) return iso
  return d.toLocaleString('zh-CN', { month: 'numeric', day: 'numeric', hour: '2-digit', minute: '2-digit' })
}

export function FileInspectorPanel({
  path,
  onClose,
  onMutated,
  onOpenShareModal,
}: {
  path: string
  onClose: () => void
  onMutated: () => void
  onOpenShareModal: (path: string) => void
}) {
  const [tab, setTab] = useState<InspectorTab>('props')
  const [meta, setMeta] = useState<FileMetaDetails | null>(null)
  const [versions, setVersions] = useState<FileVersionInfo[]>([])
  const [shares, setShares] = useState<FileShareInfo[]>([])
  const [loading, setLoading] = useState(true)
  const [tagInput, setTagInput] = useState('')
  const [noteDraft, setNoteDraft] = useState('')
  const [customKey, setCustomKey] = useState('')
  const [customVal, setCustomVal] = useState('')
  const [previewVer, setPreviewVer] = useState<{ version: FileVersionInfo; content: string | null } | null>(null)
  const [notice, setNotice] = useState('')

  const reload = useCallback(async () => {
    setLoading(true)
    try {
      const [m, v, s] = await Promise.all([
        fetchFileMetaApi(path),
        listFileVersionsApi(path).catch(() => []),
        listFileSharesApi(path).catch(() => []),
      ])
      setMeta(m)
      setNoteDraft(m.metadata.note)
      setVersions(v)
      setShares(s.filter((item) => !item.revoked))
    } catch {
      setMeta(null)
    } finally {
      setLoading(false)
    }
  }, [path])

  useEffect(() => {
    setPreviewVer(null)
    void reload()
  }, [reload])

  const flash = (msg: string) => {
    setNotice(msg)
    window.setTimeout(() => setNotice(''), 2000)
  }

  const toggleStar = async () => {
    if (!meta) return
    await updateFileMetaApi({ path, starred: !meta.metadata.starred })
    await reload()
    onMutated()
  }

  const addTag = async () => {
    if (!meta || !tagInput.trim()) return
    const next = Array.from(new Set([...meta.metadata.tags, tagInput.trim()]))
    await updateFileMetaApi({ path, tags: next })
    setTagInput('')
    await reload()
    onMutated()
  }

  const removeTag = async (tag: string) => {
    if (!meta) return
    await updateFileMetaApi({ path, tags: meta.metadata.tags.filter((t) => t !== tag) })
    await reload()
    onMutated()
  }

  const saveNote = async () => {
    await updateFileMetaApi({ path, note: noteDraft })
    await reload()
    flash('已保存备注')
  }

  const addCustomField = async () => {
    if (!meta || !customKey.trim()) return
    const next = { ...meta.metadata.custom_meta, [customKey.trim()]: customVal.trim() }
    await updateFileMetaApi({ path, custom_meta: next })
    setCustomKey('')
    setCustomVal('')
    await reload()
    flash('已保存自定义字段')
  }

  const toggleLock = async () => {
    if (!meta) return
    if (meta.lock) {
      await releaseFileLockApi(path, meta.lock.owner)
      flash('已解除编辑锁')
    } else {
      await acquireFileLockApi(path, 'user', '人工编辑锁定中')
      flash('已开启编辑锁定（防 Agent/并发覆盖）')
    }
    await reload()
    onMutated()
  }

  const tabs: Array<{ id: InspectorTab; label: string; icon: typeof Info }> = [
    { id: 'props', label: '属性', icon: Info },
    { id: 'versions', label: `版本 (${versions.length})`, icon: History },
    { id: 'relations', label: '关联', icon: Link2 },
    { id: 'shares', label: `分享 (${shares.length})`, icon: Share2 },
  ]

  return (
    <aside className="flex h-full w-80 shrink-0 flex-col border-s border-border bg-panel text-xs">
      <header className="flex h-11 shrink-0 items-center gap-1 border-b border-border px-2.5">
        <div className="flex min-w-0 flex-1 items-center gap-0.5 overflow-x-auto">
          {tabs.map((t) => {
            const Icon = t.icon
            const active = tab === t.id
            return (
              <button
                key={t.id}
                type="button"
                onClick={() => setTab(t.id)}
                className={`inline-flex h-7 shrink-0 items-center gap-1 rounded-md px-2 text-[11px] transition-colors ${
                  active ? 'bg-accent text-foreground font-medium' : 'text-muted-foreground hover:bg-muted/60'
                }`}
              >
                <Icon size={12} />
                <span>{t.label}</span>
              </button>
            )
          })}
        </div>
        <button
          type="button"
          onClick={onClose}
          title="关闭属性窗格 (])"
          className="inline-flex size-7 shrink-0 items-center justify-center rounded text-muted-foreground hover:bg-accent"
        >
          <X size={14} />
        </button>
      </header>

      {notice && (
        <div className="border-b border-border bg-emerald-500/10 px-3 py-1.5 text-[11px] text-emerald-400">
          {notice}
        </div>
      )}

      <div className="min-h-0 flex-1 overflow-y-auto p-3 space-y-4">
        {loading && <p className="text-muted-foreground">正在读取属性…</p>}
        {!loading && meta && tab === 'props' && (
          <>
            <div className="flex items-start justify-between gap-2">
              <div className="min-w-0">
                <div className="font-medium text-foreground break-all">{meta.name}</div>
                <div className="mt-0.5 font-mono text-[10.5px] text-muted-foreground break-all">{meta.path}</div>
              </div>
              <div className="flex shrink-0 items-center gap-1">
                <button
                  type="button"
                  title={meta.metadata.starred ? '取消收藏' : '加入收藏夹'}
                  onClick={() => void toggleStar()}
                  className="inline-flex size-7 items-center justify-center rounded border border-border hover:bg-accent"
                >
                  <Star size={13} className={meta.metadata.starred ? 'fill-amber-400 text-amber-400' : 'text-muted-foreground'} />
                </button>
                <button
                  type="button"
                  title={meta.lock ? '解除编辑锁定' : '开启编辑锁定'}
                  onClick={() => void toggleLock()}
                  className={`inline-flex size-7 items-center justify-center rounded border ${
                    meta.lock ? 'border-rose-500/40 bg-rose-500/10 text-rose-400' : 'border-border text-muted-foreground hover:bg-accent'
                  }`}
                >
                  {meta.lock ? <Lock size={13} /> : <Unlock size={13} />}
                </button>
              </div>
            </div>

            {meta.lock && (
              <div className="rounded-lg border border-rose-500/30 bg-rose-500/10 px-2.5 py-2 text-[11px] text-rose-300">
                已由 <strong className="font-medium">{meta.lock.owner}</strong> 锁定编辑（{meta.lock.reason || '防止并发覆盖'}）
              </div>
            )}

            <dl className="grid grid-cols-[72px_1fr] gap-y-1.5 text-[11.5px]">
              <dt className="text-muted-foreground">类型</dt>
              <dd className="text-foreground">{meta.kind === 'directory' ? '文件夹' : '文件'}</dd>
              <dt className="text-muted-foreground">大小</dt>
              <dd className="font-mono text-foreground">{meta.kind === 'directory' ? '—' : formatSize(meta.size)}</dd>
              <dt className="text-muted-foreground">修改时间</dt>
              <dd className="text-foreground">{formatTime(meta.modified_at)}</dd>
              {meta.sha256 && (
                <>
                  <dt className="text-muted-foreground">SHA-256</dt>
                  <dd className="flex items-center gap-1 font-mono text-[10.5px] text-muted-foreground">
                    <span className="truncate">{meta.sha256.slice(0, 16)}…</span>
                    <button
                      type="button"
                      onClick={() => {
                        void navigator.clipboard?.writeText(meta.sha256!)
                        flash('已复制完整 SHA-256')
                      }}
                      className="rounded p-0.5 hover:bg-accent"
                    >
                      <Copy size={11} />
                    </button>
                  </dd>
                </>
              )}
            </dl>

            <section className="space-y-2 border-t border-border pt-3">
              <div className="flex items-center gap-1.5 font-medium text-foreground">
                <Tag size={12.5} />
                <span>个人标签</span>
              </div>
              <div className="flex flex-wrap gap-1">
                {meta.metadata.tags.map((t) => (
                  <span
                    key={t}
                    className="inline-flex items-center gap-1 rounded-md border border-border bg-muted/60 px-2 py-0.5 text-[11px]"
                  >
                    <span>{t}</span>
                    <button type="button" onClick={() => void removeTag(t)} className="text-muted-foreground hover:text-destructive">
                      <X size={10} />
                    </button>
                  </span>
                ))}
              </div>
              <div className="flex gap-1">
                <input
                  value={tagInput}
                  onChange={(e) => setTagInput(e.target.value)}
                  onKeyDown={(e) => e.key === 'Enter' && void addTag()}
                  placeholder="添加标签…"
                  className="h-7 flex-1 rounded border border-border bg-background px-2 text-xs outline-none"
                />
                <button
                  type="button"
                  onClick={() => void addTag()}
                  className="inline-flex h-7 items-center rounded border border-border px-2 hover:bg-accent"
                >
                  <Plus size={12} />
                </button>
              </div>
            </section>

            <section className="space-y-2 border-t border-border pt-3">
              <div className="font-medium text-foreground">描述说明（同步供智能体理解）</div>
              <textarea
                rows={3}
                value={noteDraft}
                onChange={(e) => setNoteDraft(e.target.value)}
                placeholder="填写用途、来源或注意事项…"
                className="w-full rounded border border-border bg-background p-2 text-xs outline-none"
              />
              <button
                type="button"
                onClick={() => void saveNote()}
                className="h-7 rounded border border-border px-2.5 text-[11px] hover:bg-accent"
              >
                保存说明
              </button>
            </section>

            <section className="space-y-2 border-t border-border pt-3">
              <div className="font-medium text-foreground">自定义扩展字段</div>
              {Object.entries(meta.metadata.custom_meta).map(([k, v]) => (
                <div key={k} className="flex items-center justify-between gap-2 rounded bg-muted/40 px-2 py-1 text-[11px]">
                  <span className="text-muted-foreground">{k}</span>
                  <span className="truncate font-mono text-foreground">{v}</span>
                </div>
              ))}
              <div className="flex gap-1">
                <input
                  value={customKey}
                  onChange={(e) => setCustomKey(e.target.value)}
                  placeholder="字段名"
                  className="h-7 w-24 rounded border border-border bg-background px-2 text-[11px] outline-none"
                />
                <input
                  value={customVal}
                  onChange={(e) => setCustomVal(e.target.value)}
                  placeholder="值"
                  className="h-7 min-w-0 flex-1 rounded border border-border bg-background px-2 text-[11px] outline-none"
                />
                <button
                  type="button"
                  onClick={() => void addCustomField()}
                  className="inline-flex h-7 items-center rounded border border-border px-2 hover:bg-accent"
                >
                  <Plus size={12} />
                </button>
              </div>
            </section>
          </>
        )}

        {!loading && tab === 'versions' && (
          <div className="space-y-3">
            <div className="flex items-center justify-between">
              <span className="text-muted-foreground">修改或上传覆盖前会自动保留 COW 快照</span>
              <button
                type="button"
                onClick={async () => {
                  await createFileSnapshotApi(path, '手动快照')
                  await reload()
                  flash('已创建版本快照')
                }}
                className="inline-flex h-7 shrink-0 items-center gap-1 rounded border border-border px-2 text-[11px] hover:bg-accent"
              >
                <Camera size={12} />
                <span>拍照快照</span>
              </button>
            </div>
            {versions.length === 0 ? (
              <p className="py-4 text-center text-muted-foreground">暂无历史版本快照</p>
            ) : (
              <div className="space-y-2">
                {versions.map((ver) => (
                  <div key={ver.id} className="rounded-lg border border-border bg-card/60 p-2.5 space-y-1.5">
                    <div className="flex items-center justify-between gap-2">
                      <span className="font-medium text-foreground">{ver.note || '自动快照'}</span>
                      <span className="font-mono text-[10.5px] text-muted-foreground">{formatSize(ver.size)}</span>
                    </div>
                    <div className="text-[10.5px] text-muted-foreground">
                      {ver.actor} · {formatTime(ver.created_at)}
                    </div>
                    <div className="flex items-center gap-1.5 pt-1">
                      <button
                        type="button"
                        onClick={async () => {
                          const res = await readFileVersionApi(ver.id)
                          setPreviewVer({ version: res.version, content: res.content })
                        }}
                        className="rounded border border-border px-2 py-0.5 text-[11px] hover:bg-accent"
                      >
                        查看内容
                      </button>
                      <button
                        type="button"
                        onClick={async () => {
                          await restoreFileVersionApi(ver.id)
                          await reload()
                          onMutated()
                          flash('已回滚到此版本')
                        }}
                        className="inline-flex items-center gap-1 rounded bg-primary/15 px-2 py-0.5 text-[11px] text-primary hover:bg-primary/25"
                      >
                        <RotateCcw size={10.5} />
                        <span>回滚到此版本</span>
                      </button>
                    </div>
                  </div>
                ))}
              </div>
            )}
            {previewVer && (
              <div className="space-y-1.5 rounded-lg border border-border bg-background p-2">
                <div className="flex items-center justify-between text-[11px]">
                  <span className="font-medium">快照预览 · {formatTime(previewVer.version.created_at)}</span>
                  <button type="button" onClick={() => setPreviewVer(null)} className="text-muted-foreground hover:text-foreground">
                    关闭
                  </button>
                </div>
                <pre className="max-h-56 overflow-auto font-mono text-[11px] leading-4 whitespace-pre-wrap">
                  {previewVer.content ?? '（二进制版本，可直接点击「回滚到此版本」恢复）'}
                </pre>
              </div>
            )}
          </div>
        )}

        {!loading && meta && tab === 'relations' && (
          <div className="space-y-4">
            <section className="space-y-2">
              <div className="flex items-center gap-1.5 font-medium text-foreground">
                <CircleDot size={13} className="text-status-running" />
                <span>关联问题与需求 ({meta.relations.issues.length})</span>
              </div>
              {meta.relations.issues.length === 0 ? (
                <p className="text-muted-foreground">暂无关联工单</p>
              ) : (
                meta.relations.issues.map((iss) => (
                  <Link
                    key={iss.task_id ?? iss.id}
                    to="/kanban"
                    search={{ task: String(iss.seq ?? iss.id) }}
                    className="block rounded-lg border border-border bg-card/50 p-2 hover:bg-accent"
                  >
                    <div className="font-medium text-foreground">#{iss.seq ?? iss.id} {iss.title}</div>
                    <div className="text-[10.5px] text-muted-foreground">{iss.kind} · {iss.status}</div>
                  </Link>
                ))
              )}
            </section>
            <section className="space-y-2 border-t border-border pt-3">
              <div className="flex items-center gap-1.5 font-medium text-foreground">
                <BookOpen size={13} className="text-sky-400" />
                <span>关联资料库文档 ({meta.relations.kb_docs.length})</span>
              </div>
              {meta.relations.kb_docs.length === 0 ? (
                <p className="text-muted-foreground">暂无关联知识库文档</p>
              ) : (
                meta.relations.kb_docs.map((doc) => (
                  <Link
                    key={doc.id}
                    to="/library"
                    className="block rounded-lg border border-border bg-card/50 p-2 hover:bg-accent"
                  >
                    <div className="font-medium text-foreground">{doc.title}</div>
                    <div className="truncate font-mono text-[10.5px] text-muted-foreground">{doc.source_path || doc.collection_id}</div>
                  </Link>
                ))
              )}
            </section>
          </div>
        )}

        {!loading && tab === 'shares' && (
          <div className="space-y-3">
            <button
              type="button"
              onClick={() => onOpenShareModal(path)}
              className="inline-flex h-8 w-full items-center justify-center gap-1.5 rounded-lg bg-primary text-xs font-medium text-primary-foreground"
            >
              <Share2 size={13} />
              <span>创建新的可控外链</span>
            </button>
            {shares.length === 0 ? (
              <p className="py-3 text-center text-muted-foreground">当前文件还没有对外分享外链</p>
            ) : (
              shares.map((s) => (
                <div key={s.token} className="rounded-lg border border-border bg-card/50 p-2.5 space-y-1.5">
                  <div className="flex items-center justify-between">
                    <span className="font-medium text-foreground">{s.label || s.token}</span>
                    <span className="rounded bg-muted px-1.5 py-0.5 text-[10px]">
                      {s.mode === 'drop' ? '收集箱' : s.allow_download ? '可下载' : '仅预览'}
                    </span>
                  </div>
                  <div className="text-[10.5px] text-muted-foreground">
                    浏览 {s.view_count} · 下载 {s.download_count}
                    {s.max_downloads > 0 ? `/${s.max_downloads}` : ''}
                    {s.has_password ? ' · 有提取码' : ''}
                  </div>
                  <div className="flex items-center gap-1.5 pt-1">
                    <button
                      type="button"
                      onClick={() => {
                        void navigator.clipboard?.writeText(`${window.location.origin}/s/${s.token}`)
                        flash('已复制外链地址')
                      }}
                      className="rounded border border-border px-2 py-0.5 text-[11px] hover:bg-accent"
                    >
                      复制链接
                    </button>
                    <button
                      type="button"
                      onClick={async () => {
                        await revokeFileShareApi(s.token)
                        await reload()
                        flash('已撤回外链')
                      }}
                      className="rounded border border-border px-2 py-0.5 text-[11px] text-destructive hover:bg-destructive/10"
                    >
                      撤回
                    </button>
                  </div>
                </div>
              ))
            )}
          </div>
        )}
      </div>
    </aside>
  )
}
