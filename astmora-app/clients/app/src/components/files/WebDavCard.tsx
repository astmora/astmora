import { Check, Copy, Eye, EyeOff, FolderSync, RefreshCw } from 'lucide-react'
import { useEffect, useState } from 'react'

import {
  fetchWebDavConfigApi,
  updateWebDavConfigApi,
  type WebDavConfigInfo,
} from '@/lib/file-ops'
import { activeRuntimeBaseUrl } from '@/server-base'

export function WebDavCard() {
  const [cfg, setCfg] = useState<WebDavConfigInfo | null>(null)
  const [username, setUsername] = useState('astmora')
  const [password, setPassword] = useState('')
  const [showPw, setShowPw] = useState(false)
  const [readOnly, setReadOnly] = useState(false)
  const [mountLibrary, setMountLibrary] = useState(true)
  const [saving, setSaving] = useState(false)
  const [copied, setCopied] = useState(false)
  const [notice, setNotice] = useState('')

  useEffect(() => {
    void fetchWebDavConfigApi()
      .then((res) => {
        setCfg(res)
        setUsername(res.username)
        setPassword(res.password)
        setReadOnly(res.read_only)
        setMountLibrary(res.mount_library)
      })
      .catch(() => {})
  }, [])

  const apply = async (nextEnabled: boolean, regenerate = false) => {
    setSaving(true)
    setNotice('')
    try {
      const updated = await updateWebDavConfigApi({
        enabled: nextEnabled,
        username: username.trim() || 'astmora',
        password: password.trim(),
        read_only: readOnly,
        mount_library: mountLibrary,
        regenerate_password: regenerate,
      })
      setCfg(updated)
      setUsername(updated.username)
      setPassword(updated.password)
      setNotice(updated.enabled ? 'WebDAV 挂载服务已开启' : 'WebDAV 服务已关闭')
    } finally {
      setSaving(false)
    }
  }

  const davBase =
    activeRuntimeBaseUrl() ||
    (typeof window !== 'undefined' ? window.location.origin : 'http://127.0.0.1:8000')
  const davUrl = `${davBase.replace(/\/+$/, '')}/dav/`

  return (
    <section className="space-y-3" aria-label="WebDAV 本地磁盘挂载">
      <div className="flex flex-col gap-1">
        <h2 className="text-sm font-medium text-foreground">WebDAV 磁盘挂载</h2>
        <p className="text-xs text-muted-foreground">
          开启后可将工作区（<span className="font-mono">/dav/workspace/</span>）与资料库媒体（<span className="font-mono">/dav/media/</span>）直接映射为 macOS Finder / Windows 网络驱动器。
        </p>
      </div>

      <div className="rounded-xl border border-border bg-card p-4 space-y-3 text-xs">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <span className="inline-flex size-7 items-center justify-center rounded-md border border-border bg-background text-brand">
              <FolderSync size={14} />
            </span>
            <div>
              <div className="font-medium text-foreground">
                WebDAV 服务：{cfg?.enabled ? '运行中' : '未开启'}
              </div>
              <div className="font-mono text-[11px] text-muted-foreground">{davUrl}</div>
            </div>
          </div>

          <div className="flex items-center gap-1.5">
            <button
              type="button"
              onClick={() => {
                void navigator.clipboard?.writeText(davUrl)
                setCopied(true)
                window.setTimeout(() => setCopied(false), 1500)
              }}
              className="inline-flex h-7 items-center gap-1 rounded border border-border px-2.5 text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              {copied ? <Check size={12} /> : <Copy size={12} />}
              <span>{copied ? '已复制地址' : '复制地址'}</span>
            </button>
            <button
              type="button"
              disabled={saving}
              onClick={() => void apply(!(cfg?.enabled ?? false))}
              className={`inline-flex h-7 items-center rounded px-3 font-medium transition-colors ${
                cfg?.enabled
                  ? 'border border-border text-foreground hover:bg-muted'
                  : 'bg-primary text-primary-foreground'
              }`}
            >
              {cfg?.enabled ? '停用 WebDAV' : '开启 WebDAV'}
            </button>
          </div>
        </div>

        <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
          <label className="space-y-1">
            <span className="text-muted-foreground">WebDAV 用户名</span>
            <input
              value={username}
              onChange={(e) => setUsername(e.target.value)}
              className="h-8 w-full rounded border border-border bg-background px-2.5 font-mono outline-none"
            />
          </label>
          <label className="space-y-1">
            <span className="text-muted-foreground">WebDAV 访问密码</span>
            <div className="flex gap-1">
              <input
                type={showPw ? 'text' : 'password'}
                value={password}
                onChange={(e) => setPassword(e.target.value)}
                placeholder="首次开启自动生成"
                className="h-8 min-w-0 flex-1 rounded border border-border bg-background px-2.5 font-mono outline-none"
              />
              <button
                type="button"
                title={showPw ? '隐藏密码' : '显示密码'}
                onClick={() => setShowPw((v) => !v)}
                className="inline-flex size-8 items-center justify-center rounded border border-border hover:bg-accent"
              >
                {showPw ? <EyeOff size={13} /> : <Eye size={13} />}
              </button>
              <button
                type="button"
                title="随机生成新密码"
                disabled={saving}
                onClick={() => void apply(cfg?.enabled ?? true, true)}
                className="inline-flex size-8 items-center justify-center rounded border border-border hover:bg-accent"
              >
                <RefreshCw size={13} />
              </button>
            </div>
          </label>
        </div>

        <div className="flex flex-wrap items-center gap-4 pt-1">
          <label className="flex items-center gap-1.5 text-foreground">
            <input type="checkbox" checked={readOnly} onChange={(e) => setReadOnly(e.target.checked)} />
            <span>只读挂载模式</span>
          </label>
          <label className="flex items-center gap-1.5 text-foreground">
            <input type="checkbox" checked={mountLibrary} onChange={(e) => setMountLibrary(e.target.checked)} />
            <span>同时挂载资料库媒体目录</span>
          </label>
          <button
            type="button"
            disabled={saving}
            onClick={() => void apply(cfg?.enabled ?? false)}
            className="ms-auto h-7 rounded border border-border px-2.5 hover:bg-accent"
          >
            保存挂载配置
          </button>
        </div>

        {notice && <p className="text-emerald-400">{notice}</p>}
      </div>
    </section>
  )
}
