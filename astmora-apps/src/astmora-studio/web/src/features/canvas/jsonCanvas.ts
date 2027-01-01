import type {
  CanvasBlock,
  CanvasBlockType,
  CanvasBoard,
  FlowEdgeData,
  PrdBlock,
  ScreenNodeData,
} from "@/types";
import { parseClipboardIntoBlockDraft, tableToMarkdown } from "./canvasBlocksUtils.ts";

// ============================================================================
// JSON Canvas 1.0 Specification (https://jsoncanvas.org/spec/1.0/)
// Interoperable with Obsidian & JSON Canvas viewers, plus lossless `astmora`
// extension payload for live interactive HTML screens, editable tables & PRDs.
// ============================================================================

export type JsonCanvasSide = "top" | "right" | "bottom" | "left";

export interface JsonCanvasNode {
  id: string;
  type: "text" | "file" | "link" | "group";
  x: number;
  y: number;
  width: number;
  height: number;
  color?: string;
  text?: string;
  file?: string;
  url?: string;
  label?: string;
  astmora?: {
    kind: "screen" | "canvas_block";
    blockType?: CanvasBlockType;
    title?: string;
    color?: string;
    zIndex?: number;
    linkedBlockId?: string | null;
    content?: string;
    data?: Record<string, unknown>;
    imageUrl?: string | null;
    // Screen fields
    route?: string;
    viewport?: "mobile" | "desktop";
    template?: string;
    summary?: string;
    linkedBlockIds?: string[];
    htmlCode?: string | null;
    imageDataUrl?: string | null;
    states?: ScreenNodeData["states"];
    customSections?: ScreenNodeData["customSections"];
  };
}

export interface JsonCanvasEdge {
  id: string;
  fromNode: string;
  toNode: string;
  fromSide?: JsonCanvasSide;
  toSide?: JsonCanvasSide;
  color?: string;
  label?: string;
  astmora?: {
    condition?: string | null;
  };
}

export interface JsonCanvasDocument {
  nodes: JsonCanvasNode[];
  edges: JsonCanvasEdge[];
  astmoraMeta?: {
    spec: "jsoncanvas-1.0";
    generator: "astmora-studio";
    boardName: string;
    exportedAt: string;
  };
}

const COLOR_TO_JC: Record<string, string> = {
  rose: "1",
  amber: "2",
  emerald: "4",
  sky: "5",
  violet: "6",
};

const JC_TO_COLOR: Record<string, string> = {
  "1": "rose",
  "2": "amber",
  "3": "amber",
  "4": "emerald",
  "5": "sky",
  "6": "violet",
};

export function exportBoardToJsonCanvas(
  board: Pick<CanvasBoard, "id" | "name"> | null,
  screens: ScreenNodeData[],
  blocks: CanvasBlock[],
  edges: FlowEdgeData[],
  prdById: Map<string, PrdBlock>
): JsonCanvasDocument {
  const nodes: JsonCanvasNode[] = [];

  for (const blk of blocks) {
    const jcColor = COLOR_TO_JC[blk.color] || undefined;
    if (blk.blockType === "frame") {
      nodes.push({
        id: blk.id,
        type: "group",
        x: Math.round(blk.x),
        y: Math.round(blk.y),
        width: Math.round(blk.width || 600),
        height: Math.round(blk.height || 400),
        color: jcColor,
        label: blk.title || "分区",
        astmora: {
          kind: "canvas_block",
          blockType: "frame",
          title: blk.title,
          color: blk.color,
          zIndex: blk.zIndex,
          content: blk.content,
        },
      });
      continue;
    }

    let text = "";
    if (blk.blockType === "doc") {
      const linked = blk.linkedBlockId ? prdById.get(blk.linkedBlockId) : null;
      const t = linked?.title || blk.title || "文档";
      const body = linked?.content ?? blk.content ?? "";
      text = `## ${t}\n\n${body}`;
    } else if (blk.blockType === "table") {
      const cols = Array.isArray(blk.data?.columns) ? blk.data.columns.map(String) : [];
      const rows = Array.isArray(blk.data?.rows)
        ? blk.data.rows.map((r) => (Array.isArray(r) ? r.map(String) : []))
        : [];
      text = `### ${blk.title || "表格"}\n\n${tableToMarkdown(cols, rows)}`;
    } else if (blk.blockType === "code") {
      const lang = String(blk.data?.language || "text");
      text = `### ${blk.title || "代码"}\n\n\`\`\`${lang}\n${blk.content || ""}\n\`\`\``;
    } else if (blk.blockType === "mermaid") {
      text = `### ${blk.title || "流程图"}\n\n\`\`\`mermaid\n${blk.content || ""}\n\`\`\``;
    } else if (blk.blockType === "image") {
      const img = blk.imageUrl || (typeof blk.data?.imageUrl === "string" ? blk.data.imageUrl : "");
      text = `### ${blk.title || "图片"}\n\n${img ? `![${blk.title || "image"}](${img})` : ""}${blk.content ? `\n\n${blk.content}` : ""}`;
    } else {
      text = blk.content || blk.title || "";
    }

    nodes.push({
      id: blk.id,
      type: "text",
      x: Math.round(blk.x),
      y: Math.round(blk.y),
      width: Math.round(blk.width || 360),
      height: Math.round(blk.height || 260),
      color: jcColor,
      text,
      astmora: {
        kind: "canvas_block",
        blockType: blk.blockType,
        title: blk.title,
        color: blk.color,
        zIndex: blk.zIndex,
        linkedBlockId: blk.linkedBlockId || null,
        content: blk.content,
        data: blk.data,
        imageUrl: blk.imageUrl || null,
      },
    });
  }

  for (const scr of screens) {
    const isDesktop = scr.viewport === "desktop";
    const width = isDesktop ? 440 : 272;
    const height = isDesktop ? 368 : 498;
    const summaryText = [
      `## [UI 原型] ${scr.title}`,
      `- 路由：\`${scr.route}\` · 视口：${scr.viewport}`,
      scr.linkedBlockIds.length ? `- 关联 PRD：${scr.linkedBlockIds.join(", ")}` : "",
      scr.summary ? `\n${scr.summary}` : "",
    ]
      .filter(Boolean)
      .join("\n");

    nodes.push({
      id: scr.id,
      type: "text",
      x: Math.round(scr.x),
      y: Math.round(scr.y),
      width,
      height,
      color: "4",
      text: summaryText,
      astmora: {
        kind: "screen",
        title: scr.title,
        route: scr.route,
        viewport: scr.viewport,
        template: scr.template,
        summary: scr.summary,
        linkedBlockIds: scr.linkedBlockIds,
        htmlCode: scr.htmlCode || null,
        imageDataUrl: scr.imageDataUrl || null,
        states: scr.states,
        customSections: scr.customSections || null,
      },
    });
  }

  const nodeIds = new Set(nodes.map((n) => n.id));
  const jcEdges: JsonCanvasEdge[] = edges
    .filter((e) => nodeIds.has(e.source) && nodeIds.has(e.target))
    .map((e) => ({
      id: e.id,
      fromNode: e.source,
      toNode: e.target,
      fromSide: "right",
      toSide: "left",
      label: e.label || undefined,
      astmora: e.condition ? { condition: e.condition } : undefined,
    }));

  return {
    nodes,
    edges: jcEdges,
    astmoraMeta: {
      spec: "jsoncanvas-1.0",
      generator: "astmora-studio",
      boardName: board?.name || "画布",
      exportedAt: new Date().toISOString(),
    },
  };
}

export interface ImportedJsonCanvasPayload {
  boardName?: string;
  screens: Partial<ScreenNodeData>[];
  blocks: (Partial<CanvasBlock> & { imageDataUrl?: string })[];
  edges: Partial<FlowEdgeData>[];
}

/**
 * Parse ANY standard JSON Canvas 1.0 (.canvas) file — both lossless Astmora exports
 * and external Obsidian / third-party .canvas files — with remapped unique IDs so
 * importing never collides with existing nodes in the target project.
 */
export function parseJsonCanvasFile(
  rawText: string,
  projectId: string,
  epicId: string,
  boardId: string
): ImportedJsonCanvasPayload {
  const parsed = JSON.parse(rawText) as Partial<JsonCanvasDocument>;
  if (!parsed || !Array.isArray(parsed.nodes)) {
    throw new Error("无效的 .canvas 文件：缺少标准 JSON Canvas 1.0 的 nodes 数组");
  }

  const suffix = Date.now().toString(36).slice(-4).toUpperCase();
  const idMap = new Map<string, string>();
  const remapId = (origId: string, prefix: string, idx: number) => {
    const clean = String(origId || `${prefix}-${idx}`).replace(/[^A-Za-z0-9_-]/g, "").slice(0, 20);
    const next = `${clean}-${suffix}`;
    idMap.set(String(origId), next);
    return next;
  };

  const screens: Partial<ScreenNodeData>[] = [];
  const blocks: (Partial<CanvasBlock> & { imageDataUrl?: string })[] = [];

  parsed.nodes.forEach((node, idx) => {
    if (!node || typeof node !== "object") return;
    const x = Number.isFinite(Number(node.x)) ? Math.round(Number(node.x)) : idx * 40;
    const y = Number.isFinite(Number(node.y)) ? Math.round(Number(node.y)) : idx * 40;
    const width = Number.isFinite(Number(node.width)) ? Math.max(160, Math.round(Number(node.width))) : 380;
    const height = Number.isFinite(Number(node.height)) ? Math.max(120, Math.round(Number(node.height))) : 260;

    // 1. Lossless Astmora Screen restoration
    if (node.astmora?.kind === "screen") {
      const sid = remapId(node.id, "SCR", idx);
      screens.push({
        id: sid,
        projectId,
        epicId,
        boardId,
        title: node.astmora.title || "导入原型屏",
        route: node.astmora.route || `/imported-${idx + 1}`,
        viewport: node.astmora.viewport === "desktop" ? "desktop" : "mobile",
        template: node.astmora.template || "live-html",
        summary: node.astmora.summary || "",
        x,
        y,
        linkedBlockIds: Array.isArray(node.astmora.linkedBlockIds) ? node.astmora.linkedBlockIds : [],
        stale: false,
        htmlCode: node.astmora.htmlCode || undefined,
        imageDataUrl: node.astmora.imageDataUrl || undefined,
        states: node.astmora.states ?? {
          normal: "默认正常态",
          empty: "空状态",
          loading: "加载中",
          error: "异常态",
        },
        customSections: node.astmora.customSections ?? null,
        revisions: [],
        version: 1,
      });
      return;
    }

    // 2. Lossless Astmora Spatial Block restoration
    if (node.astmora?.kind === "canvas_block" && node.astmora.blockType) {
      const bid = remapId(node.id, "BLK", idx);
      blocks.push({
        id: bid,
        projectId,
        epicId,
        boardId,
        blockType: node.astmora.blockType,
        title: node.astmora.title || node.label || "画布卡片",
        x,
        y,
        width,
        height,
        zIndex: node.astmora.zIndex ?? (node.astmora.blockType === "frame" ? -10 : 0),
        color: node.astmora.color || JC_TO_COLOR[String(node.color || "")] || "",
        content: node.astmora.content ?? "",
        data: {
          ...(node.astmora.data || {}),
          ...(node.astmora.imageUrl ? { imageUrl: node.astmora.imageUrl } : {}),
        },
        linkedBlockId: node.astmora.linkedBlockId || null,
      });
      return;
    }

    // 3. Universal JSON Canvas 1.0 import (e.g. from Obsidian / Kinopio / VS Code)
    const bid = remapId(node.id, "JC", idx);
    const mappedColor = JC_TO_COLOR[String(node.color || "")] || "";
    if (node.type === "group") {
      blocks.push({
        id: bid,
        projectId,
        epicId,
        boardId,
        blockType: "frame",
        title: node.label || "导入分区",
        x,
        y,
        width,
        height,
        zIndex: -10,
        color: mappedColor || "slate",
        content: "",
        data: {},
      });
      return;
    }

    if (node.type === "file" && node.file) {
      const isImg = /\.(png|jpe?g|webp|gif|svg)$/i.test(node.file);
      blocks.push({
        id: bid,
        projectId,
        epicId,
        boardId,
        blockType: isImg ? "image" : "doc",
        title: node.file.split("/").pop() || "文件引用",
        x,
        y,
        width,
        height,
        zIndex: 0,
        color: mappedColor,
        content: isImg ? "" : `引用文件：\`${node.file}\``,
        data: isImg ? { imageUrl: node.file } : {},
      });
      return;
    }

    if (node.type === "link" && node.url) {
      blocks.push({
        id: bid,
        projectId,
        epicId,
        boardId,
        blockType: "doc",
        title: "外部链接",
        x,
        y,
        width,
        height,
        zIndex: 0,
        color: mappedColor,
        content: `[${node.url}](${node.url})`,
        data: {},
      });
      return;
    }

    // Standard `text` node -> smart-classify into table / mermaid / code / doc!
    const rawNodeText = String(node.text || "").trim();
    const draft = parseClipboardIntoBlockDraft(rawNodeText);
    blocks.push({
      id: bid,
      projectId,
      epicId,
      boardId,
      blockType: draft.blockType,
      title: draft.title,
      x,
      y,
      width,
      height,
      zIndex: 0,
      color: mappedColor,
      content: draft.content,
      data: draft.data,
    });
  });

  const edges: Partial<FlowEdgeData>[] = [];
  if (Array.isArray(parsed.edges)) {
    parsed.edges.forEach((e, idx) => {
      if (!e || !e.fromNode || !e.toNode) return;
      const src = idMap.get(String(e.fromNode));
      const tgt = idMap.get(String(e.toNode));
      if (!src || !tgt || src === tgt) return;
      edges.push({
        id: `EDGE-IMP-${suffix}-${idx}`,
        projectId,
        epicId,
        boardId,
        source: src,
        target: tgt,
        label: String(e.label || ""),
        condition: e.astmora?.condition ?? null,
      });
    });
  }

  return {
    boardName: parsed.astmoraMeta?.boardName,
    screens,
    blocks,
    edges,
  };
}
