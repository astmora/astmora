/**
 * WeChat-style group composite avatar grid geometry (1 to 9 tiles).
 *
 * Row counts per member count:
 * 1 -> [1]
 * 2 -> [2]
 * 3 -> [1, 2]
 * 4 -> [2, 2]
 * 5 -> [2, 3]
 * 6 -> [3, 3]
 * 7 -> [1, 3, 3]
 * 8 -> [2, 3, 3]
 * 9 -> [3, 3, 3]
 */
export function wechatGroupGridRows(memberCount: number): number[] {
  const n = Math.max(0, Math.min(9, Math.floor(memberCount)))
  switch (n) {
    case 0:
      return []
    case 1:
      return [1]
    case 2:
      return [2]
    case 3:
      return [1, 2]
    case 4:
      return [2, 2]
    case 5:
      return [2, 3]
    case 6:
      return [3, 3]
    case 7:
      return [1, 3, 3]
    case 8:
      return [2, 3, 3]
    default:
      return [3, 3, 3]
  }
}

export type WechatGroupGridMetrics = {
  rows: number[]
  cols: number
  padding: number
  gap: number
  cellPx: number
}

export function wechatGroupCellMetrics(containerPx: number, memberCount: number): WechatGroupGridMetrics {
  const rows = wechatGroupGridRows(memberCount)
  if (rows.length === 0) {
    return { rows: [], cols: 0, padding: 0, gap: 0, cellPx: containerPx }
  }
  const cols = Math.max(...rows)
  if (cols === 1) {
    const padding = containerPx >= 32 ? 2 : 1
    return {
      rows,
      cols: 1,
      padding,
      gap: 0,
      cellPx: Math.max(8, containerPx - padding * 2),
    }
  }
  const padding = containerPx >= 36 ? 2 : containerPx >= 24 ? 1.5 : 1
  const gap =
    containerPx < 22
      ? 1
      : cols >= 3
        ? containerPx >= 36
          ? 1.5
          : 1
        : containerPx >= 36
          ? 2
          : 1.5
  const inner = Math.max(6, containerPx - padding * 2)
  const rawCell = (inner - gap * (cols - 1)) / cols
  const cellPx = Math.max(3, Math.floor(rawCell * 10) / 10)
  return { rows, cols, padding, gap, cellPx }
}

/** Splits up to 9 members into centered WeChat rows. */
export function sliceMembersIntoWechatRows<T>(members: readonly T[]): T[][] {
  const shown = members.slice(0, 9)
  const rowCounts = wechatGroupGridRows(shown.length)
  const out: T[][] = []
  let cursor = 0
  for (const count of rowCounts) {
    out.push(shown.slice(cursor, cursor + count))
    cursor += count
  }
  return out
}
