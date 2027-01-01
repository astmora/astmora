import type { CanvasBlock, FlowEdgeData, ScreenNodeData } from "@/types";

export interface CardMetrics {
  cardWidth: number;
  estimatedHeight: number;
}

/**
 * Left-to-right topological layered layout for multi-screen user flows.
 * Connected screens flow horizontally by BFS depth from root nodes (in-degree 0);
 * disconnected orphan screens are arranged cleanly in rows underneath.
 */
export function computeTopologicalLayout(
  screens: ScreenNodeData[],
  edges: FlowEdgeData[],
  getMetrics: (viewport: ScreenNodeData["viewport"]) => CardMetrics
): { id: string; x: number; y: number }[] {
  if (screens.length === 0) return [];

  const screenMap = new Map(screens.map((s) => [s.id, s]));
  const adj = new Map<string, string[]>();
  const inDeg = new Map<string, number>();
  const connected = new Set<string>();

  for (const s of screens) {
    adj.set(s.id, []);
    inDeg.set(s.id, 0);
  }
  for (const e of edges) {
    if (!screenMap.has(e.source) || !screenMap.has(e.target) || e.source === e.target) continue;
    adj.get(e.source)!.push(e.target);
    inDeg.set(e.target, (inDeg.get(e.target) ?? 0) + 1);
    connected.add(e.source);
    connected.add(e.target);
  }

  const hGap = 96;
  const vGap = 72;
  const startX = 80;
  const startY = 80;

  // Remove cycle back-edges via DFS so the remaining graph is a strict DAG,
  // then assign left-to-right columns via Kahn's longest-path topological sort.
  const layerById = new Map<string, number>();
  const connectedScreens = screens.filter((s) => connected.has(s.id));
  const orphanScreens = screens.filter((s) => !connected.has(s.id));

  if (connectedScreens.length > 0) {
    const dagAdj = new Map<string, string[]>();
    const dagInDeg = new Map<string, number>();
    for (const s of connectedScreens) {
      dagAdj.set(s.id, []);
      dagInDeg.set(s.id, 0);
    }

    // Visit zero-in-degree roots first so natural entry screens stay in column 0
    const dfsOrder = [
      ...connectedScreens.filter((s) => (inDeg.get(s.id) ?? 0) === 0),
      ...connectedScreens.filter((s) => (inDeg.get(s.id) ?? 0) > 0),
    ];
    const visitState = new Map<string, 0 | 1 | 2>(); // 0=unvisited, 1=on-stack, 2=done
    const dfs = (u: string) => {
      visitState.set(u, 1);
      for (const v of adj.get(u) ?? []) {
        const st = visitState.get(v) ?? 0;
        if (st === 1) continue; // back-edge forming a cycle -> omit from DAG layering
        dagAdj.get(u)!.push(v);
        dagInDeg.set(v, (dagInDeg.get(v) ?? 0) + 1);
        if (st === 0) dfs(v);
      }
      visitState.set(u, 2);
    };
    for (const s of dfsOrder) {
      if ((visitState.get(s.id) ?? 0) === 0) dfs(s.id);
    }

    const queue: string[] = [];
    for (const s of connectedScreens) {
      if ((dagInDeg.get(s.id) ?? 0) === 0) {
        layerById.set(s.id, 0);
        queue.push(s.id);
      }
    }
    while (queue.length > 0) {
      const u = queue.shift()!;
      const uLayer = layerById.get(u) ?? 0;
      for (const v of dagAdj.get(u) ?? []) {
        const prev = layerById.get(v) ?? 0;
        if (uLayer + 1 > prev) layerById.set(v, uLayer + 1);
        const rem = (dagInDeg.get(v) ?? 1) - 1;
        dagInDeg.set(v, rem);
        if (rem === 0) queue.push(v);
      }
    }
    for (const s of connectedScreens) {
      if (!layerById.has(s.id)) layerById.set(s.id, 0);
    }
  }

  const columns = new Map<number, ScreenNodeData[]>();
  for (const s of connectedScreens) {
    const col = layerById.get(s.id) ?? 0;
    const list = columns.get(col) ?? [];
    list.push(s);
    columns.set(col, list);
  }

  const positions: { id: string; x: number; y: number }[] = [];
  const sortedCols = Array.from(columns.keys()).sort((a, b) => a - b);
  let cursorX = startX;
  let maxGraphBottom = startY;

  for (const colIdx of sortedCols) {
    const colScreens = columns.get(colIdx) ?? [];
    let colWidth = 0;
    let cursorY = startY;
    for (const s of colScreens) {
      const m = getMetrics(s.viewport);
      positions.push({ id: s.id, x: cursorX, y: cursorY });
      colWidth = Math.max(colWidth, m.cardWidth);
      cursorY += m.estimatedHeight + vGap;
    }
    maxGraphBottom = Math.max(maxGraphBottom, cursorY);
    cursorX += colWidth + hGap;
  }

  // Lay out disconnected orphan screens neatly in rows below the connected flow
  const orphanStartY = connectedScreens.length > 0 ? maxGraphBottom + 24 : startY;
  const cols = 3;
  let rowY = orphanStartY;
  for (let i = 0; i < orphanScreens.length; i += cols) {
    const rowItems = orphanScreens.slice(i, i + cols);
    let rowX = startX;
    let rowMaxH = 0;
    for (const s of rowItems) {
      const m = getMetrics(s.viewport);
      positions.push({ id: s.id, x: rowX, y: rowY });
      rowX += m.cardWidth + hGap;
      rowMaxH = Math.max(rowMaxH, m.estimatedHeight);
    }
    rowY += rowMaxH + vGap;
  }

  return positions;
}

export interface BlockLayoutUpdate {
  id: string;
  x: number;
  y: number;
  width?: number;
  height?: number;
}

/**
 * Organize the entire All-in-Canvas workspace into clean, readable widescreen zones:
 * - Top zone: Interactive prototype screens laid out left-to-right by flow topology.
 * - Below zone: Spatial blocks grouped into crisp multi-column grids (never a tall single noodle),
 *   with existing Frame containers automatically resized to neatly wrap their group.
 */
export function computeUnifiedCanvasLayout(
  screens: ScreenNodeData[],
  canvasBlocks: CanvasBlock[],
  edges: FlowEdgeData[],
  getMetrics: (viewport: ScreenNodeData["viewport"]) => CardMetrics
): {
  screenPositions: { id: string; x: number; y: number }[];
  blockLayouts: BlockLayoutUpdate[];
} {
  const screenIds = new Set(screens.map((s) => s.id));
  const screenOnlyEdges = edges.filter((e) => screenIds.has(e.source) && screenIds.has(e.target));
  const screenPositions = computeTopologicalLayout(screens, screenOnlyEdges, getMetrics);

  let screensMaxBottom = 80;
  for (const pos of screenPositions) {
    const scr = screens.find((s) => s.id === pos.id);
    const m = getMetrics(scr?.viewport ?? "mobile");
    screensMaxBottom = Math.max(screensMaxBottom, pos.y + m.estimatedHeight);
  }

  const blockLayouts: BlockLayoutUpdate[] = [];
  if (canvasBlocks.length === 0) {
    return { screenPositions, blockLayouts };
  }

  const frames = canvasBlocks.filter((b) => b.blockType === "frame");
  const prdLinkedBlocks = canvasBlocks.filter(
    (b) => b.blockType !== "frame" && Boolean(b.linkedBlockId)
  );
  const freeBlocks = canvasBlocks.filter(
    (b) => b.blockType !== "frame" && !b.linkedBlockId
  );

  const startX = 80;
  const sideBySideScreens =
    screens.length > 0 && screens.length <= 3 && prdLinkedBlocks.length + freeBlocks.length >= 2;
  let cursorY = screens.length > 0 && !sideBySideScreens ? screensMaxBottom + 110 : 80;
  const gapX = 48;
  const gapY = 36;
  let blocksMaxRight = startX;

  const layoutGrid = (
    items: CanvasBlock[],
    cols: number,
    originX: number,
    originY: number,
    fixedW?: number,
    fixedH?: number
  ) => {
    let rowY = originY;
    let maxRight = originX;
    for (let i = 0; i < items.length; i += cols) {
      const slice = items.slice(i, i + cols);
      let rowX = originX;
      let rowMaxH = 0;
      for (const blk of slice) {
        const w = fixedW ?? Math.max(220, Math.min(560, blk.width || 380));
        const h = fixedH ?? Math.max(180, Math.min(380, blk.height || 260));
        blockLayouts.push({ id: blk.id, x: Math.round(rowX), y: Math.round(rowY), width: w, height: h });
        rowX += w + gapX;
        maxRight = Math.max(maxRight, rowX - gapX);
        rowMaxH = Math.max(rowMaxH, h);
      }
      rowY += rowMaxH + gapY;
    }
    return {
      width: Math.max(360, maxRight - originX),
      height: Math.max(240, rowY - gapY - originY),
      bottom: rowY,
    };
  };

  let usedFrameIdx = 0;
  if (prdLinkedBlocks.length > 0) {
    const cols = prdLinkedBlocks.length >= 6 ? 4 : Math.max(2, Math.min(3, prdLinkedBlocks.length));
    const padX = 32;
    const padTop = 52;
    const padBottom = 32;
    const box = layoutGrid(prdLinkedBlocks, cols, startX + padX, cursorY + padTop, 370, 240);
    const frameW = Math.round(box.width + padX * 2);
    blocksMaxRight = Math.max(blocksMaxRight, startX + frameW);
    if (frames[usedFrameIdx]) {
      blockLayouts.push({
        id: frames[usedFrameIdx].id,
        x: startX,
        y: cursorY,
        width: frameW,
        height: Math.round(box.height + padTop + padBottom),
      });
      usedFrameIdx += 1;
    }
    cursorY = Math.round(cursorY + box.height + padTop + padBottom + 88);
  }

  if (freeBlocks.length > 0) {
    const cols = freeBlocks.length >= 8 ? 4 : Math.min(3, Math.max(1, freeBlocks.length));
    const padX = frames[usedFrameIdx] ? 32 : 0;
    const padTop = frames[usedFrameIdx] ? 52 : 0;
    const padBottom = frames[usedFrameIdx] ? 32 : 0;
    const box = layoutGrid(freeBlocks, cols, startX + padX, cursorY + padTop);
    const frameW = Math.round(box.width + padX * 2);
    blocksMaxRight = Math.max(blocksMaxRight, startX + frameW);
    if (frames[usedFrameIdx]) {
      blockLayouts.push({
        id: frames[usedFrameIdx].id,
        x: startX,
        y: cursorY,
        width: frameW,
        height: Math.round(box.height + padTop + padBottom),
      });
      usedFrameIdx += 1;
    }
    cursorY = Math.round(cursorY + box.height + padTop + padBottom + 88);
  }

  // Place small screen groups (1-3 screens) neatly beside the blocks zone for widescreen readability
  if (sideBySideScreens && screenPositions.length > 0) {
    const minScreenX = Math.min(...screenPositions.map((p) => p.x));
    const minScreenY = Math.min(...screenPositions.map((p) => p.y));
    const targetX = Math.round(blocksMaxRight + 96);
    const targetY = 104;
    for (const sp of screenPositions) {
      sp.x = Math.round(targetX + (sp.x - minScreenX));
      sp.y = Math.round(targetY + (sp.y - minScreenY));
    }
  }

  // Place any extra unused frames cleanly side-by-side below
  let fx = startX;
  for (let i = usedFrameIdx; i < frames.length; i++) {
    const f = frames[i];
    const fw = Math.min(720, Math.max(420, f.width || 600));
    const fh = Math.min(480, Math.max(300, f.height || 380));
    blockLayouts.push({ id: f.id, x: Math.round(fx), y: Math.round(cursorY), width: fw, height: fh });
    fx += fw + 48;
  }

  return { screenPositions, blockLayouts };
}
