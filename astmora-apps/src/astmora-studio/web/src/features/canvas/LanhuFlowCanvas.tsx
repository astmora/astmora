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
  Controls,
  Handle,
  MarkerType,
  MiniMap,
  Position,
  ReactFlow,
  ReactFlowProvider,
  useReactFlow,
  type Connection,
  type Edge,
  type Node,
  type NodeChange,
  type NodeProps,
  type OnNodeDrag,
} from "@xyflow/react";
import type { AnnotationPin, DesignTokens, FlowEdgeData, ScreenNodeData } from "@/types";
import { useWorkbenchStore } from "@/stores/workbenchStore";
import { LiveScreenRenderer } from "@/features/canvas/LiveScreenRenderer";
import type { InspectorMode } from "./ScreenInspectorModal";
import {
  AlertTriangle,
  Copy,
  Crosshair,
  Hand,
  ImagePlus,
  LayoutGrid,
  MapPin,
  Maximize2,
  Monitor,
  Palette,
  PanelRight,
  Play,
  RefreshCw,
  Ruler,
  Scan,
  Search,
  Smartphone,
  Trash2,
} from "lucide-react";

export function getScreenCardMetrics(viewport: ScreenNodeData["viewport"]) {
  const isDesktop = viewport === "desktop";
  const cardWidth = isDesktop ? 440 : 272;
  const contentWidth = cardWidth - 2; // 1px border on left & right
  const innerWidth = isDesktop ? 960 : 375;
  const innerHeight = isDesktop ? 600 : 560;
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

const NODE_TYPES = {
  screenCard: ScreenCanvasNode,
};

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
  edges: FlowEdgeData[];
  tokens: DesignTokens;
  pins: AnnotationPin[];
  canWrite: boolean;
  highlightedScreenIds: string[];
  focusRequest: { screenIds: string[]; nonce: number } | null;
  onMoveScreen: (screenId: string, x: number, y: number) => void;
  onAddScreen: (viewport: "mobile" | "desktop") => void;
  onUploadImageScreen: (title: string, dataUrl: string) => void;
  onDeleteScreen: (screenId: string) => void;
  onToggleViewport?: (screenId: string, nextViewport: "mobile" | "desktop") => void;
  onInspectInDrawer?: (screenId: string) => void;
  onOpenPrdBlock: (blockId: string) => void;
  onToggleTokensDrawer?: () => void;
  tokensDrawerOpen?: boolean;
  onStartPresentMode?: () => void;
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
  tokens: DesignTokens,
  highlightedSet: Set<string>,
  dimmedSet: Set<string>,
  openPinCountByScreen: Map<string, number>
): Node<PhoneFlowNodePayload>[] {
  return screens.map((scr) => ({
    id: scr.id,
    type: "screenCard",
    position: { x: scr.x, y: scr.y },
    data: {
      screen: scr,
      tokens,
      highlighted: highlightedSet.has(scr.id),
      dimmed: dimmedSet.has(scr.id),
      openPinCount: openPinCountByScreen.get(scr.id) ?? 0,
    },
  }));
}

function InnerFlowCanvas({
  screens,
  edges,
  tokens,
  pins,
  canWrite,
  highlightedScreenIds,
  focusRequest,
  onMoveScreen,
  onAddScreen,
  onUploadImageScreen,
  onDeleteScreen,
  onToggleViewport,
  onInspectInDrawer,
  onOpenPrdBlock,
  onToggleTokensDrawer,
  tokensDrawerOpen,
  onStartPresentMode,
  onCopyInfo,
  onAddEdge,
  onUpdateEdge,
  onDeleteEdge,
  onAutoLayout,
  onQuickSyncScreen,
  onOpenInspector,
}: InnerCanvasProps) {
  const { fitView } = useReactFlow();
  const fileInputRef = useRef<HTMLInputElement>(null);
  const [editingEdge, setEditingEdge] = useState<FlowEdgeData | null>(null);
  const [edgeLabelDraft, setEdgeLabelDraft] = useState("");
  const [pendingConn, setPendingConn] = useState<{ source: string; target: string } | null>(null);
  const [pendingConnLabel, setPendingConnLabel] = useState("点击跳转");
  const [contextMenu, setContextMenu] = useState<CanvasContextMenuState | null>(null);
  const [canvasSearch, setCanvasSearch] = useState("");
  const [canvasFilter, setCanvasFilter] = useState<"all" | "stale" | "unlinked">("all");

  const openCardMenu = useCallback((screen: ScreenNodeData, point: { x: number; y: number }) => {
    setContextMenu({ kind: "node", screen, x: point.x, y: point.y });
  }, []);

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

  const onMoveScreenRef = useRef(onMoveScreen);
  onMoveScreenRef.current = onMoveScreen;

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
    return out;
  }, [screens, canvasSearch, canvasFilter]);

  const openPinCountByScreen = useMemo(() => {
    const counts = new Map<string, number>();
    for (const p of pins) {
      if (!p.resolved) {
        counts.set(p.screenId, (counts.get(p.screenId) ?? 0) + 1);
      }
    }
    return counts;
  }, [pins]);

  const [nodes, setNodes] = useState<Node<PhoneFlowNodePayload>[]>(() =>
    buildInitialNodes(screens, tokens, highlightedSet, dimmedSet, openPinCountByScreen)
  );
  const draggingIdsRef = useRef<Set<string>>(new Set());
  const pendingPosRef = useRef<Map<string, { x: number; y: number }>>(new Map());
  const fittedKeyRef = useRef<string>("");

  useEffect(() => {
    setNodes((prev) => {
      const prevMap = new Map(prev.map((n) => [n.id, n]));
      return screens.map((scr) => {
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

        const dataUnchanged =
          existing &&
          existing.data.screen === scr &&
          existing.data.tokens === tokens &&
          existing.data.highlighted === highlighted &&
          existing.data.dimmed === dimmed &&
          existing.data.openPinCount === openPinCount;

        const data: PhoneFlowNodePayload = dataUnchanged
          ? existing.data
          : {
              screen: scr,
              tokens,
              highlighted,
              dimmed,
              openPinCount,
            };

        if (
          existing &&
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
          data,
        };
      });
    });
  }, [screens, tokens, highlightedSet, dimmedSet, openPinCountByScreen]);

  // Fit viewport cleanly once screens load or when switching to a different epic's screen set
  const epicFitKey = useMemo(() => {
    if (screens.length === 0) return "";
    return `${screens[0].projectId}:${screens[0].epicId}`;
  }, [screens]);

  useEffect(() => {
    if (!epicFitKey || fittedKeyRef.current === epicFitKey) return;
    fittedKeyRef.current = epicFitKey;
    const raf = requestAnimationFrame(() => {
      void fitView({ padding: 0.28, maxZoom: 1, duration: 240 });
    });
    return () => cancelAnimationFrame(raf);
  }, [epicFitKey, fitView]);

  useEffect(() => {
    if (!focusRequest || focusRequest.screenIds.length === 0) return;
    void fitView({
      nodes: focusRequest.screenIds.map((id) => ({ id })),
      padding: 0.32,
      maxZoom: 1.05,
      duration: 380,
    });
  }, [focusRequest, fitView]);

  const theme = useWorkbenchStore((s) => s.theme);
  const isDark = theme === "dark";

  const rfEdges: Edge[] = useMemo(
    () =>
      edges.map((e) => {
        const hi = highlightedSet.has(e.source) || highlightedSet.has(e.target);
        return {
          id: e.id,
          source: e.source,
          target: e.target,
          type: "smoothstep",
          animated: hi,
          label: e.label,
          labelStyle: {
            fill: isDark ? "#f3f4f6" : "#1a1a1e",
            fontSize: 11,
            fontWeight: 600,
            cursor: "pointer",
          },
          labelBgStyle: {
            fill: isDark ? "#161922" : "#ffffff",
            fillOpacity: 0.96,
            stroke: isDark ? "#323846" : "#d7d8df",
          },
          labelBgPadding: [6, 4],
          labelBgBorderRadius: 6,
          style: {
            stroke: hi ? (isDark ? "#2db473" : "#20744a") : isDark ? "#5b6475" : "#8b92a1",
            strokeWidth: 2,
            cursor: "pointer",
          },
          markerEnd: {
            type: MarkerType.ArrowClosed,
            color: hi ? (isDark ? "#2db473" : "#20744a") : isDark ? "#5b6475" : "#8b92a1",
          },
        };
      }),
    [edges, highlightedSet, isDark]
  );

  const handleNodesChange = useCallback((changes: NodeChange<Node<PhoneFlowNodePayload>>[]) => {
    setNodes((nds) => applyNodeChanges(changes, nds));
  }, []);

  const handleNodeDragStart = useCallback<OnNodeDrag<Node<PhoneFlowNodePayload>>>(
    (_ev, node) => {
      draggingIdsRef.current.add(node.id);
    },
    []
  );

  const handleNodeDragStop = useCallback<OnNodeDrag<Node<PhoneFlowNodePayload>>>(
    (_ev, node) => {
      draggingIdsRef.current.delete(node.id);
      const nx = Math.round(node.position.x);
      const ny = Math.round(node.position.y);
      pendingPosRef.current.set(node.id, { x: nx, y: ny });
      onMoveScreenRef.current(node.id, nx, ny);
    },
    []
  );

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
    const reader = new FileReader();
    reader.onload = () => {
      if (typeof reader.result === "string") {
        const cleanName = file.name.replace(/\.[^.]+$/, "");
        onUploadImageScreen(cleanName, reader.result);
      }
    };
    reader.readAsDataURL(file);
    e.target.value = "";
  };

  const menuBtnCls =
    "flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-[12px] text-[var(--text)] hover:bg-[var(--surface-subtle)] transition-colors";

  return (
    <CanvasActionsContext.Provider value={stableActions}>
      <div
        className="w-full h-full bg-[var(--canvas-bg)] relative"
        onContextMenu={(e) => {
          e.preventDefault();
          setContextMenu({ kind: "pane", x: e.clientX, y: e.clientY });
        }}
      >
        <ReactFlow
          colorMode={isDark ? "dark" : "light"}
          nodes={nodes}
          edges={rfEdges}
          nodeTypes={NODE_TYPES}
          onNodesChange={handleNodesChange}
          onNodeDragStart={handleNodeDragStart}
          onNodeDragStop={handleNodeDragStop}
          onConnect={handleConnect}
          onEdgeClick={(_ev, edge) => {
            const found = edges.find((item) => item.id === edge.id);
            if (found) {
              setEditingEdge(found);
              setEdgeLabelDraft(found.label);
            }
          }}
          fitView
          fitViewOptions={{ padding: 0.28, maxZoom: 1 }}
          minZoom={0.2}
          maxZoom={1.5}
        >
          <Background
            variant={BackgroundVariant.Dots}
            gap={20}
            size={1.2}
            color={isDark ? "#262c38" : "#d4d8e0"}
          />
          <Controls position="bottom-left" showInteractive={false} />
          <MiniMap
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
        </ReactFlow>

        {/* Top Floating Action Toolbar */}
        <div
          onContextMenu={(e) => e.preventDefault()}
          className="absolute top-3 left-3 right-3 z-20 flex flex-wrap items-center justify-between gap-2 pointer-events-none"
        >
          <div className="pointer-events-auto flex flex-wrap items-center gap-1 bg-[var(--card)]/95 backdrop-blur-md border border-[var(--line-strong)] rounded-xl p-1 shadow-[0_6px_22px_-8px_rgba(0,0,0,0.3)] text-xs">
            {canWrite && (
              <>
                <button
                  type="button"
                  onClick={() => onAddScreen("mobile")}
                  className="px-2.5 py-1.5 rounded-lg hover:bg-[var(--accent-soft)] text-[var(--text)] hover:text-[var(--accent)] font-medium flex items-center gap-1 transition"
                >
                  <Smartphone className="w-3.5 h-3.5 text-[var(--accent)]" />
                  + 手机屏
                </button>
                <button
                  type="button"
                  onClick={() => onAddScreen("desktop")}
                  className="px-2.5 py-1.5 rounded-lg hover:bg-[var(--accent-soft)] text-[var(--text)] hover:text-[var(--accent)] font-medium flex items-center gap-1 transition"
                >
                  <Monitor className="w-3.5 h-3.5 text-[var(--accent)]" />
                  + PC 屏
                </button>
                <button
                  type="button"
                  onClick={() => fileInputRef.current?.click()}
                  className="px-2.5 py-1.5 rounded-lg hover:bg-[var(--accent-soft)] text-[var(--text)] hover:text-[var(--accent)] font-medium flex items-center gap-1 transition"
                >
                  <ImagePlus className="w-3.5 h-3.5 text-[var(--accent)]" />
                  上传设计图
                </button>
                <input
                  ref={fileInputRef}
                  type="file"
                  accept="image/png,image/jpeg,image/webp"
                  onChange={handleFileChange}
                  className="hidden"
                />
                <span className="h-4 w-px bg-[var(--line)]" />
              </>
            )}
            {screens.length > 0 && (
              <button
                type="button"
                onClick={() =>
                  onStartPresentMode ? onStartPresentMode() : onOpenInspector(screens[0].id, "interact")
                }
                className="px-2.5 py-1.5 rounded-lg bg-[var(--accent)] text-white hover:opacity-90 font-medium flex items-center gap-1 transition"
              >
                <Play className="w-3 h-3" />
                沉浸演示
              </button>
            )}
            {onToggleTokensDrawer && (
              <button
                type="button"
                onClick={onToggleTokensDrawer}
                className={`px-2.5 py-1.5 rounded-lg font-medium flex items-center gap-1 transition ${
                  tokensDrawerOpen
                    ? "bg-[var(--accent-soft)] text-[var(--accent)]"
                    : "hover:bg-[var(--surface-subtle)] text-[var(--muted)] hover:text-[var(--text)]"
                }`}
              >
                <Palette className="w-3.5 h-3.5 text-[var(--accent)]" />
                主题 Tokens
              </button>
            )}
            <button
              type="button"
              title="适应画布视图"
              onClick={() => void fitView({ padding: 0.28, maxZoom: 1, duration: 300 })}
              className="px-2.5 py-1.5 rounded-lg hover:bg-[var(--surface-subtle)] text-[var(--muted)] hover:text-[var(--text)] font-medium flex items-center gap-1 transition"
            >
              <Scan className="w-3.5 h-3.5" />
              居中
            </button>
            {canWrite && (
              <button
                type="button"
                onClick={() => {
                  onAutoLayout();
                  setTimeout(() => void fitView({ padding: 0.28, maxZoom: 1, duration: 320 }), 80);
                }}
                className="px-2.5 py-1.5 rounded-lg hover:bg-[var(--surface-subtle)] text-[var(--muted)] hover:text-[var(--text)] font-medium flex items-center gap-1 transition"
              >
                <LayoutGrid className="w-3.5 h-3.5" />
                自动整理
              </button>
            )}
          </div>

          {/* Search & Status Filter Pill */}
          <div className="pointer-events-auto flex items-center gap-1.5 bg-[var(--card)]/95 backdrop-blur-md border border-[var(--line-strong)] rounded-xl px-2 py-1 shadow-[0_6px_22px_-8px_rgba(0,0,0,0.25)] text-xs">
            <Search className="w-3.5 h-3.5 text-[var(--muted)] shrink-0" />
            <input
              value={canvasSearch}
              onChange={(e) => setCanvasSearch(e.target.value)}
              placeholder="筛选画面标题或路由..."
              className="bg-transparent outline-none text-[11.5px] w-36 text-[var(--text)] placeholder:text-[var(--muted)]"
            />
            <div className="flex items-center gap-0.5 border-l border-[var(--line)] pl-1.5 text-[11px]">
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
                  className={`px-2 py-0.5 rounded-md transition ${
                    canvasFilter === fid
                      ? "bg-[var(--accent-soft)] text-[var(--accent)] font-semibold"
                      : "text-[var(--muted)] hover:text-[var(--text)]"
                  }`}
                >
                  {flabel}
                </button>
              ))}
            </div>
          </div>
        </div>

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
