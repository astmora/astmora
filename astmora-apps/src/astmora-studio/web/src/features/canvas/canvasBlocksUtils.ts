import type {
  CanvasBlock,
  CanvasBlockDataPayload,
  CanvasBlockType,
  PrdBlock,
  ProjectMeta,
  ScreenNodeData,
  StudioEpic,
} from "@/types";

export const CANVAS_BLOCK_META: Record<
  CanvasBlockType,
  { label: string; shortLabel: string; defaultWidth: number; defaultHeight: number }
> = {
  doc: { label: "Markdown 文档卡", shortLabel: "文档", defaultWidth: 390, defaultHeight: 310 },
  table: { label: "可视化表格卡", shortLabel: "表格", defaultWidth: 520, defaultHeight: 300 },
  code: { label: "代码块卡", shortLabel: "代码", defaultWidth: 460, defaultHeight: 300 },
  image: { label: "图片 / 灵感图", shortLabel: "图片", defaultWidth: 420, defaultHeight: 300 },
  mermaid: { label: "Mermaid 图表卡", shortLabel: "图表", defaultWidth: 480, defaultHeight: 330 },
  sticky: { label: "灵感便签", shortLabel: "便签", defaultWidth: 250, defaultHeight: 210 },
  frame: { label: "分区容器 Frame", shortLabel: "分区", defaultWidth: 880, defaultHeight: 580 },
};

export const MERMAID_PRESETS: { id: string; label: string; code: string }[] = [
  {
    id: "flowchart",
    label: "业务流程图",
    code: `flowchart LR
  A[用户进入] --> B{是否已登录}
  B -- 是 --> C[展示核心工作台]
  B -- 否 --> D[一键登录认证]
  D --> C`,
  },
  {
    id: "sequence",
    label: "接口时序图",
    code: `sequenceDiagram
  participant U as 用户前端
  participant API as 业务服务
  participant DB as 数据库
  U->>API: POST /api/orders
  API->>DB: 写入订单（幂等校验）
  DB-->>API: 订单 ID
  API-->>U: 200 OK`,
  },
  {
    id: "er",
    label: "数据 ER 图",
    code: `erDiagram
  USER ||--o{ ORDER : places
  ORDER ||--|{ ORDER_ITEM : contains
  USER {
    string id PK
    string name
  }
  ORDER {
    string id PK
    string status
    number total_cents
  }`,
  },
  {
    id: "state",
    label: "状态机",
    code: `stateDiagram-v2
  [*] --> Draft
  Draft --> Reviewing : 提交评审
  Reviewing --> Approved : 通过
  Reviewing --> Draft : 驳回修改
  Approved --> Released : 发布上线`,
  },
];

export function createDefaultCanvasBlock(
  projectId: string,
  epicId: string,
  blockType: CanvasBlockType,
  pos: { x: number; y: number },
  overrides?: Partial<CanvasBlock> & { imageDataUrl?: string }
): Partial<CanvasBlock> & { imageDataUrl?: string } {
  const meta = CANVAS_BLOCK_META[blockType];
  const id = overrides?.id || `BLK-${blockType.slice(0, 3).toUpperCase()}-${Date.now().toString(36).toUpperCase()}`;

  const base = {
    id,
    projectId,
    epicId,
    blockType,
    x: Math.round(pos.x),
    y: Math.round(pos.y),
    width: meta.defaultWidth,
    height: meta.defaultHeight,
    zIndex: blockType === "frame" ? -10 : 0,
    color: blockType === "sticky" ? "amber" : blockType === "frame" ? "slate" : "",
  };

  if (blockType === "doc") {
    return {
      ...base,
      title: "需求 / 文档卡片",
      content: "### 核心目标\n- 明确用户场景与核心价值\n\n### 关键验收条件\n- [ ] 正常主路径可用\n- [ ] 异常边界有清晰提示",
      data: {},
      ...overrides,
    };
  }
  if (blockType === "table") {
    return {
      ...base,
      title: "数据字典 / 字段表",
      content: "",
      data: {
        columns: ["字段 / 项", "类型", "必填", "说明与规则"],
        rows: [
          ["id", "string", "是", "全局唯一主键"],
          ["status", "enum", "是", "draft / active / done"],
          ["updatedAt", "datetime", "是", "最近更新时间戳"],
        ],
      },
      ...overrides,
    };
  }
  if (blockType === "code") {
    return {
      ...base,
      title: "接口协议 / 代码片段",
      content: `interface CreateOrderRequest {\n  itemId: string;\n  quantity: number;\n  idempotencyKey: string;\n}`,
      data: { language: "typescript" },
      ...overrides,
    };
  }
  if (blockType === "mermaid") {
    return {
      ...base,
      title: "业务流程图",
      content: MERMAID_PRESETS[0].code,
      data: {},
      ...overrides,
    };
  }
  if (blockType === "sticky") {
    return {
      ...base,
      title: "灵感便签",
      content: "记录评审结论、待确认问题或产品想法…",
      data: {},
      ...overrides,
    };
  }
  if (blockType === "frame") {
    return {
      ...base,
      title: "01 · 需求与流程分区",
      content: "把相关的文档、表格、图表和原型拖拽到此区域内，按分区导出为完整文档",
      data: {},
      ...overrides,
    };
  }
  // image
  return {
    ...base,
    title: "参考图片 / 截图",
    content: "",
    data: {},
    ...overrides,
  };
}

export function tableToMarkdown(columns: string[], rows: string[][]): string {
  const cols = columns.length > 0 ? columns : ["列 1", "列 2"];
  const esc = (cell: string) => String(cell ?? "").replace(/\|/g, "\\|").replace(/\r?\n/g, " ");
  const header = `| ${cols.map(esc).join(" | ")} |`;
  const sep = `| ${cols.map(() => "---").join(" | ")} |`;
  const body = rows.map((r) => `| ${cols.map((_, idx) => esc(r[idx] ?? "")).join(" | ")} |`);
  return [header, sep, ...body].join("\n");
}

export interface SmartPasteDraft {
  blockType: CanvasBlockType;
  title: string;
  content: string;
  data: CanvasBlockDataPayload;
}

const MERMAID_START_RE =
  /^(?:flowchart|graph|sequenceDiagram|classDiagram|stateDiagram(?:-v2)?|erDiagram|gantt|journey|pie|mindmap|timeline|gitGraph)\b/i;

/**
 * Inspect pasted plain text and automatically turn it into the richest matching
 * spatial block: Mermaid diagram, visual editable Table (GFM or Excel TSV),
 * syntax-highlighted Code block, or Markdown Doc card.
 */
export function parseClipboardIntoBlockDraft(rawText: string): SmartPasteDraft {
  const text = String(rawText || "").replace(/\r\n/g, "\n").trim();
  if (!text) {
    return { blockType: "doc", title: "粘贴文档", content: "", data: {} };
  }

  // 1. Fenced code block (including ```mermaid)
  const fenced = text.match(/^```([a-zA-Z0-9_-]*)\n([\s\S]*?)\n```$/);
  if (fenced) {
    const lang = (fenced[1] || "text").toLowerCase();
    const inner = fenced[2].trim();
    if (lang === "mermaid" || MERMAID_START_RE.test(inner)) {
      return { blockType: "mermaid", title: "流程图 / 架构图", content: inner, data: {} };
    }
    return {
      blockType: "code",
      title: `代码片段 (${lang || "text"})`,
      content: inner,
      data: { language: lang || "typescript" },
    };
  }

  // 2. Raw Mermaid text
  if (MERMAID_START_RE.test(text)) {
    return { blockType: "mermaid", title: "Mermaid 图表", content: text, data: {} };
  }

  const lines = text.split("\n").map((l) => l.trimEnd());

  // 3. Markdown GFM Table
  if (
    lines.length >= 2 &&
    lines[0].includes("|") &&
    /^\|?[\s:-]+\|[\s|:-]+$/.test(lines[1].trim())
  ) {
    const splitPipe = (line: string) => {
      const trimmed = line.trim().replace(/^\|/, "").replace(/\|$/, "");
      return trimmed.split("|").map((c) => c.trim());
    };
    const columns = splitPipe(lines[0]);
    if (columns.length >= 2) {
      const rows = lines
        .slice(2)
        .filter((l) => l.trim().includes("|"))
        .map((l) => {
          const cells = splitPipe(l);
          return columns.map((_, idx) => cells[idx] ?? "");
        });
      return {
        blockType: "table",
        title: "粘贴的表格",
        content: "",
        data: { columns, rows: rows.length > 0 ? rows : [columns.map(() => "")] },
      };
    }
  }

  // 4. TSV table copied from Excel / Google Sheets / Feishu
  if (lines.length >= 2 && lines[0].includes("\t")) {
    const parsedRows = lines.filter((l) => l.trim().length > 0).map((l) => l.split("\t").map((c) => c.trim()));
    const colCount = parsedRows[0]?.length ?? 0;
    if (colCount >= 2 && parsedRows.every((r) => r.length >= 2)) {
      const columns = parsedRows[0];
      const rows = parsedRows.slice(1).map((r) => columns.map((_, idx) => r[idx] ?? ""));
      return {
        blockType: "table",
        title: "导入的数据表",
        content: "",
        data: { columns, rows: rows.length > 0 ? rows : [columns.map(() => "")] },
      };
    }
  }

  // 5. Raw JSON object/array or SQL statement -> code block
  if (
    (text.startsWith("{") && text.endsWith("}")) ||
    (text.startsWith("[") && text.endsWith("]"))
  ) {
    try {
      const parsed = JSON.parse(text);
      return {
        blockType: "code",
        title: "JSON 数据结构",
        content: JSON.stringify(parsed, null, 2),
        data: { language: "json" },
      };
    } catch {
      // fall through
    }
  }
  if (/^(?:CREATE\s+TABLE|ALTER\s+TABLE|SELECT\s+.+\s+FROM|INSERT\s+INTO)\b/i.test(text)) {
    return {
      blockType: "code",
      title: "SQL 结构 / 查询",
      content: text,
      data: { language: "sql" },
    };
  }

  // 6. Default: Markdown Document card (derive title from first heading or first line)
  const headingMatch = lines[0]?.match(/^#{1,4}\s+(.+)$/);
  const derivedTitle = headingMatch
    ? headingMatch[1].trim().slice(0, 48)
    : lines[0].replace(/[*_`[\]]/g, "").trim().slice(0, 32) || "文档卡片";
  const body = headingMatch ? lines.slice(1).join("\n").trim() : text;
  return {
    blockType: "doc",
    title: derivedTitle,
    content: body || text,
    data: {},
  };
}

function renderSingleCanvasBlockMarkdown(block: CanvasBlock, prdById: Map<string, PrdBlock>): string {
  const heading = block.title?.trim() || block.id;
  if (block.blockType === "doc") {
    const linked = block.linkedBlockId ? prdById.get(block.linkedBlockId) : null;
    const body = linked ? linked.content : block.content;
    const metaTag = linked ? ` \`${linked.id} · ${linked.priority} · ${linked.status}\`` : "";
    return `### ${linked ? linked.title : heading}${metaTag}\n\n${body || "_暂无内容_"}`;
  }
  if (block.blockType === "table") {
    const cols = Array.isArray(block.data?.columns) ? block.data.columns : [];
    const rows = Array.isArray(block.data?.rows) ? block.data.rows : [];
    return `### ${heading}\n\n${tableToMarkdown(cols, rows)}`;
  }
  if (block.blockType === "code") {
    const lang = String(block.data?.language || "text");
    return `### ${heading}\n\n\`\`\`${lang}\n${block.content || ""}\n\`\`\``;
  }
  if (block.blockType === "mermaid") {
    return `### ${heading}\n\n\`\`\`mermaid\n${block.content || ""}\n\`\`\``;
  }
  if (block.blockType === "image") {
    const url = block.imageUrl || block.data?.imageUrl || "";
    const cap = block.content ? `\n\n> ${block.content}` : "";
    return `### ${heading}\n\n${url ? `![${heading}](${url})` : "_图片资源_"}${cap}`;
  }
  if (block.blockType === "sticky") {
    const quoted = (block.content || "")
      .split("\n")
      .map((l) => `> ${l}`)
      .join("\n");
    return `> **[便签 · ${heading}]**\n${quoted}`;
  }
  return "";
}

function isInsideFrame(block: { x: number; y: number; width?: number; height?: number }, frame: CanvasBlock): boolean {
  const cx = block.x + (block.width ?? 280) / 2;
  const cy = block.y + (block.height ?? 180) / 2;
  return (
    cx >= frame.x &&
    cx <= frame.x + frame.width &&
    cy >= frame.y &&
    cy <= frame.y + frame.height
  );
}

/**
 * Compile the entire All-in-Canvas workspace (Goals, Non-Goals, Frames + enclosed blocks,
 * ungrouped canvas blocks, remaining PRD blocks, prototype screens & flow edges) into a single
 * clean, portable Markdown (.md) document.
 */
export function exportSpatialWorkspaceMarkdown(project: ProjectMeta, epic: StudioEpic): string {
  const lines: string[] = [];
  lines.push(`# ${project.name} · ${epic.name}`);
  lines.push("");
  if (epic.summary?.trim()) {
    lines.push(`> ${epic.summary.trim()}`);
    lines.push("");
  }
  if (epic.goals?.length) {
    lines.push("## 核心目标 (Goals)");
    epic.goals.forEach((g) => lines.push(`- ${g}`));
    lines.push("");
  }
  if (epic.nonGoals?.length) {
    lines.push("## 非目标 / 边界 (Non-Goals)");
    epic.nonGoals.forEach((g) => lines.push(`- ${g}`));
    lines.push("");
  }

  const prdById = new Map((epic.prdBlocks || []).map((b) => [b.id, b]));
  const renderedPrdIds = new Set<string>();
  const allBlocks = epic.canvasBlocks || [];
  const frames = allBlocks
    .filter((b) => b.blockType === "frame")
    .sort((a, b) => (Math.abs(a.y - b.y) > 160 ? a.y - b.y : a.x - b.x));
  const contentBlocks = allBlocks
    .filter((b) => b.blockType !== "frame")
    .sort((a, b) => (Math.abs(a.y - b.y) > 120 ? a.y - b.y : a.x - b.x));
  const assignedBlockIds = new Set<string>();

  for (const frame of frames) {
    const inside = contentBlocks.filter((b) => !assignedBlockIds.has(b.id) && isInsideFrame(b, frame));
    const screensInside = (epic.screens || []).filter((s) =>
      isInsideFrame({ x: s.x, y: s.y, width: s.viewport === "desktop" ? 440 : 272, height: 340 }, frame)
    );
    lines.push(`## ${frame.title || "画布分区"}`);
    if (frame.content?.trim()) lines.push(`_${frame.content.trim()}_`);
    lines.push("");
    for (const b of inside) {
      assignedBlockIds.add(b.id);
      if (b.linkedBlockId) renderedPrdIds.add(b.linkedBlockId);
      const md = renderSingleCanvasBlockMarkdown(b, prdById);
      if (md) lines.push(md, "");
    }
    if (screensInside.length > 0) {
      lines.push("### 区域关联原型屏");
      for (const s of screensInside) {
        lines.push(`- **${s.title}** (\`${s.id}\` · \`${s.route}\` · ${s.viewport})：${s.summary || "交互原型"}`);
      }
      lines.push("");
    }
  }

  const ungrouped = contentBlocks.filter((b) => !assignedBlockIds.has(b.id));
  if (ungrouped.length > 0) {
    lines.push("## 画布文档与素材");
    lines.push("");
    for (const b of ungrouped) {
      if (b.linkedBlockId) renderedPrdIds.add(b.linkedBlockId);
      const md = renderSingleCanvasBlockMarkdown(b, prdById);
      if (md) lines.push(md, "");
    }
  }

  const remainingPrds = (epic.prdBlocks || []).filter((b) => !renderedPrdIds.has(b.id));
  if (remainingPrds.length > 0) {
    lines.push("## 结构化需求规格 (PRD)");
    lines.push("");
    for (const b of remainingPrds) {
      lines.push(`### [${b.id}] ${b.title} (${b.priority} · ${b.kind} · ${b.status})`);
      if (b.screenIds?.length) lines.push(`关联画布屏幕：${b.screenIds.map((s) => `\`${s}\``).join(", ")}`);
      lines.push("");
      lines.push(b.content || "_暂无描述_");
      lines.push("");
    }
  }

  if (epic.stateMachineMermaid?.trim()) {
    lines.push("## 迭代主流程 / 状态机");
    lines.push("");
    lines.push("```mermaid");
    lines.push(epic.stateMachineMermaid.trim());
    lines.push("```");
    lines.push("");
  }

  if ((epic.screens || []).length > 0) {
    lines.push("## 交互原型屏清单");
    lines.push("");
    lines.push("| 屏幕 ID | 名称 | 路由 | 端型 | 关联 PRD | 摘要 |");
    lines.push("| --- | --- | --- | --- | --- | --- |");
    for (const s of epic.screens) {
      lines.push(
        `| ${s.id} | ${s.title} | \`${s.route}\` | ${s.viewport} | ${(s.linkedBlockIds || []).join(", ") || "-"} | ${(s.summary || "").replace(/\|/g, "\\|")} |`
      );
    }
    lines.push("");
  }

  if ((epic.edges || []).length > 0) {
    lines.push("## 节点流转关系");
    lines.push("");
    for (const e of epic.edges) {
      lines.push(`- \`${e.source}\` → \`${e.target}\`${e.label ? `：${e.label}` : ""}`);
    }
    lines.push("");
  }

  return lines.join("\n");
}

/**
 * Build a concise, structured AI prompt context summarizing all currently selected
 * spatial cards & prototype screens, along with an anchor coordinate where AI can place
 * newly created blocks/screens without overlapping the user's selection.
 */
export function summarizeSelectionForAi(
  selectedScreens: ScreenNodeData[],
  selectedBlocks: CanvasBlock[],
  prdById: Map<string, PrdBlock>
): { summaryText: string; anchorX: number; anchorY: number } {
  const parts: string[] = [];
  let maxRight = 80;
  let minY = Infinity;

  for (const s of selectedScreens) {
    const w = s.viewport === "desktop" ? 440 : 272;
    maxRight = Math.max(maxRight, s.x + w);
    minY = Math.min(minY, s.y);
    parts.push(
      `- [原型屏 ${s.id}] ${s.title} (路由: ${s.route}, 视口: ${s.viewport}, 关联PRD: ${s.linkedBlockIds.join(",") || "无"})\n  摘要: ${s.summary || "无"}`
    );
  }
  for (const b of selectedBlocks) {
    maxRight = Math.max(maxRight, b.x + b.width);
    minY = Math.min(minY, b.y);
    if (b.blockType === "table") {
      const cols = Array.isArray(b.data?.columns) ? b.data.columns : [];
      const rows = Array.isArray(b.data?.rows) ? b.data.rows : [];
      parts.push(`- [表格卡 ${b.id}] ${b.title}\n${tableToMarkdown(cols, rows)}`);
    } else if (b.blockType === "code") {
      parts.push(`- [代码卡 ${b.id}] ${b.title} (${b.data?.language || "text"})\n\`\`\`${b.data?.language || ""}\n${b.content.slice(0, 800)}\n\`\`\``);
    } else if (b.blockType === "mermaid") {
      parts.push(`- [图表卡 ${b.id}] ${b.title}\n\`\`\`mermaid\n${b.content.slice(0, 800)}\n\`\`\``);
    } else if (b.blockType === "image") {
      parts.push(`- [图片卡 ${b.id}] ${b.title} (${b.imageUrl || "已上传图片"}) 说明: ${b.content || "无"}`);
    } else {
      const linked = b.linkedBlockId ? prdById.get(b.linkedBlockId) : null;
      const body = linked ? linked.content : b.content;
      parts.push(
        `- [${CANVAS_BLOCK_META[b.blockType].shortLabel}卡 ${b.id}${linked ? ` / 关联PRD ${linked.id}` : ""}] ${linked?.title || b.title}\n  ${body.slice(0, 600)}`
      );
    }
  }

  return {
    summaryText: parts.join("\n"),
    anchorX: Math.round(maxRight + 80),
    anchorY: Math.round(Number.isFinite(minY) ? minY : 80),
  };
}
