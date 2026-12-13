import { Check, ChevronDown, Sparkles } from 'lucide-react'
import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react'

import { saveTextFileApi } from '@/lib/file-ops'
import {
  extFromPath,
  matchingViewersForPath,
  resolveDefaultViewer,
  setViewerDefaultForExt,
  type FileViewerId,
} from '@/lib/file-viewers'
import { apiUrl } from '@/server-base'

import { ArchiveViewer } from './ArchiveViewer'
import { CsvTableViewer } from './CsvTableViewer'
import { FlowchartEditor } from './FlowchartEditor'
import { HexViewer } from './HexViewer'
import { HtmlPreviewViewer } from './HtmlPreviewViewer'
import { ImageViewer } from './ImageViewer'
import { MindMapEditor } from './MindMapEditor'
import { OfficeViewer } from './OfficeViewer'
import { WhiteboardEditor } from './WhiteboardEditor'

export type TextPayload = {
  content: string
  revision: string
  writable: boolean
  maxTextSize: number
}

function contentHref(client: string, path: string) {
  const qs = new URLSearchParams({ path })
  if (client) return apiUrl(`/api/clients/${encodeURIComponent(client)}/files/content?${qs.toString()}`)
  return apiUrl(`/api/files/content?${qs.toString()}`)
}

function previewHref(client: string, path: string) {
  const qs = new URLSearchParams({ path })
  if (client) return apiUrl(`/api/clients/${encodeURIComponent(client)}/files/preview?${qs.toString()}`)
  return apiUrl(`/api/files/preview?${qs.toString()}`)
}

export function ViewerHost({
  client,
  path,
  name,
  size,
  onSaved,
  onExtracted,
  renderCodeOrMarkdown,
  extraToolbar,
}: {
  client: string
  path: string
  name: string
  size?: number
  onSaved?: () => void
  onExtracted?: (destDir: string, count: number) => void
  renderCodeOrMarkdown: (args: {
    viewer: 'code' | 'markdown'
    text: TextPayload
    reload: () => void
  }) => ReactNode
  extraToolbar?: ReactNode
}) {
  const isRemote = Boolean(client)
  const ext = useMemo(() => extFromPath(path), [path])
  const candidates = useMemo(() => matchingViewersForPath(path, isRemote), [isRemote, path])
  const defaultViewer = useMemo(() => resolveDefaultViewer(path, isRemote), [isRemote, path])
  const [viewer, setViewer] = useState<FileViewerId>(defaultViewer)
  const [menuOpen, setMenuOpen] = useState(false)
  const [savedDefaultTip, setSavedDefaultTip] = useState(false)
  const [generation, setGeneration] = useState(0)

  const [textData, setTextData] = useState<TextPayload | null>(null)
  const [textErr, setTextErr] = useState('')
  const [textLoading, setTextLoading] = useState(false)
  const [imageUrl, setImageUrl] = useState<string>('')
  const [imageErr, setImageErr] = useState('')
  const menuRef = useRef<HTMLDivElement>(null)

  useEffect(() => {
    setViewer(defaultViewer)
    setSavedDefaultTip(false)
  }, [defaultViewer, path])

  useEffect(() => {
    if (!menuOpen) return
    const onDown = (ev: PointerEvent) => {
      if (!menuRef.current?.contains(ev.target as Node)) setMenuOpen(false)
    }
    const onKey = (ev: KeyboardEvent) => {
      if (ev.key === 'Escape') setMenuOpen(false)
    }
    window.addEventListener('pointerdown', onDown)
    window.addEventListener('keydown', onKey)
    return () => {
      window.removeEventListener('pointerdown', onDown)
      window.removeEventListener('keydown', onKey)
    }
  }, [menuOpen])

  const needsTextFetch =
    viewer === 'code' ||
    viewer === 'markdown' ||
    viewer === 'whiteboard' ||
    viewer === 'flowchart' ||
    (viewer === 'mindmap' && ext !== 'xmind') ||
    viewer === 'spreadsheet' ||
    viewer === 'html-preview'

  useEffect(() => {
    if (!needsTextFetch) return
    const controller = new AbortController()
    let cancelled = false
    setTextLoading(true)
    setTextErr('')
    void (async () => {
      try {
        const resp = await fetch(previewHref(client, path), {
          cache: 'no-store',
          signal: controller.signal,
        })
        if (!resp.ok) {
          const body = (await resp.json().catch(() => null)) as { error?: string } | null
          if (!cancelled) setTextErr(body?.error || '无法以文本模式读取该文件')
          return
        }
        const ct = resp.headers.get('content-type') ?? ''
        if (ct.startsWith('image/')) {
          const raw = await resp.text()
          if (!cancelled) {
            setTextData({ content: raw, revision: '', writable: false, maxTextSize: 512 * 1024 })
          }
          return
        }
        const body = (await resp.json()) as Record<string, unknown>
        if (cancelled) return
        if (body.kind === 'text' && typeof body.content === 'string') {
          setTextData({
            content: body.content,
            revision: typeof body.revision === 'string' ? body.revision : '',
            writable: body.writable === true,
            maxTextSize: typeof body.max_text_size === 'number' ? body.max_text_size : 512 * 1024,
          })
        } else {
          setTextErr('该文件不支持按文本查看（可切换到十六进制或专用预览器）')
        }
      } catch (e) {
        if (e instanceof DOMException && e.name === 'AbortError') return
        if (!cancelled) setTextErr('读取文件内容失败')
      } finally {
        if (!cancelled) setTextLoading(false)
      }
    })()
    return () => {
      cancelled = true
      controller.abort()
    }
  }, [client, generation, needsTextFetch, path])

  useEffect(() => {
    if (viewer !== 'image') return
    const controller = new AbortController()
    let cancelled = false
    let objUrl = ''
    setImageErr('')
    setImageUrl('')
    void (async () => {
      try {
        const resp = await fetch(previewHref(client, path), {
          cache: 'no-store',
          signal: controller.signal,
        })
        if (!resp.ok) {
          if (!cancelled) setImageErr('图片读取失败')
          return
        }
        const blob = await resp.blob()
        if (cancelled) return
        objUrl = URL.createObjectURL(blob)
        setImageUrl(objUrl)
      } catch (e) {
        if (e instanceof DOMException && e.name === 'AbortError') return
        if (!cancelled) setImageErr('图片读取失败')
      }
    })()
    return () => {
      cancelled = true
      controller.abort()
      if (objUrl) URL.revokeObjectURL(objUrl)
    }
  }, [client, generation, path, viewer])

  const saveTextDirect = async (nextContent: string) => {
    const saved = await saveTextFileApi(client, path, nextContent, textData?.revision || undefined)
    setTextData((prev) =>
      prev
        ? { ...prev, content: nextContent, revision: saved.revision || prev.revision }
        : { content: nextContent, revision: saved.revision, writable: true, maxTextSize: 512 * 1024 },
    )
    onSaved?.()
  }

  const activeDef = candidates.find((c) => c.id === viewer) ?? candidates[0]
  const mediaSrc = contentHref(client, path)
  const isAudio = ['mp3', 'wav', 'ogg', 'flac', 'm4a', 'aac', 'opus'].includes(ext)

  return (
    <div className="flex h-full min-h-0 flex-1 flex-col overflow-hidden">
      <div className="flex h-9 shrink-0 items-center gap-2 border-b border-border bg-card/30 px-3 text-xs">
        <div ref={menuRef} className="relative">
          <button
            type="button"
            onClick={() => setMenuOpen((o) => !o)}
            className="inline-flex h-6 items-center gap-1.5 rounded-md border border-border bg-background/80 px-2 text-[11.5px] text-foreground hover:bg-accent"
          >
            <Sparkles size={11.5} className="text-brand" />
            <span>打开方式：{activeDef?.label ?? viewer}</span>
            <ChevronDown size={11.5} className="text-muted-foreground" />
          </button>
          {menuOpen && (
            <div
              role="menu"
              aria-label="文件打开方式"
              data-native-overlay="menu"
              onContextMenu={(ev) => ev.preventDefault()}
              className="absolute left-0 top-7 z-50 w-64 rounded-xl border border-border-accent bg-popover p-1 text-popover-foreground shadow-[var(--shadow-popover)]"
            >
              {candidates.map((cand) => (
                <button
                  key={cand.id}
                  type="button"
                  onClick={() => {
                    setViewer(cand.id)
                    setMenuOpen(false)
                    setSavedDefaultTip(false)
                  }}
                  className={`flex w-full items-start gap-2 rounded-md px-2.5 py-1.5 text-left text-xs transition-colors ${
                    cand.id === viewer ? 'bg-accent text-foreground' : 'hover:bg-menu-hover'
                  }`}
                >
                  <span className="mt-0.5 w-3.5 shrink-0">
                    {cand.id === viewer && <Check size={12} />}
                  </span>
                  <div className="min-w-0 flex-1">
                    <div className="font-medium">{cand.label}</div>
                    <div className="text-[10.5px] text-muted-foreground">{cand.description}</div>
                  </div>
                </button>
              ))}
              {ext && viewer !== defaultViewer && (
                <>
                  <div className="my-1 h-px bg-border" />
                  <button
                    type="button"
                    onClick={() => {
                      setViewerDefaultForExt(ext, viewer)
                      setSavedDefaultTip(true)
                      setMenuOpen(false)
                    }}
                    className="flex w-full items-center justify-center rounded-md px-2.5 py-1.5 text-[11px] font-medium text-brand hover:bg-accent"
                  >
                    设为 .{ext} 文件默认打开方式
                  </button>
                </>
              )}
            </div>
          )}
        </div>
        {savedDefaultTip && (
          <span className="text-[11px] text-emerald-400">已设为 .{ext} 默认打开方式</span>
        )}
        <div className="ms-auto flex items-center gap-1.5">{extraToolbar}</div>
      </div>

      <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
        {viewer === 'office' && <OfficeViewer path={path} />}
        {viewer === 'archive' && <ArchiveViewer path={path} onExtracted={onExtracted} />}
        {viewer === 'hex' && <HexViewer path={path} />}
        {viewer === 'pdf' && (
          <iframe title={`PDF 预览：${name}`} src={mediaSrc} className="h-full w-full bg-white" />
        )}
        {viewer === 'media' &&
          (isAudio ? (
            <div className="flex h-full flex-col items-center justify-center gap-3 p-6">
              <p className="text-xs text-muted-foreground">
                {name} {size ? `· ${(size / 1024 / 1024).toFixed(2)} MB` : ''}
              </p>
              <audio controls preload="metadata" src={mediaSrc} className="w-full max-w-md" />
            </div>
          ) : (
            <div className="flex h-full items-center justify-center p-4">
              <video controls playsInline preload="metadata" src={mediaSrc} className="max-h-full max-w-full rounded-lg" />
            </div>
          ))}
        {viewer === 'image' &&
          (imageErr ? (
            <p className="p-4 text-sm text-destructive">{imageErr}</p>
          ) : !imageUrl ? (
            <p className="p-4 text-sm text-muted-foreground">正在加载图片…</p>
          ) : (
            <ImageViewer url={imageUrl} name={name} />
          ))}

        {needsTextFetch && textLoading && (
          <p className="p-4 text-sm text-muted-foreground">正在读取文件内容…</p>
        )}
        {needsTextFetch && !textLoading && textErr && (
          <div className="space-y-2 p-4">
            <p className="text-sm text-muted-foreground">{textErr}</p>
            {!isRemote && (
              <button
                type="button"
                onClick={() => setViewer('hex')}
                className="rounded border border-border px-2.5 py-1 text-xs hover:bg-accent"
              >
                改用十六进制查看器打开
              </button>
            )}
          </div>
        )}
        {needsTextFetch && !textLoading && !textErr && textData && (
          <>
            {viewer === 'whiteboard' && (
              <WhiteboardEditor
                path={path}
                content={textData.content}
                writable={textData.writable}
                onSaveText={saveTextDirect}
              />
            )}
            {viewer === 'flowchart' && (
              <FlowchartEditor
                content={textData.content}
                writable={textData.writable}
                onSaveText={saveTextDirect}
              />
            )}
            {viewer === 'mindmap' && (
              <MindMapEditor
                path={path}
                content={textData.content}
                writable={textData.writable}
                isXmind={false}
                onSaveText={saveTextDirect}
              />
            )}
            {viewer === 'spreadsheet' && (
              <CsvTableViewer content={textData.content} isTsv={ext === 'tsv'} />
            )}
            {viewer === 'html-preview' && (
              <HtmlPreviewViewer content={textData.content} title={name} />
            )}
            {(viewer === 'code' || viewer === 'markdown') &&
              renderCodeOrMarkdown({
                viewer,
                text: textData,
                reload: () => setGeneration((g) => g + 1),
              })}
          </>
        )}
        {viewer === 'mindmap' && ext === 'xmind' && (
          <MindMapEditor path={path} writable={false} isXmind />
        )}
      </div>
    </div>
  )
}
