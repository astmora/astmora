import type { VirtualScreenFitMode } from '@/components/virtual-screen-stage'

export interface PixelLockInput {
  stageCssW: number
  stageCssH: number
  mediaW: number
  mediaH: number
  fitMode: VirtualScreenFitMode
  dpr: number
}

export interface PixelLockedMediaBox {
  exactOneToOne: true
  leftCss: number
  topCss: number
  widthCss: number
  heightCss: number
  leftPhys: number
  topPhys: number
}

/**
 * Smallest positive integer CSS pixel step `q` such that `q * dpr` is also an exact integer
 * physical pixel count (e.g. `1.5 -> 2`, `1.25 -> 4`, `1.75 -> 4`, `1/2/3 -> 1`).
 * Snapping offsets to multiples of `q` guarantees exact alignment in Blink/WebKit fixed-point
 * layout units (`1/64` CSS px) AND physical compositor pixels with zero sub-pixel resampling.
 */
export function cssPixelQuantum(dpr: number): number | null {
  if (!Number.isFinite(dpr) || dpr <= 0) return null
  for (let q = 1; q <= 8; q += 1) {
    if (Math.abs(q * dpr - Math.round(q * dpr)) < 1e-4) {
      return q
    }
  }
  return null
}

function snapOffsetCss(availCss: number, availPhys: number, dpr: number): number {
  if (availCss <= 0 || availPhys <= 0) return 0
  const quantum = cssPixelQuantum(dpr)
  if (quantum !== null) {
    const snapped = Math.floor(availCss / 2 / quantum) * quantum
    return Math.max(0, Math.min(availCss, snapped))
  }
  const phys = Math.max(0, Math.floor(availPhys / 2))
  return Math.max(0, Math.min(availCss, phys / dpr))
}

/**
 * Computes an exact 1:1 physical-pixel frame box when `fitMode === 'contain'` and the decoded
 * stream fits inside the stage viewport without downscaling while nearly filling at least one
 * axis (within 3%, e.g. `1872×2058` macOS Retina stream inside a `1253×1372 @ 1.5x` half-4K tile
 * = `1880×2058` physical px).
 *
 * Without this lock:
 * - Stretching `1872 -> 1880` (`1.004x`) causes horizontal moiré blur across every column of text.
 * - Even pure `object-contain` centers at `(1253 - 1248) / 2 = 2.5` CSS px = `3.75` physical px
 *   at `1.5x` DPR, shifting every vertical glyph stem by 0.75 physical px!
 */
export function computePixelLockedMediaBox(input: PixelLockInput): PixelLockedMediaBox | null {
  const { stageCssW, stageCssH, mediaW, mediaH, fitMode, dpr } = input
  if (fitMode !== 'contain') return null
  if (
    !Number.isFinite(stageCssW) ||
    !Number.isFinite(stageCssH) ||
    !Number.isFinite(mediaW) ||
    !Number.isFinite(mediaH) ||
    !Number.isFinite(dpr) ||
    stageCssW <= 0 ||
    stageCssH <= 0 ||
    mediaW <= 0 ||
    mediaH <= 0 ||
    dpr <= 0
  ) {
    return null
  }

  const stagePhysW = Math.round(stageCssW * dpr)
  const stagePhysH = Math.round(stageCssH * dpr)
  if (mediaW > stagePhysW || mediaH > stagePhysH) {
    return null
  }

  const minAxisRatio = Math.min(stagePhysW / mediaW, stagePhysH / mediaH)
  if (minAxisRatio > 1.03) {
    return null
  }

  const widthCss = mediaW / dpr
  const heightCss = mediaH / dpr
  const availCssW = Math.max(0, stageCssW - widthCss)
  const availCssH = Math.max(0, stageCssH - heightCss)
  const leftCss = snapOffsetCss(availCssW, stagePhysW - mediaW, dpr)
  const topCss = snapOffsetCss(availCssH, stagePhysH - mediaH, dpr)

  return {
    exactOneToOne: true,
    leftCss,
    topCss,
    widthCss,
    heightCss,
    leftPhys: Math.round(leftCss * dpr),
    topPhys: Math.round(topCss * dpr),
  }
}
