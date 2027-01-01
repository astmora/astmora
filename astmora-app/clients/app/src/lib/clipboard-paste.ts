export type ClipboardItemLike = {
  kind?: string
  type?: string
  getAsFile?: () => File | null
}

export type ClipboardDataLike = {
  items?: ArrayLike<ClipboardItemLike> | null
  files?: ArrayLike<File> | null
  types?: ArrayLike<string> | null
  getData?: (format: string) => string
}

export type PasteKeyboardEventLike = {
  ctrlKey: boolean
  metaKey: boolean
  altKey: boolean
  shiftKey: boolean
  key: string
  code?: string
}

const EXT_TO_IMAGE_MIME: Record<string, string> = {
  png: 'image/png',
  jpg: 'image/jpeg',
  jpeg: 'image/jpeg',
  webp: 'image/webp',
  gif: 'image/gif',
  bmp: 'image/bmp',
  svg: 'image/svg+xml',
  avif: 'image/avif',
  heic: 'image/heic',
  heif: 'image/heif',
  tif: 'image/tiff',
  tiff: 'image/tiff',
  ico: 'image/x-icon',
}

const IMAGE_MIME_ALIASES: Record<string, string> = {
  'image/x-png': 'image/png',
  'image/jpg': 'image/jpeg',
  'image/pjpeg': 'image/jpeg',
  'image/x-bmp': 'image/bmp',
  'image/x-ms-bmp': 'image/bmp',
  'image/vnd.microsoft.icon': 'image/x-icon',
}

export function imageExtensionFromMime(mime?: string): string {
  const clean = canonicalImageMime(mime)
  switch (clean) {
    case 'image/png':
      return 'png'
    case 'image/jpeg':
      return 'jpg'
    case 'image/webp':
      return 'webp'
    case 'image/gif':
      return 'gif'
    case 'image/bmp':
      return 'bmp'
    case 'image/svg+xml':
      return 'svg'
    case 'image/avif':
      return 'avif'
    case 'image/heic':
      return 'heic'
    case 'image/heif':
      return 'heif'
    case 'image/tiff':
      return 'tiff'
    case 'image/x-icon':
      return 'ico'
    default:
      if (clean.startsWith('image/')) {
        const sub = clean.slice('image/'.length).replace(/[^a-z0-9]/g, '')
        if (sub) return sub
      }
      return ''
  }
}

export function inferImageMimeFromFilename(name?: string): string {
  const trimmed = (name ?? '').trim()
  const dot = trimmed.lastIndexOf('.')
  if (dot <= 0 || dot === trimmed.length - 1) return ''
  const ext = trimmed.slice(dot + 1).toLowerCase()
  return EXT_TO_IMAGE_MIME[ext] ?? ''
}

export function canonicalImageMime(mime?: string, fileName?: string): string {
  const raw = (mime ?? '').split(';')[0].trim().toLowerCase()
  if (raw && raw !== 'application/octet-stream') {
    return IMAGE_MIME_ALIASES[raw] ?? raw
  }
  return inferImageMimeFromFilename(fileName) || raw
}

export function normalizePastedFile(file: File, index: number, hintMime?: string): File {
  const effectiveMime = canonicalImageMime(file.type || hintMime, file.name)
  if (!effectiveMime.startsWith('image/')) {
    if (!file.type && effectiveMime) {
      return new File([file], file.name, {
        type: effectiveMime,
        lastModified: file.lastModified || Date.now(),
      })
    }
    return file
  }
  const rawName = file.name.trim()
  const hasRealExtension = /\.[a-z0-9]{1,10}$/i.test(rawName)
  const genericBase = !rawName || /^(image|blob)(\.[a-z0-9]+)?$/i.test(rawName)
  if (hasRealExtension && !genericBase) {
    if (file.type === effectiveMime) return file
    return new File([file], rawName, {
      type: effectiveMime,
      lastModified: file.lastModified || Date.now(),
    })
  }
  const ext = imageExtensionFromMime(effectiveMime) || 'png'
  const when = new Date()
  const pad = (v: number) => String(v).padStart(2, '0')
  const stamp = `${when.getFullYear()}${pad(when.getMonth() + 1)}${pad(when.getDate())}-${pad(when.getHours())}${pad(when.getMinutes())}${pad(when.getSeconds())}`
  const name = `pasted-image-${stamp}-${index + 1}.${ext}`
  return new File([file], name, {
    type: effectiveMime,
    lastModified: file.lastModified || Date.now(),
  })
}

export function isPureImageHtml(html: string): boolean {
  if (!html || !/<img\b/i.test(html)) return false
  const stripped = html
    .replace(/<!--[\s\S]*?-->/g, '')
    .replace(/<style\b[^>]*>[\s\S]*?<\/style>/gi, '')
    .replace(/<script\b[^>]*>[\s\S]*?<\/script>/gi, '')
    .replace(/<[^>]+>/g, '')
    .replace(/&nbsp;/gi, ' ')
    .trim()
  return stripped.length === 0
}

function decodeBase64Bytes(raw: string): Uint8Array<ArrayBuffer> | null {
  try {
    const clean = raw.replace(/\s+/g, '')
    if (!clean) return null
    const binary = atob(clean)
    const buffer = new ArrayBuffer(binary.length)
    const bytes = new Uint8Array(buffer)
    for (let i = 0; i < binary.length; i += 1) {
      bytes[i] = binary.charCodeAt(i)
    }
    return bytes
  } catch {
    return null
  }
}

export function decodeHtmlClipboardImage(data: ClipboardDataLike): File[] {
  const plain = (data.getData?.('text/plain') ?? '').trim()
  const html = data.getData?.('text/html') ?? ''
  if (!html) return []
  if (plain && !isPureImageHtml(html)) return []

  const results: File[] = []
  const imgDataRe = /<img[^>]+src=["']data:(image\/[a-zA-Z0-9.+-]+);base64,([^"']+)["']/gi
  let match: RegExpExecArray | null
  while ((match = imgDataRe.exec(html)) !== null) {
    const mime = canonicalImageMime(match[1])
    const bytes = decodeBase64Bytes(match[2])
    if (!bytes || bytes.length === 0) continue
    const file = new File([bytes], '', { type: mime })
    results.push(normalizePastedFile(file, results.length, mime))
  }
  return results
}

function isBrokenZeroByteImage(file: File, hintMime?: string): boolean {
  if (file.size > 0) return false
  const mime = canonicalImageMime(file.type || hintMime, file.name)
  return mime.startsWith('image/')
}

export function pastedFiles(
  data: ClipboardDataLike | null | undefined,
  opts?: { imagesOnly?: boolean },
): File[] {
  if (!data) return []
  const filterOutput = (list: File[]) =>
    opts?.imagesOnly ? list.filter((f) => f.type.startsWith('image/')) : list

  const fromItems: File[] = []
  for (const item of Array.from(data.items ?? [])) {
    if (item.kind !== 'file') continue
    const file = item.getAsFile?.()
    if (!file) continue
    if (isBrokenZeroByteImage(file, item.type)) continue
    fromItems.push(normalizePastedFile(file, fromItems.length, item.type))
  }
  const filteredItems = filterOutput(fromItems)
  if (filteredItems.length > 0) return filteredItems

  const fromFiles: File[] = []
  for (const file of Array.from(data.files ?? [])) {
    if (!file) continue
    if (isBrokenZeroByteImage(file)) continue
    fromFiles.push(normalizePastedFile(file, fromFiles.length))
  }
  const filteredFiles = filterOutput(fromFiles)
  if (filteredFiles.length > 0) return filteredFiles

  return filterOutput(decodeHtmlClipboardImage(data))
}

const IMAGE_PATH_EXT_RE = /\.(png|jpe?g|webp|gif|bmp|svg|avif|heic|heif|tiff?)$/i

export function isLocalImageFileReference(plain: string): boolean {
  const lines = plain
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0 && !line.startsWith('#'))
  if (lines.length === 0) return false
  return lines.every((line) => {
    const isFileUri = /^file:\/\/\//i.test(line) || /^file:\/\/localhost\//i.test(line)
    const isPosixAbs = line.startsWith('/') && !line.startsWith('//')
    const isWindowsAbs = /^[a-zA-Z]:[\\/]/.test(line) || /^\\\\[^\\]/.test(line)
    if (!isFileUri && !isPosixAbs && !isWindowsAbs) return false
    const withoutQuery = line.split(/[?#]/)[0] ?? line
    return IMAGE_PATH_EXT_RE.test(withoutQuery)
  })
}

export function shouldFallbackToAsyncClipboardImage(
  data: ClipboardDataLike | null | undefined,
): { shouldTry: boolean; preventDefault: boolean } {
  const plain = (data?.getData?.('text/plain') ?? '').trim()
  const types = Array.from(data?.types ?? []).map((t) => String(t).toLowerCase())

  if (!plain) {
    return { shouldTry: true, preventDefault: false }
  }

  const hasExplicitImageType = types.some((t) => t.startsWith('image/'))
  if (hasExplicitImageType) {
    return { shouldTry: true, preventDefault: true }
  }

  const hasFileTransferType = types.some(
    (t) =>
      t === 'files' ||
      t === 'text/uri-list' ||
      t === 'x-special/gnome-copied-files',
  )
  if (hasFileTransferType && isLocalImageFileReference(plain)) {
    return { shouldTry: true, preventDefault: true }
  }

  if (types.includes('text/html')) {
    const html = data?.getData?.('text/html') ?? ''
    if (isPureImageHtml(html)) {
      return { shouldTry: true, preventDefault: true }
    }
  }

  return { shouldTry: false, preventDefault: false }
}

export function isPasteShortcutKeyDown(event: PasteKeyboardEventLike): boolean {
  if ((event.ctrlKey || event.metaKey) && !event.altKey) {
    const key = (event.key ?? '').toLowerCase()
    if (key === 'v' || event.code === 'KeyV') return true
  }
  if (
    event.shiftKey &&
    !event.ctrlKey &&
    !event.metaKey &&
    !event.altKey &&
    (event.key === 'Insert' || event.code === 'Insert')
  ) {
    return true
  }
  return false
}

export function splitValidAttachments(
  fileList: FileList | File[],
  checkLimit: (file: File) => string,
): { valid: File[]; error: string } {
  const valid: File[] = []
  let error = ''
  for (const file of Array.from(fileList)) {
    const reason = checkLimit(file)
    if (reason) {
      error = `${file.name}：${reason}`
      continue
    }
    valid.push(file)
  }
  return { valid, error }
}

export async function readBrowserClipboardImages(): Promise<File[]> {
  if (typeof navigator === 'undefined' || typeof navigator.clipboard?.read !== 'function') {
    return []
  }
  try {
    const items = await navigator.clipboard.read()
    const files: File[] = []
    for (const item of items) {
      const imageType = item.types.find((t) => t.toLowerCase().startsWith('image/'))
      if (!imageType) continue
      const blob = await item.getType(imageType)
      if (!blob || blob.size <= 0) continue
      const mime = canonicalImageMime(blob.type || imageType)
      const file = new File([blob], '', { type: mime, lastModified: Date.now() })
      files.push(normalizePastedFile(file, files.length, mime))
    }
    return files
  } catch {
    return []
  }
}
