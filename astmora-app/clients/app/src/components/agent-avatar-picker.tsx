import { useQueryClient } from '@tanstack/react-query'
import { Camera, Loader2, RotateCcw, Upload } from 'lucide-react'
import { useRef, useState, type ChangeEvent, type DragEvent } from 'react'

import { deleteAgentAvatar, uploadAgentAvatar } from '@/api'
import { Face } from '@/face'
import { useAgentAvatarUrl } from '@/lib/agent-avatars'

const ALLOWED_MIME_TYPES = new Set(['image/png', 'image/jpeg', 'image/webp', 'image/gif'])
const MAX_AVATAR_BYTES = 5 * 1024 * 1024

export function AgentAvatarPicker({
  agentId,
  name,
  avatarUrl,
  size = 56,
  compact = false,
  onChanged,
}: {
  agentId: string
  name: string
  avatarUrl?: string
  size?: number
  compact?: boolean
  onChanged?: (nextUrl: string | null) => void
}) {
  const queryClient = useQueryClient()
  const inputRef = useRef<HTMLInputElement | null>(null)
  const syncedUrl = useAgentAvatarUrl(agentId)
  const currentUrl = (avatarUrl ?? syncedUrl ?? '').trim()
  const hasCustomAvatar = currentUrl.length > 0

  const [busy, setBusy] = useState<'upload' | 'reset' | null>(null)
  const [dragging, setDragging] = useState(false)
  const [error, setError] = useState('')

  const invalidateRelated = () => {
    void queryClient.invalidateQueries({ queryKey: ['agents'] })
    void queryClient.invalidateQueries({ queryKey: ['agent-document', agentId] })
    void queryClient.invalidateQueries({ queryKey: ['groups'] })
    void queryClient.invalidateQueries({ queryKey: ['runtime-overview'] })
  }

  const handleFile = async (file: File | null | undefined) => {
    if (!file || busy) return
    setError('')
    const mime = (file.type || '').toLowerCase()
    if (mime && !ALLOWED_MIME_TYPES.has(mime)) {
      setError('仅支持 PNG、JPG、WebP、GIF 格式图片')
      return
    }
    if (file.size === 0) {
      setError('头像文件不能为空')
      return
    }
    if (file.size > MAX_AVATAR_BYTES) {
      setError('头像文件不能超过 5 MB')
      return
    }
    setBusy('upload')
    try {
      const res = await uploadAgentAvatar(agentId, file)
      invalidateRelated()
      onChanged?.(res.avatarUrl || null)
    } catch (err) {
      setError(err instanceof Error ? err.message : '上传头像失败')
    } finally {
      setBusy(null)
    }
  }

  const onFileChange = (event: ChangeEvent<HTMLInputElement>) => {
    const file = event.target.files?.[0]
    event.target.value = ''
    void handleFile(file)
  }

  const onDrop = (event: DragEvent<HTMLButtonElement>) => {
    event.preventDefault()
    setDragging(false)
    const file = event.dataTransfer.files?.[0]
    void handleFile(file)
  }

  const handleReset = async () => {
    if (!hasCustomAvatar || busy) return
    setError('')
    setBusy('reset')
    try {
      await deleteAgentAvatar(agentId)
      invalidateRelated()
      onChanged?.(null)
    } catch (err) {
      setError(err instanceof Error ? err.message : '恢复默认头像失败')
    } finally {
      setBusy(null)
    }
  }

  return (
    <div className={compact ? 'flex items-center gap-3' : 'flex items-center gap-3.5'}>
      <input
        ref={inputRef}
        type="file"
        accept="image/png,image/jpeg,image/webp,image/gif"
        aria-label={`上传 ${name || agentId} 的头像`}
        onChange={onFileChange}
        className="hidden"
      />
      <button
        type="button"
        disabled={busy !== null}
        title="点击或拖拽图片更换头像（PNG/JPG/WebP/GIF，≤5MB）"
        aria-label="更换智能体头像"
        onClick={() => inputRef.current?.click()}
        onDragOver={(event) => {
          event.preventDefault()
          setDragging(true)
        }}
        onDragLeave={() => setDragging(false)}
        onDrop={onDrop}
        className={`group/avatar relative inline-flex shrink-0 cursor-pointer items-center justify-center rounded-[24%] transition-all focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-wait ${
          dragging ? 'ring-2 ring-brand ring-offset-2 ring-offset-background' : ''
        }`}
        style={{ width: size, height: size }}
      >
        <Face
          name={name}
          seed={agentId}
          avatarUrl={currentUrl || undefined}
          sizePx={size}
          motion="static"
        />
        <span
          className={`absolute inset-0 flex items-center justify-center rounded-[24%] bg-black/45 text-white transition-opacity ${
            busy !== null ? 'opacity-100' : 'opacity-0 group-hover/avatar:opacity-100 group-focus-visible/avatar:opacity-100'
          }`}
        >
          {busy !== null ? (
            <Loader2 size={16} className="animate-spin" />
          ) : (
            <Camera size={16} strokeWidth={1.8} />
          )}
        </span>
        <span
          aria-hidden="true"
          className="absolute -end-1 -bottom-1 inline-flex size-5 items-center justify-center rounded-full border border-background bg-foreground text-background shadow-xs"
        >
          <Camera size={10.5} strokeWidth={2} />
        </span>
      </button>

      <div className="min-w-0 flex-1 space-y-1">
        <div className="flex flex-wrap items-center gap-1.5">
          <button
            type="button"
            disabled={busy !== null}
            onClick={() => inputRef.current?.click()}
            className="inline-flex h-7 items-center gap-1.5 rounded-md border border-border-accent bg-background px-2.5 text-xs font-medium text-foreground transition-colors hover:bg-muted disabled:opacity-40"
          >
            {busy === 'upload' ? (
              <Loader2 size={12} className="animate-spin" />
            ) : (
              <Upload size={12} strokeWidth={1.7} />
            )}
            <span>{hasCustomAvatar ? '更换头像' : '上传头像'}</span>
          </button>
          {hasCustomAvatar && (
            <button
              type="button"
              disabled={busy !== null}
              onClick={() => void handleReset()}
              className="inline-flex h-7 items-center gap-1 rounded-md border border-border px-2 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-40"
            >
              {busy === 'reset' ? (
                <Loader2 size={11.5} className="animate-spin" />
              ) : (
                <RotateCcw size={11.5} strokeWidth={1.7} />
              )}
              <span>恢复默认</span>
            </button>
          )}
        </div>
        <p className="text-[11px] text-muted-foreground">
          支持 PNG / JPG / WebP / GIF（≤ 5 MB），全局对话与群聊头像同步更新
        </p>
        {error && (
          <p role="alert" className="text-[11px] text-destructive">
            {error}
          </p>
        )}
      </div>
    </div>
  )
}
