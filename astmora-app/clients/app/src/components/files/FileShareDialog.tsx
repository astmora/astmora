import { Check, Copy, ExternalLink, Lock, Share2, Trash2 } from 'lucide-react'
import { useEffect, useState } from 'react'

import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import {
  createFileShareApi,
  listFileSharesApi,
  revokeFileShareApi,
  type FileShareInfo,
} from '@/lib/file-ops'

export function FileShareDialog({
  targetPath,
  isDir,
  onClose,
}: {
  targetPath: string | null
  isDir: boolean
  onClose: () => void
}) {
  const [mode, setMode] = useState<'view' | 'preview' | 'drop'>('view')
  const [label, setLabel] = useState('')
  const [password, setPassword] = useState('')
  const [watermark, setWatermark] = useState('')
  const [maxDownloads, setMaxDownloads] = useState('0')
  const [expiresHours, setExpiresHours] = useState('168')
  const [allowUpload, setAllowUpload] = useState(false)
  const [saving, setSaving] = useState(false)
  const [createdUrl, setCreatedUrl] = useState('')
  const [copied, setCopied] = useState(false)
  const [error, setError] = useState('')

  useEffect(() => {
    setMode('view')
    setLabel('')
    setPassword('')
    setWatermark('')
    setMaxDownloads('0')
    setExpiresHours('168')
    setAllowUpload(false)
    setCreatedUrl('')
    setCopied(false)
    setError('')
  }, [targetPath])

  if (!targetPath) return null

  const create = async () => {
    setSaving(true)
    setError('')
    try {
      const res = await createFileShareApi({
        path: targetPath,
        mode,
        label: label.trim(),
        password: password.trim() || undefined,
        allow_download: mode === 'view',
        allow_upload: mode === 'drop' || (isDir && allowUpload),
        watermark: watermark.trim(),
        max_downloads: Number(maxDownloads) || 0,
        expires_hours: Number(expiresHours) > 0 ? Number(expiresHours) : null,
      })
      const fullUrl = `${window.location.origin}${res.url}`
      setCreatedUrl(fullUrl)
      void navigator.clipboard?.writeText(fullUrl).then(() => setCopied(true)).catch(() => {})
    } catch (e) {
      setError(e instanceof Error ? e.message : '创建分享失败')
    } finally {
      setSaving(false)
    }
  }

  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <Share2 size={16} className="text-brand" />
            <span>创建可控外链分享</span>
          </DialogTitle>
          <DialogDescription className="font-mono text-xs break-all">
            目标：{targetPath}
          </DialogDescription>
        </DialogHeader>

        {createdUrl ? (
          <div className="space-y-3">
            <div className="rounded-lg border border-emerald-500/30 bg-emerald-500/10 p-3 text-xs text-emerald-300">
              外链已生成，任何访问者可通过独立外链直接打开或验证提取码。
            </div>
            <div className="flex items-center gap-1.5">
              <input
                readOnly
                value={createdUrl}
                className="h-9 flex-1 rounded-lg border border-border bg-muted/40 px-3 font-mono text-xs outline-none"
              />
              <button
                type="button"
                onClick={() => {
                  void navigator.clipboard?.writeText(createdUrl)
                  setCopied(true)
                }}
                className="inline-flex h-9 items-center gap-1 rounded-lg bg-primary px-3 text-xs font-medium text-primary-foreground"
              >
                {copied ? <Check size={13} /> : <Copy size={13} />}
                <span>{copied ? '已复制' : '复制'}</span>
              </button>
            </div>
          </div>
        ) : (
          <div className="space-y-3 text-xs">
            <div className="grid grid-cols-3 gap-1.5">
              <button
                type="button"
                onClick={() => setMode('view')}
                className={`rounded-lg border px-2 py-2 text-center ${
                  mode === 'view' ? 'border-primary bg-primary/15 text-foreground font-medium' : 'border-border text-muted-foreground'
                }`}
              >
                预览与下载
              </button>
              <button
                type="button"
                onClick={() => setMode('preview')}
                className={`rounded-lg border px-2 py-2 text-center ${
                  mode === 'preview' ? 'border-primary bg-primary/15 text-foreground font-medium' : 'border-border text-muted-foreground'
                }`}
              >
                仅在线预览
              </button>
              <button
                type="button"
                disabled={!isDir}
                onClick={() => setMode('drop')}
                className={`rounded-lg border px-2 py-2 text-center disabled:opacity-40 ${
                  mode === 'drop' ? 'border-primary bg-primary/15 text-foreground font-medium' : 'border-border text-muted-foreground'
                }`}
              >
                文件收集箱
              </button>
            </div>

            <div className="grid grid-cols-2 gap-2">
              <label className="space-y-1">
                <span className="text-muted-foreground">分享备注标题</span>
                <input
                  value={label}
                  onChange={(e) => setLabel(e.target.value)}
                  placeholder="可选，展示给访问者"
                  className="h-8 w-full rounded border border-border bg-background px-2 outline-none"
                />
              </label>
              <label className="space-y-1">
                <span className="text-muted-foreground">提取码（留空公开）</span>
                <input
                  value={password}
                  onChange={(e) => setPassword(e.target.value)}
                  placeholder="例如 6824"
                  className="h-8 w-full rounded border border-border bg-background px-2 outline-none"
                />
              </label>
            </div>

            <div className="grid grid-cols-3 gap-2">
              <label className="space-y-1">
                <span className="text-muted-foreground">有效期</span>
                <select
                  value={expiresHours}
                  onChange={(e) => setExpiresHours(e.target.value)}
                  className="h-8 w-full rounded-md border border-border bg-background px-2 text-xs text-foreground outline-none"
                >
                  <option value="24">24 小时</option>
                  <option value="168">7 天</option>
                  <option value="720">30 天</option>
                  <option value="0">永久有效</option>
                </select>
              </label>
              <label className="space-y-1">
                <span className="text-muted-foreground">下载次数上限</span>
                <input
                  type="number"
                  min={0}
                  value={maxDownloads}
                  onChange={(e) => setMaxDownloads(e.target.value)}
                  placeholder="0 不限"
                  className="h-8 w-full rounded border border-border bg-background px-2 outline-none"
                />
              </label>
              <label className="space-y-1">
                <span className="text-muted-foreground">预览水印</span>
                <input
                  value={watermark}
                  onChange={(e) => setWatermark(e.target.value)}
                  placeholder="如：内部审阅"
                  className="h-8 w-full rounded border border-border bg-background px-2 outline-none"
                />
              </label>
            </div>

            {isDir && mode !== 'drop' && (
              <label className="flex items-center gap-2 text-foreground">
                <input
                  type="checkbox"
                  checked={allowUpload}
                  onChange={(e) => setAllowUpload(e.target.checked)}
                />
                <span>同时允许访问者向此目录上传文件</span>
              </label>
            )}
          </div>
        )}

        {error && <p className="text-xs text-destructive">{error}</p>}

        <DialogFooter>
          <button
            type="button"
            onClick={onClose}
            className="h-8 rounded-lg border border-border px-3 text-xs text-muted-foreground hover:bg-muted"
          >
            {createdUrl ? '完成' : '取消'}
          </button>
          {!createdUrl && (
            <button
              type="button"
              disabled={saving}
              onClick={() => void create()}
              className="h-8 rounded-lg bg-primary px-3.5 text-xs font-medium text-primary-foreground disabled:opacity-45"
            >
              {saving ? '生成中…' : '生成外链'}
            </button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

export function FileSharesListView({ onOpenPath }: { onOpenPath: (path: string) => void }) {
  const [shares, setShares] = useState<FileShareInfo[]>([])
  const [loading, setLoading] = useState(true)
  const [copiedToken, setCopiedToken] = useState('')

  const reload = async () => {
    setLoading(true)
    try {
      setShares((await listFileSharesApi()).filter((s) => !s.revoked))
    } finally {
      setLoading(false)
    }
  }

  useEffect(() => {
    void reload()
  }, [])

  if (loading) return <p className="p-6 text-sm text-muted-foreground">正在加载外链分享列表…</p>

  return (
    <div className="min-h-0 flex-1 overflow-auto p-4">
      {shares.length === 0 ? (
        <div className="flex h-64 flex-col items-center justify-center gap-2 text-center">
          <Share2 size={26} className="text-muted-foreground/60" />
          <p className="text-sm text-muted-foreground">还没有有效的外链分享</p>
          <p className="text-xs text-muted-foreground/80">选中任意文件或文件夹点击「分享」即可生成带提取码或上传收集箱外链。</p>
        </div>
      ) : (
        <div className="space-y-2">
          {shares.map((s) => {
            const url = `${window.location.origin}/s/${s.token}`
            return (
              <div key={s.token} className="flex flex-wrap items-center gap-3 rounded-xl border border-border bg-card/60 px-4 py-3 text-xs">
                <div className="min-w-0 flex-1 space-y-0.5">
                  <div className="flex items-center gap-2">
                    <span className="font-medium text-foreground">{s.label || s.path}</span>
                    <span className="rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                      {s.mode === 'drop' ? '收集箱' : s.allow_download ? '下载+预览' : '仅预览'}
                    </span>
                    {s.has_password && <Lock size={11} className="text-amber-400" />}
                  </div>
                  <div className="font-mono text-[11px] text-muted-foreground truncate">
                    <button type="button" onClick={() => onOpenPath(s.path)} className="hover:underline">
                      {s.path}
                    </button>
                    {' · '}浏览 {s.view_count} · 下载 {s.download_count}
                    {s.max_downloads > 0 ? `/${s.max_downloads}` : ''}
                  </div>
                </div>
                <div className="flex items-center gap-1.5">
                  <a
                    href={url}
                    target="_blank"
                    rel="noreferrer"
                    className="inline-flex h-7 items-center gap-1 rounded border border-border px-2.5 hover:bg-accent"
                  >
                    <ExternalLink size={12} />
                    <span>打开</span>
                  </a>
                  <button
                    type="button"
                    onClick={() => {
                      void navigator.clipboard?.writeText(url)
                      setCopiedToken(s.token)
                      window.setTimeout(() => setCopiedToken(''), 1500)
                    }}
                    className="inline-flex h-7 items-center gap-1 rounded border border-border px-2.5 hover:bg-accent"
                  >
                    {copiedToken === s.token ? <Check size={12} /> : <Copy size={12} />}
                    <span>{copiedToken === s.token ? '已复制' : '复制'}</span>
                  </button>
                  <button
                    type="button"
                    onClick={async () => {
                      await revokeFileShareApi(s.token)
                      await reload()
                    }}
                    className="inline-flex h-7 items-center gap-1 rounded border border-border px-2.5 text-destructive hover:bg-destructive/10"
                  >
                    <Trash2 size={12} />
                    <span>撤回</span>
                  </button>
                </div>
              </div>
            )
          })}
        </div>
      )}
    </div>
  )
}
