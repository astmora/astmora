import React, {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import "@xyflow/react/dist/style.css";
import {
  applyNodeChanges,
  Background,
  BackgroundVariant,
  Handle,
  MarkerType,
  MiniMap,
  Position,
  ReactFlow,
  ReactFlowProvider,
  SelectionMode,
  useNodesInitialized,
  useReactFlow,
  useViewport,
  type Connection,
  type Edge,
  type Node,
  type NodeChange,
  type NodeProps,
  type NodeTypes,
  type OnNodeDrag,
} from "@xyflow/react";
import type {
  AnnotationPin,
  CanvasBlock,
  CanvasBlockType,
  DesignTokens,
  FlowEdgeData,
  PrdBlock,
  ScreenNodeData,
} from "@/types";
import { useWorkbenchStore } from "@/stores/workbenchStore";
import { LiveScreenRenderer } from "@/features/canvas/LiveScreenRenderer";
import { notifyToast } from "@/stores/feedbackStore";
import type { InspectorMode } from "./ScreenInspectorModal";
import {
  CANVAS_BLOCK_META,
  parseClipboardIntoBlockDraft,
} from "./canvasBlocksUtils";
import {
  alignBoxes,
  computeGroupFrameBounds,
  computeSnapGuides,
  distributeBoxes,
  findNonOverlappingSpawnPos,
  type AlignMode,
  type DistributeAxis,
  type RectBox,
  type SnapGuideLine,
} from "./canvasHistory";
import {
  CodeCanvasNode,
  DocCanvasNode,
  FrameCanvasNode,
  ImageCanvasNode,
  MermaidCanvasNode,
  SpatialBlockActionsContext,
  StickyCanvasNode,
  TableCanvasNode,
  type SpatialBlockActions,
  type SpatialNodePayload,
} from "./SpatialBlockNodes";
import {
  AlertTriangle,
  AlignCenterHorizontal,
  AlignCenterVertical,
  AlignEndHorizontal,
  AlignEndVertical,
  AlignHorizontalSpaceAround,
  AlignStartHorizontal,
  AlignStartVertical,
  AlignVerticalSpaceAround,
  BookOpen,
  ChevronRight,
  Code2,
  Copy,
  CopyPlus,
  Crosshair,
  Download,
  FileCode2,
  FileText,
  FolderTree,
  Frame as FrameIcon,
  GitBranch,
  Hand,
  HelpCircle,
  Image as ImageIcon,
  ImagePlus,
  Layers,
  LayoutGrid,
  MapPin,
  Maximize2,
  Minus,
  Monitor,
  MoreHorizontal,
  MousePointer2,
  Palette,
  PanelRight,
  Play,
  Plus,
  RefreshCw,
  Redo2,
  Ruler,
  Scan,
  Search,
  Send,
  Smartphone,
  Sparkles,
  StickyNote,
  Table2,
  Trash2,
  Undo2,
  Upload,
  X,
} from "lucide-react";

const SHORTCUT_ITEMS: [string, string][] = [
  ["V / H", "指针框选 / 抓手平移"],
  ["Space + 拖", "临时平移画布"],
  ["右键拖拽", "随时平移画布（轻点出菜单）"],
  ["双击空白", "就地新建 Markdown 文档卡"],
  ["Enter", "选中卡片原地编辑（点外自动保存）"],
  ["Ctrl + Z / Shift+Z", "撤销 / 重做（最多 50 步）"],
  ["Ctrl + D", "快速复制选中卡片"],
  ["Ctrl + C / V", "跨画布复制粘贴卡片或粘贴截图/表格"],
  ["Delete / Backspace", "直接删除选中卡片"],
  ["方向键 / Shift+方向", "微调 8px / 24px"],
  ["0 / + / -", "适应视图 / 放大 / 缩小"],
  ["Alt + 拖拽", "临时关闭磁性对齐参考线"],
];

const CanvasZoomHud = React.memo(function CanvasZoomHud() {
  const { zoom } = useViewport();
  const { zoomIn, zoomOut, zoomTo, fitView } = useReactFlow();
  const [helpOpen, setHelpOpen] = useState(false);
  const pct = Math.round(zoom * 100);

  return (
    <div
      onContextMenu={(e) => e.preventDefault()}
      className="pointer-events-auto absolute bottom-3 left-3 z-20 flex items-center gap-1"
    >
      <div className="flex items-center gap-0.5 rounded-xl border border-[var(--line-strong)] bg-[var(--card)]/96 backdrop-blur-md p-1 shadow-[0_6px_20px_-8px_rgba(0,0,0,0.28)] text-[11.5px] text-[var(--text)]">
        <button
          type="button"
          onClick={() => void zoomOut({ duration: 180 })}
          title="缩小 (-)"
          className="h-7 w-7 rounded-lg flex items-center justify-center text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--surface-subtle)] transition"
        >
          <Minus className="w-3.5 h-3.5" />
        </button>
        <button
          type="button"
          onClick={() => void zoomTo(1, { duration: 220 })}
          title="点击重置为 100%"
          className="h-7 min-w-[46px] px-1.5 rounded-lg font-mono font-medium tabular-nums hover:bg-[var(--surface-subtle)] transition"
        >
          {pct}%
        </button>
        <button
          type="button"
          onClick={() => void zoomIn({ duration: 180 })}
          title="放大 (+)"
          className="h-7 w-7 rounded-lg flex items-center justify-center text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--surface-subtle)] transition"
        >
          <Plus className="w-3.5 h-3.5" />
        </button>
        <div className="w-px h-4 bg-[var(--line)] mx-0.5" />
        <button
          type="button"
          onClick={() => void fitView({ padding: 0.22, maxZoom: 0.96, duration: 260 })}
          title="适应整张画布 (快捷键 0)"
          className="h-7 w-7 rounded-lg flex items-center justify-center text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--surface-subtle)] transition"
        >
          <Scan className="w-3.5 h-3.5" />
        </button>
        <button
          type="button"
          onClick={() => setHelpOpen((v) => !v)}
          title="画布快捷键指南"
          className={`h-7 w-7 rounded-lg flex items-center justify-center transition ${
            helpOpen
              ? "bg-[var(--accent-soft)] text-[var(--accent)]"
              : "text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--surface-subtle)]"
          }`}
        >
          <HelpCircle className="w-3.5 h-3.5" />
        </button>
      </div>

      {helpOpen && (
        <div className="absolute bottom-11 left-14 w-[330px] rounded-2xl border border-[var(--line-strong)] bg-[var(--card)]/98 backdrop-blur-md shadow-2xl p-3.5 space-y-2 text-[11.5px] z-40">
          <div className="flex items-center justify-between pb-1.5 border-b border-[var(--line)]">
            <span className="font-semibold text-[var(--text)]">画布快捷键</span>
            <button
              type="button"
              onClick={() => setHelpOpen(false)}
              className="p-0.5 rounded text-[var(--muted)] hover:text-[var(--text)]"
            >
              <X className="w-3.5 h-3.5" />
            </button>
          </div>
          <div className="space-y-1.5">
            {SHORTCUT_ITEMS.map(([k, desc]) => (
              <div key={k} className="flex items-center justify-between gap-2">
                <span className="text-[var(--muted)]">{desc}</span>
                <kbd className="shrink-0 px-1.5 py-0.5 rounded-md border border-[var(--line)] bg-[var(--surface-subtle)] font-mono text-[10px] font-medium text-[var(--text)]">
                  {k}
                </kbd>
              </div>
            ))}
          </div>
        </div>
      )}
    </div>
  );
});

function SnapGuidesLayer({ guides }: { guides: SnapGuideLine[] }) {
  const { x, y, zoom } = useViewport();
  if (guides.length === 0) return null;
  return (
    <svg
      className="pointer-events-none absolute inset-0 w-full h-full z-10 overflow-visible"
      aria-hidden="true"
    >
      {guides.map((g, idx) =>
        g.orientation === "v" ? (
          <line
            key={`v-${idx}`}
            x1={g.pos * zoom + x}
            y1={g.from * zoom + y}
            x2={g.pos * zoom + x}
            y2={g.to * zoom + y}
            stroke="#10b981"
            strokeWidth={1.25}
            strokeDasharray="4 3"
          />
        ) : (
          <line
            key={`h-${idx}`}
            x1={g.from * zoom + x}
            y1={g.pos * zoom + y}
            x2={g.to * zoom + x}
            y2={g.pos * zoom + y}
            stroke="#10b981"
            strokeWidth={1.25}
            strokeDasharray="4 3"
          />
        )
      )}
    </svg>
  );
}

export function getScreenCardMetrics(viewport: ScreenNodeData["viewport"]) {
  const isDesktop = viewport === "desktop";
  const cardWidth = isDesktop ? 480 : 280;
  const contentWidth = cardWidth - 2; // 1px border on left & right
  const innerWidth = isDesktop ? 840 : 375;
  const innerHeight = isDesktop ? 560 : 560;
  const scale = contentWidth / innerWidth;
  const previewHeight = Math.round(innerHeight * scale);
  const estimatedHeight = previewHeight + 92;
  return {
    isDesktop,
    cardWidth,
    contentWidth,
    innerWidth,
    innerHeight,
    scale,
    previewHeight,
    estimatedHeight,
  };
}

interface CanvasActions {
  canWrite: boolean;
  onOpenInspector: (screenId: string, mode: InspectorMode) => void;
  onDeleteScreen: (screenId: string) => void;
  onQuickSyncScreen: (screenId: string) => void;
  onOpenPrdBlock: (blockId: string) => void;
  onOpenCardMenu: (screen: ScreenNodeData, point: { x: number; y: number }) => void;
}

const NOOP_ACTIONS: CanvasActions = {
  canWrite: true,
  onOpenInspector: () => {},
  onDeleteScreen: () => {},
  onQuickSyncScreen: () => {},
  onOpenPrdBlock: () => {},
  onOpenCardMenu: () => {},
};

const CanvasActionsContext = createContext<CanvasActions>(NOOP_ACTIONS);

interface PhoneFlowNodePayload extends Record<string, unknown> {
  screen: ScreenNodeData;
  tokens: DesignTokens;
  highlighted: boolean;
  dimmed: boolean;
  openPinCount: number;
}

const ScreenCanvasNode = React.memo(function ScreenCanvasNode({
  data,
  selected,
}: NodeProps<Node<PhoneFlowNodePayload>>) {
  const { canWrite, onOpenInspector, onDeleteScreen, onQuickSyncScreen, onOpenPrdBlock, onOpenCardMenu } =
    useContext(CanvasActionsContext);
  const { screen, tokens, highlighted, dimmed, openPinCount } = data;
  const metrics = getScreenCardMetrics(screen.viewport);
  const { isDesktop, cardWidth, innerWidth, innerHeight, scale, previewHeight } = metrics;

  return (
    <div
      style={{ width: cardWidth }}
      onContextMenu={(e) => {
        e.preventDefault();
        e.stopPropagation();
        onOpenCardMenu(screen, { x: e.clientX, y: e.clientY });
      }}
      className={`group/card rounded-2xl bg-[var(--card)] text-[var(--text)] transition-all duration-150 border shadow-[0_8px_28px_-10px_rgba(15,23,42,0.16)] dark:shadow-[0_16px_40px_-14px_rgba(0,0,0,0.68)] ${
        dimmed ? "opacity-30" : ""
      } ${
        screen.stale
          ? "border-amber-500/80 ring-4 ring-amber-500/18"
          : highlighted || selected
            ? "border-[var(--accent)] ring-4 ring-[var(--accent-soft)] shadow-[0_16px_40px_-12px_rgba(31,122,76,0.28)]"
            : "border-[var(--line-strong)] hover:border-[var(--accent)]/60"
      }`}
    >
      <Handle
        type="target"
        position={Position.Left}
        className="!w-2.5 !h-2.5 !bg-[var(--accent)] !border-2 !border-[var(--card)] opacity-60 group-hover/card:opacity-100 hover:!scale-125 transition-all"
      />
      <Handle
        type="source"
        position={Position.Right}
        className="!w-2.5 !h-2.5 !bg-[var(--accent)] !border-2 !border-[var(--card)] opacity-60 group-hover/card:opacity-100 hover:!scale-125 transition-all"
      />

      {/* Stale propagation warning bar */}
      {screen.stale && (
        <div className="px-3 py-1.5 bg-amber-500/12 border-b border-amber-500/25 rounded-t-2xl flex items-center justify-between gap-2 text-[10.5px] text-amber-700 dark:text-amber-300">
          <span className="flex items-center gap-1 font-medium truncate">
            <AlertTriangle className="w-3 h-3 text-amber-500 shrink-0" />
            {screen.staleReason || "上游 PRD 已变更"}
          </span>
          <button
            type="button"
            onClick={(e) => {
              e.stopPropagation();
              onQuickSyncScreen(screen.id);
            }}
            className="px-1.5 py-0.5 rounded bg-amber-600 hover:bg-amber-700 text-white font-semibold shrink-0 flex items-center gap-0.5"
          >
            <RefreshCw className="w-2.5 h-2.5" />
            同步
          </button>
        </div>
      )}

      {/* Node Header */}
      <div
        className={`px-3 py-2 border-b border-[var(--line)] flex items-center justify-between gap-2 bg-[var(--panel)] ${
          screen.stale ? "" : "rounded-t-2xl"
        }`}
      >
        <div className="min-w-0">
          <div className="text-xs font-semibold text-[var(--text)] truncate flex items-center gap-1.5">
            {isDesktop ? (
              <Monitor className="w-3.5 h-3.5 text-[var(--muted)] shrink-0" />
            ) : (
              <Smartphone className="w-3.5 h-3.5 text-[var(--muted)] shrink-0" />
            )}
            <span className="truncate">{screen.title}</span>
          </div>
          <div className="text-[10.5px] font-mono text-[var(--muted)] truncate mt-0.5 flex items-center gap-1.5">
            <span className="truncate">{screen.route}</span>
            <span className="shrink-0 rounded bg-[var(--surface-subtle)] px-1 py-0.2 text-[9.5px] text-[var(--muted)]">
              {isDesktop ? "PC" : "手机"}
            </span>
          </div>
        </div>
        <div className="flex items-center gap-0.5 shrink-0">
          {openPinCount > 0 && (
            <span className="px-1.5 py-0.5 rounded-full bg-red-500/15 text-red-600 dark:text-red-400 text-[10px] font-semibold flex items-center gap-0.5 mr-0.5">
              <MapPin className="w-2.5 h-2.5" />
              {openPinCount}
            </span>
          )}
          <button
            type="button"
            title="打开交互精审"
            onClick={(e) => {
              e.stopPropagation();
              onOpenInspector(screen.id, "interact");
            }}
            className="p-1.5 rounded-md hover:bg-[var(--surface-subtle)] text-[var(--muted)] hover:text-[var(--accent)] transition-colors"
          >
            <Maximize2 className="w-3.5 h-3.5" />
          </button>
          {canWrite && (
            <button
              type="button"
              title="删除该画布页"
              onClick={(e) => {
                e.stopPropagation();
                onDeleteScreen(screen.id);
              }}
              className="p-1.5 rounded-md hover:bg-red-500/12 text-[var(--muted)] hover:text-[var(--danger)] transition-colors"
            >
              <Trash2 className="w-3 h-3" />
            </button>
          )}
        </div>
      </div>

      {/* Live Scaled Screen Preview with exact 1:1 width/height ratio */}
      <div
        onDoubleClick={() => onOpenInspector(screen.id, "interact")}
        style={{ height: previewHeight, contain: "strict", backgroundColor: tokens.surfaceBg }}
        className="relative w-full overflow-hidden cursor-pointer group"
      >
        <div
          className="origin-top-left pointer-events-none"
          style={{
            width: innerWidth,
            height: innerHeight,
            transform: `scale(${scale})`,
          }}
        >
          <LiveScreenRenderer screen={screen} tokens={tokens} interactive={false} />
        </div>

        {/* Hover quick action dock */}
        <div className="absolute inset-x-2.5 bottom-2.5 opacity-0 group-hover:opacity-100 transition-opacity flex items-center justify-center gap-1.5 bg-[#11141a]/90 text-white rounded-xl py-1.5 px-2 shadow-lg ring-1 ring-white/10 backdrop-blur-sm">
          <button
            type="button"
            onClick={(e) => {
              e.stopPropagation();
              onOpenInspector(screen.id, "interact");
            }}
            className="px-2.5 py-1 rounded-lg hover:bg-white/15 text-[10.5px] flex items-center gap-1 font-medium transition-colors"
          >
            <Hand className="w-3 h-3" />
            体验
          </button>
          <button
            type="button"
            onClick={(e) => {
              e.stopPropagation();
              onOpenInspector(screen.id, "pin");
            }}
            className="px-2.5 py-1 rounded-lg hover:bg-white/15 text-[10.5px] flex items-center gap-1 font-medium transition-colors"
          >
            <MapPin className="w-3 h-3" />
            扎钉
          </button>
          <button
            type="button"
            onClick={(e) => {
              e.stopPropagation();
              onOpenInspector(screen.id, "redline");
            }}
            className="px-2.5 py-1 rounded-lg bg-[#ef4444] hover:bg-[#dc2626] text-[10.5px] flex items-center gap-1 font-medium transition-colors"
          >
            <Ruler className="w-3 h-3" />
            红线
          </button>
        </div>
      </div>

      {/* Linked PRD IDs Footer */}
      <div className="px-3 py-2 border-t border-[var(--line)] flex flex-wrap items-center gap-1.5 bg-[var(--panel)] rounded-b-2xl">
        {screen.linkedBlockIds.length === 0 ? (
          <span className="text-[10.5px] text-[var(--muted)]">未绑定 PRD 规则</span>
        ) : (
          screen.linkedBlockIds.slice(0, 4).map((bid) => (
            <button
              key={bid}
              type="button"
              onClick={(e) => {
                e.stopPropagation();
                onOpenPrdBlock(bid);
              }}
              title={`查看 PRD 规则 ${bid}`}
              className="px-1.5 py-0.5 rounded-md bg-[var(--accent-soft)] border border-[var(--accent)]/20 text-[var(--accent)] hover:bg-[var(--accent)] hover:text-white font-mono text-[10px] font-medium transition-colors"
            >
              {bid}
            </button>
          ))
        )}
      </div>
    </div>
  );
});

const NODE_TYPES: NodeTypes = {
  screenCard: ScreenCanvasNode as unknown as NodeTypes[string],
  block_doc: DocCanvasNode as unknown as NodeTypes[string],
  block_table: TableCanvasNode as unknown as NodeTypes[string],
  block_code: CodeCanvasNode as unknown as NodeTypes[string],
  block_image: ImageCanvasNode as unknown as NodeTypes[string],
  block_mermaid: MermaidCanvasNode as unknown as NodeTypes[string],
  block_sticky: StickyCanvasNode as unknown as NodeTypes[string],
  block_frame: FrameCanvasNode as unknown as NodeTypes[string],
};

type AnyCanvasNode = Node<PhoneFlowNodePayload | SpatialNodePayload>;

function blockNodeType(blockType: CanvasBlockType): string {
  return `block_${blockType}`;
}

type CanvasContextMenuState =
  | { kind: "node"; screen: ScreenNodeData; x: number; y: number }
  | { kind: "pane"; x: number; y: number };

function CanvasContextMenuPortal({
  point,
  ariaLabel,
  onClose,
  children,
}: {
  point: { x: number; y: number };
  ariaLabel: string;
  onClose: () => void;
  children: React.ReactNode;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [box, setBox] = useState({ left: point.x, top: point.y, ready: false });
  const closeRef = useRef(onClose);
  closeRef.current = onClose;

  useLayoutEffect(() => {
    const node = ref.current;
    if (!node) return;
    const rect = node.getBoundingClientRect();
    setBox({
      left: Math.max(8, Math.min(point.x, window.innerWidth - rect.width - 8)),
      top: Math.max(8, Math.min(point.y, window.innerHeight - rect.height - 8)),
      ready: true,
    });
  }, [point.x, point.y]);

  useEffect(() => {
    const close = () => closeRef.current();
    const onKey = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") close();
    };
    const onPointerDown = (ev: PointerEvent) => {
      if (ref.current?.contains(ev.target as globalThis.Node)) return;
      close();
    };
    const onScroll = (ev: Event) => {
      if (ev.target instanceof globalThis.Node && ref.current?.contains(ev.target)) return;
      close();
    };
    window.addEventListener("keydown", onKey);
    window.addEventListener("resize", close);
    window.addEventListener("blur", close);
    window.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("scroll", onScroll, true);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("resize", close);
      window.removeEventListener("blur", close);
      window.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("scroll", onScroll, true);
    };
  }, []);

  if (typeof document === "undefined") return null;

  return createPortal(
    <div
      ref={ref}
      role="menu"
      aria-label={ariaLabel}
      onPointerDown={(e) => e.stopPropagation()}
      onContextMenu={(e) => {
        e.preventDefault();
        e.stopPropagation();
      }}
      style={{ left: box.left, top: box.top, visibility: box.ready ? "visible" : "hidden" }}
      className="fixed z-50 w-48 rounded-xl border border-[var(--line-strong)] bg-[var(--card)]/96 p-1 text-[12px] text-[var(--text)] shadow-[0_16px_40px_-10px_rgba(0,0,0,0.45)] backdrop-blur-md"
    >
      {children}
    </div>,
    document.body
  );
}

interface InnerCanvasProps {
  screens: ScreenNodeData[];
  canvasBlocks: CanvasBlock[];
  prdBlocks: PrdBlock[];
  edges: FlowEdgeData[];
  tokens: DesignTokens;
  pins: AnnotationPin[];
  canWrite: boolean;
  highlightedScreenIds: string[];
  focusRequest: { screenIds: string[]; nonce: number } | null;
  selectIdsRequest?: { ids: string[]; nonce: number } | null;
  canUndo?: boolean;
  canRedo?: boolean;
  undoLabel?: string | null;
  redoLabel?: string | null;
  onUndo?: () => void;
  onRedo?: () => void;
  onCommitCanvasMove?: (
    screenMoves: { id: string; x: number; y: number }[],
    blockMoves: { id: string; x: number; y: number; width?: number; height?: number }[],
    label?: string
  ) => void;
  onBatchDelete?: (screenIds: string[], blockIds: string[], edgeIds: string[]) => void;
  onDuplicateBlocks?: (blockIds: string[]) => void;
  onCopyBlocks?: (blockIds: string[]) => void;
  onPasteInternalBlocks?: () => Promise<boolean>;
  onDropFiles?: (files: File[], dropFlowPos: { x: number; y: number }) => void;
  onMoveScreen: (screenId: string, x: number, y: number) => void;
  onMoveScreensBatch?: (positions: { id: string; x: number; y: number }[]) => void;
  onAddScreen: (viewport: "mobile" | "desktop") => void;
  onUploadImageScreen: (title: string, dataUrl: string, viewport?: "mobile" | "desktop") => void;
  onDeleteScreen: (screenId: string) => void;
  onCreateBlock: (
    blockType: CanvasBlockType,
    pos: { x: number; y: number },
    overrides?: Partial<CanvasBlock> & { imageDataUrl?: string }
  ) => void;
  onUpdateBlock: (block: CanvasBlock) => void;
  onUpdateLinkedPrd: (block: PrdBlock) => void;
  onPromoteBlockToPrd: (block: CanvasBlock) => void;
  onDeleteBlock: (blockId: string) => void;
  onUpdateBlockLayout: (
    items: { id: string; x?: number; y?: number; width?: number; height?: number }[]
  ) => void;
  onSyncPrdsToCanvas?: () => void;
  onGeneratePrototypeFromBlock: (block: CanvasBlock) => void;
  onAskAiAboutBlock: (block: CanvasBlock) => void;
  onBranchBlock: (block: CanvasBlock, side: "right" | "bottom") => void;
  onDispatchSelectionAi: (
    selectedScreens: ScreenNodeData[],
    selectedBlocks: CanvasBlock[],
    instruction: string
  ) => void;
  activeBoardId?: string;
  activeBoardName?: string;
  boardTreeOpen?: boolean;
  onToggleBoardTree?: () => void;
  onExportJsonCanvas?: () => void;
  onImportJsonCanvasFile?: (file: File) => void;
  onToggleViewport?: (screenId: string, nextViewport: "mobile" | "desktop") => void;
  onInspectInDrawer?: (screenId: string) => void;
  onOpenPrdBlock: (blockId: string) => void;
  onToggleTokensDrawer?: () => void;
  tokensDrawerOpen?: boolean;
  onStartPresentMode?: () => void;
  onSwitchToDoc?: () => void;
  onExportMarkdown?: () => void;
  onAiCoCreate?: () => void;
  onCopyInfo?: (text: string, label: string) => void;
  onAddEdge: (source: string, target: string, label: string) => void;
  onUpdateEdge: (edgeId: string, label: string) => void;
  onDeleteEdge: (edgeId: string) => void;
  onAutoLayout: () => void;
  onQuickSyncScreen: (screenId: string) => void;
  onOpenInspector: (screenId: string, mode: InspectorMode) => void;
}

function buildInitialNodes(
  screens: ScreenNodeData[],
  canvasBlocks: CanvasBlock[],
  tokens: DesignTokens,
  highlightedSet: Set<string>,
  dimmedSet: Set<string>,
  openPinCountByScreen: Map<string, number>
): AnyCanvasNode[] {
  const blockNodes: AnyCanvasNode[] = canvasBlocks.map((blk) => ({
    id: blk.id,
    type: blockNodeType(blk.blockType),
    position: { x: blk.x, y: blk.y },
    width: blk.width,
    height: blk.height,
    style: { width: blk.width, height: blk.height },
    zIndex: blk.blockType === "frame" ? -10 : blk.zIndex || 1,
    data: {
      block: blk,
      dimmed: dimmedSet.has(blk.id),
    },
  }));
  const screenNodes: AnyCanvasNode[] = screens.map((scr) => ({
    id: scr.id,
    type: "screenCard",
    position: { x: scr.x, y: scr.y },
    zIndex: 2,
    data: {
      screen: scr,
      tokens,
      highlighted: highlightedSet.has(scr.id),
      dimmed: dimmedSet.has(scr.id),
      openPinCount: openPinCountByScreen.get(scr.id) ?? 0,
    },
  }));
  return [...blockNodes, ...screenNodes];
}

function InnerFlowCanvas({
  screens,
  canvasBlocks,
  prdBlocks,
  edges,
  tokens,
  pins,
  canWrite,
  highlightedScreenIds,
  focusRequest,
  selectIdsRequest,
  canUndo = false,
  canRedo = false,
  undoLabel = null,
  redoLabel = null,
  onUndo,
  onRedo,
  onCommitCanvasMove,
  onBatchDelete,
  onDuplicateBlocks,
  onCopyBlocks,
  onPasteInternalBlocks,
  onDropFiles,
  onMoveScreen,
  onMoveScreensBatch,
  onAddScreen,
  onUploadImageScreen,
  onDeleteScreen,
  onCreateBlock,
  onUpdateBlock,
  onUpdateLinkedPrd,
  onPromoteBlockToPrd,
  onDeleteBlock,
  onUpdateBlockLayout,
  onSyncPrdsToCanvas,
  onGeneratePrototypeFromBlock,
  onAskAiAboutBlock,
  onBranchBlock,
  onDispatchSelectionAi,
  activeBoardId,
  activeBoardName,
  boardTreeOpen,
  onToggleBoardTree,
  onExportJsonCanvas,
  onImportJsonCanvasFile,
  onToggleViewport,
  onInspectInDrawer,
  onOpenPrdBlock,
  onToggleTokensDrawer,
  tokensDrawerOpen,
  onStartPresentMode,
  onSwitchToDoc,
  onExportMarkdown,
  onAiCoCreate,
  onCopyInfo,
  onAddEdge,
  onUpdateEdge,
  onDeleteEdge,
  onAutoLayout,
  onQuickSyncScreen,
  onOpenInspector,
}: InnerCanvasProps) {
  const { fitView, screenToFlowPosition, zoomIn, zoomOut } = useReactFlow();
  const nodesInitialized = useNodesInitialized();
  const containerRef = useRef<HTMLDivElement>(null);
  const fileInputRef = useRef<HTMLInputElement>(null);
  const imageBlockInputRef = useRef<HTMLInputElement>(null);
  const jsonCanvasImportRef = useRef<HTMLInputElement>(null);
  const frameCarryRef = useRef<{
    frameId: string;
    startX: number;
    startY: number;
    children: { id: string; isScreen: boolean; startX: number; startY: number }[];
  } | null>(null);
  const spawnCounterRef = useRef(0);
  const lastCopyMarkerRef = useRef<string | null>(null);
  const rightDragOriginRef = useRef<{ x: number; y: number } | null>(null);
  const suppressNextContextMenuRef = useRef(false);
  const nudgeTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const pendingNudgeRef = useRef<{
    screens: Map<string, { id: string; x: number; y: number }>;
    blocks: Map<string, { id: string; x: number; y: number }>;
  }>({ screens: new Map(), blocks: new Map() });
  const [editingEdge, setEditingEdge] = useState<FlowEdgeData | null>(null);
  const [edgeLabelDraft, setEdgeLabelDraft] = useState("");
  const [pendingConn, setPendingConn] = useState<{ source: string; target: string } | null>(null);
  const [pendingConnLabel, setPendingConnLabel] = useState("点击跳转");
  const [contextMenu, setContextMenu] = useState<CanvasContextMenuState | null>(null);
  const [canvasSearch, setCanvasSearch] = useState("");
  const [canvasFilter, setCanvasFilter] = useState<"all" | "stale" | "unlinked">("all");
  const [focusedNodeId, setFocusedNodeId] = useState<string | null>(null);
  const [toolMode, setToolMode] = useState<"hand" | "select">("select");
  const [spacePanning, setSpacePanning] = useState(false);
  const [snapGuides, setSnapGuides] = useState<SnapGuideLine[]>([]);
  const [fileDragActive, setFileDragActive] = useState(false);
  const [selectionAiPrompt, setSelectionAiPrompt] = useState("");
  const [lightboxImage, setLightboxImage] = useState<{ src: string; title: string } | null>(null);
  const [searchOpen, setSearchOpen] = useState(false);
  const [moreMenuOpen, setMoreMenuOpen] = useState(false);
  const [screenMenuOpen, setScreenMenuOpen] = useState(false);

  const effectiveHandMode = toolMode === "hand" || spacePanning;

  const openCardMenu = useCallback((screen: ScreenNodeData, point: { x: number; y: number }) => {
    setContextMenu({ kind: "node", screen, x: point.x, y: point.y });
  }, []);

  const prdById = useMemo(() => new Map(prdBlocks.map((b) => [b.id, b])), [prdBlocks]);

  const unplacedPrdCount = useMemo(() => {
    const placedIds = new Set(canvasBlocks.map((b) => b.linkedBlockId).filter(Boolean));
    return prdBlocks.filter((p) => !placedIds.has(p.id)).length;
  }, [prdBlocks, canvasBlocks]);

  const actionsRef = useRef<CanvasActions>({
    canWrite,
    onOpenInspector,
    onDeleteScreen,
    onQuickSyncScreen,
    onOpenPrdBlock,
    onOpenCardMenu: openCardMenu,
  });
  actionsRef.current = {
    canWrite,
    onOpenInspector,
    onDeleteScreen,
    onQuickSyncScreen,
    onOpenPrdBlock,
    onOpenCardMenu: openCardMenu,
  };

  const stableActions = useMemo<CanvasActions>(
    () => ({
      canWrite,
      onOpenInspector: (sid, mode) => actionsRef.current.onOpenInspector(sid, mode),
      onDeleteScreen: (sid) => actionsRef.current.onDeleteScreen(sid),
      onQuickSyncScreen: (sid) => actionsRef.current.onQuickSyncScreen(sid),
      onOpenPrdBlock: (bid) => actionsRef.current.onOpenPrdBlock(bid),
      onOpenCardMenu: (scr, pt) => actionsRef.current.onOpenCardMenu(scr, pt),
    }),
    [canWrite]
  );

  const spatialRef = useRef({
    onUpdateBlock,
    onUpdateLinkedPrd,
    onPromoteBlockToPrd,
    onDeleteBlock,
    onUpdateBlockLayout,
    onGeneratePrototypeFromBlock,
    onAskAiAboutBlock,
    onBranchBlock,
  });
  spatialRef.current = {
    onUpdateBlock,
    onUpdateLinkedPrd,
    onPromoteBlockToPrd,
    onDeleteBlock,
    onUpdateBlockLayout,
    onGeneratePrototypeFromBlock,
    onAskAiAboutBlock,
    onBranchBlock,
  };

  const onMoveScreenRef = useRef(onMoveScreen);
  onMoveScreenRef.current = onMoveScreen;
  const onMoveScreensBatchRef = useRef(onMoveScreensBatch);
  onMoveScreensBatchRef.current = onMoveScreensBatch;
  const onCreateBlockRef = useRef(onCreateBlock);
  onCreateBlockRef.current = onCreateBlock;

  const highlightedSet = useMemo(() => new Set(highlightedScreenIds), [highlightedScreenIds]);

  const dimmedSet = useMemo(() => {
    const q = canvasSearch.trim().toLowerCase();
    const out = new Set<string>();
    if (!q && canvasFilter === "all") return out;
    for (const s of screens) {
      let match = true;
      if (canvasFilter === "stale" && !s.stale) match = false;
      if (canvasFilter === "unlinked" && s.linkedBlockIds.length > 0) match = false;
      if (
        match &&
        q &&
        !s.title.toLowerCase().includes(q) &&
        !s.route.toLowerCase().includes(q) &&
        !s.id.toLowerCase().includes(q)
      ) {
        match = false;
      }
      if (!match) out.add(s.id);
    }
    for (const b of canvasBlocks) {
      if (b.blockType === "frame") continue;
      if (canvasFilter !== "all") {
        out.add(b.id);
        continue;
      }
      if (
        q &&
        !b.title.toLowerCase().includes(q) &&
        !b.content.toLowerCase().includes(q) &&
        !b.id.toLowerCase().includes(q)
      ) {
        out.add(b.id);
      }
    }
    return out;
  }, [screens, canvasBlocks, canvasSearch, canvasFilter]);

  const openPinCountByScreen = useMemo(() => {
    const counts = new Map<string, number>();
    for (const p of pins) {
      if (!p.resolved) {
        counts.set(p.screenId, (counts.get(p.screenId) ?? 0) + 1);
      }
    }
    return counts;
  }, [pins]);

  const [nodes, setNodes] = useState<AnyCanvasNode[]>(() =>
    buildInitialNodes(screens, canvasBlocks, tokens, highlightedSet, dimmedSet, openPinCountByScreen)
  );
  const draggingIdsRef = useRef<Set<string>>(new Set());
  const pendingPosRef = useRef<Map<string, { x: number; y: number }>>(new Map());
  const fittedKeyRef = useRef<string>("");

  const selectedCount = useMemo(
    () => nodes.reduce((cnt, n) => cnt + (n.selected ? 1 : 0), 0),
    [nodes]
  );

  const stableSpatialActions = useMemo<SpatialBlockActions>(
    () => ({
      canWrite,
      selectedCount,
      prdById,
      onUpdateBlock: (blk) => spatialRef.current.onUpdateBlock(blk),
      onUpdateLinkedPrd: (prd) => spatialRef.current.onUpdateLinkedPrd(prd),
      onPromoteToPrd: (blk) => spatialRef.current.onPromoteBlockToPrd(blk),
      onDeleteBlock: (bid) => spatialRef.current.onDeleteBlock(bid),
      onDuplicateBlock: (bid) => kbdCallbacksRef.current.onDuplicateBlocks?.([bid]),
      onResizeStop: (bid, x, y, width, height) => {
        pendingPosRef.current.set(bid, { x: Math.round(x), y: Math.round(y) });
        spatialRef.current.onUpdateBlockLayout([
          { id: bid, x: Math.round(x), y: Math.round(y), width: Math.round(width), height: Math.round(height) },
        ]);
      },
      onGeneratePrototypeFromBlock: (blk) => spatialRef.current.onGeneratePrototypeFromBlock(blk),
      onAskAiAboutBlock: (blk) => spatialRef.current.onAskAiAboutBlock(blk),
      onBranchBlock: (blk, side) => spatialRef.current.onBranchBlock(blk, side),
      onOpenImageLightbox: (src, title) => setLightboxImage({ src, title }),
      onCreateDocAtClientPos: (clientX, clientY) => {
        const pt = screenToFlowPosition({ x: clientX, y: clientY });
        onCreateBlockRef.current("doc", { x: Math.round(pt.x - 190), y: Math.round(pt.y - 120) });
      },
    }),
    [canWrite, selectedCount, prdById, screenToFlowPosition]
  );

  const getViewportCenterFlowPos = useCallback(
    (width = 360, height = 260) => {
      const rect = containerRef.current?.getBoundingClientRect();
      const offset = (spawnCounterRef.current++ % 5) * 20;
      const base =
        rect && rect.width > 0 && rect.height > 0
          ? (() => {
              const pt = screenToFlowPosition({
                x: rect.left + rect.width * 0.5 + offset,
                y: rect.top + rect.height * 0.45 + offset,
              });
              return { x: Math.round(pt.x - width / 2), y: Math.round(pt.y - height / 2) };
            })()
          : { x: 120 + offset, y: 120 + offset };

      const existing: RectBox[] = nodesRef.current
        .filter((n) => n.type !== "block_frame")
        .map((n) => ({
          id: n.id,
          x: n.position.x,
          y: n.position.y,
          width: Number(n.measured?.width ?? n.width ?? 360),
          height: Number(n.measured?.height ?? n.height ?? 240),
        }));
      return findNonOverlappingSpawnPos(base, { width, height }, existing);
    },
    [screenToFlowPosition]
  );

  // Sync screens + canvasBlocks into ReactFlow nodes without losing selection or active drag
  useEffect(() => {
    setNodes((prev) => {
      const prevMap = new Map(prev.map((n) => [n.id, n]));

      const blockNodes: AnyCanvasNode[] = canvasBlocks.map((blk) => {
        const existing = prevMap.get(blk.id);
        const dimmed = dimmedSet.has(blk.id);

        let position = { x: blk.x, y: blk.y };
        if (draggingIdsRef.current.has(blk.id) && existing) {
          position = existing.position;
        } else {
          const pending = pendingPosRef.current.get(blk.id);
          if (pending) {
            if (Math.abs(blk.x - pending.x) <= 2 && Math.abs(blk.y - pending.y) <= 2) {
              pendingPosRef.current.delete(blk.id);
            } else {
              position = pending;
            }
          }
        }

        const existingPayload = existing?.data as SpatialNodePayload | undefined;
        const dataUnchanged =
          existing &&
          existingPayload?.block === blk &&
          existingPayload?.dimmed === dimmed;

        const data: SpatialNodePayload = dataUnchanged ? existingPayload : { block: blk, dimmed };
        const nType = blockNodeType(blk.blockType);
        const z = blk.blockType === "frame" ? -10 : blk.zIndex || 1;

        if (
          existing &&
          existing.type === nType &&
          existing.data === data &&
          existing.position.x === position.x &&
          existing.position.y === position.y &&
          existing.width === blk.width &&
          existing.height === blk.height
        ) {
          return existing;
        }

        return {
          ...(existing ?? { id: blk.id, type: nType }),
          id: blk.id,
          type: nType,
          position,
          width: blk.width,
          height: blk.height,
          style: { width: blk.width, height: blk.height },
          zIndex: z,
          data,
        };
      });

      const screenNodes: AnyCanvasNode[] = screens.map((scr) => {
        const existing = prevMap.get(scr.id);
        const highlighted = highlightedSet.has(scr.id);
        const dimmed = dimmedSet.has(scr.id);
        const openPinCount = openPinCountByScreen.get(scr.id) ?? 0;

        let position = { x: scr.x, y: scr.y };
        if (draggingIdsRef.current.has(scr.id) && existing) {
          position = existing.position;
        } else {
          const pending = pendingPosRef.current.get(scr.id);
          if (pending) {
            if (Math.abs(scr.x - pending.x) <= 2 && Math.abs(scr.y - pending.y) <= 2) {
              pendingPosRef.current.delete(scr.id);
            } else {
              position = pending;
            }
          }
        }

        const existingPayload = existing?.data as PhoneFlowNodePayload | undefined;
        const dataUnchanged =
          existing &&
          existing.type === "screenCard" &&
          existingPayload?.screen === scr &&
          existingPayload?.tokens === tokens &&
          existingPayload?.highlighted === highlighted &&
          existingPayload?.dimmed === dimmed &&
          existingPayload?.openPinCount === openPinCount;

        const data: PhoneFlowNodePayload = dataUnchanged
          ? existingPayload
          : {
              screen: scr,
              tokens,
              highlighted,
              dimmed,
              openPinCount,
            };

        if (
          existing &&
          existing.type === "screenCard" &&
          existing.data === data &&
          existing.position.x === position.x &&
          existing.position.y === position.y
        ) {
          return existing;
        }

        return {
          ...(existing ?? { id: scr.id, type: "screenCard" }),
          id: scr.id,
          type: "screenCard",
          position,
          zIndex: 2,
          data,
        };
      });

      return [...blockNodes, ...screenNodes];
    });
  }, [screens, canvasBlocks, tokens, highlightedSet, dimmedSet, openPinCountByScreen]);

  // Select newly created / duplicated / pasted nodes automatically
  useEffect(() => {
    if (!selectIdsRequest || selectIdsRequest.ids.length === 0) return;
    const idSet = new Set(selectIdsRequest.ids);
    setNodes((nds) => nds.map((n) => ({ ...n, selected: idSet.has(n.id) })));
    if (selectIdsRequest.ids.length === 1) {
      setFocusedNodeId(selectIdsRequest.ids[0]);
    }
  }, [selectIdsRequest]);

  // Refs for latest selection/callbacks inside global keyboard listener (zero listener churn)
  const nodesRef = useRef(nodes);
  nodesRef.current = nodes;
  const kbdCallbacksRef = useRef({
    onUndo,
    onRedo,
    onCommitCanvasMove,
    onBatchDelete,
    onDuplicateBlocks,
    onCopyBlocks,
    onPasteInternalBlocks,
  });
  kbdCallbacksRef.current = {
    onUndo,
    onRedo,
    onCommitCanvasMove,
    onBatchDelete,
    onDuplicateBlocks,
    onCopyBlocks,
    onPasteInternalBlocks,
  };

  // BoardMix / Figma Ergonomic Keyboard Engine:
  // Space-hold pan, Delete/Backspace, Ctrl+Z/Shift+Z, Ctrl+D, Ctrl+C, Ctrl+A, Arrow nudge, Enter edit, V/H/N/S/F/0/+/-
  useEffect(() => {
    const isEditableTarget = (target: EventTarget | null): boolean => {
      const el = target as HTMLElement | null;
      return Boolean(
        el &&
          (el.tagName === "INPUT" ||
            el.tagName === "TEXTAREA" ||
            el.tagName === "SELECT" ||
            el.isContentEditable)
      );
    };

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        if (lightboxImage) {
          setLightboxImage(null);
          return;
        }
        if (contextMenu) {
          setContextMenu(null);
          return;
        }
        setMoreMenuOpen(false);
        setScreenMenuOpen(false);
        setSearchOpen(false);
        if (!isEditableTarget(e.target)) {
          setFocusedNodeId(null);
          setNodes((nds) => nds.map((n) => (n.selected ? { ...n, selected: false } : n)));
        }
        return;
      }

      if (isEditableTarget(e.target)) return;

      const mod = e.metaKey || e.ctrlKey;
      const lower = e.key.toLowerCase();

      // Hold Space -> temporary Hand Pan mode (Figma / BoardMix muscle memory)
      if (e.code === "Space" && !mod && !e.altKey) {
        e.preventDefault();
        if (!e.repeat) setSpacePanning(true);
        return;
      }

      // Undo / Redo
      if (mod && lower === "z" && !e.altKey) {
        if (!canWrite) return;
        e.preventDefault();
        if (e.shiftKey) kbdCallbacksRef.current.onRedo?.();
        else kbdCallbacksRef.current.onUndo?.();
        return;
      }
      if (mod && lower === "y" && !e.altKey) {
        if (!canWrite) return;
        e.preventDefault();
        kbdCallbacksRef.current.onRedo?.();
        return;
      }

      // Select All (Ctrl/Cmd + A)
      if (mod && lower === "a") {
        e.preventDefault();
        setNodes((nds) =>
          nds.map((n) => ({ ...n, selected: n.type !== "block_frame" }))
        );
        return;
      }

      // Duplicate selected cards (Ctrl/Cmd + D)
      if (mod && lower === "d") {
        if (!canWrite) return;
        const selBlockIds = nodesRef.current
          .filter((n) => n.selected && n.type !== "screenCard")
          .map((n) => n.id);
        if (selBlockIds.length > 0) {
          e.preventDefault();
          kbdCallbacksRef.current.onDuplicateBlocks?.(selBlockIds);
        }
        return;
      }

      // Copy selected cards (Ctrl/Cmd + C) when no native text selection exists
      if (mod && lower === "c") {
        const nativeSel = window.getSelection?.()?.toString()?.trim();
        if (nativeSel) return;
        const selBlockIds = nodesRef.current
          .filter((n) => n.selected && n.type !== "screenCard")
          .map((n) => n.id);
        if (selBlockIds.length > 0) {
          e.preventDefault();
          kbdCallbacksRef.current.onCopyBlocks?.(selBlockIds);
          const marker = `__astmora_canvas_copy__:${selBlockIds.length}:${Date.now()}`;
          lastCopyMarkerRef.current = marker;
          void navigator.clipboard?.writeText(marker).catch(() => {});
        }
        return;
      }

      // Delete / Backspace selected cards or edges
      if ((e.key === "Delete" || e.key === "Backspace") && !mod && !e.altKey) {
        if (!canWrite) return;
        const selNodes = nodesRef.current.filter((n) => n.selected);
        if (selNodes.length === 0) return;
        e.preventDefault();
        const sIds = selNodes.filter((n) => n.type === "screenCard").map((n) => n.id);
        const bIds = selNodes.filter((n) => n.type !== "screenCard").map((n) => n.id);
        kbdCallbacksRef.current.onBatchDelete?.(sIds, bIds, []);
        return;
      }

      // Arrow keys -> smooth 8px (or Shift 24px) nudge
      if (
        (e.key === "ArrowUp" ||
          e.key === "ArrowDown" ||
          e.key === "ArrowLeft" ||
          e.key === "ArrowRight") &&
        !mod &&
        !e.altKey
      ) {
        if (!canWrite) return;
        const selNodes = nodesRef.current.filter((n) => n.selected);
        if (selNodes.length === 0) return;
        e.preventDefault();
        const step = e.shiftKey ? 24 : 8;
        const dx = e.key === "ArrowLeft" ? -step : e.key === "ArrowRight" ? step : 0;
        const dy = e.key === "ArrowUp" ? -step : e.key === "ArrowDown" ? step : 0;
        const selSet = new Set(selNodes.map((n) => n.id));

        setNodes((nds) =>
          nds.map((n) => {
            if (!selSet.has(n.id)) return n;
            const nx = Math.round(n.position.x + dx);
            const ny = Math.round(n.position.y + dy);
            pendingPosRef.current.set(n.id, { x: nx, y: ny });
            if (n.type === "screenCard") {
              pendingNudgeRef.current.screens.set(n.id, { id: n.id, x: nx, y: ny });
            } else {
              pendingNudgeRef.current.blocks.set(n.id, { id: n.id, x: nx, y: ny });
            }
            return { ...n, position: { x: nx, y: ny } };
          })
        );

        if (nudgeTimerRef.current) clearTimeout(nudgeTimerRef.current);
        nudgeTimerRef.current = setTimeout(() => {
          const sm = Array.from(pendingNudgeRef.current.screens.values());
          const bm = Array.from(pendingNudgeRef.current.blocks.values());
          pendingNudgeRef.current.screens.clear();
          pendingNudgeRef.current.blocks.clear();
          if (sm.length > 0 || bm.length > 0) {
            kbdCallbacksRef.current.onCommitCanvasMove?.(sm, bm, "微调卡片位置");
          }
        }, 320);
        return;
      }

      // Press Enter when a single editable spatial card is selected -> enter seamless inline edit
      if (e.key === "Enter" && !mod && !e.altKey && !e.shiftKey) {
        if (!canWrite) return;
        const selNodes = nodesRef.current.filter((n) => n.selected && n.type !== "screenCard");
        if (selNodes.length === 1) {
          e.preventDefault();
          window.dispatchEvent(new CustomEvent("astmora:edit-block", { detail: { id: selNodes[0].id } }));
        }
        return;
      }

      if (mod || e.altKey) return;

      // Single-key tool & creation shortcuts
      if (lower === "v") setToolMode("select");
      else if (lower === "h") setToolMode("hand");
      else if (lower === "n" && canWrite) {
        const meta = CANVAS_BLOCK_META.doc;
        onCreateBlockRef.current("doc", getViewportCenterFlowPos(meta.defaultWidth, meta.defaultHeight));
      } else if (lower === "s" && canWrite) {
        const meta = CANVAS_BLOCK_META.sticky;
        onCreateBlockRef.current("sticky", getViewportCenterFlowPos(meta.defaultWidth, meta.defaultHeight));
      } else if (lower === "f" && canWrite) {
        const meta = CANVAS_BLOCK_META.frame;
        onCreateBlockRef.current("frame", getViewportCenterFlowPos(meta.defaultWidth, meta.defaultHeight));
      } else if (e.key === "0") {
        void fitView({ padding: 0.22, maxZoom: 0.96, duration: 260 });
      } else if (e.key === "=" || e.key === "+") {
        void zoomIn({ duration: 180 });
      } else if (e.key === "-") {
        void zoomOut({ duration: 180 });
      }
    };

    const onKeyUp = (e: KeyboardEvent) => {
      if (e.code === "Space") setSpacePanning(false);
    };
    const onBlur = () => setSpacePanning(false);

    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("keyup", onKeyUp);
    window.addEventListener("blur", onBlur);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("keyup", onKeyUp);
      window.removeEventListener("blur", onBlur);
    };
  }, [lightboxImage, contextMenu, canWrite, fitView, zoomIn, zoomOut, getViewportCenterFlowPos]);

  // Global Smart Paste (Ctrl+V): internal copied cards OR external image / Excel table / Mermaid / Code / Markdown
  useEffect(() => {
    if (!canWrite) return;
    const onPaste = (e: ClipboardEvent) => {
      const target = e.target as HTMLElement | null;
      const inInput =
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT" ||
          target.isContentEditable);
      if (inInput) return;
      const cd = e.clipboardData;
      if (!cd) return;

      const text = cd.getData("text/plain")?.trim() || "";
      const hasImage = Array.from(cd.items || []).some((it) => it.type.startsWith("image/"));

      // If clipboard matches our internal canvas copy marker (or is empty), paste internal cloned cards!
      if (!hasImage && (!text || text === lastCopyMarkerRef.current)) {
        if (kbdCallbacksRef.current.onPasteInternalBlocks) {
          e.preventDefault();
          void kbdCallbacksRef.current.onPasteInternalBlocks();
          return;
        }
      }

      // Check clipboard image first
      for (const item of Array.from(cd.items || [])) {
        if (item.type.startsWith("image/")) {
          const file = item.getAsFile();
          if (!file || file.size > 10 * 1024 * 1024) continue;
          e.preventDefault();
          const reader = new FileReader();
          reader.onload = () => {
            if (typeof reader.result !== "string") return;
            const dataUrl = reader.result;
            const probe = new Image();
            probe.onload = () => {
              const ratio = probe.naturalHeight > 0 ? probe.naturalWidth / probe.naturalHeight : 4 / 3;
              const width = Math.min(480, Math.max(240, probe.naturalWidth || 400));
              const height = Math.min(520, Math.max(180, Math.round(width / Math.max(0.4, Math.min(2.6, ratio))) + 40));
              const pos = getViewportCenterFlowPos(width, height);
              onCreateBlockRef.current("image", pos, {
                title: file.name ? file.name.replace(/\.[^.]+$/, "") : "粘贴的截图",
                width,
                height,
                imageDataUrl: dataUrl,
              });
              notifyToast("已将剪贴板图片粘贴为画布图片卡", "success");
            };
            probe.onerror = () => {
              const pos = getViewportCenterFlowPos(400, 300);
              onCreateBlockRef.current("image", pos, {
                title: "粘贴的截图",
                imageDataUrl: dataUrl,
              });
            };
            probe.src = dataUrl;
          };
          reader.readAsDataURL(file);
          return;
        }
      }

      if (!text) return;
      e.preventDefault();
      const draft = parseClipboardIntoBlockDraft(text);
      const meta = CANVAS_BLOCK_META[draft.blockType];
      const pos = getViewportCenterFlowPos(meta.defaultWidth, meta.defaultHeight);
      onCreateBlockRef.current(draft.blockType, pos, {
        title: draft.title,
        content: draft.content,
        data: draft.data,
      });
      notifyToast(`已智能识别为「${meta.label}」并粘贴到画布`, "success");
    };
    window.addEventListener("paste", onPaste);
    return () => window.removeEventListener("paste", onPaste);
  }, [canWrite, getViewportCenterFlowPos]);

  // Fit viewport cleanly once nodes load or when switching epics or board files
  const epicFitKey = useMemo(() => {
    const first = screens[0] ?? canvasBlocks[0];
    if (!first) return activeBoardId ? `empty:${activeBoardId}` : "";
    return `${first.projectId}:${first.epicId}:${activeBoardId || "board-main"}`;
  }, [screens, canvasBlocks, activeBoardId]);

  useEffect(() => {
    if (!epicFitKey || !nodesInitialized || fittedKeyRef.current === epicFitKey) return;
    const allContentNodes = [
      ...canvasBlocks.map((b) => ({ id: b.id })),
      ...screens.map((s) => ({ id: s.id })),
    ];
    const focusNodes = allContentNodes.slice(0, 10);
    // Wait until the new board's nodes are actually mounted in ReactFlow state before fitting!
    if (focusNodes.length > 0) {
      const focusIdSet = new Set(focusNodes.map((n) => n.id));
      const mounted = nodes.some((n) => focusIdSet.has(n.id));
      if (!mounted) return;
    }
    const timer = setTimeout(() => {
      fittedKeyRef.current = epicFitKey;
      void fitView({
        nodes: focusNodes.length > 0 ? focusNodes : undefined,
        padding: 0.22,
        minZoom: 0.42,
        maxZoom: 0.94,
        duration: 240,
      });
    }, 80);
    return () => clearTimeout(timer);
  }, [epicFitKey, nodesInitialized, nodes, fitView, screens, canvasBlocks]);

  useEffect(() => {
    if (!focusRequest || focusRequest.screenIds.length === 0) return;
    void fitView({
      nodes: focusRequest.screenIds.map((id) => ({ id })),
      padding: 0.28,
      minZoom: 0.45,
      maxZoom: 1.0,
      duration: 360,
    });
  }, [focusRequest, fitView]);

  const theme = useWorkbenchStore((s) => s.theme);
  const embedMode = useWorkbenchStore((s) => s.embedMode);
  const isDark = theme === "dark";

  const screenIdSet = useMemo(() => new Set(screens.map((s) => s.id)), [screens]);

  const rfEdges: Edge[] = useMemo(
    () =>
      edges.map((e) => {
        const isScreenFlow = screenIdSet.has(e.source) && screenIdSet.has(e.target);
        const connectedToFocus =
          focusedNodeId !== null && (e.source === focusedNodeId || e.target === focusedNodeId);
        const dimmedEdge = focusedNodeId !== null && !connectedToFocus;
        const hi = connectedToFocus || highlightedSet.has(e.source) || highlightedSet.has(e.target);
        const showLabel = isScreenFlow || connectedToFocus || hi;
        const baseOpacity = isScreenFlow ? 0.9 : 0.22;
        return {
          id: e.id,
          source: e.source,
          target: e.target,
          type: isScreenFlow ? "smoothstep" : "default",
          animated: connectedToFocus,
          label: showLabel ? e.label : undefined,
          labelStyle: {
            fill: isDark ? "#f3f4f6" : "#1a1a1e",
            fontSize: 11,
            fontWeight: 600,
            cursor: "pointer",
            opacity: dimmedEdge ? 0.2 : 1,
          },
          labelBgStyle: {
            fill: isDark ? "#161922" : "#ffffff",
            fillOpacity: dimmedEdge ? 0.35 : 0.94,
            stroke: isDark ? "#323846" : "#d7d8df",
          },
          labelBgPadding: [6, 3],
          labelBgBorderRadius: 6,
          style: {
            stroke: hi ? (isDark ? "#2db473" : "#20744a") : isDark ? "#5b6475" : "#8b92a1",
            strokeWidth: connectedToFocus ? 2.4 : isScreenFlow ? 1.8 : 1.25,
            strokeDasharray: isScreenFlow ? undefined : "5 5",
            opacity: dimmedEdge ? 0.1 : hi ? 0.95 : baseOpacity,
            cursor: "pointer",
          },
          markerEnd: {
            type: MarkerType.ArrowClosed,
            width: isScreenFlow ? 16 : 12,
            height: isScreenFlow ? 16 : 12,
            color: hi ? (isDark ? "#2db473" : "#20744a") : isDark ? "#5b6475" : "#8b92a1",
          },
        };
      }),
    [edges, highlightedSet, isDark, focusedNodeId, screenIdSet]
  );

  const handleNodesChange = useCallback((changes: NodeChange<AnyCanvasNode>[]) => {
    setNodes((nds) => applyNodeChanges(changes, nds));
  }, []);

  const handleNodeDragStart = useCallback<OnNodeDrag<AnyCanvasNode>>(
    (_ev, node, draggedNodes) => {
      draggingIdsRef.current.add(node.id);
      for (const dn of draggedNodes ?? []) draggingIdsRef.current.add(dn.id);

      // BoardMix-style Frame Carries Children: capture all enclosed nodes when dragging a Frame
      if (node.type === "block_frame") {
        const fw = Number(node.width ?? (node.style as { width?: number } | undefined)?.width ?? 600);
        const fh = Number(node.height ?? (node.style as { height?: number } | undefined)?.height ?? 400);
        const fx = node.position.x;
        const fy = node.position.y;
        const carried: { id: string; isScreen: boolean; startX: number; startY: number }[] = [];
        setNodes((cur) => {
          for (const n of cur) {
            if (n.id === node.id || n.type === "block_frame") continue;
            const nw =
              n.type === "screenCard"
                ? getScreenCardMetrics((n.data as PhoneFlowNodePayload).screen.viewport).cardWidth
                : Number(n.width ?? 360);
            const nh =
              n.type === "screenCard"
                ? getScreenCardMetrics((n.data as PhoneFlowNodePayload).screen.viewport).estimatedHeight
                : Number(n.height ?? 240);
            const cx = n.position.x + nw / 2;
            const cy = n.position.y + nh / 2;
            if (cx >= fx && cx <= fx + fw && cy >= fy && cy <= fy + fh) {
              carried.push({
                id: n.id,
                isScreen: n.type === "screenCard",
                startX: n.position.x,
                startY: n.position.y,
              });
              draggingIdsRef.current.add(n.id);
            }
          }
          return cur;
        });
        frameCarryRef.current = { frameId: node.id, startX: fx, startY: fy, children: carried };
      } else {
        frameCarryRef.current = null;
      }
    },
    []
  );

  const handleNodeDrag = useCallback<OnNodeDrag<AnyCanvasNode>>((ev, node, draggedNodes) => {
    const carry = frameCarryRef.current;
    if (carry && carry.frameId === node.id && carry.children.length > 0) {
      const dx = node.position.x - carry.startX;
      const dy = node.position.y - carry.startY;
      const childMap = new Map(carry.children.map((c) => [c.id, c]));
      setNodes((nds) =>
        nds.map((n) => {
          const c = childMap.get(n.id);
          if (!c) return n;
          return { ...n, position: { x: c.startX + dx, y: c.startY + dy } };
        })
      );
      return;
    }

    // Magnetic Alignment Guides (hold Alt to temporarily disable snapping)
    const isSingle = (!draggedNodes || draggedNodes.length <= 1) && node.type !== "block_frame";
    const altBypass = "altKey" in ev && Boolean(ev.altKey);
    if (!isSingle || altBypass) {
      setSnapGuides((prev) => (prev.length > 0 ? [] : prev));
      return;
    }

    const measureBox = (n: AnyCanvasNode): RectBox => {
      if (n.type === "screenCard") {
        const m = getScreenCardMetrics((n.data as PhoneFlowNodePayload).screen.viewport);
        return {
          id: n.id,
          x: n.position.x,
          y: n.position.y,
          width: m.cardWidth,
          height: m.estimatedHeight,
        };
      }
      return {
        id: n.id,
        x: n.position.x,
        y: n.position.y,
        width: Number(n.measured?.width ?? n.width ?? 360),
        height: Number(n.measured?.height ?? n.height ?? 240),
      };
    };

    const draggedBox = measureBox(node);
    const siblings = nodesRef.current
      .filter((n) => n.id !== node.id && n.type !== "block_frame" && !draggingIdsRef.current.has(n.id))
      .map(measureBox);
    const { snappedX, snappedY, guides } = computeSnapGuides(draggedBox, siblings, 7);
    setSnapGuides(guides);
    if (snappedX !== Math.round(node.position.x) || snappedY !== Math.round(node.position.y)) {
      setNodes((nds) =>
        nds.map((n) => (n.id === node.id ? { ...n, position: { x: snappedX, y: snappedY } } : n))
      );
    }
  }, []);

  const handleNodeDragStop = useCallback<OnNodeDrag<AnyCanvasNode>>(
    (_ev, node, draggedNodes) => {
      setSnapGuides([]);
      const movedList = draggedNodes && draggedNodes.length > 0 ? draggedNodes : [node];
      const screenMovesMap = new Map<string, { id: string; x: number; y: number }>();
      const blockMovesMap = new Map<string, { id: string; x: number; y: number }>();

      for (const dn of movedList) {
        draggingIdsRef.current.delete(dn.id);
        const live = nodesRef.current.find((n) => n.id === dn.id) ?? dn;
        const nx = Math.round(live.position.x);
        const ny = Math.round(live.position.y);
        pendingPosRef.current.set(dn.id, { x: nx, y: ny });
        if (dn.type === "screenCard") {
          screenMovesMap.set(dn.id, { id: dn.id, x: nx, y: ny });
        } else {
          blockMovesMap.set(dn.id, { id: dn.id, x: nx, y: ny });
        }
      }

      const carry = frameCarryRef.current;
      frameCarryRef.current = null;
      if (carry && carry.frameId === node.id && carry.children.length > 0) {
        const dx = node.position.x - carry.startX;
        const dy = node.position.y - carry.startY;
        for (const c of carry.children) {
          draggingIdsRef.current.delete(c.id);
          const nx = Math.round(c.startX + dx);
          const ny = Math.round(c.startY + dy);
          pendingPosRef.current.set(c.id, { x: nx, y: ny });
          if (c.isScreen) {
            screenMovesMap.set(c.id, { id: c.id, x: nx, y: ny });
          } else {
            blockMovesMap.set(c.id, { id: c.id, x: nx, y: ny });
          }
        }
      }

      const screenMoves = Array.from(screenMovesMap.values());
      const blockMoves = Array.from(blockMovesMap.values());

      if (kbdCallbacksRef.current.onCommitCanvasMove) {
        kbdCallbacksRef.current.onCommitCanvasMove(
          screenMoves,
          blockMoves,
          carry ? "移动分区及内部卡片" : "移动卡片"
        );
        return;
      }

      if (screenMoves.length === 1) {
        onMoveScreenRef.current(screenMoves[0].id, screenMoves[0].x, screenMoves[0].y);
      } else if (screenMoves.length > 1) {
        if (onMoveScreensBatchRef.current) {
          onMoveScreensBatchRef.current(screenMoves);
        } else {
          for (const sm of screenMoves) onMoveScreenRef.current(sm.id, sm.x, sm.y);
        }
      }

      if (blockMoves.length > 0) {
        spatialRef.current.onUpdateBlockLayout(blockMoves);
      }
    },
    []
  );

  const handleImageBlockFileChange = (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    if (!file) return;
    if (file.size > 10 * 1024 * 1024) {
      notifyToast("图片不能超过 10MB", "warning");
      e.target.value = "";
      return;
    }
    const reader = new FileReader();
    reader.onload = () => {
      if (typeof reader.result !== "string") return;
      const dataUrl = reader.result;
      const cleanName = file.name.replace(/\.[^.]+$/, "");
      const probe = new Image();
      probe.onload = () => {
        const ratio = probe.naturalHeight > 0 ? probe.naturalWidth / probe.naturalHeight : 4 / 3;
        const width = Math.min(500, Math.max(260, probe.naturalWidth || 420));
        const height = Math.min(540, Math.max(180, Math.round(width / Math.max(0.4, Math.min(2.6, ratio))) + 40));
        const pos = getViewportCenterFlowPos(width, height);
        onCreateBlock("image", pos, { title: cleanName, width, height, imageDataUrl: dataUrl });
      };
      probe.onerror = () => {
        const pos = getViewportCenterFlowPos(420, 300);
        onCreateBlock("image", pos, { title: cleanName, imageDataUrl: dataUrl });
      };
      probe.src = dataUrl;
    };
    reader.readAsDataURL(file);
    e.target.value = "";
  };

  const selectedScreens = useMemo(() => {
    const ids = new Set(nodes.filter((n) => n.selected && n.type === "screenCard").map((n) => n.id));
    return screens.filter((s) => ids.has(s.id));
  }, [nodes, screens]);

  const selectedBlocks = useMemo(() => {
    const ids = new Set(nodes.filter((n) => n.selected && n.type !== "screenCard").map((n) => n.id));
    return canvasBlocks.filter((b) => ids.has(b.id));
  }, [nodes, canvasBlocks]);

  const selectedTotal = selectedScreens.length + selectedBlocks.length;

  const getSelectedBoxes = useCallback((): { boxes: RectBox[]; screenIdSet: Set<string> } => {
    const sIds = new Set<string>();
    const boxes: RectBox[] = [];
    for (const n of nodesRef.current) {
      if (!n.selected || n.type === "block_frame") continue;
      if (n.type === "screenCard") {
        sIds.add(n.id);
        const m = getScreenCardMetrics((n.data as PhoneFlowNodePayload).screen.viewport);
        boxes.push({ id: n.id, x: n.position.x, y: n.position.y, width: m.cardWidth, height: m.estimatedHeight });
      } else {
        boxes.push({
          id: n.id,
          x: n.position.x,
          y: n.position.y,
          width: Number(n.measured?.width ?? n.width ?? 360),
          height: Number(n.measured?.height ?? n.height ?? 240),
        });
      }
    }
    return { boxes, screenIdSet: sIds };
  }, []);

  const applySelectionPositions = useCallback(
    (nextPos: { id: string; x: number; y: number }[], screenIdSet: Set<string>, label: string) => {
      if (nextPos.length === 0) return;
      const map = new Map(nextPos.map((p) => [p.id, p]));
      setNodes((nds) =>
        nds.map((n) => {
          const p = map.get(n.id);
          if (!p) return n;
          pendingPosRef.current.set(n.id, { x: p.x, y: p.y });
          return { ...n, position: { x: p.x, y: p.y } };
        })
      );
      const sMoves = nextPos.filter((p) => screenIdSet.has(p.id));
      const bMoves = nextPos.filter((p) => !screenIdSet.has(p.id));
      kbdCallbacksRef.current.onCommitCanvasMove?.(sMoves, bMoves, label);
    },
    []
  );

  const handleAlignSelected = (mode: AlignMode) => {
    const { boxes, screenIdSet } = getSelectedBoxes();
    if (boxes.length < 2) return;
    const labels: Record<AlignMode, string> = {
      left: "左对齐",
      centerX: "水平居中对齐",
      right: "右对齐",
      top: "顶对齐",
      centerY: "垂直居中对齐",
      bottom: "底对齐",
    };
    applySelectionPositions(alignBoxes(boxes, mode), screenIdSet, labels[mode]);
  };

  const handleDistributeSelected = (axis: DistributeAxis) => {
    const { boxes, screenIdSet } = getSelectedBoxes();
    if (boxes.length < 3) return;
    applySelectionPositions(
      distributeBoxes(boxes, axis, 36),
      screenIdSet,
      axis === "horizontal" ? "水平等距分布" : "垂直等距分布"
    );
  };

  const handleGroupSelectedIntoFrame = () => {
    const { boxes } = getSelectedBoxes();
    const bounds = computeGroupFrameBounds(boxes);
    if (!bounds) return;
    onCreateBlockRef.current("frame", { x: bounds.x, y: bounds.y }, {
      title: `分组分区 (${boxes.length} 项)`,
      width: bounds.width,
      height: bounds.height,
      color: "emerald",
    });
    notifyToast(`已将 ${boxes.length} 张卡片打组到新 Frame 分区`, "success");
  };

  const submitSelectionAi = (instruction: string) => {
    const clean = instruction.trim();
    if (!clean || selectedTotal === 0) return;
    onDispatchSelectionAi(selectedScreens, selectedBlocks, clean);
    setSelectionAiPrompt("");
  };

  const handleConnect = useCallback(
    (conn: Connection) => {
      if (!canWrite) return;
      if (!conn.source || !conn.target || conn.source === conn.target) return;
      setPendingConn({ source: conn.source, target: conn.target });
      setPendingConnLabel("点击跳转");
    },
    [canWrite]
  );

  const handleFileChange = (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    if (!file) return;
    if (file.size > 10 * 1024 * 1024) {
      e.target.value = "";
      return;
    }
    const reader = new FileReader();
    reader.onload = () => {
      if (typeof reader.result === "string") {
        const dataUrl = reader.result;
        const cleanName = file.name.replace(/\.[^.]+$/, "");
        const probe = new Image();
        probe.onload = () => {
          const vp: "mobile" | "desktop" =
            probe.naturalWidth > probe.naturalHeight * 1.15 ? "desktop" : "mobile";
          onUploadImageScreen(cleanName, dataUrl, vp);
        };
        probe.onerror = () => {
          onUploadImageScreen(cleanName, dataUrl, "mobile");
        };
        probe.src = dataUrl;
      }
    };
    reader.readAsDataURL(file);
    e.target.value = "";
  };

  const menuBtnCls =
    "flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-[12px] text-[var(--text)] hover:bg-[var(--surface-subtle)] transition-colors";

  return (
    <CanvasActionsContext.Provider value={stableActions}>
      <SpatialBlockActionsContext.Provider value={stableSpatialActions}>
      <div
        ref={containerRef}
        className={`w-full h-full bg-[var(--canvas-bg)] relative select-none ${
          spacePanning ? "cursor-grab active:cursor-grabbing" : ""
        }`}
        onPointerDownCapture={(e) => {
          if (e.button === 2) {
            rightDragOriginRef.current = { x: e.clientX, y: e.clientY };
            suppressNextContextMenuRef.current = false;
          }
        }}
        onPointerUpCapture={(e) => {
          if (e.button === 2 && rightDragOriginRef.current) {
            const origin = rightDragOriginRef.current;
            const dist = Math.hypot(e.clientX - origin.x, e.clientY - origin.y);
            rightDragOriginRef.current = null;
            if (dist > 5) {
              suppressNextContextMenuRef.current = true;
              setContextMenu(null);
            } else {
              const target = e.target as HTMLElement | null;
              if (
                target &&
                target.closest(".react-flow__renderer") &&
                !target.closest(".react-flow__node-screenCard, input, textarea, [role='menu']")
              ) {
                setContextMenu({ kind: "pane", x: e.clientX, y: e.clientY });
              }
            }
          }
        }}
        onDragOver={(e) => {
          if (!canWrite || !onDropFiles) return;
          if (!Array.from(e.dataTransfer?.types || []).includes("Files")) return;
          e.preventDefault();
          e.dataTransfer.dropEffect = "copy";
          if (!fileDragActive) setFileDragActive(true);
        }}
        onDragLeave={(e) => {
          if (e.currentTarget.contains(e.relatedTarget as globalThis.Node | null)) return;
          setFileDragActive(false);
        }}
        onDrop={(e) => {
          if (!canWrite || !onDropFiles) return;
          setFileDragActive(false);
          const files = Array.from(e.dataTransfer?.files || []);
          if (files.length === 0) return;
          e.preventDefault();
          const pt = screenToFlowPosition({ x: e.clientX, y: e.clientY });
          onDropFiles(files, { x: Math.round(pt.x - 160), y: Math.round(pt.y - 100) });
        }}
        onDoubleClick={(e) => {
          if (!canWrite) return;
          const el = e.target as HTMLElement | null;
          if (!el) return;
          // Ignore clicks on nodes, edges, controls, minimap, or overlay toolbars
          if (
            !el.closest(".react-flow__renderer") ||
            el.closest(
              ".react-flow__node, .react-flow__edge, .react-flow__controls, .react-flow__minimap, button, input, textarea"
            )
          ) {
            return;
          }
          const pt = screenToFlowPosition({ x: e.clientX, y: e.clientY });
          onCreateBlock("doc", { x: Math.round(pt.x - 190), y: Math.round(pt.y - 120) });
        }}
        onContextMenu={(e) => {
          e.preventDefault();
        }}
      >
        <ReactFlow
          colorMode={isDark ? "dark" : "light"}
          nodes={nodes}
          edges={rfEdges}
          nodeTypes={NODE_TYPES}
          onlyRenderVisibleElements={nodes.length > 60}
          elevateNodesOnSelect={false}
          zoomOnDoubleClick={false}
          deleteKeyCode={null}
          panOnDrag={effectiveHandMode ? true : [1, 2]}
          selectionOnDrag={!effectiveHandMode}
          selectionMode={SelectionMode.Partial}
          selectionKeyCode={effectiveHandMode ? "Shift" : null}
          multiSelectionKeyCode={["Meta", "Control", "Shift"]}
          onNodesChange={handleNodesChange}
          onNodeClick={(_ev, node) => {
            setFocusedNodeId(node.id);
            setMoreMenuOpen(false);
            setScreenMenuOpen(false);
          }}
          onPaneClick={() => {
            setFocusedNodeId(null);
            setMoreMenuOpen(false);
            setScreenMenuOpen(false);
          }}
          onNodeDragStart={handleNodeDragStart}
          onNodeDrag={handleNodeDrag}
          onNodeDragStop={handleNodeDragStop}
          onConnect={handleConnect}
          onEdgeClick={(_ev, edge) => {
            const found = edges.find((item) => item.id === edge.id);
            if (found) {
              setEditingEdge(found);
              setEdgeLabelDraft(found.label);
            }
          }}
          minZoom={0.18}
          maxZoom={1.8}
        >
          <Background
            variant={BackgroundVariant.Dots}
            gap={22}
            size={1.1}
            color={isDark ? "#262c38" : "#d5dae2"}
          />
          <SnapGuidesLayer guides={snapGuides} />
          <CanvasZoomHud />
          {!embedMode && (
            <MiniMap
              className="hidden xl:block"
              position="bottom-right"
              pannable
              zoomable
              nodeStrokeWidth={2}
              bgColor={isDark ? "#141821" : "#f8fafc"}
              nodeColor={(n) =>
                highlightedSet.has(n.id)
                  ? isDark
                    ? "#2db473"
                    : "#1f7a4c"
                  : isDark
                    ? "#5b6578"
                    : "#94a3b8"
              }
              nodeStrokeColor={(n) =>
                highlightedSet.has(n.id)
                  ? "#34c77b"
                  : isDark
                    ? "#8b95a7"
                    : "#64748b"
              }
              maskColor={isDark ? "rgba(7, 9, 13, 0.55)" : "rgba(241, 245, 249, 0.55)"}
            />
          )}
        </ReactFlow>

        {/* OS Drag-and-Drop File Overlay */}
        {fileDragActive && (
          <div className="pointer-events-none absolute inset-4 z-40 rounded-3xl border-2 border-dashed border-[var(--accent)] bg-[var(--accent-soft)]/70 backdrop-blur-[2px] flex flex-col items-center justify-center gap-2 text-[var(--accent)]">
            <Upload className="w-8 h-8" />
            <div className="text-[14px] font-semibold">松手即插入到当前画布位置</div>
            <div className="text-[12px] opacity-85">支持图片 (.png/.jpg/.webp)、Markdown (.md)、表格 (.csv/.tsv)、代码与 .canvas 文件</div>
          </div>
        )}

        {/* Hidden file inputs */}
        <input
          ref={fileInputRef}
          type="file"
          accept="image/png,image/jpeg,image/webp"
          onChange={handleFileChange}
          className="hidden"
        />
        <input
          ref={imageBlockInputRef}
          type="file"
          accept="image/png,image/jpeg,image/webp,image/gif"
          onChange={handleImageBlockFileChange}
          className="hidden"
        />
        <input
          ref={jsonCanvasImportRef}
          type="file"
          accept=".canvas,.json,application/json"
          onChange={(e) => {
            const f = e.target.files?.[0];
            if (f && onImportJsonCanvasFile) onImportJsonCanvasFile(f);
            e.target.value = "";
          }}
          className="hidden"
        />

        {/* Minimal Floating Top Corner Pills (BoardMix / AFFiNE Grade) */}
        <div
          onContextMenu={(e) => e.preventDefault()}
          className="absolute top-3 left-3 right-3 z-20 flex items-start justify-between gap-2 pointer-events-none"
        >
          {/* Top-Left: File Tree Toggle + Active Board Name + Mode Switcher + Search */}
          <div className="pointer-events-auto flex items-center gap-1.5">
            {onToggleBoardTree && (
              <button
                type="button"
                onClick={onToggleBoardTree}
                title={boardTreeOpen ? "收起画布文件目录" : "展开画布文件目录"}
                className={`h-8 px-2.5 rounded-xl border backdrop-blur-md shadow-[0_6px_20px_-8px_rgba(0,0,0,0.22)] flex items-center gap-1.5 text-[12px] transition whitespace-nowrap ${
                  boardTreeOpen
                    ? "border-[var(--accent)]/40 bg-[var(--accent-soft)] text-[var(--accent)] font-semibold"
                    : "border-[var(--line-strong)] bg-[var(--card)]/95 text-[var(--text)] hover:border-[var(--accent)]"
                }`}
              >
                <FolderTree className="w-3.5 h-3.5 shrink-0" />
                {activeBoardName && (
                  <span className="max-w-[130px] truncate">{activeBoardName}</span>
                )}
              </button>
            )}

            <div className="inline-flex items-center rounded-xl border border-[var(--line-strong)] bg-[var(--card)]/95 backdrop-blur-md p-0.5 shadow-[0_6px_20px_-8px_rgba(0,0,0,0.28)] text-[12px] whitespace-nowrap">
              <button
                type="button"
                className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg bg-[var(--accent-soft)] text-[var(--accent)] font-semibold whitespace-nowrap"
              >
                <Layers className="w-3.5 h-3.5 shrink-0" />
                <span>画布</span>
              </button>
              {onSwitchToDoc && (
                <button
                  type="button"
                  onClick={onSwitchToDoc}
                  className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-[var(--muted)] hover:text-[var(--text)] transition whitespace-nowrap"
                >
                  <BookOpen className="w-3.5 h-3.5 shrink-0" />
                  <span>文档</span>
                  {prdBlocks.length > 0 && (
                    <span className="text-[10.5px] opacity-70 tabular-nums">{prdBlocks.length}</span>
                  )}
                </button>
              )}
            </div>

            <div className="relative">
              <button
                type="button"
                onClick={() => setSearchOpen((v) => !v)}
                title="筛选画布卡片"
                className={`h-8 px-2.5 rounded-xl border backdrop-blur-md shadow-[0_6px_20px_-8px_rgba(0,0,0,0.22)] flex items-center gap-1.5 text-[12px] transition whitespace-nowrap ${
                  searchOpen || canvasSearch || canvasFilter !== "all"
                    ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--accent)] font-medium"
                    : "border-[var(--line-strong)] bg-[var(--card)]/95 text-[var(--muted)] hover:text-[var(--text)]"
                }`}
              >
                <Search className="w-3.5 h-3.5 shrink-0" />
                {(canvasSearch || canvasFilter !== "all") && (
                  <span className="text-[11px]">筛选中</span>
                )}
              </button>

              {searchOpen && (
                <div className="absolute top-10 left-0 w-72 rounded-xl border border-[var(--line-strong)] bg-[var(--card)]/98 backdrop-blur-md shadow-2xl p-2.5 space-y-2 text-xs">
                  <div className="flex items-center gap-1.5 px-2 h-8 rounded-lg border border-[var(--line)] bg-[var(--surface-subtle)]">
                    <Search className="w-3.5 h-3.5 text-[var(--muted)] shrink-0" />
                    <input
                      autoFocus
                      value={canvasSearch}
                      onChange={(e) => setCanvasSearch(e.target.value)}
                      placeholder="按标题、路由或正文筛选..."
                      className="flex-1 bg-transparent outline-none text-[12px] text-[var(--text)]"
                    />
                    {canvasSearch && (
                      <button type="button" onClick={() => setCanvasSearch("")} className="text-[var(--muted)] hover:text-[var(--text)]">
                        <X className="w-3 h-3" />
                      </button>
                    )}
                  </div>
                  <div className="flex items-center gap-1 text-[11px]">
                    {(
                      [
                        ["all", "全部"],
                        ["stale", "待同步"],
                        ["unlinked", "未绑 PRD"],
                      ] as const
                    ).map(([fid, flabel]) => (
                      <button
                        key={fid}
                        type="button"
                        onClick={() => setCanvasFilter(fid)}
                        className={`flex-1 py-1 rounded-lg transition ${
                          canvasFilter === fid
                            ? "bg-[var(--accent-soft)] text-[var(--accent)] font-semibold"
                            : "bg-[var(--surface-subtle)] text-[var(--muted)] hover:text-[var(--text)]"
                        }`}
                      >
                        {flabel}
                      </button>
                    ))}
                  </div>
                </div>
              )}
            </div>
          </div>

          {/* Top-Right: Compact Action Pill (Undo/Redo + Present + Organize + AI) */}
          <div className="pointer-events-auto relative flex items-center gap-1 bg-[var(--card)]/95 backdrop-blur-md border border-[var(--line-strong)] rounded-xl p-1 shadow-[0_6px_20px_-8px_rgba(0,0,0,0.28)] text-[12px] whitespace-nowrap">
            {canWrite && onUndo && onRedo && (
              <div className="flex items-center gap-0.5 pr-1 mr-0.5 border-r border-[var(--line)]">
                <button
                  type="button"
                  disabled={!canUndo}
                  onClick={onUndo}
                  title={undoLabel ? `撤销：${undoLabel} (Ctrl+Z)` : "撤销 (Ctrl+Z)"}
                  className="p-1.5 rounded-lg text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--surface-subtle)] disabled:opacity-30 disabled:pointer-events-none transition"
                >
                  <Undo2 className="w-3.5 h-3.5" />
                </button>
                <button
                  type="button"
                  disabled={!canRedo}
                  onClick={onRedo}
                  title={redoLabel ? `重做：${redoLabel} (Ctrl+Shift+Z)` : "重做 (Ctrl+Shift+Z)"}
                  className="p-1.5 rounded-lg text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--surface-subtle)] disabled:opacity-30 disabled:pointer-events-none transition"
                >
                  <Redo2 className="w-3.5 h-3.5" />
                </button>
              </div>
            )}
            {screens.length > 0 && (
              <button
                type="button"
                onClick={() =>
                  onStartPresentMode ? onStartPresentMode() : onOpenInspector(screens[0].id, "interact")
                }
                title="沉浸式热点原型演示"
                className="px-2.5 py-1 rounded-lg hover:bg-[var(--surface-subtle)] text-[var(--text)] font-medium flex items-center gap-1 transition whitespace-nowrap"
              >
                <Play className="w-3.5 h-3.5 text-[var(--accent)] shrink-0" />
                <span className="hidden sm:inline">演示</span>
              </button>
            )}
            {canWrite && (
              <button
                type="button"
                onClick={() => {
                  onAutoLayout();
                  setTimeout(() => void fitView({ padding: 0.22, minZoom: 0.35, maxZoom: 0.95, duration: 320 }), 140);
                }}
                title="自动整理全部原型屏、PRD 卡片与分区为宽屏布局"
                className="px-2.5 py-1 rounded-lg hover:bg-[var(--surface-subtle)] text-[var(--text)] font-medium flex items-center gap-1 transition whitespace-nowrap"
              >
                <LayoutGrid className="w-3.5 h-3.5 text-[var(--muted)] shrink-0" />
                <span className="hidden sm:inline">整理</span>
              </button>
            )}

            <button
              type="button"
              onClick={() => setMoreMenuOpen((v) => !v)}
              title="更多操作（主题 / 铺入 PRD / 导出 .md / 居中）"
              className={`px-2 py-1 rounded-lg transition flex items-center gap-1 ${
                moreMenuOpen
                  ? "bg-[var(--surface-subtle)] text-[var(--text)]"
                  : "text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--surface-subtle)]"
              }`}
            >
              <MoreHorizontal className="w-4 h-4" />
            </button>

            {onAiCoCreate && (
              <button
                type="button"
                onClick={onAiCoCreate}
                className="px-2.5 py-1 rounded-lg bg-[var(--accent)] text-white hover:opacity-90 font-medium flex items-center gap-1 transition whitespace-nowrap"
              >
                <Sparkles className="w-3.5 h-3.5 shrink-0" />
                <span>AI 共创</span>
              </button>
            )}

            {moreMenuOpen && (
              <div className="absolute top-11 right-0 w-52 rounded-xl border border-[var(--line-strong)] bg-[var(--card)]/98 backdrop-blur-md shadow-2xl p-1.5 space-y-0.5 text-[12px] z-30">
                {canWrite && onSyncPrdsToCanvas && unplacedPrdCount > 0 && (
                  <button
                    type="button"
                    onClick={() => {
                      setMoreMenuOpen(false);
                      onSyncPrdsToCanvas();
                    }}
                    className={menuBtnCls}
                  >
                    <Layers className="w-3.5 h-3.5 text-[var(--accent)]" />
                    <span>铺入 {unplacedPrdCount} 条 PRD</span>
                  </button>
                )}
                {onToggleTokensDrawer && (
                  <button
                    type="button"
                    onClick={() => {
                      setMoreMenuOpen(false);
                      onToggleTokensDrawer();
                    }}
                    className={menuBtnCls}
                  >
                    <Palette className="w-3.5 h-3.5 text-[var(--accent)]" />
                    <span>{tokensDrawerOpen ? "关闭主题 Tokens" : "主题 Design Tokens"}</span>
                  </button>
                )}
                <button
                  type="button"
                  onClick={() => {
                    setMoreMenuOpen(false);
                    void fitView({
                      nodes: screens.length > 0 ? screens.map((s) => ({ id: s.id })) : undefined,
                      padding: 0.22,
                      minZoom: 0.38,
                      maxZoom: 1,
                      duration: 300,
                    });
                  }}
                  className={menuBtnCls}
                >
                  <Crosshair className="w-3.5 h-3.5 text-[var(--muted)]" />
                  <span>聚焦原型屏区域</span>
                </button>
                <button
                  type="button"
                  onClick={() => {
                    setMoreMenuOpen(false);
                    void fitView({ padding: 0.22, maxZoom: 1, duration: 300 });
                  }}
                  className={menuBtnCls}
                >
                  <Scan className="w-3.5 h-3.5 text-[var(--muted)]" />
                  <span>居中查看全部内容</span>
                </button>
                {onExportJsonCanvas && (
                  <>
                    <div className="my-1 h-px bg-[var(--line)]" />
                    <button
                      type="button"
                      onClick={() => {
                        setMoreMenuOpen(false);
                        onExportJsonCanvas();
                      }}
                      className={menuBtnCls}
                    >
                      <FileCode2 className="w-3.5 h-3.5 text-[var(--accent)]" />
                      <span>导出画布 (.canvas)</span>
                    </button>
                  </>
                )}
                {canWrite && onImportJsonCanvasFile && (
                  <button
                    type="button"
                    onClick={() => {
                      setMoreMenuOpen(false);
                      jsonCanvasImportRef.current?.click();
                    }}
                    className={menuBtnCls}
                  >
                    <Upload className="w-3.5 h-3.5 text-[var(--muted)]" />
                    <span>导入 .canvas 文件…</span>
                  </button>
                )}
                {onExportMarkdown && (
                  <button
                    type="button"
                    onClick={() => {
                      setMoreMenuOpen(false);
                      onExportMarkdown();
                    }}
                    className={menuBtnCls}
                  >
                    <Download className="w-3.5 h-3.5 text-[var(--muted)]" />
                    <span>导出阅读文档 (.md)</span>
                  </button>
                )}
              </div>
            )}
          </div>
        </div>

        {/* Multi-Selection Floating Alignment + AI Spatial Co-Pilot Bar */}
        {selectedTotal > 0 && (
          <div className="absolute bottom-4 left-1/2 -translate-x-1/2 z-30 w-[min(660px,calc(100%-108px))] rounded-2xl border border-[var(--accent)]/40 bg-[var(--panel)]/96 backdrop-blur-md shadow-[0_18px_48px_-14px_rgba(15,23,42,0.45)] p-2.5 space-y-2">
            {/* Figma / BoardMix Multi-Select Alignment, Distribution & Grouping Row (shown when 2+ items selected) */}
            {canWrite && selectedTotal >= 2 && (
              <div className="flex flex-wrap items-center justify-between gap-1.5 pb-2 border-b border-[var(--line)] text-[11px]">
                <div className="flex items-center gap-0.5">
                  <span className="text-[11px] font-medium text-[var(--muted)] pr-1.5">对齐</span>
                  {(
                    [
                      ["left", "左对齐", AlignStartVertical],
                      ["centerX", "水平居中", AlignCenterVertical],
                      ["right", "右对齐", AlignEndVertical],
                      ["top", "顶对齐", AlignStartHorizontal],
                      ["centerY", "垂直居中", AlignCenterHorizontal],
                      ["bottom", "底对齐", AlignEndHorizontal],
                    ] as const
                  ).map(([mode, title, Icon]) => (
                    <button
                      key={mode}
                      type="button"
                      title={title}
                      onClick={() => handleAlignSelected(mode)}
                      className="p-1.5 rounded-lg text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--surface-subtle)] transition"
                    >
                      <Icon className="w-3.5 h-3.5" />
                    </button>
                  ))}
                  {selectedTotal >= 3 && (
                    <>
                      <div className="w-px h-4 bg-[var(--line)] mx-1" />
                      <button
                        type="button"
                        title="水平等距分布"
                        onClick={() => handleDistributeSelected("horizontal")}
                        className="p-1.5 rounded-lg text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--surface-subtle)] transition"
                      >
                        <AlignHorizontalSpaceAround className="w-3.5 h-3.5" />
                      </button>
                      <button
                        type="button"
                        title="垂直等距分布"
                        onClick={() => handleDistributeSelected("vertical")}
                        className="p-1.5 rounded-lg text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--surface-subtle)] transition"
                      >
                        <AlignVerticalSpaceAround className="w-3.5 h-3.5" />
                      </button>
                    </>
                  )}
                </div>

                <div className="flex items-center gap-1">
                  <button
                    type="button"
                    onClick={handleGroupSelectedIntoFrame}
                    title="一键用 Frame 分区框包住当前选中的所有卡片"
                    className="px-2 py-1 rounded-lg border border-[var(--line)] bg-[var(--surface-subtle)] hover:border-[var(--accent)] hover:text-[var(--accent)] font-medium inline-flex items-center gap-1 transition"
                  >
                    <FrameIcon className="w-3 h-3" />
                    打组 Frame
                  </button>
                  {selectedBlocks.length > 0 && onDuplicateBlocks && (
                    <button
                      type="button"
                      onClick={() => onDuplicateBlocks(selectedBlocks.map((b) => b.id))}
                      title="复制选中卡片 (Ctrl+D)"
                      className="p-1.5 rounded-lg text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--surface-subtle)] transition"
                    >
                      <CopyPlus className="w-3.5 h-3.5" />
                    </button>
                  )}
                  {onBatchDelete && (
                    <button
                      type="button"
                      onClick={() =>
                        onBatchDelete(
                          selectedScreens.map((s) => s.id),
                          selectedBlocks.map((b) => b.id),
                          []
                        )
                      }
                      title="删除选中项 (Delete)"
                      className="p-1.5 rounded-lg text-[var(--muted)] hover:text-rose-500 hover:bg-rose-500/10 transition"
                    >
                      <Trash2 className="w-3.5 h-3.5" />
                    </button>
                  )}
                </div>
              </div>
            )}

            <div className="flex flex-wrap items-center justify-between gap-2 text-[11.5px]">
              <div className="flex items-center gap-1.5 font-semibold text-[var(--accent)] whitespace-nowrap">
                <Sparkles className="w-3.5 h-3.5 shrink-0" />
                <span>已选 {selectedTotal} 项 · AI 空间协同</span>
              </div>
              <div className="flex flex-wrap items-center gap-1">
                {[
                  ["生成原型", "结合选中卡片内容，在右侧空位生成可交互的高保真 HTML 原型屏并用连线关联"],
                  ["补全表格/代码", "结合选中卡片内容，在旁边新增一张结构化字段/规则表格卡和对应数据模型代码卡"],
                  ["画流程图", "梳理选中卡片的完整业务流程与异常分支，在旁边生成一张 Mermaid 流程图卡"],
                  ["提炼 PRD", "将选中内容整理提炼为规范的结构化 PRD 需求块（含 Given/When/Then 验收标准）并绑定到画布"],
                ].map(([label, promptText]) => (
                  <button
                    key={label}
                    type="button"
                    onClick={() => submitSelectionAi(promptText)}
                    className="px-2 py-0.5 rounded-lg border border-[var(--line)] bg-[var(--surface-subtle)] hover:border-[var(--accent)] hover:text-[var(--accent)] text-[11px] font-medium transition whitespace-nowrap"
                  >
                    {label}
                  </button>
                ))}
              </div>
            </div>

            <form
              onSubmit={(e) => {
                e.preventDefault();
                submitSelectionAi(selectionAiPrompt);
              }}
              className="flex items-center gap-2"
            >
              <input
                value={selectionAiPrompt}
                onChange={(e) => setSelectionAiPrompt(e.target.value)}
                placeholder="对选中内容提 AI 修改/扩展要求..."
                className="flex-1 h-8 px-3 rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)] text-[12px] text-[var(--text)] focus:outline-none focus:border-[var(--accent)]"
              />
              <button
                type="submit"
                disabled={!selectionAiPrompt.trim()}
                className="h-8 px-3 rounded-xl bg-[var(--accent)] text-white text-[12px] font-medium flex items-center gap-1.5 hover:opacity-90 disabled:opacity-45 transition shrink-0 whitespace-nowrap"
              >
                <Send className="w-3.5 h-3.5" />
                发送
              </button>
            </form>
          </div>
        )}

        {/* BoardMix Left Vertical 44px Pure-Icon Tool Rail (Zero wrapping, zero bottom clutter!) */}
        <div
          onContextMenu={(e) => e.preventDefault()}
          className="absolute left-3 top-1/2 -translate-y-1/2 z-20 flex flex-col items-center gap-1 bg-[var(--card)]/96 backdrop-blur-md border border-[var(--line-strong)] rounded-2xl p-1.5 shadow-[0_12px_36px_-10px_rgba(0,0,0,0.32)]"
        >
          {/* Tool Mode Switcher: Pointer (V) first like BoardMix/Figma, Hold Space = Temp Hand */}
          <button
            type="button"
            onClick={() => setToolMode("select")}
            title="选择与框选 (V) · 按住空格拖拽可临时平移画布"
            className={`h-8 w-8 rounded-xl flex items-center justify-center transition ${
              !effectiveHandMode
                ? "bg-[var(--accent-soft)] text-[var(--accent)]"
                : "text-[var(--muted)] hover:bg-[var(--surface-subtle)] hover:text-[var(--text)]"
            }`}
          >
            <MousePointer2 className="w-4 h-4" />
          </button>
          <button
            type="button"
            onClick={() => setToolMode("hand")}
            title="抓手平移 (H) · 或按住 Space / 右键拖拽随时平移"
            className={`h-8 w-8 rounded-xl flex items-center justify-center transition ${
              effectiveHandMode
                ? "bg-[var(--accent-soft)] text-[var(--accent)]"
                : "text-[var(--muted)] hover:bg-[var(--surface-subtle)] hover:text-[var(--text)]"
            }`}
          >
            <Hand className="w-4 h-4" />
          </button>

          {canWrite && (
            <>
              <div className="w-5 h-px bg-[var(--line)] my-0.5" />
              {(
                [
                  ["doc", "Markdown 文档卡（双击空白也可新建）", FileText, "text-[var(--accent)]"],
                  ["table", "可视化可编辑表格卡（支持粘贴 Excel/MD）", Table2, "text-sky-500"],
                  ["code", "语法高亮代码块卡（支持粘贴 JSON/SQL）", Code2, "text-indigo-500"],
                  ["mermaid", "Mermaid 流程图 / ER 图 / 时序图", GitBranch, "text-violet-500"],
                  ["sticky", "灵感便签", StickyNote, "text-amber-500"],
                  ["frame", "Frame 分区容器（拖动带内部卡片一起走）", FrameIcon, "text-slate-500"],
                ] as const
              ).map(([bType, bTitle, Icon, iconColor]) => (
                <button
                  key={bType}
                  type="button"
                  title={bTitle}
                  onClick={() => {
                    const meta = CANVAS_BLOCK_META[bType];
                    onCreateBlock(bType, getViewportCenterFlowPos(meta.defaultWidth, meta.defaultHeight));
                  }}
                  className="h-8 w-8 rounded-xl hover:bg-[var(--surface-subtle)] flex items-center justify-center transition"
                >
                  <Icon className={`w-4 h-4 ${iconColor}`} />
                </button>
              ))}
              <button
                type="button"
                onClick={() => imageBlockInputRef.current?.click()}
                title="插入图片卡（也支持直接 Ctrl+V 粘贴截图）"
                className="h-8 w-8 rounded-xl hover:bg-[var(--surface-subtle)] flex items-center justify-center transition"
              >
                <ImageIcon className="w-4 h-4 text-emerald-500" />
              </button>

              <div className="w-5 h-px bg-[var(--line)] my-0.5" />

              {/* Prototype Screen Popover (opens smoothly to the right of the rail) */}
              <div className="relative">
                <button
                  type="button"
                  onClick={() => setScreenMenuOpen((v) => !v)}
                  title="新建可交互 UI 原型屏（手机屏 / PC 屏 / 设计稿）"
                  className={`h-8 w-8 rounded-xl flex items-center justify-center transition relative ${
                    screenMenuOpen
                      ? "bg-[var(--accent-soft)] text-[var(--accent)]"
                      : "hover:bg-[var(--surface-subtle)] text-[var(--text)]"
                  }`}
                >
                  <Smartphone className="w-4 h-4 text-[var(--accent)]" />
                  <ChevronRight className="w-2.5 h-2.5 absolute right-0.5 bottom-1 opacity-60" />
                </button>

                {screenMenuOpen && (
                  <div className="absolute left-11 bottom-0 w-44 rounded-xl border border-[var(--line-strong)] bg-[var(--card)]/98 backdrop-blur-md shadow-2xl p-1.5 space-y-0.5 text-[12px] z-30">
                    <button
                      type="button"
                      onClick={() => {
                        setScreenMenuOpen(false);
                        onAddScreen("mobile");
                      }}
                      className={menuBtnCls}
                    >
                      <Smartphone className="w-3.5 h-3.5 text-[var(--accent)]" />
                      <span>新建手机原型屏</span>
                    </button>
                    <button
                      type="button"
                      onClick={() => {
                        setScreenMenuOpen(false);
                        onAddScreen("desktop");
                      }}
                      className={menuBtnCls}
                    >
                      <Monitor className="w-3.5 h-3.5 text-[var(--accent)]" />
                      <span>新建 PC 原型屏</span>
                    </button>
                    <button
                      type="button"
                      onClick={() => {
                        setScreenMenuOpen(false);
                        fileInputRef.current?.click();
                      }}
                      className={menuBtnCls}
                    >
                      <ImagePlus className="w-3.5 h-3.5 text-[var(--accent)]" />
                      <span>上传设计稿图片</span>
                    </button>
                  </div>
                )}
              </div>
            </>
          )}
        </div>

        {/* Image Lightbox Modal */}
        {lightboxImage && (
          <div
            onClick={() => setLightboxImage(null)}
            className="fixed inset-0 z-50 bg-black/80 backdrop-blur-xs flex flex-col items-center justify-center p-6"
          >
            <div className="flex items-center justify-between w-full max-w-5xl mb-3 text-white">
              <span className="text-sm font-medium truncate">{lightboxImage.title}</span>
              <button
                type="button"
                onClick={() => setLightboxImage(null)}
                className="p-1.5 rounded-lg bg-white/10 hover:bg-white/20"
              >
                <X className="w-4 h-4" />
              </button>
            </div>
            <img
              src={lightboxImage.src}
              alt={lightboxImage.title}
              onClick={(e) => e.stopPropagation()}
              className="max-w-full max-h-[82vh] rounded-xl shadow-2xl object-contain"
            />
          </div>
        )}

        {/* Pending new connection popover */}
        {pendingConn && (
          <div className="absolute top-16 left-1/2 -translate-x-1/2 z-30 bg-[var(--card)] border border-[var(--line-strong)] rounded-xl shadow-2xl p-3.5 w-[320px] space-y-2.5 text-[var(--text)]">
            <div className="text-xs font-semibold">新增页面跳转连线</div>
            <input
              type="text"
              autoFocus
              value={pendingConnLabel}
              onChange={(e) => setPendingConnLabel(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && pendingConnLabel.trim()) {
                  onAddEdge(pendingConn.source, pendingConn.target, pendingConnLabel.trim());
                  setPendingConn(null);
                } else if (e.key === "Escape") {
                  setPendingConn(null);
                }
              }}
              placeholder="例如：点击「立即购买」"
              className="studio-input w-full !h-8 !text-xs"
            />
            <div className="flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setPendingConn(null)}
                className="studio-btn-secondary !h-7 !text-xs"
              >
                取消
              </button>
              <button
                type="button"
                onClick={() => {
                  onAddEdge(
                    pendingConn.source,
                    pendingConn.target,
                    pendingConnLabel.trim() || "点击跳转"
                  );
                  setPendingConn(null);
                }}
                className="studio-btn-primary !h-7 !text-xs"
              >
                确认连线
              </button>
            </div>
          </div>
        )}

        {/* Edit / delete existing edge popover */}
        {editingEdge && (
          <div className="absolute top-16 left-1/2 -translate-x-1/2 z-30 bg-[var(--card)] border border-[var(--line-strong)] rounded-xl shadow-2xl p-3.5 w-[320px] space-y-2.5 text-[var(--text)]">
            <div className="text-xs font-semibold">编辑跳转连线</div>
            <input
              type="text"
              autoFocus
              value={edgeLabelDraft}
              onChange={(e) => setEdgeLabelDraft(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  onUpdateEdge(editingEdge.id, edgeLabelDraft.trim() || "点击跳转");
                  setEditingEdge(null);
                } else if (e.key === "Escape") {
                  setEditingEdge(null);
                }
              }}
              className="studio-input w-full !h-8 !text-xs"
            />
            <div className="flex items-center justify-between pt-1">
              <button
                type="button"
                onClick={() => {
                  onDeleteEdge(editingEdge.id);
                  setEditingEdge(null);
                }}
                className="text-xs text-[var(--danger)] hover:underline"
              >
                删除连线
              </button>
              <div className="flex gap-2">
                <button
                  type="button"
                  onClick={() => setEditingEdge(null)}
                  className="studio-btn-secondary !h-7 !text-xs"
                >
                  取消
                </button>
                <button
                  type="button"
                  onClick={() => {
                    onUpdateEdge(editingEdge.id, edgeLabelDraft.trim() || "点击跳转");
                    setEditingEdge(null);
                  }}
                  className="studio-btn-primary !h-7 !text-xs"
                >
                  保存
                </button>
              </div>
            </div>
          </div>
        )}

        {/* Canvas & Screen Card Context Menu */}
        {contextMenu?.kind === "node" && (
          <CanvasContextMenuPortal
            point={{ x: contextMenu.x, y: contextMenu.y }}
            ariaLabel={`${contextMenu.screen.title} 画板菜单`}
            onClose={() => setContextMenu(null)}
          >
            <div className="truncate px-2.5 py-1 text-[11px] font-medium text-[var(--muted)]">
              {contextMenu.screen.title}
            </div>
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                const sid = contextMenu.screen.id;
                setContextMenu(null);
                onOpenInspector(sid, "interact");
              }}
              className={menuBtnCls}
            >
              <Hand className="w-3.5 h-3.5 text-[var(--muted)]" />
              <span>打开交互精审</span>
            </button>
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                const sid = contextMenu.screen.id;
                setContextMenu(null);
                onOpenInspector(sid, "pin");
              }}
              className={menuBtnCls}
            >
              <MapPin className="w-3.5 h-3.5 text-[var(--muted)]" />
              <span>图钉批注</span>
            </button>
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                const sid = contextMenu.screen.id;
                setContextMenu(null);
                onOpenInspector(sid, "redline");
              }}
              className={menuBtnCls}
            >
              <Ruler className="w-3.5 h-3.5 text-[var(--muted)]" />
              <span>红线标尺测量</span>
            </button>
            <div className="my-1 h-px bg-[var(--line)]" />
            {canWrite && onToggleViewport && (
              <button
                type="button"
                role="menuitem"
                onClick={() => {
                  const scr = contextMenu.screen;
                  setContextMenu(null);
                  onToggleViewport(scr.id, scr.viewport === "desktop" ? "mobile" : "desktop");
                }}
                className={menuBtnCls}
              >
                {contextMenu.screen.viewport === "desktop" ? (
                  <Smartphone className="w-3.5 h-3.5 text-[var(--muted)]" />
                ) : (
                  <Monitor className="w-3.5 h-3.5 text-[var(--muted)]" />
                )}
                <span>
                  切换为{contextMenu.screen.viewport === "desktop" ? "手机屏" : "PC 屏"}
                </span>
              </button>
            )}
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                const sid = contextMenu.screen.id;
                setContextMenu(null);
                void fitView({ nodes: [{ id: sid }], padding: 0.35, maxZoom: 1.1, duration: 300 });
              }}
              className={menuBtnCls}
            >
              <Crosshair className="w-3.5 h-3.5 text-[var(--muted)]" />
              <span>聚焦此画板</span>
            </button>
            {onInspectInDrawer && (
              <button
                type="button"
                role="menuitem"
                onClick={() => {
                  const sid = contextMenu.screen.id;
                  setContextMenu(null);
                  onInspectInDrawer(sid);
                }}
                className={menuBtnCls}
              >
                <PanelRight className="w-3.5 h-3.5 text-[var(--muted)]" />
                <span>在侧栏查看详情</span>
              </button>
            )}
            {onCopyInfo && (
              <button
                type="button"
                role="menuitem"
                onClick={() => {
                  const scr = contextMenu.screen;
                  setContextMenu(null);
                  onCopyInfo(`${scr.id} (${scr.route})`, "页面 ID 与路由");
                }}
                className={menuBtnCls}
              >
                <Copy className="w-3.5 h-3.5 text-[var(--muted)]" />
                <span>复制页面 ID</span>
              </button>
            )}
            {canWrite && (
              <>
                <div className="my-1 h-px bg-[var(--line)]" />
                <button
                  type="button"
                  role="menuitem"
                  onClick={() => {
                    const sid = contextMenu.screen.id;
                    setContextMenu(null);
                    onDeleteScreen(sid);
                  }}
                  className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-[12px] text-[var(--danger)] hover:bg-red-500/12 transition-colors"
                >
                  <Trash2 className="w-3.5 h-3.5" />
                  <span>删除画板</span>
                </button>
              </>
            )}
          </CanvasContextMenuPortal>
        )}

        {contextMenu?.kind === "pane" && (
          <CanvasContextMenuPortal
            point={{ x: contextMenu.x, y: contextMenu.y }}
            ariaLabel="交互画布操作菜单"
            onClose={() => setContextMenu(null)}
          >
            <div className="truncate px-2.5 py-1 text-[11px] font-medium text-[var(--muted)]">
              交互画布
            </div>
            {canWrite && (
              <>
                <button
                  type="button"
                  role="menuitem"
                  onClick={() => {
                    setContextMenu(null);
                    onAddScreen("desktop");
                  }}
                  className={menuBtnCls}
                >
                  <Monitor className="w-3.5 h-3.5 text-[var(--accent)]" />
                  <span>新建 PC 屏</span>
                </button>
                <button
                  type="button"
                  role="menuitem"
                  onClick={() => {
                    setContextMenu(null);
                    onAddScreen("mobile");
                  }}
                  className={menuBtnCls}
                >
                  <Smartphone className="w-3.5 h-3.5 text-[var(--accent)]" />
                  <span>新建手机屏</span>
                </button>
                <button
                  type="button"
                  role="menuitem"
                  onClick={() => {
                    setContextMenu(null);
                    fileInputRef.current?.click();
                  }}
                  className={menuBtnCls}
                >
                  <ImagePlus className="w-3.5 h-3.5 text-[var(--accent)]" />
                  <span>上传设计图…</span>
                </button>
                <div className="my-1 h-px bg-[var(--line)]" />
              </>
            )}
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                setContextMenu(null);
                void fitView({ padding: 0.28, maxZoom: 1, duration: 300 });
              }}
              className={menuBtnCls}
            >
              <Scan className="w-3.5 h-3.5 text-[var(--muted)]" />
              <span>适应画布视图</span>
            </button>
            {canWrite && (
              <button
                type="button"
                role="menuitem"
                onClick={() => {
                  setContextMenu(null);
                  onAutoLayout();
                  setTimeout(() => void fitView({ padding: 0.28, maxZoom: 1, duration: 320 }), 80);
                }}
                className={menuBtnCls}
              >
                <LayoutGrid className="w-3.5 h-3.5 text-[var(--muted)]" />
                <span>自动整理布局</span>
              </button>
            )}
          </CanvasContextMenuPortal>
        )}
      </div>
      </SpatialBlockActionsContext.Provider>
    </CanvasActionsContext.Provider>
  );
}

export function LanhuFlowCanvas(props: InnerCanvasProps) {
  return (
    <ReactFlowProvider>
      <InnerFlowCanvas {...props} />
    </ReactFlowProvider>
  );
}
