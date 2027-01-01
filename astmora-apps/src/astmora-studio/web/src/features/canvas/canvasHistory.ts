import type { CanvasBlock, FlowEdgeData } from "@/types";

export interface BlockGeometry {
  id: string;
  x: number;
  y: number;
  width?: number;
  height?: number;
}

export interface ScreenPosition {
  id: string;
  x: number;
  y: number;
}

export type CanvasCommand =
  | {
      kind: "upsert_block";
      before: CanvasBlock | null;
      after: CanvasBlock;
    }
  | {
      kind: "create_blocks";
      blocks: CanvasBlock[];
      edges?: FlowEdgeData[];
    }
  | {
      kind: "delete_blocks";
      blocks: CanvasBlock[];
      edges: FlowEdgeData[];
    }
  | {
      kind: "move_resize";
      beforeBlocks: BlockGeometry[];
      afterBlocks: BlockGeometry[];
      beforeScreens: ScreenPosition[];
      afterScreens: ScreenPosition[];
    }
  | {
      kind: "upsert_edge";
      before: FlowEdgeData | null;
      after: FlowEdgeData;
    }
  | {
      kind: "delete_edge";
      edge: FlowEdgeData;
    };

export interface CanvasHistoryEntry {
  id: string;
  label: string;
  command: CanvasCommand;
}

export class CanvasHistoryStack {
  private past: CanvasHistoryEntry[] = [];
  private future: CanvasHistoryEntry[] = [];
  private readonly maxSize: number;

  constructor(maxSize = 50) {
    this.maxSize = maxSize;
  }

  push(label: string, command: CanvasCommand): void {
    this.past.push({
      id: `h-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`,
      label,
      command,
    });
    if (this.past.length > this.maxSize) {
      this.past.shift();
    }
    this.future = [];
  }

  popUndo(): CanvasHistoryEntry | null {
    const entry = this.past.pop() ?? null;
    if (entry) this.future.push(entry);
    return entry;
  }

  popRedo(): CanvasHistoryEntry | null {
    const entry = this.future.pop() ?? null;
    if (entry) this.past.push(entry);
    return entry;
  }

  clear(): void {
    this.past = [];
    this.future = [];
  }

  get canUndo(): boolean {
    return this.past.length > 0;
  }

  get canRedo(): boolean {
    return this.future.length > 0;
  }

  get undoLabel(): string | null {
    return this.past.length > 0 ? this.past[this.past.length - 1].label : null;
  }

  get redoLabel(): string | null {
    return this.future.length > 0 ? this.future[this.future.length - 1].label : null;
  }

  get depth(): { past: number; future: number } {
    return { past: this.past.length, future: this.future.length };
  }
}

// =============================================================================
// Magnetic Alignment Snap Guides (Figma / BoardMix style)
// =============================================================================

export interface RectBox {
  id: string;
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface SnapGuideLine {
  orientation: "v" | "h";
  /** Flow coordinate along X (for vertical) or Y (for horizontal) */
  pos: number;
  /** Span start coordinate */
  from: number;
  /** Span end coordinate */
  to: number;
}

export function computeSnapGuides(
  dragged: RectBox,
  siblings: RectBox[],
  threshold = 7
): {
  snappedX: number;
  snappedY: number;
  guides: SnapGuideLine[];
} {
  let bestDx = threshold + 1;
  let snapDeltaX = 0;
  let bestVGuide: SnapGuideLine | null = null;

  let bestDy = threshold + 1;
  let snapDeltaY = 0;
  let bestHGuide: SnapGuideLine | null = null;

  const dLeft = dragged.x;
  const dCenterX = dragged.x + dragged.width / 2;
  const dRight = dragged.x + dragged.width;

  const dTop = dragged.y;
  const dCenterY = dragged.y + dragged.height / 2;
  const dBottom = dragged.y + dragged.height;

  for (const s of siblings) {
    if (s.id === dragged.id) continue;
    const sLeft = s.x;
    const sCenterX = s.x + s.width / 2;
    const sRight = s.x + s.width;
    const sTop = s.y;
    const sCenterY = s.y + s.height / 2;
    const sBottom = s.y + s.height;

    const xPairs: [number, number][] = [
      [dLeft, sLeft],
      [dLeft, sRight],
      [dRight, sLeft],
      [dRight, sRight],
      [dCenterX, sCenterX],
    ];
    for (const [dv, sv] of xPairs) {
      const diff = Math.abs(dv - sv);
      if (diff <= threshold && diff < bestDx) {
        bestDx = diff;
        snapDeltaX = sv - dv;
        bestVGuide = {
          orientation: "v",
          pos: sv,
          from: Math.min(dTop, sTop) - 24,
          to: Math.max(dBottom, sBottom) + 24,
        };
      }
    }

    const yPairs: [number, number][] = [
      [dTop, sTop],
      [dTop, sBottom],
      [dBottom, sTop],
      [dBottom, sBottom],
      [dCenterY, sCenterY],
    ];
    for (const [dv, sv] of yPairs) {
      const diff = Math.abs(dv - sv);
      if (diff <= threshold && diff < bestDy) {
        bestDy = diff;
        snapDeltaY = sv - dv;
        bestHGuide = {
          orientation: "h",
          pos: sv,
          from: Math.min(dLeft, sLeft) - 24,
          to: Math.max(dRight, sRight) + 24,
        };
      }
    }
  }

  const guides: SnapGuideLine[] = [];
  if (bestVGuide) {
    guides.push({
      ...bestVGuide,
      from: Math.min(dragged.y + snapDeltaY, bestVGuide.from + 24) - 24,
      to: Math.max(dragged.y + snapDeltaY + dragged.height, bestVGuide.to - 24) + 24,
    });
  }
  if (bestHGuide) {
    guides.push({
      ...bestHGuide,
      from: Math.min(dragged.x + snapDeltaX, bestHGuide.from + 24) - 24,
      to: Math.max(dragged.x + snapDeltaX + dragged.width, bestHGuide.to - 24) + 24,
    });
  }

  return {
    snappedX: Math.round(dragged.x + snapDeltaX),
    snappedY: Math.round(dragged.y + snapDeltaY),
    guides,
  };
}

// =============================================================================
// Internal Canvas Clipboard Clone & Duplicate
// =============================================================================

export function cloneBlocksForPaste(
  sourceBlocks: CanvasBlock[],
  sourceEdges: FlowEdgeData[],
  targetBoardId: string,
  offset: { dx: number; dy: number } = { dx: 36, dy: 36 }
): {
  blocks: CanvasBlock[];
  edges: FlowEdgeData[];
} {
  if (sourceBlocks.length === 0) return { blocks: [], edges: [] };
  const idMap = new Map<string, string>();
  const stamp = Date.now().toString(36).toUpperCase();

  const clonedBlocks: CanvasBlock[] = sourceBlocks.map((b, idx) => {
    const newId = `BLK-${stamp}-${idx}-${Math.random().toString(36).slice(2, 5).toUpperCase()}`;
    idMap.set(b.id, newId);
    const clonedData = b.data ? JSON.parse(JSON.stringify(b.data)) : {};
    return {
      ...b,
      id: newId,
      boardId: targetBoardId,
      linkedBlockId: null,
      x: Math.round(b.x + offset.dx),
      y: Math.round(b.y + offset.dy),
      data: clonedData,
      version: 1,
    };
  });

  const clonedEdges: FlowEdgeData[] = [];
  for (const e of sourceEdges) {
    const nextSrc = idMap.get(e.source);
    const nextDst = idMap.get(e.target);
    if (!nextSrc || !nextDst) continue;
    clonedEdges.push({
      ...e,
      id: `EDGE-${nextSrc}-${nextDst}`,
      boardId: targetBoardId,
      source: nextSrc,
      target: nextDst,
    });
  }

  return { blocks: clonedBlocks, edges: clonedEdges };
}

// =============================================================================
// CSV / TSV File Drop Parser
// =============================================================================

export function parseCsvToTableData(raw: string): { columns: string[]; rows: string[][] } | null {
  const lines = raw
    .replace(/\r\n/g, "\n")
    .split("\n")
    .map((l) => l.trim())
    .filter(Boolean);
  if (lines.length < 2) return null;

  const isTsv = lines[0].includes("\t");
  const parseLine = (line: string): string[] => {
    if (isTsv) return line.split("\t").map((c) => c.trim());
    const cells: string[] = [];
    let cur = "";
    let inQuotes = false;
    for (let i = 0; i < line.length; i++) {
      const ch = line[i];
      if (ch === '"') {
        if (inQuotes && line[i + 1] === '"') {
          cur += '"';
          i++;
        } else {
          inQuotes = !inQuotes;
        }
      } else if (ch === "," && !inQuotes) {
        cells.push(cur.trim());
        cur = "";
      } else {
        cur += ch;
      }
    }
    cells.push(cur.trim());
    return cells;
  };

  const columns = parseLine(lines[0]).map((c, i) => c || `列 ${i + 1}`);
  if (columns.length < 2) return null;
  const rows = lines.slice(1, 51).map((ln) => {
    const parsed = parseLine(ln);
    return columns.map((_, idx) => parsed[idx] ?? "");
  });
  return { columns, rows };
}

// =============================================================================
// Figma / BoardMix Multi-Selection Alignment, Distribution & Grouping
// =============================================================================

export type AlignMode = "left" | "centerX" | "right" | "top" | "centerY" | "bottom";
export type DistributeAxis = "horizontal" | "vertical";

export function alignBoxes(
  boxes: RectBox[],
  mode: AlignMode
): { id: string; x: number; y: number }[] {
  if (boxes.length < 2) return boxes.map((b) => ({ id: b.id, x: b.x, y: b.y }));
  const minX = Math.min(...boxes.map((b) => b.x));
  const maxX = Math.max(...boxes.map((b) => b.x + b.width));
  const midX = (minX + maxX) / 2;

  const minY = Math.min(...boxes.map((b) => b.y));
  const maxY = Math.max(...boxes.map((b) => b.y + b.height));
  const midY = (minY + maxY) / 2;

  return boxes.map((b) => {
    if (mode === "left") return { id: b.id, x: Math.round(minX), y: Math.round(b.y) };
    if (mode === "centerX") return { id: b.id, x: Math.round(midX - b.width / 2), y: Math.round(b.y) };
    if (mode === "right") return { id: b.id, x: Math.round(maxX - b.width), y: Math.round(b.y) };
    if (mode === "top") return { id: b.id, x: Math.round(b.x), y: Math.round(minY) };
    if (mode === "centerY") return { id: b.id, x: Math.round(b.x), y: Math.round(midY - b.height / 2) };
    return { id: b.id, x: Math.round(b.x), y: Math.round(maxY - b.height) };
  });
}

export function distributeBoxes(
  boxes: RectBox[],
  axis: DistributeAxis,
  minGap = 32
): { id: string; x: number; y: number }[] {
  if (boxes.length < 3) return boxes.map((b) => ({ id: b.id, x: b.x, y: b.y }));
  if (axis === "horizontal") {
    const sorted = [...boxes].sort((a, b) => a.x - b.x);
    const first = sorted[0];
    const last = sorted[sorted.length - 1];
    const totalW = sorted.reduce((acc, b) => acc + b.width, 0);
    const span = last.x + last.width - first.x;
    const gap = Math.max(minGap, (span - totalW) / (sorted.length - 1));
    let curX = first.x;
    return sorted.map((b) => {
      const out = { id: b.id, x: Math.round(curX), y: Math.round(b.y) };
      curX += b.width + gap;
      return out;
    });
  }
  const sorted = [...boxes].sort((a, b) => a.y - b.y);
  const first = sorted[0];
  const last = sorted[sorted.length - 1];
  const totalH = sorted.reduce((acc, b) => acc + b.height, 0);
  const span = last.y + last.height - first.y;
  const gap = Math.max(minGap, (span - totalH) / (sorted.length - 1));
  let curY = first.y;
  return sorted.map((b) => {
    const out = { id: b.id, x: Math.round(b.x), y: Math.round(curY) };
    curY += b.height + gap;
    return out;
  });
}

export function computeGroupFrameBounds(
  boxes: RectBox[],
  padX = 36,
  padTop = 56,
  padBottom = 36
): { x: number; y: number; width: number; height: number } | null {
  if (boxes.length === 0) return null;
  const minX = Math.min(...boxes.map((b) => b.x));
  const minY = Math.min(...boxes.map((b) => b.y));
  const maxX = Math.max(...boxes.map((b) => b.x + b.width));
  const maxY = Math.max(...boxes.map((b) => b.y + b.height));
  return {
    x: Math.round(minX - padX),
    y: Math.round(minY - padTop),
    width: Math.max(360, Math.round(maxX - minX + padX * 2)),
    height: Math.max(240, Math.round(maxY - minY + padTop + padBottom)),
  };
}

/**
 * Finds a clean nearby spawn coordinate that avoids stacking squarely on top of existing cards.
 */
export function findNonOverlappingSpawnPos(
  candidate: { x: number; y: number },
  size: { width: number; height: number },
  existing: RectBox[],
  maxSteps = 12
): { x: number; y: number } {
  const overlapsAny = (x: number, y: number) =>
    existing.some(
      (b) =>
        Math.abs(b.x - x) < 28 &&
        Math.abs(b.y - y) < 28 &&
        x < b.x + b.width &&
        x + size.width > b.x &&
        y < b.y + b.height &&
        y + size.height > b.y
    );

  let x = Math.round(candidate.x);
  let y = Math.round(candidate.y);
  for (let i = 0; i < maxSteps; i++) {
    if (!overlapsAny(x, y)) return { x, y };
    x += 40;
    y += 32;
  }
  return { x, y };
}

