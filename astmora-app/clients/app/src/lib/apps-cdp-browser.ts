export const APPS_BROWSER_AGENT_ID = 'apps'
export const APPS_WEB_RENDER_MODE_KEY = 'astmora.apps.webRenderMode.v1'

export type AppsWebRenderMode = 'cdp' | 'iframe'
export type CdpTabSyncAction = 'activate' | 'open_new' | 'navigate_in_place'

export type CdpStreamPrefs = {
  format?: 'jpeg' | 'png'
  quality?: number
  maxDpr: number
}

const REMOTE_CDP_STREAM_QUALITY = 78
const REMOTE_CDP_MAX_DPR = 1.5
const LOCAL_CDP_MAX_DPR = 3

const SPECIAL_KEY_MAP: Record<string, string> = {
  Enter: 'enter',
  Escape: 'escape',
  Tab: 'tab',
  Backspace: 'backspace',
  Delete: 'delete',
  PageUp: 'page_up',
  PageDown: 'page_down',
  Home: 'home',
  End: 'end',
  ArrowUp: 'up',
  ArrowDown: 'down',
  ArrowLeft: 'left',
  ArrowRight: 'right',
}

type StorageReaderLike = Pick<Storage, 'getItem'>
type StorageWriterLike = Pick<Storage, 'setItem'>

function getDefaultLocalStorage(): Storage | null {
  if (typeof window === 'undefined') return null
  try {
    return window.localStorage
  } catch {
    return null
  }
}

export function appendBrowserAgentQuery(path: string, agentId = APPS_BROWSER_AGENT_ID): string {
  const sep = path.includes('?') ? '&' : '?'
  return `${path}${sep}agent_id=${encodeURIComponent(agentId)}`
}

export function resolveCdpStreamPrefs(isRemoteHost: boolean): CdpStreamPrefs {
  if (isRemoteHost) {
    return {
      format: 'jpeg',
      quality: REMOTE_CDP_STREAM_QUALITY,
      maxDpr: REMOTE_CDP_MAX_DPR,
    }
  }
  return { maxDpr: LOCAL_CDP_MAX_DPR }
}

export function appendCdpStreamPrefsQuery(path: string, isRemoteHost: boolean): string {
  const prefs = resolveCdpStreamPrefs(isRemoteHost)
  if (!prefs.format) return path
  const sep = path.includes('?') ? '&' : '?'
  const qualityPart = prefs.quality ? `&quality=${prefs.quality}` : ''
  return `${path}${sep}format=${prefs.format}${qualityPart}`
}

export function computeCdpStreamReconnectDelayMs(attempt: number): number {
  const step = Math.max(0, Math.min(6, Math.floor(attempt)))
  return Math.min(8000, 600 * 2 ** step)
}

function isLoopbackHostname(hostname: string): boolean {
  const h = hostname.trim().toLowerCase()
  return h === 'localhost' || h === '127.0.0.1' || h === '0.0.0.0' || h === '[::1]' || h === '::1'
}

/**
 * When Desktop Native WebView is connected to a remote host ("接入主机模式"), rewrites
 * remote-host loopback URLs (`http://localhost:5173/...`, `http://127.0.0.1:3000/...`) through
 * the host's `/api/preview/proxy/{port}/...` endpoint so they render natively at 60fps without
 * falling back to CDP screencast streaming. Skips rewriting if the target port matches the
 * local Mesh loopback tunnel (`serverBaseUrl`) or already targets `/api/preview/proxy/`.
 */
export function rewriteRemoteHostLocalUrl(
  rawUrl: string,
  opts: {
    isRemoteHost: boolean
    serverBaseUrl?: string
    apiUrlBuilder: (path: string) => string
  },
): string {
  if (!opts.isRemoteHost || !rawUrl) return rawUrl
  let parsed: URL
  try {
    parsed = new URL(rawUrl)
  } catch {
    return rawUrl
  }
  if (parsed.protocol !== 'http:') return rawUrl
  if (!isLoopbackHostname(parsed.hostname)) return rawUrl
  if (parsed.pathname.startsWith('/api/preview/proxy/')) return rawUrl

  const port = Number(parsed.port)
  if (!Number.isInteger(port) || port < 1024 || port > 65535) return rawUrl

  if (opts.serverBaseUrl) {
    try {
      const serverParsed = new URL(opts.serverBaseUrl)
      if (isLoopbackHostname(serverParsed.hostname) && Number(serverParsed.port) === port) {
        return rawUrl
      }
    } catch {
      // Ignore malformed serverBaseUrl.
    }
  }

  const trimmedPath = parsed.pathname.replace(/^\/+/, '')
  const proxyPath = trimmedPath
    ? `/api/preview/proxy/${port}/${trimmedPath}${parsed.search}`
    : `/api/preview/proxy/${port}${parsed.search}`
  const built = opts.apiUrlBuilder(proxyPath)
  return parsed.hash ? `${built}${parsed.hash}` : built
}

export function computeCdpViewportSize(
  rect: { width: number; height: number },
  rawDpr = 1,
  maxDpr = LOCAL_CDP_MAX_DPR,
): { width: number; height: number; dpr: number } | null {
  if (
    !Number.isFinite(rect.width) ||
    !Number.isFinite(rect.height) ||
    rect.width < 100 ||
    rect.height < 100
  ) {
    return null
  }
  const width = Math.max(320, Math.min(2560, Math.round(rect.width)))
  const height = Math.max(240, Math.min(2400, Math.round(rect.height)))
  const dprCandidate = Number.isFinite(rawDpr) && rawDpr > 0 ? rawDpr : 1
  const dprCap = Number.isFinite(maxDpr) && maxDpr >= 1 ? Math.min(LOCAL_CDP_MAX_DPR, maxDpr) : LOCAL_CDP_MAX_DPR
  const dpr = Math.min(dprCap, Math.max(1, Number(dprCandidate.toFixed(2))))
  return { width, height, dpr }
}

export function mapCdpCanvasCoords(
  clientX: number,
  clientY: number,
  rect: { left: number; top: number; width: number; height: number },
  viewportWidth: number,
  viewportHeight: number,
): { x: number; y: number } | null {
  if (
    !Number.isFinite(clientX) ||
    !Number.isFinite(clientY) ||
    !Number.isFinite(rect.left) ||
    !Number.isFinite(rect.top) ||
    !Number.isFinite(rect.width) ||
    !Number.isFinite(rect.height) ||
    rect.width <= 0 ||
    rect.height <= 0 ||
    !Number.isFinite(viewportWidth) ||
    !Number.isFinite(viewportHeight) ||
    viewportWidth <= 0 ||
    viewportHeight <= 0
  ) {
    return null
  }
  const rawX = ((clientX - rect.left) * viewportWidth) / rect.width
  const rawY = ((clientY - rect.top) * viewportHeight) / rect.height
  const x = Math.max(0, Math.min(viewportWidth, rawX))
  const y = Math.max(0, Math.min(viewportHeight, rawY))
  return {
    x: Math.round(x * 10) / 10,
    y: Math.round(y * 10) / 10,
  }
}

export function mouseButtonName(button: number): 'left' | 'middle' | 'right' {
  if (button === 2) return 'right'
  if (button === 1) return 'middle'
  return 'left'
}

export function formatCdpKeyCombo(event: {
  key: string
  ctrlKey: boolean
  metaKey: boolean
  altKey: boolean
  shiftKey: boolean
}): string | null {
  const mods: string[] = []
  if (event.ctrlKey) mods.push('Control')
  if (event.metaKey) mods.push('Meta')
  if (event.altKey) mods.push('Alt')
  if (event.shiftKey) mods.push('Shift')

  const special = SPECIAL_KEY_MAP[event.key]
  if (special) {
    return mods.length > 0 ? `${mods.join('+')}+${special}` : special
  }
  if (mods.length > 0 && event.key.length === 1 && (event.ctrlKey || event.metaKey || event.altKey)) {
    return `${mods.join('+')}+${event.key}`
  }
  return null
}

export function readAppsWebRenderMode(
  storage: StorageReaderLike | null = getDefaultLocalStorage(),
): AppsWebRenderMode {
  if (!storage) return 'cdp'
  try {
    return storage.getItem(APPS_WEB_RENDER_MODE_KEY) === 'iframe' ? 'iframe' : 'cdp'
  } catch {
    return 'cdp'
  }
}

export function writeAppsWebRenderMode(
  mode: AppsWebRenderMode,
  storage: StorageWriterLike | null = getDefaultLocalStorage(),
): void {
  if (!storage) return
  try {
    storage.setItem(APPS_WEB_RENDER_MODE_KEY, mode)
  } catch {
    // Ignore storage quota or privacy restrictions.
  }
}

export function resolveCdpTabSyncAction(opts: {
  cdpTabId?: string
  forceNavigate: boolean
}): CdpTabSyncAction {
  if (!opts.cdpTabId?.trim()) return 'open_new'
  if (opts.forceNavigate) return 'navigate_in_place'
  return 'activate'
}

export function shouldAcceptCdpFrameSize(
  bitmap: { width: number; height: number },
  stageRect: { width: number; height: number },
): boolean {
  if (
    !Number.isFinite(bitmap.width) ||
    !Number.isFinite(bitmap.height) ||
    bitmap.width <= 0 ||
    bitmap.height <= 0
  ) {
    return false
  }
  if (
    !Number.isFinite(stageRect.width) ||
    !Number.isFinite(stageRect.height) ||
    stageRect.width < 100 ||
    stageRect.height < 100
  ) {
    return true
  }
  const bitmapAspect = bitmap.width / bitmap.height
  const stageAspect = stageRect.width / stageRect.height
  return Math.abs(bitmapAspect - stageAspect) / stageAspect <= 0.04
}
