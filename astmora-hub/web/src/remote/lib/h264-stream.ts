export const WS_BIN_H264_MAGIC = 0x02
export const VIDEO_FLAG_KEYFRAME = 0x01
export const VIDEO_FLAG_KEEPALIVE = 0x02
export const H264_HEADER_BYTES = 14

export const WS_BIN_REFINE_MAGIC = 0x04
export const REFINE_FLAG_FULL_PNG = 0x00
export const REFINE_FLAG_TILE_PATCH = 0x01
export const REFINE_HEADER_BYTES = 14
export const REFINE_TILE_RECT_BYTES = 8

export type H264WsPacket = {
  keyframe: boolean
  keepalive: boolean
  width: number
  height: number
  ptsUs: number
  data: Uint8Array
}

export type RefineWsPacket = {
  flags: number
  width: number
  height: number
  ptsUs: number
  rect?: { x: number; y: number; width: number; height: number }
  data: Uint8Array
}

export function isH264WsPacket(buffer: ArrayBuffer): boolean {
  if (buffer.byteLength <= H264_HEADER_BYTES) return false
  return new Uint8Array(buffer, 0, 1)[0] === WS_BIN_H264_MAGIC
}

export function parseH264WsPacket(buffer: ArrayBuffer): H264WsPacket | null {
  if (!isH264WsPacket(buffer)) return null
  const view = new DataView(buffer)
  const flags = view.getUint8(1)
  const keyframe = (flags & VIDEO_FLAG_KEYFRAME) !== 0
  const keepalive = (flags & VIDEO_FLAG_KEEPALIVE) !== 0
  const width = view.getUint16(2, false)
  const height = view.getUint16(4, false)
  const hi = view.getUint32(6, false)
  const lo = view.getUint32(10, false)
  const ptsUs = hi * 4294967296 + lo
  const data = new Uint8Array(buffer, H264_HEADER_BYTES)
  return { keyframe, keepalive, width, height, ptsUs, data }
}

export function isRefineWsPacket(buffer: ArrayBuffer): boolean {
  if (buffer.byteLength <= REFINE_HEADER_BYTES) return false
  return new Uint8Array(buffer, 0, 1)[0] === WS_BIN_REFINE_MAGIC
}

export function parseRefineWsPacket(buffer: ArrayBuffer): RefineWsPacket | null {
  if (!isRefineWsPacket(buffer)) return null
  const view = new DataView(buffer)
  const flags = view.getUint8(1)
  const width = view.getUint16(2, false)
  const height = view.getUint16(4, false)
  const hi = view.getUint32(6, false)
  const lo = view.getUint32(10, false)
  const ptsUs = hi * 4294967296 + lo
  if (flags === REFINE_FLAG_TILE_PATCH) {
    if (buffer.byteLength <= REFINE_HEADER_BYTES + REFINE_TILE_RECT_BYTES) return null
    const rx = view.getUint16(REFINE_HEADER_BYTES, false)
    const ry = view.getUint16(REFINE_HEADER_BYTES + 2, false)
    const rw = view.getUint16(REFINE_HEADER_BYTES + 4, false)
    const rh = view.getUint16(REFINE_HEADER_BYTES + 6, false)
    if (rw === 0 || rh === 0) return null
    const data = new Uint8Array(buffer, REFINE_HEADER_BYTES + REFINE_TILE_RECT_BYTES)
    return { flags, width, height, ptsUs, rect: { x: rx, y: ry, width: rw, height: rh }, data }
  }
  const data = new Uint8Array(buffer, REFINE_HEADER_BYTES)
  return { flags, width, height, ptsUs, data }
}

function hex2(value: number): string {
  return (value & 0xff).toString(16).padStart(2, '0')
}

/**
 * Scans an Annex-B H.264 bitstream (`00 00 01` / `00 00 00 01` NAL units) for an SPS NAL
 * (type 7) and builds the exact RFC 6381 `avc1.PPCCLL` codec string for WebCodecs `VideoDecoder`.
 */
export function extractH264CodecString(annexB: Uint8Array): string | null {
  const len = annexB.length
  let i = 0
  while (i + 4 < len) {
    let scLen = 0
    if (annexB[i] === 0 && annexB[i + 1] === 0) {
      if (annexB[i + 2] === 1) {
        scLen = 3
      } else if (i + 3 < len && annexB[i + 2] === 0 && annexB[i + 3] === 1) {
        scLen = 4
      }
    }
    if (scLen > 0) {
      const nalStart = i + scLen
      if (nalStart + 3 < len) {
        const nalType = annexB[nalStart] & 0x1f
        if (nalType === 7) {
          const profile = annexB[nalStart + 1]
          const constraints = annexB[nalStart + 2]
          const level = annexB[nalStart + 3]
          return `avc1.${hex2(profile)}${hex2(constraints)}${hex2(level)}`
        }
      }
      i = nalStart + 1
    } else {
      i += 1
    }
  }
  return null
}

export function supportsWebCodecsH264(): boolean {
  return (
    typeof globalThis !== 'undefined' &&
    typeof (globalThis as { VideoDecoder?: unknown }).VideoDecoder === 'function' &&
    typeof (globalThis as { EncodedVideoChunk?: unknown }).EncodedVideoChunk === 'function'
  )
}

export function supportsMseH264(): boolean {
  if (typeof globalThis === 'undefined') return false
  const g = globalThis as {
    MediaSource?: typeof MediaSource
    ManagedMediaSource?: typeof MediaSource
  }
  const ctor =
    typeof g.MediaSource === 'function'
      ? g.MediaSource
      : typeof g.ManagedMediaSource === 'function'
        ? g.ManagedMediaSource
        : null
  if (!ctor) return false
  if (typeof ctor.isTypeSupported === 'function') {
    return (
      ctor.isTypeSupported('video/mp4; codecs="avc1.42e01f"') ||
      ctor.isTypeSupported('video/mp4; codecs="avc1.640028"')
    )
  }
  return true
}

export function supportsNativeH264Playback(): boolean {
  return supportsWebCodecsH264() || supportsMseH264()
}

/**
 * Normalizes the stored virtual-screen FPS for hardware H.264 streams so legacy JPEG defaults
 * (e.g. 5 fps persisted in localStorage) never throttle 30–60fps hardware streams down to 5fps.
 */
export function resolveEffectiveControlFps(fps: number, useH264: boolean): number {
  const safe = Number.isFinite(fps) ? Math.round(fps) : 5
  if (useH264) {
    return safe < 15 ? 30 : Math.min(120, safe)
  }
  return Math.max(1, Math.min(20, safe))
}

export function computeControlReconnectDelayMs(attempt: number): number {
  const step = Math.max(0, Math.min(5, Math.floor(attempt)))
  return Math.min(8000, 700 * 2 ** step)
}
