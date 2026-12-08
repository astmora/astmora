import { FileUp, KeyRound, Loader2, ShieldAlert, ShieldCheck } from 'lucide-react'
import { useRef, useState, type DragEvent } from 'react'

import { Button } from '@/components/ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import {
  buildPasswordCsvImportToast,
  importPasswordsCsv,
  type PasswordCsvImportResult,
} from '@/lib/password-manager-api'

export function PasswordCsvImportModal({
  open,
  onOpenChange,
  onImported,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  onImported?: (result: PasswordCsvImportResult, toast: string) => void
}) {
  const fileInputRef = useRef<HTMLInputElement | null>(null)
  const [filename, setFilename] = useState('')
  const [csvContent, setCsvContent] = useState('')
  const [skipDuplicates, setSkipDuplicates] = useState(true)
  const [manualOnly, setManualOnly] = useState(true)
  const [dragActive, setDragActive] = useState(false)
  const [importing, setImporting] = useState(false)
  const [error, setError] = useState('')
  const [result, setResult] = useState<PasswordCsvImportResult | null>(null)

  const loadFile = async (file: File) => {
    setError('')
    setResult(null)
    if (file.size > 4 * 1024 * 1024) {
      setError('CSV 文件超过 4MB 限制')
      return
    }
    try {
      const text = await file.text()
      setFilename(file.name || 'passwords.csv')
      setCsvContent(text)
    } catch {
      setError('读取 CSV 文件失败')
    }
  }

  const handleDrop = (e: DragEvent<HTMLDivElement>) => {
    e.preventDefault()
    setDragActive(false)
    const f = e.dataTransfer.files?.[0]
    if (f) void loadFile(f)
  }

  const handleImport = async () => {
    if (!csvContent.trim() || importing) return
    setImporting(true)
    setError('')
    try {
      const res = await importPasswordsCsv({
        content: csvContent,
        filename: filename || undefined,
        skipDuplicates,
        allowAgentAutofill: !manualOnly,
      })
      setResult(res)
      const toast = buildPasswordCsvImportToast(res)
      onImported?.(res, toast)
    } catch (err) {
      setError(err instanceof Error ? err.message : '导入密码 CSV 失败')
    } finally {
      setImporting(false)
    }
  }

  const resetAndClose = (nextOpen: boolean) => {
    if (!nextOpen) {
      setError('')
      setResult(null)
      setCsvContent('')
      setFilename('')
    }
    onOpenChange(nextOpen)
  }

  return (
    <Dialog open={open} onOpenChange={resetAndClose}>
      <DialogContent className="sm:max-w-[540px]">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2 text-[15px]">
            <KeyRound size={16} className="text-primary" />
            <span>从浏览器导入密码 (CSV)</span>
          </DialogTitle>
          <DialogDescription className="text-[12.5px]">
            支持 Chrome / Edge / Brave / Bitwarden / 1Password 导出的密码 CSV，全部采用 AES-256-GCM 加密写入 Astmora 凭证库并自动绑定域名防钓鱼。
          </DialogDescription>
        </DialogHeader>

        <div className="space-y-3">
          <div
            onDragOver={(e) => {
              e.preventDefault()
              setDragActive(true)
            }}
            onDragLeave={() => setDragActive(false)}
            onDrop={handleDrop}
            className={`flex items-center justify-between gap-3 rounded-lg border border-dashed px-3.5 py-3 transition-colors ${
              dragActive
                ? 'border-primary bg-primary/8'
                : 'border-border bg-muted/25 hover:border-border-accent'
            }`}
          >
            <input
              ref={fileInputRef}
              type="file"
              accept=".csv,text/csv"
              className="hidden"
              onChange={(e) => {
                const f = e.target.files?.[0]
                e.target.value = ''
                if (f) void loadFile(f)
              }}
            />
            <div className="min-w-0 flex-1 space-y-0.5">
              <div className="truncate text-[12.5px] font-medium text-foreground">
                {filename ? `已选择：${filename}` : '拖拽或选择导出的 .csv 密码文件'}
              </div>
              <div className="text-[11px] text-muted-foreground">
                Chrome 导出路径：设置 → 自动填充和密码 → Google 密码管理器 → 设置 → 导出密码
              </div>
            </div>
            <button
              type="button"
              onClick={() => fileInputRef.current?.click()}
              className="inline-flex h-8 shrink-0 items-center gap-1.5 rounded-md border border-border bg-background px-3 text-[12px] font-medium text-foreground hover:bg-accent"
            >
              <FileUp size={13} />
              <span>选择 CSV</span>
            </button>
          </div>

          <div className="space-y-2 rounded-lg border border-border/75 bg-card/60 px-3 py-2.5 text-[12px]">
            <label className="flex cursor-pointer items-start gap-2 text-foreground">
              <input
                type="checkbox"
                checked={manualOnly}
                onChange={(e) => setManualOnly(e.target.checked)}
                className="mt-0.5 size-3.5 shrink-0 accent-[var(--brand)]"
              />
              <span>
                <span className="font-medium">默认仅允许人工一键填充</span>
                <span className="block text-[11px] text-muted-foreground">
                  勾选后，Agent 若想自动填充这些账号必须先经过你的确认（推荐，可在凭证中心按条目单独放开）
                </span>
              </span>
            </label>

            <label className="flex cursor-pointer items-center gap-2 text-foreground">
              <input
                type="checkbox"
                checked={skipDuplicates}
                onChange={(e) => setSkipDuplicates(e.target.checked)}
                className="size-3.5 shrink-0 accent-[var(--brand)]"
              />
              <span>自动跳过同域名同账号的重复记录</span>
            </label>
          </div>

          {error && (
            <div className="flex items-start gap-2 rounded-md border border-destructive/30 bg-destructive/10 px-3 py-2 text-[12px] text-destructive">
              <ShieldAlert size={14} className="mt-0.5 shrink-0" />
              <span>{error}</span>
            </div>
          )}

          {result && (
            <div className="space-y-1 rounded-md border border-emerald-500/30 bg-emerald-500/10 px-3 py-2 text-[12px] text-emerald-500">
              <div className="flex items-center gap-1.5 font-medium">
                <ShieldCheck size={14} />
                <span>{buildPasswordCsvImportToast(result)}</span>
              </div>
              <p className="text-[11px] text-muted-foreground">
                出于安全考虑，建议立即删除刚刚导出的明文 CSV 文件。
              </p>
            </div>
          )}
        </div>

        <DialogFooter className="gap-2">
          <Button type="button" variant="outline" size="sm" onClick={() => resetAndClose(false)}>
            {result ? '完成' : '取消'}
          </Button>
          {!result && (
            <Button
              type="button"
              size="sm"
              disabled={!csvContent.trim() || importing}
              onClick={() => void handleImport()}
            >
              {importing ? (
                <>
                  <Loader2 size={13} className="mr-1.5 animate-spin" />
                  加密导入中…
                </>
              ) : (
                '加密导入到凭证库'
              )}
            </Button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
