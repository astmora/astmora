import { domToCanvas } from 'modern-screenshot'

import { apiUrl, isTauriDesktop } from './server-base'

export type DesktopImagePayload = {
  mime_type?: string
  file_name?: string
  data_base64?: string
}

type TauriInvoke = <T = unknown>(cmd: string, args?: Record<string, unknown>) => Promise<T>

function getTauriInvoke(): TauriInvoke | null {
  if (typeof window === 'undefined') return null
  if (!isTauriDesktop()) return null
  const win = window as unknown as {
    __TAURI__?: { core?: { invoke?: TauriInvoke } }
    __TAURI_INTERNALS__?: { invoke?: TauriInvoke }
  }
  const fn = win.__TAURI__?.core?.invoke ?? win.__TAURI_INTERNALS__?.invoke
  return typeof fn === 'function' ? fn : null
}

export function desktopPayloadToFile(payload: DesktopImagePayload, fallbackName: string): File {
  const b64 = (payload.data_base64 ?? '').trim()
  if (!b64) throw new Error('没有截到画面')
  const binary = atob(b64)
  const bytes = new Uint8Array(binary.length)
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i)
  }
  const mime = (payload.mime_type || 'image/png').trim() || 'image/png'
  const name = (payload.file_name || fallbackName).trim() || fallbackName
  return new File([bytes], name, { type: mime, lastModified: Date.now() })
}

export const SHELL_SCREENSHOT_UNAVAILABLE = 'SHELL_SCREENSHOT_UNAVAILABLE'

export type ScreenshotCrop = {
  x: number
  y: number
  width: number
  height: number
}

const MIN_CROP = 8

export function cropIsValid(crop: ScreenshotCrop | null): crop is ScreenshotCrop {
  return !!crop && crop.width >= MIN_CROP && crop.height >= MIN_CROP
}

export function screenshotName(when = new Date()) {
  const pad = (value: number) => String(value).padStart(2, '0')
  return `截图-${when.getFullYear()}${pad(when.getMonth() + 1)}${pad(when.getDate())}-${pad(when.getHours())}${pad(when.getMinutes())}${pad(when.getSeconds())}.png`
}

/** Viewport crop. Null means the whole visible page, not a system display share. */
export function viewportCrop(crop: ScreenshotCrop | null): ScreenshotCrop {
  const view = crop ?? {
    x: 0,
    y: 0,
    width: window.innerWidth,
    height: window.innerHeight,
  }
  const left = clamp(view.x, 0, window.innerWidth)
  const top = clamp(view.y, 0, window.innerHeight)
  const right = clamp(view.x + view.width, 0, window.innerWidth)
  const bottom = clamp(view.y + view.height, 0, window.innerHeight)
  return {
    x: left,
    y: top,
    width: Math.max(0, right - left),
    height: Math.max(0, bottom - top),
  }
}

export function canvasCropRect(
  crop: ScreenshotCrop,
  element: Pick<DOMRect, 'left' | 'top' | 'width' | 'height'>,
  canvas: { width: number; height: number },
): ScreenshotCrop {
  const scaleX = canvas.width / Math.max(1, element.width)
  const scaleY = canvas.height / Math.max(1, element.height)
  const x = (crop.x - element.left) * scaleX
  const y = (crop.y - element.top) * scaleY
  const right = clamp(Math.ceil(x + crop.width * scaleX), 0, canvas.width)
  const bottom = clamp(Math.ceil(y + crop.height * scaleY), 0, canvas.height)
  const sx = clamp(Math.floor(x), 0, Math.max(0, canvas.width - 1))
  const sy = clamp(Math.floor(y), 0, Math.max(0, canvas.height - 1))
  return {
    x: sx,
    y: sy,
    width: Math.max(1, right - sx),
    height: Math.max(1, bottom - sy),
  }
}

export async function captureViewport(crop: ScreenshotCrop | null): Promise<File> {
  const view = viewportCrop(crop)
  if (!cropIsValid(view)) throw new Error('选区太小')
  const root = document.getElementById('root') ?? document.body
  const scale = Math.min(2, Math.max(1, window.devicePixelRatio || 1))
  let canvas: HTMLCanvasElement
  try {
    canvas = await domToCanvas(root, {
      scale,
      backgroundColor: paintedBackground(),
      timeout: 8000,
      font: false,
      filter: (node) => !isScreenshotUi(node),
      features: { restoreScrollPosition: true },
    })
  } catch (caught) {
    if (caught instanceof Error && (caught.message === '选区太小' || caught.message === '没有截到画面')) throw caught
    throw new Error('页面截图失败')
  }
  if (canvas.width < 2 || canvas.height < 2) throw new Error('没有截到画面')
  const mapped = canvasCropRect(view, root.getBoundingClientRect(), canvas)
  if (mapped.width < 2 || mapped.height < 2) throw new Error('没有截到画面')
  const blob = await canvasBlob(cropCanvas(canvas, mapped))
  return new File([blob], screenshotName(), { type: 'image/png' })
}

function cropCanvas(source: HTMLCanvasElement, crop: ScreenshotCrop) {
  const canvas = document.createElement('canvas')
  canvas.width = crop.width
  canvas.height = crop.height
  const context = canvas.getContext('2d')
  if (!context) throw new Error('没有截到画面')
  context.drawImage(source, crop.x, crop.y, crop.width, crop.height, 0, 0, crop.width, crop.height)
  return canvas
}

function paintedBackground() {
  const color = getComputedStyle(document.body).backgroundColor
  if (!color || color === 'transparent' || color === 'rgba(0, 0, 0, 0)') return '#ffffff'
  return color
}

function isScreenshotUi(node: Node) {
  return node instanceof Element && Boolean(node.closest('[data-screenshot-ui]'))
}

function clamp(value: number, min: number, max: number) {
  return Math.min(max, Math.max(min, value))
}

function canvasBlob(canvas: HTMLCanvasElement) {
  return new Promise<Blob>((resolve, reject) => {
    canvas.toBlob((blob) => (blob ? resolve(blob) : reject(new Error('没有截到画面'))), 'image/png')
  })
}

const SHELL_IMAGE_BYTES = 8 * 1024 * 1024

/** Native desktop (Tauri) or local Linux shell capture, not a DOM redraw. */
export function usesDesktopShellScreenshot() {
  if (isTauriDesktop()) return true
  if (typeof navigator === 'undefined') return false
  const ua = navigator.userAgent || ''
  if (/Android/i.test(ua)) return false
  const platform =
    (navigator as Navigator & { userAgentData?: { platform?: string } }).userAgentData?.platform ||
    navigator.platform ||
    ''
  if (/linux/i.test(platform) || /linux|x11/i.test(ua)) return true
  const host = location.hostname
  return host === 'localhost' || host === '127.0.0.1' || host === '::1' || host === '[::1]'
}

/** Read an image from the OS clipboard via Tauri (fixes WebKit2GTK/Wayland empty paste events). */
export async function readDesktopClipboardImage(): Promise<File | null> {
  if (!isTauriDesktop()) return null
  const invoke = getTauriInvoke()
  if (!invoke) return null
  const payload = await invoke<DesktopImagePayload | null>('desktop_read_clipboard_image')
  if (!payload || !payload.data_base64) return null
  return desktopPayloadToFile(payload, screenshotName())
}

/** Real screen region from the desktop shell. Null means the person cancelled. */
export async function captureShellRegion(): Promise<File | null> {
  if (isTauriDesktop()) {
    const invoke = getTauriInvoke()
    if (!invoke) throw new Error('桌面截图没有接上')
    let payload: DesktopImagePayload | null
    try {
      payload = await invoke<DesktopImagePayload | null>('desktop_capture_screenshot_region')
    } catch (caught) {
      const msg = typeof caught === 'string' ? caught : caught instanceof Error ? caught.message : ''
      throw new Error(msg || '桌面截图失败')
    }
    if (!payload) return null
    return desktopPayloadToFile(payload, screenshotName())
  }

  let response: Response
  try {
    response = await fetch(apiUrl('/api/desktop/screenshot'), {
      method: 'POST',
      headers: { accept: 'image/png', 'x-astmora-screenshot': '1' },
    })
  } catch {
    throw new Error(SHELL_SCREENSHOT_UNAVAILABLE)
  }
  if (response.status === 204) return null
  if (response.status === 404 || response.status === 405) {
    throw new Error(SHELL_SCREENSHOT_UNAVAILABLE)
  }
  if (!response.ok) {
    const body = (await response.json().catch(() => null)) as { error?: unknown } | null
    const message = typeof body?.error === 'string' && body.error ? body.error : '没有截到画面'
    throw new Error(message)
  }
  const blob = await response.blob()
  if (blob.size < 8) throw new Error('没有截到画面')
  if (blob.size > SHELL_IMAGE_BYTES) throw new Error('图片超过 8 MB')
  const header = new Uint8Array(await blob.slice(0, 8).arrayBuffer())
  const png = header[0] === 0x89 && header[1] === 0x50 && header[2] === 0x4e && header[3] === 0x47
  if (!png) throw new Error('没有截到画面')
  return new File([blob], screenshotName(), { type: 'image/png' })
}
