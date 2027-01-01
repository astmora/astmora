import React, { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import { Handle, NodeResizer, Position, type Node, type NodeProps } from "@xyflow/react";
import {
  Check,
  Code2,
  Copy,
  CopyPlus,
  FileText,
  Frame as FrameIcon,
  GitBranch,
  Image as ImageIcon,
  Maximize2,
  Pencil,
  Plus,
  Sparkles,
  StickyNote,
  Table2,
  Trash2,
  Type,
  Wand2,
  X,
} from "lucide-react";
import { MarkdownView } from "@/components/MarkdownView";
import { MermaidPreview } from "@/features/prd/MermaidPreview";
import { resolveApiUrl } from "@/lib/apiClient";
import { notifyToast } from "@/stores/feedbackStore";
import type { CanvasBlock, PrdBlock } from "@/types";
import { MERMAID_PRESETS, tableToMarkdown } from "./canvasBlocksUtils";

export interface SpatialBlockActions {
  canWrite: boolean;
  selectedCount: number;
  prdById: Map<string, PrdBlock>;
  onUpdateBlock: (block: CanvasBlock) => void;
  onUpdateLinkedPrd: (block: PrdBlock) => void;
  onPromoteToPrd: (block: CanvasBlock) => void;
  onDeleteBlock: (blockId: string) => void;
  onDuplicateBlock?: (blockId: string) => void;
  onResizeStop: (blockId: string, x: number, y: number, width: number, height: number) => void;
  onGeneratePrototypeFromBlock: (block: CanvasBlock) => void;
  onAskAiAboutBlock: (block: CanvasBlock) => void;
  onBranchBlock: (block: CanvasBlock, side: "right" | "bottom") => void;
  onOpenImageLightbox: (src: string, title: string) => void;
  onCreateDocAtClientPos?: (clientX: number, clientY: number) => void;
}

const NOOP_SPATIAL_ACTIONS: SpatialBlockActions = {
  canWrite: true,
  selectedCount: 0,
  prdById: new Map(),
  onUpdateBlock: () => {},
  onUpdateLinkedPrd: () => {},
  onPromoteToPrd: () => {},
  onDeleteBlock: () => {},
  onDuplicateBlock: () => {},
  onResizeStop: () => {},
  onGeneratePrototypeFromBlock: () => {},
  onAskAiAboutBlock: () => {},
  onBranchBlock: () => {},
  onOpenImageLightbox: () => {},
};

export const SpatialBlockActionsContext =
  createContext<SpatialBlockActions>(NOOP_SPATIAL_ACTIONS);

export interface SpatialNodePayload extends Record<string, unknown> {
  block: CanvasBlock;
  dimmed?: boolean;
}

const STICKY_PALETTES: Record<
  string,
  { bg: string; border: string; header: string; dot: string }
> = {
  amber: {
    bg: "bg-amber-50/95 dark:bg-amber-950/60",
    border: "border-amber-300/80 dark:border-amber-700/70",
    header: "text-amber-900 dark:text-amber-200",
    dot: "#f59e0b",
  },
  emerald: {
    bg: "bg-emerald-50/95 dark:bg-emerald-950/60",
    border: "border-emerald-300/80 dark:border-emerald-700/70",
    header: "text-emerald-900 dark:text-emerald-200",
    dot: "#10b981",
  },
  sky: {
    bg: "bg-sky-50/95 dark:bg-sky-950/60",
    border: "border-sky-300/80 dark:border-sky-700/70",
    header: "text-sky-900 dark:text-sky-200",
    dot: "#0ea5e9",
  },
  rose: {
    bg: "bg-rose-50/95 dark:bg-rose-950/60",
    border: "border-rose-300/80 dark:border-rose-700/70",
    header: "text-rose-900 dark:text-rose-200",
    dot: "#f43f5e",
  },
  violet: {
    bg: "bg-violet-50/95 dark:bg-violet-950/60",
    border: "border-violet-300/80 dark:border-violet-700/70",
    header: "text-violet-900 dark:text-violet-200",
    dot: "#8b5cf6",
  },
};

const FRAME_PALETTES: Record<string, { bg: string; border: string; pill: string; dot: string }> = {
  slate: {
    bg: "bg-slate-500/[0.045] dark:bg-slate-300/[0.035]",
    border: "border-slate-400/45 dark:border-slate-500/40",
    pill: "bg-slate-100 text-slate-700 border-slate-300/80 dark:bg-slate-800 dark:text-slate-200 dark:border-slate-700",
    dot: "#64748b",
  },
  emerald: {
    bg: "bg-emerald-500/[0.05] dark:bg-emerald-400/[0.04]",
    border: "border-emerald-500/40",
    pill: "bg-emerald-50 text-emerald-800 border-emerald-300/80 dark:bg-emerald-950/80 dark:text-emerald-200 dark:border-emerald-800",
    dot: "#10b981",
  },
  sky: {
    bg: "bg-sky-500/[0.05] dark:bg-sky-400/[0.04]",
    border: "border-sky-500/40",
    pill: "bg-sky-50 text-sky-800 border-sky-300/80 dark:bg-sky-950/80 dark:text-sky-200 dark:border-sky-800",
    dot: "#0ea5e9",
  },
  violet: {
    bg: "bg-violet-500/[0.05] dark:bg-violet-400/[0.04]",
    border: "border-violet-500/40",
    pill: "bg-violet-50 text-violet-800 border-violet-300/80 dark:bg-violet-950/80 dark:text-violet-200 dark:border-violet-800",
    dot: "#8b5cf6",
  },
  amber: {
    bg: "bg-amber-500/[0.055] dark:bg-amber-400/[0.04]",
    border: "border-amber-500/40",
    pill: "bg-amber-50 text-amber-800 border-amber-300/80 dark:bg-amber-950/80 dark:text-amber-200 dark:border-amber-800",
    dot: "#f59e0b",
  },
};

const CODE_LANGUAGES = [
  "typescript",
  "tsx",
  "javascript",
  "json",
  "sql",
  "python",
  "go",
  "bash",
  "yaml",
  "html",
  "css",
  "markdown",
];

function FourWayHandles({ subtle = false }: { subtle?: boolean }) {
  const cls = subtle
    ? "!w-2.5 !h-2.5 !bg-[var(--accent)]/80 !border-2 !border-[var(--panel)] opacity-0 group-hover:opacity-100 transition-opacity"
    : "!w-2.5 !h-2.5 !bg-[var(--accent)] !border-2 !border-[var(--panel)] opacity-0 group-hover:opacity-100 transition-opacity";
  return (
    <>
      <Handle type="target" position={Position.Left} id="l-in" className={cls} />
      <Handle type="source" position={Position.Right} id="r-out" className={cls} />
      <Handle type="target" position={Position.Top} id="t-in" className={cls} />
      <Handle type="source" position={Position.Bottom} id="b-out" className={cls} />
    </>
  );
}

/** BoardMix-style quick branch (+) micro-buttons on right & bottom edges */
function QuickBranchButtons({
  block,
  selected,
  canWrite,
  onBranch,
}: {
  block: CanvasBlock;
  selected?: boolean;
  canWrite: boolean;
  onBranch: (block: CanvasBlock, side: "right" | "bottom") => void;
}) {
  if (!canWrite) return null;
  const vis = selected ? "opacity-90" : "opacity-0 group-hover:opacity-85";
  return (
    <>
      <button
        type="button"
        onClick={(e) => {
          e.stopPropagation();
          onBranch(block, "right");
        }}
        title="向右快速延伸一张关联卡片并自动连线"
        className={`nodrag absolute -right-3.5 top-1/2 -translate-y-1/2 z-20 w-5 h-5 rounded-full border border-[var(--accent)]/50 bg-[var(--panel)] text-[var(--accent)] hover:bg-[var(--accent)] hover:text-white shadow-sm flex items-center justify-center transition ${vis}`}
      >
        <Plus className="w-3 h-3" />
      </button>
      <button
        type="button"
        onClick={(e) => {
          e.stopPropagation();
          onBranch(block, "bottom");
        }}
        title="向下快速延伸一张关联卡片并自动连线"
        className={`nodrag absolute -bottom-3.5 left-1/2 -translate-x-1/2 z-20 w-5 h-5 rounded-full border border-[var(--accent)]/50 bg-[var(--panel)] text-[var(--accent)] hover:bg-[var(--accent)] hover:text-white shadow-sm flex items-center justify-center transition ${vis}`}
      >
        <Plus className="w-3 h-3" />
      </button>
    </>
  );
}

/** BoardMix-style floating contextual toolbar appearing cleanly ABOVE the selected card */
function FloatingCardContextBar({
  visible,
  children,
}: {
  visible?: boolean;
  children: React.ReactNode;
}) {
  if (!visible) return null;
  return (
    <div
      onClick={(e) => e.stopPropagation()}
      className="nodrag absolute -top-11 left-1/2 -translate-x-1/2 z-30 flex flex-nowrap items-center gap-0.5 rounded-xl border border-[var(--line-strong)] bg-[var(--panel)]/98 backdrop-blur-md px-1.5 py-1 shadow-[0_10px_28px_-8px_rgba(15,23,42,0.4)] text-[11.5px] whitespace-nowrap"
    >
      {children}
    </div>
  );
}

const CODE_TOKEN_RE =
  /(\/\/.*$|\/\*[\s\S]*?\*\/|#.*$|--.*$|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|`(?:\\.|[^`\\])*`|\b(?:const|let|var|function|return|interface|type|export|import|from|async|await|if|else|for|while|class|extends|implements|new|try|catch|throw|SELECT|FROM|WHERE|INSERT|INTO|VALUES|UPDATE|SET|DELETE|CREATE|TABLE|INDEX|PRIMARY|KEY|NOT|NULL|DEFAULT|JOIN|ON|ORDER|BY|GROUP|LIMIT|def|struct|func|package|true|false|null|undefined|string|number|boolean|void)\b|\b\d+(?:\.\d+)?\b)/gm;

function renderHighlightedLine(line: string): React.ReactNode {
  const tokens = line.split(CODE_TOKEN_RE);
  return tokens.map((tok, i) => {
    if (!tok) return null;
    if (/^(?:\/\/|\/\*|#|--)/.test(tok)) {
      return (
        <span key={i} className="text-slate-400 dark:text-slate-500 italic">
          {tok}
        </span>
      );
    }
    if (/^["'`]/.test(tok)) {
      return (
        <span key={i} className="text-emerald-600 dark:text-emerald-400">
          {tok}
        </span>
      );
    }
    if (/^\d/.test(tok)) {
      return (
        <span key={i} className="text-amber-600 dark:text-amber-400">
          {tok}
        </span>
      );
    }
    if (
      /^(?:const|let|var|function|return|interface|type|export|import|from|async|await|if|else|for|while|class|extends|implements|new|try|catch|throw|SELECT|FROM|WHERE|INSERT|INTO|VALUES|UPDATE|SET|DELETE|CREATE|TABLE|INDEX|PRIMARY|KEY|NOT|NULL|DEFAULT|JOIN|ON|ORDER|BY|GROUP|LIMIT|def|struct|func|package|true|false|null|undefined|string|number|boolean|void)$/.test(
        tok
      )
    ) {
      return (
        <span key={i} className="text-indigo-600 dark:text-indigo-400 font-medium">
          {tok}
        </span>
      );
    }
    return <React.Fragment key={i}>{tok}</React.Fragment>;
  });
}

const DOC_ACCENTS: Record<string, { border: string; header: string; dot: string; label: string }> = {
  "": { border: "", header: "bg-[var(--surface-subtle)]/50", dot: "#94a3b8", label: "默认" },
  emerald: { border: "!border-emerald-400/70 dark:!border-emerald-600/60", header: "bg-emerald-500/[0.08]", dot: "#10b981", label: "绿" },
  sky: { border: "!border-sky-400/70 dark:!border-sky-600/60", header: "bg-sky-500/[0.08]", dot: "#0ea5e9", label: "蓝" },
  amber: { border: "!border-amber-400/70 dark:!border-amber-600/60", header: "bg-amber-500/[0.08]", dot: "#f59e0b", label: "黄" },
  rose: { border: "!border-rose-400/70 dark:!border-rose-600/60", header: "bg-rose-500/[0.08]", dot: "#f43f5e", label: "红" },
  violet: { border: "!border-violet-400/70 dark:!border-violet-600/60", header: "bg-violet-500/[0.08]", dot: "#8b5cf6", label: "紫" },
};

// =============================================================================
// 1. Markdown Doc / Linked PRD Card (Seamless Auto-Save, Zero Dead-Zone Drag)
// =============================================================================
export const DocCanvasNode = React.memo(function DocCanvasNode({
  data,
  selected,
}: NodeProps<Node<SpatialNodePayload>>) {
  const {
    canWrite,
    selectedCount,
    prdById,
    onUpdateBlock,
    onUpdateLinkedPrd,
    onPromoteToPrd,
    onDeleteBlock,
    onDuplicateBlock,
    onResizeStop,
    onGeneratePrototypeFromBlock,
    onAskAiAboutBlock,
    onBranchBlock,
  } = useContext(SpatialBlockActionsContext);
  const { block, dimmed } = data;
  const linkedPrd = block.linkedBlockId ? prdById.get(block.linkedBlockId) ?? null : null;

  const effectiveTitle = linkedPrd ? linkedPrd.title : block.title;
  const effectiveContent = linkedPrd ? linkedPrd.content : block.content;
  const accent = DOC_ACCENTS[block.color || ""] ?? DOC_ACCENTS[""];
  const isBorderless = Boolean(block.data?.borderless) && !linkedPrd;

  const [editing, setEditing] = useState(false);
  const [titleDraft, setTitleDraft] = useState(effectiveTitle);
  const [contentDraft, setContentDraft] = useState(effectiveContent);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const debounceRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const draftRef = useRef({ title: titleDraft, content: contentDraft });
  draftRef.current = { title: titleDraft, content: contentDraft };

  useEffect(() => {
    if (!editing) {
      setTitleDraft(effectiveTitle);
      setContentDraft(effectiveContent);
    }
  }, [effectiveTitle, effectiveContent, editing]);

  // Press Enter while selected -> seamless inline edit
  useEffect(() => {
    const onReqEdit = (e: Event) => {
      if (!canWrite) return;
      const detail = (e as CustomEvent<{ id: string }>).detail;
      if (detail?.id === block.id) setEditing(true);
    };
    window.addEventListener("astmora:edit-block", onReqEdit);
    return () => window.removeEventListener("astmora:edit-block", onReqEdit);
  }, [block.id, canWrite]);

  const flushSave = useCallback(
    (exitAfter: boolean) => {
      if (debounceRef.current) {
        clearTimeout(debounceRef.current);
        debounceRef.current = null;
      }
      if (exitAfter) setEditing(false);
      const nextTitle = draftRef.current.title.trim() || "未命名文档";
      const nextContent = draftRef.current.content;
      if (linkedPrd) {
        if (nextTitle !== linkedPrd.title || nextContent !== linkedPrd.content) {
          onUpdateLinkedPrd({ ...linkedPrd, title: nextTitle, content: nextContent });
        }
        if (nextTitle !== block.title || nextContent !== block.content) {
          onUpdateBlock({ ...block, title: nextTitle, content: nextContent });
        }
      } else if (nextTitle !== block.title || nextContent !== block.content) {
        onUpdateBlock({ ...block, title: nextTitle, content: nextContent });
      }
    },
    [block, linkedPrd, onUpdateBlock, onUpdateLinkedPrd]
  );

  const scheduleAutoSave = () => {
    if (debounceRef.current) clearTimeout(debounceRef.current);
    debounceRef.current = setTimeout(() => flushSave(false), 850);
  };

  useEffect(() => {
    return () => {
      if (debounceRef.current) clearTimeout(debounceRef.current);
    };
  }, []);

  const insertSnippet = (before: string, after = "") => {
    const el = textareaRef.current;
    if (!el) return;
    const s = el.selectionStart;
    const end = el.selectionEnd;
    const sel = contentDraft.slice(s, end);
    const next = contentDraft.slice(0, s) + before + sel + after + contentDraft.slice(end);
    setContentDraft(next);
    scheduleAutoSave();
    requestAnimationFrame(() => {
      el.focus();
      el.selectionStart = s + before.length;
      el.selectionEnd = s + before.length + sel.length;
    });
  };

  const handleToggleCheckbox = (lineIdx: number, checked: boolean) => {
    if (!canWrite) return;
    const lines = effectiveContent.split("\n");
    if (lineIdx < 0 || lineIdx >= lines.length) return;
    lines[lineIdx] = lines[lineIdx].replace(
      /^(\s*[-*+]\s+)\[[ xX]\]/,
      `$1[${checked ? "x" : " "}]`
    );
    const next = lines.join("\n");
    if (linkedPrd) {
      onUpdateLinkedPrd({ ...linkedPrd, content: next });
    } else {
      onUpdateBlock({ ...block, content: next });
    }
  };

  return (
    <div
      onBlur={(e) => {
        if (!editing) return;
        if (e.currentTarget.contains(e.relatedTarget as globalThis.Node | null)) return;
        flushSave(true);
      }}
      className={`group relative w-full h-full flex flex-col rounded-2xl transition-all ${
        isBorderless
          ? selected || editing
            ? "border border-dashed border-[var(--accent)] bg-[var(--panel)]/60 backdrop-blur-[2px]"
            : "border border-transparent hover:border-dashed hover:border-[var(--line-strong)] bg-transparent"
          : `border bg-[var(--panel)] shadow-[0_8px_28px_-14px_rgba(15,23,42,0.22)] hover:shadow-[0_14px_34px_-14px_rgba(15,23,42,0.28)] ${
              selected
                ? "border-[var(--accent)] ring-2 ring-[var(--accent)]/25"
                : `border-[var(--line-strong)] hover:border-[var(--accent)]/50 ${accent.border}`
            }`
      } ${dimmed ? "opacity-35" : "opacity-100"}`}
    >
      <NodeResizer
        isVisible={Boolean(selected && canWrite)}
        minWidth={200}
        minHeight={72}
        lineClassName="!border-[var(--accent)]"
        handleClassName="!w-2.5 !h-2.5 !rounded-sm !bg-[var(--panel)] !border-2 !border-[var(--accent)]"
        onResizeEnd={(_ev, params) =>
          onResizeStop(block.id, params.x, params.y, params.width, params.height)
        }
      />
      <FourWayHandles subtle={isBorderless} />
      <QuickBranchButtons block={block} selected={selected} canWrite={canWrite} onBranch={onBranchBlock} />
      <FloatingCardContextBar visible={Boolean(selected && selectedCount <= 1 && !editing)}>
        {canWrite && !isBorderless && (
          <div className="flex items-center gap-1 px-1.5 pr-2 mr-0.5 border-r border-[var(--line)]">
            {Object.entries(DOC_ACCENTS).map(([k, cfg]) => (
              <button
                key={k || "default"}
                type="button"
                onClick={() => onUpdateBlock({ ...block, color: k })}
                style={{ backgroundColor: cfg.dot }}
                title={`卡片色调：${cfg.label}`}
                className={`w-3 h-3 rounded-full border border-white/80 transition ${
                  (block.color || "") === k ? "ring-2 ring-[var(--accent)] scale-110" : "opacity-75 hover:opacity-100"
                }`}
              />
            ))}
          </div>
        )}
        {canWrite && (
          <button
            type="button"
            onClick={() => setEditing(true)}
            title="编辑（快捷键 Enter / 双击）"
            className="px-2 py-1 rounded-lg hover:bg-[var(--surface-subtle)] text-[var(--text)] inline-flex items-center gap-1"
          >
            <Pencil className="w-3 h-3" />
            编辑
          </button>
        )}
        {canWrite && !linkedPrd && (
          <button
            type="button"
            onClick={() =>
              onUpdateBlock({
                ...block,
                data: { ...(block.data || {}), borderless: !isBorderless },
              })
            }
            title={isBorderless ? "切换回完整文档卡片样式" : "切换为无边框纯文本/标题样式（BoardMix 标注）"}
            className={`px-2 py-1 rounded-lg hover:bg-[var(--surface-subtle)] inline-flex items-center gap-1 ${
              isBorderless ? "text-[var(--accent)] font-medium" : "text-[var(--text)]"
            }`}
          >
            <Type className="w-3 h-3" />
            {isBorderless ? "卡片" : "纯文本"}
          </button>
        )}
        {canWrite && !linkedPrd && (
          <button
            type="button"
            onClick={() => onPromoteToPrd(block)}
            className="px-2 py-1 rounded-lg hover:bg-[var(--accent-soft)] text-[var(--accent)] font-medium"
          >
            转 PRD
          </button>
        )}
        {canWrite && (
          <button
            type="button"
            onClick={() => onGeneratePrototypeFromBlock(block)}
            className="px-2 py-1 rounded-lg hover:bg-[var(--surface-subtle)] text-[var(--text)] inline-flex items-center gap-1"
          >
            <Wand2 className="w-3 h-3 text-[var(--accent)]" />
            生成原型
          </button>
        )}
        <button
          type="button"
          onClick={() => onAskAiAboutBlock(block)}
          className="px-2 py-1 rounded-lg hover:bg-[var(--accent-soft)] text-[var(--accent)] font-medium inline-flex items-center gap-1"
        >
          <Sparkles className="w-3 h-3" />
          AI
        </button>
        {canWrite && onDuplicateBlock && (
          <button
            type="button"
            onClick={() => onDuplicateBlock(block.id)}
            title="复制卡片 (Ctrl+D)"
            className="p-1 rounded-lg text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--surface-subtle)]"
          >
            <CopyPlus className="w-3.5 h-3.5" />
          </button>
        )}
        {canWrite && (
          <button
            type="button"
            onClick={() => onDeleteBlock(block.id)}
            title="删除（快捷键 Delete）"
            className="p-1 rounded-lg text-[var(--muted)] hover:text-rose-500 hover:bg-rose-500/10"
          >
            <Trash2 className="w-3.5 h-3.5" />
          </button>
        )}
      </FloatingCardContextBar>

      {/* Clean Minimal Header (hidden in Borderless Pure-Text mode) */}
      {!isBorderless && (
      <div className={`px-3.5 py-2 border-b border-[var(--line)]/70 flex items-center justify-between gap-2 shrink-0 rounded-t-2xl ${block.color ? accent.header : ""}`}>
        <div className="flex items-center gap-2 min-w-0 flex-1">
          <FileText className="w-3.5 h-3.5 text-[var(--accent)] shrink-0" />
          {editing ? (
            <input
              value={titleDraft}
              onChange={(e) => {
                setTitleDraft(e.target.value);
                scheduleAutoSave();
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  e.preventDefault();
                  textareaRef.current?.focus();
                } else if (e.key === "Escape") {
                  e.preventDefault();
                  flushSave(true);
                }
              }}
              className="nodrag flex-1 min-w-0 bg-transparent text-[12.5px] font-semibold text-[var(--text)] focus:outline-none"
              placeholder="文档标题"
            />
          ) : (
            <span
              className="text-[12.5px] font-semibold text-[var(--text)] truncate"
              onDoubleClick={() => canWrite && setEditing(true)}
            >
              {effectiveTitle || "文档卡片"}
            </span>
          )}
          {linkedPrd && (
            <span className="shrink-0 px-1.5 py-0.5 rounded-md text-[10px] font-mono font-semibold bg-[var(--accent-soft)] text-[var(--accent)] border border-[var(--accent)]/25">
              {linkedPrd.id} · {linkedPrd.priority}
            </span>
          )}
        </div>
        {editing && (
          <span className="text-[10px] text-[var(--muted)] shrink-0 select-none">
            自动保存 · Esc 退出
          </span>
        )}
      </div>
      )}

      {/* Body: draggable & wheel-zoomable when NOT editing; instant inline auto-save when editing */}
      <div
        className={`flex-1 min-h-0 px-3.5 py-2.5 ${
          editing ? "nodrag nowheel overflow-hidden flex flex-col gap-1.5" : "overflow-hidden cursor-grab active:cursor-grabbing"
        }`}
        onDoubleClick={(e) => {
          if (!canWrite || editing) return;
          e.stopPropagation();
          setEditing(true);
        }}
      >
        {editing ? (
          <>
            {/* Crisp 1-row inline Markdown micro-bar */}
            <div className="flex items-center gap-1 text-[10.5px] text-[var(--muted)] shrink-0">
              {[
                ["H2", "### ", ""],
                ["B", "**", "**"],
                ["清单", "- [ ] ", ""],
                ["列表", "- ", ""],
                ["代码", "`", "`"],
              ].map(([lbl, b, a]) => (
                <button
                  key={lbl}
                  type="button"
                  onMouseDown={(e) => {
                    e.preventDefault();
                    insertSnippet(b, a);
                  }}
                  className="px-1.5 py-0.5 rounded hover:bg-[var(--surface-subtle)] hover:text-[var(--text)] font-medium transition"
                >
                  {lbl}
                </button>
              ))}
            </div>
            <textarea
              ref={textareaRef}
              value={contentDraft}
              onChange={(e) => {
                setContentDraft(e.target.value);
                scheduleAutoSave();
              }}
              onKeyDown={(e) => {
                if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
                  e.preventDefault();
                  flushSave(true);
                } else if (e.key === "Escape") {
                  e.preventDefault();
                  flushSave(true);
                }
              }}
              autoFocus
              className="flex-1 w-full min-h-[100px] resize-none bg-transparent text-[12.5px] leading-relaxed text-[var(--text)] focus:outline-none"
              placeholder="输入正文，支持 Markdown（### 标题、- [ ] 清单、表格、代码块）… 点击外部自动保存"
            />
          </>
        ) : (
          <div className="studio-prose text-[12.5px] h-full overflow-hidden">
            {effectiveContent.trim() ? (
              <MarkdownView
                content={effectiveContent}
                onToggleCheckbox={handleToggleCheckbox}
              />
            ) : (
              <div className="text-[12px] text-[var(--muted)] italic py-4 text-center">
                双击或按 Enter 直接编写…
              </div>
            )}
          </div>
        )}
      </div>
    </div>
  );
});

// =============================================================================
// 2. Visual Editable Table Card
// =============================================================================
export const TableCanvasNode = React.memo(function TableCanvasNode({
  data,
  selected,
}: NodeProps<Node<SpatialNodePayload>>) {
  const { canWrite, selectedCount, onUpdateBlock, onDeleteBlock, onDuplicateBlock, onResizeStop, onAskAiAboutBlock, onBranchBlock } =
    useContext(SpatialBlockActionsContext);
  const { block, dimmed } = data;

  const initialCols = useMemo(
    () =>
      Array.isArray(block.data?.columns) && block.data.columns.length > 0
        ? block.data.columns.map(String)
        : ["字段", "类型", "说明"],
    [block.data?.columns]
  );
  const initialRows = useMemo(
    () =>
      Array.isArray(block.data?.rows) && block.data.rows.length > 0
        ? block.data.rows.map((r) => (Array.isArray(r) ? r.map(String) : []))
        : [["", "", ""]],
    [block.data?.rows]
  );

  const [title, setTitle] = useState(block.title || "数据表");
  const [columns, setColumns] = useState<string[]>(initialCols);
  const [rows, setRows] = useState<string[][]>(initialRows);
  const [copied, setCopied] = useState(false);
  const [tableEditing, setTableEditing] = useState(false);
  const cellRefs = useRef<Map<string, HTMLInputElement>>(new Map());

  useEffect(() => {
    setTitle(block.title || "数据表");
    setColumns(initialCols);
    setRows(initialRows);
  }, [block.version, block.title, initialCols, initialRows]);

  useEffect(() => {
    if (!selected) setTableEditing(false);
  }, [selected]);

  useEffect(() => {
    const onReqEdit = (e: Event) => {
      if (!canWrite) return;
      const detail = (e as CustomEvent<{ id: string }>).detail;
      if (detail?.id === block.id) {
        setTableEditing(true);
        requestAnimationFrame(() => cellRefs.current.get("0-0")?.focus());
      }
    };
    window.addEventListener("astmora:edit-block", onReqEdit);
    return () => window.removeEventListener("astmora:edit-block", onReqEdit);
  }, [block.id, canWrite]);

  const focusCell = (rIdx: number, cIdx: number) => {
    requestAnimationFrame(() => {
      cellRefs.current.get(`${rIdx}-${cIdx}`)?.focus();
    });
  };

  const handleCellKeyDown = (e: React.KeyboardEvent<HTMLInputElement>, rIdx: number, cIdx: number) => {
    if (e.key === "Escape") {
      e.preventDefault();
      e.currentTarget.blur();
      setTableEditing(false);
      return;
    }
    if (e.key === "Tab") {
      e.preventDefault();
      const totalCols = columns.length;
      if (e.shiftKey) {
        if (cIdx > 0) focusCell(rIdx, cIdx - 1);
        else if (rIdx > 0) focusCell(rIdx - 1, totalCols - 1);
      } else {
        if (cIdx + 1 < totalCols) focusCell(rIdx, cIdx + 1);
        else if (rIdx + 1 < rows.length) focusCell(rIdx + 1, 0);
        else {
          const next = [...rows, columns.map(() => "")];
          setRows(next);
          persist(title, columns, next);
          focusCell(rIdx + 1, 0);
        }
      }
      return;
    }
    if (e.key === "Enter") {
      e.preventDefault();
      if (rIdx + 1 < rows.length) {
        focusCell(rIdx + 1, cIdx);
      } else {
        const next = [...rows, columns.map(() => "")];
        setRows(next);
        persist(title, columns, next);
        focusCell(rIdx + 1, cIdx);
      }
    }
  };

  const persist = (nextTitle: string, nextCols: string[], nextRows: string[][]) => {
    onUpdateBlock({
      ...block,
      title: nextTitle,
      data: { ...block.data, columns: nextCols, rows: nextRows },
    });
  };

  const addRow = () => {
    const next = [...rows, columns.map(() => "")];
    setRows(next);
    persist(title, columns, next);
  };

  const addCol = () => {
    const nextCols = [...columns, `列 ${columns.length + 1}`];
    const nextRows = rows.map((r) => [...r, ""]);
    setColumns(nextCols);
    setRows(nextRows);
    persist(title, nextCols, nextRows);
  };

  const removeRow = (rIdx: number) => {
    if (rows.length <= 1) return;
    const next = rows.filter((_, i) => i !== rIdx);
    setRows(next);
    persist(title, columns, next);
  };

  const removeCol = (cIdx: number) => {
    if (columns.length <= 1) return;
    const nextCols = columns.filter((_, i) => i !== cIdx);
    const nextRows = rows.map((r) => r.filter((_, i) => i !== cIdx));
    setColumns(nextCols);
    setRows(nextRows);
    persist(title, nextCols, nextRows);
  };

  const copyMarkdown = async () => {
    try {
      await navigator.clipboard?.writeText(tableToMarkdown(columns, rows));
      setCopied(true);
      notifyToast("已复制为 Markdown 表格", "success");
      setTimeout(() => setCopied(false), 1500);
    } catch {
      // ignore
    }
  };

  return (
    <div
      className={`group relative w-full h-full flex flex-col rounded-2xl border bg-[var(--panel)] shadow-[0_8px_28px_-14px_rgba(15,23,42,0.28)] transition-all ${
        selected
          ? "border-[var(--accent)] ring-2 ring-[var(--accent)]/25"
          : "border-[var(--line-strong)] hover:border-[var(--accent)]/50"
      } ${dimmed ? "opacity-35" : "opacity-100"}`}
    >
      <NodeResizer
        isVisible={Boolean(selected && canWrite)}
        minWidth={320}
        minHeight={180}
        lineClassName="!border-[var(--accent)]"
        handleClassName="!w-2.5 !h-2.5 !rounded-sm !bg-[var(--panel)] !border-2 !border-[var(--accent)]"
        onResizeEnd={(_ev, params) =>
          onResizeStop(block.id, params.x, params.y, params.width, params.height)
        }
      />
      <FourWayHandles />
      <QuickBranchButtons block={block} selected={selected} canWrite={canWrite} onBranch={onBranchBlock} />
      <FloatingCardContextBar visible={Boolean(selected && selectedCount <= 1)}>
        {canWrite && (
          <>
            <button type="button" onClick={addRow} className="px-2 py-1 rounded-lg hover:bg-[var(--surface-subtle)] inline-flex items-center gap-1">
              <Plus className="w-3 h-3" />行
            </button>
            <button type="button" onClick={addCol} className="px-2 py-1 rounded-lg hover:bg-[var(--surface-subtle)] inline-flex items-center gap-1">
              <Plus className="w-3 h-3" />列
            </button>
          </>
        )}
        <button type="button" onClick={() => void copyMarkdown()} className="px-2 py-1 rounded-lg hover:bg-[var(--surface-subtle)] inline-flex items-center gap-1">
          {copied ? <Check className="w-3 h-3 text-emerald-500" /> : <Copy className="w-3 h-3" />}
          MD
        </button>
        <button type="button" onClick={() => onAskAiAboutBlock(block)} className="px-2 py-1 rounded-lg hover:bg-[var(--accent-soft)] text-[var(--accent)] font-medium inline-flex items-center gap-1">
          <Sparkles className="w-3 h-3" />AI
        </button>
        {canWrite && onDuplicateBlock && (
          <button type="button" onClick={() => onDuplicateBlock(block.id)} title="复制卡片 (Ctrl+D)" className="p-1 rounded-lg text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--surface-subtle)]">
            <CopyPlus className="w-3.5 h-3.5" />
          </button>
        )}
        {canWrite && (
          <button type="button" onClick={() => onDeleteBlock(block.id)} className="p-1 rounded-lg text-[var(--muted)] hover:text-rose-500 hover:bg-rose-500/10">
            <Trash2 className="w-3.5 h-3.5" />
          </button>
        )}
      </FloatingCardContextBar>

      <div className="px-3.5 py-2 border-b border-[var(--line)] flex items-center justify-between gap-2 shrink-0 bg-[var(--surface-subtle)]/50 rounded-t-2xl">
        <div className="flex items-center gap-2 min-w-0 flex-1">
          <Table2 className="w-3.5 h-3.5 text-sky-500 shrink-0" />
          <input
            value={title}
            disabled={!canWrite}
            onChange={(e) => setTitle(e.target.value)}
            onBlur={() => title !== block.title && persist(title.trim() || "数据表", columns, rows)}
            className="nodrag flex-1 min-w-0 bg-transparent text-[12.5px] font-semibold text-[var(--text)] focus:outline-none focus:bg-[var(--panel)] rounded px-1"
          />
          <span className="text-[10px] text-[var(--muted)] tabular-nums shrink-0">
            {rows.length}×{columns.length}
          </span>
        </div>
      </div>

      <div
        className={`flex-1 min-h-0 p-2 ${
          tableEditing ? "nodrag nowheel overflow-auto" : "overflow-hidden"
        }`}
        onDoubleClick={() => canWrite && setTableEditing(true)}
      >
        <table className="w-full border-collapse text-[12px]">
          <thead>
            <tr>
              {columns.map((col, cIdx) => (
                <th
                  key={cIdx}
                  className="group/col relative border border-[var(--line)] bg-[var(--surface-subtle)] p-0 font-semibold text-left"
                >
                  <input
                    value={col}
                    disabled={!canWrite}
                    onFocus={() => setTableEditing(true)}
                    onChange={(e) => {
                      const next = [...columns];
                      next[cIdx] = e.target.value;
                      setColumns(next);
                    }}
                    onBlur={() => persist(title, columns, rows)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" || e.key === "Escape") {
                        e.preventDefault();
                        e.currentTarget.blur();
                      }
                    }}
                    className={`w-full bg-transparent px-2.5 py-1.5 text-[11.5px] font-semibold text-[var(--text)] focus:outline-none focus:bg-[var(--panel)] ${
                      tableEditing ? "nodrag" : "pointer-events-none"
                    }`}
                  />
                  {canWrite && columns.length > 1 && (
                    <button
                      type="button"
                      onClick={() => removeCol(cIdx)}
                      title="删除此列"
                      className="nodrag opacity-0 group-hover/col:opacity-100 absolute top-0.5 right-0.5 p-0.5 rounded bg-[var(--panel)] text-[var(--muted)] hover:text-rose-500"
                    >
                      <X className="w-2.5 h-2.5" />
                    </button>
                  )}
                </th>
              ))}
              {canWrite && (
                <th className="w-7 border border-dashed border-[var(--line)] bg-[var(--surface-subtle)]/40 text-center">
                  <button
                    type="button"
                    onClick={addCol}
                    title="新增列"
                    className="nodrag w-full h-full py-1 text-[var(--muted)] hover:text-[var(--accent)] flex items-center justify-center"
                  >
                    <Plus className="w-3 h-3" />
                  </button>
                </th>
              )}
            </tr>
          </thead>
          <tbody>
            {rows.map((row, rIdx) => (
              <tr key={rIdx} className="group/row hover:bg-[var(--surface-subtle)]/40">
                {columns.map((_, cIdx) => (
                  <td key={cIdx} className="border border-[var(--line)] p-0">
                    <input
                      ref={(el) => {
                        const key = `${rIdx}-${cIdx}`;
                        if (el) cellRefs.current.set(key, el);
                        else cellRefs.current.delete(key);
                      }}
                      value={row[cIdx] ?? ""}
                      disabled={!canWrite}
                      onFocus={() => setTableEditing(true)}
                      onChange={(e) => {
                        const next = rows.map((r, i) => {
                          if (i !== rIdx) return r;
                          const copy = columns.map((__, j) => r[j] ?? "");
                          copy[cIdx] = e.target.value;
                          return copy;
                        });
                        setRows(next);
                      }}
                      onKeyDown={(e) => handleCellKeyDown(e, rIdx, cIdx)}
                      onBlur={() => persist(title, columns, rows)}
                      className={`w-full bg-transparent px-2.5 py-1.5 text-[12px] text-[var(--text)] focus:outline-none focus:bg-[var(--accent-soft)]/30 ${
                        tableEditing ? "nodrag" : "pointer-events-none"
                      }`}
                    />
                  </td>
                ))}
                {canWrite && (
                  <td className="w-7 border border-[var(--line)] text-center">
                    {rows.length > 1 && (
                      <button
                        type="button"
                        onClick={() => removeRow(rIdx)}
                        title="删除此行"
                        className="nodrag opacity-0 group-hover/row:opacity-100 p-0.5 text-[var(--muted)] hover:text-rose-500"
                      >
                        <X className="w-3 h-3" />
                      </button>
                    )}
                  </td>
                )}
              </tr>
            ))}
          </tbody>
        </table>
      </div>

      {canWrite && (
        <div className="px-3 py-1.5 border-t border-[var(--line)] flex items-center justify-between text-[11px] text-[var(--muted)] shrink-0">
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={addRow}
              className="nodrag inline-flex items-center gap-1 px-2 py-0.5 rounded-md hover:bg-[var(--surface-subtle)] hover:text-[var(--text)]"
            >
              <Plus className="w-3 h-3" />
              新增行
            </button>
            <button
              type="button"
              onClick={addCol}
              className="nodrag inline-flex items-center gap-1 px-2 py-0.5 rounded-md hover:bg-[var(--surface-subtle)] hover:text-[var(--text)]"
            >
              <Plus className="w-3 h-3" />
              新增列
            </button>
          </div>
          <span>{tableEditing ? "Tab 换格 · Enter 换行" : "双击单元格编辑"}</span>
        </div>
      )}
    </div>
  );
});

// =============================================================================
// 3. Syntax-Highlighted Code Block Card
// =============================================================================
export const CodeCanvasNode = React.memo(function CodeCanvasNode({
  data,
  selected,
}: NodeProps<Node<SpatialNodePayload>>) {
  const { canWrite, selectedCount, onUpdateBlock, onDeleteBlock, onDuplicateBlock, onResizeStop, onAskAiAboutBlock, onBranchBlock } =
    useContext(SpatialBlockActionsContext);
  const { block, dimmed } = data;

  const lang = String(block.data?.language || "typescript");
  const [editing, setEditing] = useState(false);
  const [titleDraft, setTitleDraft] = useState(block.title || "代码片段");
  const [codeDraft, setCodeDraft] = useState(block.content || "");
  const [langDraft, setLangDraft] = useState(lang);
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    if (!editing) {
      setTitleDraft(block.title || "代码片段");
      setCodeDraft(block.content || "");
      setLangDraft(String(block.data?.language || "typescript"));
    }
  }, [block.version, block.title, block.content, block.data?.language, editing]);

  useEffect(() => {
    const onReqEdit = (e: Event) => {
      if (!canWrite) return;
      const detail = (e as CustomEvent<{ id: string }>).detail;
      if (detail?.id === block.id) setEditing(true);
    };
    window.addEventListener("astmora:edit-block", onReqEdit);
    return () => window.removeEventListener("astmora:edit-block", onReqEdit);
  }, [block.id, canWrite]);

  const commit = (nextLang = langDraft) => {
    setEditing(false);
    const nextTitle = titleDraft.trim() || "代码片段";
    if (
      nextTitle !== block.title ||
      codeDraft !== block.content ||
      nextLang !== String(block.data?.language || "typescript")
    ) {
      onUpdateBlock({
        ...block,
        title: nextTitle,
        content: codeDraft,
        data: { ...block.data, language: nextLang },
      });
    }
  };

  const lines = (editing ? codeDraft : block.content || "").split("\n");

  return (
    <div
      className={`group relative w-full h-full flex flex-col rounded-2xl border bg-[var(--panel)] shadow-[0_8px_28px_-14px_rgba(15,23,42,0.28)] transition-all ${
        selected
          ? "border-[var(--accent)] ring-2 ring-[var(--accent)]/25"
          : "border-[var(--line-strong)] hover:border-[var(--accent)]/50"
      } ${dimmed ? "opacity-35" : "opacity-100"}`}
    >
      <NodeResizer
        isVisible={Boolean(selected && canWrite)}
        minWidth={280}
        minHeight={160}
        lineClassName="!border-[var(--accent)]"
        handleClassName="!w-2.5 !h-2.5 !rounded-sm !bg-[var(--panel)] !border-2 !border-[var(--accent)]"
        onResizeEnd={(_ev, params) =>
          onResizeStop(block.id, params.x, params.y, params.width, params.height)
        }
      />
      <FourWayHandles />
      <QuickBranchButtons block={block} selected={selected} canWrite={canWrite} onBranch={onBranchBlock} />
      <FloatingCardContextBar visible={Boolean(selected && selectedCount <= 1 && !editing)}>
        {canWrite && (
          <button type="button" onClick={() => setEditing(true)} className="px-2 py-1 rounded-lg hover:bg-[var(--surface-subtle)] inline-flex items-center gap-1">
            <Pencil className="w-3 h-3" />编辑
          </button>
        )}
        <button
          type="button"
          onClick={async () => {
            await navigator.clipboard?.writeText(block.content || "");
            setCopied(true);
            notifyToast("已复制代码", "success");
            setTimeout(() => setCopied(false), 1400);
          }}
          className="px-2 py-1 rounded-lg hover:bg-[var(--surface-subtle)] inline-flex items-center gap-1"
        >
          {copied ? <Check className="w-3 h-3 text-emerald-500" /> : <Copy className="w-3 h-3" />}
          复制
        </button>
        <button type="button" onClick={() => onAskAiAboutBlock(block)} className="px-2 py-1 rounded-lg hover:bg-[var(--accent-soft)] text-[var(--accent)] font-medium inline-flex items-center gap-1">
          <Sparkles className="w-3 h-3" />AI
        </button>
        {canWrite && onDuplicateBlock && (
          <button type="button" onClick={() => onDuplicateBlock(block.id)} title="复制卡片 (Ctrl+D)" className="p-1 rounded-lg text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--surface-subtle)]">
            <CopyPlus className="w-3.5 h-3.5" />
          </button>
        )}
        {canWrite && (
          <button type="button" onClick={() => onDeleteBlock(block.id)} className="p-1 rounded-lg text-[var(--muted)] hover:text-rose-500 hover:bg-rose-500/10">
            <Trash2 className="w-3.5 h-3.5" />
          </button>
        )}
      </FloatingCardContextBar>

      <div className="px-3.5 py-2 border-b border-[var(--line)] flex items-center justify-between gap-2 shrink-0 bg-[var(--surface-subtle)]/75 rounded-t-2xl">
        <div className="flex items-center gap-2 min-w-0 flex-1">
          <Code2 className="w-3.5 h-3.5 text-indigo-500 shrink-0" />
          <input
            value={titleDraft}
            disabled={!canWrite}
            onChange={(e) => setTitleDraft(e.target.value)}
            onBlur={() =>
              titleDraft !== block.title &&
              onUpdateBlock({ ...block, title: titleDraft.trim() || "代码片段" })
            }
            className="nodrag flex-1 min-w-0 bg-transparent text-[12px] font-semibold font-mono text-[var(--text)] focus:outline-none focus:bg-[var(--panel)] rounded px-1"
          />
          <select
            value={langDraft}
            disabled={!canWrite}
            onChange={(e) => {
              const v = e.target.value;
              setLangDraft(v);
              onUpdateBlock({ ...block, data: { ...block.data, language: v } });
            }}
            className="nodrag text-[10.5px] font-mono px-1.5 py-0.5 rounded-md border border-[var(--line)] bg-[var(--panel)] text-[var(--muted)] focus:outline-none"
          >
            {CODE_LANGUAGES.map((l) => (
              <option key={l} value={l}>
                {l}
              </option>
            ))}
          </select>
        </div>

        <div className="flex items-center gap-0.5 shrink-0 opacity-0 group-hover:opacity-100 transition-opacity">
          <button
            type="button"
            onClick={async () => {
              await navigator.clipboard?.writeText(block.content || "");
              setCopied(true);
              notifyToast("已复制代码", "success");
              setTimeout(() => setCopied(false), 1400);
            }}
            title="复制代码"
            className="nodrag p-1 rounded-md text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--surface-subtle)]"
          >
            {copied ? <Check className="w-3.5 h-3.5 text-emerald-500" /> : <Copy className="w-3.5 h-3.5" />}
          </button>
          <button
            type="button"
            onClick={() => onAskAiAboutBlock(block)}
            title="让 AI 评审或补全这段代码"
            className="nodrag p-1 rounded-md text-[var(--muted)] hover:text-[var(--accent)] hover:bg-[var(--surface-subtle)]"
          >
            <Sparkles className="w-3.5 h-3.5" />
          </button>
          {canWrite && (
            <button
              type="button"
              onClick={() => (editing ? commit() : setEditing(true))}
              title={editing ? "保存" : "编辑代码"}
              className="nodrag p-1 rounded-md text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--surface-subtle)]"
            >
              {editing ? <Check className="w-3.5 h-3.5 text-emerald-500" /> : <Pencil className="w-3.5 h-3.5" />}
            </button>
          )}
          {canWrite && (
            <button
              type="button"
              onClick={() => onDeleteBlock(block.id)}
              title="删除代码卡"
              className="nodrag p-1 rounded-md text-[var(--muted)] hover:text-rose-500 hover:bg-rose-500/10"
            >
              <Trash2 className="w-3.5 h-3.5" />
            </button>
          )}
        </div>
      </div>

      <div
        className={`flex-1 min-h-0 bg-[var(--surface-subtle)]/35 rounded-b-2xl ${
          editing ? "nodrag nowheel overflow-auto" : "overflow-hidden cursor-grab active:cursor-grabbing"
        }`}
        onDoubleClick={(e) => {
          if (!canWrite || editing) return;
          e.stopPropagation();
          setEditing(true);
        }}
      >
        {editing ? (
          <div className="h-full flex flex-col p-2.5">
            <textarea
              value={codeDraft}
              onChange={(e) => setCodeDraft(e.target.value)}
              onBlur={() => commit()}
              onKeyDown={(e) => {
                if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
                  e.preventDefault();
                  commit();
                } else if (e.key === "Tab") {
                  e.preventDefault();
                  const el = e.currentTarget;
                  const s = el.selectionStart;
                  const end = el.selectionEnd;
                  const next = codeDraft.slice(0, s) + "  " + codeDraft.slice(end);
                  setCodeDraft(next);
                  requestAnimationFrame(() => {
                    el.selectionStart = el.selectionEnd = s + 2;
                  });
                } else if (e.key === "Escape") {
                  e.preventDefault();
                  commit();
                }
              }}
              autoFocus
              spellCheck={false}
              className="flex-1 w-full min-h-[110px] resize-none bg-transparent font-mono text-[12px] leading-relaxed text-[var(--text)] focus:outline-none"
            />
          </div>
        ) : (
          <pre className="p-3 font-mono text-[12px] leading-[1.6] text-[var(--text)] overflow-hidden">
            {lines.map((ln, idx) => (
              <div key={idx} className="flex gap-3">
                <span className="w-6 shrink-0 select-none text-right text-[10.5px] text-[var(--muted)]/60 tabular-nums">
                  {idx + 1}
                </span>
                <code className="whitespace-pre">{renderHighlightedLine(ln)}</code>
              </div>
            ))}
          </pre>
        )}
      </div>
    </div>
  );
});

// =============================================================================
// 4. Image / Reference Screenshot Card
// =============================================================================
export const ImageCanvasNode = React.memo(function ImageCanvasNode({
  data,
  selected,
}: NodeProps<Node<SpatialNodePayload>>) {
  const {
    canWrite,
    onUpdateBlock,
    onDeleteBlock,
    onResizeStop,
    onGeneratePrototypeFromBlock,
    onOpenImageLightbox,
  } = useContext(SpatialBlockActionsContext);
  const { block, dimmed } = data;
  const rawSrc = block.imageUrl || (typeof block.data?.imageUrl === "string" ? block.data.imageUrl : "");
  const src = rawSrc.startsWith("/api/") ? resolveApiUrl(rawSrc) : rawSrc;
  const [title, setTitle] = useState(block.title || "参考图片");

  useEffect(() => {
    setTitle(block.title || "参考图片");
  }, [block.version, block.title]);

  return (
    <div
      className={`group relative w-full h-full flex flex-col rounded-2xl border bg-[var(--panel)] shadow-[0_10px_30px_-14px_rgba(15,23,42,0.3)] overflow-hidden transition-all ${
        selected
          ? "border-[var(--accent)] ring-2 ring-[var(--accent)]/25"
          : "border-[var(--line-strong)] hover:border-[var(--accent)]/50"
      } ${dimmed ? "opacity-35" : "opacity-100"}`}
    >
      <NodeResizer
        isVisible={Boolean(selected && canWrite)}
        minWidth={180}
        minHeight={140}
        keepAspectRatio={false}
        lineClassName="!border-[var(--accent)]"
        handleClassName="!w-2.5 !h-2.5 !rounded-sm !bg-[var(--panel)] !border-2 !border-[var(--accent)]"
        onResizeEnd={(_ev, params) =>
          onResizeStop(block.id, params.x, params.y, params.width, params.height)
        }
      />
      <FourWayHandles />

      <div className="px-3 py-1.5 border-b border-[var(--line)] flex items-center justify-between gap-2 shrink-0 bg-[var(--surface-subtle)]/70">
        <div className="flex items-center gap-1.5 min-w-0 flex-1">
          <ImageIcon className="w-3.5 h-3.5 text-emerald-500 shrink-0" />
          <input
            value={title}
            disabled={!canWrite}
            onChange={(e) => setTitle(e.target.value)}
            onBlur={() => title !== block.title && onUpdateBlock({ ...block, title: title.trim() || "参考图片" })}
            className="nodrag flex-1 min-w-0 bg-transparent text-[12px] font-medium text-[var(--text)] focus:outline-none"
          />
        </div>
        <div className="flex items-center gap-0.5 shrink-0 opacity-0 group-hover:opacity-100 transition-opacity">
          {src && (
            <button
              type="button"
              onClick={() => onOpenImageLightbox(src, title)}
              title="大图预览"
              className="nodrag p-1 rounded-md text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--surface-subtle)]"
            >
              <Maximize2 className="w-3.5 h-3.5" />
            </button>
          )}
          <button
            type="button"
            onClick={() => onGeneratePrototypeFromBlock(block)}
            title="AI 参考此图生成可交互 HTML 原型"
            className="nodrag px-1.5 py-0.5 rounded-md text-[10.5px] font-medium text-[var(--accent)] hover:bg-[var(--accent-soft)] flex items-center gap-1"
          >
            <Sparkles className="w-3 h-3" />
            转原型
          </button>
          {canWrite && (
            <button
              type="button"
              onClick={() => onDeleteBlock(block.id)}
              title="删除图片卡"
              className="nodrag p-1 rounded-md text-[var(--muted)] hover:text-rose-500 hover:bg-rose-500/10"
            >
              <Trash2 className="w-3.5 h-3.5" />
            </button>
          )}
        </div>
      </div>

      <div className="flex-1 min-h-0 bg-[var(--surface-subtle)]/40 flex items-center justify-center overflow-hidden p-1.5">
        {src ? (
          <img
            src={src}
            alt={title}
            draggable={false}
            onDoubleClick={() => onOpenImageLightbox(src, title)}
            className="w-full h-full object-contain rounded-lg select-none"
          />
        ) : (
          <div className="text-[12px] text-[var(--muted)] text-center px-4">
            暂无图片，可在画布中按 Ctrl+V 粘贴截图或拖拽上传
          </div>
        )}
      </div>
    </div>
  );
});

// =============================================================================
// 5. Mermaid Diagram Card
// =============================================================================
export const MermaidCanvasNode = React.memo(function MermaidCanvasNode({
  data,
  selected,
}: NodeProps<Node<SpatialNodePayload>>) {
  const { canWrite, selectedCount, onUpdateBlock, onDeleteBlock, onDuplicateBlock, onResizeStop, onAskAiAboutBlock, onBranchBlock } =
    useContext(SpatialBlockActionsContext);
  const { block, dimmed } = data;
  const [editing, setEditing] = useState(false);
  const [titleDraft, setTitleDraft] = useState(block.title || "流程图");
  const [codeDraft, setCodeDraft] = useState(block.content || MERMAID_PRESETS[0].code);

  useEffect(() => {
    if (!editing) {
      setTitleDraft(block.title || "流程图");
      setCodeDraft(block.content || MERMAID_PRESETS[0].code);
    }
  }, [block.version, block.title, block.content, editing]);

  useEffect(() => {
    const onReqEdit = (e: Event) => {
      if (!canWrite) return;
      const detail = (e as CustomEvent<{ id: string }>).detail;
      if (detail?.id === block.id) setEditing(true);
    };
    window.addEventListener("astmora:edit-block", onReqEdit);
    return () => window.removeEventListener("astmora:edit-block", onReqEdit);
  }, [block.id, canWrite]);

  const commit = () => {
    setEditing(false);
    const nextTitle = titleDraft.trim() || "流程图";
    if (nextTitle !== block.title || codeDraft !== block.content) {
      onUpdateBlock({
        ...block,
        title: nextTitle,
        content: codeDraft,
      });
    }
  };

  return (
    <div
      className={`group relative w-full h-full flex flex-col rounded-2xl border bg-[var(--panel)] shadow-[0_8px_28px_-14px_rgba(15,23,42,0.28)] transition-all ${
        selected
          ? "border-[var(--accent)] ring-2 ring-[var(--accent)]/25"
          : "border-[var(--line-strong)] hover:border-[var(--accent)]/50"
      } ${dimmed ? "opacity-35" : "opacity-100"}`}
    >
      <NodeResizer
        isVisible={Boolean(selected && canWrite)}
        minWidth={300}
        minHeight={200}
        lineClassName="!border-[var(--accent)]"
        handleClassName="!w-2.5 !h-2.5 !rounded-sm !bg-[var(--panel)] !border-2 !border-[var(--accent)]"
        onResizeEnd={(_ev, params) =>
          onResizeStop(block.id, params.x, params.y, params.width, params.height)
        }
      />
      <FourWayHandles />
      <QuickBranchButtons block={block} selected={selected} canWrite={canWrite} onBranch={onBranchBlock} />
      <FloatingCardContextBar visible={Boolean(selected && selectedCount <= 1)}>
        {canWrite && (
          <button type="button" onClick={() => (editing ? commit() : setEditing(true))} className="px-2 py-1 rounded-lg hover:bg-[var(--surface-subtle)] inline-flex items-center gap-1">
            <Pencil className="w-3 h-3" />{editing ? "渲染预览" : "源码"}
          </button>
        )}
        <button type="button" onClick={() => onAskAiAboutBlock(block)} className="px-2 py-1 rounded-lg hover:bg-[var(--accent-soft)] text-[var(--accent)] font-medium inline-flex items-center gap-1">
          <Sparkles className="w-3 h-3" />AI
        </button>
        {canWrite && onDuplicateBlock && (
          <button type="button" onClick={() => onDuplicateBlock(block.id)} title="复制卡片 (Ctrl+D)" className="p-1 rounded-lg text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--surface-subtle)]">
            <CopyPlus className="w-3.5 h-3.5" />
          </button>
        )}
        {canWrite && (
          <button type="button" onClick={() => onDeleteBlock(block.id)} className="p-1 rounded-lg text-[var(--muted)] hover:text-rose-500 hover:bg-rose-500/10">
            <Trash2 className="w-3.5 h-3.5" />
          </button>
        )}
      </FloatingCardContextBar>

      <div className="px-3.5 py-2 border-b border-[var(--line)] flex items-center justify-between gap-2 shrink-0 bg-[var(--surface-subtle)]/55 rounded-t-2xl">
        <div className="flex items-center gap-2 min-w-0 flex-1">
          <GitBranch className="w-3.5 h-3.5 text-violet-500 shrink-0" />
          <input
            value={titleDraft}
            disabled={!canWrite}
            onChange={(e) => setTitleDraft(e.target.value)}
            onBlur={() =>
              titleDraft !== block.title &&
              onUpdateBlock({ ...block, title: titleDraft.trim() || "流程图" })
            }
            className="nodrag flex-1 min-w-0 bg-transparent text-[12.5px] font-semibold text-[var(--text)] focus:outline-none"
          />
        </div>

        <div className="flex items-center gap-0.5 shrink-0 opacity-0 group-hover:opacity-100 transition-opacity">
          <button
            type="button"
            onClick={() => onAskAiAboutBlock(block)}
            title="让 AI 生成或优化此流程图"
            className="nodrag p-1 rounded-md text-[var(--muted)] hover:text-[var(--accent)] hover:bg-[var(--surface-subtle)]"
          >
            <Sparkles className="w-3.5 h-3.5" />
          </button>
          {canWrite && (
            <button
              type="button"
              onClick={() => (editing ? commit() : setEditing(true))}
              title={editing ? "保存并渲染" : "编辑 Mermaid 源码"}
              className="nodrag px-1.5 py-0.5 rounded-md text-[10.5px] font-medium text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--surface-subtle)]"
            >
              {editing ? "渲染" : "源码"}
            </button>
          )}
          {canWrite && (
            <button
              type="button"
              onClick={() => onDeleteBlock(block.id)}
              title="删除图表卡"
              className="nodrag p-1 rounded-md text-[var(--muted)] hover:text-rose-500 hover:bg-rose-500/10"
            >
              <Trash2 className="w-3.5 h-3.5" />
            </button>
          )}
        </div>
      </div>

      <div
        className={`flex-1 min-h-0 p-3 ${
          editing ? "nodrag nowheel overflow-auto" : "overflow-hidden cursor-grab active:cursor-grabbing"
        }`}
        onBlur={(e) => {
          if (!editing) return;
          if (e.currentTarget.contains(e.relatedTarget as globalThis.Node | null)) return;
          commit();
        }}
        onDoubleClick={(e) => {
          if (!canWrite || editing) return;
          e.stopPropagation();
          setEditing(true);
        }}
      >
        {editing ? (
          <div className="h-full flex flex-col gap-2">
            <div className="flex flex-wrap items-center gap-1">
              {MERMAID_PRESETS.map((p) => (
                <button
                  key={p.id}
                  type="button"
                  onMouseDown={(e) => {
                    e.preventDefault();
                    setCodeDraft(p.code);
                  }}
                  className="px-2 py-0.5 rounded-md text-[10.5px] border border-[var(--line)] hover:border-[var(--accent)] hover:text-[var(--accent)]"
                >
                  {p.label}
                </button>
              ))}
              <span className="ml-auto text-[10px] text-[var(--muted)]">点外部自动渲染</span>
            </div>
            <textarea
              value={codeDraft}
              onChange={(e) => setCodeDraft(e.target.value)}
              onKeyDown={(e) => {
                if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
                  e.preventDefault();
                  commit();
                } else if (e.key === "Escape") {
                  e.preventDefault();
                  commit();
                }
              }}
              autoFocus
              spellCheck={false}
              className="flex-1 w-full min-h-[110px] resize-none bg-[var(--surface-subtle)] border border-[var(--line)] rounded-lg p-2.5 font-mono text-[11.5px] leading-relaxed text-[var(--text)] focus:outline-none focus:border-[var(--accent)]"
            />
          </div>
        ) : (
          <MermaidPreview chart={block.content || MERMAID_PRESETS[0].code} />
        )}
      </div>
    </div>
  );
});

// =============================================================================
// 6. Brainstorm Sticky Note Card (Drag-Anywhere When Unselected, Instant Typing On Edit)
// =============================================================================
export const StickyCanvasNode = React.memo(function StickyCanvasNode({
  data,
  selected,
}: NodeProps<Node<SpatialNodePayload>>) {
  const { canWrite, selectedCount, onUpdateBlock, onPromoteToPrd, onDeleteBlock, onDuplicateBlock, onResizeStop, onBranchBlock } =
    useContext(SpatialBlockActionsContext);
  const { block, dimmed } = data;
  const pal = STICKY_PALETTES[block.color] ?? STICKY_PALETTES.amber;
  const [content, setContent] = useState(block.content || "");
  const [editing, setEditing] = useState(false);

  useEffect(() => {
    if (!editing) setContent(block.content || "");
  }, [block.version, block.content, editing]);

  useEffect(() => {
    const onReqEdit = (e: Event) => {
      if (!canWrite) return;
      const detail = (e as CustomEvent<{ id: string }>).detail;
      if (detail?.id === block.id) setEditing(true);
    };
    window.addEventListener("astmora:edit-block", onReqEdit);
    return () => window.removeEventListener("astmora:edit-block", onReqEdit);
  }, [block.id, canWrite]);

  const commitSticky = () => {
    setEditing(false);
    if (content !== block.content) onUpdateBlock({ ...block, content });
  };

  return (
    <div
      onDoubleClick={(e) => {
        if (!canWrite || editing) return;
        e.stopPropagation();
        setEditing(true);
      }}
      className={`group relative w-full h-full flex flex-col rounded-2xl border shadow-[0_8px_22px_-12px_rgba(15,23,42,0.28)] transition-all ${pal.bg} ${pal.border} ${
        selected ? "ring-2 ring-[var(--accent)]/40" : ""
      } ${dimmed ? "opacity-35" : "opacity-100"}`}
    >
      <NodeResizer
        isVisible={Boolean(selected && canWrite)}
        minWidth={170}
        minHeight={130}
        lineClassName="!border-[var(--accent)]"
        handleClassName="!w-2.5 !h-2.5 !rounded-sm !bg-[var(--panel)] !border-2 !border-[var(--accent)]"
        onResizeEnd={(_ev, params) =>
          onResizeStop(block.id, params.x, params.y, params.width, params.height)
        }
      />
      <FourWayHandles subtle />
      <QuickBranchButtons block={block} selected={selected} canWrite={canWrite} onBranch={onBranchBlock} />
      <FloatingCardContextBar visible={Boolean(selected && selectedCount <= 1 && !editing)}>
        {canWrite && (
          <div className="flex items-center gap-1 px-1.5 pr-2 mr-0.5 border-r border-[var(--line)]">
            {Object.entries(STICKY_PALETTES).map(([k, p]) => (
              <button
                key={k}
                type="button"
                onClick={() => onUpdateBlock({ ...block, color: k })}
                style={{ backgroundColor: p.dot }}
                className={`w-3 h-3 rounded-full border border-white/80 ${
                  (block.color || "amber") === k ? "ring-2 ring-[var(--text)]/40 scale-110" : ""
                }`}
                title={`切换颜色: ${k}`}
              />
            ))}
          </div>
        )}
        {canWrite && (
          <button
            type="button"
            onClick={() => setEditing(true)}
            className="px-2 py-1 rounded-lg hover:bg-[var(--surface-subtle)] inline-flex items-center gap-1"
          >
            <Pencil className="w-3 h-3" />
            编辑
          </button>
        )}
        {canWrite && (
          <button
            type="button"
            onClick={() => onPromoteToPrd(block)}
            className="px-2 py-1 rounded-lg hover:bg-[var(--accent-soft)] text-[var(--accent)] font-medium"
          >
            转 PRD
          </button>
        )}
        {canWrite && onDuplicateBlock && (
          <button
            type="button"
            onClick={() => onDuplicateBlock(block.id)}
            title="复制便签 (Ctrl+D)"
            className="p-1 rounded-lg text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--surface-subtle)]"
          >
            <CopyPlus className="w-3.5 h-3.5" />
          </button>
        )}
        {canWrite && (
          <button
            type="button"
            onClick={() => onDeleteBlock(block.id)}
            title="删除（Delete）"
            className="p-1 rounded-lg text-[var(--muted)] hover:text-rose-600 hover:bg-rose-500/10"
          >
            <Trash2 className="w-3.5 h-3.5" />
          </button>
        )}
      </FloatingCardContextBar>

      <div className="px-3 pt-2.5 pb-1 flex items-center justify-between gap-2 shrink-0">
        <StickyNote className={`w-3.5 h-3.5 ${pal.header}`} />
        {editing && (
          <span className="text-[10px] opacity-65">自动保存</span>
        )}
      </div>

      {editing ? (
        <textarea
          autoFocus
          value={content}
          disabled={!canWrite}
          onChange={(e) => setContent(e.target.value)}
          onBlur={commitSticky}
          onKeyDown={(e) => {
            if (e.key === "Escape" || ((e.metaKey || e.ctrlKey) && e.key === "Enter")) {
              e.preventDefault();
              commitSticky();
            }
          }}
          placeholder="写下灵感、待决问题或评审结论…"
          className={`nodrag nowheel flex-1 w-full resize-none bg-transparent px-3 pb-3 pt-1 text-[13px] leading-relaxed focus:outline-none ${pal.header}`}
        />
      ) : (
        <div
          className={`flex-1 w-full px-3 pb-3 pt-1 text-[13px] leading-relaxed whitespace-pre-wrap overflow-hidden cursor-grab active:cursor-grabbing ${pal.header}`}
        >
          {content.trim() || <span className="opacity-55 italic">双击或按 Enter 写下灵感…</span>}
        </div>
      )}
    </div>
  );
});

// =============================================================================
// 7. Frame Section Container
// =============================================================================
export const FrameCanvasNode = React.memo(function FrameCanvasNode({
  data,
  selected,
}: NodeProps<Node<SpatialNodePayload>>) {
  const {
    canWrite,
    onUpdateBlock,
    onDeleteBlock,
    onResizeStop,
    onAskAiAboutBlock,
  } = useContext(SpatialBlockActionsContext);
  const { block } = data;
  const pal = FRAME_PALETTES[block.color] ?? FRAME_PALETTES.slate;
  const [title, setTitle] = useState(block.title || "画布分区");
  const [editingTitle, setEditingTitle] = useState(false);

  useEffect(() => {
    if (!editingTitle) setTitle(block.title || "画布分区");
  }, [block.version, block.title, editingTitle]);

  const commitFrameTitle = () => {
    setEditingTitle(false);
    const next = title.trim() || "画布分区";
    if (next !== block.title) onUpdateBlock({ ...block, title: next });
  };

  return (
    <div
      className={`js-frame-pane-surface pointer-events-none group relative w-full h-full rounded-3xl border-2 border-dashed transition-colors ${pal.bg} ${pal.border} ${
        selected ? "!border-[var(--accent)]" : ""
      }`}
    >
      {/* Thin interactive border edge hit-strips so you can grab/select the Frame by its border without ever blocking interior cards or marquee selection */}
      <div className="pointer-events-auto absolute -top-1.5 left-4 right-4 h-3 cursor-grab active:cursor-grabbing" />
      <div className="pointer-events-auto absolute -bottom-1.5 left-4 right-4 h-3 cursor-grab active:cursor-grabbing" />
      <div className="pointer-events-auto absolute top-4 bottom-4 -left-1.5 w-3 cursor-grab active:cursor-grabbing" />
      <div className="pointer-events-auto absolute top-4 bottom-4 -right-1.5 w-3 cursor-grab active:cursor-grabbing" />

      <NodeResizer
        isVisible={Boolean(selected && canWrite)}
        minWidth={320}
        minHeight={220}
        lineClassName="!border-[var(--accent)]"
        handleClassName="!w-3 !h-3 !rounded-sm !bg-[var(--panel)] !border-2 !border-[var(--accent)]"
        onResizeEnd={(_ev, params) =>
          onResizeStop(block.id, params.x, params.y, params.width, params.height)
        }
      />

      {/* Floating top header pill (primary drag handle for Frame + enclosed children; dblclick to rename) */}
      <div className="pointer-events-none absolute -top-9 left-1 right-1 flex items-center justify-between gap-2">
        <div
          onDoubleClick={(e) => {
            if (!canWrite) return;
            e.stopPropagation();
            setEditingTitle(true);
          }}
          className={`js-frame-title-pill pointer-events-auto cursor-grab active:cursor-grabbing inline-flex items-center gap-1.5 px-2.5 py-1 rounded-xl border text-[12px] font-semibold shadow-xs ${pal.pill}`}
        >
          <FrameIcon className="w-3.5 h-3.5 opacity-80 shrink-0" />
          {editingTitle ? (
            <input
              autoFocus
              value={title}
              disabled={!canWrite}
              onChange={(e) => setTitle(e.target.value)}
              onBlur={commitFrameTitle}
              onKeyDown={(e) => {
                if (e.key === "Enter" || e.key === "Escape") {
                  e.preventDefault();
                  commitFrameTitle();
                }
              }}
              className="nodrag select-text bg-transparent min-w-[110px] w-48 focus:outline-none"
            />
          ) : (
            <span className="max-w-[240px] truncate">{title}</span>
          )}
        </div>

        <div className="pointer-events-auto flex items-center gap-1 opacity-0 group-hover:opacity-100 focus-within:opacity-100 transition-opacity bg-[var(--panel)]/95 border border-[var(--line)] rounded-xl px-2 py-1 shadow-xs">
          {Object.entries(FRAME_PALETTES).map(([k, p]) => (
            <button
              key={k}
              type="button"
              disabled={!canWrite}
              onClick={() => onUpdateBlock({ ...block, color: k })}
              style={{ backgroundColor: p.dot }}
              className="nodrag w-3 h-3 rounded-full border border-white/80"
              title={`分区色调: ${k}`}
            />
          ))}
          <button
            type="button"
            onClick={() => onAskAiAboutBlock(block)}
            title="让 AI 整理/补全此分区内容"
            className="nodrag p-1 rounded text-[var(--muted)] hover:text-[var(--accent)]"
          >
            <Sparkles className="w-3.5 h-3.5" />
          </button>
          {canWrite && (
            <button
              type="button"
              onClick={() => onDeleteBlock(block.id)}
              title="删除分区框（保留内部卡片）"
              className="nodrag p-1 rounded text-[var(--muted)] hover:text-rose-500"
            >
              <Trash2 className="w-3.5 h-3.5" />
            </button>
          )}
        </div>
      </div>
    </div>
  );
});
