import { describe, expect, test } from 'bun:test'

import { computePixelLockedMediaBox, cssPixelQuantum } from './pixel-lock'

describe('cssPixelQuantum', () => {
  test('returns exact integer CSS quantum for standard display scales', () => {
    expect(cssPixelQuantum(1)).toBe(1)
    expect(cssPixelQuantum(1.25)).toBe(4)
    expect(cssPixelQuantum(1.5)).toBe(2)
    expect(cssPixelQuantum(1.75)).toBe(4)
    expect(cssPixelQuantum(2)).toBe(1)
    expect(cssPixelQuantum(2.5)).toBe(2)
    expect(cssPixelQuantum(3)).toBe(1)
  })
})

describe('computePixelLockedMediaBox', () => {
  test('locks 1872x2058 macOS stream to exact integer physical pixels on 1253x1372 @ 1.5x tile', () => {
    const box = computePixelLockedMediaBox({
      stageCssW: 1253,
      stageCssH: 1372,
      mediaW: 1872,
      mediaH: 2058,
      fitMode: 'contain',
      dpr: 1.5,
    })
    expect(box).not.toBeNull()
    expect(box!.widthCss).toBe(1248)
    expect(box!.heightCss).toBe(1372)
    // Raw centering would be 2.5 CSS px = 3.75 physical px (blurry!); quantum snap lands on 2 CSS px = 3.0 physical px.
    expect(box!.leftCss).toBe(2)
    expect(box!.topCss).toBe(0)
    expect(box!.leftPhys).toBe(3)
    expect(box!.topPhys).toBe(0)
    expect(Math.abs(box!.leftCss * 1.5 - Math.round(box!.leftCss * 1.5))).toBeLessThan(1e-6)
    expect(box!.leftCss + box!.widthCss).toBeLessThanOrEqual(1253)
  })

  test('locks 1920x1080 stream cleanly at 1.0x and 1.25x', () => {
    const box1x = computePixelLockedMediaBox({
      stageCssW: 1920,
      stageCssH: 1080,
      mediaW: 1920,
      mediaH: 1080,
      fitMode: 'contain',
      dpr: 1,
    })
    expect(box1x).toEqual({
      exactOneToOne: true,
      leftCss: 0,
      topCss: 0,
      widthCss: 1920,
      heightCss: 1080,
      leftPhys: 0,
      topPhys: 0,
    })

    const box125 = computePixelLockedMediaBox({
      stageCssW: 1544,
      stageCssH: 868,
      mediaW: 1920,
      mediaH: 1080,
      fitMode: 'contain',
      dpr: 1.25,
    })
    expect(box125).not.toBeNull()
    expect(box125!.widthCss).toBe(1536)
    expect(box125!.heightCss).toBe(864)
    expect(box125!.leftCss).toBe(4)
    expect(box125!.leftPhys).toBe(5)
    expect(box125!.topCss).toBe(0)
  })

  test('returns null when downscaling is needed (e.g. top toolbar present) or when upscaling > 3%', () => {
    // 40px toolbar reduces height to 1332 CSS px (1998 phys < 2058 mediaH)
    expect(
      computePixelLockedMediaBox({
        stageCssW: 1253,
        stageCssH: 1332,
        mediaW: 1872,
        mediaH: 2058,
        fitMode: 'contain',
        dpr: 1.5,
      }),
    ).toBeNull()

    // 1080p stream on a 4K stage needs scaling (ratio 2.0 > 1.03)
    expect(
      computePixelLockedMediaBox({
        stageCssW: 2560,
        stageCssH: 1440,
        mediaW: 1920,
        mediaH: 1080,
        fitMode: 'contain',
        dpr: 1.5,
      }),
    ).toBeNull()

    // Non-contain fit modes opt out
    expect(
      computePixelLockedMediaBox({
        stageCssW: 1253,
        stageCssH: 1372,
        mediaW: 1872,
        mediaH: 2058,
        fitMode: 'stretch',
        dpr: 1.5,
      }),
    ).toBeNull()
  })
})
