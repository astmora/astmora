import {
  ArrowLeft,
  Bold,
  CheckCircle2,
  Code,
  Columns2,
  Eye,
  FileCode2,
  Flame,
  Folder,
  Heading1,
  Heading2,
  Heading3,
  Image as ImageIcon,
  Italic,
  Link2,
  List,
  ListOrdered,
  ListTree,
  Pin,
  PinOff,
  Plus,
  Quote,
  Save,
  Star,
  Strikethrough,
  Table,
  Trash2,
  X,
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import ReactMarkdown from 'react-markdown'
import remarkGfm from 'remark-gfm'

import { CALLOUT_META, extractCallout } from '@/components/chat-markdown-body'
import { createMarkdownCodeComponents } from '@/components/markdown-code'
import { getTagTone } from '@/lib/tag-colors'

import {
  api,
  convertWikilink,
  deleteDocument,
  fetchDocBacklinks,
  markDocumentReviewed,
  mediaUrl,
  normalizeDoc,
  patchDocumentMeta,
  type KbCollection,
  type KbDocument,
  type KbDocumentRawResponse,
  type MediaAsset,
  type NodeBacklinksReport,
} from './api'

type Props = {
  docId?: string
  collectionId?: string
  template?: 'blank' | 'todo' | 'arch'
  initialTitle?: string
  initialContent?: string
  collections: KbCollection[]
  mediaAssets: MediaAsset[]
  onBack?: () => void
  onOpenDoc?: (docId: string, collectionId: string) => void
  onDeleted?: (collectionId?: string) => void
  onSaved: (doc: KbDocument) => void
  onMemoryAdded?: () => void
  onMetaChanged?: () => void
  onNotify: (tone: 'ok' | 'err', text: string) => void
}

const TEMPLATES: Record<'blank' | 'todo' | 'arch', { title: string; content: string }> = {
  blank: {
    title: '未命名文档',
    content: '# 未命名文档\n\n在这里开始记录...\n',
  },
  todo: {
    title: '待办事项清单',
    content:
      '# 待办事项清单\n\n## 今日重点\n\n- [ ] 梳理核心需求\n- [ ] 完成验证测试\n- [ ] 记录关键结论到记忆库\n',
  },
  arch: {
    title: '架构方案与决策',
    content:
      '# 架构方案与决策\n\n## 背景与目标\n\n简述核心问题与验收指标。\n\n## 方案设计\n\n1. 模块边界\n2. 数据流向\n3. 容错降级\n\n## 关键约定\n\n> 将长期生效的架构约定同步沉淀到记忆库。\n',
  },
}

type TocHeading = { level: number; text: string; line: number }

function extractHeadings(md: string): TocHeading[] {
  const out: TocHeading[] = []
  const lines = md.split('\n')
  let inFence = false
  lines.forEach((raw, idx) => {
    const trimmed = raw.trim()
    if (trimmed.startsWith('```')) {
      inFence = !inFence
      return
    }
    if (inFence) return
    const m = /^(#{1,4})\s+(.+)$/.exec(trimmed)
    if (m) {
      out.push({ level: m[1].length, text: m[2].trim(), line: idx + 1 })
    }
  })
  return out
}

function extractImageUrls(md: string): string[] {
  const urls: string[] = []
  const re = /!\[[^\]]*\]\(([^)\s]+)\)/g
  let m: RegExpExecArray | null
  while ((m = re.exec(md)) !== null) {
    if (m[1]) urls.push(m[1])
  }
  return Array.from(new Set(urls))
}

export function LibraryDocEditor({
  docId,
  collectionId,
  template = 'blank',
  initialTitle,
  initialContent,
  collections,
  mediaAssets,
  onBack,
  onOpenDoc,
  onDeleted,
  onSaved,
  onMemoryAdded,
  onMetaChanged,
  onNotify,
}: Props) {
  const [title, setTitle] = useState('')
  const [colId, setColId] = useState(collectionId ?? collections[0]?.id ?? 'default')
  const [content, setContent] = useState('')
  const [tags, setTags] = useState<string[]>([])
  const [starred, setStarred] = useState(false)
  const [pinned, setPinned] = useState(false)
  const [newTagInput, setNewTagInput] = useState('')
  const [docMeta, setDocMeta] = useState<KbDocument | null>(null)
  const [mode, setMode] = useState<'split' | 'edit' | 'preview'>('split')

  // Collapsible right drawer (TOC / Backlinks / Distill)
  const [drawerTab, setDrawerTab] = useState<'closed' | 'toc' | 'backlinks' | 'distill'>('closed')
  const [backlinks, setBacklinks] = useState<NodeBacklinksReport | null>(null)
  const [loadingBacklinks, setLoadingBacklinks] = useState(false)

  const [showImagePicker, setShowImagePicker] = useState(false)
  const [distillText, setDistillText] = useState('')
  const [distillScope, setDistillScope] = useState('user')
  const [distillKind, setDistillKind] = useState<'fact' | 'rule' | 'decision' | 'preference'>('fact')
  const [distilling, setDistilling] = useState(false)
  const [loading, setLoading] = useState(false)
  const [saving, setSaving] = useState(false)
  const [dirty, setDirty] = useState(false)
  const textareaRef = useRef<HTMLTextAreaElement | null>(null)
  const previewRef = useRef<HTMLDivElement | null>(null)

  const loadBacklinks = useCallback(async (id: string) => {
    setLoadingBacklinks(true)
    try {
      const report = await fetchDocBacklinks(id)
      setBacklinks(report)
    } catch {
      setBacklinks(null)
    } finally {
      setLoadingBacklinks(false)
    }
  }, [])

  useEffect(() => {
    if (!docId) {
      const tpl = TEMPLATES[template] ?? TEMPLATES.blank
      setDocMeta(null)
      setTitle(initialTitle ?? tpl.title)
      setContent(initialContent ?? (initialTitle ? `# ${initialTitle}\n\n` : tpl.content))
      setColId(collectionId ?? collections[0]?.id ?? 'default')
      setTags([])
      setStarred(false)
      setPinned(false)
      setBacklinks(null)
      setDirty(true)
      return
    }
    let cancelled = false
    setLoading(true)
    void (async () => {
      try {
        const res = await api<KbDocumentRawResponse>(
          `/api/library/kb/documents/${encodeURIComponent(docId)}/raw`,
        )
        if (cancelled) return
        const norm = normalizeDoc(res.document)
        setDocMeta(norm)
        setTitle(norm.title)
        setColId(norm.collection_id)
        setTags(norm.tags)
        setStarred(norm.starred)
        setPinned(norm.pinned)
        setContent(res.raw_content ?? '')
        setDirty(false)
        void loadBacklinks(norm.id)
      } catch (e) {
        if (!cancelled) onNotify('err', `读取文档失败：${(e as Error).message}`)
      } finally {
        if (!cancelled) setLoading(false)
      }
    })()
    return () => {
      cancelled = true
    }
  }, [docId, collectionId, template, initialTitle, initialContent, collections, loadBacklinks, onNotify])

  const openDistillPanel = () => {
    const el = textareaRef.current
    let candidate = ''
    if (el && el.selectionStart !== el.selectionEnd) {
      candidate = content.slice(el.selectionStart, el.selectionEnd).trim()
    }
    if (!candidate) {
      const firstBody = content
        .split('\n')
        .map((l) => l.trim())
        .find((l) => l.length > 0 && !l.startsWith('#') && !l.startsWith('```'))
      candidate = firstBody ? `${title.trim() ? `${title.trim()}：` : ''}${firstBody}` : title.trim()
    }
    setDistillText(candidate.slice(0, 500))
    setDrawerTab('distill')
  }

  const handleDistillMemory = async () => {
    const clean = distillText.trim()
    if (!clean) return
    setDistilling(true)
    try {
      await api('/api/library/core-memory/items', {
        method: 'POST',
        body: JSON.stringify({
          scope: distillScope.trim() || 'user',
          kind: distillKind,
          tier: 'hot',
          pinned: false,
          content: clean,
        }),
      })
      setDistillText('')
      onMemoryAdded?.()
      onNotify('ok', '已沉淀为长期记忆并写入 JSONL / Markdown 镜像')
    } catch (e) {
      onNotify('err', `沉淀记忆失败：${(e as Error).message}`)
    } finally {
      setDistilling(false)
    }
  }

  const scrollToHeading = (headingIndex: number) => {
    const container = previewRef.current
    if (!container) return
    const nodes = container.querySelectorAll('h1, h2, h3, h4')
    const target = nodes[headingIndex]
    if (target instanceof HTMLElement) {
      target.scrollIntoView({ behavior: 'smooth', block: 'start' })
    }
  }

  const insertSnippet = (before: string, after = '', placeholder = '') => {
    const el = textareaRef.current
    if (!el) {
      setContent((prev) => `${prev}${before}${placeholder}${after}`)
      setDirty(true)
      return
    }
    const start = el.selectionStart ?? content.length
    const end = el.selectionEnd ?? content.length
    const selected = content.slice(start, end) || placeholder
    const next = `${content.slice(0, start)}${before}${selected}${after}${content.slice(end)}`
    setContent(next)
    setDirty(true)
    requestAnimationFrame(() => {
      el.focus()
      const cursor = start + before.length + selected.length
      el.setSelectionRange(cursor, cursor)
    })
  }

  const handlePatchMeta = async (patch: {
    collection_id?: string
    tags?: string[]
    starred?: boolean
    pinned?: boolean
  }) => {
    if (!docMeta?.id) return
    try {
      const updated = await patchDocumentMeta(docMeta.id, patch)
      setDocMeta(updated)
      setTags(updated.tags)
      setStarred(updated.starred)
      setPinned(updated.pinned)
      setColId(updated.collection_id)
      onMetaChanged?.()
    } catch (e) {
      onNotify('err', `更新属性失败：${(e as Error).message}`)
    }
  }

  const handleAddTag = async () => {
    const clean = newTagInput.trim().replace(/^#+/, '').trim()
    if (!clean) return
    if (tags.some((t) => t.toLowerCase() === clean.toLowerCase())) {
      setNewTagInput('')
      return
    }
    const next = [...tags, clean]
    setTags(next)
    setNewTagInput('')
    if (docMeta?.id) {
      await handlePatchMeta({ tags: next })
    }
  }

  const handleRemoveTag = async (tag: string) => {
    const next = tags.filter((t) => t !== tag)
    setTags(next)
    if (docMeta?.id) {
      await handlePatchMeta({ tags: next })
    }
  }

  const handleMarkReviewed = async () => {
    if (!docMeta?.id) return
    try {
      const updated = await markDocumentReviewed(docMeta.id)
      setDocMeta(updated)
      onMetaChanged?.()
      onNotify('ok', '已标记文档为已复核')
    } catch (e) {
      onNotify('err', (e as Error).message)
    }
  }

  const handleDelete = async () => {
    if (!docMeta?.id) return
    if (!window.confirm(`确定删除文档「${docMeta.title}」？`)) return
    try {
      await deleteDocument(docMeta.id)
      onNotify('ok', `已删除文档「${docMeta.title}」`)
      onDeleted?.(docMeta.collection_id)
    } catch (e) {
      onNotify('err', (e as Error).message)
    }
  }

  const handleSave = async () => {
    const cleanTitle = title.trim() || '未命名文档'
    const cleanContent = content.trim()
    if (!cleanContent) {
      onNotify('err', '文档内容不能为空')
      return
    }
    setSaving(true)
    try {
      const targetCol = colId || 'default'
      if (!collections.some((c) => c.id === targetCol)) {
        await api('/api/library/kb/collections', {
          method: 'POST',
          body: JSON.stringify({
            id: targetCol,
            name: targetCol === 'default' ? '默认空间' : targetCol,
            description: '资料库文档集合',
            scope: 'user',
          }),
        }).catch(() => undefined)
      }
      const res = await api<{ document?: KbDocument; outcome?: { document: KbDocument } }>(
        '/api/library/kb/documents',
        {
          method: 'POST',
          body: JSON.stringify({
            collection_id: targetCol,
            title: cleanTitle,
            source_path: docMeta?.source_path || `${cleanTitle}.md`,
            authority: docMeta?.authority || 'imported',
            content: cleanContent,
            tags,
            starred,
            pinned,
          }),
        },
      )
      const rawDoc = res.outcome?.document ?? res.document
      if (rawDoc) {
        const savedDoc = normalizeDoc(rawDoc)
        setDocMeta(savedDoc)
        onSaved(savedDoc)
        void loadBacklinks(savedDoc.id)
      }
      setDirty(false)
      onNotify('ok', `已保存文档「${cleanTitle}」并同步向量索引`)
    } catch (e) {
      onNotify('err', `保存失败：${(e as Error).message}`)
    } finally {
      setSaving(false)
    }
  }

  const handleConvertUnlinked = async (sourceDocId: string, mentionTitle: string) => {
    try {
      await convertWikilink(sourceDocId, mentionTitle)
      onNotify('ok', `已将提及转化为 [[${mentionTitle}]] 双向链接`)
      if (docMeta?.id) void loadBacklinks(docMeta.id)
    } catch (e) {
      onNotify('err', (e as Error).message)
    }
  }

  const linesCount = useMemo(() => content.split('\n').length, [content])
  const charsCount = content.length
  const headings = useMemo(() => extractHeadings(content), [content])
  const refImages = useMemo(() => extractImageUrls(content), [content])
  const backlinkTotal =
    (backlinks?.linked_mentions.length ?? 0) +
    (backlinks?.outgoing_links.length ?? 0) +
    (backlinks?.unlinked_mentions.length ?? 0)

  const previewMarkdownComponents = useMemo(
    () => ({
      ...createMarkdownCodeComponents({ compact: false }),
      img: ({ src, alt, ...props }: { src?: string; alt?: string } & Record<string, unknown>) => (
        <img
          src={typeof src === 'string' && src.startsWith('/') ? mediaUrl(src) : src}
          alt={alt ?? ''}
          {...props}
        />
      ),
      blockquote: ({ children }: { children?: ReactNode }) => {
        const callout = extractCallout(children)
        if (callout) {
          const meta = CALLOUT_META[callout.kind] ?? CALLOUT_META.NOTE
          const { Icon } = meta
          return (
            <blockquote
              data-callout={callout.kind.toLowerCase()}
              className={`my-3.5 rounded-xl border px-4 py-3 text-[13.5px] leading-[1.7] text-foreground/92 ${meta.surface}`}
            >
              <div
                className={`mb-1.5 flex items-center gap-1.5 text-[11.5px] font-semibold tracking-wide ${meta.accent}`}
              >
                <Icon size={14} strokeWidth={1.75} className="shrink-0" />
                <span>{meta.label}</span>
              </div>
              {callout.content}
            </blockquote>
          )
        }
        return <blockquote>{children}</blockquote>
      },
    }),
    [],
  )

  if (loading) {
    return (
      <div className="flex h-full flex-1 items-center justify-center text-sm text-muted-foreground">
        正在加载文档...
      </div>
    )
  }

  return (
    <div className="flex h-full min-h-0 flex-1 flex-col bg-background">
      {/* Slim Top Pill-Grouped Formatting & Action Bar */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border/75 bg-background/95 px-4 py-2">
        <div className="flex min-w-0 flex-1 items-center gap-2">
          {onBack && (
            <button
              type="button"
              title="返回文档列表"
              onClick={onBack}
              className="inline-flex size-8 items-center justify-center rounded-full border border-border/75 bg-background text-muted-foreground shadow-[0_1px_2px_rgba(0,0,0,0.025)] transition hover:bg-muted hover:text-foreground dark:shadow-none"
            >
              <ArrowLeft className="size-4" />
            </button>
          )}

          <div
            className="hidden flex-wrap items-center gap-0.5 rounded-full border border-border/75 bg-panel/60 px-1.5 py-0.5 shadow-[0_1px_2px_rgba(0,0,0,0.025)] dark:shadow-none sm:flex"
            role="toolbar"
            aria-label="Markdown 格式工具栏"
          >
            <button
              type="button"
              title="一级标题"
              onClick={() => insertSnippet('\n# ', '', '一级标题')}
              className="rounded-full p-1.5 text-muted-foreground transition hover:bg-background hover:text-foreground"
            >
              <Heading1 className="size-3.5" />
            </button>
            <button
              type="button"
              title="二级标题"
              onClick={() => insertSnippet('\n## ', '', '二级标题')}
              className="rounded-full p-1.5 text-muted-foreground transition hover:bg-background hover:text-foreground"
            >
              <Heading2 className="size-3.5" />
            </button>
            <button
              type="button"
              title="三级标题"
              onClick={() => insertSnippet('\n### ', '', '三级标题')}
              className="rounded-full p-1.5 text-muted-foreground transition hover:bg-background hover:text-foreground"
            >
              <Heading3 className="size-3.5" />
            </button>
            <div className="mx-0.5 h-3.5 w-px bg-border/80" />
            <button
              type="button"
              title="加粗"
              onClick={() => insertSnippet('**', '**', '加粗文字')}
              className="rounded-full p-1.5 text-muted-foreground transition hover:bg-background hover:text-foreground"
            >
              <Bold className="size-3.5" />
            </button>
            <button
              type="button"
              title="斜体"
              onClick={() => insertSnippet('*', '*', '斜体文字')}
              className="rounded-full p-1.5 text-muted-foreground transition hover:bg-background hover:text-foreground"
            >
              <Italic className="size-3.5" />
            </button>
            <button
              type="button"
              title="删除线"
              onClick={() => insertSnippet('~~', '~~', '删除线')}
              className="rounded-full p-1.5 text-muted-foreground transition hover:bg-background hover:text-foreground"
            >
              <Strikethrough className="size-3.5" />
            </button>
            <div className="mx-0.5 h-3.5 w-px bg-border/80" />
            <button
              type="button"
              title="引用"
              onClick={() => insertSnippet('\n> ', '', '引用内容')}
              className="rounded-full p-1.5 text-muted-foreground transition hover:bg-background hover:text-foreground"
            >
              <Quote className="size-3.5" />
            </button>
            <button
              type="button"
              title="无序列表"
              onClick={() => insertSnippet('\n- ', '', '列表项')}
              className="rounded-full p-1.5 text-muted-foreground transition hover:bg-background hover:text-foreground"
            >
              <List className="size-3.5" />
            </button>
            <button
              type="button"
              title="有序列表"
              onClick={() => insertSnippet('\n1. ', '', '步骤')}
              className="rounded-full p-1.5 text-muted-foreground transition hover:bg-background hover:text-foreground"
            >
              <ListOrdered className="size-3.5" />
            </button>
            <button
              type="button"
              title="表格"
              onClick={() =>
                insertSnippet('\n| 列1 | 列2 |\n| :--- | :--- |\n| 内容 | 内容 |\n')
              }
              className="rounded-full p-1.5 text-muted-foreground transition hover:bg-background hover:text-foreground"
            >
              <Table className="size-3.5" />
            </button>
            <button
              type="button"
              title="代码块"
              onClick={() => insertSnippet('\n```\n', '\n```\n', 'code')}
              className="rounded-full p-1.5 text-muted-foreground transition hover:bg-background hover:text-foreground"
            >
              <Code className="size-3.5" />
            </button>
            <div className="relative">
              <button
                type="button"
                title="从素材库插入图片"
                onClick={() => setShowImagePicker((v) => !v)}
                className="rounded-full p-1.5 text-muted-foreground transition hover:bg-background hover:text-foreground"
              >
                <ImageIcon className="size-3.5" />
              </button>
              {showImagePicker && (
                <>
                  <div
                    className="fixed inset-0 z-20"
                    onClick={() => setShowImagePicker(false)}
                  />
                  <div className="absolute left-0 top-9 z-30 max-h-64 w-64 overflow-y-auto rounded-xl border border-border bg-popover p-2 shadow-xl">
                    <div className="mb-1.5 text-[11px] font-medium text-muted-foreground">
                      选择素材图片插入
                    </div>
                    {mediaAssets.filter((a) => a.media_kind === 'image').length === 0 ? (
                      <div className="py-4 text-center text-xs text-muted-foreground">暂无图片</div>
                    ) : (
                      <div className="grid grid-cols-3 gap-1.5">
                        {mediaAssets
                          .filter((a) => a.media_kind === 'image')
                          .slice(0, 18)
                          .map((a) => (
                            <button
                              key={a.id}
                              type="button"
                              onClick={() => {
                                insertSnippet(
                                  `\n![${a.title || a.filename}](${mediaUrl(a.file_url)})\n`,
                                )
                                setShowImagePicker(false)
                              }}
                              className="aspect-square overflow-hidden rounded-md border border-border hover:border-[var(--brand)]"
                            >
                              {a.thumb_url ? (
                                <img
                                  src={mediaUrl(a.thumb_url)}
                                  alt={a.filename}
                                  className="size-full object-cover"
                                />
                              ) : (
                                <span className="text-[10px]">{a.filename}</span>
                              )}
                            </button>
                          ))}
                      </div>
                    )}
                  </div>
                </>
              )}
            </div>
          </div>
        </div>

        {/* Right Pill-Grouped Mode Switch + Drawer Tabs + Save */}
        <div className="flex items-center gap-1.5">
          <div
            role="group"
            aria-label="编辑视图切换"
            className="inline-flex rounded-full border border-border/80 bg-muted/65 p-0.5 text-xs"
          >
            <button
              type="button"
              title="仅源码"
              onClick={() => setMode('edit')}
              className={`rounded-full p-1.5 transition-all ${
                mode === 'edit'
                  ? 'bg-background text-foreground shadow-2xs ring-1 ring-border/60'
                  : 'text-muted-foreground hover:text-foreground'
              }`}
            >
              <FileCode2 className="size-3.5" />
            </button>
            <button
              type="button"
              title="双栏分屏"
              onClick={() => setMode('split')}
              className={`rounded-full p-1.5 transition-all ${
                mode === 'split'
                  ? 'bg-background text-foreground shadow-2xs ring-1 ring-border/60'
                  : 'text-muted-foreground hover:text-foreground'
              }`}
            >
              <Columns2 className="size-3.5" />
            </button>
            <button
              type="button"
              title="仅预览"
              onClick={() => setMode('preview')}
              className={`rounded-full p-1.5 transition-all ${
                mode === 'preview'
                  ? 'bg-background text-foreground shadow-2xs ring-1 ring-border/60'
                  : 'text-muted-foreground hover:text-foreground'
              }`}
            >
              <Eye className="size-3.5" />
            </button>
          </div>

          <button
            type="button"
            title="文档大纲与图片"
            onClick={() => setDrawerTab((d) => (d === 'toc' ? 'closed' : 'toc'))}
            className={`inline-flex size-8 items-center justify-center rounded-full border transition ${
              drawerTab === 'toc'
                ? 'border-[var(--list-selected-border)] bg-[var(--list-selected)] text-[var(--brand-bright)]'
                : 'border-border/80 bg-background text-muted-foreground hover:text-foreground'
            }`}
          >
            <ListTree className="size-3.5" />
          </button>

          {docMeta?.id && (
            <button
              type="button"
              title="双向链接与血缘关系"
              onClick={() => setDrawerTab((d) => (d === 'backlinks' ? 'closed' : 'backlinks'))}
              className={`inline-flex h-8 items-center gap-1 rounded-full border px-2.5 text-xs transition ${
                drawerTab === 'backlinks'
                  ? 'border-[var(--list-selected-border)] bg-[var(--list-selected)] text-[var(--brand-bright)]'
                  : 'border-border/80 bg-background text-muted-foreground hover:text-foreground'
              }`}
            >
              <Link2 className="size-3.5" />
              <span className="hidden md:inline">反链</span>
              {backlinkTotal > 0 && (
                <span className="rounded-full bg-muted px-1.5 text-[10px] tabular-nums">
                  {backlinkTotal}
                </span>
              )}
            </button>
          )}

          <button
            type="button"
            title="沉淀为长期记忆"
            onClick={() => {
              if (drawerTab === 'distill') setDrawerTab('closed')
              else openDistillPanel()
            }}
            className={`inline-flex h-8 items-center gap-1 rounded-full border px-3 text-xs transition ${
              drawerTab === 'distill'
                ? 'border-[var(--list-selected-border)] bg-[var(--list-selected)] text-[var(--brand-bright)]'
                : 'border-border/80 bg-background text-foreground hover:bg-muted/70'
            }`}
          >
            <Flame className="size-3.5 text-[var(--brand-bright)]" />
            <span className="hidden sm:inline">沉淀记忆</span>
          </button>

          <button
            type="button"
            disabled={saving}
            onClick={() => void handleSave()}
            className="inline-flex h-8 items-center gap-1.5 rounded-full bg-[var(--brand)] px-3.5 text-xs font-medium text-white shadow-xs transition hover:opacity-90 disabled:opacity-50"
          >
            <Save className="size-3.5" />
            <span>{saving ? '保存中...' : dirty ? '保存*' : '已保存'}</span>
          </button>
        </div>
      </div>

      {/* Document Title & Inline Metadata Pill Bar */}
      <div className="shrink-0 border-b border-border/65 bg-background px-6 pt-4 pb-3">
        <div className={mode === 'split' ? 'w-full' : 'mx-auto max-w-3xl'}>
          <input
            value={title}
            onChange={(e) => {
              setTitle(e.target.value)
              setDirty(true)
            }}
            placeholder="输入文档标题..."
            className="w-full bg-transparent text-[21px] font-bold tracking-tight text-foreground outline-none placeholder:text-muted-foreground/55"
          />

          <div
            data-doc-meta-pills="true"
            className="mt-2.5 flex flex-wrap items-center gap-1.5 text-xs"
          >
            {/* Collection Pill */}
            <label className="inline-flex h-6.5 items-center gap-1.5 rounded-full border border-border/80 bg-card px-2.5 text-[11px] text-foreground/85 transition hover:border-border-accent focus-within:border-brand/60 focus-within:ring-[3px] focus-within:ring-brand/15">
              <Folder className="size-3 shrink-0 text-[var(--brand-bright)]" />
              <select
                data-select-variant="bare"
                value={colId}
                onChange={(e) => {
                  const nextCol = e.target.value
                  setColId(nextCol)
                  if (docMeta?.id) void handlePatchMeta({ collection_id: nextCol })
                  else setDirty(true)
                }}
                className="cursor-pointer bg-transparent text-[11px] font-medium text-foreground outline-none"
                title="所属文档集合"
              >
                {collections.map((c) => (
                  <option key={c.id} value={c.id}>
                    {c.name}
                  </option>
                ))}
              </select>
            </label>

            {/* Starred Pill */}
            <button
              type="button"
              title={starred ? '取消收藏' : '收藏文档'}
              onClick={() => {
                const next = !starred
                setStarred(next)
                if (docMeta?.id) void handlePatchMeta({ starred: next })
                else setDirty(true)
              }}
              className={`inline-flex h-6.5 items-center gap-1 rounded-full border px-2.5 text-[11px] transition ${
                starred
                  ? 'border-amber-500/35 bg-amber-500/10 font-medium text-amber-700 dark:text-amber-300'
                  : 'border-border/80 bg-card text-muted-foreground hover:border-border-accent hover:text-foreground'
              }`}
            >
              <Star className={`size-3 ${starred ? 'fill-amber-400 text-amber-400' : ''}`} />
              <span>{starred ? '已收藏' : '收藏'}</span>
            </button>

            {/* Pinned Pill */}
            <button
              type="button"
              title={pinned ? '取消置顶' : '置顶文档'}
              onClick={() => {
                const next = !pinned
                setPinned(next)
                if (docMeta?.id) void handlePatchMeta({ pinned: next })
                else setDirty(true)
              }}
              className={`inline-flex h-6.5 items-center gap-1 rounded-full border px-2.5 text-[11px] transition ${
                pinned
                  ? 'border-[var(--list-selected-border)] bg-[var(--list-selected)] font-medium text-[var(--brand-bright)]'
                  : 'border-border/80 bg-card text-muted-foreground hover:border-border-accent hover:text-foreground'
              }`}
            >
              {pinned ? <PinOff className="size-3" /> : <Pin className="size-3" />}
              <span>{pinned ? '已置顶' : '置顶'}</span>
            </button>

            {docMeta?.status === 'needs_review' && (
              <button
                type="button"
                onClick={() => void handleMarkReviewed()}
                className="inline-flex h-6.5 items-center gap-1 rounded-full border border-amber-500/35 bg-amber-500/12 px-2.5 text-[11px] font-medium text-amber-700 hover:bg-amber-500/20 dark:text-amber-300"
              >
                <CheckCircle2 className="size-3" />
                <span>标记已复核</span>
              </button>
            )}

            <span className="mx-0.5 h-3.5 w-px bg-border/80" />

            {/* Colored-Dot Tags Editor */}
            {tags.map((t) => {
              const tone = getTagTone(t)
              return (
                <span
                  key={t}
                  className={`inline-flex h-6.5 items-center gap-1.5 rounded-full border px-2.5 text-[11px] font-medium ${tone.pill}`}
                >
                  <span className={`size-1.5 shrink-0 rounded-full ${tone.dot}`} />
                  <span>{t}</span>
                  <button
                    type="button"
                    aria-label={`移除标签 ${t}`}
                    onClick={() => void handleRemoveTag(t)}
                    className="opacity-65 transition hover:opacity-100"
                  >
                    <X className="size-2.5" />
                  </button>
                </span>
              )
            })}
            <div className="inline-flex h-6.5 items-center rounded-full border border-dashed border-border/90 bg-card/60 px-2.5 transition focus-within:border-[var(--list-selected-border)] focus-within:bg-background">
              <input
                value={newTagInput}
                onChange={(e) => setNewTagInput(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') {
                    e.preventDefault()
                    void handleAddTag()
                  }
                }}
                placeholder="+ 添加标签"
                className="w-20 bg-transparent text-[11px] text-foreground outline-none placeholder:text-muted-foreground"
              />
              {newTagInput.trim() && (
                <button
                  type="button"
                  onClick={() => void handleAddTag()}
                  className="text-[var(--brand-bright)]"
                >
                  <Plus className="size-3" />
                </button>
              )}
            </div>

            {/* Subtle Stats & Delete */}
            <div className="ml-auto flex items-center gap-2 text-[11px] tabular-nums text-extra-muted">
              <span className="hidden sm:inline">
                {charsCount} 字 · {linesCount} 行
              </span>
              {docMeta?.id && (
                <button
                  type="button"
                  title="删除文档"
                  onClick={() => void handleDelete()}
                  className="inline-flex size-6.5 items-center justify-center rounded-full border border-border/80 bg-card text-muted-foreground transition hover:border-destructive/45 hover:text-destructive"
                >
                  <Trash2 className="size-3" />
                </button>
              )}
            </div>
          </div>
        </div>
      </div>

      {/* Main Split Workspace + Optional Right Drawer */}
      <div className="relative flex min-h-0 flex-1 overflow-hidden">
        {(mode === 'split' || mode === 'edit') && (
          <div
            className={`flex min-h-0 flex-1 overflow-hidden ${
              mode === 'split' ? 'border-r border-border/75' : ''
            }`}
          >
            <div className="hidden w-11 shrink-0 select-none overflow-hidden border-r border-border/50 bg-panel/35 py-4 pr-2.5 text-right font-mono text-[11px] leading-[1.72] text-muted-foreground/55 sm:block">
              {Array.from({ length: Math.min(linesCount, 500) }, (_, i) => (
                <div key={i}>{i + 1}</div>
              ))}
            </div>
            <textarea
              ref={textareaRef}
              value={content}
              onChange={(e) => {
                setContent(e.target.value)
                setDirty(true)
              }}
              onKeyDown={(e) => {
                if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 's') {
                  e.preventDefault()
                  void handleSave()
                }
              }}
              spellCheck={false}
              placeholder="使用 Markdown 编写文档（支持 [[双向链接]]、> [!TIP] 提示卡片与 Ctrl/Cmd + S 保存）..."
              className="h-full w-full resize-none bg-background px-5 py-4 font-mono text-[13px] leading-[1.72] text-foreground outline-none"
            />
          </div>
        )}

        {(mode === 'split' || mode === 'preview') && (
          <div ref={previewRef} className="relative min-h-0 flex-1 overflow-y-auto px-8 py-6">
            <article className="library-prose mx-auto max-w-3xl text-[14.5px]">
              <ReactMarkdown
                remarkPlugins={[remarkGfm]}
                components={previewMarkdownComponents as never}
              >
                {content}
              </ReactMarkdown>
            </article>
          </div>
        )}

        {/* Right Collapsible 3-Tab Auxiliary Drawer */}
        {drawerTab !== 'closed' && (
          <aside className="flex w-72 shrink-0 flex-col border-l border-border bg-panel/60">
            <div className="flex items-center justify-between border-b border-border px-3 py-2 text-xs">
              <div className="flex gap-1">
                <button
                  type="button"
                  onClick={() => setDrawerTab('toc')}
                  className={`rounded px-2 py-1 ${
                    drawerTab === 'toc' ? 'bg-background font-medium text-foreground shadow-2xs' : 'text-muted-foreground'
                  }`}
                >
                  大纲
                </button>
                {docMeta?.id && (
                  <button
                    type="button"
                    onClick={() => setDrawerTab('backlinks')}
                    className={`rounded px-2 py-1 ${
                      drawerTab === 'backlinks' ? 'bg-background font-medium text-foreground shadow-2xs' : 'text-muted-foreground'
                    }`}
                  >
                    反链
                  </button>
                )}
                <button
                  type="button"
                  onClick={openDistillPanel}
                  className={`rounded px-2 py-1 ${
                    drawerTab === 'distill' ? 'bg-background font-medium text-foreground shadow-2xs' : 'text-muted-foreground'
                  }`}
                >
                  沉淀
                </button>
              </div>
              <button
                type="button"
                onClick={() => setDrawerTab('closed')}
                className="text-muted-foreground hover:text-foreground"
              >
                <X className="size-3.5" />
              </button>
            </div>

            <div className="flex-1 overflow-y-auto p-3 text-xs">
              {drawerTab === 'toc' && (
                <div className="space-y-4">
                  <div>
                    <div className="mb-1.5 text-[11px] font-medium text-muted-foreground">
                      目录大纲
                    </div>
                    {headings.length === 0 ? (
                      <div className="text-muted-foreground">暂无 Markdown 标题</div>
                    ) : (
                      <div className="space-y-1">
                        {headings.map((h, i) => (
                          <button
                            key={`${h.line}-${i}`}
                            type="button"
                            onClick={() => scrollToHeading(i)}
                            style={{ paddingLeft: `${(h.level - 1) * 10}px` }}
                            className="block w-full truncate rounded px-1.5 py-1 text-left text-foreground hover:bg-muted"
                          >
                            {h.text}
                          </button>
                        ))}
                      </div>
                    )}
                  </div>
                  {refImages.length > 0 && (
                    <div>
                      <div className="mb-1.5 text-[11px] font-medium text-muted-foreground">
                        引用图片 ({refImages.length})
                      </div>
                      <div className="grid grid-cols-3 gap-1.5">
                        {refImages.slice(0, 9).map((src) => (
                          <img
                            key={src}
                            src={src.startsWith('/') ? mediaUrl(src) : src}
                            alt=""
                            className="h-14 w-full rounded border border-border object-cover"
                          />
                        ))}
                      </div>
                    </div>
                  )}
                </div>
              )}

              {drawerTab === 'backlinks' && (
                <div className="space-y-4">
                  {loadingBacklinks ? (
                    <div className="text-muted-foreground">正在分析知识连接...</div>
                  ) : !backlinks ? (
                    <div className="text-muted-foreground">暂无关联数据</div>
                  ) : (
                    <>
                      {backlinks.entities.length > 0 && (
                        <div>
                          <div className="mb-1.5 text-[11px] font-medium text-muted-foreground">
                            抽取实体 ({backlinks.entities.length})
                          </div>
                          <div className="flex flex-wrap gap-1">
                            {backlinks.entities.map((ent) => (
                              <span
                                key={ent}
                                className="rounded bg-background px-2 py-0.5 text-[11px] ring-1 ring-border"
                              >
                                {ent}
                              </span>
                            ))}
                          </div>
                        </div>
                      )}

                      <div>
                        <div className="mb-1.5 text-[11px] font-medium text-muted-foreground">
                          正向链接 ({backlinks.outgoing_links.length})
                        </div>
                        {backlinks.outgoing_links.length === 0 ? (
                          <div className="text-[11px] text-muted-foreground/70">无 [[wikilink]] 出链</div>
                        ) : (
                          <div className="space-y-1">
                            {backlinks.outgoing_links.map((o, i) => (
                              <button
                                key={i}
                                type="button"
                                disabled={!o.resolved_doc_id || !onOpenDoc}
                                onClick={() => {
                                  if (o.resolved_doc_id && onOpenDoc) {
                                    onOpenDoc(o.resolved_doc_id, colId)
                                  }
                                }}
                                className="flex w-full items-center justify-between rounded border border-border bg-background px-2 py-1 text-left disabled:opacity-60 hover:border-foreground/30"
                              >
                                <span className="truncate font-medium">
                                  [[{o.resolved_title ?? o.target_text}]]
                                </span>
                                <span className="text-[10px] text-muted-foreground">
                                  {o.exists ? '已存在' : '未创建'}
                                </span>
                              </button>
                            ))}
                          </div>
                        )}
                      </div>

                      <div>
                        <div className="mb-1.5 text-[11px] font-medium text-muted-foreground">
                          反向链接 ({backlinks.linked_mentions.length})
                        </div>
                        {backlinks.linked_mentions.length === 0 ? (
                          <div className="text-[11px] text-muted-foreground/70">暂无其他文档引用</div>
                        ) : (
                          <div className="space-y-1.5">
                            {backlinks.linked_mentions.map((ref, i) => (
                              <div
                                key={i}
                                onClick={() => onOpenDoc?.(ref.node_id, colId)}
                                className="cursor-pointer rounded border border-border bg-background p-2 hover:border-foreground/30"
                              >
                                <div className="font-medium text-foreground">{ref.label}</div>
                                <p className="mt-0.5 line-clamp-2 text-[11px] text-muted-foreground">
                                  {ref.snippet}
                                </p>
                              </div>
                            ))}
                          </div>
                        )}
                      </div>

                      {backlinks.unlinked_mentions.length > 0 && (
                        <div>
                          <div className="mb-1.5 text-[11px] font-medium text-muted-foreground">
                            未链接提及 ({backlinks.unlinked_mentions.length})
                          </div>
                          <div className="space-y-1.5">
                            {backlinks.unlinked_mentions.map((um, i) => (
                              <div
                                key={i}
                                className="rounded border border-border bg-background p-2"
                              >
                                <div className="flex items-center justify-between gap-1">
                                  <span className="truncate font-medium text-foreground">
                                    {um.source_title}
                                  </span>
                                  <button
                                    type="button"
                                    onClick={() =>
                                      void handleConvertUnlinked(um.source_doc_id, um.matched_text)
                                    }
                                    className="shrink-0 rounded bg-[var(--brand)]/15 px-1.5 py-0.5 text-[10px] text-[var(--brand-bright)] hover:bg-[var(--brand)]/25"
                                  >
                                    转为双链
                                  </button>
                                </div>
                                <p className="mt-1 line-clamp-2 text-[11px] text-muted-foreground">
                                  {um.snippet}
                                </p>
                              </div>
                            ))}
                          </div>
                        </div>
                      )}
                    </>
                  )}
                </div>
              )}

              {drawerTab === 'distill' && (
                <div className="space-y-2.5">
                  <div className="font-medium text-foreground">将文档要点沉淀为长期记忆</div>
                  <input
                    value={distillScope}
                    onChange={(e) => setDistillScope(e.target.value)}
                    placeholder="scope (user / workspace:...)"
                    className="w-full rounded-md border border-border bg-background px-2.5 py-1.5 text-foreground outline-none"
                  />
                  <select
                    value={distillKind}
                    onChange={(e) =>
                      setDistillKind(e.target.value as 'fact' | 'rule' | 'decision' | 'preference')
                    }
                    className="h-8 w-full rounded-md border border-border bg-background px-2.5 text-xs text-foreground outline-none"
                  >
                    <option value="fact">事实 fact</option>
                    <option value="rule">规范 rule</option>
                    <option value="decision">决策 decision</option>
                    <option value="preference">偏好 preference</option>
                  </select>
                  <textarea
                    rows={5}
                    value={distillText}
                    onChange={(e) => setDistillText(e.target.value)}
                    placeholder="编辑要沉淀的核心结论..."
                    className="w-full rounded-md border border-border bg-background p-2 text-foreground outline-none"
                  />
                  <button
                    type="button"
                    disabled={distilling || !distillText.trim()}
                    onClick={() => void handleDistillMemory()}
                    className="w-full rounded-lg bg-[var(--brand)] py-1.5 text-xs font-medium text-white disabled:opacity-50"
                  >
                    {distilling ? '写入中...' : '写入核心记忆'}
                  </button>
                </div>
              )}
            </div>
          </aside>
        )}
      </div>

      {/* Bottom Slim Status Bar */}
      <footer className="flex h-7 shrink-0 items-center justify-between border-t border-border bg-panel px-4 text-[11px] text-muted-foreground">
        <div className="flex items-center gap-3">
          <span>{collections.find((c) => c.id === colId)?.name ?? colId}</span>
          {docMeta?.id && <span className="font-mono">v{docMeta.version}</span>}
          <span>行数: {linesCount}</span>
          <span>字数: {charsCount}</span>
          {docMeta?.updated_at && (
            <span className="hidden sm:inline">
              最后修改: {new Date(docMeta.updated_at).toLocaleString()}
            </span>
          )}
        </div>
        <span>{mode === 'split' ? '双栏实时预览' : mode === 'edit' ? '源码模式' : '阅读模式'}</span>
      </footer>
    </div>
  )
}
