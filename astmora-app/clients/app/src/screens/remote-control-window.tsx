import { useQuery } from '@tanstack/react-query'
import {
  ArrowLeft,
  ArrowUpRight,
  Bell,
  ChevronLeft,
  ChevronRight,
  ChevronUp,
  Circle,
  Clipboard,
  ClipboardCopy,
  ClipboardPaste,
  Columns2,
  Command,
  Copy,
  Eye,
  Grid2x2,
  GripHorizontal,
  Hand,
  Keyboard,
  Loader2,
  Lock,
  Maximize2,
  Minimize2,
  Minus,
  Monitor,
  Moon,
  MoreHorizontal,
  MousePointerClick,
  MoveDiagonal2,
  PanelRight,
  PanelRightClose,
  PanelTopClose,
  PanelTopOpen,
  Pin,
  PinOff,
  Power,
  RefreshCw,
  RotateCw,
  Send,
  Settings,
  SlidersHorizontal,
  Smartphone,
  Sparkles,
  Square,
  Sun,
  Unlock,
  Volume1,
  Volume2,
  VolumeX,
  X,
} from 'lucide-react'
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type FormEvent,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
} from 'react'

import {
  AndroidPhoneWorkbench,
  type PhoneWorkbenchTab,
} from '@/components/android-phone-workbench'
import {
  VirtualScreenStage,
  type VirtualScreenFitMode,
  type VirtualScreenMeta,
  type VirtualScreenStageHandle,
  type VirtualScreenStats,
  type VirtualScreenStatus,
} from '@/components/virtual-screen-stage'
import {
  fetchControlDevices,
  invokeControlDeviceAction,
} from '@/components/workbench-virtual-screen-pane'
import {
  QUALITY_TIERS,
  normalizeQualityTierMode,
  type QualityTierMode,
} from '@/lib/adaptive-quality'
import {
  RemoteClipboardSyncController,
  type RemoteClipboardSyncDirection,
} from '@/lib/remote-clipboard-sync'
import {
  isPhoneAsset,
  type ControlScreenAsset,
  type DesktopControlState,
  type DesktopDisplayInfo,
  type ScreenAssetSource,
} from '@/lib/virtual-screen-store'
import { useDesktopWindowDrag } from '@/lib/window-drag'
import {
  apiUrl,
  controlCurrentDesktopWindow,
  desktopWebviewLabel,
  invokeControlSessionAction,
  isTauriBridgePresent,
  launchNativeRdp,
  openNativeRemoteControlWindow,
  readDesktopClipboardText,
  resizeCurrentRemoteControlWindow,
  setRemoteWindowPipMode,
  writeDesktopClipboardText,
} from '@/server-base'

const REMOTE_PREFS_STORAGE_KEY = 'astmora:remote-studio-prefs:v4'

type VirtualDisplayMode = 'off' | 'extend' | 'exclusive'

type HostVirtualDisplayStatus = {
  supported: boolean
  driverName?: string
  driverInstalled?: boolean
  driverReady?: boolean
  needsAclRepair?: boolean
  bundled?: boolean
  detail?: string
  mode: VirtualDisplayMode
  count: number
  active: boolean
  assignedDisplays: string[]
  virtualDisplays: string[]
}

type DesktopShuttleWindow = {
  id: number
  title: string
  appId: string
  output: string | null
  onVirtual: boolean
  isFocused: boolean
}

const RESOLUTION_PRESETS: ReadonlyArray<{ label: string; width: number; height: number }> = [
  { label: '4K', width: 3840, height: 2160 },
  { label: '2K', width: 2560, height: 1440 },
  { label: '2.5K 16:10', width: 2560, height: 1600 },
  { label: '1080P', width: 1920, height: 1080 },
  { label: '720P', width: 1280, height: 720 },
]

const SCALE_PRESETS: ReadonlyArray<{ label: string; value: number | null }> = [
  { label: '自动', value: null },
  { label: '100%', value: 100 },
  { label: '125%', value: 125 },
  { label: '150%', value: 150 },
  { label: '200%', value: 200 },
]

function getLocalScreenResolution(): { width: number; height: number; scalePercent: number } {
  if (typeof window === 'undefined' || !window.screen) {
    return { width: 2560, height: 1440, scalePercent: 100 }
  }
  const dpr =
    Number.isFinite(window.devicePixelRatio) && window.devicePixelRatio > 0
      ? window.devicePixelRatio
      : 1
  const width = Math.min(3840, Math.max(800, Math.round(window.screen.width * dpr) & ~1))
  const height = Math.min(2160, Math.max(600, Math.round(window.screen.height * dpr) & ~1))
  const scalePercent = Math.min(250, Math.max(100, Math.round(dpr * 100)))
  return { width, height, scalePercent }
}

type PersistedRemotePrefs = {
  liveFps: number
  phoneBitrateMbps: number
  desktopBitrateMbps: number
  fitMode: VirtualScreenFitMode
  matchLocalResolution: boolean
  invertScroll: boolean
  fullscreenAutoGrab: boolean
  fsPillXPercent: number
  qualityTierMode: QualityTierMode
  autoClipboardSync: boolean
  desktopMinimalFloat?: boolean
}

function loadPersistedRemotePrefs(): PersistedRemotePrefs {
  // Match remote display resolution to the stage viewport by default on desktop-sized windows
  // (both Tauri and standalone Web tabs) so virtual/Wayland/VDD displays render 1:1 with zero black bars.
  const defaultMatchLocal =
    isTauriBridgePresent() ||
    (typeof window !== 'undefined' && Math.min(window.innerWidth, window.innerHeight) >= 500)
  const defaults: PersistedRemotePrefs = {
    liveFps: 60,
    phoneBitrateMbps: 12,
    desktopBitrateMbps: 20,
    fitMode: 'contain',
    matchLocalResolution: defaultMatchLocal,
    invertScroll: false,
    fullscreenAutoGrab: true,
    fsPillXPercent: 50,
    qualityTierMode: 'auto',
    autoClipboardSync: true,
  }
  if (typeof window === 'undefined') return defaults
  try {
    const raw = window.localStorage.getItem(REMOTE_PREFS_STORAGE_KEY)
    if (!raw) return defaults
    const parsed = JSON.parse(raw) as Partial<PersistedRemotePrefs>
    const fps = [30, 60, 90, 120].includes(Number(parsed.liveFps)) ? Number(parsed.liveFps) : 60
    const phoneMbps = [4, 6, 8, 12, 20, 32].includes(Number(parsed.phoneBitrateMbps))
      ? Number(parsed.phoneBitrateMbps)
      : 12
    const desktopMbps = [4, 6, 8, 12, 20, 32].includes(Number(parsed.desktopBitrateMbps))
      ? Number(parsed.desktopBitrateMbps)
      : 20
    const fit: VirtualScreenFitMode =
      parsed.fitMode === 'cover' || parsed.fitMode === 'stretch' || parsed.fitMode === 'contain'
        ? parsed.fitMode
        : 'contain'
    const matchLocalResolution =
      typeof parsed.matchLocalResolution === 'boolean'
        ? parsed.matchLocalResolution
        : defaultMatchLocal
    const invertScroll = typeof parsed.invertScroll === 'boolean' ? parsed.invertScroll : false
    const fullscreenAutoGrab =
      typeof parsed.fullscreenAutoGrab === 'boolean' ? parsed.fullscreenAutoGrab : true
    const rawPillX = Number(parsed.fsPillXPercent)
    const fsPillXPercent =
      Number.isFinite(rawPillX) && rawPillX >= 8 && rawPillX <= 92 ? Math.round(rawPillX * 10) / 10 : 50
    const qualityTierMode = normalizeQualityTierMode(parsed.qualityTierMode)
    const autoClipboardSync =
      typeof parsed.autoClipboardSync === 'boolean' ? parsed.autoClipboardSync : true
    const desktopMinimalFloat =
      typeof parsed.desktopMinimalFloat === 'boolean' ? parsed.desktopMinimalFloat : undefined
    return {
      liveFps: fps,
      phoneBitrateMbps: phoneMbps,
      desktopBitrateMbps: desktopMbps,
      fitMode: fit,
      matchLocalResolution,
      invertScroll,
      fullscreenAutoGrab,
      fsPillXPercent,
      qualityTierMode,
      autoClipboardSync,
      ...(desktopMinimalFloat !== undefined ? { desktopMinimalFloat } : {}),
    }
  } catch {
    return defaults
  }
}

function formatTelemetryPill(stats: VirtualScreenStats, codec?: string) {
  const backendLabel =
    stats.backend === 'webcodecs'
      ? 'WebCodecs'
      : stats.backend === 'mse'
        ? 'MSE'
        : stats.backend === 'jpeg' || codec === 'jpeg'
          ? 'JPEG'
          : codec?.toUpperCase() || 'H264'
  const bitrateDisplay =
    stats.kbps >= 1000
      ? `${(stats.kbps / 1000).toFixed(1)} Mbps`
      : stats.kbps > 0
        ? `${stats.kbps} kbps`
        : ''
  const isJpeg = stats.backend === 'jpeg' || codec === 'jpeg'
  const isVfrIdle = stats.fps === 0 && !isJpeg
  const isVfrLow = !isJpeg && stats.fps > 0 && stats.fps < 20
  const fpsDisplay = isVfrIdle ? '静止省流' : `${stats.fps} FPS`
  const rttMs =
    typeof stats.rttMs === 'number' && Number.isFinite(stats.rttMs)
      ? Math.round(stats.rttMs)
      : undefined
  const rttDisplay = rttMs !== undefined ? `${rttMs}ms` : ''
  const pathLabel =
    stats.path === 'local'
      ? '本机'
      : stats.path === 'direct'
        ? '直连'
        : stats.path === 'relay'
          ? '中继'
          : ''
  const rttToneClass =
    rttMs === undefined
      ? ''
      : rttMs <= 25
        ? 'text-emerald-300'
        : rttMs <= 60
          ? 'text-sky-200'
          : 'text-amber-300'
  const toneClass =
    isJpeg
      ? 'border-amber-400/30 bg-amber-500/12 text-amber-200'
      : stats.path === 'relay' && (rttMs ?? 0) > 60
        ? 'border-amber-400/30 bg-amber-500/12 text-amber-200'
        : isVfrIdle || isVfrLow
          ? 'border-sky-400/25 bg-sky-500/10 text-sky-200'
          : 'border-emerald-400/25 bg-emerald-500/10 text-emerald-200'
  return {
    backendLabel,
    bitrateDisplay,
    fpsDisplay,
    rttDisplay,
    pathLabel,
    rttToneClass,
    toneClass,
  }
}

type InitialTargetParams = {
  assetId: string
  name: string
  isPhone: boolean
  platform: string
  source: ScreenAssetSource
  display: string
  displayId: number
  compact: boolean
  alwaysOnTop: boolean
  minimal: boolean | null
  viewer: string
}

function parseInitialTarget(): InitialTargetParams {
  if (typeof window === 'undefined') {
    return {
      assetId: '',
      name: '',
      isPhone: false,
      platform: '',
      source: 'control',
      display: 'auto',
      displayId: 0,
      compact: false,
      alwaysOnTop: false,
      minimal: null,
      viewer: '',
    }
  }
  const sp = new URLSearchParams(window.location.search)
  const assetId = (sp.get('assetId') || '').trim()
  const name = (sp.get('name') || sp.get('title') || '').trim()
  const platform = (sp.get('platform') || '').trim().toLowerCase()
  const rawSource = (sp.get('source') || 'control').trim().toLowerCase()
  const source: ScreenAssetSource =
    rawSource === 'control_session' ? 'control_session' : 'control'
  const isPhone =
    sp.get('isPhone') === '1' ||
    sp.get('isPhone') === 'true' ||
    platform === 'android' ||
    platform === 'harmonyos'
  const display = (sp.get('display') || 'auto').trim() || 'auto'
  const parsedDisplayId = Number.parseInt(sp.get('displayId') || '0', 10)
  const displayId = Number.isFinite(parsedDisplayId) && parsedDisplayId > 0 ? parsedDisplayId : 0
  const compact = !isPhone && (sp.get('compact') === '1' || sp.get('compact') === 'true')
  const alwaysOnTop = sp.get('alwaysOnTop') === '1' || sp.get('alwaysOnTop') === 'true' || compact
  const rawMinimal = (sp.get('minimal') ?? sp.get('frameless') ?? '').trim().toLowerCase()
  const minimal =
    rawMinimal === '1' || rawMinimal === 'true'
      ? true
      : rawMinimal === '0' || rawMinimal === 'false'
        ? false
        : null
  const viewer = (sp.get('viewer') || '').trim().toLowerCase()
  return {
    assetId,
    name,
    isPhone,
    platform,
    source,
    display,
    displayId,
    compact,
    alwaysOnTop,
    minimal,
    viewer,
  }
}

export function RemoteControlWindowScreen() {
  const rootRef = useRef<HTMLDivElement | null>(null)
  const phoneAreaRef = useRef<HTMLDivElement | null>(null)
  const stageRef = useRef<VirtualScreenStageHandle | null>(null)
  const toastTimerRef = useRef<number | null>(null)

  const [target, setTarget] = useState<InitialTargetParams>(parseInitialTarget)
  const [isCompactPip, setIsCompactPip] = useState(() => parseInitialTarget().compact)
  const [autoHideOnIdle, setAutoHideOnIdle] = useState(() => parseInitialTarget().compact)
  const [pipHovered, setPipHovered] = useState(false)
  const lastActivityAtRef = useRef<number>(Date.now())
  const [idleCountdownSec, setIdleCountdownSec] = useState<number | null>(null)
  // Auto-popped compact PiP opens in watch-only mode so hovering/accidental clicks never hijack AI.
  const [interactive, setInteractive] = useState(() => !parseInitialTarget().compact)
  const [streamStatus, setStreamStatus] = useState<VirtualScreenStatus>('connecting')
  const [meta, setMeta] = useState<VirtualScreenMeta | null>(null)
  const [stats, setStats] = useState<VirtualScreenStats>({ fps: 0, kbps: 0, backend: 'none' })
  const [displays, setDisplays] = useState<DesktopDisplayInfo[]>([])
  const [controlState, setControlState] = useState<DesktopControlState | null>(null)

  // Phone Studio state (optimized phone window ergonomics)
  const [phoneAreaSize, setPhoneAreaSize] = useState({ w: 0, h: 0 })
  const [sideRailOpen, setSideRailOpen] = useState(false)
  const [phoneWorkbenchOpen, setPhoneWorkbenchOpen] = useState(false)
  const [phoneWorkbenchTab, setPhoneWorkbenchTab] = useState<PhoneWorkbenchTab>('apps')
  const [phoneImeOpen, setPhoneImeOpen] = useState(false)
  const [phoneImeText, setPhoneImeText] = useState('')
  const [projectionRequesting, setProjectionRequesting] = useState(false)
  const [phoneScreenOff, setPhoneScreenOff] = useState(false)
  const initialPrefsRef = useRef<PersistedRemotePrefs | null>(null)
  if (!initialPrefsRef.current) {
    initialPrefsRef.current = loadPersistedRemotePrefs()
  }
  const [liveFps, setLiveFps] = useState(initialPrefsRef.current.liveFps)
  const [liveBitrateMbps, setLiveBitrateMbps] = useState(initialPrefsRef.current.phoneBitrateMbps)
  const [desktopBitrateMbps, setDesktopBitrateMbps] = useState(
    initialPrefsRef.current.desktopBitrateMbps,
  )
  const [desktopPopover, setDesktopPopover] = useState<
    'none' | 'clipboard' | 'keys' | 'settings' | 'virtual' | 'telemetry' | 'tools'
  >('none')
  const [selectedScalePercent, setSelectedScalePercent] = useState<number | null>(null)
  const [virtualStatus, setVirtualStatus] = useState<HostVirtualDisplayStatus | null>(null)
  const [virtualLoading, setVirtualLoading] = useState(false)
  const [virtualApplying, setVirtualApplying] = useState(false)
  const [shuttleWindows, setShuttleWindows] = useState<DesktopShuttleWindow[]>([])
  const [shuttleMultiSeatAi, setShuttleMultiSeatAi] = useState(false)
  const [shuttleBusyId, setShuttleBusyId] = useState<number | null>(null)
  const [virtualDraftMode, setVirtualDraftMode] = useState<VirtualDisplayMode>('extend')
  const [virtualDraftCount, setVirtualDraftCount] = useState(2)
  const [virtualDraftRes, setVirtualDraftRes] = useState<'local' | '4k' | '2k' | '1080p'>('local')
  const [fitMode, setFitMode] = useState<VirtualScreenFitMode>(initialPrefsRef.current.fitMode)
  const [matchLocalResolution, setMatchLocalResolution] = useState(
    initialPrefsRef.current.matchLocalResolution,
  )
  const [isFullscreen, setIsFullscreen] = useState(false)
  const [fsHeaderVisible, setFsHeaderVisible] = useState(false)
  const [fsPillXPercent, setFsPillXPercent] = useState(initialPrefsRef.current.fsPillXPercent)
  const [fsPillDragging, setFsPillDragging] = useState(false)
  const [fsPillHoverPreview, setFsPillHoverPreview] = useState(false)
  const fsHeaderLeaveTimerRef = useRef<number | null>(null)
  const fsPillHoverTimerRef = useRef<number | null>(null)
  const fsPillDragRef = useRef<{
    pointerId: number
    startX: number
    startY: number
    startPct: number
    movedHoriz: boolean
    openedByPull: boolean
  } | null>(null)
  const [desktopMinimalFloatPref, setDesktopMinimalFloatPref] = useState<boolean | undefined>(
    () => initialPrefsRef.current?.desktopMinimalFloat,
  )
  const [desktopMinimalFloat, setDesktopMinimalFloat] = useState<boolean>(() => {
    const init = parseInitialTarget()
    if (init.minimal !== null) return init.minimal
    if (typeof initialPrefsRef.current?.desktopMinimalFloat === 'boolean') {
      return initialPrefsRef.current.desktopMinimalFloat
    }
    return init.viewer === 'chromium'
  })
  const chromiumMinimalHintShownRef = useRef(false)
  const isLinuxClientUa = useMemo(
    () => typeof navigator !== 'undefined' && /Linux/i.test(navigator.userAgent || ''),
    [],
  )
  const isDesktopNative = useMemo(() => {
    if (!isTauriBridgePresent()) return false
    const label = desktopWebviewLabel()
    return !label || label === 'main' || label.startsWith('remote-')
  }, [])
  const isMacDesktop = useMemo(
    () =>
      isDesktopNative &&
      typeof navigator !== 'undefined' &&
      /Mac|Darwin/i.test(navigator.platform || navigator.userAgent || ''),
    [isDesktopNative],
  )
  const [alwaysOnTop, setAlwaysOnTop] = useState(() => parseInitialTarget().alwaysOnTop)
  const [isMaximized, setIsMaximized] = useState(false)
  const appliedWorkbenchWidthRef = useRef(0)
  const desktopHeaderRef = useRef<HTMLElement | null>(null)

  // Desktop bar state
  const [showTextBar, setShowTextBar] = useState(false)
  const [textDraft, setTextDraft] = useState('')
  const [clipboardManualDraft, setClipboardManualDraft] = useState('')
  const [clipboardPulledText, setClipboardPulledText] = useState('')
  const [autoClipboardSync, setAutoClipboardSync] = useState(
    initialPrefsRef.current.autoClipboardSync,
  )
  const [clipboardSyncStatus, setClipboardSyncStatus] = useState<{
    direction: RemoteClipboardSyncDirection
    at: number
  } | null>(null)
  const clipboardSyncCtrlRef = useRef<RemoteClipboardSyncController>(
    new RemoteClipboardSyncController(),
  )
  const copySyncTimersRef = useRef<number[]>([])
  const [touchRightClickMode, setTouchRightClickMode] = useState(false)
  const [remoteAudioEnabled, setRemoteAudioEnabled] = useState(false)
  const [desktopSharpen, setDesktopSharpen] = useState(true)
  const [qualityTierMode, setQualityTierMode] = useState<QualityTierMode>(
    initialPrefsRef.current.qualityTierMode,
  )
  const [autoBitrate, setAutoBitrate] = useState(
    initialPrefsRef.current.qualityTierMode === 'auto',
  )
  const [decoderPreference, setDecoderPreference] = useState<'auto' | 'webcodecs' | 'mse'>('auto')
  // Default to 0ms local synced cursor: DXGI/Wayland hosts hide their remote cursor and report
  // `cursorHidden: true` + live cursor shapes, while hosts that cannot suppress cursor auto-fall
  // back to single remote cursor with zero double-cursor risk.
  const [localCursorMode, setLocalCursorMode] = useState(true)
  const [invertScroll, setInvertScroll] = useState(initialPrefsRef.current.invertScroll)
  const [fullscreenAutoGrab, setFullscreenAutoGrab] = useState(
    initialPrefsRef.current.fullscreenAutoGrab,
  )
  const [keyboardGrabActive, setKeyboardGrabActive] = useState(false)
  const [grabReleasedInFs, setGrabReleasedInFs] = useState(false)
  const [rdpBusy, setRdpBusy] = useState(false)
  const [rdpPopoverOpen, setRdpPopoverOpen] = useState(false)
  const [rdpUsername, setRdpUsername] = useState('')
  const [rdpPort, setRdpPort] = useState(3389)
  const [toast, setToast] = useState('')

  // Load saved per-device RDP username from localStorage when target switches.
  useEffect(() => {
    if (typeof window === 'undefined' || !target.assetId) return
    try {
      const saved = window.localStorage.getItem(`astmora:rdp-user:${target.assetId}`) || ''
      setRdpUsername(saved)
    } catch {
      // ignore
    }
  }, [target.assetId])

  // Persist stream tuning preferences across sessions.
  useEffect(() => {
    try {
      const payload: PersistedRemotePrefs = {
        liveFps,
        phoneBitrateMbps: liveBitrateMbps,
        desktopBitrateMbps,
        fitMode,
        matchLocalResolution,
        invertScroll,
        fullscreenAutoGrab,
        fsPillXPercent,
        qualityTierMode,
        autoClipboardSync,
        ...(desktopMinimalFloatPref !== undefined
          ? { desktopMinimalFloat: desktopMinimalFloatPref }
          : {}),
      }
      window.localStorage.setItem(REMOTE_PREFS_STORAGE_KEY, JSON.stringify(payload))
    } catch {
      // Ignore storage errors.
    }
  }, [
    autoClipboardSync,
    desktopBitrateMbps,
    desktopMinimalFloatPref,
    fitMode,
    fsPillXPercent,
    fullscreenAutoGrab,
    invertScroll,
    liveBitrateMbps,
    liveFps,
    matchLocalResolution,
    qualityTierMode,
  ])

  const cancelFsHeaderLeaveTimer = useCallback(() => {
    if (fsHeaderLeaveTimerRef.current !== null) {
      window.clearTimeout(fsHeaderLeaveTimerRef.current)
      fsHeaderLeaveTimerRef.current = null
    }
  }, [])

  const cancelFsPillHoverTimer = useCallback(() => {
    if (fsPillHoverTimerRef.current !== null) {
      window.clearTimeout(fsPillHoverTimerRef.current)
      fsPillHoverTimerRef.current = null
    }
  }, [])

  useEffect(
    () => () => {
      cancelFsHeaderLeaveTimer()
      cancelFsPillHoverTimer()
    },
    [cancelFsHeaderLeaveTimer, cancelFsPillHoverTimer],
  )

  const openFsHeader = useCallback(() => {
    cancelFsHeaderLeaveTimer()
    cancelFsPillHoverTimer()
    setFsPillHoverPreview(false)
    setFsHeaderVisible(true)
  }, [cancelFsHeaderLeaveTimer, cancelFsPillHoverTimer])

  const closeFsHeader = useCallback(() => {
    cancelFsHeaderLeaveTimer()
    setFsHeaderVisible(false)
    setDesktopPopover('none')
    setRdpPopoverOpen(false)
  }, [cancelFsHeaderLeaveTimer])

  // Global shortcut `Ctrl+Alt+Shift+H` toggles the floating pill dock in fullscreen/minimal mode.
  useEffect(() => {
    if (!isFullscreen && !desktopMinimalFloat) return
    const onShortcut = (ev: KeyboardEvent) => {
      if (ev.ctrlKey && ev.altKey && ev.shiftKey && ev.key.toLowerCase() === 'h') {
        ev.preventDefault()
        ev.stopPropagation()
        setFsHeaderVisible((prev) => {
          const next = !prev
          if (!next) {
            setDesktopPopover('none')
            setRdpPopoverOpen(false)
          }
          return next
        })
      }
    }
    window.addEventListener('keydown', onShortcut, true)
    return () => window.removeEventListener('keydown', onShortcut, true)
  }, [desktopMinimalFloat, isFullscreen])

  const handleFsPillMouseEnter = useCallback(() => {
    cancelFsPillHoverTimer()
    fsPillHoverTimerRef.current = window.setTimeout(() => {
      if (!fsPillDragRef.current) {
        setFsPillHoverPreview(true)
      }
    }, 340)
  }, [cancelFsPillHoverTimer])

  const handleFsPillMouseLeave = useCallback(() => {
    cancelFsPillHoverTimer()
    setFsPillHoverPreview(false)
  }, [cancelFsPillHoverTimer])

  const handleFsPillPointerDown = useCallback(
    (e: ReactPointerEvent<HTMLButtonElement>) => {
      e.stopPropagation()
      if (e.button !== 0) return
      cancelFsPillHoverTimer()
      setFsPillHoverPreview(false)
      if (isFullscreen) {
        e.preventDefault()
      }
      try {
        e.currentTarget.setPointerCapture(e.pointerId)
      } catch {
        // ignore capture failures
      }
      fsPillDragRef.current = {
        pointerId: e.pointerId,
        startX: e.clientX,
        startY: e.clientY,
        startPct: fsPillXPercent,
        movedHoriz: false,
        openedByPull: false,
      }
    },
    [cancelFsPillHoverTimer, fsPillXPercent, isFullscreen],
  )

  const handleFsPillPointerMove = useCallback(
    (e: ReactPointerEvent<HTMLButtonElement>) => {
      const drag = fsPillDragRef.current
      if (!drag || drag.pointerId !== e.pointerId) return
      e.stopPropagation()
      const dx = e.clientX - drag.startX
      const dy = e.clientY - drag.startY
      // Intentional downward pull (>= 12px) opens the floating toolbar immediately like an iOS pill.
      if (!drag.movedHoriz && dy >= 12 && dy > Math.abs(dx) * 1.2) {
        drag.openedByPull = true
        fsPillDragRef.current = null
        setFsPillDragging(false)
        try {
          e.currentTarget.releasePointerCapture(e.pointerId)
        } catch {
          // ignore
        }
        openFsHeader()
        return
      }
      // Horizontal drag in fullscreen or Chromium minimal mode repositions the docked white pill.
      if ((isFullscreen || !isDesktopNative) && (drag.movedHoriz || Math.abs(dx) >= 6)) {
        drag.movedHoriz = true
        setFsPillDragging(true)
        const vw = Math.max(window.innerWidth, 320)
        const nextPct = Math.min(90, Math.max(10, drag.startPct + (dx / vw) * 100))
        setFsPillXPercent(Math.round(nextPct * 10) / 10)
      }
    },
    [isDesktopNative, isFullscreen, openFsHeader],
  )

  const handleFsPillPointerUp = useCallback(
    (e: ReactPointerEvent<HTMLButtonElement>) => {
      const drag = fsPillDragRef.current
      if (!drag || drag.pointerId !== e.pointerId) return
      e.stopPropagation()
      fsPillDragRef.current = null
      setFsPillDragging(false)
      try {
        e.currentTarget.releasePointerCapture(e.pointerId)
      } catch {
        // ignore
      }
      if (!drag.movedHoriz && !drag.openedByPull) {
        openFsHeader()
      }
    },
    [openFsHeader],
  )

  const handleFsPillPointerCancel = useCallback((e: ReactPointerEvent<HTMLButtonElement>) => {
    const drag = fsPillDragRef.current
    if (!drag || drag.pointerId !== e.pointerId) return
    e.stopPropagation()
    fsPillDragRef.current = null
    setFsPillDragging(false)
  }, [])

  // Close desktop header popovers on outside click or Escape.
  useEffect(() => {
    if (desktopPopover === 'none' && !rdpPopoverOpen) return
    const onPointerDown = (ev: PointerEvent) => {
      if (desktopHeaderRef.current && !desktopHeaderRef.current.contains(ev.target as Node)) {
        setDesktopPopover('none')
        setRdpPopoverOpen(false)
      }
    }
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === 'Escape') {
        setDesktopPopover('none')
        setRdpPopoverOpen(false)
      }
    }
    document.addEventListener('pointerdown', onPointerDown)
    document.addEventListener('keydown', onKeyDown)
    return () => {
      document.removeEventListener('pointerdown', onPointerDown)
      document.removeEventListener('keydown', onKeyDown)
    }
  }, [desktopPopover, rdpPopoverOpen])

  const showToast = useCallback((msg: string) => {
    setToast(msg)
    if (toastTimerRef.current !== null) {
      window.clearTimeout(toastTimerRef.current)
    }
    toastTimerRef.current = window.setTimeout(() => {
      setToast('')
      toastTimerRef.current = null
    }, 2200)
  }, [])

  const handleSelectQualityTier = useCallback(
    (mode: QualityTierMode) => {
      setQualityTierMode(mode)
      setAutoBitrate(mode === 'auto')
      if (mode === 'auto') {
        showToast('已恢复「智能自适应」（按网络与设备逐级调优）')
      } else {
        const spec = QUALITY_TIERS[mode]
        showToast(`已锁定「${spec.code} · ${spec.label}」（不会再自动切换）`)
      }
    },
    [showToast],
  )

  const handleFsPillDoubleClick = useCallback(
    (e: ReactMouseEvent<HTMLButtonElement>) => {
      if (!isFullscreen) return
      e.stopPropagation()
      e.preventDefault()
      setFsPillXPercent(50)
      showToast('小白条已居中复位')
    },
    [isFullscreen, showToast],
  )

  useEffect(() => {
    return () => {
      if (toastTimerRef.current !== null) {
        window.clearTimeout(toastTimerRef.current)
      }
    }
  }, [])

  useEffect(() => {
    const onFs = () => {
      const active = Boolean(document.fullscreenElement)
      setIsFullscreen(active)
      if (!active) {
        setFsHeaderVisible(false)
        setKeyboardGrabActive(false)
        setGrabReleasedInFs(false)
      } else if (fullscreenAutoGrab) {
        setKeyboardGrabActive(true)
        setGrabReleasedInFs(false)
        showToast('全屏已锁定键鼠（点顶部小白条展开控制栏 · 双击 Win 退回本机）')
      }
    }
    document.addEventListener('fullscreenchange', onFs)
    return () => document.removeEventListener('fullscreenchange', onFs)
  }, [fullscreenAutoGrab, showToast])

  // Listen for target updates when refocusing an existing native window.
  useEffect(() => {
    const win = window as unknown as {
      __TAURI__?: {
        event?: {
          listen?: (
            event: string,
            handler: (ev: { payload?: Record<string, unknown> }) => void,
          ) => Promise<() => void>
        }
      }
    }
    const listen = win.__TAURI__?.event?.listen
    if (typeof listen !== 'function') return
    let unlisten: (() => void) | null = null
    let cancelled = false
    void listen('remote://switch-target', (ev) => {
      const p = ev.payload
      if (!p || typeof p !== 'object') return
      const nextId = typeof p.assetId === 'string' && p.assetId.trim() ? p.assetId.trim() : ''
      if (!nextId) return
      const nextCompact = typeof p.compact === 'boolean' ? p.compact : undefined
      setTarget((prev) => ({
        ...prev,
        assetId: nextId,
        name: typeof p.name === 'string' && p.name.trim() ? p.name.trim() : prev.name,
        isPhone: typeof p.isPhone === 'boolean' ? p.isPhone : prev.isPhone,
        platform:
          typeof p.platform === 'string' && p.platform.trim()
            ? p.platform.trim().toLowerCase()
            : prev.platform,
        source:
          p.source === 'control_session'
            ? 'control_session'
            : p.source === 'control'
              ? 'control'
              : prev.source,
        display: typeof p.display === 'string' && p.display.trim() ? p.display.trim() : prev.display,
        displayId:
          typeof p.displayId === 'number' && Number.isFinite(p.displayId) && p.displayId >= 0
            ? Math.floor(p.displayId)
            : prev.displayId,
        compact: nextCompact ?? prev.compact,
      }))
      if (typeof nextCompact === 'boolean') {
        setIsCompactPip(nextCompact)
      }
      lastActivityAtRef.current = Date.now()
      setIdleCountdownSec(null)
    })
      .then((fn) => {
        if (cancelled) fn()
        else unlisten = fn
      })
      .catch(() => undefined)
    return () => {
      cancelled = true
      if (unlisten) unlisten()
    }
  }, [])

  const devicesQuery = useQuery({
    queryKey: ['remote-window-control-devices'],
    queryFn: () => fetchControlDevices(false),
    staleTime: 15_000,
    retry: 1,
  })

  const matchedDevice = useMemo(() => {
    if (!target.assetId) return null
    return (devicesQuery.data ?? []).find((d) => d.id === target.assetId) ?? null
  }, [devicesQuery.data, target.assetId])

  const resolvedAsset = useMemo<ControlScreenAsset | null>(() => {
    if (!target.assetId) return null
    const kind = matchedDevice?.kind || (target.isPhone ? 'phone' : 'desktop')
    const hostPlatform =
      matchedDevice?.host_platform || target.platform || (target.isPhone ? 'android' : '')
    const name = matchedDevice?.name || target.name || target.assetId
    const source: ScreenAssetSource = matchedDevice?.source ?? target.source
    return {
      id: target.assetId,
      kind,
      name,
      alias: matchedDevice?.alias || name,
      host_platform: hostPlatform || null,
      online: true,
      source,
      is_local: matchedDevice?.is_local,
      h264_supported: matchedDevice?.h264_supported ?? true,
      actions: matchedDevice?.actions ?? [{ name: 'screen.capture' }],
    }
  }, [
    matchedDevice?.actions,
    matchedDevice?.alias,
    matchedDevice?.h264_supported,
    matchedDevice?.host_platform,
    matchedDevice?.is_local,
    matchedDevice?.kind,
    matchedDevice?.name,
    matchedDevice?.source,
    target.assetId,
    target.isPhone,
    target.name,
    target.platform,
    target.source,
  ])

  const isPhone = resolvedAsset ? isPhoneAsset(resolvedAsset) : target.isPhone
  const isFloatingPhone = isPhone && isDesktopNative
  const isHumanTakeover = Boolean(controlState?.human_takeover) || controlState?.owner === 'human'
  const targetPlatform = (resolvedAsset?.host_platform || target.platform || '').trim().toLowerCase()
  const metaDispUpper = typeof meta?.display === 'string' ? meta.display.toUpperCase() : ''
  const targetDispUpper = target.display.toUpperCase()
  const isIsolatedScreen =
    metaDispUpper === 'ISO-X11' ||
    metaDispUpper === 'ISO-WIN' ||
    targetDispUpper === 'ISO-X11' ||
    targetDispUpper === 'ISO-WIN' ||
    target.display === '@virtual' ||
    target.display === '@isolated' ||
    meta?.source === 'isolated_x11' ||
    meta?.source === 'isolated_win'
  const isolatedScreenTag =
    metaDispUpper === 'ISO-WIN' || targetDispUpper === 'ISO-WIN' || targetPlatform === 'windows'
      ? 'ISO-WIN'
      : 'ISO-X11'
  const isSameHostMainScreen = Boolean(resolvedAsset?.is_local && !isIsolatedScreen)
  const clipboardDisplayParams = useMemo<Record<string, unknown>>(
    () => (isIsolatedScreen && isolatedScreenTag === 'ISO-X11' ? { display: 'ISO-X11' } : {}),
    [isIsolatedScreen, isolatedScreenTag],
  )
  const autoClipboardActive = autoClipboardSync && !isSameHostMainScreen
  const displayTitle = target.name || resolvedAsset?.name || target.assetId || '远程控制'

  // Reset idle auto-hide timer whenever frames are actively changing or AI updates controlState.
  useEffect(() => {
    if (stats.fps > 1 || controlState?.updated_at) {
      lastActivityAtRef.current = Date.now()
      setIdleCountdownSec(null)
    }
  }, [stats.fps, controlState?.updated_at])

  // Keep compact PiP open while user watches or talks to the pet; user can close with × or voice "关闭小窗".
  useEffect(() => {
    setIdleCountdownSec(null)
  }, [autoHideOnIdle, interactive, isCompactPip, isDesktopNative, isHumanTakeover, isPhone, pipHovered])

  const handleTogglePipMode = useCallback(
    async (nextCompact: boolean) => {
      setIsCompactPip(nextCompact)
      setAlwaysOnTop(nextCompact)
      if (!nextCompact) {
        setAutoHideOnIdle(false)
        setInteractive(true)
      } else {
        setDesktopPopover('none')
        setShowTextBar(false)
        if (!isHumanTakeover) {
          setInteractive(false)
        }
      }
      if (isDesktopNative) {
        await setRemoteWindowPipMode(nextCompact)
      }
    },
    [isDesktopNative, isHumanTakeover],
  )

  const handleEmergencyStop = useCallback(() => {
    if (!resolvedAsset) return
    stageRef.current?.sendControl('human_takeover', undefined, '小窗急停')
    void fetch(apiUrl('/api/live-control/emergency-stop'), {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        device_id: resolvedAsset.id,
        reason: '虚拟屏小窗急停',
      }),
    }).catch(() => undefined)
    showToast('已急停 AI 并释放全部键鼠')
  }, [resolvedAsset, showToast])

  // Sync native floating window transparency class on <html>.
  useEffect(() => {
    document.documentElement.classList.toggle('remote-floating-transparent', isFloatingPhone)
    return () => {
      document.documentElement.classList.remove('remote-floating-transparent')
    }
  }, [isFloatingPhone])

  // Hydrate native always-on-top & maximize states on mount and keep maximize synced on resize.
  useEffect(() => {
    if (!isDesktopNative) return
    let cancelled = false
    const syncMaximized = () => {
      void controlCurrentDesktopWindow('is_maximized').then((res) => {
        if (!cancelled && typeof res?.maximized === 'boolean') {
          setIsMaximized(res.maximized)
        }
      })
    }
    void controlCurrentDesktopWindow('is_always_on_top').then((res) => {
      if (!cancelled && typeof res?.always_on_top === 'boolean') {
        setAlwaysOnTop(res.always_on_top)
      }
    })
    syncMaximized()
    window.addEventListener('resize', syncMaximized)
    return () => {
      cancelled = true
      window.removeEventListener('resize', syncMaximized)
    }
  }, [isDesktopNative])

  const handleResizeSeMouseDown = useCallback(
    (event: ReactMouseEvent<HTMLElement>) => {
      if (!isDesktopNative || event.button !== 0) return
      event.preventDefault()
      event.stopPropagation()
      void controlCurrentDesktopWindow('start_resize_se')
    },
    [isDesktopNative],
  )

  const handleToggleAlwaysOnTop = useCallback(async () => {
    if (!isDesktopNative) return
    const res = await controlCurrentDesktopWindow('toggle_always_on_top')
    const next = typeof res?.always_on_top === 'boolean' ? res.always_on_top : !alwaysOnTop
    setAlwaysOnTop(next)
    showToast(next ? '已开启悬浮置顶' : '已取消悬浮置顶')
  }, [alwaysOnTop, isDesktopNative, showToast])

  const handleToggleMaximize = useCallback(async () => {
    if (!isDesktopNative) return
    const res = await controlCurrentDesktopWindow('toggle_maximize')
    if (typeof res?.maximized === 'boolean') {
      setIsMaximized(res.maximized)
    }
  }, [isDesktopNative])

  const handleStartWindowDrag = useCallback(() => {
    void controlCurrentDesktopWindow('start_dragging')
  }, [])

  const desktopHeaderDragHandlers = useDesktopWindowDrag({
    enabled: isDesktopNative && !isFullscreen,
    onStartDrag: handleStartWindowDrag,
    onToggleMaximize: handleToggleMaximize,
  })

  const handleMinimizeWindow = useCallback(() => {
    void controlCurrentDesktopWindow('minimize')
  }, [])

  const handleCloseWindow = useCallback(() => {
    void controlCurrentDesktopWindow('close')
  }, [])

  // Dynamically adjust native Tauri Phone window width only when opening/closing the left-docked
  // workbench (+338px, anchored on the right so the phone stays pixel-still).
  // The right control rail reserves a constant transparent slot so summoning/collapsing it NEVER
  // resizes the window or causes the phone screen to jump.
  useEffect(() => {
    if (!isPhone || !isDesktopNative) return
    const targetWorkbench = phoneWorkbenchOpen ? 338 : 0
    const wbDelta = targetWorkbench - appliedWorkbenchWidthRef.current
    if (wbDelta === 0) return
    appliedWorkbenchWidthRef.current = targetWorkbench
    void (async () => {
      const curW = Math.max(280, window.innerWidth + wbDelta)
      await resizeCurrentRemoteControlWindow(curW, true)
    })()
  }, [isDesktopNative, isPhone, phoneWorkbenchOpen])

  useEffect(() => {
    document.title = `${displayTitle} · Astmora 远控`
  }, [displayTitle])

  useEffect(() => {
    if (
      chromiumMinimalHintShownRef.current ||
      target.viewer !== 'chromium' ||
      !desktopMinimalFloat ||
      streamStatus !== 'live'
    ) {
      return
    }
    chromiumMinimalHintShownRef.current = true
    showToast('原画 1:1 硬解窗（WebCodecs）· 点击顶部小白条或 Ctrl+Alt+Shift+H 展开控制栏')
  }, [desktopMinimalFloat, showToast, streamStatus, target.viewer])

  // Measure center stage area so Titanium Phone Chassis matches exact screen aspect ratio.
  useEffect(() => {
    if (!isPhone) return
    const area = phoneAreaRef.current
    if (!area) return
    const measure = () => {
      const r = area.getBoundingClientRect()
      const w = Math.floor(r.width)
      const h = Math.floor(r.height)
      setPhoneAreaSize((prev) => (prev.w === w && prev.h === h ? prev : { w, h }))
    }
    measure()
    const ro = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(measure) : null
    ro?.observe(area)
    window.addEventListener('resize', measure)
    return () => {
      ro?.disconnect()
      window.removeEventListener('resize', measure)
    }
  }, [isPhone, phoneWorkbenchOpen, phoneImeOpen])

  const handleLaunchNativeRdp = useCallback(
    async (explicitUser?: string) => {
      if (!resolvedAsset || rdpBusy) return
      setRdpBusy(true)
      setRdpPopoverOpen(false)
      const userToUse = (explicitUser ?? rdpUsername).trim()
      if (userToUse && typeof window !== 'undefined') {
        try {
          window.localStorage.setItem(`astmora:rdp-user:${resolvedAsset.id}`, userToUse)
        } catch {
          // ignore
        }
      }
      try {
        showToast('正在通过 Astmora Mesh 建立加密 RDP 隧道…')
        const resp = await fetch(
          apiUrl(`/api/control/devices/${encodeURIComponent(resolvedAsset.id)}/rdp-tunnel`),
          {
            method: 'POST',
            headers: {
              'content-type': 'application/json',
              accept: 'application/json',
            },
            body: JSON.stringify({ port: rdpPort || 3389 }),
          },
        )
        const body = (await resp.json().catch(() => null)) as {
          ok?: boolean
          port?: number
          error?: string
        } | null
        if (!resp.ok || !body?.port) {
          showToast(body?.error || '建立 Mesh RDP 隧道失败')
          return
        }
        let host = '127.0.0.1'
        try {
          const parsed = new URL(apiUrl('/api/control/devices'), window.location.origin)
          if (parsed.hostname) host = parsed.hostname
        } catch {
          // keep 127.0.0.1
        }
        const addr = `${host}:${body.port}`
        if (isDesktopNative) {
          const launched = await launchNativeRdp(
            host,
            body.port,
            displayTitle,
            userToUse || undefined,
          )
          showToast(launched.message)
        } else {
          void writeDesktopClipboardText(addr).catch(() => {})
          showToast(`Mesh RDP 隧道已就绪：${addr}（已复制到剪贴板）`)
        }
      } catch (err) {
        showToast(err instanceof Error ? err.message : '拉起原生 RDP 失败')
      } finally {
        setRdpBusy(false)
      }
    },
    [displayTitle, isDesktopNative, rdpBusy, rdpPort, rdpUsername, resolvedAsset, showToast],
  )

  const remoteDims = useMemo(() => {
    const w = meta?.screenWidth || meta?.imageWidth || (isPhone ? 1080 : 1920)
    const h = meta?.screenHeight || meta?.imageHeight || (isPhone ? 2340 : 1080)
    return { w, h }
  }, [isPhone, meta?.imageHeight, meta?.imageWidth, meta?.screenHeight, meta?.screenWidth])

  const phoneFrameSize = useMemo(() => {
    if (!isPhone || phoneAreaSize.w <= 0 || phoneAreaSize.h <= 0) return null
    const aspect =
      remoteDims.w > 0 && remoteDims.h > 0 ? remoteDims.w / remoteDims.h : 9 / 19.5
    const isLandscape = aspect > 1.05
    // Keep a constant right-rail slot regardless of `sideRailOpen` so toggling the rail never
    // changes the phone screen dimensions by even a single pixel.
    const sideRailReserve = 52
    const maxW = Math.max(150, phoneAreaSize.w - sideRailReserve)
    const maxH = Math.max(200, phoneAreaSize.h)
    let w = maxW
    let h = w / aspect
    if (h > maxH) {
      h = maxH
      w = h * aspect
    }
    return {
      width: Math.max(140, Math.round(w)),
      height: Math.max(180, Math.round(h)),
      isLandscape,
    }
  }, [isPhone, phoneAreaSize.h, phoneAreaSize.w, remoteDims.h, remoteDims.w])

  const invokeDeviceAction = useCallback(
    async (action: string, params: Record<string, unknown> = {}) => {
      if (!resolvedAsset) return {}
      if (resolvedAsset.source === 'control_session') {
        return invokeControlSessionAction(resolvedAsset.id, action, params)
      }
      return invokeControlDeviceAction(resolvedAsset.id, action, params)
    },
    [resolvedAsset],
  )

  // ═══════════════════════════════════════════════════════════════════════════
  // UNIFIED BIDIRECTIONAL CLIPBOARD SYNC (Desktop + ISO-X11 + Android Phone)
  // Placed before the `if (isPhone)` early return so hooks run unconditionally.
  // ═══════════════════════════════════════════════════════════════════════════
  const canSilentlyReadLocalClipboard = useCallback(async (): Promise<boolean> => {
    if (isDesktopNative) return true
    if (typeof navigator === 'undefined' || !navigator.clipboard?.readText) return false
    try {
      const perms = navigator.permissions
      if (perms?.query) {
        const res = await perms.query({ name: 'clipboard-read' as PermissionName })
        return res.state === 'granted'
      }
    } catch {
      // Browsers without clipboard-read Permissions API fall back to Ctrl+V gesture sync.
    }
    return false
  }, [isDesktopNative])

  const syncLocalClipboardToRemote = useCallback(
    async (options?: { allowPrompt?: boolean }): Promise<boolean> => {
      if (!resolvedAsset) return false
      if (!options?.allowPrompt) {
        const allowed = await canSilentlyReadLocalClipboard()
        if (!allowed) return false
      }
      try {
        const pushed = await clipboardSyncCtrlRef.current.syncLocalToRemote(
          readDesktopClipboardText,
          async (text) => {
            await invokeDeviceAction('clipboard.set', { text, ...clipboardDisplayParams })
          },
        )
        if (pushed) {
          setClipboardSyncStatus({ direction: 'push', at: Date.now() })
        }
        return pushed
      } catch {
        return false
      }
    },
    [canSilentlyReadLocalClipboard, clipboardDisplayParams, invokeDeviceAction, resolvedAsset],
  )

  const syncRemoteClipboardToLocal = useCallback(async (): Promise<boolean> => {
    if (!resolvedAsset) return false
    try {
      const pulled = await clipboardSyncCtrlRef.current.syncRemoteToLocal(
        async () => {
          const res = await invokeDeviceAction('clipboard.get', clipboardDisplayParams)
          return typeof res.text === 'string' ? res.text : null
        },
        writeDesktopClipboardText,
      )
      if (pulled) {
        setClipboardSyncStatus({ direction: 'pull', at: Date.now() })
      }
      return pulled
    } catch {
      return false
    }
  }, [clipboardDisplayParams, invokeDeviceAction, resolvedAsset])

  const clearCopySyncTimers = useCallback(() => {
    for (const id of copySyncTimersRef.current) {
      window.clearTimeout(id)
    }
    copySyncTimersRef.current = []
  }, [])

  const handleBeforeRemotePaste = useCallback(async () => {
    if (!autoClipboardActive || streamStatus !== 'live') return
    await syncLocalClipboardToRemote({ allowPrompt: true })
  }, [autoClipboardActive, streamStatus, syncLocalClipboardToRemote])

  const handleAfterRemoteCopy = useCallback(() => {
    if (!autoClipboardActive || streamStatus !== 'live') return
    clearCopySyncTimers()
    // First pull at 180ms covers fast native apps; 520ms follow-up catches heavier apps
    // (WeChat/LibreOffice/Electron/Android) while staying a no-op if 180ms already captured the copy.
    const t1 = window.setTimeout(() => {
      void syncRemoteClipboardToLocal()
    }, 180)
    const t2 = window.setTimeout(() => {
      void syncRemoteClipboardToLocal()
    }, 520)
    copySyncTimersRef.current = [t1, t2]
  }, [autoClipboardActive, clearCopySyncTimers, streamStatus, syncRemoteClipboardToLocal])

  useEffect(() => {
    clipboardSyncCtrlRef.current.reset()
    setClipboardSyncStatus(null)
    clearCopySyncTimers()
  }, [autoClipboardActive, clearCopySyncTimers, isIsolatedScreen, resolvedAsset?.id])

  useEffect(() => {
    if (!autoClipboardActive || streamStatus !== 'live' || !resolvedAsset) return
    let cancelled = false

    // Seed remote baseline on connect so stale remote clipboard never clobbers local clipboard.
    void invokeDeviceAction('clipboard.get', clipboardDisplayParams)
      .then((res) => {
        if (cancelled) return
        if (typeof res.text === 'string') {
          clipboardSyncCtrlRef.current.seedRemote(res.text)
        }
      })
      .catch(() => {})

    const onWindowFocus = () => {
      if (cancelled) return
      void syncLocalClipboardToRemote({ allowPrompt: false })
    }
    const onWindowBlur = () => {
      if (cancelled) return
      void syncRemoteClipboardToLocal()
    }
    const pollTimer = window.setInterval(() => {
      if (cancelled || !document.hasFocus()) return
      void syncRemoteClipboardToLocal()
    }, 2000)

    window.addEventListener('focus', onWindowFocus)
    window.addEventListener('blur', onWindowBlur)
    return () => {
      cancelled = true
      window.clearInterval(pollTimer)
      window.removeEventListener('focus', onWindowFocus)
      window.removeEventListener('blur', onWindowBlur)
      clearCopySyncTimers()
    }
  }, [
    autoClipboardActive,
    clearCopySyncTimers,
    clipboardDisplayParams,
    invokeDeviceAction,
    resolvedAsset,
    streamStatus,
    syncLocalClipboardToRemote,
    syncRemoteClipboardToLocal,
  ])

  const handlePushClipboard = async () => {
    if (!resolvedAsset) return
    const text = await readDesktopClipboardText()
    if (text === null) {
      setDesktopPopover('clipboard')
      showToast('当前 HTTP 浏览器限制直接读取剪贴板，请在下方粘贴后发送')
      return
    }
    if (!text) {
      showToast('本机剪贴板为空')
      return
    }
    try {
      await invokeDeviceAction('clipboard.set', { text, ...clipboardDisplayParams })
      clipboardSyncCtrlRef.current.noteManualPush(text)
      setClipboardSyncStatus({ direction: 'push', at: Date.now() })
      setDesktopPopover('none')
      showToast(
        isPhone
          ? '已同步到手机剪贴板'
          : isIsolatedScreen
            ? '已同步到隔离屏剪贴板'
            : '已同步到远端剪贴板',
      )
    } catch (err) {
      showToast(err instanceof Error ? err.message : '发送剪贴板失败')
    }
  }

  const handlePushManualClipboard = async () => {
    if (!resolvedAsset) return
    const text = clipboardManualDraft
    if (!text) {
      showToast('请先粘贴要发送的文本')
      return
    }
    try {
      await invokeDeviceAction('clipboard.set', { text, ...clipboardDisplayParams })
      clipboardSyncCtrlRef.current.noteManualPush(text)
      setClipboardSyncStatus({ direction: 'push', at: Date.now() })
      setClipboardManualDraft('')
      setDesktopPopover('none')
      showToast(
        isPhone
          ? '已推送到手机剪贴板'
          : isIsolatedScreen
            ? '已推送到隔离屏剪贴板'
            : '已推送到远端剪贴板',
      )
    } catch (err) {
      showToast(err instanceof Error ? err.message : '发送剪贴板失败')
    }
  }

  const handlePullClipboard = async () => {
    if (!resolvedAsset) return
    try {
      const res = await invokeDeviceAction('clipboard.get', clipboardDisplayParams)
      const text = typeof res.text === 'string' ? res.text : ''
      if (!text) {
        showToast(
          isPhone ? '手机剪贴板为空' : isIsolatedScreen ? '隔离屏剪贴板为空' : '远端剪贴板为空',
        )
        return
      }
      const ok = await writeDesktopClipboardText(text)
      clipboardSyncCtrlRef.current.noteManualPull(text, ok)
      if (ok) {
        setClipboardSyncStatus({ direction: 'pull', at: Date.now() })
        setClipboardPulledText('')
        setDesktopPopover('none')
        showToast(
          isPhone
            ? '已拉取手机剪贴板'
            : isIsolatedScreen
              ? '已拉取隔离屏剪贴板'
              : '已拉取远端剪贴板',
        )
      } else {
        setClipboardPulledText(text)
        setDesktopPopover('clipboard')
        showToast('已读取远端内容，请在下方手动复制')
      }
    } catch (err) {
      showToast(err instanceof Error ? err.message : '拉取剪贴板失败')
    }
  }

  const handleToggleTakeover = useCallback(
    async (reasonLabel: string) => {
      const nextMode = isHumanTakeover ? 'resume_agent' : 'human_takeover'
      const reason = isHumanTakeover ? '' : reasonLabel
      stageRef.current?.sendControl(nextMode, undefined, reason)
      try {
        const res = await invokeDeviceAction('device.control', {
          mode: nextMode,
          ...(reason ? { reason } : {}),
        })
        const nextCs = (res as { controlState?: DesktopControlState | null }).controlState
        if (nextCs && typeof nextCs === 'object') {
          setControlState(nextCs)
        }
      } catch {
        // WS control frame already sent above.
      }
      showToast(
        isHumanTakeover ? '已交还给 AI Agent 继续操控' : '已人工接管（AI 操作已暂停）',
      )
    },
    [invokeDeviceAction, isHumanTakeover, showToast],
  )

  // Hydrate initial takeover state for phones & Mesh devices on mount and poll lightly while open.
  useEffect(() => {
    if (!resolvedAsset || resolvedAsset.source === 'control_session') return
    let cancelled = false
    const syncState = async () => {
      try {
        const res = await invokeDeviceAction('device.control', { mode: 'status' })
        if (cancelled) return
        const nextCs = (res as { controlState?: DesktopControlState | null }).controlState
        if (nextCs && typeof nextCs === 'object') {
          setControlState(nextCs)
        }
      } catch {
        // Ignore on older servers.
      }
    }
    void syncState()
    const timer = window.setInterval(() => void syncState(), 4_000)
    return () => {
      cancelled = true
      window.clearInterval(timer)
    }
  }, [invokeDeviceAction, resolvedAsset])

  const sendPhoneControl = useCallback(
    (action: string) => {
      if (!resolvedAsset) return
      const isNamedKey =
        action === 'back' ||
        action === 'home' ||
        action === 'recents' ||
        action === 'volume_up' ||
        action === 'volume_down' ||
        action === 'power'
      const payload: Record<string, unknown> = isNamedKey
        ? {
            operation: 'key',
            key: action,
            ...(target.displayId > 0 ? { displayId: target.displayId } : {}),
          }
        : {
            operation: action,
            ...(target.displayId > 0 ? { displayId: target.displayId } : {}),
          }
      const sent = stageRef.current?.sendInput(payload) ?? false
      if (!sent) {
        void invokeDeviceAction('ui.action', payload).catch((err) => {
          showToast(err instanceof Error ? err.message : `指令 ${action} 发送失败`)
        })
      }
      if (action === 'volume_up') showToast('音量 +')
      else if (action === 'volume_down') showToast('音量 −')
      else if (action === 'rotate') showToast('已切换屏幕方向')
      else if (action === 'notifications') showToast('已下拉通知栏')
      else if (action === 'quick_settings') showToast('已打开控制中心')
      else if (action === 'power') showToast('已触发电源键')
    },
    [invokeDeviceAction, resolvedAsset, showToast, target.displayId],
  )

  const handleTogglePhoneScreenOff = useCallback(() => {
    const next = !phoneScreenOff
    setPhoneScreenOff(next)
    const payload: Record<string, unknown> = { operation: next ? 'screen_off' : 'screen_on' }
    const sent = stageRef.current?.sendInput(payload) ?? false
    if (!sent) {
      void invokeDeviceAction('ui.action', payload).catch(() => undefined)
    }
    showToast(next ? '已请求手机物理息屏（后台保持控机）' : '已点亮手机物理屏')
  }, [invokeDeviceAction, phoneScreenOff, showToast])

  const sendPhoneImeText = useCallback(
    (text: string) => {
      if (!text || !resolvedAsset) return
      stageRef.current?.sendInput({
        operation: 'type',
        text,
        submit: false,
        ...(target.displayId > 0 ? { displayId: target.displayId } : {}),
      })
    },
    [resolvedAsset, target.displayId],
  )

  const submitPhoneIme = useCallback(() => {
    const text = phoneImeText.trim()
    if (!text) return
    stageRef.current?.sendInput({
      operation: 'type',
      text,
      submit: true,
      ...(target.displayId > 0 ? { displayId: target.displayId } : {}),
    })
    setPhoneImeText('')
    showToast('已发送到手机')
  }, [phoneImeText, showToast, target.displayId])

  const togglePhoneWorkbenchTab = useCallback(
    (tab: PhoneWorkbenchTab) => {
      if (phoneWorkbenchOpen && phoneWorkbenchTab === tab) {
        setPhoneWorkbenchOpen(false)
      } else {
        setPhoneWorkbenchTab(tab)
        setPhoneWorkbenchOpen(true)
      }
    },
    [phoneWorkbenchOpen, phoneWorkbenchTab],
  )

  const handleToggleFullscreen = useCallback(() => {
    if (document.fullscreenElement) {
      document.exitFullscreen().catch(() => {})
    } else {
      rootRef.current?.requestFullscreen?.().catch(() => {})
    }
  }, [])

  const openDisplayWindow = useCallback(
    async (dispName: string) => {
      if (!resolvedAsset) return
      const shortDisp = dispName.replace(/^\\\\\.\\/, '')
      if (isDesktopNative) {
        const ok = await openNativeRemoteControlWindow({
          assetId: resolvedAsset.id,
          title: displayTitle,
          isPhone: false,
          platform: resolvedAsset.host_platform ?? target.platform ?? undefined,
          source: resolvedAsset.source,
          display: dispName,
        })
        if (ok) {
          showToast(`已在新窗口打开 ${shortDisp}`)
          return
        }
      }
      const sp = new URLSearchParams()
      sp.set('remote_window', '1')
      sp.set('assetId', resolvedAsset.id)
      sp.set('name', displayTitle)
      sp.set('isPhone', '0')
      if (resolvedAsset.host_platform) sp.set('platform', resolvedAsset.host_platform)
      sp.set('source', resolvedAsset.source ?? 'control')
      sp.set('display', dispName)
      window.open(
        `${window.location.origin}${window.location.pathname}?${sp.toString()}`,
        '_blank',
        'noopener,noreferrer,width=1280,height=780',
      )
      showToast(`已在新窗口打开 ${shortDisp}`)
    },
    [displayTitle, isDesktopNative, resolvedAsset, showToast, target.platform],
  )

  const refreshVirtualDisplayStatus = useCallback(async () => {
    if (!resolvedAsset || isPhone) return
    setVirtualLoading(true)
    try {
      const res = await invokeDeviceAction('display.virtual.status', {})
      const vdRaw = (res as { virtualDisplay?: Partial<HostVirtualDisplayStatus> }).virtualDisplay
      const nextDisplays = (res as { displays?: DesktopDisplayInfo[] }).displays
      if (Array.isArray(nextDisplays)) {
        setDisplays(nextDisplays)
      }
      if (vdRaw && typeof vdRaw === 'object') {
        const normalized: HostVirtualDisplayStatus = {
          supported: Boolean(vdRaw.supported),
          driverName: vdRaw.driverName,
          driverInstalled: vdRaw.driverInstalled,
          driverReady: vdRaw.driverReady,
          needsAclRepair: vdRaw.needsAclRepair,
          bundled: vdRaw.bundled,
          detail: vdRaw.detail,
          mode:
            vdRaw.mode === 'extend' || vdRaw.mode === 'exclusive' || vdRaw.mode === 'off'
              ? vdRaw.mode
              : 'off',
          count: typeof vdRaw.count === 'number' ? vdRaw.count : 0,
          active: Boolean(vdRaw.active),
          assignedDisplays: Array.isArray(vdRaw.assignedDisplays) ? vdRaw.assignedDisplays : [],
          virtualDisplays: Array.isArray(vdRaw.virtualDisplays) ? vdRaw.virtualDisplays : [],
        }
        setVirtualStatus(normalized)
        if (normalized.active && normalized.mode !== 'off') {
          setVirtualDraftMode(normalized.mode)
          if (normalized.count >= 1 && normalized.count <= 4) {
            setVirtualDraftCount(normalized.count)
          }
        }
      }
    } catch (err) {
      showToast(err instanceof Error ? err.message : '读取虚拟屏状态失败')
    } finally {
      setVirtualLoading(false)
    }
  }, [invokeDeviceAction, isPhone, resolvedAsset, showToast])

  const refreshShuttleWindows = useCallback(async () => {
    if (!resolvedAsset || isPhone) return
    try {
      const res = await invokeDeviceAction('desktop.windows', {})
      const rawWins = (res as { windows?: unknown }).windows
      const multiSeat = Boolean((res as { multiSeatAi?: unknown }).multiSeatAi)
      setShuttleMultiSeatAi(multiSeat)
      if (Array.isArray(rawWins)) {
        const parsed: DesktopShuttleWindow[] = rawWins
          .filter((item): item is Record<string, unknown> => Boolean(item && typeof item === 'object'))
          .map((item) => ({
            id: Number(item.id ?? 0),
            title: typeof item.title === 'string' ? item.title : '',
            appId: typeof item.appId === 'string' ? item.appId : '',
            output: typeof item.output === 'string' ? item.output : null,
            onVirtual: Boolean(item.onVirtual),
            isFocused: Boolean(item.isFocused),
          }))
          .filter((w) => w.id > 0)
        setShuttleWindows(parsed)
      }
    } catch {
      setShuttleWindows([])
    }
  }, [invokeDeviceAction, isPhone, resolvedAsset])

  const handleShuttleWindow = useCallback(
    async (win: DesktopShuttleWindow, targetDest: 'virtual' | 'main') => {
      if (!resolvedAsset || isPhone) return
      setShuttleBusyId(win.id)
      try {
        const res = await invokeDeviceAction('desktop.window.shuttle', {
          id: win.id,
          target: targetDest,
          noFocus: targetDest === 'virtual',
        })
        const out =
          typeof (res as { targetOutput?: unknown }).targetOutput === 'string'
            ? String((res as { targetOutput?: string }).targetOutput)
            : targetDest === 'virtual'
              ? '虚拟屏'
              : '主屏'
        const label = win.title || win.appId || `#${win.id}`
        showToast(
          targetDest === 'virtual'
            ? `已将「${label}」甩到虚拟屏 (${out})`
            : `已将「${label}」拉回主屏 (${out})`,
        )
        await Promise.all([refreshShuttleWindows(), refreshVirtualDisplayStatus()])
      } catch (err) {
        showToast(err instanceof Error ? err.message : '窗口穿梭失败')
      } finally {
        setShuttleBusyId(null)
      }
    },
    [invokeDeviceAction, isPhone, refreshShuttleWindows, refreshVirtualDisplayStatus, resolvedAsset, showToast],
  )

  useEffect(() => {
    if (!isPhone && desktopPopover === 'virtual') {
      void refreshVirtualDisplayStatus()
      void refreshShuttleWindows()
    }
  }, [desktopPopover, isPhone, refreshShuttleWindows, refreshVirtualDisplayStatus])

  const handleApplyVirtualDisplays = useCallback(
    async (mode: VirtualDisplayMode, openMultiWindows: boolean) => {
      if (!resolvedAsset || isPhone) return
      setVirtualApplying(true)
      try {
        const local = getLocalScreenResolution()
        const targetRes =
          virtualDraftRes === '4k'
            ? { width: 3840, height: 2160, scalePercent: selectedScalePercent ?? 150 }
            : virtualDraftRes === '2k'
              ? { width: 2560, height: 1440, scalePercent: selectedScalePercent ?? 125 }
              : virtualDraftRes === '1080p'
                ? { width: 1920, height: 1080, scalePercent: selectedScalePercent ?? 100 }
                : {
                    width: local.width,
                    height: local.height,
                    scalePercent: selectedScalePercent ?? local.scalePercent,
                  }

        const params: Record<string, unknown> =
          mode === 'off'
            ? { mode: 'off' }
            : {
                mode,
                count: virtualDraftCount,
                width: targetRes.width,
                height: targetRes.height,
                scale_percent: targetRes.scalePercent,
              }

        const res = await invokeDeviceAction('display.virtual.apply', params)
        const vdRaw = (res as { virtualDisplay?: Partial<HostVirtualDisplayStatus> }).virtualDisplay
        const nextDisplays = (res as { displays?: DesktopDisplayInfo[] }).displays
        if (Array.isArray(nextDisplays)) {
          setDisplays(nextDisplays)
        }
        const createdVirtuals = Array.isArray(vdRaw?.virtualDisplays)
          ? vdRaw.virtualDisplays
          : Array.isArray(nextDisplays)
            ? nextDisplays.filter((d) => d.is_virtual).map((d) => d.name)
            : []

        if (vdRaw && typeof vdRaw === 'object') {
          setVirtualStatus({
            supported: Boolean(vdRaw.supported),
            driverName: vdRaw.driverName,
            driverInstalled: vdRaw.driverInstalled,
            driverReady: vdRaw.driverReady,
            needsAclRepair: vdRaw.needsAclRepair,
            bundled: vdRaw.bundled,
            detail: vdRaw.detail,
            mode:
              vdRaw.mode === 'extend' || vdRaw.mode === 'exclusive' || vdRaw.mode === 'off'
                ? vdRaw.mode
                : mode,
            count:
              typeof vdRaw.count === 'number'
                ? vdRaw.count
                : mode === 'off'
                  ? 0
                  : virtualDraftCount,
            active: Boolean(vdRaw.active),
            assignedDisplays: Array.isArray(vdRaw.assignedDisplays) ? vdRaw.assignedDisplays : [],
            virtualDisplays: createdVirtuals,
          })
        }

        setDesktopPopover('none')

        if (mode === 'off') {
          setTarget((prev) => ({ ...prev, display: 'auto' }))
          window.setTimeout(() => stageRef.current?.reconnect(), 180)
          showToast('已关闭虚拟屏并恢复物理显示器')
          return
        }

        if (createdVirtuals.length > 0) {
          const primaryVirt = createdVirtuals[0]
          setTarget((prev) => ({ ...prev, display: primaryVirt }))
          if (openMultiWindows) {
            const extraTargets =
              createdVirtuals.length > 1
                ? createdVirtuals.slice(1)
                : (Array.isArray(nextDisplays) ? nextDisplays : [])
                    .filter((d) => d.name.toLowerCase() !== primaryVirt.toLowerCase())
                    .map((d) => d.name)
            for (const extraDisp of extraTargets) {
              await openDisplayWindow(extraDisp)
            }
            if (extraTargets.length > 0) {
              showToast(
                `已启用 ${createdVirtuals.length} 块虚拟屏（${targetRes.width}×${targetRes.height}）并在独立窗口展开`,
              )
              return
            }
          }
          showToast(
            `已启用 ${createdVirtuals.length} 块${mode === 'exclusive' ? '独占' : '扩展'}虚拟屏（${targetRes.width}×${targetRes.height}）`,
          )
        } else {
          window.setTimeout(() => stageRef.current?.reconnect(), 180)
          showToast('虚拟屏配置已应用')
        }
      } catch (err) {
        showToast(err instanceof Error ? err.message : '应用虚拟屏失败')
      } finally {
        setVirtualApplying(false)
      }
    },
    [
      invokeDeviceAction,
      isPhone,
      openDisplayWindow,
      resolvedAsset,
      selectedScalePercent,
      showToast,
      virtualDraftCount,
      virtualDraftRes,
    ],
  )

  const handleOpenAllOtherDisplays = useCallback(async () => {
    if (!displays.length) return
    const currentName =
      typeof meta?.display === 'string' && meta.display.trim()
        ? meta.display.trim()
        : target.display !== 'auto'
          ? target.display
          : displays.find((d) => d.primary)?.name ?? displays[0]?.name ?? ''
    const others = displays.filter((d) => d.name.toLowerCase() !== currentName.toLowerCase())
    if (others.length === 0) {
      showToast('当前仅有 1 块显示器，可先在「虚拟屏」创建多块虚拟屏')
      return
    }
    for (const d of others) {
      await openDisplayWindow(d.name)
    }
  }, [displays, meta?.display, openDisplayWindow, showToast, target.display])

  const handleRequestPhoneProjection = useCallback(async () => {
    if (!resolvedAsset || !isPhone || projectionRequesting) return
    setProjectionRequesting(true)
    try {
      const res = await invokeDeviceAction('screen.projection.request', {})
      const msg =
        typeof res.message === 'string' && res.message.trim()
          ? res.message.trim()
          : '已在手机发起投屏授权，请在手机点击「立即开始」'
      showToast(msg)
    } catch (err) {
      showToast(err instanceof Error ? err.message : '发起流畅投屏授权失败')
    } finally {
      setProjectionRequesting(false)
    }
  }, [invokeDeviceAction, isPhone, projectionRequesting, resolvedAsset, showToast])

  const handleStopPhoneProjection = useCallback(async () => {
    if (!resolvedAsset || !isPhone) return
    try {
      await invokeDeviceAction('screen.projection.stop', {})
      showToast('已停止手机流畅投屏授权')
    } catch (err) {
      showToast(err instanceof Error ? err.message : '停止投屏授权失败')
    }
  }, [invokeDeviceAction, isPhone, resolvedAsset, showToast])

  // ═══════════════════════════════════════════════════════════════════════════
  // PHONE STUDIO WINDOW (Frameless Transparent Floating Mode + Two-Section Right Rail)
  // ═══════════════════════════════════════════════════════════════════════════
  if (isPhone) {
    const isLandscape = phoneFrameSize?.isLandscape ?? remoteDims.w > remoteDims.h
    const railBtnCls = 'flex h-8 w-8 shrink-0 items-center justify-center rounded-xl transition active:scale-95'
    const screenStyle = phoneFrameSize
      ? { width: `${phoneFrameSize.width}px`, height: `${phoneFrameSize.height}px` }
      : {
          aspectRatio: `${remoteDims.w} / ${remoteDims.h}`,
          height: '100%',
          maxHeight: '100%',
          maxWidth: '100%',
        }
    const railMaxHeightStyle = phoneFrameSize
      ? { maxHeight: `${phoneFrameSize.height}px` }
      : { maxHeight: '100%' }
    const phoneTelemetry = formatTelemetryPill(stats, meta?.codec)
    const floatingFpsText =
      streamStatus !== 'live' ? '…' : stats.fps === 0 ? '静' : `${stats.fps}`
    const floatingTelemetryTitle = `${displayTitle}${
      target.displayId > 0 ? ` · 虚拟屏 #${target.displayId}` : ''
    }${
      streamStatus === 'live'
        ? ` · ${remoteDims.w}×${remoteDims.h} · ${phoneTelemetry.fpsDisplay}${
            phoneTelemetry.bitrateDisplay ? ` · ${phoneTelemetry.bitrateDisplay}` : ''
          } · ${phoneTelemetry.backendLabel}`
        : ''
    } · 按住拖动移动悬浮窗`

    return (
      <div
        ref={rootRef}
        data-tauri-drag-region={isFloatingPhone ? 'deep' : undefined}
        className={`flex h-screen w-screen flex-col overflow-hidden text-slate-100 select-none ${
          isFloatingPhone ? 'bg-transparent' : 'bg-[#070a11]'
        }`}
      >
        {/* Browser-only Studio Header (omitted in native floating Phone mode for true borderless chassis) */}
        {!isFloatingPhone && (
          <header className="relative z-30 flex h-11 shrink-0 items-center justify-between gap-2 border-b border-white/[0.08] bg-[#0b101b]/95 px-3 backdrop-blur-xl">
            <div className="flex min-w-0 items-center gap-2">
              <span className="flex h-6 w-6 shrink-0 items-center justify-center rounded-lg bg-sky-500/15 text-sky-400 ring-1 ring-sky-400/25">
                <Smartphone className="h-3.5 w-3.5" />
              </span>
              <span
                className={`h-2 w-2 shrink-0 rounded-full ${
                  streamStatus === 'live'
                    ? 'bg-emerald-400 shadow-[0_0_8px_rgba(52,211,153,0.85)]'
                    : streamStatus === 'connecting'
                      ? 'animate-pulse bg-amber-400'
                      : 'bg-red-500'
                }`}
              />
              <span className="truncate text-xs font-semibold tracking-tight text-white">
                {displayTitle}
              </span>
              {target.displayId > 0 && (
                <span className="shrink-0 rounded-md border border-sky-400/30 bg-sky-500/15 px-1.5 py-0.5 font-mono text-[10px] text-sky-200">
                  虚拟屏 #{target.displayId}
                </span>
              )}
              {streamStatus === 'live' && (
                <span
                  title={`编码: ${meta?.source || meta?.codec || 'h264'} · 解码: ${phoneTelemetry.backendLabel}`}
                  className={`inline-flex shrink-0 items-center gap-1.5 rounded-full border px-2 py-0.5 font-mono text-[10px] ${phoneTelemetry.toneClass}`}
                >
                  <span className="hidden sm:inline">
                    {remoteDims.w}×{remoteDims.h} ·
                  </span>
                  <span className="font-semibold">{phoneTelemetry.fpsDisplay}</span>
                  {(phoneTelemetry.pathLabel || phoneTelemetry.rttDisplay) && (
                    <span className={`hidden sm:inline ${phoneTelemetry.rttToneClass}`}>
                      · {phoneTelemetry.pathLabel}
                      {phoneTelemetry.pathLabel && phoneTelemetry.rttDisplay ? ' ' : ''}
                      {phoneTelemetry.rttDisplay}
                    </span>
                  )}
                  {phoneTelemetry.bitrateDisplay && (
                    <span className="hidden opacity-85 sm:inline">
                      · {phoneTelemetry.bitrateDisplay}
                    </span>
                  )}
                  <span className="hidden rounded bg-white/10 px-1 text-[9px] text-white/90 uppercase md:inline">
                    {phoneTelemetry.backendLabel}
                  </span>
                </span>
              )}
            </div>

            <div className="flex shrink-0 items-center gap-1.5">
              <button
                type="button"
                data-clipboard-trigger="true"
                onClick={() => setDesktopPopover((p) => (p === 'clipboard' ? 'none' : 'clipboard'))}
                className={`inline-flex h-7 items-center gap-1 rounded-lg border px-2 text-[11px] font-medium transition ${
                  desktopPopover === 'clipboard'
                    ? 'border-sky-400/45 bg-sky-500/20 text-sky-200'
                    : 'border-white/10 bg-white/[0.04] text-slate-200 hover:bg-white/10'
                }`}
                title={
                  autoClipboardActive
                    ? '双向剪贴板已开启自动共享（本机 ↔ 手机 Ctrl+C / Ctrl+V 互通）'
                    : '双向剪贴板同步（本机 ↔ 手机）'
                }
              >
                <Clipboard className="h-3.5 w-3.5" />
                <span className="hidden sm:inline">剪贴板</span>
                {autoClipboardActive && (
                  <span
                    className="h-1.5 w-1.5 rounded-full bg-emerald-400 shadow-[0_0_6px_rgba(52,211,153,0.85)]"
                    aria-hidden="true"
                  />
                )}
              </button>

              <button
                type="button"
                onClick={() => setPhoneWorkbenchOpen((v) => !v)}
                className={`inline-flex h-7 items-center gap-1.5 rounded-lg border px-2.5 text-[11px] font-medium transition ${
                  phoneWorkbenchOpen
                    ? 'border-sky-400/45 bg-sky-500/20 text-sky-200'
                    : 'border-white/10 bg-white/[0.04] text-slate-200 hover:bg-white/10'
                }`}
                title={phoneWorkbenchOpen ? '收起左侧工作台' : '展开应用与控制工作台'}
              >
                {phoneWorkbenchOpen ? (
                  <PanelRightClose className="h-3.5 w-3.5" />
                ) : (
                  <PanelRight className="h-3.5 w-3.5" />
                )}
                <span className="hidden sm:inline">工作台</span>
              </button>

              <button
                type="button"
                onClick={() => {
                  if (streamStatus === 'live') {
                    stageRef.current?.requestKeyframe()
                  } else {
                    stageRef.current?.reconnect()
                  }
                }}
                className="inline-flex h-7 w-7 items-center justify-center rounded-lg border border-white/10 bg-white/[0.04] text-slate-300 transition hover:bg-white/10 hover:text-white"
                title="刷新画面帧 / 重连"
              >
                <RefreshCw className="h-3.5 w-3.5" />
              </button>

              <button
                type="button"
                onClick={handleToggleFullscreen}
                className="inline-flex h-7 w-7 items-center justify-center rounded-lg border border-white/10 bg-white/[0.04] text-slate-300 transition hover:bg-white/10 hover:text-white"
                title={isFullscreen ? '退出全屏' : '全屏'}
              >
                {isFullscreen ? (
                  <Minimize2 className="h-3.5 w-3.5" />
                ) : (
                  <Maximize2 className="h-3.5 w-3.5" />
                )}
              </button>
            </div>
          </header>
        )}

        {/* Main Phone Studio Workspace (left-docked flush workbench + borderless phone + collapsible right rail) */}
        <div
          className={`relative flex min-h-0 flex-1 overflow-hidden ${
            isFloatingPhone ? 'items-center gap-1.5 p-1.5' : ''
          }`}
        >
          {resolvedAsset && (
            <AndroidPhoneWorkbench
              open={phoneWorkbenchOpen}
              activeTab={phoneWorkbenchTab}
              onTabChange={setPhoneWorkbenchTab}
              onClose={() => setPhoneWorkbenchOpen(false)}
              asset={resolvedAsset}
              activeDisplayId={target.displayId}
              onSelectDisplayId={(did) => setTarget((prev) => ({ ...prev, displayId: did }))}
              status={streamStatus}
              screenOff={phoneScreenOff}
              onToggleScreenOff={handleTogglePhoneScreenOff}
              onSendPhoneControl={sendPhoneControl}
              onSendImeCommit={sendPhoneImeText}
              liveFps={liveFps}
              onSetLiveFps={(fps) => {
                setLiveFps(fps)
                showToast(`已切换目标帧率 ${fps} FPS`)
              }}
              liveBitrateMbps={liveBitrateMbps}
              onSetLiveBitrate={(mbps) => {
                setLiveBitrateMbps(mbps)
                showToast(`已调整码率上限 ${mbps} Mbps`)
              }}
              fitMode={fitMode}
              onSelectFitMode={setFitMode}
              activeBackend={stats.backend}
              streamSource={meta?.source || ''}
              projectionRequesting={projectionRequesting}
              onRequestProjection={() => void handleRequestPhoneProjection()}
              onStopProjection={() => void handleStopPhoneProjection()}
              onRefreshIdr={() => {
                stageRef.current?.requestKeyframe()
                showToast('已请求刷新关键帧')
              }}
              onResetInputs={() => {
                stageRef.current?.resetInputs()
                showToast('已重置触控状态')
              }}
              onReconnect={() => stageRef.current?.reconnect()}
              onNotice={showToast}
              floating={isFloatingPhone}
              floatingHeightPx={phoneFrameSize?.height}
            />
          )}

          <div
            className={`relative flex h-full min-w-0 flex-1 flex-col items-center justify-center overflow-hidden ${
              isFloatingPhone ? '' : 'px-3 py-3 sm:px-5 sm:py-3.5'
            }`}
          >
            {/* Ambient studio backdrop (web browser mode only) */}
            {!isFloatingPhone && (
              <>
                <div
                  className="pointer-events-none absolute inset-0 opacity-45"
                  style={{
                    backgroundImage:
                      'radial-gradient(rgba(148, 163, 184, 0.14) 1px, transparent 1px)',
                    backgroundSize: '22px 22px',
                  }}
                />
                <div
                  className="pointer-events-none absolute top-1/2 left-1/2 h-[520px] w-[520px] -translate-x-1/2 -translate-y-1/2 rounded-full opacity-35 blur-3xl"
                  style={{
                    background:
                      'radial-gradient(circle, rgba(56, 189, 248, 0.24) 0%, rgba(59, 130, 246, 0.08) 45%, transparent 72%)',
                  }}
                />
              </>
            )}

            {/* Borderless Rounded Phone Screen + Collapsible Rounded Two-Section Right Rail */}
            <div
              ref={phoneAreaRef}
              className={`relative z-10 flex min-h-0 w-full flex-1 items-center ${
                isFloatingPhone ? 'justify-start' : 'justify-center'
              }`}
            >
              <div
                className={`flex max-h-full items-center ${
                  sideRailOpen ? 'gap-2' : 'gap-1'
                }`}
              >
                <div
                  data-tauri-drag-region="false"
                  data-no-drag="true"
                  style={{
                    ...screenStyle,
                    clipPath: isLandscape ? 'inset(0 round 18px)' : 'inset(0 round 24px)',
                    transform: 'translateZ(0)',
                  }}
                  className={`relative flex cursor-default overflow-hidden transition-[border-radius] duration-200 ${
                    streamStatus === 'live' ? 'bg-transparent' : 'bg-[#0d111a]'
                  } ${isLandscape ? 'rounded-[18px]' : 'rounded-[24px]'} ${
                    isFloatingPhone
                      ? 'ring-1 ring-white/15 ring-inset'
                      : 'shadow-[0_24px_64px_-16px_rgba(0,0,0,0.88)] ring-1 ring-white/15'
                  }`}
                >
                  {/* Unobtrusive Top-Center Notch Drag Pill (zero black border, sits between clock & status icons) */}
                  {isFloatingPhone && (
                    <div
                      data-tauri-drag-region="deep"
                      title={`${displayTitle} · 按住拖动移动悬浮窗`}
                      className="group/drag absolute top-0 left-1/2 z-20 flex h-5 w-24 -translate-x-1/2 cursor-grab items-start justify-center pt-[5px] active:cursor-grabbing"
                    >
                      <div className="h-[4px] w-11 rounded-full bg-slate-900/35 ring-1 ring-white/35 backdrop-blur-sm opacity-45 transition-all group-hover/drag:w-14 group-hover/drag:bg-slate-900/65 group-hover/drag:opacity-100" />
                    </div>
                  )}

                  {resolvedAsset ? (
                    <VirtualScreenStage
                      ref={stageRef}
                      asset={resolvedAsset}
                      display={target.display}
                      displayId={target.displayId}
                      fps={liveFps}
                      quality={76}
                      bitrateMbps={liveBitrateMbps}
                      interactive={interactive}
                      active
                      compact={false}
                      fitMode={fitMode}
                      fillContainer
                      audioEnabled={remoteAudioEnabled}
                      invertScroll={invertScroll}
                      autoBitrate={autoBitrate}
                      decoderPreference={decoderPreference}
                      onMetaChange={setMeta}
                      onStatusChange={setStreamStatus}
                      onStatsChange={setStats}
                      onControlChange={(cs) => setControlState(cs)}
                      onNotice={showToast}
                      onBeforeRemotePaste={handleBeforeRemotePaste}
                      onAfterRemoteCopy={handleAfterRemoteCopy}
                      onReleaseControl={() => {
                        setInteractive(false)
                        setKeyboardGrabActive(false)
                        if (isFullscreen) setGrabReleasedInFs(true)
                        showToast('已双击 Alt 释放鼠键控制（已切为只读，点击「只读」可恢复）')
                      }}
                    />
                  ) : (
                    <div className="flex flex-1 items-center justify-center text-xs text-slate-400">
                      未指定远程控制目标设备
                    </div>
                  )}

                  {/* Floating Human / Agent Takeover Switch Pill (shown whenever AI is operating or human took over) */}
                  {(isHumanTakeover || controlState?.owner === 'agent') && (
                    <div
                      data-tauri-drag-region="false"
                      onPointerDown={(e) => e.stopPropagation()}
                      className="absolute top-6 left-1/2 z-25 -translate-x-1/2"
                    >
                      <button
                        type="button"
                        onClick={() => void handleToggleTakeover('悬浮窗人工接管')}
                        className={`inline-flex items-center gap-1.5 whitespace-nowrap rounded-full border px-2.5 py-1 text-[11px] font-medium shadow-lg backdrop-blur-md transition ${
                          isHumanTakeover
                            ? 'border-amber-400/50 bg-amber-950/90 text-amber-200 hover:bg-amber-900/95'
                            : 'border-emerald-400/45 bg-emerald-950/88 text-emerald-200 hover:bg-emerald-900/95'
                        }`}
                        title={
                          isHumanTakeover
                            ? '当前人工接管中，点击交还给 AI Agent'
                            : 'AI 正在操控手机，点击或直接触屏即可接管'
                        }
                      >
                        <Hand className="h-3 w-3 shrink-0" />
                        <span>
                          {isHumanTakeover
                            ? '人工接管中 · 交还 AI'
                            : `AI 操控中${controlState?.last_ai_action ? ` (${controlState.last_ai_action})` : ''} · 点击接管`}
                        </span>
                      </button>
                    </div>
                  )}

                  {/* Floating Quick Chinese IME Overlay (triggered from right rail Keyboard icon, zero resting height) */}
                  {phoneImeOpen && (
                    <form
                      data-tauri-drag-region="false"
                      onPointerDown={(e) => e.stopPropagation()}
                      onSubmit={(e) => {
                        e.preventDefault()
                        submitPhoneIme()
                      }}
                      className="absolute right-2 bottom-2 left-2 z-30 flex items-center gap-1.5 rounded-2xl border border-sky-400/35 bg-[#0d1320]/95 p-1.5 shadow-2xl backdrop-blur-xl"
                    >
                      <input
                        value={phoneImeText}
                        onChange={(e) => setPhoneImeText(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === 'Escape') {
                            e.preventDefault()
                            setPhoneImeOpen(false)
                          }
                        }}
                        placeholder="输入中文或文本，回车发送…"
                        autoFocus
                        className="h-8 min-w-0 flex-1 rounded-xl border border-white/10 bg-black/45 px-2.5 text-xs text-white placeholder:text-slate-500 outline-none focus:border-sky-400/60"
                      />
                      <button
                        type="submit"
                        disabled={!phoneImeText.trim()}
                        className="inline-flex h-8 shrink-0 items-center gap-1 rounded-xl bg-sky-600 px-2.5 text-[11px] font-medium text-white transition hover:bg-sky-500 disabled:opacity-40"
                      >
                        <Send className="h-3 w-3" />
                      </button>
                      <button
                        type="button"
                        onClick={() => setPhoneImeOpen(false)}
                        className="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-xl text-slate-400 hover:bg-white/10 hover:text-white"
                        title="关闭输入框"
                      >
                        <X className="h-3.5 w-3.5" />
                      </button>
                    </form>
                  )}

                  {toast && (
                    <div className="pointer-events-none absolute bottom-2.5 left-1/2 z-30 -translate-x-1/2 whitespace-nowrap rounded-full border border-white/15 bg-[#0c1220]/92 px-3 py-1 text-[11px] text-slate-100 shadow-lg backdrop-blur-md">
                      {toast}
                    </div>
                  )}

                  {desktopPopover === 'clipboard' && (
                    <div
                      data-tauri-drag-region="false"
                      data-no-drag="true"
                      onPointerDown={(e) => e.stopPropagation()}
                      className="absolute top-8 right-2 left-2 z-40 mx-auto max-w-[268px] rounded-xl border border-white/12 bg-[#0d1320]/96 p-2 text-xs text-slate-200 shadow-2xl backdrop-blur-xl"
                    >
                      <div className="mb-1.5 flex items-center justify-between gap-2 rounded-lg border border-white/10 bg-white/[0.04] px-2.5 py-2">
                        <div className="min-w-0">
                          <div className="flex items-center gap-1.5 font-medium text-white">
                            <span>自动共享剪贴板</span>
                            <span
                              className={`rounded px-1 py-0.2 text-[9px] font-medium ${
                                autoClipboardSync
                                  ? 'bg-emerald-500/20 text-emerald-300'
                                  : 'bg-slate-600/30 text-slate-400'
                              }`}
                            >
                              {autoClipboardSync ? '已开启' : '已暂停'}
                            </span>
                          </div>
                          <div className="mt-0.5 text-[10px] text-slate-400">
                            本机 ↔ 手机 Ctrl+C/V 自动互通
                          </div>
                          {clipboardSyncStatus && autoClipboardSync && (
                            <div className="mt-0.5 text-[9.5px] text-emerald-300/85">
                              最近自动同步：
                              {clipboardSyncStatus.direction === 'push'
                                ? '本机 → 手机'
                                : '手机 → 本机'}
                            </div>
                          )}
                        </div>
                        <button
                          type="button"
                          role="switch"
                          aria-checked={autoClipboardSync}
                          data-auto-clipboard-toggle="true"
                          onClick={() => {
                            setAutoClipboardSync((prev) => {
                              const next = !prev
                              showToast(
                                next ? '已开启自动双向剪贴板共享' : '已关闭自动剪贴板共享',
                              )
                              return next
                            })
                          }}
                          className={`relative inline-flex h-5 w-9 shrink-0 items-center rounded-full transition-colors ${
                            autoClipboardSync ? 'bg-emerald-500/80' : 'bg-white/15'
                          }`}
                        >
                          <span
                            className={`inline-block h-3.5 w-3.5 rounded-full bg-white shadow transition-transform ${
                              autoClipboardSync ? 'translate-x-[18px]' : 'translate-x-[3px]'
                            }`}
                          />
                        </button>
                      </div>
                      <button
                        type="button"
                        onClick={() => void handlePushClipboard()}
                        className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left transition-colors hover:bg-white/10"
                      >
                        <ClipboardPaste size={14} className="shrink-0 text-sky-400" />
                        <div>
                          <div className="font-medium text-white">立即推送到手机</div>
                          <div className="text-[10px] text-slate-400">本机 → 手机剪贴板</div>
                        </div>
                      </button>
                      <button
                        type="button"
                        onClick={() => void handlePullClipboard()}
                        className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left transition-colors hover:bg-white/10"
                      >
                        <ClipboardCopy size={14} className="shrink-0 text-emerald-400" />
                        <div>
                          <div className="font-medium text-white">立即拉取手机剪贴板</div>
                          <div className="text-[10px] text-slate-400">手机 → 本机剪贴板</div>
                        </div>
                      </button>
                    </div>
                  )}
                </div>

                {/* Collapsible Right Control Rail: Whisper-thin Edge Pill when collapsed, Two-Section Rounded Rail when summoned */}
                {!sideRailOpen ? (
                  <button
                    type="button"
                    onClick={() => setSideRailOpen(true)}
                    title={`呼出侧边控制栏 · ${displayTitle}${
                      streamStatus === 'live' ? ` · ${phoneTelemetry.fpsDisplay}` : ''
                    }`}
                    className="flex h-16 w-[18px] shrink-0 flex-col items-center justify-center gap-1.5 rounded-full border border-white/18 bg-[#0d1320]/75 text-slate-300/85 backdrop-blur-xl transition-all hover:w-[20px] hover:border-white/30 hover:bg-[#0d1320]/95 hover:text-white"
                  >
                    <span
                      className={`h-1.5 w-1.5 shrink-0 rounded-full ${
                        streamStatus === 'live'
                          ? stats.fps > 0 && stats.fps < 24
                            ? 'bg-amber-400'
                            : 'bg-emerald-400 shadow-[0_0_6px_rgba(52,211,153,0.85)]'
                          : streamStatus === 'connecting'
                            ? 'animate-pulse bg-amber-400'
                            : 'bg-red-500'
                      }`}
                    />
                    <ChevronLeft className="h-3.5 w-3.5" />
                  </button>
                ) : (
                  <div
                    style={railMaxHeightStyle}
                    className="flex w-[44px] shrink-0 flex-col items-center overflow-hidden rounded-2xl border border-white/15 bg-[#0d1320]/92 py-1 text-slate-300 backdrop-blur-xl"
                  >
                    {/* SECTION 1: Fixed Top Controls (always visible, never scrolls away) */}
                    <div className="flex shrink-0 flex-col items-center gap-0.5 px-1">
                      {isFloatingPhone ? (
                        <>
                          <div
                            data-tauri-drag-region="deep"
                            title={floatingTelemetryTitle}
                            className="flex w-9 cursor-grab flex-col items-center justify-center gap-0.5 rounded-xl py-1.5 transition hover:bg-white/10 active:cursor-grabbing"
                          >
                            <div className="flex items-center gap-1">
                              <span
                                className={`h-1.5 w-1.5 shrink-0 rounded-full ${
                                  streamStatus === 'live'
                                    ? stats.fps > 0 && stats.fps < 24
                                      ? 'bg-amber-400'
                                      : 'bg-emerald-400 shadow-[0_0_6px_rgba(52,211,153,0.85)]'
                                    : streamStatus === 'connecting'
                                      ? 'animate-pulse bg-amber-400'
                                      : 'bg-red-500'
                                }`}
                              />
                              <span className="font-mono text-[9.5px] leading-none font-semibold text-slate-100 tabular-nums">
                                {floatingFpsText}
                              </span>
                            </div>
                            <GripHorizontal className="h-3.5 w-3.5 text-slate-300/85" />
                          </div>
                          <button
                            type="button"
                            onClick={() => {
                              setPhoneWorkbenchOpen(false)
                              setSideRailOpen(false)
                            }}
                            className={`${railBtnCls} text-slate-300 hover:bg-white/10 hover:text-white`}
                            title="收起侧边控制栏"
                          >
                            <ChevronRight className="h-4 w-4" />
                          </button>
                          <button
                            type="button"
                            onClick={handleCloseWindow}
                            className={`${railBtnCls} text-slate-300 hover:bg-rose-500/25 hover:text-rose-200`}
                            title="关闭悬浮窗"
                          >
                            <X className="h-3.5 w-3.5" />
                          </button>
                          <button
                            type="button"
                            onClick={() => void handleToggleAlwaysOnTop()}
                            className={`${railBtnCls} ${
                              alwaysOnTop
                                ? 'bg-sky-500/25 text-sky-300 ring-1 ring-sky-400/45'
                                : 'text-slate-300 hover:bg-white/10 hover:text-white'
                            }`}
                            title={alwaysOnTop ? '取消悬浮置顶' : '开启悬浮置顶'}
                          >
                            {alwaysOnTop ? (
                              <Pin className="h-3.5 w-3.5" />
                            ) : (
                              <PinOff className="h-3.5 w-3.5" />
                            )}
                          </button>
                          <button
                            type="button"
                            onClick={() => void handleToggleTakeover('侧栏人工接管')}
                            className={`${railBtnCls} ${
                              isHumanTakeover
                                ? 'bg-amber-500/25 text-amber-300 ring-1 ring-amber-400/45'
                                : controlState?.owner === 'agent'
                                  ? 'bg-emerald-500/20 text-emerald-300 ring-1 ring-emerald-400/35'
                                  : 'text-slate-300 hover:bg-white/10 hover:text-white'
                            }`}
                            title={
                              isHumanTakeover
                                ? '当前人工接管中 · 点击交还给 AI Agent'
                                : '切换为人工接管（暂停 AI 操控）'
                            }
                          >
                            <Hand className="h-3.5 w-3.5" />
                          </button>
                          <button
                            type="button"
                            onClick={handleMinimizeWindow}
                            className={`${railBtnCls} text-slate-300 hover:bg-white/10 hover:text-white`}
                            title="最小化"
                          >
                            <Minus className="h-3.5 w-3.5" />
                          </button>
                        </>
                      ) : (
                        <>
                          <button
                            type="button"
                            onClick={() => {
                              setPhoneWorkbenchOpen(false)
                              setSideRailOpen(false)
                            }}
                            className={`${railBtnCls} text-slate-300 hover:bg-white/10 hover:text-white`}
                            title="收起侧边控制栏"
                          >
                            <ChevronRight className="h-4 w-4" />
                          </button>
                          <button
                            type="button"
                            onClick={() => setPhoneWorkbenchOpen((v) => !v)}
                            className={`${railBtnCls} ${
                              phoneWorkbenchOpen
                                ? 'bg-sky-500/25 text-sky-200 ring-1 ring-sky-400/45'
                                : 'text-slate-300 hover:bg-white/10 hover:text-white'
                            }`}
                            title={phoneWorkbenchOpen ? '收起工作台' : '展开工作台'}
                          >
                            {phoneWorkbenchOpen ? (
                              <PanelRightClose className="h-3.5 w-3.5" />
                            ) : (
                              <PanelRight className="h-3.5 w-3.5" />
                            )}
                          </button>
                        </>
                      )}
                    </div>

                    <div className="my-1 h-px w-6 shrink-0 bg-white/14" />

                    {/* SECTION 2: Scrollable Phone Navigation, Tools & Hardware Controls */}
                    <div
                      data-tauri-drag-region="false"
                      className="cap-scroll flex min-h-0 w-full flex-1 flex-col items-center gap-0.5 overflow-x-hidden overflow-y-auto px-1 py-0.5"
                      title="滚轮可上下滚动查看更多功能按钮"
                    >
                      {target.displayId > 0 && (
                        <button
                          type="button"
                          onClick={() => togglePhoneWorkbenchTab('apps')}
                          className="mb-0.5 inline-flex h-6 w-8 shrink-0 items-center justify-center rounded-lg border border-sky-400/35 bg-sky-500/18 font-mono text-[10px] font-semibold text-sky-200 transition hover:bg-sky-500/30"
                          title={`当前虚拟屏 #${target.displayId} · 点击管理平行小窗`}
                        >
                          #{target.displayId}
                        </button>
                      )}

                      {/* Android Navigation Keys */}
                      <button
                        type="button"
                        data-phone-clipboard-rail="true"
                        onClick={() =>
                          setDesktopPopover((p) => (p === 'clipboard' ? 'none' : 'clipboard'))
                        }
                        className={`${railBtnCls} relative ${
                          desktopPopover === 'clipboard'
                            ? 'bg-sky-500/25 text-sky-200 ring-1 ring-sky-400/45'
                            : 'hover:bg-white/10 hover:text-white'
                        }`}
                        title={
                          autoClipboardActive
                            ? '双向剪贴板已开启自动共享（本机 ↔ 手机）'
                            : '双向剪贴板同步（本机 ↔ 手机）'
                        }
                      >
                        <Clipboard className="h-3.5 w-3.5" />
                        {autoClipboardActive && (
                          <span className="absolute top-1 right-1 h-1.5 w-1.5 rounded-full bg-emerald-400 shadow-[0_0_5px_rgba(52,211,153,0.9)]" />
                        )}
                      </button>
                      <button
                        type="button"
                        onClick={() => sendPhoneControl('back')}
                        className={`${railBtnCls} hover:bg-white/10 hover:text-white`}
                        title="返回 (右键 / Esc)"
                      >
                        <ArrowLeft className="h-4 w-4" />
                      </button>
                      <button
                        type="button"
                        onClick={() => sendPhoneControl('home')}
                        className={`${railBtnCls} hover:bg-white/10 hover:text-white`}
                        title="回到桌面"
                      >
                        <Circle className="h-3.5 w-3.5" />
                      </button>
                      <button
                        type="button"
                        onClick={() => sendPhoneControl('recents')}
                        className={`${railBtnCls} hover:bg-white/10 hover:text-white`}
                        title="多任务视图"
                      >
                        <Square className="h-3.5 w-3.5" />
                      </button>

                      <div className="my-0.5 h-px w-5 shrink-0 bg-white/10" />

                      {/* Apps / IME / Settings Workbench */}
                      <button
                        type="button"
                        onClick={() => togglePhoneWorkbenchTab('apps')}
                        className={`${railBtnCls} ${
                          phoneWorkbenchOpen && phoneWorkbenchTab === 'apps'
                            ? 'bg-sky-500/25 text-sky-200 ring-1 ring-sky-400/45'
                            : 'hover:bg-white/10 hover:text-white'
                        }`}
                        title="应用面板 · 独立小窗启动 App"
                      >
                        <Grid2x2 className="h-3.5 w-3.5" />
                      </button>
                      <button
                        type="button"
                        onClick={() => setPhoneImeOpen((v) => !v)}
                        className={`${railBtnCls} ${
                          phoneImeOpen
                            ? 'bg-sky-500/25 text-sky-200 ring-1 ring-sky-400/45'
                            : 'hover:bg-white/10 hover:text-white'
                        }`}
                        title="快捷中文/文本输入"
                      >
                        <Keyboard className="h-3.5 w-3.5" />
                      </button>
                      <button
                        type="button"
                        onClick={() => togglePhoneWorkbenchTab('settings')}
                        className={`${railBtnCls} ${
                          phoneWorkbenchOpen && phoneWorkbenchTab === 'settings'
                            ? 'bg-sky-500/25 text-sky-200 ring-1 ring-sky-400/45'
                            : 'hover:bg-white/10 hover:text-white'
                        }`}
                        title="画质、帧率与连接设置"
                      >
                        <Settings className="h-3.5 w-3.5" />
                      </button>

                      <div className="my-0.5 h-px w-5 shrink-0 bg-white/10" />

                      {/* Hardware & System Keys */}
                      <button
                        type="button"
                        onClick={() => {
                          const next = !remoteAudioEnabled
                          if (next) {
                            stageRef.current?.unlockAudio()
                          }
                          setRemoteAudioEnabled(next)
                          showToast(next ? '已开启电脑端同步声音' : '已关闭电脑端同步声音')
                        }}
                        className={`${railBtnCls} ${
                          remoteAudioEnabled
                            ? 'bg-emerald-500/25 text-emerald-300 ring-1 ring-emerald-400/50'
                            : 'hover:bg-white/10 hover:text-white'
                        }`}
                        title={
                          remoteAudioEnabled
                            ? '关闭电脑端远控声音'
                            : '开启电脑端同步播放手机声音'
                        }
                      >
                        {remoteAudioEnabled ? (
                          <Volume2 className="h-4 w-4" />
                        ) : (
                          <VolumeX className="h-4 w-4" />
                        )}
                      </button>
                      <button
                        type="button"
                        onClick={() => sendPhoneControl('volume_up')}
                        className={`${railBtnCls} hover:bg-white/10 hover:text-white`}
                        title="手机音量 +"
                      >
                        <Volume2 className="h-4 w-4" />
                      </button>
                      <button
                        type="button"
                        onClick={() => sendPhoneControl('volume_down')}
                        className={`${railBtnCls} hover:bg-white/10 hover:text-white`}
                        title="音量 −"
                      >
                        <Volume1 className="h-4 w-4" />
                      </button>
                      <button
                        type="button"
                        onClick={handleTogglePhoneScreenOff}
                        className={`${railBtnCls} ${
                          phoneScreenOff
                            ? 'bg-amber-500/25 text-amber-300 ring-1 ring-amber-400/50'
                            : 'hover:bg-white/10 hover:text-white'
                        }`}
                        title={phoneScreenOff ? '点亮手机物理屏' : '息屏省电控机'}
                      >
                        {phoneScreenOff ? (
                          <Sun className="h-4 w-4" />
                        ) : (
                          <Moon className="h-4 w-4" />
                        )}
                      </button>
                      <button
                        type="button"
                        onClick={() => sendPhoneControl('rotate')}
                        className={`${railBtnCls} hover:bg-white/10 hover:text-white`}
                        title="旋转屏幕"
                      >
                        <RotateCw className="h-4 w-4" />
                      </button>
                      <button
                        type="button"
                        onClick={() => sendPhoneControl('notifications')}
                        className={`${railBtnCls} hover:bg-white/10 hover:text-white`}
                        title="下拉通知栏"
                      >
                        <Bell className="h-4 w-4" />
                      </button>
                      <button
                        type="button"
                        onClick={() => sendPhoneControl('quick_settings')}
                        className={`${railBtnCls} hover:bg-white/10 hover:text-white`}
                        title="打开控制中心"
                      >
                        <SlidersHorizontal className="h-3.5 w-3.5" />
                      </button>
                      <button
                        type="button"
                        onClick={() => {
                          if (streamStatus === 'live') {
                            stageRef.current?.requestKeyframe()
                            showToast('已请求刷新关键帧')
                          } else {
                            stageRef.current?.reconnect()
                          }
                        }}
                        className={`${railBtnCls} hover:bg-white/10 hover:text-white`}
                        title="刷新画面帧 / 重连"
                      >
                        <RefreshCw className="h-3.5 w-3.5" />
                      </button>
                      <button
                        type="button"
                        onClick={() => sendPhoneControl('power')}
                        className={`${railBtnCls} text-rose-300/90 hover:bg-rose-500/20 hover:text-rose-200`}
                        title="电源键（锁屏 / 唤醒）"
                      >
                        <Power className="h-4 w-4" />
                      </button>
                    </div>

                    {/* Pinned Bottom Resize Corner Handle (always accessible when rail open) */}
                    {isFloatingPhone && (
                      <>
                        <div className="my-1 h-px w-6 shrink-0 bg-white/12" />
                        <div
                          data-tauri-drag-region="false"
                          onMouseDown={handleResizeSeMouseDown}
                          title="按住拖拽缩放悬浮窗尺寸"
                          className="flex h-7 w-8 shrink-0 cursor-nwse-resize items-center justify-center rounded-xl text-slate-400 transition hover:bg-white/10 hover:text-white"
                        >
                          <MoveDiagonal2 className="h-3.5 w-3.5" />
                        </div>
                      </>
                    )}
                  </div>
                )}
              </div>
            </div>
          </div>
        </div>
      </div>
    )
  }

  // ═══════════════════════════════════════════════════════════════════════════
  // DESKTOP REMOTE CONTROL WINDOW
  // ═══════════════════════════════════════════════════════════════════════════
  const handleSendDesktopText = (e: FormEvent) => {
    e.preventDefault()
    const text = textDraft.trim()
    if (!text || !resolvedAsset) return
    stageRef.current?.sendInput({ kind: 'text', text, submit: true })
    setTextDraft('')
  }

  const sendDesktopKey = (key: string, label: string, isHotkey = false) => {
    if (!interactive || !resolvedAsset) return
    stageRef.current?.sendInput({ kind: isHotkey ? 'hotkey' : 'key', key })
    setDesktopPopover('none')
    showToast(`已发送 ${label}`)
  }

  const desktopTelemetry = formatTelemetryPill(stats, meta?.codec)
  const desktopDims =
    meta && meta.screenWidth > 0 && meta.screenHeight > 0
      ? `${meta.screenWidth}×${meta.screenHeight}`
      : ''
  const hideDesktopHeader = isFullscreen || desktopMinimalFloat
  const isWindowsDirectHost =
    Boolean(resolvedAsset) &&
    (resolvedAsset?.host_platform || '').toLowerCase() === 'windows' &&
    resolvedAsset?.source !== 'control_session'
  const compactFpsText =
    stats.fps === 0 && stats.backend !== 'jpeg' && meta?.codec !== 'jpeg'
      ? '静止'
      : `${stats.fps} FPS`
  const pillHealthLevel: 'ok' | 'warn' | 'error' =
    streamStatus === 'error'
      ? 'error'
      : streamStatus === 'connecting' ||
          stats.path === 'relay' ||
          (typeof stats.rttMs === 'number' && stats.rttMs > 100)
        ? 'warn'
        : 'ok'

  const desktopHeaderContent = isCompactPip ? (
    <header
      ref={desktopHeaderRef}
      {...desktopHeaderDragHandlers}
      className="relative z-30 flex h-8 shrink-0 items-center justify-between gap-1 border-b border-white/[0.08] bg-[#0b101b]/95 px-2 text-[11px] text-slate-100 backdrop-blur-xl"
    >
      <div className="flex min-w-0 flex-1 items-center gap-1.5 overflow-hidden">
        <span
          className={`h-2 w-2 shrink-0 rounded-full ${
            isHumanTakeover
              ? 'bg-amber-400 shadow-[0_0_8px_rgba(251,191,36,0.85)]'
              : streamStatus === 'live'
                ? 'bg-emerald-400 shadow-[0_0_8px_rgba(52,211,153,0.8)]'
                : streamStatus === 'connecting'
                  ? 'bg-amber-400 animate-pulse'
                  : 'bg-red-500'
          }`}
        />
        <span className="min-w-0 truncate font-medium text-white">{displayTitle}</span>
        {!isPhone && (
          <button
            type="button"
            title={
              isIsolatedScreen
                ? `当前为常驻隔离屏（${isolatedScreenTag}，多智能体复用、不抢主屏键鼠）· 点击切换到主屏幕`
                : `当前为主屏幕 · 点击切回常驻隔离屏（${isolatedScreenTag}）`
            }
            onClick={() => {
              const nextDisp = isIsolatedScreen ? 'main' : isolatedScreenTag
              setTarget((prev) => ({ ...prev, display: nextDisp }))
              showToast(nextDisp === 'main' ? '已切到主屏幕' : `已切到常驻隔离屏 (${isolatedScreenTag})`)
            }}
            className={`shrink-0 rounded border px-1.5 py-0.5 text-[9.5px] font-medium transition-colors ${
              isIsolatedScreen
                ? 'border-emerald-400/35 bg-emerald-500/15 text-emerald-200 hover:bg-emerald-500/25'
                : 'border-cyan-400/35 bg-cyan-500/15 text-cyan-200 hover:bg-cyan-500/25'
            }`}
          >
            {isIsolatedScreen ? '隔离屏' : '主屏'}
          </button>
        )}
        {streamStatus === 'live' && stats.fps > 0 && (
          <span className="shrink-0 font-mono text-[9.5px] text-slate-400 tabular-nums">
            {stats.fps}fps
          </span>
        )}
      </div>

      <div className="flex shrink-0 items-center gap-1">
        {resolvedAsset && (
          <button
            type="button"
            title={
              isHumanTakeover
                ? '点击交还控制权给 AI（切回只读观看）'
                : '接管当前画面并开启鼠键控制'
            }
            onClick={() => {
              if (isHumanTakeover) {
                stageRef.current?.sendControl('resume_agent', undefined, '')
                setInteractive(false)
                showToast('已交还 AI（切回观看模式）')
              } else {
                setInteractive(true)
                stageRef.current?.sendControl('human_takeover', undefined, '小窗接管')
                showToast('已接管画面，可直接点击或打字')
              }
            }}
            className={`inline-flex h-6 items-center gap-1 rounded-md border px-2 text-[10.5px] font-medium transition-colors ${
              isHumanTakeover
                ? 'border-amber-400/50 bg-amber-500/25 text-amber-200 hover:bg-amber-500/35'
                : 'border-emerald-400/35 bg-emerald-500/15 text-emerald-200 hover:bg-emerald-500/25'
            }`}
          >
            <Hand size={10.5} />
            <span>{isHumanTakeover ? '交还 AI' : '接管'}</span>
          </button>
        )}

        {resolvedAsset && (
          <button
            type="button"
            title="急停：立刻中止 AI 动作并松开键鼠"
            onClick={handleEmergencyStop}
            className="inline-flex h-6 w-6 items-center justify-center rounded-md border border-red-400/40 bg-red-500/20 text-red-200 transition-colors hover:bg-red-500/35"
          >
            <Square size={9.5} fill="currentColor" />
          </button>
        )}

        <button
          type="button"
          title="展开为完整远控大窗 (1280×760)"
          onClick={() => void handleTogglePipMode(false)}
          className="inline-flex h-6 w-6 items-center justify-center rounded-md border border-white/10 bg-white/[0.05] text-slate-200 transition-colors hover:bg-white/15 hover:text-white"
        >
          <Maximize2 size={11} />
        </button>

        {isDesktopNative && (
          <button
            type="button"
            title={alwaysOnTop ? '取消置顶' : '置顶小窗'}
            onClick={() => void handleToggleAlwaysOnTop()}
            className={`inline-flex h-6 w-6 items-center justify-center rounded-md border transition-colors ${
              alwaysOnTop
                ? 'border-sky-400/45 bg-sky-500/20 text-sky-200'
                : 'border-white/10 bg-white/[0.04] text-slate-400 hover:bg-white/10 hover:text-white'
            }`}
          >
            {alwaysOnTop ? <Pin size={11} /> : <PinOff size={11} />}
          </button>
        )}

        <button
          type="button"
          title="关闭小窗"
          onClick={() => {
            if (isDesktopNative) {
              void controlCurrentDesktopWindow('close')
            } else {
              window.close()
            }
          }}
          className="inline-flex h-6 w-6 items-center justify-center rounded-md border border-white/10 bg-white/[0.04] text-slate-300 transition-colors hover:bg-red-500/30 hover:text-red-100"
        >
          <X size={11.5} />
        </button>
      </div>
    </header>
  ) : (
    <header
      ref={desktopHeaderRef}
      {...desktopHeaderDragHandlers}
      data-floating-dock={hideDesktopHeader ? 'true' : undefined}
      onMouseEnter={() => {
        cancelFsHeaderLeaveTimer()
      }}
      onMouseLeave={() => {
        if (hideDesktopHeader && desktopPopover === 'none' && !rdpPopoverOpen) {
          cancelFsHeaderLeaveTimer()
          fsHeaderLeaveTimerRef.current = window.setTimeout(() => {
            setFsHeaderVisible(false)
          }, 450)
        }
      }}
      className={`z-30 flex h-10 shrink-0 items-center justify-between gap-2 text-xs text-slate-100 transition-all duration-200 ${
        hideDesktopHeader
          ? `fixed top-2.5 left-1/2 w-max max-w-[calc(100vw-24px)] -translate-x-1/2 rounded-2xl border border-white/14 bg-[#0b101b]/92 px-3 shadow-[0_14px_40px_rgba(0,0,0,0.62)] backdrop-blur-2xl ${
              fsHeaderVisible || desktopPopover !== 'none' || rdpPopoverOpen
                ? 'translate-y-0 opacity-100'
                : '-translate-y-[calc(100%+18px)] opacity-0 pointer-events-none'
            }`
          : `relative border-b border-white/[0.08] bg-[#0b101b] ${
              isMacDesktop && !isFullscreen ? 'pl-[76px] pr-2.5 sm:pr-3' : 'px-2.5 sm:px-3'
            }`
      }`}
    >
      {/* Left Zone: Protected Device Identity + Compact Display Switcher + Minimal Telemetry Pill */}
      <div className="flex min-w-0 items-center gap-2">
        <div className="flex min-w-0 shrink items-center gap-1.5 overflow-hidden">
          <span
            className={`h-2 w-2 shrink-0 rounded-full ${
              streamStatus === 'live'
                ? 'bg-emerald-400 shadow-[0_0_8px_rgba(52,211,153,0.8)]'
                : streamStatus === 'connecting'
                  ? 'bg-amber-400 animate-pulse'
                  : streamStatus === 'error'
                    ? 'bg-red-500'
                    : 'bg-slate-500'
            }`}
          />
          <span
            title={displayTitle}
            className="max-w-[160px] truncate text-[12.5px] font-semibold tracking-tight text-white"
          >
            {displayTitle}
          </span>
        </div>

        {displays.length > 1 && (
          <div className="flex shrink-0 items-center gap-0.5 rounded-lg border border-white/10 bg-white/[0.04] p-0.5">
            {displays.map((disp, idx) => {
              const currentMetaDisp = typeof meta?.display === 'string' ? meta.display : ''
              const selected =
                target.display === disp.name ||
                (target.display === 'auto' &&
                  (currentMetaDisp
                    ? currentMetaDisp.toLowerCase() === disp.name.toLowerCase()
                    : disp.primary))
              const cleanNum = disp.name.replace(/^\\\\\.\\DISPLAY/i, '')
              const shortLabel = disp.is_virtual
                ? `虚拟${idx + 1}`
                : disp.primary
                  ? '主屏'
                  : /^\d+$/.test(cleanNum)
                    ? `屏${cleanNum}`
                    : disp.name.replace(/^\\\\\.\\/, '')
              return (
                <div
                  key={disp.name}
                  className={`inline-flex h-6 shrink-0 items-center rounded-md transition-colors ${
                    selected
                      ? 'bg-sky-500/25 text-sky-100 ring-1 ring-sky-400/40'
                      : 'text-slate-400 hover:bg-white/10 hover:text-white'
                  }`}
                >
                  <button
                    type="button"
                    title={`切换到 ${disp.name}（${disp.width}×${disp.height}）`}
                    onClick={() => setTarget((prev) => ({ ...prev, display: disp.name }))}
                    className="inline-flex h-full items-center gap-1 px-2 text-[11px] font-medium"
                  >
                    <span>{shortLabel}</span>
                  </button>
                  <button
                    type="button"
                    title={`在新窗口打开 ${disp.name}（${disp.width}×${disp.height}）`}
                    onClick={(e) => {
                      e.stopPropagation()
                      void openDisplayWindow(disp.name)
                    }}
                    className="hidden h-full items-center justify-center rounded-r-md pr-1 text-slate-400 transition-colors hover:bg-white/15 hover:text-white md:inline-flex"
                  >
                    <ArrowUpRight size={10.5} />
                  </button>
                </div>
              )
            })}
            <button
              type="button"
              title="将其他显示器一键展开为独立窗口"
              onClick={() => void handleOpenAllOtherDisplays()}
              className="hidden h-6 w-6 shrink-0 items-center justify-center rounded-md text-sky-300 transition-colors hover:bg-sky-500/20 hover:text-sky-100 lg:inline-flex"
            >
              <Columns2 size={11.5} />
            </button>
          </div>
        )}

        {streamStatus === 'live' && (
          <button
            type="button"
            data-telemetry-trigger="true"
            title="点击查看画质、码率、RGB 4:4:4 无损状态与连接详情"
            onClick={() => setDesktopPopover((p) => (p === 'telemetry' ? 'none' : 'telemetry'))}
            className={`hidden h-6 shrink-0 items-center gap-1.5 rounded-full border px-2.5 font-mono text-[10.5px] tabular-nums transition-colors sm:inline-flex ${
              desktopPopover === 'telemetry'
                ? 'border-sky-400/45 bg-sky-500/20 text-sky-100'
                : 'border-white/10 bg-white/[0.04] text-slate-200 hover:border-white/20 hover:bg-white/[0.08]'
            }`}
          >
            <span className="font-medium text-white/95">{compactFpsText}</span>
            {desktopTelemetry.rttDisplay && (
              <>
                <span className="text-white/25">·</span>
                <span className={desktopTelemetry.rttToneClass || 'text-slate-300'}>
                  {desktopTelemetry.rttDisplay}
                </span>
              </>
            )}
            {stats.rgb444Active && (
              <span
                title="已开启分块无损 RGB 4:4:4 文字精修"
                className="hidden rounded bg-emerald-500/18 px-1 text-[9px] font-semibold text-emerald-300 sm:inline"
              >
                4:4:4
              </span>
            )}
            {qualityTierMode !== 'auto' && (
              <span
                data-tier-locked-badge="true"
                title={`已手动锁定 ${QUALITY_TIERS[qualityTierMode].code} · ${QUALITY_TIERS[qualityTierMode].label}（不会自动切换）`}
                className="hidden items-center gap-0.5 rounded bg-amber-500/20 px-1 text-[9px] font-semibold text-amber-300 md:inline-flex"
              >
                <Lock size={8.5} />
                {QUALITY_TIERS[qualityTierMode].code}
              </span>
            )}
          </button>
        )}
      </div>

      {/* Right Zone: High-frequency controls + Organized Tools menu + Fullscreen/Window controls */}
      <div className="flex shrink-0 items-center gap-1">
        {/* Unified Control / AI Takeover Pill (merges redundant 接管 + 控制中 buttons) */}
        <button
          type="button"
          title={
            isHumanTakeover
              ? '当前由人工接管（AI 已暂停）· 点击交还控制权给 AI'
              : interactive
                ? '鼠键控制中 · 双击 Alt 释放控制，点击切为只读观看'
                : '当前为只读观看 · 点击恢复鼠键交互控制'
          }
          onClick={() => {
            if (isHumanTakeover) {
              stageRef.current?.sendControl('resume_agent', undefined, '')
              showToast('已交还控制权给 AI')
            } else {
              setInteractive((v) => !v)
            }
          }}
          className={`inline-flex h-7 items-center gap-1 rounded-lg border px-2 text-[11px] font-medium transition-colors ${
            isHumanTakeover
              ? 'border-amber-400/45 bg-amber-500/20 text-amber-200 hover:bg-amber-500/30'
              : interactive
                ? 'border-sky-400/35 bg-sky-500/16 text-sky-100 hover:bg-sky-500/24'
                : 'border-white/10 bg-white/[0.04] text-slate-400 hover:bg-white/10 hover:text-white'
          }`}
        >
          {isHumanTakeover ? (
            <Hand size={12} />
          ) : interactive ? (
            <MousePointerClick size={12} />
          ) : (
            <Eye size={12} />
          )}
          <span className="hidden sm:inline">
            {isHumanTakeover ? '交还 AI' : interactive ? '控制中' : '只读'}
          </span>
        </button>

        {/* Clipboard Sync */}
        <button
          type="button"
          data-clipboard-trigger="true"
          title={
            autoClipboardActive
              ? '双向剪贴板已开启自动共享（本机 ↔ 远端 Ctrl+C / Ctrl+V 互通）'
              : '双向剪贴板同步（本机 ↔ 远端）'
          }
          onClick={() => setDesktopPopover((p) => (p === 'clipboard' ? 'none' : 'clipboard'))}
          className={`hidden h-7 items-center gap-1 rounded-lg border px-2 text-[11px] font-medium transition-colors sm:inline-flex ${
            desktopPopover === 'clipboard'
              ? 'border-sky-400/45 bg-sky-500/20 text-sky-100'
              : 'border-white/10 bg-white/[0.04] text-slate-200 hover:bg-white/10'
          }`}
        >
          <Clipboard size={12} />
          <span className="hidden md:inline">剪贴板</span>
          {autoClipboardActive && (
            <span
              className="h-1.5 w-1.5 rounded-full bg-emerald-400 shadow-[0_0_6px_rgba(52,211,153,0.85)]"
              aria-hidden="true"
            />
          )}
        </button>

        {/* Quality / Display Settings */}
        <button
          type="button"
          title="画质、帧率、码率、光标与缩放设置"
          onClick={() => setDesktopPopover((p) => (p === 'settings' ? 'none' : 'settings'))}
          className={`inline-flex h-7 items-center gap-1 rounded-lg border px-2 text-[11px] font-medium transition-colors ${
            desktopPopover === 'settings'
              ? 'border-sky-400/45 bg-sky-500/20 text-sky-100'
              : 'border-white/10 bg-white/[0.04] text-slate-200 hover:bg-white/10'
          }`}
        >
          <SlidersHorizontal size={12} />
          <span className="hidden md:inline">画质</span>
        </button>

        {/* Keyboard Grab Indicator (shown inline whenever fullscreen or active) */}
        {(isFullscreen || keyboardGrabActive) && (
          <button
            type="button"
            title={
              keyboardGrabActive
                ? '已锁键盘（Win / Alt+Tab 发往远端 · 双击 Win 退回本机）'
                : '锁定键盘焦点（抓取 Win / Alt+Tab · 双击 Win 退回本机）'
            }
            onClick={() => {
              setKeyboardGrabActive((v) => {
                const next = !v
                setGrabReleasedInFs(!next && isFullscreen)
                showToast(
                  next
                    ? '已锁定键盘焦点（双击 Win 退回本机）'
                    : '已退回本机键盘焦点',
                )
                return next
              })
            }}
            className={`inline-flex h-7 items-center gap-1 rounded-lg border px-2 text-[11px] font-medium transition-colors ${
              keyboardGrabActive
                ? 'border-emerald-400/45 bg-emerald-500/18 text-emerald-200 hover:bg-emerald-500/28'
                : 'border-white/10 bg-white/[0.04] text-slate-300 hover:bg-white/10 hover:text-white'
            }`}
          >
            {keyboardGrabActive ? <Lock size={12} /> : <Unlock size={12} />}
            <span className="hidden sm:inline">{keyboardGrabActive ? '已锁键' : '锁键盘'}</span>
          </button>
        )}

        {/* Organized Tools & More Menu (Audio / Shortcuts / Virtual Display / Text Bar / RDP / Window Modes) */}
        <button
          type="button"
          data-tools-trigger="true"
          title="更多工具（声音、快捷键、虚拟屏、中文输入、原生 RDP、小窗等）"
          onClick={() => setDesktopPopover((p) => (p === 'tools' ? 'none' : 'tools'))}
          className={`inline-flex h-7 items-center gap-1 rounded-lg border px-2 text-[11px] font-medium transition-colors ${
            desktopPopover === 'tools' ||
            desktopPopover === 'keys' ||
            desktopPopover === 'virtual' ||
            rdpPopoverOpen
              ? 'border-sky-400/45 bg-sky-500/20 text-sky-100'
              : 'border-white/10 bg-white/[0.04] text-slate-200 hover:bg-white/10'
          }`}
        >
          <MoreHorizontal size={13.5} />
          <span className="hidden lg:inline">工具</span>
        </button>

        <div className="mx-0.5 h-4 w-px bg-white/10" />

        {hideDesktopHeader && (
          <button
            type="button"
            title="收起顶栏为顶部小白条（Ctrl+Alt+Shift+H）"
            onClick={closeFsHeader}
            className="inline-flex h-7 w-7 items-center justify-center rounded-lg border border-white/10 bg-white/[0.04] text-slate-300 transition-colors hover:bg-white/10 hover:text-white"
          >
            <ChevronUp size={13} />
          </button>
        )}

        {!isFullscreen && (
          <button
            type="button"
            data-minimal-toggle="true"
            title={
              desktopMinimalFloat
                ? '恢复固定顶部控制栏'
                : '极简无顶栏 1:1 原画模式（消除顶栏缩放，点击顶部小白条可展开控制栏）'
            }
            onClick={() => {
              setDesktopMinimalFloat((v) => {
                const next = !v
                setDesktopMinimalFloatPref(next)
                if (next) setFsHeaderVisible(false)
                showToast(
                  next
                    ? '已开启无顶栏 1:1 极简画布（点击顶部小白条或 Ctrl+Alt+Shift+H 展开）'
                    : '已恢复固定控制栏',
                )
                return next
              })
            }}
            className={`inline-flex h-7 w-7 items-center justify-center rounded-lg border transition-colors ${
              desktopMinimalFloat
                ? 'border-sky-400/45 bg-sky-500/20 text-sky-200 hover:bg-sky-500/30'
                : 'border-white/10 bg-white/[0.04] text-slate-300 hover:bg-white/10 hover:text-white'
            }`}
          >
            {desktopMinimalFloat ? <PanelTopOpen size={12.5} /> : <PanelTopClose size={12.5} />}
          </button>
        )}

        <button
          type="button"
          title={isFullscreen ? '退出全屏' : '全屏沉浸控制'}
          onClick={handleToggleFullscreen}
          className={`inline-flex h-7 items-center justify-center gap-1 rounded-lg border transition-colors ${
            isFullscreen
              ? 'border-amber-400/40 bg-amber-500/20 px-2 text-[11px] font-medium text-amber-200 hover:bg-amber-500/30'
              : 'w-7 border-white/10 bg-white/[0.04] text-slate-300 hover:bg-white/10 hover:text-white'
          }`}
        >
          {isFullscreen ? (
            <>
              <Minimize2 size={12.5} />
              <span className="hidden sm:inline">退出全屏</span>
            </>
          ) : (
            <Maximize2 size={12.5} />
          )}
        </button>

        {isDesktopNative && !isMacDesktop && !isFullscreen && (
          <>
            <div className="mx-0.5 h-4 w-px bg-white/10" />
            <button
              type="button"
              title="最小化"
              onClick={handleMinimizeWindow}
              className="inline-flex h-7 w-7 items-center justify-center rounded-lg text-slate-300 transition-colors hover:bg-white/10 hover:text-white"
            >
              <Minus size={13} />
            </button>
            <button
              type="button"
              title={isMaximized ? '还原窗口' : '最大化'}
              onClick={() => void handleToggleMaximize()}
              className="inline-flex h-7 w-7 items-center justify-center rounded-lg text-slate-300 transition-colors hover:bg-white/10 hover:text-white"
            >
              {isMaximized ? <Copy size={11.5} /> : <Square size={11.5} />}
            </button>
            <button
              type="button"
              title="关闭窗口"
              onClick={handleCloseWindow}
              className="inline-flex h-7 w-7 items-center justify-center rounded-lg text-slate-300 transition-colors hover:bg-rose-500/80 hover:text-white"
            >
              <X size={13.5} />
            </button>
          </>
        )}
      </div>

      {/* Popover: Connection Telemetry & Quality Diagnostics */}
      {desktopPopover === 'telemetry' && (
        <div
          data-tauri-drag-region="false"
          data-no-drag="true"
          onPointerDown={(e) => e.stopPropagation()}
          className="absolute top-12 left-2 z-40 w-72 max-w-[calc(100vw-24px)] rounded-xl border border-white/12 bg-[#0d1320]/96 p-3 text-xs text-slate-200 shadow-2xl backdrop-blur-2xl"
        >
          <div className="mb-2.5 flex items-center justify-between">
            <span className="font-semibold text-white">连接与画质详情</span>
            {stats.rgb444Active && (
              <span className="inline-flex items-center gap-1 rounded-full border border-emerald-400/35 bg-emerald-500/15 px-2 py-0.5 text-[10px] font-medium text-emerald-300">
                <Sparkles size={10} />
                RGB 4:4:4 无损文字
              </span>
            )}
          </div>
          <div className="mb-2.5 grid grid-cols-2 gap-1.5 rounded-lg border border-white/8 bg-black/30 p-2 font-mono text-[11px] tabular-nums">
            <div>
              <div className="text-[10px] text-slate-500">分辨率</div>
              <div className="text-white">{desktopDims || '自适应'}</div>
            </div>
            <div>
              <div className="text-[10px] text-slate-500">帧率 / 码率</div>
              <div className="text-white">
                {desktopTelemetry.fpsDisplay}
                {desktopTelemetry.bitrateDisplay ? ` · ${desktopTelemetry.bitrateDisplay}` : ''}
              </div>
            </div>
            <div>
              <div className="text-[10px] text-slate-500">链路 / 延迟</div>
              <div className={desktopTelemetry.rttToneClass || 'text-white'}>
                {desktopTelemetry.pathLabel || '直连'} {desktopTelemetry.rttDisplay || '--'}
              </div>
            </div>
            <div>
              <div className="text-[10px] text-slate-500">渲染引擎</div>
              <div className="text-slate-200">{desktopTelemetry.backendLabel}</div>
            </div>
          </div>
          {stats.adaptiveTier && (
            <div
              data-adaptive-tier-card="true"
              className="mb-2 flex items-center justify-between gap-2 rounded-lg border border-white/8 bg-white/[0.03] px-2.5 py-1.5"
            >
              <div className="min-w-0">
                <div className="flex items-center gap-1.5 text-[11px] font-medium text-white">
                  <span className="font-mono text-[10px] text-sky-300">
                    {stats.adaptiveTier.code}
                  </span>
                  <span>{stats.adaptiveTier.label}</span>
                  {stats.adaptiveTier.locked ? (
                    <span
                      data-adaptive-lock-state="locked"
                      className="inline-flex items-center gap-0.5 rounded bg-amber-500/20 px-1 text-[9.5px] font-medium text-amber-300"
                    >
                      <Lock size={8.5} />
                      已锁定
                    </span>
                  ) : (
                    <span
                      data-adaptive-lock-state={stats.adaptiveTier.auto ? 'auto' : 'fixed'}
                      className="rounded bg-white/8 px-1 text-[9.5px] font-normal text-slate-400"
                    >
                      {stats.adaptiveTier.auto ? '智能逐级' : '手动固定'}
                    </span>
                  )}
                </div>
                <div className="text-[9.5px] text-slate-400">
                  设备画像：{stats.adaptiveTier.deviceLabel}
                </div>
              </div>
              <div
                className="flex shrink-0 items-end gap-0.5"
                title={
                  stats.adaptiveTier.locked
                    ? `已手动锁定 ${stats.adaptiveTier.code}（不会自动切换）`
                    : `画质档位 ${stats.adaptiveTier.total - stats.adaptiveTier.index}/${stats.adaptiveTier.total}（网络拥塞自动逐级降档）`
                }
              >
                {Array.from({ length: stats.adaptiveTier.total }, (_, barIdx) => {
                  const activeBars = stats.adaptiveTier!.total - stats.adaptiveTier!.index
                  const filled = barIdx < activeBars
                  const hPx = 5 + barIdx * 2
                  return (
                    <span
                      key={barIdx}
                      style={{ height: `${hPx}px` }}
                      className={`w-1 rounded-full transition-colors ${
                        filled
                          ? stats.adaptiveTier!.locked
                            ? 'bg-amber-400'
                            : activeBars >= 4
                              ? 'bg-emerald-400'
                              : activeBars === 3
                                ? 'bg-sky-400'
                                : 'bg-amber-400'
                          : 'bg-white/12'
                      }`}
                    />
                  )
                })}
              </div>
            </div>
          )}
          <div className="mb-2.5" data-tier-selector="telemetry">
            <div className="mb-1 flex items-center justify-between text-[10px]">
              <span className="text-slate-400">画质档位</span>
              <span className={qualityTierMode !== 'auto' ? 'text-amber-300' : 'text-slate-500'}>
                {qualityTierMode !== 'auto' ? '已锁定 · 不自动跳档' : '选中即锁定不跳档'}
              </span>
            </div>
            <div className="grid grid-cols-3 gap-1">
              <button
                type="button"
                data-tier-select="auto"
                onClick={() => handleSelectQualityTier('auto')}
                className={`h-7 rounded-lg text-[10.5px] font-medium transition-colors ${
                  qualityTierMode === 'auto'
                    ? 'bg-sky-500/25 text-sky-100 ring-1 ring-sky-400/50'
                    : 'bg-white/[0.05] text-slate-300 hover:bg-white/12'
                }`}
              >
                自动最优
              </button>
              {QUALITY_TIERS.map((tier) => {
                const selected = qualityTierMode === tier.index
                return (
                  <button
                    key={tier.code}
                    type="button"
                    data-tier-select={String(tier.index)}
                    title={`${tier.code} ${tier.label} · ${tier.fps} FPS · ${tier.bitrateKbps / 1000}M${tier.losslessRefine ? ' · 4:4:4 无损文字' : ''}`}
                    onClick={() => handleSelectQualityTier(tier.index)}
                    className={`flex h-7 items-center justify-center gap-1 rounded-lg text-[10.5px] font-medium transition-colors ${
                      selected
                        ? 'bg-amber-500/22 text-amber-200 ring-1 ring-amber-400/55'
                        : 'bg-white/[0.05] text-slate-300 hover:bg-white/12'
                    }`}
                  >
                    {selected && <Lock size={9} className="shrink-0" />}
                    <span className="font-mono text-[10px] opacity-80">{tier.code}</span>
                    <span>{tier.shortLabel}</span>
                  </button>
                )
              })}
            </div>
          </div>
          <div className="grid grid-cols-2 gap-1.5">
            <button
              type="button"
              onClick={() => {
                if (streamStatus === 'live') {
                  stageRef.current?.requestKeyframe()
                  showToast('已请求刷新关键帧')
                } else {
                  stageRef.current?.reconnect()
                }
                setDesktopPopover('none')
              }}
              className="inline-flex h-7 items-center justify-center gap-1 rounded-lg border border-white/10 bg-white/[0.05] text-[11px] text-slate-200 transition hover:bg-white/12"
            >
              <RefreshCw size={11.5} />
              <span>刷新画面</span>
            </button>
            <button
              type="button"
              onClick={() => {
                stageRef.current?.resetInputs()
                showToast('已重置远端键鼠状态')
                setDesktopPopover('none')
              }}
              className="inline-flex h-7 items-center justify-center gap-1 rounded-lg border border-white/10 bg-white/[0.05] text-[11px] text-slate-200 transition hover:bg-white/12"
            >
              <Keyboard size={11.5} />
              <span>重置键鼠</span>
            </button>
          </div>
        </div>
      )}

      {/* Popover: Organized Tools & Secondary Actions Menu */}
      {desktopPopover === 'tools' && (
        <div
          data-tauri-drag-region="false"
          data-no-drag="true"
          onPointerDown={(e) => e.stopPropagation()}
          className="absolute top-12 right-2 z-40 w-72 max-w-[calc(100vw-24px)] rounded-xl border border-white/12 bg-[#0d1320]/96 p-2 text-xs text-slate-200 shadow-2xl backdrop-blur-2xl"
        >
          <div className="mb-1.5 grid grid-cols-2 gap-1">
            <button
              type="button"
              onClick={() => {
                const next = !remoteAudioEnabled
                if (next) stageRef.current?.unlockAudio()
                setRemoteAudioEnabled(next)
                showToast(next ? '已开启远控声音同步' : '已关闭远控声音')
              }}
              className={`flex items-center gap-2 rounded-lg border px-2.5 py-2 text-left transition-colors ${
                remoteAudioEnabled
                  ? 'border-emerald-400/40 bg-emerald-500/18 text-emerald-100'
                  : 'border-white/8 bg-white/[0.04] text-slate-200 hover:bg-white/10'
              }`}
            >
              {remoteAudioEnabled ? <Volume2 size={13.5} /> : <VolumeX size={13.5} />}
              <div className="min-w-0">
                <div className="text-[11px] font-medium">{remoteAudioEnabled ? '声音已开' : '远端静音'}</div>
                <div className="text-[9.5px] text-slate-400">音频同步</div>
              </div>
            </button>

            <button
              type="button"
              onClick={() => setDesktopPopover('keys')}
              className="flex items-center gap-2 rounded-lg border border-white/8 bg-white/[0.04] px-2.5 py-2 text-left text-slate-200 transition-colors hover:bg-white/10"
            >
              <Command size={13.5} className="text-sky-300" />
              <div className="min-w-0">
                <div className="text-[11px] font-medium">系统快捷键</div>
                <div className="text-[9.5px] text-slate-400">Win / 任务管理</div>
              </div>
            </button>

            <button
              type="button"
              onClick={() => {
                setShowTextBar((v) => !v)
                setDesktopPopover('none')
              }}
              className={`flex items-center gap-2 rounded-lg border px-2.5 py-2 text-left transition-colors ${
                showTextBar
                  ? 'border-sky-400/40 bg-sky-500/18 text-sky-100'
                  : 'border-white/8 bg-white/[0.04] text-slate-200 hover:bg-white/10'
              }`}
            >
              <Keyboard size={13.5} />
              <div className="min-w-0">
                <div className="text-[11px] font-medium">中文输入条</div>
                <div className="text-[9.5px] text-slate-400">{showTextBar ? '已显示' : '点击展开'}</div>
              </div>
            </button>

            {resolvedAsset && (
              <button
                type="button"
                onClick={() => setDesktopPopover('virtual')}
                className={`flex items-center gap-2 rounded-lg border px-2.5 py-2 text-left transition-colors ${
                  virtualStatus?.active || displays.some((d) => d.is_virtual)
                    ? 'border-violet-400/40 bg-violet-500/18 text-violet-100'
                    : 'border-white/8 bg-white/[0.04] text-slate-200 hover:bg-white/10'
                }`}
              >
                <Monitor size={13.5} className="text-violet-300" />
                <div className="min-w-0">
                  <div className="text-[11px] font-medium">虚拟显示器</div>
                  <div className="text-[9.5px] text-slate-400">2K/4K 扩展屏</div>
                </div>
              </button>
            )}
          </div>

          <div className="space-y-0.5 border-t border-white/8 pt-1.5">
            {resolvedAsset && (
              <button
                type="button"
                onClick={() => {
                  stageRef.current?.sendControl(
                    isHumanTakeover ? 'resume_agent' : 'human_takeover',
                    undefined,
                    isHumanTakeover ? '' : '原生远控窗口接管',
                  )
                  setDesktopPopover('none')
                }}
                className="flex w-full items-center justify-between rounded-lg px-2.5 py-1.5 text-left text-[11px] text-slate-200 transition hover:bg-white/10"
              >
                <span className="inline-flex items-center gap-2">
                  <Hand size={12.5} className={isHumanTakeover ? 'text-amber-300' : 'text-slate-400'} />
                  {isHumanTakeover ? '交还控制权给 AI' : '人工独占接管（暂停 AI）'}
                </span>
                <span className="text-[10px] text-slate-500">{isHumanTakeover ? '已接管' : '协同'}</span>
              </button>
            )}

            <button
              type="button"
              onClick={() => {
                setKeyboardGrabActive((v) => {
                  const next = !v
                  setGrabReleasedInFs(!next && isFullscreen)
                  showToast(
                    next
                      ? '已锁定键盘焦点（双击 Win 退回本机）'
                      : '已退回本机键盘焦点',
                  )
                  return next
                })
                setDesktopPopover('none')
              }}
              className="flex w-full items-center justify-between rounded-lg px-2.5 py-1.5 text-left text-[11px] text-slate-200 transition hover:bg-white/10"
            >
              <span className="inline-flex items-center gap-2">
                {keyboardGrabActive ? (
                  <Lock size={12.5} className="text-emerald-300" />
                ) : (
                  <Unlock size={12.5} className="text-slate-400" />
                )}
                锁定键盘焦点（抓取 Win 键）
              </span>
              <span className="font-mono text-[10px] text-slate-400">
                {keyboardGrabActive ? '已开' : '关'}
              </span>
            </button>

            <button
              type="button"
              onClick={() => {
                if (streamStatus === 'live') {
                  stageRef.current?.requestKeyframe()
                  showToast('已请求刷新关键帧')
                } else {
                  stageRef.current?.reconnect()
                }
                setDesktopPopover('none')
              }}
              className="flex w-full items-center justify-between rounded-lg px-2.5 py-1.5 text-left text-[11px] text-slate-200 transition hover:bg-white/10"
            >
              <span className="inline-flex items-center gap-2">
                <RefreshCw size={12.5} className="text-slate-400" />
                刷新画面关键帧 / 重连
              </span>
            </button>

            {!isFullscreen && (
              <div className="flex items-center gap-1 pt-1">
                {isDesktopNative && (
                  <button
                    type="button"
                    onClick={() => {
                      void handleToggleAlwaysOnTop()
                      setDesktopPopover('none')
                    }}
                    className={`inline-flex h-7 flex-1 items-center justify-center gap-1 rounded-lg border text-[10.5px] transition ${
                      alwaysOnTop
                        ? 'border-sky-400/40 bg-sky-500/20 text-sky-200'
                        : 'border-white/8 bg-white/[0.04] text-slate-300 hover:bg-white/10'
                    }`}
                  >
                    {alwaysOnTop ? <Pin size={11.5} /> : <PinOff size={11.5} />}
                    <span>{alwaysOnTop ? '已置顶' : '置顶'}</span>
                  </button>
                )}
                <button
                  type="button"
                  onClick={() => {
                    setDesktopPopover('none')
                    void handleTogglePipMode(true)
                  }}
                  className="inline-flex h-7 flex-1 items-center justify-center gap-1 rounded-lg border border-white/8 bg-white/[0.04] text-[10.5px] text-slate-300 transition hover:bg-white/10"
                >
                  <Minimize2 size={11.5} />
                  <span>画中画</span>
                </button>
                <button
                  type="button"
                  onClick={() => {
                    setDesktopMinimalFloat((v) => {
                      const next = !v
                      setDesktopMinimalFloatPref(next)
                      if (next) setFsHeaderVisible(false)
                      showToast(
                        next ? '已切换无标题悬浮（点击顶部小白条展开控制栏）' : '已恢复固定控制栏',
                      )
                      return next
                    })
                    setDesktopPopover('none')
                  }}
                  className={`inline-flex h-7 flex-1 items-center justify-center gap-1 rounded-lg border text-[10.5px] transition ${
                    desktopMinimalFloat
                      ? 'border-sky-400/40 bg-sky-500/20 text-sky-200'
                      : 'border-white/8 bg-white/[0.04] text-slate-300 hover:bg-white/10'
                  }`}
                >
                  {desktopMinimalFloat ? <PanelTopOpen size={11.5} /> : <PanelTopClose size={11.5} />}
                  <span>{desktopMinimalFloat ? '显示栏' : '无边框'}</span>
                </button>
              </div>
            )}

            {isDesktopNative && isLinuxClientUa && !isPhone && resolvedAsset && (
              <div className="mt-1.5 border-t border-white/8 pt-1.5">
                <button
                  type="button"
                  onClick={async () => {
                    setDesktopPopover('none')
                    const opened = await openNativeRemoteControlWindow({
                      assetId: resolvedAsset.id,
                      title: displayTitle,
                      isPhone: false,
                      platform: resolvedAsset.host_platform ?? target.platform ?? undefined,
                      source: resolvedAsset.source,
                      display: target.display,
                      preferChromium: true,
                    })
                    if (opened) {
                      showToast('已切到 Wayland 原画硬解窗（WebCodecs + 1:1 像素）')
                      window.setTimeout(() => {
                        void controlCurrentDesktopWindow('close')
                      }, 180)
                    } else {
                      showToast('未检测到 Chromium/Chrome 或本地 Web 服务未开启')
                    }
                  }}
                  className="flex h-7 w-full items-center justify-between rounded-lg border border-sky-400/30 bg-sky-500/12 px-2.5 text-[11px] text-sky-100 transition hover:bg-sky-500/22"
                >
                  <span className="inline-flex items-center gap-1.5">
                    <Sparkles size={12} className="text-sky-300" />
                    切到原画硬解窗 (WebCodecs)
                  </span>
                  <span className="text-[9.5px] text-sky-300/80">1:1 低延迟</span>
                </button>
              </div>
            )}

            {isWindowsDirectHost && (
              <div className="mt-1.5 border-t border-white/8 pt-1.5">
                <div className="flex items-center gap-1">
                  <button
                    type="button"
                    disabled={rdpBusy}
                    onClick={() => {
                      setDesktopPopover('none')
                      void handleLaunchNativeRdp()
                    }}
                    className="flex h-7 flex-1 items-center justify-between rounded-lg border border-white/10 bg-white/[0.04] px-2.5 text-[11px] text-slate-200 transition hover:border-emerald-400/35 hover:bg-emerald-500/15 hover:text-emerald-100 disabled:opacity-50"
                  >
                    <span className="inline-flex items-center gap-1.5">
                      <ArrowUpRight size={12} className="text-emerald-300" />
                      {rdpBusy ? '正在拉起原生 RDP…' : '改用原生 RDP 连接'}
                    </span>
                    <span className="text-[9.5px] text-slate-500">备用通道</span>
                  </button>
                  <button
                    type="button"
                    title="配置 RDP 用户名与端口"
                    onClick={() => setRdpPopoverOpen((v) => !v)}
                    className="inline-flex h-7 w-7 items-center justify-center rounded-lg border border-white/10 bg-white/[0.04] text-slate-300 transition hover:bg-white/12 hover:text-white"
                  >
                    <Settings size={12} />
                  </button>
                </div>
                {rdpPopoverOpen && (
                  <form
                    onSubmit={(ev) => {
                      ev.preventDefault()
                      setDesktopPopover('none')
                      void handleLaunchNativeRdp(rdpUsername)
                    }}
                    className="mt-1.5 space-y-2 rounded-lg border border-white/10 bg-black/40 p-2"
                  >
                    <input
                      type="text"
                      value={rdpUsername}
                      onChange={(ev) => setRdpUsername(ev.target.value)}
                      placeholder="Windows 用户名（可选，自动记住）"
                      className="h-7 w-full rounded-md border border-white/12 bg-black/40 px-2 text-[11px] text-white outline-none focus:border-emerald-400/60"
                    />
                    <div className="flex items-center gap-1.5">
                      <input
                        type="number"
                        min={1}
                        max={65535}
                        value={rdpPort}
                        onChange={(ev) => setRdpPort(Math.max(1, Number(ev.target.value) || 3389))}
                        className="h-7 w-20 rounded-md border border-white/12 bg-black/40 px-2 font-mono text-[11px] text-white outline-none focus:border-emerald-400/60"
                      />
                      <button
                        type="submit"
                        disabled={rdpBusy}
                        className="h-7 flex-1 rounded-md bg-emerald-500/85 text-[11px] font-semibold text-slate-950 transition hover:bg-emerald-400 disabled:opacity-50"
                      >
                        保存并连接
                      </button>
                    </div>
                  </form>
                )}
              </div>
            )}
          </div>

          {/* 3-line Quick Shortcut Cheat-Sheet */}
          <div className="mt-2 rounded-lg border border-white/8 bg-black/30 px-2.5 py-1.5 text-[10px] leading-4 text-slate-400">
            <div className="flex justify-between">
              <span>展开/收起顶栏</span>
              <span className="font-mono text-slate-300">小白条 / Ctrl+Alt+Shift+H</span>
            </div>
            <div className="flex justify-between">
              <span>全屏退回本机焦点</span>
              <span className="font-mono text-slate-300">双击 Win</span>
            </div>
            <div className="flex justify-between">
              <span>释放鼠键切只读</span>
              <span className="font-mono text-slate-300">双击 Alt</span>
            </div>
          </div>
        </div>
      )}

      {/* Popover: Clipboard Sync (Auto bidirectional sync + manual push/pull + HTTP fallback) */}
      {desktopPopover === 'clipboard' && (
        <div
          data-tauri-drag-region="false"
          data-no-drag="true"
          onPointerDown={(e) => e.stopPropagation()}
          className="absolute top-11 right-2 z-40 w-72 max-w-[calc(100vw-16px)] rounded-xl border border-white/12 bg-[#0d1320]/96 p-2 text-xs text-slate-200 shadow-2xl backdrop-blur-xl sm:right-24"
        >
          {!isPhone && !isSameHostMainScreen && (
            <div className="mb-1.5 flex items-center justify-between gap-2 rounded-lg border border-white/10 bg-white/[0.04] px-2.5 py-2">
              <div className="min-w-0">
                <div className="flex items-center gap-1.5 font-medium text-white">
                  <span>自动共享剪贴板</span>
                  <span
                    className={`rounded px-1 py-0.2 text-[9px] font-medium ${
                      autoClipboardSync
                        ? 'bg-emerald-500/20 text-emerald-300'
                        : 'bg-slate-600/30 text-slate-400'
                    }`}
                  >
                    {autoClipboardSync ? '已开启' : '已暂停'}
                  </span>
                </div>
                <div className="mt-0.5 text-[10px] text-slate-400">
                  {isIsolatedScreen
                    ? `本机 ↔ 隔离屏 (${isolatedScreenTag}) Ctrl+C/V 自动互通`
                    : '本机 ↔ 远端主机 Ctrl+C/V 自动互通'}
                </div>
                {clipboardSyncStatus && autoClipboardSync && (
                  <div className="mt-0.5 text-[9.5px] text-emerald-300/85">
                    最近自动同步：
                    {clipboardSyncStatus.direction === 'push' ? '本机 → 远端' : '远端 → 本机'}
                  </div>
                )}
              </div>
              <button
                type="button"
                role="switch"
                aria-checked={autoClipboardSync}
                data-auto-clipboard-toggle="true"
                onClick={() => {
                  setAutoClipboardSync((prev) => {
                    const next = !prev
                    showToast(next ? '已开启自动双向剪贴板共享' : '已关闭自动剪贴板共享')
                    return next
                  })
                }}
                className={`relative inline-flex h-5 w-9 shrink-0 items-center rounded-full transition-colors ${
                  autoClipboardSync ? 'bg-emerald-500/80' : 'bg-white/15'
                }`}
              >
                <span
                  className={`inline-block h-3.5 w-3.5 rounded-full bg-white shadow transition-transform ${
                    autoClipboardSync ? 'translate-x-[18px]' : 'translate-x-[3px]'
                  }`}
                />
              </button>
            </div>
          )}

          <button
            type="button"
            onClick={() => void handlePushClipboard()}
            className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left transition-colors hover:bg-white/10"
          >
            <ClipboardPaste size={14} className="shrink-0 text-sky-400" />
            <div>
              <div className="font-medium text-white">
                {isIsolatedScreen ? '立即推送到隔离屏' : '推送到远端剪贴板'}
              </div>
              <div className="text-[10px] text-slate-400">
                {isIsolatedScreen ? `本机 → 隔离屏 (${isolatedScreenTag})` : '本机 → 远端主机'}
              </div>
            </div>
          </button>
          <button
            type="button"
            onClick={() => void handlePullClipboard()}
            className="flex w-full items-center gap-2 rounded-lg px-2.5 py-2 text-left transition-colors hover:bg-white/10"
          >
            <ClipboardCopy size={14} className="shrink-0 text-emerald-400" />
            <div>
              <div className="font-medium text-white">
                {isIsolatedScreen ? '立即拉取隔离屏剪贴板' : '拉取到本机剪贴板'}
              </div>
              <div className="text-[10px] text-slate-400">
                {isIsolatedScreen ? `隔离屏 (${isolatedScreenTag}) → 本机` : '远端主机 → 本机'}
              </div>
            </div>
          </button>

          {!isDesktopNative && typeof window !== 'undefined' && !window.isSecureContext && (
            <div className="mt-1.5 space-y-1.5 border-t border-white/10 pt-2">
              <div className="text-[10px] text-slate-400">
                局域网 HTTP 模式：手动粘贴后推送到远端
              </div>
              <textarea
                rows={2}
                value={clipboardManualDraft}
                onChange={(e) => setClipboardManualDraft(e.target.value)}
                placeholder="在此按 Ctrl+V 或长按粘贴…"
                className="w-full resize-none rounded-lg border border-white/12 bg-black/45 px-2 py-1.5 text-[11px] text-white outline-none placeholder:text-slate-500 focus:border-sky-400/50"
              />
              <button
                type="button"
                disabled={!clipboardManualDraft}
                onClick={() => void handlePushManualClipboard()}
                className="h-7 w-full rounded-lg bg-sky-600 text-[11px] font-medium text-white transition hover:bg-sky-500 disabled:opacity-40"
              >
                发送到远端剪贴板
              </button>
            </div>
          )}

          {clipboardPulledText && (
            <div className="mt-1.5 space-y-1 border-t border-white/10 pt-2">
              <div className="flex items-center justify-between text-[10px] text-emerald-300">
                <span>远端剪贴板内容（手动全选复制）</span>
                <button
                  type="button"
                  onClick={() => setClipboardPulledText('')}
                  className="text-slate-400 hover:text-white"
                >
                  清除
                </button>
              </div>
              <textarea
                readOnly
                rows={2}
                value={clipboardPulledText}
                onFocus={(e) => e.currentTarget.select()}
                className="w-full resize-none rounded-lg border border-emerald-500/30 bg-black/45 px-2 py-1.5 text-[11px] text-slate-100 outline-none"
              />
            </div>
          )}
        </div>
      )}

      {/* Popover: System Shortcuts */}
      {desktopPopover === 'keys' && (
        <div
          data-tauri-drag-region="false"
          data-no-drag="true"
          onPointerDown={(e) => e.stopPropagation()}
          className="absolute top-11 right-2 z-40 w-60 max-w-[calc(100vw-16px)] rounded-xl border border-white/12 bg-[#0d1320]/96 p-2.5 text-xs text-slate-200 shadow-2xl backdrop-blur-xl sm:right-16"
        >
          <div className="mb-2 flex items-center justify-between">
            <span className="font-semibold text-white">系统快捷键</span>
            <button
              type="button"
              onClick={() => setDesktopPopover('none')}
              className="inline-flex size-5 items-center justify-center rounded text-slate-400 hover:bg-white/10 hover:text-white"
            >
              <X size={12} />
            </button>
          </div>
          <div className="grid grid-cols-2 gap-1.5">
            {(
              [
                ['Super_L', 'Win 键', false],
                ['Escape', 'Esc', false],
                ['alt+Tab', 'Alt + Tab', true],
                ['ctrl+c', 'Ctrl + C', true],
                ['ctrl+v', 'Ctrl + V', true],
                ['ctrl+shift+Escape', '任务管理器', true],
                ['ctrl+alt+Delete', 'Ctrl+Alt+Del', true],
                ['alt+F4', 'Alt + F4', true],
              ] as const
            ).map(([keyCode, label, isHotkey]) => (
              <button
                key={keyCode}
                type="button"
                disabled={!interactive || !resolvedAsset}
                onClick={() => sendDesktopKey(keyCode, label, isHotkey)}
                className="h-7 rounded-lg border border-white/10 bg-white/[0.04] px-2 font-mono text-[11px] text-slate-200 transition-colors hover:bg-sky-500/20 hover:text-white disabled:opacity-40"
              >
                {label}
              </button>
            ))}
          </div>
        </div>
      )}

      {/* Popover: Multi-Virtual-Display Manager */}
      {desktopPopover === 'virtual' && (
        <div
          data-tauri-drag-region="false"
          data-no-drag="true"
          onPointerDown={(e) => e.stopPropagation()}
          className="absolute top-11 right-2 z-40 max-h-[calc(100vh-56px)] w-80 max-w-[calc(100vw-16px)] overflow-y-auto rounded-2xl border border-white/12 bg-[#0d1320]/96 p-3 text-xs text-slate-200 shadow-2xl backdrop-blur-xl sm:right-32"
        >
          <div className="mb-2 flex items-center justify-between">
            <div className="flex items-center gap-1.5">
              <Monitor size={13} className="text-violet-400" />
              <span className="font-semibold text-white">多虚拟屏与多窗口</span>
            </div>
            <button
              type="button"
              onClick={() => setDesktopPopover('none')}
              className="inline-flex size-5 items-center justify-center rounded text-slate-400 hover:bg-white/10 hover:text-white"
            >
              <X size={12} />
            </button>
          </div>

          <div className="mb-2.5 rounded-xl border border-white/10 bg-black/35 px-2.5 py-2 text-[11px]">
            {virtualLoading ? (
              <div className="flex items-center gap-1.5 text-slate-400">
                <Loader2 size={12} className="animate-spin" />
                <span>正在检测虚拟显示驱动状态…</span>
              </div>
            ) : virtualStatus ? (
              <div className="space-y-0.5">
                <div className="flex items-center justify-between">
                  <span className="text-slate-400">
                    驱动：{virtualStatus.driverName || 'Virtual Display'}
                  </span>
                  <span
                    className={`rounded px-1.5 py-0.5 font-mono text-[10px] ${
                      virtualStatus.driverReady
                        ? 'bg-emerald-500/20 text-emerald-300'
                        : 'bg-amber-500/20 text-amber-300'
                    }`}
                  >
                    {virtualStatus.driverReady ? '已就绪' : '不可用'}
                  </span>
                </div>
                {virtualStatus.detail && (
                  <div className="text-[10px] text-slate-400">{virtualStatus.detail}</div>
                )}
                {targetPlatform === 'windows' && (
                  <div className="mt-1.5 flex items-center justify-between gap-2 border-t border-white/8 pt-1.5">
                    <span className="text-[10px] text-emerald-300/90">
                      AI 隐藏隔离屏（ISO-WIN）免驱动可用
                    </span>
                    <button
                      type="button"
                      onClick={() => {
                        setTarget((prev) => ({ ...prev, display: 'ISO-WIN' }))
                        setDesktopPopover('none')
                        showToast('已切换到 Windows 零抢占隐藏隔离屏 (ISO-WIN)')
                      }}
                      className="shrink-0 rounded-md border border-emerald-400/35 bg-emerald-500/15 px-2 py-0.5 text-[10px] font-medium text-emerald-200 hover:bg-emerald-500/25"
                    >
                      切到 ISO-WIN
                    </button>
                  </div>
                )}
                {!virtualStatus.driverReady &&
                  (virtualStatus.needsAclRepair || virtualStatus.bundled) && (
                    <button
                      type="button"
                      disabled={virtualApplying}
                      onClick={async () => {
                        setVirtualApplying(true)
                        try {
                          await invokeDeviceAction('display.virtual.install', {
                            repairOnly: Boolean(virtualStatus.needsAclRepair),
                          })
                          showToast(
                            virtualStatus.needsAclRepair
                              ? 'ZakoVDD 驱动权限已修复'
                              : 'ZakoVDD 虚拟屏驱动安装成功',
                          )
                          await refreshVirtualDisplayStatus()
                        } catch (err) {
                          showToast(
                            err instanceof Error ? err.message : '驱动安装/修复失败',
                          )
                        } finally {
                          setVirtualApplying(false)
                        }
                      }}
                      className="mt-1.5 flex h-7 w-full items-center justify-center gap-1.5 rounded-lg border border-amber-400/40 bg-amber-500/15 text-[11px] font-medium text-amber-200 transition-colors hover:bg-amber-500/25 disabled:opacity-40"
                    >
                      {virtualApplying && <Loader2 size={11.5} className="animate-spin" />}
                      <span>
                        {virtualStatus.needsAclRepair
                          ? '一键修复 ZakoVDD 驱动权限'
                          : '一键安装内置 ZakoVDD 驱动'}
                      </span>
                    </button>
                  )}
              </div>
            ) : (
              <div className="text-[10px] text-slate-400">
                支持扩展/独占创建 1~4 块 2K/4K 虚拟屏，突破物理显示器 1080p 上限。
              </div>
            )}
          </div>

          <div className="mb-2.5">
            <div className="mb-1 text-[10px] text-slate-400">虚拟屏模式</div>
            <div className="grid grid-cols-3 gap-1">
              {(
                [
                  ['off', '物理屏'],
                  ['extend', '扩展虚拟屏'],
                  ['exclusive', '独占虚拟屏'],
                ] as const
              ).map(([mode, label]) => (
                <button
                  key={mode}
                  type="button"
                  onClick={() => setVirtualDraftMode(mode)}
                  className={`h-7 rounded-lg text-[11px] font-medium transition-colors ${
                    virtualDraftMode === mode
                      ? 'bg-violet-500/25 text-violet-100 ring-1 ring-violet-400/50'
                      : 'bg-white/[0.06] text-slate-300 hover:bg-white/12'
                  }`}
                >
                  {label}
                </button>
              ))}
            </div>
            <div className="mt-1 text-[10px] text-slate-500">
              {virtualDraftMode === 'off'
                ? '卸载全部虚拟屏并恢复远端物理显示器布局。'
                : virtualDraftMode === 'extend'
                  ? '保留远端物理屏，额外扩展高分虚拟显示器（支持多窗独立打开）。'
                  : '临时隐藏物理屏，仅保留高分虚拟屏（支持原生 2K/4K，断开/关闭后恢复）。'}
            </div>
          </div>

          {virtualDraftMode !== 'off' && (
            <>
              <div className="mb-2.5">
                <div className="mb-1 flex items-center justify-between text-[10px] text-slate-400">
                  <span>虚拟屏数量</span>
                  <span className="font-mono text-slate-500">{virtualDraftCount} 块</span>
                </div>
                <div className="grid grid-cols-4 gap-1">
                  {[1, 2, 3, 4].map((cnt) => (
                    <button
                      key={cnt}
                      type="button"
                      onClick={() => setVirtualDraftCount(cnt)}
                      className={`h-7 rounded-lg font-mono text-[11px] font-medium transition-colors ${
                        virtualDraftCount === cnt
                          ? 'bg-violet-500/25 text-violet-100 ring-1 ring-violet-400/50'
                          : 'bg-white/[0.06] text-slate-300 hover:bg-white/12'
                      }`}
                    >
                      {cnt} 屏
                    </button>
                  ))}
                </div>
              </div>

              <div className="mb-3">
                <div className="mb-1 text-[10px] text-slate-400">虚拟屏默认分辨率</div>
                <div className="grid grid-cols-4 gap-1">
                  {(
                    [
                      ['local', '本机'],
                      ['2k', '2K'],
                      ['4k', '4K'],
                      ['1080p', '1080P'],
                    ] as const
                  ).map(([resKey, label]) => (
                    <button
                      key={resKey}
                      type="button"
                      onClick={() => setVirtualDraftRes(resKey)}
                      className={`h-7 rounded-lg font-mono text-[11px] font-medium transition-colors ${
                        virtualDraftRes === resKey
                          ? 'bg-sky-500/25 text-sky-100 ring-1 ring-sky-400/50'
                          : 'bg-white/[0.06] text-slate-300 hover:bg-white/12'
                      }`}
                    >
                      {label}
                    </button>
                  ))}
                </div>
              </div>
            </>
          )}

          {virtualDraftMode === 'off' ? (
            <button
              type="button"
              disabled={virtualApplying}
              onClick={() => void handleApplyVirtualDisplays('off', false)}
              className="flex h-8 w-full items-center justify-center gap-1.5 rounded-lg bg-white/10 text-[11px] font-medium text-white transition-colors hover:bg-white/18 disabled:opacity-40"
            >
              {virtualApplying && <Loader2 size={12} className="animate-spin" />}
              <span>关闭虚拟屏并恢复物理屏</span>
            </button>
          ) : (
            <div className="grid grid-cols-2 gap-1.5">
              <button
                type="button"
                disabled={virtualApplying || virtualStatus?.driverReady === false}
                onClick={() => void handleApplyVirtualDisplays(virtualDraftMode, false)}
                className="flex h-8 items-center justify-center gap-1 rounded-lg border border-white/12 bg-white/[0.06] text-[11px] font-medium text-slate-100 transition-colors hover:bg-white/12 disabled:opacity-40"
              >
                {virtualApplying && <Loader2 size={12} className="animate-spin" />}
                <span>仅应用</span>
              </button>
              <button
                type="button"
                disabled={virtualApplying || virtualStatus?.driverReady === false}
                onClick={() => void handleApplyVirtualDisplays(virtualDraftMode, true)}
                className="flex h-8 items-center justify-center gap-1 rounded-lg bg-violet-600 text-[11px] font-medium text-white transition-colors hover:bg-violet-500 disabled:opacity-40"
              >
                {virtualApplying ? <Loader2 size={12} className="animate-spin" /> : <Columns2 size={12} />}
                <span>应用并多窗打开</span>
              </button>
            </div>
          )}

          {displays.length > 0 && (
            <div className="mt-3 border-t border-white/10 pt-2.5">
              <div className="mb-1.5 flex items-center justify-between text-[10px] text-slate-400">
                <span>当前活动屏幕（{displays.length}）</span>
                {displays.length > 1 && (
                  <button
                    type="button"
                    onClick={() => {
                      setDesktopPopover('none')
                      void handleOpenAllOtherDisplays()
                    }}
                    className="text-sky-300 hover:text-sky-200"
                  >
                    全部多窗展开 ↗
                  </button>
                )}
              </div>
              <div className="space-y-1">
                {displays.map((d) => (
                  <div
                    key={d.name}
                    className="flex items-center justify-between rounded-lg border border-white/8 bg-white/[0.03] px-2 py-1"
                  >
                    <button
                      type="button"
                      onClick={() => {
                        setTarget((prev) => ({ ...prev, display: d.name }))
                        setDesktopPopover('none')
                      }}
                      className="flex min-w-0 flex-1 items-center gap-1.5 text-left hover:text-white"
                    >
                      <span className="truncate font-mono text-[11px] text-slate-200">
                        {d.name.replace(/^\\\\\.\\/, '')}
                      </span>
                      {d.is_virtual && (
                        <span className="rounded bg-violet-500/25 px-1 text-[9px] text-violet-200">
                          虚拟
                        </span>
                      )}
                      {d.primary && (
                        <span className="rounded bg-sky-500/20 px-1 text-[9px] text-sky-200">
                          主屏
                        </span>
                      )}
                      <span className="ml-auto font-mono text-[10px] text-slate-400">
                        {d.width}×{d.height}
                      </span>
                    </button>
                    <button
                      type="button"
                      title="独立窗口打开"
                      onClick={() => {
                        setDesktopPopover('none')
                        void openDisplayWindow(d.name)
                      }}
                      className="ml-1.5 inline-flex h-5 w-5 shrink-0 items-center justify-center rounded text-slate-400 hover:bg-white/12 hover:text-white"
                    >
                      <ArrowUpRight size={12} />
                    </button>
                  </div>
                ))}
              </div>
            </div>
          )}

          {shuttleWindows.length > 0 && (
            <div className="mt-3 border-t border-white/10 pt-2.5">
              <div className="mb-1.5 flex items-center justify-between gap-1 text-[10px]">
                <span className="font-medium text-slate-300">
                  应用窗口穿梭（主屏 ↔ 虚拟屏）
                </span>
                <span
                  className={`rounded px-1.5 py-0.5 text-[9px] font-medium ${
                    shuttleMultiSeatAi
                      ? 'bg-emerald-500/20 text-emerald-300'
                      : 'bg-slate-600/30 text-slate-400'
                  }`}
                >
                  {shuttleMultiSeatAi ? '多 Seat 零抢占' : '单 Seat'}
                </span>
              </div>
              <div className="max-h-40 space-y-1 overflow-y-auto pr-0.5">
                {shuttleWindows.map((win) => (
                  <div
                    key={win.id}
                    className="flex items-center justify-between gap-1.5 rounded-lg border border-white/8 bg-white/[0.03] px-2 py-1"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="truncate text-[11px] font-medium text-slate-100">
                        {win.title || win.appId || `窗口 #${win.id}`}
                      </div>
                      <div className="flex items-center gap-1 text-[9.5px] text-slate-400">
                        <span className="truncate font-mono">{win.appId || 'wayland'}</span>
                        {win.output && (
                          <span
                            className={`rounded px-1 font-mono text-[9px] ${
                              win.onVirtual
                                ? 'bg-violet-500/25 text-violet-200'
                                : 'bg-white/10 text-slate-300'
                            }`}
                          >
                            {win.output}
                          </span>
                        )}
                      </div>
                    </div>
                    <button
                      type="button"
                      disabled={shuttleBusyId === win.id}
                      data-window-shuttle-id={win.id}
                      onClick={() =>
                        void handleShuttleWindow(win, win.onVirtual ? 'main' : 'virtual')
                      }
                      className={`shrink-0 rounded-md px-2 py-1 text-[10px] font-medium transition-colors disabled:opacity-40 ${
                        win.onVirtual
                          ? 'bg-sky-500/25 text-sky-200 hover:bg-sky-500/35'
                          : 'bg-violet-500/25 text-violet-200 hover:bg-violet-500/35'
                      }`}
                    >
                      {shuttleBusyId === win.id
                        ? '穿梭中…'
                        : win.onVirtual
                          ? '拉回主屏'
                          : '甩进虚拟屏'}
                    </button>
                  </div>
                ))}
              </div>
            </div>
          )}
        </div>
      )}

      {/* Popover: Stream Quality & Tuning */}
      {desktopPopover === 'settings' && (
        <div
          data-tauri-drag-region="false"
          data-no-drag="true"
          onPointerDown={(e) => e.stopPropagation()}
          className="absolute top-11 right-2 z-40 max-h-[calc(100vh-56px)] w-72 max-w-[calc(100vw-16px)] overflow-y-auto rounded-2xl border border-white/12 bg-[#0d1320]/96 p-3 text-xs text-slate-200 shadow-2xl backdrop-blur-xl sm:right-3"
        >
          <div className="mb-2.5 flex items-center justify-between">
            <span className="font-semibold text-white">画质、分辨率与缩放</span>
            <button
              type="button"
              onClick={() => setDesktopPopover('none')}
              className="inline-flex size-5 items-center justify-center rounded text-slate-400 hover:bg-white/10 hover:text-white"
            >
              <X size={12} />
            </button>
          </div>

          <div className="mb-3 rounded-xl border border-white/10 bg-black/35 px-2.5 py-2 font-mono text-[10px] text-slate-300">
            <div>
              实时：{desktopDims ? `${desktopDims} · ` : ''}
              {desktopTelemetry.fpsDisplay}
              {desktopTelemetry.bitrateDisplay ? ` · ${desktopTelemetry.bitrateDisplay}` : ''} ·{' '}
              {desktopTelemetry.backendLabel}
            </div>
            {meta?.source && (
              <div className="mt-0.5 truncate text-slate-400">管线：{meta.source}</div>
            )}
          </div>

          <div className="mb-3" data-tier-selector="settings">
            <div className="mb-1 flex items-center justify-between text-[10px]">
              <span className="text-slate-400">画质档位（5 档阶梯）</span>
              <span className={qualityTierMode !== 'auto' ? 'text-amber-300' : 'text-sky-300'}>
                {qualityTierMode !== 'auto'
                  ? `已锁定 ${QUALITY_TIERS[qualityTierMode].code}`
                  : '智能逐级'}
              </span>
            </div>
            <div className="grid grid-cols-3 gap-1">
              <button
                type="button"
                data-tier-select-settings="auto"
                onClick={() => handleSelectQualityTier('auto')}
                className={`h-7 rounded-lg text-[11px] font-medium transition-colors ${
                  qualityTierMode === 'auto'
                    ? 'bg-sky-500/25 text-sky-100 ring-1 ring-sky-400/50'
                    : 'bg-white/[0.06] text-slate-300 hover:bg-white/12'
                }`}
              >
                自动最优
              </button>
              {QUALITY_TIERS.map((tier) => {
                const selected = qualityTierMode === tier.index
                return (
                  <button
                    key={tier.code}
                    type="button"
                    data-tier-select-settings={String(tier.index)}
                    title={`${tier.code} ${tier.label} · ${tier.fps} FPS · ${tier.bitrateKbps / 1000}M${tier.losslessRefine ? ' · 4:4:4 无损文字' : ''}`}
                    onClick={() => handleSelectQualityTier(tier.index)}
                    className={`flex h-7 items-center justify-center gap-1 rounded-lg text-[11px] font-medium transition-colors ${
                      selected
                        ? 'bg-amber-500/22 text-amber-200 ring-1 ring-amber-400/55'
                        : 'bg-white/[0.06] text-slate-300 hover:bg-white/12'
                    }`}
                  >
                    {selected && <Lock size={9.5} className="shrink-0" />}
                    <span className="font-mono text-[10px] opacity-80">{tier.code}</span>
                    <span>{tier.shortLabel}</span>
                  </button>
                )
              })}
            </div>
            <div className="mt-1 text-[10px] text-slate-500">
              {qualityTierMode !== 'auto'
                ? `已锁定 ${QUALITY_TIERS[qualityTierMode].code} ${QUALITY_TIERS[qualityTierMode].label}（${QUALITY_TIERS[qualityTierMode].fps} FPS · ${QUALITY_TIERS[qualityTierMode].bitrateKbps / 1000}M${QUALITY_TIERS[qualityTierMode].losslessRefine ? ' · 4:4:4' : ''}），不会再自动跳档`
                : '默认按网络和设备智能逐级调整；选中具体档位后即锁定不跳档'}
            </div>
          </div>

          <div className="mb-2.5">
            <div className="mb-1 flex items-center justify-between text-[10px] text-slate-400">
              <span>实时切换分辨率</span>
              <span className="text-slate-500">免断线 · 关闭恢复</span>
            </div>
            <div className="grid grid-cols-3 gap-1">
              <button
                type="button"
                onClick={() => {
                  const local = getLocalScreenResolution()
                  const scale = selectedScalePercent ?? local.scalePercent
                  stageRef.current?.setResolution(local.width, local.height, scale)
                  showToast(`正在切换至本机分辨率 ${local.width}×${local.height}…`)
                }}
                className="h-7 rounded-lg bg-sky-500/20 text-[11px] font-medium text-sky-200 ring-1 ring-sky-400/35 transition-colors hover:bg-sky-500/30"
              >
                本机
              </button>
              {RESOLUTION_PRESETS.map((preset) => {
                const curW = meta?.imageWidth || meta?.screenWidth
                const curH = meta?.imageHeight || meta?.screenHeight
                const isCur = curW === preset.width && curH === preset.height
                return (
                  <button
                    key={preset.label}
                    type="button"
                    title={`${preset.width}×${preset.height}`}
                    onClick={() => {
                      stageRef.current?.setResolution(
                        preset.width,
                        preset.height,
                        selectedScalePercent ?? undefined,
                      )
                      showToast(`正在切换分辨率 ${preset.width}×${preset.height}…`)
                    }}
                    className={`h-7 rounded-lg font-mono text-[11px] font-medium transition-colors ${
                      isCur
                        ? 'bg-emerald-500/25 text-emerald-200 ring-1 ring-emerald-400/50'
                        : 'bg-white/[0.06] text-slate-300 hover:bg-white/12'
                    }`}
                  >
                    {preset.label}
                  </button>
                )
              })}
            </div>
            <button
              type="button"
              onClick={() => {
                setSelectedScalePercent(null)
                stageRef.current?.restoreResolution()
                showToast('正在恢复远端原始分辨率…')
              }}
              className="mt-1 h-6 w-full rounded-lg border border-white/10 bg-white/[0.03] text-[10px] text-slate-400 transition-colors hover:bg-white/10 hover:text-slate-200"
            >
              恢复远端原始分辨率与缩放
            </button>
          </div>

          <div className="mb-2.5">
            <div className="mb-1 text-[10px] text-slate-400">系统 DPI 缩放</div>
            <div className="grid grid-cols-5 gap-1">
              {SCALE_PRESETS.map((sc) => (
                <button
                  key={sc.label}
                  type="button"
                  onClick={() => {
                    setSelectedScalePercent(sc.value)
                    const curW = meta?.imageWidth || meta?.screenWidth || 0
                    const curH = meta?.imageHeight || meta?.screenHeight || 0
                    if (sc.value !== null && curW > 0 && curH > 0) {
                      stageRef.current?.setResolution(curW, curH, sc.value)
                      showToast(`正在切换系统缩放 ${sc.label}…`)
                    } else if (sc.value === null) {
                      showToast('系统缩放已设为自动')
                    }
                  }}
                  className={`h-7 rounded-lg font-mono text-[10px] font-medium transition-colors ${
                    selectedScalePercent === sc.value
                      ? 'bg-sky-500/25 text-sky-200 ring-1 ring-sky-400/50'
                      : 'bg-white/[0.06] text-slate-300 hover:bg-white/12'
                  }`}
                >
                  {sc.label}
                </button>
              ))}
            </div>
          </div>

          <div className="mb-2.5">
            <div className="mb-1 flex items-center justify-between text-[10px] text-slate-400">
              <span>目标帧率</span>
              <span className={qualityTierMode !== 'auto' ? 'text-amber-300/90' : ''}>
                {qualityTierMode !== 'auto'
                  ? `由 ${QUALITY_TIERS[qualityTierMode].code} 锁定 · ${QUALITY_TIERS[qualityTierMode].fps} FPS`
                  : '实时生效'}
              </span>
            </div>
            <div className={`grid grid-cols-4 gap-1 ${qualityTierMode !== 'auto' ? 'opacity-55' : ''}`}>
              {[30, 60, 90, 120].map((v) => (
                <button
                  key={v}
                  type="button"
                  onClick={() => {
                    setLiveFps(v)
                    showToast(
                      qualityTierMode !== 'auto'
                        ? `已保存自动模式帧率上限 ${v} FPS（当前仍锁定 ${QUALITY_TIERS[qualityTierMode].code}）`
                        : `目标帧率已切为 ${v} FPS`,
                    )
                  }}
                  className={`h-7 rounded-lg font-mono text-[11px] font-medium transition-colors ${
                    liveFps === v
                      ? 'bg-emerald-500/25 text-emerald-200 ring-1 ring-emerald-400/50'
                      : 'bg-white/[0.06] text-slate-300 hover:bg-white/12'
                  }`}
                >
                  {v}
                </button>
              ))}
            </div>
          </div>

          <div className="mb-2.5">
            <div className="mb-1 flex items-center justify-between text-[10px] text-slate-400">
              <span>码率上限 (Mbps)</span>
              <span className={qualityTierMode !== 'auto' ? 'text-amber-300/90' : 'text-slate-500'}>
                {qualityTierMode !== 'auto'
                  ? `由 ${QUALITY_TIERS[qualityTierMode].code} 锁定 · ${QUALITY_TIERS[qualityTierMode].bitrateKbps / 1000}M`
                  : '跨网流畅推荐 6–8M'}
              </span>
            </div>
            <div className={`grid grid-cols-6 gap-1 ${qualityTierMode !== 'auto' ? 'opacity-55' : ''}`}>
              {[4, 6, 8, 12, 20, 32].map((mbps) => (
                <button
                  key={mbps}
                  type="button"
                  onClick={() => {
                    setDesktopBitrateMbps(mbps)
                    showToast(
                      qualityTierMode !== 'auto'
                        ? `已保存自动模式码率上限 ${mbps}M（当前仍锁定 ${QUALITY_TIERS[qualityTierMode].code}）`
                        : `码率上限已切为 ${mbps} Mbps`,
                    )
                  }}
                  className={`h-7 rounded-lg font-mono text-[11px] font-medium transition-colors ${
                    desktopBitrateMbps === mbps
                      ? 'bg-emerald-500/25 text-emerald-200 ring-1 ring-emerald-400/50'
                      : 'bg-white/[0.06] text-slate-300 hover:bg-white/12'
                  }`}
                >
                  {mbps}M
                </button>
              ))}
            </div>
          </div>

          <div className="mb-3">
            <div className="mb-1 flex items-center justify-between text-[10px] text-slate-400">
              <span>自适应本地分辨率</span>
              <span className="font-mono text-[10px] text-slate-500">
                {typeof window !== 'undefined' && window.screen
                  ? `${Math.round(window.screen.width * (window.devicePixelRatio || 1))}×${Math.round(window.screen.height * (window.devicePixelRatio || 1))}`
                  : ''}
              </span>
            </div>
            <button
              type="button"
              onClick={() => {
                const next = !matchLocalResolution
                setMatchLocalResolution(next)
                if (!next) {
                  stageRef.current?.restoreResolution()
                }
                showToast(
                  next
                    ? '已开启匹配本地分辨率（断开自动恢复）'
                    : '已切回远端原始分辨率',
                )
              }}
              className={`flex h-8 w-full items-center justify-between rounded-lg border px-2.5 text-[11px] font-medium transition-colors ${
                matchLocalResolution
                  ? 'border-sky-400/45 bg-sky-500/20 text-sky-200'
                  : 'border-white/10 bg-white/[0.05] text-slate-300 hover:bg-white/10'
              }`}
            >
              <span>匹配本机分辨率（断开恢复）</span>
              <span className="font-mono text-[10px]">
                {matchLocalResolution ? '已开启' : '已关闭'}
              </span>
            </button>
          </div>

          <div className="mb-3">
            <div className="mb-1 flex items-center justify-between text-[10px] text-slate-400">
              <span>文字锐化 & 解码后端</span>
              <span className="font-mono text-[10px] text-slate-500">WebGL2 / MSE</span>
            </div>
            <div className="mb-1.5 flex items-center gap-1.5">
              <button
                type="button"
                onClick={() => {
                  setDesktopSharpen((v) => {
                    const next = !v
                    showToast(next ? '已开启 GPU 文字锐化增强' : '已关闭文字锐化')
                    return next
                  })
                }}
                className={`flex h-7 flex-1 items-center justify-between rounded-lg border px-2 text-[11px] font-medium transition-colors ${
                  desktopSharpen
                    ? 'border-emerald-400/45 bg-emerald-500/20 text-emerald-200'
                    : 'border-white/10 bg-white/[0.05] text-slate-300 hover:bg-white/10'
                }`}
              >
                <span>文字锐化</span>
                <span className="font-mono text-[10px]">{desktopSharpen ? '开' : '关'}</span>
              </button>
              <button
                type="button"
                onClick={() => {
                  if (qualityTierMode !== 'auto' || !autoBitrate) {
                    handleSelectQualityTier('auto')
                  } else {
                    handleSelectQualityTier(stats.adaptiveTier?.index ?? 0)
                  }
                }}
                className={`flex h-7 flex-1 items-center justify-between rounded-lg border px-2 text-[11px] font-medium transition-colors ${
                  autoBitrate && qualityTierMode === 'auto'
                    ? 'border-sky-400/45 bg-sky-500/20 text-sky-200'
                    : 'border-amber-400/35 bg-amber-500/12 text-amber-200 hover:bg-amber-500/20'
                }`}
              >
                <span>{qualityTierMode !== 'auto' ? '档位已锁定' : '智能降档'}</span>
                <span className="font-mono text-[10px]">
                  {autoBitrate && qualityTierMode === 'auto' ? '自动' : '锁定'}
                </span>
              </button>
            </div>
            <div className="grid grid-cols-3 gap-1">
              {(
                [
                  ['auto', '自动'],
                  ['webcodecs', 'WebGL2'],
                  ['mse', 'MSE 硬解'],
                ] as const
              ).map(([mode, label]) => (
                <button
                  key={mode}
                  type="button"
                  onClick={() => {
                    setDecoderPreference(mode)
                    showToast(`解码模式已切为 ${label}`)
                  }}
                  className={`h-7 rounded-lg text-[11px] font-medium transition-colors ${
                    decoderPreference === mode
                      ? 'bg-sky-500/25 text-sky-200 ring-1 ring-sky-400/50'
                      : 'bg-white/[0.06] text-slate-300 hover:bg-white/12'
                  }`}
                >
                  {label}
                </button>
              ))}
            </div>
          </div>

          <div className="mb-3">
            <div className="mb-1 flex items-center justify-between text-[10px] text-slate-400">
              <span>光标模式</span>
              <span className="font-mono text-[10px] text-slate-500">
                {localCursorMode ? '本地零延迟' : '远端原画单光标'}
              </span>
            </div>
            <div className="grid grid-cols-2 gap-1">
              <button
                type="button"
                onClick={() => {
                  setLocalCursorMode(false)
                  showToast('已切换远端原画单光标（防止双鼠标）')
                }}
                className={`h-7 rounded-lg text-[11px] font-medium transition-colors ${
                  !localCursorMode
                    ? 'bg-sky-500/25 text-sky-200 ring-1 ring-sky-400/50'
                    : 'bg-white/[0.06] text-slate-300 hover:bg-white/12'
                }`}
              >
                远端原画（推荐）
              </button>
              <button
                type="button"
                onClick={() => {
                  setLocalCursorMode(true)
                  showToast(
                    resolvedAsset?.host_platform === 'linux' ||
                      resolvedAsset?.host_platform === 'macos'
                      ? '已开启本地零延迟光标（当前远端暂不同步光标形状）'
                      : '已开启本地零延迟光标（需远端支持隐藏光标）',
                  )
                }}
                className={`h-7 rounded-lg text-[11px] font-medium transition-colors ${
                  localCursorMode
                    ? 'bg-sky-500/25 text-sky-200 ring-1 ring-sky-400/50'
                    : 'bg-white/[0.06] text-slate-300 hover:bg-white/12'
                }`}
              >
                本地零延迟
              </button>
            </div>
          </div>

          <div className="mb-3">
            <div className="mb-1 flex items-center justify-between text-[10px] text-slate-400">
              <span>滚轮方向 & 焦点接管</span>
              <span className="font-mono text-[10px] text-slate-500">双击 Win 退回本机</span>
            </div>
            <div className="mb-1.5 grid grid-cols-2 gap-1">
              <button
                type="button"
                onClick={() => {
                  setInvertScroll(false)
                  showToast('滚轮方向：标准滚动')
                }}
                className={`h-7 rounded-lg text-[11px] font-medium transition-colors ${
                  !invertScroll
                    ? 'bg-sky-500/25 text-sky-200 ring-1 ring-sky-400/50'
                    : 'bg-white/[0.06] text-slate-300 hover:bg-white/12'
                }`}
              >
                标准滚轮
              </button>
              <button
                type="button"
                onClick={() => {
                  setInvertScroll(true)
                  showToast('滚轮方向：反向（自然滚动）')
                }}
                className={`h-7 rounded-lg text-[11px] font-medium transition-colors ${
                  invertScroll
                    ? 'bg-sky-500/25 text-sky-200 ring-1 ring-sky-400/50'
                    : 'bg-white/[0.06] text-slate-300 hover:bg-white/12'
                }`}
              >
                反向滚轮
              </button>
            </div>
            <button
              type="button"
              onClick={() => {
                setFullscreenAutoGrab((v) => {
                  const next = !v
                  showToast(
                    next
                      ? '已开启全屏自动锁定键鼠焦点（双击 Win 退回本机）'
                      : '已关闭全屏自动锁定键鼠焦点',
                  )
                  return next
                })
              }}
              className={`flex h-7 w-full items-center justify-between rounded-lg border px-2.5 text-[11px] font-medium transition-colors ${
                fullscreenAutoGrab
                  ? 'border-emerald-400/45 bg-emerald-500/20 text-emerald-200'
                  : 'border-white/10 bg-white/[0.05] text-slate-300 hover:bg-white/10'
              }`}
            >
              <span>全屏自动锁定键盘与 Win 键</span>
              <span className="font-mono text-[10px]">{fullscreenAutoGrab ? '开' : '关'}</span>
            </button>
          </div>

          <div className="mb-3">
            <div className="mb-1 text-[10px] text-slate-400">画面比例</div>
            <div className="grid grid-cols-3 gap-1">
              {(
                [
                  ['contain', '完整适应'],
                  ['cover', '裁边满屏'],
                  ['stretch', '拉伸铺满'],
                ] as const
              ).map(([mode, label]) => (
                <button
                  key={mode}
                  type="button"
                  onClick={() => setFitMode(mode)}
                  className={`h-7 rounded-lg text-[11px] font-medium transition-colors ${
                    fitMode === mode
                      ? 'bg-sky-500/25 text-sky-200 ring-1 ring-sky-400/50'
                      : 'bg-white/[0.06] text-slate-300 hover:bg-white/12'
                  }`}
                >
                  {label}
                </button>
              ))}
            </div>
          </div>

          <div className="grid grid-cols-2 gap-1.5 border-t border-white/10 pt-2.5">
            <button
              type="button"
              onClick={() => {
                stageRef.current?.requestKeyframe()
                showToast('已请求刷新关键帧')
              }}
              className="h-7 rounded-lg border border-white/10 bg-white/[0.05] text-[11px] text-slate-200 hover:bg-white/10"
            >
              刷新关键帧
            </button>
            <button
              type="button"
              onClick={() => {
                stageRef.current?.resetInputs()
                showToast('已重置远端键鼠状态')
              }}
              className="h-7 rounded-lg border border-white/10 bg-white/[0.05] text-[11px] text-slate-200 hover:bg-white/10"
            >
              重置键鼠
            </button>
          </div>
        </div>
      )}
    </header>
  )

  return (
    <div
      ref={rootRef}
      onMouseEnter={() => {
        setPipHovered(true)
        lastActivityAtRef.current = Date.now()
        setIdleCountdownSec(null)
      }}
      onMouseLeave={() => setPipHovered(false)}
      className="relative flex h-screen w-screen flex-col overflow-hidden bg-[#070a11] text-slate-100 select-none"
    >
      {hideDesktopHeader && !fsHeaderVisible && desktopPopover === 'none' && !rdpPopoverOpen && (
        <div className="pointer-events-none fixed top-0 right-0 left-0 z-40 h-12">
          <div
            style={{
              left: `${isFullscreen || !isDesktopNative ? fsPillXPercent : 50}%`,
              transform: 'translateX(-50%)',
            }}
            className="absolute top-0 flex flex-col items-center"
          >
            <button
              type="button"
              data-fs-edge-pill="true"
              data-tauri-drag-region={isDesktopNative && !isFullscreen ? 'deep' : undefined}
              aria-label="展开顶部控制栏"
              title={
                isFullscreen || !isDesktopNative
                  ? '点击或下拉展开控制栏 · 左右拖动贴边换位 · 双击居中复位'
                  : '点击展开控制栏 · 拖拽移动窗口'
              }
              onMouseEnter={handleFsPillMouseEnter}
              onMouseLeave={handleFsPillMouseLeave}
              onDoubleClick={handleFsPillDoubleClick}
              onPointerDown={handleFsPillPointerDown}
              onPointerMove={handleFsPillPointerMove}
              onPointerUp={handleFsPillPointerUp}
              onPointerCancel={handleFsPillPointerCancel}
              className={`group pointer-events-auto flex items-center justify-center gap-1.5 rounded-b-full border-x border-b border-white/15 bg-[#0b101b]/55 px-3 pb-[2px] shadow-[0_2px_10px_rgba(0,0,0,0.35)] backdrop-blur-md transition-[opacity,background-color,height] duration-150 ${
                fsPillDragging
                  ? 'h-[16px] min-w-[82px] cursor-grabbing bg-[#0b101b]/85 opacity-100'
                  : isFullscreen
                    ? 'h-[12px] min-w-[76px] cursor-pointer opacity-60 hover:h-[16px] hover:bg-[#0b101b]/80 hover:opacity-100'
                    : 'h-[10px] min-w-[68px] cursor-pointer opacity-35 hover:h-[16px] hover:bg-[#0b101b]/80 hover:opacity-100'
              }`}
            >
              {pillHealthLevel !== 'ok' && (
                <span
                  aria-hidden
                  className={`h-1.5 w-1.5 shrink-0 rounded-full ${
                    pillHealthLevel === 'error'
                      ? 'bg-red-400 animate-pulse'
                      : 'bg-amber-400 animate-pulse'
                  }`}
                />
              )}
              <span
                className={`block h-[3px] rounded-full bg-white/85 shadow-[0_0_6px_rgba(255,255,255,0.45)] transition-all duration-150 ${
                  fsPillDragging
                    ? 'w-14 bg-white'
                    : 'w-11 group-hover:w-14 group-hover:bg-white'
                }`}
              />
            </button>
            {fsPillHoverPreview && !fsPillDragging && (
              <div
                data-fs-edge-preview="true"
                className="pointer-events-none mt-1.5 whitespace-nowrap rounded-full border border-white/12 bg-[#0b101b]/88 px-2.5 py-0.5 font-mono text-[10px] text-slate-200 shadow-lg backdrop-blur-md tabular-nums"
              >
                {compactFpsText}
                {desktopTelemetry.rttDisplay ? ` · ${desktopTelemetry.rttDisplay}` : ''}
                {stats.rgb444Active ? ' · 4:4:4' : ''}
                <span className="ml-1.5 font-sans text-slate-400">点按展开</span>
              </div>
            )}
          </div>
        </div>
      )}

      {desktopHeaderContent}

      <main
        onPointerDown={() => {
          if (desktopPopover !== 'none') setDesktopPopover('none')
          if (rdpPopoverOpen) setRdpPopoverOpen(false)
          if (hideDesktopHeader && fsHeaderVisible) closeFsHeader()
        }}
        onDoubleClick={() => {
          if (isCompactPip && !interactive && resolvedAsset) {
            setInteractive(true)
            stageRef.current?.sendControl('human_takeover', undefined, '双击小窗接管')
            showToast('已进入接管模式，操作完点「交还 AI」恢复')
          }
        }}
        className="relative flex min-h-0 flex-1 flex-col bg-black"
      >
        {resolvedAsset ? (
          <VirtualScreenStage
            ref={stageRef}
            asset={resolvedAsset}
            display={target.display}
            displayId={target.displayId}
            fps={liveFps}
            quality={82}
            bitrateMbps={desktopBitrateMbps}
            fitMode={fitMode}
            matchLocalResolution={matchLocalResolution}
            touchRightClickMode={touchRightClickMode}
            audioEnabled={remoteAudioEnabled}
            sharpen={desktopSharpen}
            autoBitrate={autoBitrate}
            qualityTierMode={qualityTierMode}
            decoderPreference={decoderPreference}
            localCursorMode={localCursorMode}
            invertScroll={invertScroll}
            keyboardGrabActive={keyboardGrabActive}
            onKeyboardGrabRelease={() => {
              setKeyboardGrabActive(false)
              if (isFullscreen) setGrabReleasedInFs(true)
              showToast('已双击 Win 退回本机焦点（点击画面可重新接管）')
            }}
            onReleaseControl={() => {
              setInteractive(false)
              setKeyboardGrabActive(false)
              if (isFullscreen) setGrabReleasedInFs(true)
              showToast('已双击 Alt 释放鼠键控制（已切为只读，点击「只读」可恢复）')
            }}
            onKeyboardGrabReacquire={() => {
              if (isFullscreen && fullscreenAutoGrab && grabReleasedInFs) {
                setGrabReleasedInFs(false)
                setKeyboardGrabActive(true)
                showToast('已恢复远端键鼠接管（双击 Win 退回本机）')
              }
            }}
            onBeforeRemotePaste={handleBeforeRemotePaste}
            onAfterRemoteCopy={handleAfterRemoteCopy}
            interactive={interactive}
            active
            compact={false}
            onMetaChange={setMeta}
            onControlChange={(ctrl, nextDisplays) => {
              setControlState(ctrl)
              if (Array.isArray(nextDisplays)) {
                setDisplays(nextDisplays)
              }
            }}
            onStatusChange={setStreamStatus}
            onStatsChange={setStats}
            onNotice={showToast}
          />
        ) : (
          <div className="flex flex-1 items-center justify-center text-xs text-slate-400">
            未指定远程控制目标设备
          </div>
        )}

        {isCompactPip && streamStatus === 'live' && (
          <div className="pointer-events-none absolute right-2 bottom-2 left-2 z-20 flex items-center justify-between gap-2">
            <span className="truncate rounded-full border border-white/12 bg-black/70 px-2.5 py-0.5 text-[10px] text-slate-200 backdrop-blur-md">
              {isHumanTakeover
                ? '人工接管中 · 点右上角「交还 AI」恢复'
                : interactive
                  ? '交互已开启 · 双击 Alt 切回只读'
                  : isIsolatedScreen
                    ? '观看模式（零抢主屏鼠标）· 双击画面接管'
                    : '观看模式 · 双击画面接管'}
            </span>
            {idleCountdownSec !== null && (
              <span className="shrink-0 rounded-full border border-sky-400/30 bg-black/75 px-2 py-0.5 text-[10px] text-sky-200 backdrop-blur-md">
                {idleCountdownSec}s 后自动收起
              </span>
            )}
          </div>
        )}

        {toast && (
          <div
            data-remote-toast="true"
            className={`pointer-events-none absolute left-1/2 z-30 -translate-x-1/2 rounded-full border border-white/14 bg-[#0c1220]/92 px-3.5 py-1.5 text-[11px] text-slate-100 shadow-[0_8px_28px_rgba(0,0,0,0.55)] backdrop-blur-xl ${
              isCompactPip ? 'bottom-11' : 'bottom-5'
            }`}
          >
            {toast}
          </div>
        )}
      </main>

      {/* Mobile / Narrow Web Touch Control Bar (hidden in compact desktop PiP) */}
      {!isFullscreen && !isCompactPip && (
        <div className="flex h-10 shrink-0 items-center justify-between gap-1 border-t border-white/[0.08] bg-[#0b101b]/95 px-2 text-[11px] text-slate-200 sm:hidden">
          <div className="flex items-center gap-1">
            <button
              type="button"
              onClick={() => setTouchRightClickMode((v) => !v)}
              className={`inline-flex h-7 items-center gap-1 rounded-lg border px-2 font-medium transition-colors ${
                touchRightClickMode
                  ? 'border-amber-400/50 bg-amber-500/20 text-amber-200'
                  : 'border-white/10 bg-white/[0.04] text-slate-300'
              }`}
            >
              <span>{touchRightClickMode ? '右键模式' : '左键(长按右键)'}</span>
            </button>
            <button
              type="button"
              onClick={() => setShowTextBar((v) => !v)}
              className={`inline-flex h-7 items-center gap-1 rounded-lg border px-2 ${
                showTextBar
                  ? 'border-sky-400/45 bg-sky-500/20 text-sky-100'
                  : 'border-white/10 bg-white/[0.04] text-slate-300'
              }`}
            >
              <Keyboard size={12} />
              <span>输入</span>
            </button>
          </div>
          <div className="flex items-center gap-1">
            <button
              type="button"
              onClick={() => setDesktopPopover((p) => (p === 'keys' ? 'none' : 'keys'))}
              className="inline-flex h-7 items-center gap-1 rounded-lg border border-white/10 bg-white/[0.04] px-2 text-slate-300"
            >
              <Command size={12} />
              <span>快捷键</span>
            </button>
            <button
              type="button"
              onClick={() => setDesktopPopover((p) => (p === 'clipboard' ? 'none' : 'clipboard'))}
              className="inline-flex h-7 items-center gap-1 rounded-lg border border-white/10 bg-white/[0.04] px-2 text-slate-300"
            >
              <Clipboard size={12} />
            </button>
          </div>
        </div>
      )}

      {showTextBar && (
        <footer className="flex h-10 shrink-0 items-center gap-1.5 border-t border-white/[0.08] bg-[#0b101b]/95 px-3 backdrop-blur-xl">
          <form onSubmit={handleSendDesktopText} className="flex min-w-0 flex-1 items-center gap-1.5">
            <input
              type="text"
              value={textDraft}
              onChange={(e) => setTextDraft(e.target.value)}
              disabled={!interactive || !resolvedAsset}
              placeholder="输入中文/文本并回车发送到远端焦点窗口…"
              className="h-7 min-w-0 flex-1 rounded-lg border border-white/10 bg-black/40 px-2.5 text-xs text-white placeholder:text-slate-500 focus:border-sky-400/60 focus:outline-none disabled:opacity-40"
            />
            <button
              type="submit"
              disabled={!interactive || !resolvedAsset || !textDraft.trim()}
              title="发送文本并回车"
              className="inline-flex h-7 shrink-0 items-center gap-1 rounded-lg bg-sky-600 px-2.5 text-[11px] font-medium text-white hover:bg-sky-500 disabled:opacity-40"
            >
              <Send size={11.5} />
              <span>发送</span>
            </button>
          </form>

          <div className="flex shrink-0 items-center gap-1">
            <button
              type="button"
              disabled={!interactive || !resolvedAsset}
              onClick={() => sendDesktopKey('Escape', 'Esc', false)}
              className="inline-flex h-7 items-center rounded-lg border border-white/10 bg-white/[0.05] px-2 font-mono text-[11px] text-slate-200 hover:bg-white/12 disabled:opacity-40"
            >
              Esc
            </button>
            <button
              type="button"
              disabled={!interactive || !resolvedAsset}
              onClick={() => sendDesktopKey('Super_L', 'Win 键', false)}
              className="inline-flex h-7 items-center rounded-lg border border-white/10 bg-white/[0.05] px-2 font-mono text-[11px] text-slate-200 hover:bg-white/12 disabled:opacity-40"
            >
              Win
            </button>
          </div>
        </footer>
      )}
    </div>
  )
}
