import { useNavigate } from '@tanstack/react-router'
import {
  AlertCircle,
  ArrowUpCircle,
  CheckCircle2,
  Download,
  ExternalLink,
  Loader2,
  RefreshCw,
  X,
} from 'lucide-react'
import { useCallback, useEffect, useState } from 'react'

import { AstmoraLogo } from '@/components/icons/astmora-icons'
import { SettingsCard, SettingsGroup, SettingsRow } from '@/components/ui/settings-rows'
import { apiUrl, isTauriDesktop } from '@/server-base'

export const OPEN_UPDATE_DIALOG_EVENT = 'astmora:check-for-updates'
export const UPDATE_AVAILABLE_EVENT = 'astmora:update-available'
const UPDATE_CHECKED_EVENT = 'astmora:update-checked'
const UPDATE_CHANNEL_CHANGED_EVENT = 'astmora:update-channel-changed'
const DEFAULT_RELEASE_PAGE_URL = 'https://dl.astmora.ai/apps/astmora'
const DEFAULT_DEV_RELEASE_PAGE_URL = 'https://dl.astmora.ai/apps/astmora-dev'

export type ReleaseChannel = 'stable' | 'dev'

function normalizeChannel(raw?: string | null): ReleaseChannel {
  const v = (raw || '').trim().toLowerCase()
  return v === 'dev' || v === 'develop' || v === 'development' || v === 'nightly' ? 'dev' : 'stable'
}

function channelDisplayLabel(channel?: string | null): string {
  return normalizeChannel(channel) === 'dev' ? '开发版 (dev)' : '正式版 (stable)'
}

function defaultReleasePageForChannel(channel?: string | null): string {
  return normalizeChannel(channel) === 'dev' ? DEFAULT_DEV_RELEASE_PAGE_URL : DEFAULT_RELEASE_PAGE_URL
}

let cachedUpdateCheck: DesktopUpdateCheck | null = null

export function getCachedUpdateCheck(): DesktopUpdateCheck | null {
  return cachedUpdateCheck
}

export function useAvailableUpdate(): DesktopUpdateCheck | null {
  const [available, setAvailable] = useState<DesktopUpdateCheck | null>(() =>
    cachedUpdateCheck?.available ? cachedUpdateCheck : null,
  )

  useEffect(() => {
    const onAvailable = (event: Event) => {
      const detail = (event as CustomEvent<DesktopUpdateCheck | null>).detail
      setAvailable(detail?.available ? detail : null)
    }
    const onChecked = (event: Event) => {
      const detail = (event as CustomEvent<DesktopUpdateCheck | null>).detail
      setAvailable(detail?.available ? detail : null)
    }
    window.addEventListener(UPDATE_AVAILABLE_EVENT, onAvailable)
    window.addEventListener(UPDATE_CHECKED_EVENT, onChecked)
    return () => {
      window.removeEventListener(UPDATE_AVAILABLE_EVENT, onAvailable)
      window.removeEventListener(UPDATE_CHECKED_EVENT, onChecked)
    }
  }, [])

  return available
}

function publishUpdateCheck(check: DesktopUpdateCheck) {
  cachedUpdateCheck = check
  window.dispatchEvent(new CustomEvent(UPDATE_CHECKED_EVENT, { detail: check }))
  if (check.available) {
    window.dispatchEvent(new CustomEvent(UPDATE_AVAILABLE_EVENT, { detail: check }))
  }
}

export type DesktopAppVersion = {
  version_name: string
  version_code: number
  platform: string
  channel: string
  build_channel?: string
  app_slug?: string
  releases_url: string
  release_page_url: string
  tray_installed: boolean
}

export type DesktopUpdateCheck = {
  current_version: string
  current_version_code: number
  latest_version: string
  latest_version_code: number
  available: boolean
  force_update: boolean
  channel_switch?: boolean
  notes: string
  filename: string
  size_bytes: number
  download_url: string
  platform: string
  channel: string
  build_channel?: string
  release_page_url: string
  published_at?: number | null
}

type ServerChannelConfig = {
  channel: ReleaseChannel
  current_channel: ReleaseChannel
  app_slug: string
  platform: string
  releases_url: string
  release_page_url: string
  stable_page_url: string
  dev_page_url: string
}

type UpdateProgressPayload = {
  stage: 'checking' | 'downloading' | 'verifying' | 'installing' | 'done' | 'error'
  downloaded: number
  total: number
  percent: number
  message: string
}

type TauriGlobal = {
  __TAURI__?: {
    core?: { invoke?: <T = unknown>(cmd: string, args?: Record<string, unknown>) => Promise<T> }
    event?: {
      listen?: <T = unknown>(
        event: string,
        handler: (event: { payload: T }) => void,
      ) => Promise<() => void>
    }
  }
  __TAURI_INTERNALS__?: {
    invoke?: <T = unknown>(cmd: string, args?: Record<string, unknown>) => Promise<T>
  }
}

function tauriInvoke<T = unknown>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const win = window as unknown as TauriGlobal
  const fn = win.__TAURI__?.core?.invoke ?? win.__TAURI_INTERNALS__?.invoke
  if (typeof fn !== 'function') {
    return Promise.reject(new Error('当前不在桌面端环境中'))
  }
  return fn<T>(cmd, args)
}

function listenTauriEvent<T = unknown>(
  eventName: string,
  handler: (payload: T) => void,
): () => void {
  const win = window as unknown as TauriGlobal
  const listen = win.__TAURI__?.event?.listen
  if (typeof listen !== 'function') return () => {}
  let cancelled = false
  let unlisten: (() => void) | null = null
  void listen<T>(eventName, (event) => {
    if (!cancelled) handler(event.payload)
  })
    .then((fn) => {
      if (cancelled) {
        fn()
      } else {
        unlisten = fn
      }
    })
    .catch(() => {})
  return () => {
    cancelled = true
    if (unlisten) unlisten()
  }
}

export function triggerUpdateCheckDialog() {
  window.dispatchEvent(new CustomEvent(OPEN_UPDATE_DIALOG_EVENT))
}

export function invokeDesktopQuit(): Promise<void> {
  return tauriInvoke<void>('desktop_quit_app').catch(() => {})
}

export function openReleasePage(url = DEFAULT_RELEASE_PAGE_URL) {
  const target = url.trim()
  if (!target) return
  if (isTauriDesktop()) {
    void tauriInvoke('open_external_url', { url: target }).catch(() => {
      window.open(target, '_blank', 'noopener,noreferrer')
    })
    return
  }
  window.open(target, '_blank', 'noopener,noreferrer')
}

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return ''
  const units = ['B', 'KB', 'MB', 'GB']
  let value = bytes
  let idx = 0
  while (value >= 1024 && idx < units.length - 1) {
    value /= 1024
    idx += 1
  }
  return `${value >= 100 || idx === 0 ? value.toFixed(0) : value.toFixed(1)} ${units[idx]}`
}

async function checkUpdatesUnified(): Promise<DesktopUpdateCheck> {
  if (isTauriDesktop()) {
    return tauriInvoke<DesktopUpdateCheck>('check_for_update')
  }
  const resp = await fetch(apiUrl('/api/system/updates/check'))
  const data = (await resp.json().catch(() => ({}))) as {
    ok?: boolean
    error?: string
    update?: {
      releases_url?: string
      app_slug?: string
      current_version_name?: string
      current_version_code?: number
      version_name?: string
      version_code?: number
      has_update?: boolean
      force_update?: boolean
      channel_switch?: boolean
      notes?: string
      filename?: string
      size_bytes?: number
      download_url?: string
      platform?: string
      channel?: string
      current_channel?: string
      published_at?: number
    }
  }
  if (!resp.ok || !data.ok || !data.update) {
    throw new Error(data.error || `检查更新失败（HTTP ${resp.status}）`)
  }
  const u = data.update
  const channel = normalizeChannel(u.channel)
  const buildChannel = normalizeChannel(u.current_channel || u.channel)
  const slug = u.app_slug || (channel === 'dev' ? 'astmora-dev' : 'astmora')
  return {
    current_version: u.current_version_name || '当前服务端',
    current_version_code: u.current_version_code ?? 0,
    latest_version: u.version_name || u.current_version_name || '',
    latest_version_code: u.version_code ?? 0,
    available: Boolean(u.has_update),
    force_update: Boolean(u.force_update),
    channel_switch: Boolean(u.channel_switch),
    notes: u.notes || '',
    filename: u.filename || '',
    size_bytes: u.size_bytes ?? 0,
    download_url: u.download_url || '',
    platform: u.platform || 'web',
    channel,
    build_channel: buildChannel,
    release_page_url: u.releases_url
      ? `${u.releases_url.replace(/\/+$/, '')}/apps/${slug}`
      : defaultReleasePageForChannel(channel),
    published_at: u.published_at ?? null,
  }
}

async function fetchServerChannelConfig(): Promise<ServerChannelConfig | null> {
  try {
    const resp = await fetch(apiUrl('/api/system/updates/channel'))
    const data = (await resp.json().catch(() => ({}))) as {
      ok?: boolean
      channel_config?: ServerChannelConfig
    }
    if (!resp.ok || !data.ok || !data.channel_config) return null
    return {
      ...data.channel_config,
      channel: normalizeChannel(data.channel_config.channel),
      current_channel: normalizeChannel(data.channel_config.current_channel),
    }
  } catch {
    return null
  }
}

async function setUpdateChannelUnified(channel: ReleaseChannel): Promise<{
  channel: ReleaseChannel
  buildChannel: ReleaseChannel
  releasePageUrl: string
  desktopVersion?: DesktopAppVersion
}> {
  if (isTauriDesktop()) {
    const updated = await tauriInvoke<DesktopAppVersion>('set_desktop_update_channel', {
      channel,
    })
    const normalized = normalizeChannel(updated.channel)
    const buildChannel = normalizeChannel(updated.build_channel || updated.channel)
    window.dispatchEvent(
      new CustomEvent(UPDATE_CHANNEL_CHANGED_EVENT, {
        detail: { channel: normalized, buildChannel, desktopVersion: updated },
      }),
    )
    return {
      channel: normalized,
      buildChannel,
      releasePageUrl: updated.release_page_url || defaultReleasePageForChannel(normalized),
      desktopVersion: updated,
    }
  }
  const resp = await fetch(apiUrl('/api/system/updates/channel'), {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ channel }),
  })
  const data = (await resp.json().catch(() => ({}))) as {
    ok?: boolean
    error?: string
    channel_config?: ServerChannelConfig
  }
  if (!resp.ok || !data.ok || !data.channel_config) {
    throw new Error(data.error || `切换更新通道失败（HTTP ${resp.status}）`)
  }
  const cfg = data.channel_config
  const normalized = normalizeChannel(cfg.channel)
  const buildChannel = normalizeChannel(cfg.current_channel)
  window.dispatchEvent(
    new CustomEvent(UPDATE_CHANNEL_CHANGED_EVENT, {
      detail: { channel: normalized, buildChannel, serverChannel: cfg },
    }),
  )
  return {
    channel: normalized,
    buildChannel,
    releasePageUrl: cfg.release_page_url || defaultReleasePageForChannel(normalized),
  }
}

export function DesktopUpdateController() {
  const navigate = useNavigate()
  const isDesktop = isTauriDesktop()
  const [open, setOpen] = useState(false)
  const [checking, setChecking] = useState(false)
  const [installing, setInstalling] = useState(false)
  const [result, setResult] = useState<DesktopUpdateCheck | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [progress, setProgress] = useState<UpdateProgressPayload | null>(null)
  const [serverApplyNote, setServerApplyNote] = useState<string | null>(null)

  const runCheck = useCallback(async (silent = false) => {
    if (!silent) {
      setChecking(true)
      setError(null)
    }
    try {
      const check = await checkUpdatesUnified()
      setResult(check)
      publishUpdateCheck(check)
    } catch (err) {
      if (!silent) {
        setError(err instanceof Error ? err.message : String(err))
      }
    } finally {
      if (!silent) {
        setChecking(false)
      }
    }
  }, [])

  // Silent startup check in Tauri desktop mode
  useEffect(() => {
    if (!isDesktop) return
    const timer = window.setTimeout(() => {
      void runCheck(true)
    }, 4500)
    return () => window.clearTimeout(timer)
  }, [isDesktop, runCheck])

  // Listen to custom UI trigger & native tray events
  useEffect(() => {
    const onOpen = () => {
      setOpen(true)
      setProgress(null)
      setServerApplyNote(null)
      void runCheck(false)
    }
    window.addEventListener(OPEN_UPDATE_DIALOG_EVENT, onOpen)
    const unlistenTrayCheck = listenTauriEvent('desktop://check-update-requested', onOpen)
    const unlistenTraySettings = listenTauriEvent('desktop://open-settings-requested', () => {
      void navigate({ to: '/settings' as never, search: {} as never })
    })
    const unlistenProgress = listenTauriEvent<UpdateProgressPayload>(
      'desktop://update-progress',
      (payload) => {
        setProgress(payload)
        if (payload.stage === 'error') {
          setInstalling(false)
          setError(payload.message)
        }
      },
    )
    return () => {
      window.removeEventListener(OPEN_UPDATE_DIALOG_EVENT, onOpen)
      unlistenTrayCheck()
      unlistenTraySettings()
      unlistenProgress()
    }
  }, [navigate, runCheck])

  useEffect(() => {
    if (!open) return
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape' && !installing) {
        setOpen(false)
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [open, installing])

  const handleInstall = async () => {
    setError(null)
    setServerApplyNote(null)
    if (!isDesktop) {
      setInstalling(true)
      setProgress({
        stage: 'downloading',
        downloaded: 0,
        total: result?.size_bytes ?? 0,
        percent: 25,
        message: '正在下载、校验 SHA-256 并切换服务端版本槽位...',
      })
      try {
        const resp = await fetch(apiUrl('/api/system/updates/apply'), {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ restart: true, force: false }),
        })
        const data = (await resp.json().catch(() => ({}))) as {
          ok?: boolean
          error?: string
          apply?: {
            ok?: boolean
            updated?: boolean
            version_name?: string
            restarted?: boolean
            rolled_back?: boolean
            error?: string | null
          }
        }
        if (!resp.ok || !data.ok || !data.apply?.ok) {
          throw new Error(
            data.apply?.error || data.error || `服务端自升级失败（HTTP ${resp.status}）`,
          )
        }
        const apply = data.apply
        setProgress({
          stage: 'done',
          downloaded: result?.size_bytes ?? 0,
          total: result?.size_bytes ?? 0,
          percent: 100,
          message: apply.restarted
            ? `已升级至 v${apply.version_name || result?.latest_version || ''} 并触发服务重启`
            : `已将新版本 v${apply.version_name || result?.latest_version || ''} 切换至 current 槽位`,
        })
        setServerApplyNote(
          apply.restarted
            ? `服务端已升级至 v${apply.version_name || result?.latest_version || ''} 并执行重启，请稍候刷新页面。`
            : `服务端已备份数据库并切换至 v${apply.version_name || result?.latest_version || ''} 槽位；未配置 ASTMORA_APP_RESTART_CMD，请手动重启 astmora-server 服务生效。`,
        )
        await runCheck(true)
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err))
      } finally {
        setInstalling(false)
      }
      return
    }
    setInstalling(true)
    setProgress({
      stage: 'checking',
      downloaded: 0,
      total: result?.size_bytes ?? 0,
      percent: 0,
      message: '正在准备下载更新...',
    })
    try {
      await tauriInvoke<void>('install_update')
    } catch (err) {
      setInstalling(false)
      setError(err instanceof Error ? err.message : String(err))
    }
  }

  if (!open) return null

  const releasePage = result?.release_page_url || DEFAULT_RELEASE_PAGE_URL

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4 backdrop-blur-[2px]"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget && !installing) setOpen(false)
      }}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-label="检查更新"
        className="w-full max-w-md overflow-hidden rounded-xl border border-border bg-popover text-popover-foreground shadow-2xl"
      >
        <div className="flex items-center justify-between border-b border-border px-4 py-3">
          <div className="flex items-center gap-2">
            <ArrowUpCircle size={16} className="text-foreground" />
            <h2 className="text-sm font-medium text-foreground">检查更新</h2>
          </div>
          <button
            type="button"
            disabled={installing}
            onClick={() => setOpen(false)}
            className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-40"
            aria-label="关闭"
          >
            <X size={14} />
          </button>
        </div>

        <div className="space-y-4 px-4 py-4">
          {checking && (
            <div className="flex items-center gap-2.5 rounded-lg border border-border bg-muted/35 px-3 py-3 text-xs text-muted-foreground">
              <Loader2 size={15} className="animate-spin text-foreground" />
              <span>正在连接 Astmora 发布中心检查最新版本...</span>
            </div>
          )}

          {!checking && error && (
            <div className="flex items-start gap-2.5 rounded-lg border border-destructive/40 bg-destructive/10 px-3 py-3 text-xs text-destructive">
              <AlertCircle size={15} className="mt-0.5 shrink-0" />
              <div className="min-w-0 flex-1 space-y-1">
                <p className="font-medium">检查或下载更新失败</p>
                <p className="break-all opacity-90">{error}</p>
              </div>
            </div>
          )}

          {!checking && result && !result.available && (
            <div className="space-y-3">
              <div className="flex items-start gap-2.5 rounded-lg border border-emerald-500/30 bg-emerald-500/10 px-3 py-3 text-xs">
                <CheckCircle2 size={15} className="mt-0.5 shrink-0 text-emerald-500" />
                <div className="space-y-0.5">
                  <p className="font-medium text-foreground">当前已是最新版本</p>
                  <p className="text-muted-foreground">
                    版本 v{result.current_version}
                    {result.platform ? ` · ${result.platform}` : ''}
                    {result.channel ? ` · ${result.channel}` : ''}
                  </p>
                </div>
              </div>
              {result.notes && (
                <div className="max-h-40 overflow-y-auto whitespace-pre-wrap rounded-lg border border-border bg-muted/30 p-3 text-xs leading-relaxed text-muted-foreground">
                  {result.notes}
                </div>
              )}
            </div>
          )}

          {!checking && result && result.available && (
            <div className="space-y-3">
              <div className="flex items-center justify-between gap-2 rounded-lg border border-border bg-muted/40 px-3 py-2.5">
                <div className="min-w-0 space-y-0.5">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="text-sm font-semibold text-foreground">
                      {result.channel_switch
                        ? normalizeChannel(result.channel) === 'dev'
                          ? `切换至开发版 v${result.latest_version}`
                          : `切换回正式版 v${result.latest_version}`
                        : `发现新版本 v${result.latest_version}`}
                    </span>
                    <span
                      className={`rounded px-1.5 py-0.5 text-[10px] font-medium ${
                        normalizeChannel(result.channel) === 'dev'
                          ? 'bg-amber-500/15 text-amber-500'
                          : 'bg-emerald-500/15 text-emerald-500'
                      }`}
                    >
                      {channelDisplayLabel(result.channel)}
                    </span>
                    {result.force_update && (
                      <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-medium text-amber-500">
                        建议立即更新
                      </span>
                    )}
                  </div>
                  <p className="text-[11px] text-muted-foreground">
                    当前 v{result.current_version}
                    {result.build_channel ? ` (${normalizeChannel(result.build_channel)})` : ''}
                    {result.size_bytes > 0 ? ` · ${formatBytes(result.size_bytes)}` : ''}
                    {result.platform ? ` · ${result.platform}` : ''}
                  </p>
                </div>
              </div>

              {result.notes && (
                <div className="max-h-48 overflow-y-auto whitespace-pre-wrap rounded-lg border border-border bg-background p-3 text-xs leading-relaxed text-foreground/90">
                  {result.notes}
                </div>
              )}
            </div>
          )}

          {progress && installing && (
            <div className="space-y-1.5 rounded-lg border border-border bg-muted/30 p-3">
              <div className="flex items-center justify-between text-[11px]">
                <span className="text-foreground">{progress.message}</span>
                <span className="tabular-nums text-muted-foreground">
                  {progress.total > 0
                    ? `${formatBytes(progress.downloaded)} / ${formatBytes(progress.total)} (${progress.percent}%)`
                    : `${progress.percent}%`}
                </span>
              </div>
              <div className="h-1.5 w-full overflow-hidden rounded-full bg-muted">
                <div
                  className="h-full rounded-full bg-foreground transition-all duration-150"
                  style={{ width: `${Math.max(4, Math.min(100, progress.percent))}%` }}
                />
              </div>
            </div>
          )}

          {serverApplyNote && !installing && (
            <div className="flex items-start gap-2.5 rounded-lg border border-emerald-500/30 bg-emerald-500/10 px-3 py-3 text-xs text-foreground">
              <CheckCircle2 size={15} className="mt-0.5 shrink-0 text-emerald-500" />
              <p className="leading-relaxed">{serverApplyNote}</p>
            </div>
          )}
        </div>

        <div className="flex items-center justify-between gap-2 border-t border-border bg-muted/20 px-4 py-2.5">
          <button
            type="button"
            onClick={() => openReleasePage(releasePage)}
            className="inline-flex items-center gap-1.5 rounded-md px-2 py-1.5 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
          >
            <ExternalLink size={12.5} />
            <span>打开发布页</span>
          </button>

          <div className="flex items-center gap-2">
            <button
              type="button"
              disabled={checking || installing}
              onClick={() => void runCheck(false)}
              className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-background px-3 text-xs text-foreground transition-colors hover:bg-muted disabled:opacity-50"
            >
              <RefreshCw size={12.5} className={checking ? 'animate-spin' : ''} />
              <span>重新检查</span>
            </button>

            {result?.available && (
              <button
                type="button"
                disabled={installing}
                onClick={() => void handleInstall()}
                className="inline-flex h-8 items-center gap-1.5 rounded-md bg-foreground px-3 text-xs font-medium text-background transition-opacity hover:opacity-90 disabled:opacity-50"
              >
                {installing ? (
                  <Loader2 size={12.5} className="animate-spin" />
                ) : (
                  <Download size={12.5} />
                )}
                <span>
                  {result.channel_switch
                    ? isDesktop
                      ? normalizeChannel(result.channel) === 'dev'
                        ? '下载并切至开发版'
                        : '下载并切回正式版'
                      : normalizeChannel(result.channel) === 'dev'
                        ? '切换服务端至开发版'
                        : '切换服务端至正式版'
                    : isDesktop
                      ? '立即下载并更新'
                      : '一键升级服务端'}
                </span>
              </button>
            )}
          </div>
        </div>
      </div>
    </div>
  )
}

function useDesktopAppVersion(): DesktopAppVersion | null {
  const isDesktop = isTauriDesktop()
  const [appVersion, setAppVersion] = useState<DesktopAppVersion | null>(null)

  useEffect(() => {
    if (!isDesktop) return
    void tauriInvoke<DesktopAppVersion>('get_desktop_app_version')
      .then((info) => setAppVersion(info))
      .catch(() => {})
    const onChannelChanged = (event: Event) => {
      const detail = (event as CustomEvent<{ desktopVersion?: DesktopAppVersion }>).detail
      if (detail?.desktopVersion) {
        setAppVersion(detail.desktopVersion)
      }
    }
    window.addEventListener(UPDATE_CHANNEL_CHANGED_EVENT, onChannelChanged)
    return () => window.removeEventListener(UPDATE_CHANNEL_CHANGED_EVENT, onChannelChanged)
  }, [isDesktop])

  return appVersion
}

function useServerChannelConfig(): ServerChannelConfig | null {
  const isDesktop = isTauriDesktop()
  const [serverChannel, setServerChannel] = useState<ServerChannelConfig | null>(null)

  useEffect(() => {
    if (isDesktop) return
    let cancelled = false
    void fetchServerChannelConfig().then((cfg) => {
      if (!cancelled && cfg) setServerChannel(cfg)
    })
    const onChannelChanged = (event: Event) => {
      const detail = (event as CustomEvent<{ serverChannel?: ServerChannelConfig }>).detail
      if (detail?.serverChannel) {
        setServerChannel(detail.serverChannel)
      }
    }
    window.addEventListener(UPDATE_CHANNEL_CHANGED_EVENT, onChannelChanged)
    return () => {
      cancelled = true
      window.removeEventListener(UPDATE_CHANNEL_CHANGED_EVENT, onChannelChanged)
    }
  }, [isDesktop])

  return serverChannel
}

export function DesktopTrayCard() {
  const isDesktop = isTauriDesktop()
  const appVersion = useDesktopAppVersion()

  if (!isDesktop) return null

  const enabled = appVersion?.tray_installed !== false

  return (
    <SettingsGroup
      title="系统托盘"
      description="配置桌面端关闭窗口后的后台常驻行为。"
      label="系统托盘"
    >
      <SettingsRow
        title="系统托盘常驻"
        description={
          enabled
            ? '点击窗口右上角关闭按钮将最小化到系统托盘；单击托盘图标可快速唤起，右键托盘或主菜单可彻底退出。'
            : '当前桌面环境未启用系统托盘，关闭窗口将直接退出。'
        }
        control={
          <span
            className={`inline-flex shrink-0 items-center rounded-md px-2 py-0.5 text-[11px] font-medium ${
              enabled
                ? 'bg-emerald-500/15 text-emerald-500'
                : 'bg-muted text-muted-foreground'
            }`}
          >
            {enabled ? '已启用' : '未启用'}
          </span>
        }
      />
    </SettingsGroup>
  )
}

function formatVersionLabel(raw: string): string {
  const trimmed = raw.trim()
  if (!trimmed) return '—'
  return /^\d/.test(trimmed) ? `v${trimmed}` : trimmed
}

export function AppUpdateCard() {
  const isDesktop = isTauriDesktop()
  const appVersion = useDesktopAppVersion()
  const serverChannel = useServerChannelConfig()
  const [checking, setChecking] = useState(false)
  const [switchingChannel, setSwitchingChannel] = useState(false)
  const [checkResult, setCheckResult] = useState<DesktopUpdateCheck | null>(
    () => cachedUpdateCheck,
  )
  const [error, setError] = useState<string | null>(null)

  useEffect(() => {
    const onChecked = (event: Event) => {
      const detail = (event as CustomEvent<DesktopUpdateCheck | null>).detail
      if (detail) setCheckResult(detail)
    }
    window.addEventListener(UPDATE_CHECKED_EVENT, onChecked)
    return () => window.removeEventListener(UPDATE_CHECKED_EVENT, onChecked)
  }, [])

  const activeChannel: ReleaseChannel = normalizeChannel(
    checkResult?.channel || appVersion?.channel || serverChannel?.channel || 'stable',
  )
  const runningBuildChannel: ReleaseChannel = normalizeChannel(
    appVersion?.build_channel ||
      checkResult?.build_channel ||
      serverChannel?.current_channel ||
      activeChannel,
  )

  const handleQuickCheck = async () => {
    setChecking(true)
    setError(null)
    try {
      const res = await checkUpdatesUnified()
      setCheckResult(res)
      publishUpdateCheck(res)
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setChecking(false)
    }
  }

  const handleSwitchChannel = async (next: ReleaseChannel) => {
    if (next === activeChannel || switchingChannel) return
    setSwitchingChannel(true)
    setError(null)
    try {
      await setUpdateChannelUnified(next)
      const res = await checkUpdatesUnified()
      setCheckResult(res)
      publishUpdateCheck(res)
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setSwitchingChannel(false)
    }
  }

  const releasePage =
    checkResult?.release_page_url ||
    appVersion?.release_page_url ||
    serverChannel?.release_page_url ||
    defaultReleasePageForChannel(activeChannel)

  return (
    <SettingsGroup
      title="软件更新"
      description="支持正式版（main / stable）与开发版（dev）双通道发版，桌面端与服务端均可一键切换与升级。"
      label="软件更新"
    >
      <SettingsRow
        title="更新通道"
        description={
          activeChannel === 'dev'
            ? '当前订阅开发版（dl.astmora.ai/apps/astmora-dev），优先获取 dev 分支与自进化新版本。'
            : '当前订阅正式版（dl.astmora.ai/apps/astmora），仅推送经主人验收的 main 稳定版本。'
        }
        control={
          <div className="inline-flex shrink-0 items-center rounded-lg border border-border bg-muted/40 p-0.5 text-xs">
            {(['stable', 'dev'] as const).map((ch) => {
              const selected = activeChannel === ch
              return (
                <button
                  key={ch}
                  type="button"
                  disabled={switchingChannel || checking}
                  onClick={() => void handleSwitchChannel(ch)}
                  className={`rounded-md px-2.5 py-1 text-xs font-medium transition-colors disabled:opacity-50 ${
                    selected
                      ? ch === 'dev'
                        ? 'bg-amber-500/20 text-amber-600 shadow-xs dark:text-amber-400'
                        : 'bg-background text-foreground shadow-xs'
                      : 'text-muted-foreground hover:text-foreground'
                  }`}
                >
                  {ch === 'dev' ? '开发版' : '正式版'}
                </button>
              )
            })}
          </div>
        }
      />
      <SettingsRow
        title={
          <div className="flex flex-wrap items-center gap-2">
            <span>
              {isDesktop
                ? `Astmora 桌面端 ${formatVersionLabel(appVersion?.version_name || checkResult?.current_version || '—')}`
                : checkResult?.current_version
                  ? `Astmora 服务端 ${formatVersionLabel(checkResult.current_version)}`
                  : 'Astmora Web 工作台'}
            </span>
            {runningBuildChannel === 'dev' && (
              <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-[11px] font-medium text-amber-600 dark:text-amber-400">
                开发版
              </span>
            )}
            {checkResult && !checkResult.available && (
              <span className="rounded bg-emerald-500/15 px-1.5 py-0.5 text-[11px] font-medium text-emerald-500">
                已是最新
              </span>
            )}
            {checkResult?.available && (
              <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-[11px] font-medium text-amber-500">
                {checkResult.channel_switch
                  ? activeChannel === 'dev'
                    ? `可切至开发版 v${checkResult.latest_version}`
                    : `可切回正式版 v${checkResult.latest_version}`
                  : `可更新至 v${checkResult.latest_version}`}
              </span>
            )}
          </div>
        }
        description={
          isDesktop
            ? `平台 ${appVersion?.platform || checkResult?.platform || 'desktop'} · 订阅 ${channelDisplayLabel(activeChannel)}${
                runningBuildChannel !== activeChannel
                  ? `（当前安装：${channelDisplayLabel(runningBuildChannel)}）`
                  : ''
              }`
            : `平台 ${checkResult?.platform || serverChannel?.platform || 'server'} · 订阅 ${channelDisplayLabel(activeChannel)}${
                runningBuildChannel !== activeChannel
                  ? `（当前运行：${channelDisplayLabel(runningBuildChannel)}）`
                  : ''
              }`
        }
        control={
          <div className="flex shrink-0 items-center gap-2">
            <button
              type="button"
              onClick={() => openReleasePage(releasePage)}
              className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-background px-2.5 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
            >
              <ExternalLink size={12.5} />
              <span>{activeChannel === 'dev' ? '开发版发布页' : '正式版发布页'}</span>
            </button>
            <button
              type="button"
              disabled={checking || switchingChannel}
              onClick={() => {
                if (checkResult?.available) {
                  triggerUpdateCheckDialog()
                } else {
                  void handleQuickCheck()
                }
              }}
              className="inline-flex h-8 items-center gap-1.5 rounded-md bg-foreground px-3 text-xs font-medium text-background transition-opacity hover:opacity-90 disabled:opacity-50"
            >
              {checking || switchingChannel ? (
                <Loader2 size={12.5} className="animate-spin" />
              ) : checkResult?.available ? (
                <Download size={12.5} />
              ) : (
                <RefreshCw size={12.5} />
              )}
              <span>
                {checkResult?.available
                  ? checkResult.channel_switch
                    ? '查看并切换'
                    : '查看并更新'
                  : '检查更新'}
              </span>
            </button>
          </div>
        }
      >
        {error && (
          <div className="rounded-lg border border-destructive/30 bg-destructive/10 px-3 py-2 text-xs text-destructive">
            检查更新失败：{error}
          </div>
        )}
        {!error && checkResult?.available && checkResult.notes && (
          <div className="max-h-40 overflow-y-auto whitespace-pre-wrap rounded-lg border border-border/80 bg-muted/35 p-3 text-xs leading-relaxed text-muted-foreground">
            {checkResult.notes}
          </div>
        )}
      </SettingsRow>
    </SettingsGroup>
  )
}

export function AboutAstmoraSection() {
  const isDesktop = isTauriDesktop()
  const appVersion = useDesktopAppVersion()
  const serverChannel = useServerChannelConfig()
  const [checkResult, setCheckResult] = useState<DesktopUpdateCheck | null>(
    () => cachedUpdateCheck,
  )

  useEffect(() => {
    const onChecked = (event: Event) => {
      const detail = (event as CustomEvent<DesktopUpdateCheck | null>).detail
      if (detail) setCheckResult(detail)
    }
    window.addEventListener(UPDATE_CHECKED_EVENT, onChecked)
    return () => window.removeEventListener(UPDATE_CHECKED_EVENT, onChecked)
  }, [])

  const versionLabel = isDesktop
    ? appVersion?.version_name || checkResult?.current_version || '—'
    : checkResult?.current_version || 'Web 工作台'
  const versionCode = appVersion?.version_code || checkResult?.current_version_code || 0
  const platformLabel =
    appVersion?.platform ||
    checkResult?.platform ||
    serverChannel?.platform ||
    (isDesktop ? 'desktop' : 'web')
  const channelLabel = normalizeChannel(
    checkResult?.channel || appVersion?.channel || serverChannel?.channel || 'stable',
  )
  const buildChannelLabel = normalizeChannel(
    appVersion?.build_channel ||
      checkResult?.build_channel ||
      serverChannel?.current_channel ||
      channelLabel,
  )
  const stableReleasePage = serverChannel?.stable_page_url || DEFAULT_RELEASE_PAGE_URL
  const devReleasePage = serverChannel?.dev_page_url || DEFAULT_DEV_RELEASE_PAGE_URL

  return (
    <div className="space-y-6">
      <SettingsCard className="p-5">
        <div className="flex flex-col gap-4 sm:flex-row sm:items-center sm:justify-between">
          <div className="flex min-w-0 items-center gap-3.5">
            <div className="inline-flex size-12 shrink-0 items-center justify-center rounded-2xl border border-border/80 bg-muted/60 text-foreground">
              <AstmoraLogo className="size-6" />
            </div>
            <div className="min-w-0 space-y-1">
              <div className="flex flex-wrap items-center gap-2">
                <h2 className="text-base font-semibold tracking-tight text-foreground">Astmora</h2>
                <span className="rounded-md bg-muted px-2 py-0.5 font-mono text-[11px] font-medium text-muted-foreground">
                  {formatVersionLabel(versionLabel)}
                </span>
                <span
                  className={`rounded-md px-2 py-0.5 text-[11px] font-medium ${
                    buildChannelLabel === 'dev'
                      ? 'bg-amber-500/15 text-amber-600 dark:text-amber-400'
                      : 'bg-emerald-500/15 text-emerald-600 dark:text-emerald-400'
                  }`}
                >
                  {buildChannelLabel === 'dev' ? '开发版' : '正式版'}
                </span>
              </div>
              <p className="text-xs text-muted-foreground">
                跨端 AI 智能体工作台 · 多设备协同、安全执行与自托管中枢
              </p>
            </div>
          </div>

          <div className="flex shrink-0 flex-wrap items-center gap-2 self-start sm:self-center">
            <button
              type="button"
              onClick={() => openReleasePage(stableReleasePage)}
              className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-background px-3 text-xs text-foreground transition-colors hover:bg-muted"
            >
              <ExternalLink size={12.5} />
              <span>正式版发布页</span>
            </button>
            <button
              type="button"
              onClick={() => openReleasePage(devReleasePage)}
              className="inline-flex h-8 items-center gap-1.5 rounded-md border border-amber-500/35 bg-amber-500/10 px-3 text-xs text-amber-600 transition-colors hover:bg-amber-500/15 dark:text-amber-400"
            >
              <ExternalLink size={12.5} />
              <span>开发版发布页</span>
            </button>
          </div>
        </div>
      </SettingsCard>

      <AppUpdateCard />

      <SettingsGroup title="版本与环境" label="版本与环境">
        <SettingsRow
          title="运行形态"
          description={isDesktop ? '本地桌面工作台（Tauri）' : '浏览器 Web 工作台'}
          control={
            <span className="font-mono text-xs text-muted-foreground">
              {isDesktop ? 'Desktop' : 'Web'}
            </span>
          }
        />
        <SettingsRow
          title="当前版本"
          description={versionCode > 0 ? `构建编号 ${versionCode}` : '可通过上方软件更新检测最新发行版本'}
          control={
            <span className="font-mono text-xs text-foreground">
              {formatVersionLabel(versionLabel)}
            </span>
          }
        />
        <SettingsRow
          title="发布平台与通道"
          description="用于匹配客户端或服务端增量更新包"
          control={
            <span className="font-mono text-xs text-muted-foreground">
              {platformLabel} · {channelLabel}
            </span>
          }
        />
      </SettingsGroup>
    </div>
  )
}
