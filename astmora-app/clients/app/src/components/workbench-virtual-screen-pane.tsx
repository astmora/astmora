import { useQuery, useQueryClient } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import {
  Camera,
  Check,
  Copy,
  Eye,
  FileText,
  Hand,
  Laptop,
  Loader2,
  MessageSquarePlus,
  Monitor,
  MousePointerClick,
  PanelRight,
  PictureInPicture2,
  Play,
  Plus,
  RefreshCw,
  Search,
  Send,
  Smartphone,
  Square,
  SquareArrowOutUpRight,
  X,
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState, type FormEvent } from 'react'
import { Select } from '@/components/ui/select'

import {
  VirtualScreenStage,
  type VirtualScreenMeta,
  type VirtualScreenStageHandle,
  type VirtualScreenStats,
  type VirtualScreenStatus,
} from '@/components/virtual-screen-stage'
import {
  closeVirtualScreenPip,
  dockVirtualScreenToWorkbench,
  isPhoneAsset,
  isScreenCapableAsset,
  normalizeScreenAssets,
  openVirtualScreenPip,
  setVirtualScreenTarget,
  startVirtualScreen,
  stopVirtualScreen,
  updateVirtualScreenPrefs,
  useVirtualScreenState,
  type AndroidVirtualSession,
  type ControlScreenAsset,
  type DesktopControlState,
  type DesktopDisplayInfo,
} from '@/lib/virtual-screen-store'
import { resolveEffectiveControlFps } from '@/lib/h264-stream'
import { apiUrl } from '@/server-base'

type AndroidAppItem = {
  pkg: string
  label: string
  system?: boolean
}

type TextScreenSnapshot = {
  seq: number
  device_id: string
  display_label: string
  captured_at_ms: number
  width: number
  height: number
  diff_percent: number
  infer_ms: number
  engine: string
  summary: string
  delta: string
  markdown: string
  private_app?: string
}

type TextScreenStatus = {
  device_id: string
  running: boolean
  interval_ms: number
  min_diff_percent: number
  max_edge: number
  display?: string
  display_id: number
  scans_total: number
  skipped_unchanged: number
  errors_total: number
  avg_infer_ms: number
  last_infer_ms: number
  last_engine?: string
  last_scan_at_ms?: number
  last_error?: string
  endpoint_configured: boolean
  model_configured: string
  history_len: number
  latest?: TextScreenSnapshot
}

function formatScanTime(tsMs: number): string {
  try {
    return new Date(tsMs).toLocaleTimeString('zh-CN', {
      hour12: false,
      hour: '2-digit',
      minute: '2-digit',
      second: '2-digit',
    })
  } catch {
    return ''
  }
}

export async function fetchControlDevices(refresh = false): Promise<ControlScreenAsset[]> {
  const qs = refresh ? '?refresh=true' : ''
  const response = await fetch(apiUrl(`/api/control/devices${qs}`), {
    headers: { accept: 'application/json' },
    cache: 'no-store',
  })
  if (!response.ok) {
    return []
  }
  const body = (await response.json().catch(() => null)) as {
    devices?: ControlScreenAsset[]
  } | null
  return Array.isArray(body?.devices)
    ? body.devices.map((d) => ({ ...d, source: 'control' as const }))
    : []
}

export async function fetchScreenDevices(refresh = false): Promise<ControlScreenAsset[]> {
  const controlDevices = await fetchControlDevices(refresh).catch(() => [])
  return normalizeScreenAssets(controlDevices)
}

export async function invokeControlDeviceAction(
  deviceId: string,
  action: string,
  params: Record<string, unknown> = {},
): Promise<Record<string, unknown>> {
  const response = await fetch(
    apiUrl(`/api/control/devices/${encodeURIComponent(deviceId)}/invoke`),
    {
      method: 'POST',
      headers: {
        'content-type': 'application/json',
        accept: 'application/json',
      },
      body: JSON.stringify({ action, params, ai: false }),
    },
  )
  const body = (await response.json().catch(() => null)) as {
    result?: Record<string, unknown>
    error?: string
  } | null
  if (!response.ok) {
    throw new Error(body?.error || `执行 ${action} 失败`)
  }
  return body?.result ?? {}
}

export async function invokeScreenAssetAction(
  asset: Pick<ControlScreenAsset, 'id' | 'source'>,
  action: string,
  params: Record<string, unknown> = {},
): Promise<Record<string, unknown>> {
  return invokeControlDeviceAction(asset.id, action, params)
}

function formatPlatformLabel(asset: ControlScreenAsset): string {
  const os = (asset.host_platform || '').trim().toLowerCase()
  if (os === 'windows') return 'Windows'
  if (os === 'linux') return 'Linux'
  if (os === 'macos') return 'macOS'
  if (os === 'android') return 'Android'
  if (os === 'harmonyos') return 'HarmonyOS'
  return asset.kind === 'phone' ? '手机' : '桌面'
}

function statusDotClass(status: VirtualScreenStatus): string {
  if (status === 'live') return 'bg-emerald-500'
  if (status === 'connecting') return 'bg-amber-400 animate-pulse'
  if (status === 'error') return 'bg-destructive'
  return 'bg-muted-foreground/45'
}

export function WorkbenchVirtualScreenPane({
  agentId: _agentId,
  workClient,
  visible,
  onInsertContext,
}: {
  agentId: string
  workClient: string
  visible: boolean
  onInsertContext?: (text: string, files?: File[]) => void
}) {
  const queryClient = useQueryClient()
  const state = useVirtualScreenState()
  const stageRef = useRef<VirtualScreenStageHandle | null>(null)

  const [streamStatus, setStreamStatus] = useState<VirtualScreenStatus>('idle')
  const [meta, setMeta] = useState<VirtualScreenMeta | null>(null)
  const [stats, setStats] = useState<VirtualScreenStats>({ fps: 0, kbps: 0, backend: 'none' })
  const [controlState, setControlState] = useState<DesktopControlState | null>(null)
  const [displays, setDisplays] = useState<DesktopDisplayInfo[]>([])
  const [virtualSessions, setVirtualSessions] = useState<AndroidVirtualSession[]>([])
  const [textDraft, setTextDraft] = useState('')
  const [actionNotice, setActionNotice] = useState('')

  // Android virtual app launcher popover state
  const [appPickerOpen, setAppPickerOpen] = useState(false)
  const [appsLoading, setAppsLoading] = useState(false)
  const [appsError, setAppsError] = useState('')
  const [androidApps, setAndroidApps] = useState<AndroidAppItem[]>([])
  const [appFilter, setAppFilter] = useState('')
  const [virtualPending, setVirtualPending] = useState(false)

  // Live semantic text-screenshot panel state
  const [textScanOpen, setTextScanOpen] = useState(false)
  const [textScanStatus, setTextScanStatus] = useState<TextScreenStatus | null>(null)
  const [textScanHistory, setTextScanHistory] = useState<TextScreenSnapshot[]>([])
  const [textScanSelectedSeq, setTextScanSelectedSeq] = useState<number | null>(null)
  const [textScanQuery, setTextScanQuery] = useState('')
  const [textScanPending, setTextScanPending] = useState(false)
  const [textScanError, setTextScanError] = useState('')
  const [textScanCopied, setTextScanCopied] = useState(false)
  const textScanQueryRef = useRef(textScanQuery)
  textScanQueryRef.current = textScanQuery

  const assetsQuery = useQuery({
    queryKey: ['control-screen-assets'],
    queryFn: () => fetchScreenDevices(false),
    enabled: visible,
    staleTime: 8_000,
    retry: false,
  })

  const screenAssets = useMemo(
    () => (assetsQuery.data ?? []).filter(isScreenCapableAsset),
    [assetsQuery.data],
  )

  useEffect(() => {
    if (screenAssets.length === 0) return
    if (state.assetId && screenAssets.some((a) => a.id === state.assetId)) return
    const meshClientId = workClient.startsWith('mesh:') ? workClient.slice(5) : ''
    const chosen =
      (meshClientId && screenAssets.find((a) => a.id === meshClientId)) ||
      screenAssets.find((a) => !isPhoneAsset(a) && !a.is_local) ||
      screenAssets.find((a) => !isPhoneAsset(a)) ||
      screenAssets[0]
    if (chosen) {
      setVirtualScreenTarget({ assetId: chosen.id, display: 'auto', displayId: 0 })
    }
  }, [screenAssets, state.assetId, workClient])

  const activeAsset = useMemo(
    () => screenAssets.find((a) => a.id === state.assetId) ?? null,
    [screenAssets, state.assetId],
  )
  const isPhone = isPhoneAsset(activeAsset)

  const handleSelectAsset = (nextId: string) => {
    setMeta(null)
    setControlState(null)
    setDisplays([])
    setVirtualSessions([])
    setAppPickerOpen(false)
    setAndroidApps([])
    setActionNotice('')
    setTextScanStatus(null)
    setTextScanHistory([])
    setTextScanSelectedSeq(null)
    setTextScanError('')
    setVirtualScreenTarget({ assetId: nextId, display: 'auto', displayId: 0 })
  }

  const refreshTextScanHistory = useCallback(
    async (deviceId: string, q: string) => {
      try {
        const params = new URLSearchParams({ device_id: deviceId, limit: '10' })
        if (q.trim()) params.set('q', q.trim())
        const res = await fetch(
          apiUrl(`/api/live-control/text-screen/history?${params.toString()}`),
          { headers: { accept: 'application/json' }, cache: 'no-store' },
        )
        if (!res.ok) return
        const body = (await res.json().catch(() => null)) as {
          items?: TextScreenSnapshot[]
        } | null
        if (Array.isArray(body?.items)) {
          setTextScanHistory(body.items)
        }
      } catch {
        // Ignore transient polling failures; SSE will recover.
      }
    },
    [],
  )

  useEffect(() => {
    if (!visible || !textScanOpen || !activeAsset?.id) return
    void refreshTextScanHistory(activeAsset.id, textScanQuery)
  }, [activeAsset?.id, refreshTextScanHistory, textScanOpen, textScanQuery, visible])

  useEffect(() => {
    if (!visible || !textScanOpen || !activeAsset?.id) return
    const deviceId = activeAsset.id
    let cancelled = false

    void (async () => {
      try {
        const res = await fetch(
          apiUrl(`/api/live-control/text-screen/status?device_id=${encodeURIComponent(deviceId)}`),
          { headers: { accept: 'application/json' }, cache: 'no-store' },
        )
        if (!res.ok || cancelled) return
        const body = (await res.json().catch(() => null)) as {
          status?: TextScreenStatus
        } | null
        if (!cancelled && body?.status) {
          setTextScanStatus(body.status)
        }
      } catch {
        // Ignore initial status error; SSE reports status on open.
      }
    })()

    const es = new EventSource(
      apiUrl(`/api/live-control/text-screen/stream?device_id=${encodeURIComponent(deviceId)}`),
    )
    const onStatus = (ev: MessageEvent) => {
      try {
        const payload = JSON.parse(String(ev.data)) as { status?: TextScreenStatus }
        if (!cancelled && payload?.status) {
          setTextScanStatus(payload.status)
        }
      } catch {
        // ignore malformed frame
      }
    }
    const onSnapshot = (ev: MessageEvent) => {
      try {
        const payload = JSON.parse(String(ev.data)) as { snapshot?: TextScreenSnapshot }
        const snap = payload?.snapshot
        if (!cancelled && snap) {
          setTextScanError('')
          setTextScanHistory((prev) => {
            const needle = textScanQueryRef.current.trim().toLowerCase()
            if (needle) {
              const hay = `${snap.summary}\n${snap.delta}\n${snap.markdown}\n${snap.display_label}`.toLowerCase()
              if (!hay.includes(needle)) return prev
            }
            const next = [snap, ...prev.filter((item) => item.seq !== snap.seq)]
            return next.slice(0, 10)
          })
          setTextScanStatus((prev) => (prev ? { ...prev, latest: snap, last_error: undefined } : prev))
        }
      } catch {
        // ignore malformed frame
      }
    }
    const onErrorEvent = (ev: MessageEvent) => {
      if (typeof ev.data !== 'string' || !ev.data.trim()) return
      try {
        const payload = JSON.parse(ev.data) as { message?: string }
        if (!cancelled && payload?.message) {
          setTextScanError(payload.message)
        }
      } catch {
        // ignore network SSE error event
      }
    }
    es.addEventListener('status', onStatus)
    es.addEventListener('snapshot', onSnapshot)
    es.addEventListener('error', onErrorEvent)

    return () => {
      cancelled = true
      es.removeEventListener('status', onStatus)
      es.removeEventListener('snapshot', onSnapshot)
      es.removeEventListener('error', onErrorEvent)
      es.close()
    }
  }, [activeAsset?.id, textScanOpen, visible])

  const handleToggleTextScan = useCallback(async () => {
    if (!activeAsset) return
    setTextScanPending(true)
    setTextScanError('')
    try {
      const running = Boolean(textScanStatus?.running)
      const url = running
        ? '/api/live-control/text-screen/stop'
        : '/api/live-control/text-screen/start'
      const payload = running
        ? { device_id: activeAsset.id }
        : {
            device_id: activeAsset.id,
            interval_ms: 2500,
            min_diff_percent: 2.0,
            max_edge: 960,
            display: !isPhone && state.display && state.display !== 'auto' ? state.display : undefined,
            display_id: isPhone ? state.displayId : 0,
          }
      const res = await fetch(apiUrl(url), {
        method: 'POST',
        headers: { 'content-type': 'application/json', accept: 'application/json' },
        body: JSON.stringify(payload),
      })
      const body = (await res.json().catch(() => null)) as {
        status?: TextScreenStatus
        error?: string
      } | null
      if (!res.ok) {
        throw new Error(body?.error || (running ? '停止文字扫描失败' : '启动文字扫描失败'))
      }
      if (body?.status) setTextScanStatus(body.status)
    } catch (err) {
      setTextScanError(err instanceof Error ? err.message : '切换文字扫描状态失败')
    } finally {
      setTextScanPending(false)
    }
  }, [activeAsset, isPhone, state.display, state.displayId, textScanStatus?.running])

  const handleScanTextOnce = useCallback(async () => {
    if (!activeAsset) return
    setTextScanPending(true)
    setTextScanError('')
    try {
      const res = await fetch(apiUrl('/api/live-control/text-screen/scan'), {
        method: 'POST',
        headers: { 'content-type': 'application/json', accept: 'application/json' },
        body: JSON.stringify({
          device_id: activeAsset.id,
          display: !isPhone && state.display && state.display !== 'auto' ? state.display : undefined,
          display_id: isPhone ? state.displayId : 0,
          max_edge: 960,
          force: true,
        }),
      })
      const body = (await res.json().catch(() => null)) as {
        snapshot?: TextScreenSnapshot
        status?: TextScreenStatus
        error?: string
      } | null
      if (!res.ok) {
        throw new Error(body?.error || '立即扫描失败')
      }
      if (body?.status) setTextScanStatus(body.status)
      if (body?.snapshot) {
        setTextScanSelectedSeq(body.snapshot.seq)
        void refreshTextScanHistory(activeAsset.id, textScanQuery)
      }
    } catch (err) {
      setTextScanError(err instanceof Error ? err.message : '立即扫描失败')
    } finally {
      setTextScanPending(false)
    }
  }, [activeAsset, isPhone, refreshTextScanHistory, state.display, state.displayId, textScanQuery])

  const inspectedSnapshot = useMemo(() => {
    if (textScanSelectedSeq !== null) {
      const found = textScanHistory.find((item) => item.seq === textScanSelectedSeq)
      if (found) return found
    }
    return textScanHistory[0] ?? textScanStatus?.latest ?? null
  }, [textScanHistory, textScanSelectedSeq, textScanStatus?.latest])

  const handleInsertTextScan = useCallback(() => {
    if (!onInsertContext || !activeAsset || !inspectedSnapshot) return
    const header = `[实时文字扫描件 · ${activeAsset.name} (${inspectedSnapshot.display_label}) · #${inspectedSnapshot.seq}]`
    onInsertContext(`${header}\n${inspectedSnapshot.markdown}`)
  }, [activeAsset, inspectedSnapshot, onInsertContext])

  const handleCopyTextScan = useCallback(async () => {
    if (!inspectedSnapshot) return
    try {
      await navigator.clipboard.writeText(inspectedSnapshot.markdown)
      setTextScanCopied(true)
      window.setTimeout(() => setTextScanCopied(false), 1500)
    } catch {
      setTextScanError('复制失败，请手动选择文本')
    }
  }, [inspectedSnapshot])

  useEffect(() => {
    if (state.streamEnabled) return
    setStreamStatus('idle')
    setMeta(null)
    setControlState(null)
    setDisplays([])
    setVirtualSessions([])
  }, [state.streamEnabled])

  const handleStartStream = useCallback(() => {
    setActionNotice('')
    startVirtualScreen()
  }, [])

  const handleStopStream = useCallback(() => {
    setActionNotice('')
    setAppPickerOpen(false)
    stopVirtualScreen()
  }, [])

  const handleRefreshAssets = useCallback(async () => {
    setActionNotice('')
    const fresh = await fetchScreenDevices(true).catch((err: unknown) => {
      setActionNotice(err instanceof Error ? err.message : '刷新设备失败')
      return null
    })
    if (fresh) {
      queryClient.setQueryData(['control-screen-assets'], fresh)
    }
  }, [queryClient])

  const isNativeH264Asset = Boolean(
    activeAsset?.source === 'control' && activeAsset.h264_supported && !isPhone,
  )

  const cycleFps = () => {
    if (isNativeH264Asset) {
      const effective = resolveEffectiveControlFps(state.fps, true)
      const next = effective < 20 ? 30 : effective < 45 ? 60 : 15
      updateVirtualScreenPrefs({ fps: next })
      return
    }
    const next = state.fps <= 2 ? 5 : state.fps <= 5 ? 10 : 2
    updateVirtualScreenPrefs({ fps: next })
  }

  const handleCaptureToChat = async () => {
    if (!onInsertContext || !activeAsset) return
    const file = await stageRef.current?.capturePngFile()
    if (!file) {
      setActionNotice('当前尚未收到可用画面帧')
      return
    }
    const targetTag = isPhone
      ? state.displayId > 0
        ? `隔离屏 #${state.displayId}`
        : '主屏幕'
      : state.display && state.display !== 'auto'
        ? state.display
        : '主屏幕'
    onInsertContext(`[隔离屏截屏 · ${activeAsset.name} (${targetTag})]`, [file])
  }

  const handleSendText = (e: FormEvent) => {
    e.preventDefault()
    const text = textDraft.trim()
    if (!text) return
    if (isPhone) {
      stageRef.current?.sendInput({ operation: 'type', text, submit: true })
    } else {
      stageRef.current?.sendInput({ kind: 'text', text, submit: true })
    }
    setTextDraft('')
  }

  const openAndroidAppPicker = async () => {
    if (!activeAsset || !isPhone) return
    const nextOpen = !appPickerOpen
    setAppPickerOpen(nextOpen)
    if (!nextOpen || androidApps.length > 0) return
    setAppsLoading(true)
    setAppsError('')
    try {
      const res = await invokeScreenAssetAction(activeAsset, 'android.apps', {})
      const rawApps = Array.isArray(res.apps) ? res.apps : []
      const parsed: AndroidAppItem[] = rawApps
        .map((item): AndroidAppItem | null => {
          if (!item || typeof item !== 'object') return null
          const obj = item as Record<string, unknown>
          const pkg = String(obj.pkg ?? obj.packageName ?? '').trim()
          const label = String(obj.label ?? obj.name ?? pkg).trim()
          if (!pkg) return null
          return { pkg, label, system: Boolean(obj.system) }
        })
        .filter((x): x is AndroidAppItem => x !== null)
      setAndroidApps(parsed)
    } catch (err) {
      setAppsError(err instanceof Error ? err.message : '加载应用列表失败')
    } finally {
      setAppsLoading(false)
    }
  }

  const handleLaunchVirtualApp = async (pkg: string) => {
    if (!activeAsset) return
    setVirtualPending(true)
    setActionNotice('')
    try {
      const res = await invokeScreenAssetAction(activeAsset, 'virtual.open', {
        app: pkg,
        pip: true,
      })
      const rawDid = res.displayId ?? res.display_id
      const did = typeof rawDid === 'number' ? rawDid : Number(rawDid)
      if (Number.isInteger(did) && did > 0) {
        setVirtualScreenTarget({ displayId: did })
      }
      setAppPickerOpen(false)
      if (state.streamEnabled) {
        stageRef.current?.refresh()
      } else {
        startVirtualScreen()
      }
    } catch (err) {
      setActionNotice(err instanceof Error ? err.message : '打开隔离屏应用失败')
    } finally {
      setVirtualPending(false)
    }
  }

  const handleVirtualSessionAction = async (
    action: 'virtual.show' | 'virtual.close',
    did: number,
  ) => {
    if (!activeAsset) return
    setVirtualPending(true)
    setActionNotice('')
    try {
      await invokeScreenAssetAction(activeAsset, action, { displayId: did })
      if (action === 'virtual.close' && state.displayId === did) {
        setVirtualScreenTarget({ displayId: 0 })
      }
      stageRef.current?.refresh()
    } catch (err) {
      setActionNotice(err instanceof Error ? err.message : '操作隔离屏会话失败')
    } finally {
      setVirtualPending(false)
    }
  }

  const handleToggleDesktopVirtualDisplay = async (enable: boolean) => {
    if (!activeAsset || isPhone) return
    setVirtualPending(true)
    setActionNotice('')
    try {
      if (enable) {
        const res = await invokeScreenAssetAction(activeAsset, 'virtual.ensure', {
          width: 1920,
          height: 1080,
        })
        if (res.active) {
          const disp = typeof res.display === 'string' && res.display.trim() ? res.display.trim() : '@virtual'
          setVirtualScreenTarget({ display: disp })
          if (state.streamEnabled) {
            stageRef.current?.refresh()
          } else {
            startVirtualScreen()
          }
        } else {
          const msg =
            (typeof res.fallback_reason === 'string' && res.fallback_reason.trim()) ||
            (typeof res.message === 'string' && res.message.trim()) ||
            '当前设备未能启动隔离屏，请检查驱动或权限'
          setActionNotice(msg)
        }
      } else {
        const curUpper = state.display.toUpperCase()
        const isOsHiddenIso = curUpper === 'ISO-WIN' || curUpper === 'ISO-X11'
        if (!isOsHiddenIso) {
          await invokeScreenAssetAction(activeAsset, 'display.virtual.apply', { mode: 'off' }).catch(
            () => undefined,
          )
        }
        setVirtualScreenTarget({ display: 'main' })
        if (state.streamEnabled) {
          stageRef.current?.sendControl('select_display', 'auto')
          stageRef.current?.refresh()
        }
      }
    } catch (err) {
      setActionNotice(err instanceof Error ? err.message : enable ? '开启隔离屏失败' : '关闭隔离屏失败')
    } finally {
      setVirtualPending(false)
    }
  }

  const filteredApps = useMemo(() => {
    const q = appFilter.trim().toLowerCase()
    const base = androidApps.filter((a) => !a.system || q.length > 0)
    if (!q) return base.slice(0, 60)
    return base
      .filter((a) => a.label.toLowerCase().includes(q) || a.pkg.toLowerCase().includes(q))
      .slice(0, 60)
  }, [androidApps, appFilter])

  // Single-stream guarantee: while popped out as floating PiP, do not mount duplicate WS here.
  if (state.pipOpen) {
    return (
      <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-3 bg-background px-6 text-center">
        <div className="flex size-11 items-center justify-center rounded-xl border border-primary/25 bg-primary/10 text-primary">
          <PictureInPicture2 size={20} strokeWidth={1.6} />
        </div>
        <div className="space-y-1">
          <p className="text-sm font-medium text-foreground">隔离屏已浮出为画中画小窗</p>
          <p className="max-w-xs text-xs leading-relaxed text-muted-foreground">
            {activeAsset ? `当前正在小窗中串流「${activeAsset.name}」` : '可在任意页面拖动、缩放并直接操作'}
            ，已自动暂停工作台内重复拉流以节省带宽。
          </p>
        </div>
        <div className="flex flex-wrap items-center justify-center gap-2">
          <button
            type="button"
            onClick={() => dockVirtualScreenToWorkbench()}
            className="inline-flex h-8 items-center gap-1.5 rounded-md bg-primary px-3 text-xs font-medium text-primary-foreground hover:bg-primary/90"
          >
            <PanelRight size={13.5} />
            收回至工作台
          </button>
          <button
            type="button"
            onClick={() => closeVirtualScreenPip()}
            className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-card px-3 text-xs font-medium text-foreground hover:bg-accent"
          >
            <X size={13.5} />
            关闭画中画
          </button>
        </div>
      </div>
    )
  }

  if (assetsQuery.isLoading && screenAssets.length === 0) {
    return (
      <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-2 bg-background text-xs text-muted-foreground">
        <Loader2 className="size-5 animate-spin text-primary" />
        <span>正在检测在线可控设备…</span>
      </div>
    )
  }

  if (screenAssets.length === 0 || !activeAsset) {
    const reason = assetsQuery.isError
      ? assetsQuery.error instanceof Error
        ? assetsQuery.error.message
        : '获取可控设备列表失败'
      : '当前没有支持屏幕控制且在线的设备。请确认节点已上线 Astmora Mesh。'

    return (
      <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-3 bg-background px-6 text-center">
        <div className="flex size-11 items-center justify-center rounded-xl border border-border bg-muted/40 text-muted-foreground">
          <Monitor size={20} strokeWidth={1.5} />
        </div>
        <div className="space-y-1">
          <p className="text-sm font-medium text-foreground">暂无可用的隔离屏设备</p>
          <p className="max-w-xs text-xs leading-relaxed text-muted-foreground">{reason}</p>
        </div>
        <div className="flex flex-wrap items-center justify-center gap-2">
          <button
            type="button"
            onClick={() => void handleRefreshAssets()}
            className="inline-flex h-8 items-center gap-1.5 rounded-md border border-border bg-card px-3 text-xs font-medium text-foreground hover:bg-accent"
          >
            <RefreshCw size={13} />
            刷新设备
          </button>
          <Link
            to="/settings"
            className="inline-flex h-8 items-center gap-1.5 rounded-md bg-primary px-3 text-xs font-medium text-primary-foreground hover:bg-primary/90"
          >
            查看设备与组网
          </Link>
        </div>
      </div>
    )
  }

  const isHumanTakeover = Boolean(controlState?.human_takeover) || controlState?.owner === 'human'
  const curDisplayUpper = state.display.toUpperCase()
  const hasVirtualDisplay =
    displays.some((d) => d.is_virtual) ||
    curDisplayUpper === 'ISO-WIN' ||
    curDisplayUpper === 'ISO-X11' ||
    state.display === '@virtual' ||
    (Array.isArray(controlState?.virtual_displays) && controlState.virtual_displays.length > 0)

  return (
    <div className="flex min-h-0 flex-1 flex-col bg-background">
      {/* Row 1: Device selector & Stream Controls */}
      <div className="flex h-9 shrink-0 items-center gap-1.5 overflow-x-auto border-b border-border/70 bg-panel/30 px-2">
        <span className={`size-2 shrink-0 rounded-full ${statusDotClass(streamStatus)}`} title={`状态: ${streamStatus}`} />
        <div className="flex min-w-[132px] flex-1 items-center gap-1">
          {isPhone ? (
            <Smartphone size={13.5} className="shrink-0 text-muted-foreground" />
          ) : (
            <Laptop size={13.5} className="shrink-0 text-muted-foreground" />
          )}
          <Select
            aria-label="选择隔离屏设备"
            variant="compact"
            value={activeAsset.id}
            onChange={(e) => handleSelectAsset(e.target.value)}
            className="h-6.5 min-w-0 flex-1 rounded-md border-border/80 bg-card px-2 text-xs font-medium text-foreground"
          >
            {screenAssets.map((item) => (
              <option key={item.id} value={item.id}>
                <span className="flex min-w-0 items-center gap-1.5">
                  <span
                    className={`size-1.5 shrink-0 rounded-full ${
                      item.is_local
                        ? 'bg-sky-400/80'
                        : 'bg-emerald-500 shadow-[0_0_0_2px_rgba(16,185,129,0.2)]'
                    }`}
                  />
                  <span className="min-w-0 shrink truncate">{item.name}</span>
                  <span className="min-w-0 shrink-[99] truncate text-[10.5px] font-normal text-muted-foreground">
                    {formatPlatformLabel(item)}
                    {item.is_local ? ' · 本机' : item.source === 'control' ? ' · Mesh' : ''}
                  </span>
                </span>
              </option>
            ))}
          </Select>
        </div>

        <button
          type="button"
          title={state.streamEnabled ? '刷新在线设备与画面' : '刷新在线设备'}
          onClick={() => {
            void handleRefreshAssets()
            if (state.streamEnabled) {
              stageRef.current?.refresh()
            }
          }}
          className="inline-flex size-6.5 shrink-0 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground"
        >
          <RefreshCw size={13} />
        </button>

        {state.streamEnabled ? (
          <button
            type="button"
            title="停止当前隔离屏拉流并断开连接"
            onClick={handleStopStream}
            className="inline-flex h-6.5 shrink-0 items-center gap-1 rounded-md border border-border bg-card px-2 text-[11px] font-medium text-foreground transition-colors hover:bg-muted"
          >
            <Square size={10.5} />
            <span>关闭</span>
          </button>
        ) : (
          <button
            type="button"
            title="开启当前设备的隔离屏连接"
            onClick={handleStartStream}
            className="inline-flex h-6.5 shrink-0 items-center gap-1 rounded-md bg-brand px-2.5 text-[11px] font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90"
          >
            <Play size={11.5} />
            <span>开启</span>
          </button>
        )}

        <button
          type="button"
          disabled={!state.streamEnabled}
          title={
            !state.streamEnabled
              ? '请先开启隔离屏连接'
              : isHumanTakeover
                ? '当前为人工接管中（AI 已暂停），点击交还给 Agent'
                : '点击接管设备并暂停 Agent 操作'
          }
          onClick={() =>
            stageRef.current?.sendControl(
              isHumanTakeover ? 'resume_agent' : 'human_takeover',
              undefined,
              isHumanTakeover ? '' : '工作台人工接管',
            )
          }
          className={`inline-flex h-6.5 shrink-0 items-center gap-1 rounded-md border px-2 text-[11px] font-medium transition-colors disabled:pointer-events-none disabled:opacity-45 ${
            isHumanTakeover
              ? 'border-amber-500/45 bg-amber-500/15 text-amber-700 dark:text-amber-300'
              : controlState?.owner === 'agent'
                ? 'border-emerald-500/40 bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                : 'border-border bg-card text-foreground hover:bg-muted'
          }`}
        >
          <Hand size={11.5} />
          <span>
            {isHumanTakeover
              ? '交还 AI'
              : controlState?.owner === 'agent'
                ? 'AI操控·接管'
                : '人工接管'}
          </span>
        </button>

        <button
          type="button"
          title={state.interactive ? '当前可点击/输入控制（双击 Alt 释放鼠键，点击切为只读）' : '当前为只读观看，点击启用键鼠交互'}
          onClick={() => updateVirtualScreenPrefs({ interactive: !state.interactive })}
          className={`inline-flex h-6.5 shrink-0 items-center gap-1 rounded-md border px-2 text-[11px] font-medium transition-colors ${
            state.interactive
              ? 'border-primary/35 bg-primary/10 text-primary hover:bg-primary/15'
              : 'border-border bg-muted/40 text-muted-foreground hover:bg-muted'
          }`}
        >
          {state.interactive ? <MousePointerClick size={11.5} /> : <Eye size={11.5} />}
          <span>{state.interactive ? '可控' : '只读'}</span>
        </button>

        <button
          type="button"
          title={
            isNativeH264Asset
              ? '切换目标帧率 (15 / 30 / 60 fps)'
              : '切换刷新帧率 (2 / 5 / 10 fps)'
          }
          onClick={cycleFps}
          className="inline-flex h-6.5 shrink-0 items-center gap-1 rounded-md border border-border/70 bg-card px-1.5 font-mono text-[10.5px] text-muted-foreground tabular-nums hover:bg-muted hover:text-foreground"
        >
          {meta?.codec && (
            <span className="uppercase text-[9.5px] text-primary">{meta.codec}</span>
          )}
          {streamStatus === 'live' ? (
            <span className="text-emerald-600 dark:text-emerald-400">
              {stats.fps}fps
              {stats.kbps > 0
                ? ` · ${stats.kbps >= 1000 ? `${(stats.kbps / 1000).toFixed(1)}M` : `${stats.kbps}k`}`
                : ''}
            </span>
          ) : (
            <span>{isNativeH264Asset && state.fps < 15 ? 30 : state.fps}fps</span>
          )}
        </button>

        {onInsertContext && (
          <button
            type="button"
            disabled={!state.streamEnabled}
            title={state.streamEnabled ? '截屏并插入到当前对话' : '请先开启隔离屏连接'}
            onClick={() => void handleCaptureToChat()}
            className="inline-flex size-6.5 shrink-0 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground disabled:pointer-events-none disabled:opacity-45"
          >
            <Camera size={13.5} />
          </button>
        )}

        <button
          type="button"
          aria-pressed={textScanOpen}
          title="展开实时画面语义文字扫描件面板"
          onClick={() => setTextScanOpen((prev) => !prev)}
          className={`inline-flex h-6.5 shrink-0 items-center gap-1 rounded-md border px-2 text-[11px] font-medium transition-colors ${
            textScanOpen || textScanStatus?.running
              ? 'border-emerald-500/40 bg-emerald-500/12 text-emerald-700 dark:text-emerald-300'
              : 'border-border/70 bg-card text-foreground hover:bg-accent'
          }`}
        >
          {textScanStatus?.running && (
            <span className="size-1.5 shrink-0 rounded-full bg-emerald-500 animate-pulse" />
          )}
          <FileText size={11.5} />
          <span>文字扫描</span>
        </button>

        <button
          type="button"
          title="在独立窗口中打开远程控制"
          onClick={() =>
            openVirtualScreenPip({
              assetId: activeAsset.id,
              name: activeAsset.name || activeAsset.alias,
              platform: activeAsset.host_platform ?? undefined,
              source: activeAsset.source,
              display: state.display,
              displayId: state.displayId,
              isPhone,
            })
          }
          className="inline-flex h-6.5 shrink-0 items-center gap-1 rounded-md border border-border/70 bg-card px-2 text-[11px] font-medium text-foreground hover:bg-accent"
        >
          <PictureInPicture2 size={12} />
          <span>独立窗</span>
        </button>
      </div>

      {/* Row 2: Display / Virtual-Session Strip */}
      <div className="relative flex shrink-0 flex-wrap items-center gap-1 border-b border-border/60 bg-background px-2 py-1.5">
        {isPhone ? (
          <>
            <button
              type="button"
              onClick={() => setVirtualScreenTarget({ displayId: 0 })}
              className={`inline-flex h-6 items-center rounded-md px-2 text-[11px] font-medium transition-colors ${
                state.displayId === 0
                  ? 'bg-primary text-primary-foreground'
                  : 'bg-muted/60 text-muted-foreground hover:bg-muted hover:text-foreground'
              }`}
            >
              主屏
            </button>
            {virtualSessions.map((sess) => {
              const active = state.displayId === sess.displayId
              return (
                <div
                  key={sess.displayId}
                  className={`inline-flex h-6 items-center gap-1 rounded-md border pl-2 pr-1 text-[11px] ${
                    active
                      ? 'border-primary/40 bg-primary/12 text-primary font-medium'
                      : 'border-border/70 bg-card text-foreground'
                  }`}
                >
                  <button
                    type="button"
                    onClick={() => setVirtualScreenTarget({ displayId: sess.displayId })}
                    className="max-w-[110px] truncate"
                    title={`${sess.label} (#${sess.displayId})`}
                  >
                    {sess.label} #{sess.displayId}
                  </button>
                  <button
                    type="button"
                    disabled={virtualPending}
                    title="移回手机主屏"
                    onClick={() => void handleVirtualSessionAction('virtual.show', sess.displayId)}
                    className="rounded p-0.5 text-muted-foreground hover:bg-muted hover:text-foreground"
                  >
                    <SquareArrowOutUpRight size={10.5} />
                  </button>
                  <button
                    type="button"
                    disabled={virtualPending}
                    title="关闭此隔离屏会话"
                    onClick={() => void handleVirtualSessionAction('virtual.close', sess.displayId)}
                    className="rounded p-0.5 text-muted-foreground hover:bg-destructive/15 hover:text-destructive"
                  >
                    <X size={10.5} />
                  </button>
                </div>
              )
            })}
            <button
              type="button"
              onClick={() => void openAndroidAppPicker()}
              className="inline-flex h-6 items-center gap-1 rounded-md border border-dashed border-border px-2 text-[11px] text-muted-foreground hover:border-primary/50 hover:text-foreground"
            >
              <Plus size={11} />
              隔离屏应用
            </button>

            {meta && meta.screenWidth > 0 && (
              <span className="ml-auto font-mono text-[10px] text-muted-foreground tabular-nums">
                {meta.screenWidth}×{meta.screenHeight}
              </span>
            )}

            {appPickerOpen && (
              <div className="absolute top-full left-2 z-30 mt-1 flex w-72 flex-col rounded-lg border border-border bg-popover p-2 shadow-xl">
                <div className="mb-1.5 flex items-center gap-1.5">
                  <input
                    type="text"
                    value={appFilter}
                    onChange={(e) => setAppFilter(e.target.value)}
                    placeholder="搜索应用名称或包名…"
                    className="h-7 min-w-0 flex-1 rounded-md border border-border bg-background px-2 text-xs outline-none focus:border-primary"
                  />
                  <button
                    type="button"
                    onClick={() => setAppPickerOpen(false)}
                    className="inline-flex size-7 items-center justify-center rounded-md text-muted-foreground hover:bg-muted"
                  >
                    <X size={13} />
                  </button>
                </div>
                <div className="max-h-52 overflow-y-auto">
                  {appsLoading ? (
                    <div className="flex items-center justify-center gap-1.5 py-6 text-xs text-muted-foreground">
                      <Loader2 className="size-3.5 animate-spin" />
                      加载应用列表…
                    </div>
                  ) : appsError ? (
                    <p className="px-2 py-3 text-xs text-destructive">{appsError}</p>
                  ) : filteredApps.length === 0 ? (
                    <p className="px-2 py-3 text-center text-xs text-muted-foreground">未找到匹配应用</p>
                  ) : (
                    filteredApps.map((app) => (
                      <button
                        key={app.pkg}
                        type="button"
                        disabled={virtualPending}
                        onClick={() => void handleLaunchVirtualApp(app.pkg)}
                        className="flex w-full items-center justify-between gap-2 rounded-md px-2 py-1.5 text-left text-xs hover:bg-accent"
                      >
                        <span className="truncate font-medium text-foreground">{app.label}</span>
                        <span className="max-w-[120px] truncate font-mono text-[10px] text-muted-foreground">
                          {app.pkg}
                        </span>
                      </button>
                    ))
                  )}
                </div>
              </div>
            )}
          </>
        ) : (
          <>
            {displays.length > 0 ? (
              displays.map((d, idx) => {
                const selected =
                  state.display === d.name || (state.display === 'auto' && d.primary)
                const label = d.is_virtual
                  ? '隔离屏'
                  : d.primary
                    ? '主屏幕'
                    : `副屏 ${idx + 1}`
                return (
                  <button
                    key={d.name}
                    type="button"
                    onClick={() => setVirtualScreenTarget({ display: d.name })}
                    className={`inline-flex h-6 items-center gap-1 rounded-md px-2 text-[11px] font-medium transition-colors ${
                      selected
                        ? 'bg-primary text-primary-foreground'
                        : 'bg-muted/60 text-muted-foreground hover:bg-muted hover:text-foreground'
                    }`}
                  >
                    <span>{label}</span>
                    <span className="font-mono text-[10px] opacity-80">
                      {d.width}×{d.height}
                    </span>
                  </button>
                )
              })
            ) : (
              <button
                type="button"
                onClick={() => setVirtualScreenTarget({ display: 'auto' })}
                className="inline-flex h-6 items-center gap-1 rounded-md bg-primary px-2 text-[11px] font-medium text-primary-foreground"
              >
                主屏
              </button>
            )}

            {hasVirtualDisplay && (
              <button
                type="button"
                onClick={() => setVirtualScreenTarget({ display: '@virtual' })}
                className={`inline-flex h-6 items-center rounded-md px-2 font-mono text-[11px] transition-colors ${
                  state.display === '@virtual'
                    ? 'bg-primary text-primary-foreground'
                    : 'bg-muted/60 text-muted-foreground hover:bg-muted hover:text-foreground'
                }`}
              >
                @virtual
              </button>
            )}

            <button
              type="button"
              disabled={virtualPending}
              onClick={() => void handleToggleDesktopVirtualDisplay(!hasVirtualDisplay)}
              title={
                hasVirtualDisplay
                  ? '关闭当前桌面虚拟显示器并回到物理主屏'
                  : '在当前桌面创建或挂载独立虚拟显示器（不占物理主屏）'
              }
              className={`inline-flex h-6 items-center gap-1 rounded-md border px-2 text-[10.5px] font-medium transition-colors disabled:pointer-events-none disabled:opacity-45 ${
                hasVirtualDisplay
                  ? 'border-rose-500/35 bg-rose-500/10 text-rose-600 hover:bg-rose-500/15 dark:text-rose-300'
                  : 'border-emerald-500/35 bg-emerald-500/10 text-emerald-700 hover:bg-emerald-500/15 dark:text-emerald-300'
              }`}
            >
              {virtualPending ? (
                <Loader2 size={11} className="animate-spin" />
              ) : hasVirtualDisplay ? (
                <X size={11} />
              ) : (
                <Plus size={11} />
              )}
              <span>{hasVirtualDisplay ? '关闭隔离屏' : '+ 开启隔离屏'}</span>
            </button>

            <button
              type="button"
              disabled={!state.streamEnabled}
              title={state.streamEnabled ? '将当前选中屏幕指派给 Agent 操作' : '请先开启隔离屏连接'}
              onClick={() =>
                stageRef.current?.sendControl('select_display', state.display || 'auto')
              }
              className="ml-auto inline-flex h-6 items-center rounded-md border border-border/70 bg-card px-2 text-[10.5px] text-muted-foreground hover:bg-muted hover:text-foreground disabled:pointer-events-none disabled:opacity-45"
            >
              指派给 AI
            </button>
            {controlState?.agent_display && (
              <span
                className="rounded bg-primary/10 px-1.5 py-0.5 font-mono text-[10px] text-primary"
                title="当前指派给 Agent 的目标屏幕"
              >
                AI:{controlState.agent_display}
              </span>
            )}
          </>
        )}
      </div>

      {actionNotice && (
        <div className="flex shrink-0 items-center justify-between border-b border-amber-500/30 bg-amber-500/10 px-2.5 py-1 text-[11px] text-amber-700 dark:text-amber-300">
          <span className="truncate">{actionNotice}</span>
          <button type="button" onClick={() => setActionNotice('')} className="ml-2">
            <X size={12} />
          </button>
        </div>
      )}

      {/* AI / Human Takeover Live Banner */}
      {state.streamEnabled && (isHumanTakeover || controlState?.owner === 'agent') && (
        <div
          className={`flex shrink-0 items-center justify-between gap-2 border-b px-2.5 py-1 text-[11px] ${
            isHumanTakeover
              ? 'border-amber-500/30 bg-amber-500/12 text-amber-700 dark:text-amber-300'
              : 'border-emerald-500/30 bg-emerald-500/12 text-emerald-700 dark:text-emerald-300'
          }`}
        >
          <div className="flex min-w-0 items-center gap-1.5">
            <span
              className={`size-1.5 shrink-0 rounded-full ${
                isHumanTakeover ? 'bg-amber-500' : 'bg-emerald-500 animate-pulse'
              }`}
            />
            <span className="truncate font-medium">
              {isHumanTakeover
                ? '人工接管中（AI 已暂停）'
                : `AI 正在隔离屏执行：${controlState?.last_ai_action || '操控中'}`}
            </span>
          </div>
          <button
            type="button"
            onClick={() =>
              stageRef.current?.sendControl(
                isHumanTakeover ? 'resume_agent' : 'human_takeover',
                undefined,
                isHumanTakeover ? '' : '工作台人工接管',
              )
            }
            className={`inline-flex h-5.5 shrink-0 items-center gap-1 rounded px-2 text-[10.5px] font-medium transition-colors ${
              isHumanTakeover
                ? 'bg-amber-500/20 text-amber-800 hover:bg-amber-500/30 dark:text-amber-200'
                : 'bg-emerald-500/20 text-emerald-800 hover:bg-emerald-500/30 dark:text-emerald-200'
            }`}
          >
            <Hand size={10.5} />
            <span>{isHumanTakeover ? '交还 AI' : '立即接管'}</span>
          </button>
        </div>
      )}

      {/* Main Live Interactive Stage or Standby Gate */}
      {state.streamEnabled ? (
        <VirtualScreenStage
          ref={stageRef}
          asset={activeAsset}
          display={state.display}
          displayId={state.displayId}
          fps={state.fps}
          quality={state.quality}
          interactive={state.interactive}
          active={visible && !state.pipOpen && state.streamEnabled}
          onMetaChange={setMeta}
          onControlChange={(ctrl, nextDisplays) => {
            setControlState(ctrl)
            if (nextDisplays) setDisplays(nextDisplays)
          }}
          onVirtualSessionsChange={setVirtualSessions}
          onStatusChange={setStreamStatus}
          onStatsChange={setStats}
          onNotice={setActionNotice}
          onReleaseControl={() => {
            updateVirtualScreenPrefs({ interactive: false })
            setActionNotice('已双击 Alt 释放鼠键控制（已切为只读，点击「只读」可恢复）')
          }}
        />
      ) : (
        <div className="home-dot-grid flex min-h-0 flex-1 flex-col items-center justify-center gap-3.5 bg-panel/75 px-6 text-center dark:bg-panel/55">
          <div className="flex size-12 items-center justify-center rounded-2xl border border-border-accent bg-card text-brand shadow-[var(--shadow-card)] dark:text-brand-bright">
            {isPhone ? <Smartphone size={21} strokeWidth={1.6} /> : <Monitor size={21} strokeWidth={1.6} />}
          </div>
          <div className="space-y-1">
            <p className="text-sm font-medium text-foreground">隔离屏未开启</p>
            <p className="max-w-xs text-xs leading-relaxed text-muted-foreground">
              当前选中「{activeAsset.name} ({formatPlatformLabel(activeAsset)})」，点击开启后再建立画面连接，不会进入页面即拉流。
            </p>
          </div>
          <div className="flex flex-wrap items-center justify-center gap-2">
            <button
              type="button"
              onClick={handleStartStream}
              className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-brand px-3.5 text-xs font-medium text-on-brand shadow-xs transition-colors hover:bg-brand/90"
            >
              <Play size={13.5} />
              开启隔离屏
            </button>
            <button
              type="button"
              onClick={() => void handleRefreshAssets()}
              className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-border-accent bg-card px-3 text-xs font-medium text-foreground shadow-xs transition-colors hover:bg-accent"
            >
              <RefreshCw size={13} />
              刷新设备
            </button>
          </div>
        </div>
      )}

      {/* Collapsible Live Semantic Text-Screenshot Panel */}
      {textScanOpen && (
        <div className="flex max-h-[46%] min-h-[180px] shrink-0 flex-col border-t border-border/80 bg-card/95 text-xs">
          <div className="flex shrink-0 flex-wrap items-center gap-1.5 border-b border-border/60 bg-panel/45 px-2 py-1.5">
            <span
              className={`size-1.5 shrink-0 rounded-full ${
                textScanStatus?.running ? 'bg-emerald-500 animate-pulse' : 'bg-muted-foreground/45'
              }`}
            />
            <span className="font-medium text-foreground">实时文字扫描件</span>
            <span
              className="max-w-[160px] truncate rounded bg-muted/80 px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground"
              title={textScanStatus?.last_engine || textScanStatus?.model_configured || ''}
            >
              {textScanStatus?.last_engine ||
                (textScanStatus?.endpoint_configured
                  ? `local-vlm:${textScanStatus.model_configured}`
                  : 'cloud-vlm')}
            </span>
            {textScanStatus && textScanStatus.avg_infer_ms > 0 && (
              <span className="rounded bg-primary/10 px-1.5 py-0.5 font-mono text-[10px] text-primary tabular-nums">
                均 {textScanStatus.avg_infer_ms}ms
              </span>
            )}
            <span className="rounded bg-muted/70 px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground tabular-nums">
              跳过 {textScanStatus?.skipped_unchanged ?? 0} 静止帧
            </span>

            <div className="ml-auto flex flex-wrap items-center gap-1">
              <button
                type="button"
                disabled={textScanPending}
                onClick={() => void handleToggleTextScan()}
                className={`inline-flex h-6 items-center gap-1 rounded-md border px-2 text-[10.5px] font-medium transition-colors disabled:opacity-50 ${
                  textScanStatus?.running
                    ? 'border-rose-500/35 bg-rose-500/10 text-rose-600 hover:bg-rose-500/15 dark:text-rose-300'
                    : 'border-emerald-500/35 bg-emerald-500/10 text-emerald-700 hover:bg-emerald-500/15 dark:text-emerald-300'
                }`}
              >
                {textScanStatus?.running ? <Square size={10} /> : <Play size={10} />}
                <span>{textScanStatus?.running ? '停止扫描' : '开启扫描'}</span>
              </button>
              <button
                type="button"
                disabled={textScanPending}
                onClick={() => void handleScanTextOnce()}
                className="inline-flex h-6 items-center gap-1 rounded-md border border-border bg-background px-2 text-[10.5px] font-medium text-foreground hover:bg-muted disabled:opacity-50"
              >
                {textScanPending ? (
                  <Loader2 size={10.5} className="animate-spin" />
                ) : (
                  <RefreshCw size={10.5} />
                )}
                <span>立即扫描</span>
              </button>
              {onInsertContext && (
                <button
                  type="button"
                  disabled={!inspectedSnapshot}
                  onClick={handleInsertTextScan}
                  className="inline-flex h-6 items-center gap-1 rounded-md border border-primary/35 bg-primary/10 px-2 text-[10.5px] font-medium text-primary hover:bg-primary/15 disabled:opacity-45"
                >
                  <MessageSquarePlus size={10.5} />
                  <span>插入对话</span>
                </button>
              )}
              <button
                type="button"
                disabled={!inspectedSnapshot}
                onClick={() => void handleCopyTextScan()}
                title="复制当前扫描件文本"
                className="inline-flex size-6 items-center justify-center rounded-md border border-border/70 bg-background text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-45"
              >
                {textScanCopied ? <Check size={11} className="text-emerald-500" /> : <Copy size={11} />}
              </button>
              <button
                type="button"
                onClick={() => setTextScanOpen(false)}
                className="inline-flex size-6 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground"
              >
                <X size={12} />
              </button>
            </div>
          </div>

          {(textScanError || textScanStatus?.last_error) && (
            <div className="shrink-0 border-b border-destructive/25 bg-destructive/10 px-2.5 py-1 text-[10.5px] text-destructive">
              {textScanError || textScanStatus?.last_error}
            </div>
          )}

          <div className="grid min-h-0 flex-1 grid-cols-1 gap-0 md:grid-cols-[minmax(0,1.45fr)_minmax(200px,0.9fr)]">
            {/* Active text screenshot view */}
            <div className="flex min-h-0 flex-col overflow-y-auto border-b border-border/50 p-2 md:border-r md:border-b-0">
              {inspectedSnapshot ? (
                <div className="space-y-1.5">
                  <div className="flex flex-wrap items-center gap-1.5 text-[10px] text-muted-foreground">
                    <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-foreground">
                      #{inspectedSnapshot.seq}
                    </span>
                    <span>{formatScanTime(inspectedSnapshot.captured_at_ms)}</span>
                    <span>{inspectedSnapshot.display_label}</span>
                    <span className="font-mono tabular-nums">
                      {inspectedSnapshot.width}×{inspectedSnapshot.height}
                    </span>
                    <span className="font-mono tabular-nums">
                      Δ{inspectedSnapshot.diff_percent.toFixed(1)}%
                    </span>
                    <span className="font-mono tabular-nums">{inspectedSnapshot.infer_ms}ms</span>
                  </div>
                  {inspectedSnapshot.delta && (
                    <div className="rounded border border-amber-500/25 bg-amber-500/8 px-2 py-1 text-[10.5px] leading-snug text-amber-800 dark:text-amber-200">
                      变化：{inspectedSnapshot.delta}
                    </div>
                  )}
                  <pre className="whitespace-pre-wrap break-words rounded-md border border-border/60 bg-background/80 p-2 font-sans text-[11px] leading-relaxed text-foreground">
                    {inspectedSnapshot.markdown}
                  </pre>
                </div>
              ) : (
                <div className="flex flex-1 flex-col items-center justify-center gap-1 py-6 text-center text-[11px] text-muted-foreground">
                  <p>尚无文字扫描件</p>
                  <p className="text-[10px]">点击「立即扫描」或「开启扫描」把当前画面转写成结构化中文描述</p>
                </div>
              )}
            </div>

            {/* Searchable timeline (last 10) */}
            <div className="flex min-h-0 flex-col bg-panel/25">
              <div className="flex shrink-0 items-center gap-1 border-b border-border/50 px-2 py-1">
                <Search size={11} className="shrink-0 text-muted-foreground" />
                <input
                  type="text"
                  value={textScanQuery}
                  onChange={(e) => setTextScanQuery(e.target.value)}
                  placeholder="搜索扫描历史关键词…"
                  className="h-6 min-w-0 flex-1 bg-transparent text-[11px] text-foreground outline-none placeholder:text-muted-foreground"
                />
                {textScanQuery && (
                  <button
                    type="button"
                    onClick={() => setTextScanQuery('')}
                    className="text-muted-foreground hover:text-foreground"
                  >
                    <X size={11} />
                  </button>
                )}
              </div>
              <div className="min-h-0 flex-1 overflow-y-auto p-1">
                {textScanHistory.length === 0 ? (
                  <div className="px-2 py-4 text-center text-[10.5px] text-muted-foreground">
                    {textScanQuery.trim() ? '无匹配的历史扫描件' : '暂无历史记录'}
                  </div>
                ) : (
                  <div className="space-y-1">
                    {textScanHistory.map((item) => {
                      const active = inspectedSnapshot?.seq === item.seq
                      return (
                        <button
                          key={item.seq}
                          type="button"
                          onClick={() => setTextScanSelectedSeq(item.seq)}
                          className={`flex w-full flex-col gap-0.5 rounded-md border px-2 py-1.5 text-left transition-colors ${
                            active
                              ? 'border-primary/40 bg-primary/10 text-foreground'
                              : 'border-transparent hover:border-border/60 hover:bg-muted/60 text-foreground/90'
                          }`}
                        >
                          <div className="flex items-center justify-between gap-1 font-mono text-[9.5px] text-muted-foreground">
                            <span>
                              #{item.seq} · {formatScanTime(item.captured_at_ms)}
                            </span>
                            <span className="tabular-nums">
                              Δ{item.diff_percent.toFixed(0)}% · {item.infer_ms}ms
                            </span>
                          </div>
                          <p className="line-clamp-2 text-[10.5px] leading-snug">
                            {item.summary || '（无摘要）'}
                          </p>
                          {item.delta && (
                            <p className="truncate text-[9.5px] text-amber-700 dark:text-amber-300">
                              ↳ {item.delta}
                            </p>
                          )}
                        </button>
                      )
                    })}
                  </div>
                )}
              </div>
            </div>
          </div>
        </div>
      )}

      {/* Bottom Quick Control Bar */}
      <div className="flex shrink-0 flex-wrap items-center gap-1.5 border-t border-border/70 bg-panel/30 px-2 py-1.5">
        {isPhone ? (
          <div className="flex shrink-0 items-center gap-1">
            {[
              { label: '返回', key: 'back' },
              { label: '主页', key: 'home' },
              { label: '最近', key: 'recents' },
            ].map((btn) => (
              <button
                key={btn.key}
                type="button"
                disabled={!state.streamEnabled || !state.interactive}
                onClick={() =>
                  stageRef.current?.sendInput({ operation: 'key', key: btn.key })
                }
                className="inline-flex h-7 items-center rounded-md border border-border/70 bg-card px-2 text-[11px] text-foreground hover:bg-muted disabled:pointer-events-none disabled:opacity-45"
              >
                {btn.label}
              </button>
            ))}
          </div>
        ) : (
          <div className="flex shrink-0 items-center gap-1">
            {[
              { label: 'Esc', payload: { kind: 'key', key: 'Escape' } },
              { label: 'Alt+Tab', payload: { kind: 'hotkey', key: 'alt+tab' } },
              { label: 'Ctrl+C', payload: { kind: 'hotkey', key: 'ctrl+c' } },
              { label: 'Ctrl+V', payload: { kind: 'hotkey', key: 'ctrl+v' } },
              { label: 'Win', payload: { kind: 'key', key: 'Super_L' } },
            ].map((btn) => (
              <button
                key={btn.label}
                type="button"
                disabled={!state.streamEnabled || !state.interactive}
                onClick={() => stageRef.current?.sendInput(btn.payload)}
                className="inline-flex h-7 items-center rounded-md border border-border/70 bg-card px-1.5 font-mono text-[10.5px] text-foreground hover:bg-muted disabled:pointer-events-none disabled:opacity-45"
              >
                {btn.label}
              </button>
            ))}
          </div>
        )}

        <form onSubmit={handleSendText} className="flex min-w-[140px] flex-1 items-center gap-1">
          <input
            type="text"
            value={textDraft}
            onChange={(e) => setTextDraft(e.target.value)}
            disabled={!state.streamEnabled || !state.interactive}
            placeholder={isPhone ? '输入文本并发送…' : '输入中文/文本并回车注入…'}
            className="h-7 min-w-0 flex-1 rounded-md border border-border/70 bg-background px-2 text-xs text-foreground outline-none placeholder:text-muted-foreground focus:border-primary/50 disabled:opacity-50"
          />
          <button
            type="submit"
            disabled={!state.streamEnabled || !state.interactive || !textDraft.trim()}
            title="发送文本"
            className="inline-flex size-7 shrink-0 items-center justify-center rounded-md bg-primary text-primary-foreground hover:bg-primary/90 disabled:pointer-events-none disabled:opacity-45"
          >
            <Send size={12} />
          </button>
        </form>
      </div>
    </div>
  )
}
