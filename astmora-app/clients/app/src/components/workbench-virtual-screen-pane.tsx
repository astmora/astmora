import { useQuery, useQueryClient } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import {
  Camera,
  Eye,
  Hand,
  Laptop,
  Loader2,
  Monitor,
  MousePointerClick,
  PanelRight,
  PictureInPicture2,
  Play,
  Plus,
  RefreshCw,
  Send,
  Smartphone,
  Square,
  SquareArrowOutUpRight,
  X,
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState, type FormEvent } from 'react'

import { fetchMoraLinkStatus } from '@/components/moralink-plugin-card'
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
  mergeScreenAssets,
  openVirtualScreenPip,
  setVirtualScreenTarget,
  startVirtualScreen,
  stopVirtualScreen,
  updateVirtualScreenPrefs,
  useVirtualScreenState,
  type AndroidVirtualSession,
  type DesktopControlState,
  type DesktopDisplayInfo,
  type MoraLinkScreenAsset,
} from '@/lib/virtual-screen-store'
import { resolveEffectiveControlFps } from '@/lib/h264-stream'
import { apiUrl } from '@/server-base'

type AndroidAppItem = {
  pkg: string
  label: string
  system?: boolean
}

export async function fetchControlDevices(refresh = false): Promise<MoraLinkScreenAsset[]> {
  const qs = refresh ? '?refresh=true' : ''
  const response = await fetch(apiUrl(`/api/control/devices${qs}`), {
    headers: { accept: 'application/json' },
    cache: 'no-store',
  })
  if (!response.ok) {
    return []
  }
  const body = (await response.json().catch(() => null)) as {
    devices?: MoraLinkScreenAsset[]
  } | null
  return Array.isArray(body?.devices)
    ? body.devices.map((d) => ({ ...d, source: 'control' as const }))
    : []
}

export async function fetchMoraLinkAssets(refresh = false): Promise<{
  enabled: boolean
  assets: MoraLinkScreenAsset[]
}> {
  const qs = refresh ? '?refresh=true' : ''
  const response = await fetch(apiUrl(`/api/moralink/assets${qs}`), {
    headers: { accept: 'application/json' },
    cache: 'no-store',
  })
  if (!response.ok) {
    const body = (await response.json().catch(() => null)) as { error?: string } | null
    throw new Error(body?.error || '无法读取 MoraLink 设备列表')
  }
  const data = (await response.json()) as { enabled: boolean; assets: MoraLinkScreenAsset[] }
  return {
    enabled: data.enabled,
    assets: (data.assets ?? []).map((a) => ({ ...a, source: 'moralink' as const })),
  }
}

export async function fetchScreenDevices(
  refresh = false,
  includeMoraLink = true,
): Promise<MoraLinkScreenAsset[]> {
  const controlDevices = await fetchControlDevices(refresh).catch(() => [])
  let moralinkAssets: MoraLinkScreenAsset[] = []
  if (includeMoraLink) {
    const ml = await fetchMoraLinkAssets(refresh).catch(() => null)
    if (ml?.enabled && Array.isArray(ml.assets)) {
      moralinkAssets = ml.assets
    }
  }
  return mergeScreenAssets(controlDevices, moralinkAssets)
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

export async function invokeMoraLinkAssetAction(
  assetId: string,
  action: string,
  params: Record<string, unknown> = {},
): Promise<Record<string, unknown>> {
  const response = await fetch(
    apiUrl(`/api/moralink/assets/${encodeURIComponent(assetId)}/invoke`),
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
  asset: Pick<MoraLinkScreenAsset, 'id' | 'source'>,
  action: string,
  params: Record<string, unknown> = {},
): Promise<Record<string, unknown>> {
  if (asset.source === 'control') {
    return invokeControlDeviceAction(asset.id, action, params)
  }
  return invokeMoraLinkAssetAction(asset.id, action, params)
}

function formatPlatformLabel(asset: MoraLinkScreenAsset): string {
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

  const statusQuery = useQuery({
    queryKey: ['moralink-status'],
    queryFn: fetchMoraLinkStatus,
    enabled: visible,
    staleTime: 10_000,
    retry: false,
  })

  const mlSupported = statusQuery.data?.supported !== false
  const mlEnabled = Boolean(statusQuery.data?.enabled)

  const assetsQuery = useQuery({
    queryKey: ['control-screen-assets', mlSupported && mlEnabled],
    queryFn: () => fetchScreenDevices(false, mlSupported && mlEnabled),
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
    const mlClientId = workClient.startsWith('ml:') ? workClient.slice(3) : ''
    const chosen =
      (meshClientId && screenAssets.find((a) => a.id === meshClientId)) ||
      (mlClientId && screenAssets.find((a) => a.id === mlClientId)) ||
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
    setVirtualScreenTarget({ assetId: nextId, display: 'auto', displayId: 0 })
  }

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
    await statusQuery.refetch()
    const fresh = await fetchScreenDevices(true, mlSupported && mlEnabled).catch((err: unknown) => {
      setActionNotice(err instanceof Error ? err.message : '刷新设备失败')
      return null
    })
    if (fresh) {
      queryClient.setQueryData(['control-screen-assets', mlSupported && mlEnabled], fresh)
    }
  }, [mlEnabled, mlSupported, queryClient, statusQuery])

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
        ? `虚拟屏 #${state.displayId}`
        : '主屏'
      : state.display && state.display !== 'auto'
        ? state.display
        : '主屏'
    onInsertContext(`[虚拟屏截屏 · ${activeAsset.name} (${targetTag})]`, [file])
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
      setActionNotice(err instanceof Error ? err.message : '打开虚拟屏应用失败')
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
      setActionNotice(err instanceof Error ? err.message : '操作虚拟屏会话失败')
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
          <p className="text-sm font-medium text-foreground">虚拟屏已浮出为画中画小窗</p>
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
          <p className="text-sm font-medium text-foreground">暂无可用的虚拟屏设备</p>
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
  const hasVirtualDisplay =
    displays.some((d) => d.is_virtual) ||
    (Array.isArray(controlState?.virtual_displays) && controlState.virtual_displays.length > 0)

  return (
    <div className="flex min-h-0 flex-1 flex-col bg-background">
      {/* Row 1: Device selector & Stream Controls */}
      <div className="flex h-9 shrink-0 items-center gap-1.5 border-b border-border/70 bg-panel/30 px-2">
        <span className={`size-2 shrink-0 rounded-full ${statusDotClass(streamStatus)}`} title={`状态: ${streamStatus}`} />
        <div className="flex min-w-0 flex-1 items-center gap-1">
          {isPhone ? (
            <Smartphone size={13.5} className="shrink-0 text-muted-foreground" />
          ) : (
            <Laptop size={13.5} className="shrink-0 text-muted-foreground" />
          )}
          <select
            aria-label="选择虚拟屏设备"
            value={activeAsset.id}
            onChange={(e) => handleSelectAsset(e.target.value)}
            className="h-6.5 min-w-0 flex-1 truncate rounded-md border border-border/70 bg-card px-1.5 text-xs font-medium text-foreground outline-none focus:border-primary/50"
          >
            {screenAssets.map((item) => (
              <option key={item.id} value={item.id}>
                {item.name} ({formatPlatformLabel(item)}
                {item.is_local ? ' · 本机' : item.source === 'control' ? ' · Mesh' : ''})
              </option>
            ))}
          </select>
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
            title="停止当前虚拟屏拉流并断开连接"
            onClick={handleStopStream}
            className="inline-flex h-6.5 shrink-0 items-center gap-1 rounded-md border border-border bg-card px-2 text-[11px] font-medium text-foreground transition-colors hover:bg-muted"
          >
            <Square size={10.5} />
            <span>关闭</span>
          </button>
        ) : (
          <button
            type="button"
            title="开启当前设备的虚拟屏连接"
            onClick={handleStartStream}
            className="inline-flex h-6.5 shrink-0 items-center gap-1 rounded-md bg-primary px-2 text-[11px] font-medium text-primary-foreground transition-colors hover:bg-primary/90"
          >
            <Play size={11.5} />
            <span>开启</span>
          </button>
        )}

        {!isPhone && (
          <button
            type="button"
            disabled={!state.streamEnabled}
            title={
              !state.streamEnabled
                ? '请先开启虚拟屏连接'
                : isHumanTakeover
                  ? '当前为人工接管中，点击交还给 Agent'
                  : '点击接管桌面并暂停 Agent 操作'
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
                : 'border-border bg-card text-foreground hover:bg-muted'
            }`}
          >
            <Hand size={11.5} />
            <span>{isHumanTakeover ? '交还 Agent' : '人工接管'}</span>
          </button>
        )}

        <button
          type="button"
          title={state.interactive ? '当前可点击/输入控制，点击切为仅观看' : '当前为只读观看，点击启用键鼠交互'}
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
            title={state.streamEnabled ? '截屏并插入到当前对话' : '请先开启虚拟屏连接'}
            onClick={() => void handleCaptureToChat()}
            className="inline-flex size-6.5 shrink-0 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground disabled:pointer-events-none disabled:opacity-45"
          >
            <Camera size={13.5} />
          </button>
        )}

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
                    title="关闭此虚拟屏会话"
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
              虚拟屏应用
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
                  ? '虚拟屏'
                  : d.primary
                    ? '主屏'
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
              disabled={!state.streamEnabled}
              title={state.streamEnabled ? '将当前选中屏幕指派给 Agent 操作' : '请先开启虚拟屏连接'}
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
        />
      ) : (
        <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-3 bg-zinc-950/90 px-6 text-center">
          <div className="flex size-11 items-center justify-center rounded-xl border border-zinc-800 bg-zinc-900 text-zinc-300">
            {isPhone ? <Smartphone size={20} strokeWidth={1.5} /> : <Monitor size={20} strokeWidth={1.5} />}
          </div>
          <div className="space-y-1">
            <p className="text-sm font-medium text-zinc-100">虚拟屏未开启</p>
            <p className="max-w-xs text-xs leading-relaxed text-zinc-400">
              当前选中「{activeAsset.name} ({formatPlatformLabel(activeAsset)})」，点击开启后再建立画面连接，不会进入页面即拉流。
            </p>
          </div>
          <div className="flex flex-wrap items-center justify-center gap-2">
            <button
              type="button"
              onClick={handleStartStream}
              className="inline-flex h-8 items-center gap-1.5 rounded-md bg-primary px-3 text-xs font-medium text-primary-foreground hover:bg-primary/90"
            >
              <Play size={13.5} />
              开启虚拟屏
            </button>
            <button
              type="button"
              onClick={() => void handleRefreshAssets()}
              className="inline-flex h-8 items-center gap-1.5 rounded-md border border-zinc-700 bg-zinc-900 px-3 text-xs font-medium text-zinc-200 hover:bg-zinc-800"
            >
              <RefreshCw size={13} />
              刷新设备
            </button>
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
