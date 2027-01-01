import React, { useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  ArrowLeft,
  ArrowRight,
  Blocks,
  Bug,
  Check,
  CheckCircle2,
  Code2,
  Copy,
  Eye,
  FileText,
  Hand,
  History,
  Layers,
  MapPin,
  Monitor,
  MousePointerClick,
  Pencil,
  Play,
  Plug,
  RefreshCw,
  RotateCcw,
  Ruler,
  Save,
  Send,
  Smartphone,
  Sparkles,
  Trash2,
  X,
} from "lucide-react";
import { MarkdownView } from "@/components/MarkdownView";
import { publishStudioContext } from "@/lib/astmoraHostBridge";
import { confirmDialog, notifyToast, useFeedbackStore } from "@/stores/feedbackStore";
import type {
  AnnotationPin,
  CustomSection,
  DesignTokens,
  FlowEdgeData,
  PrdBlock,
  ScreenNodeData,
  ScreenStates,
} from "@/types";
import type {
  PrototypePreviewState,
  SandboxRedlineMeasure,
} from "@/features/canvas/LiveHtmlSandbox";
import { LiveScreenRenderer } from "@/features/canvas/LiveScreenRenderer";
import { compileVisualSectionsToHtml } from "@/features/canvas/prdToPrototype";
import { getTemplatesForViewport } from "@/features/canvas/screenTemplates";
import { VisualBlockBuilderPanel } from "@/features/canvas/VisualBlockBuilderPanel";
import {
  computeRelativeGuides,
  generateReactCodeExport,
  parseEdgeHotspot,
  rgbToHex,
  serializeEdgeHotspot,
  type HotspotRect,
} from "@/features/canvas/screenInspectorUtils";

export type InspectorMode = "interact" | "pin" | "redline" | "hotspot";

type RedlineMeasurement = SandboxRedlineMeasure;

const PREVIEW_STATE_META: { id: PrototypePreviewState; label: string }[] = [
  { id: "normal", label: "正常态" },
  { id: "empty", label: "空态" },
  { id: "loading", label: "加载态" },
  { id: "error", label: "异常态" },
];

interface ScreenInspectorModalProps {
  projectId: string;
  epicId: string;
  screen: ScreenNodeData;
  allScreens: ScreenNodeData[];
  edges: FlowEdgeData[];
  tokens: DesignTokens;
  prdBlocks: PrdBlock[];
  pins: AnnotationPin[];
  initialMode: InspectorMode;
  initialPresent?: boolean;
  canWrite: boolean;
  onSelectScreen: (screenId: string) => void;
  onUpdateScreen: (
    screenId: string,
    patch: Partial<ScreenNodeData>,
    revisionNote?: string
  ) => Promise<void> | void;
  onRollbackScreen: (screenId: string, targetVersion: number) => Promise<void>;
  onSaveHotspotEdge?: (
    sourceId: string,
    targetId: string,
    label: string,
    condition: string,
    edgeId?: string
  ) => Promise<void>;
  onDeleteEdge?: (edgeId: string) => Promise<void>;
  onOpenPrdBlock: (blockId: string) => void;
  onUpdatePrdBlock?: (block: PrdBlock) => Promise<void>;
  onAddPin: (pin: Omit<AnnotationPin, "id" | "projectId" | "epicId" | "createdAt">) => void;
  onResolvePin: (pinId: string) => void;
  onConvertPinToBug?: (pin: AnnotationPin) => void;
  onMarkScreenSynced: (screenId: string) => void;
  onCopyAgentTask: (prompt: string, label?: string) => void;
  onClose: () => void;
}

export function ScreenInspectorModal({
  projectId,
  epicId,
  screen,
  allScreens,
  edges,
  tokens,
  prdBlocks,
  pins,
  initialMode,
  initialPresent = false,
  canWrite,
  onSelectScreen,
  onUpdateScreen,
  onRollbackScreen,
  onSaveHotspotEdge,
  onDeleteEdge,
  onOpenPrdBlock,
  onUpdatePrdBlock,
  onAddPin,
  onResolvePin,
  onConvertPinToBug,
  onMarkScreenSynced,
  onCopyAgentTask,
  onClose,
}: ScreenInspectorModalProps) {
  const [mode, setMode] = useState<InspectorMode>(initialMode);
  const [presentMode, setPresentMode] = useState<boolean>(initialPresent);
  const [showHotspotsHint, setShowHotspotsHint] = useState<boolean>(true);
  const [rightTab, setRightTab] = useState<"inspect" | "spec" | "blocks" | "code" | "states">(
    "inspect"
  );
  const [previewState, setPreviewState] = useState<PrototypePreviewState>("normal");
  const [stageScaleWide, setStageScaleWide] = useState(false);
  const [navHistory, setNavHistory] = useState<string[]>([]);

  const [hoveredMeasure, setHoveredMeasure] = useState<RedlineMeasurement | null>(null);
  const [lockedMeasure, setLockedMeasure] = useState<RedlineMeasurement | null>(null);
  const [draftPinPos, setDraftPinPos] = useState<{ x: number; y: number } | null>(null);
  const [draftPinText, setDraftPinText] = useState("");
  const [draftAuthorRole, setDraftAuthorRole] = useState<"pm" | "ui" | "dev" | "qa">("pm");
  const [draftHotspot, setDraftHotspot] = useState<{
    edgeId?: string;
    x: number;
    y: number;
    w: number;
    h: number;
    targetId: string;
    label: string;
  } | null>(null);
  const [hotspotDrag, setHotspotDrag] = useState<{
    startX: number;
    startY: number;
    curX: number;
    curY: number;
  } | null>(null);
  const [elementAiPrompt, setElementAiPrompt] = useState("");
  const [editingPrdId, setEditingPrdId] = useState<string | null>(null);
  const [editingPrdContent, setEditingPrdContent] = useState("");
  const [agentTaskNote, setAgentTaskNote] = useState("");
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  const [titleDraft, setTitleDraft] = useState(screen.title);
  const [routeDraft, setRouteDraft] = useState(screen.route);
  const [summaryDraft, setSummaryDraft] = useState(screen.summary);
  const [htmlDraft, setHtmlDraft] = useState(screen.htmlCode ?? "");
  const [sectionsDraft, setSectionsDraft] = useState<CustomSection[]>(
    screen.customSections ?? []
  );
  const [sectionsLiveActive, setSectionsLiveActive] = useState(false);
  const [statesDraft, setStatesDraft] = useState<ScreenStates>(screen.states);
  const [savingDraft, setSavingDraft] = useState(false);

  useEffect(() => {
    setTitleDraft(screen.title);
    setRouteDraft(screen.route);
    setSummaryDraft(screen.summary);
    setHtmlDraft(screen.htmlCode ?? "");
    setSectionsDraft(screen.customSections ?? []);
    setSectionsLiveActive(false);
    setStatesDraft(screen.states);
    setPreviewState("normal");
    setLockedMeasure(null);
    setHoveredMeasure(null);
    setDraftPinPos(null);
    setDraftHotspot(null);
  }, [screen.id, screen.version]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement | null;
      const inInput =
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT" ||
          target.isContentEditable);

      if (e.key === "Escape" && !useFeedbackStore.getState().pendingConfirm) {
        if (presentMode && !initialPresent) {
          setPresentMode(false);
        } else {
          onClose();
        }
        return;
      }
      if (inInput) return;

      if (e.key.toLowerCase() === "h" && (presentMode || mode === "interact")) {
        setShowHotspotsHint((v) => !v);
      } else if (presentMode) {
        if (e.key === "1") setPreviewState("normal");
        else if (e.key === "2") setPreviewState("empty");
        else if (e.key === "3") setPreviewState("loading");
        else if (e.key === "4") setPreviewState("error");
        else if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
          const idx = allScreens.findIndex((s) => s.id === screen.id);
          if (idx >= 0 && allScreens.length > 1) {
            const nextIdx =
              e.key === "ArrowRight"
                ? (idx + 1) % allScreens.length
                : (idx - 1 + allScreens.length) % allScreens.length;
            onSelectScreen(allScreens[nextIdx].id);
          }
        }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose, presentMode, initialPresent, mode, allScreens, screen.id, onSelectScreen]);

  const stageRef = useRef<HTMLDivElement>(null);
  const compiledBlocksHtml = useMemo(
    () =>
      sectionsLiveActive && sectionsDraft.length > 0
        ? compileVisualSectionsToHtml(
            titleDraft || screen.title,
            routeDraft || screen.route,
            screen.viewport,
            sectionsDraft
          )
        : null,
    [sectionsLiveActive, sectionsDraft, titleDraft, routeDraft, screen.title, screen.route, screen.viewport]
  );
  const effectiveHtml = compiledBlocksHtml ?? htmlDraft;
  const isIframeSandbox = Boolean(effectiveHtml.trim()) && screen.template !== "uploaded-image";
  const isDesktop = screen.viewport === "desktop";

  const previewScreen: ScreenNodeData = useMemo(
    () => ({
      ...screen,
      title: titleDraft,
      route: routeDraft,
      summary: summaryDraft,
      htmlCode: screen.template === "uploaded-image" ? screen.htmlCode : effectiveHtml,
      customSections: sectionsDraft,
      states: statesDraft,
    }),
    [screen, titleDraft, routeDraft, summaryDraft, effectiveHtml, sectionsDraft, statesDraft]
  );

  const screenPins = useMemo(
    () => pins.filter((p) => p.screenId === screen.id),
    [pins, screen.id]
  );

  const linkedPrdBlocks = useMemo(
    () =>
      prdBlocks.filter(
        (b) => b.screenIds.includes(screen.id) || screen.linkedBlockIds.includes(b.id)
      ),
    [prdBlocks, screen.id, screen.linkedBlockIds]
  );

  const outgoingEdges = useMemo(
    () =>
      edges
        .filter((e) => e.source === screen.id)
        .map((e) => ({
          edge: e,
          hotspot: parseEdgeHotspot(e.condition),
          targetScreen: allScreens.find((s) => s.id === e.target) ?? null,
        }))
        .filter((x) => Boolean(x.targetScreen)),
    [edges, screen.id, allScreens]
  );

  const hotspotEdges = useMemo(
    () => outgoingEdges.filter((x) => Boolean(x.hotspot)),
    [outgoingEdges]
  );

  const metaDirty =
    titleDraft !== screen.title ||
    routeDraft !== screen.route ||
    summaryDraft !== screen.summary;
  const htmlDirty = htmlDraft !== (screen.htmlCode ?? "");
  const statesDirty = JSON.stringify(statesDraft) !== JSON.stringify(screen.states);

  const activeMeasure = hoveredMeasure ?? lockedMeasure;

  // Publish live screen & selected UI element focus to Astmora host AI
  useEffect(() => {
    const details: Record<string, string> = {
      项目ID: projectId,
      迭代ID: epicId,
      精审原型屏: `${screen.title} (${screen.id} · ${screen.route})`,
      当前模式: mode,
    };
    if (lockedMeasure) {
      details["已选中UI元素"] = `${lockedMeasure.inspectKey} <${lockedMeasure.tag}> (${lockedMeasure.width}×${lockedMeasure.height})`;
    }
    publishStudioContext({
      subtitle: `交互精审 · ${screen.title}`,
      details,
    });
  }, [projectId, epicId, screen.id, screen.title, screen.route, mode, lockedMeasure]);
  const showingRelative =
    mode === "redline" &&
    lockedMeasure !== null &&
    hoveredMeasure !== null &&
    (lockedMeasure.left !== hoveredMeasure.left ||
      lockedMeasure.top !== hoveredMeasure.top ||
      lockedMeasure.width !== hoveredMeasure.width ||
      lockedMeasure.height !== hoveredMeasure.height);

  const relativeGuides = useMemo(() => {
    if (!showingRelative || !lockedMeasure || !hoveredMeasure) return [];
    return computeRelativeGuides(lockedMeasure, hoveredMeasure);
  }, [showingRelative, lockedMeasure, hoveredMeasure]);

  const navigateWithHistory = (targetScreenId: string) => {
    if (targetScreenId === screen.id) return;
    if (!allScreens.some((s) => s.id === targetScreenId)) return;
    setNavHistory((prev) => [...prev.slice(-15), screen.id]);
    onSelectScreen(targetScreenId);
  };

  const navigateBack = () => {
    if (navHistory.length === 0) return;
    const prevId = navHistory[navHistory.length - 1];
    setNavHistory((prev) => prev.slice(0, -1));
    onSelectScreen(prevId);
  };

  const measureDomElement = (target: HTMLElement): RedlineMeasurement | null => {
    const stage = stageRef.current;
    if (!stage || target === stage) return null;
    const inspectNode = (target.closest("[data-inspect]") as HTMLElement | null) ?? target;
    if (!stage.contains(inspectNode) || inspectNode === stage) return null;

    const stageRect = stage.getBoundingClientRect();
    const elRect = inspectNode.getBoundingClientRect();
    const cs = window.getComputedStyle(inspectNode);

    const left = Math.max(0, Math.round(elRect.left - stageRect.left));
    const top = Math.max(0, Math.round(elRect.top - stageRect.top));
    const width = Math.round(elRect.width);
    const height = Math.round(elRect.height);
    const rightGap = Math.max(0, Math.round(stageRect.right - elRect.right));
    const bottomGap = Math.max(0, Math.round(stageRect.bottom - elRect.bottom));

    const hexColor = rgbToHex(cs.color);
    const hexBg =
      cs.backgroundColor === "rgba(0, 0, 0, 0)" ? "transparent" : rgbToHex(cs.backgroundColor);

    const cssSnippet = [
      `width: ${width}px;`,
      `height: ${height}px;`,
      `font-size: ${cs.fontSize};`,
      `font-weight: ${cs.fontWeight};`,
      `color: ${hexColor};`,
      `background: ${hexBg};`,
      `border-radius: ${cs.borderRadius};`,
      `padding: ${cs.padding};`,
    ].join("\n");

    const tailwindHint = `w-[${width}px] h-[${height}px] text-[${cs.fontSize}] rounded-[${cs.borderRadius}] text-[${hexColor}]`;

    return {
      tag: inspectNode.tagName.toLowerCase(),
      inspectKey: inspectNode.getAttribute("data-inspect") ?? inspectNode.tagName.toLowerCase(),
      left,
      top,
      width,
      height,
      rightGap,
      bottomGap,
      fontSize: cs.fontSize,
      fontWeight: cs.fontWeight,
      color: hexColor,
      backgroundColor: hexBg,
      borderRadius: cs.borderRadius,
      padding: cs.padding,
      cssSnippet,
      tailwindHint,
    };
  };

  const handleStageMouseMove = (e: React.MouseEvent<HTMLDivElement>) => {
    if (mode !== "redline" || isIframeSandbox) return;
    const m = measureDomElement(e.target as HTMLElement);
    if (m) setHoveredMeasure(m);
  };

  const handleHotspotPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (mode !== "hotspot" || !canWrite) return;
    if ((e.target as HTMLElement)?.closest("[data-hotspot-ui='1']")) return;
    const stage = stageRef.current;
    if (!stage) return;
    const rect = stage.getBoundingClientRect();
    const px = Math.max(0, Math.min(100, ((e.clientX - rect.left) / rect.width) * 100));
    const py = Math.max(0, Math.min(100, ((e.clientY - rect.top) / rect.height) * 100));
    setHotspotDrag({ startX: px, startY: py, curX: px, curY: py });
  };

  const handleHotspotPointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    if (!hotspotDrag) return;
    const stage = stageRef.current;
    if (!stage) return;
    const rect = stage.getBoundingClientRect();
    const px = Math.max(0, Math.min(100, ((e.clientX - rect.left) / rect.width) * 100));
    const py = Math.max(0, Math.min(100, ((e.clientY - rect.top) / rect.height) * 100));
    setHotspotDrag((prev) => (prev ? { ...prev, curX: px, curY: py } : null));
  };

  const handleHotspotPointerUp = () => {
    if (!hotspotDrag) return;
    const { startX, startY, curX, curY } = hotspotDrag;
    setHotspotDrag(null);
    const dx = Math.abs(curX - startX);
    const dy = Math.abs(curY - startY);
    const defaultTarget = allScreens.find((s) => s.id !== screen.id)?.id ?? "";
    if (dx >= 4 && dy >= 3) {
      const x = Math.round(Math.min(startX, curX));
      const y = Math.round(Math.min(startY, curY));
      const w = Math.max(6, Math.min(100 - x, Math.round(dx)));
      const h = Math.max(4, Math.min(100 - y, Math.round(dy)));
      setDraftHotspot({ x, y, w, h, targetId: defaultTarget, label: "点击跳转" });
    } else {
      const w = 34;
      const h = 9;
      const x = Math.round(Math.max(2, Math.min(100 - w - 2, startX - w / 2)));
      const y = Math.round(Math.max(2, Math.min(100 - h - 2, startY - h / 2)));
      setDraftHotspot({ x, y, w, h, targetId: defaultTarget, label: "点击跳转" });
    }
  };

  const handleStageClick = (e: React.MouseEvent<HTMLDivElement>) => {
    const stage = stageRef.current;
    if (!stage) return;

    if (mode === "redline" && !isIframeSandbox) {
      e.preventDefault();
      e.stopPropagation();
      const m = measureDomElement(e.target as HTMLElement);
      if (m) setLockedMeasure(m);
      return;
    }

    if (mode === "hotspot") {
      return;
    }

    if (mode === "pin") {
      if (!canWrite) {
        notifyToast("当前账号为只读访客，无法新增批注图钉", "warning");
        return;
      }
      e.preventDefault();
      e.stopPropagation();
      const rect = stage.getBoundingClientRect();
      const x = Math.round(((e.clientX - rect.left) / rect.width) * 100);
      const y = Math.round(((e.clientY - rect.top) / rect.height) * 100);
      setDraftPinPos({ x: Math.max(4, Math.min(96, x)), y: Math.max(4, Math.min(96, y)) });
      setDraftPinText("");
    }
  };

  const copyText = (key: string, text: string) => {
    void navigator.clipboard?.writeText(text);
    setCopiedKey(key);
    notifyToast("已复制到剪贴板", "success");
    setTimeout(() => setCopiedKey(null), 1600);
  };

  const submitPin = () => {
    if (!draftPinPos || !draftPinText.trim()) return;
    const roleLabelMap = { pm: "产品经理", ui: "UI 设计师", dev: "研发工程师", qa: "测试工程师" };
    onAddPin({
      screenId: screen.id,
      xPercent: draftPinPos.x,
      yPercent: draftPinPos.y,
      authorRole: draftAuthorRole,
      authorName: roleLabelMap[draftAuthorRole],
      content: draftPinText.trim(),
      resolved: false,
    });
    setDraftPinPos(null);
    setDraftPinText("");
  };

  const saveMetadata = async () => {
    if (!canWrite || savingDraft) return;
    setSavingDraft(true);
    try {
      await onUpdateScreen(
        screen.id,
        {
          title: titleDraft.trim() || screen.title,
          route: routeDraft.trim() || screen.route,
          summary: summaryDraft,
        },
        "更新页面元信息"
      );
      notifyToast("已保存页面规格信息", "success");
    } finally {
      setSavingDraft(false);
    }
  };

  const saveHtmlCode = async (note = "编辑页面活代码") => {
    if (!canWrite || savingDraft) return;
    setSavingDraft(true);
    try {
      await onUpdateScreen(
        screen.id,
        { template: "live-html", htmlCode: htmlDraft, stale: false, staleReason: null },
        note
      );
      notifyToast("已保存原型 HTML 并记录版本快照", "success");
    } finally {
      setSavingDraft(false);
    }
  };

  const saveVisualBlocks = async () => {
    if (!canWrite || savingDraft || sectionsDraft.length === 0) return;
    if (htmlDraft.trim() && !sectionsLiveActive && (screen.customSections?.length ?? 0) === 0) {
      const ok = await confirmDialog({
        title: "使用积木覆盖当前自定义 HTML？",
        description: "当前页面包含手写或 AI 生成的 HTML，保存积木编译结果将替换它（历史版本可随时回滚）。",
        confirmLabel: "确认编译覆盖",
      });
      if (!ok) return;
    }
    setSavingDraft(true);
    try {
      const compiled = compileVisualSectionsToHtml(
        titleDraft || screen.title,
        routeDraft || screen.route,
        screen.viewport,
        sectionsDraft
      );
      setHtmlDraft(compiled);
      setSectionsLiveActive(false);
      await onUpdateScreen(
        screen.id,
        {
          template: "live-html",
          customSections: sectionsDraft,
          htmlCode: compiled,
          stale: false,
          staleReason: null,
        },
        `可视化积木编译 (${sectionsDraft.length} 个区块)`
      );
      notifyToast("可视化积木已编译为交互活原型并保存快照", "success");
    } finally {
      setSavingDraft(false);
    }
  };

  const saveHotspot = async () => {
    if (!draftHotspot || !draftHotspot.targetId || !onSaveHotspotEdge) return;
    await onSaveHotspotEdge(
      screen.id,
      draftHotspot.targetId,
      draftHotspot.label.trim() || "热区跳转",
      serializeEdgeHotspot({
        x: draftHotspot.x,
        y: draftHotspot.y,
        w: draftHotspot.w,
        h: draftHotspot.h,
      }),
      draftHotspot.edgeId
    );
    setDraftHotspot(null);
    notifyToast(
      draftHotspot.edgeId ? "已更新交互热点热区" : "已绑定交互热点热区并同步画布连线",
      "success"
    );
  };

  const saveStates = async () => {
    if (!canWrite || savingDraft) return;
    setSavingDraft(true);
    try {
      await onUpdateScreen(screen.id, { states: statesDraft }, "更新 4 态交互规范");
      notifyToast("已保存页面 4 态规范", "success");
    } finally {
      setSavingDraft(false);
    }
  };

  const togglePrdLink = async (blockId: string) => {
    if (!canWrite) return;
    const exists = screen.linkedBlockIds.includes(blockId);
    const nextIds = exists
      ? screen.linkedBlockIds.filter((x) => x !== blockId)
      : [...screen.linkedBlockIds, blockId];
    await onUpdateScreen(screen.id, { linkedBlockIds: nextIds });
  };

  const dispatchToAstmora = (instruction: string, label?: string) => {
    const linked = linkedPrdBlocks.map((b) => b.id).join(", ") || "无";
    const fullPrompt = `请先阅读 astmora-studio 的 SKILL.md，通过 Skill + CLI（\`astmora app call astmora-studio <method>\` 或在线 \`/api/rpc\`）改造项目 ${projectId} 迭代 ${epicId} 的页面「${screen.title}」(screenId=${screen.id}, route=${screen.route}, viewport=${screen.viewport}, 关联 PRD=${linked})。\n修改要求：${instruction}\n设计规范：请使用现代简洁的 Apple/Linear 风格布局，使用 --studio-brand / --studio-radius CSS 变量并保留 data-inspect 属性。完成后调用 studio_upsert_screen 写回完整 htmlCode，画布会自动实时刷新。`;
    onCopyAgentTask(fullPrompt, label || `已派发「${screen.title}」AI 原型修改任务`);
    setAgentTaskNote("");
  };

  const dispatchElementPrompt = (measure: RedlineMeasurement, instruction: string) => {
    const clean = instruction.trim();
    if (!clean) return;
    const snippet = measure.outerHtmlSnippet ? `\n选中元素 HTML 片段：${measure.outerHtmlSnippet}` : "";
    dispatchToAstmora(
      `请精准局部修改元素 \`data-inspect="${measure.inspectKey}"\`（<${measure.tag}>，当前尺寸 ${measure.width}×${measure.height}，色值 ${measure.color} / 背景 ${measure.backgroundColor}）：\n${clean}${snippet}\n请保持页面其余结构稳定，仅优化该目标区域。`,
      `已派发元素「${measure.inspectKey}」AI 局部修改任务`
    );
    setElementAiPrompt("");
  };

  const latestVersion =
    screen.revisions[screen.revisions.length - 1]?.version ?? screen.version ?? 1;
  const presetsForViewport = getTemplatesForViewport(screen.viewport);

  const stageSizeClass = isDesktop
    ? stageScaleWide
      ? "w-[900px] h-[560px] rounded-xl"
      : "w-[740px] h-[520px] rounded-xl"
    : stageScaleWide
      ? "w-[390px] h-[640px] rounded-[28px]"
      : "w-[360px] h-[610px] rounded-[26px]";

  const currentIdx = allScreens.findIndex((s) => s.id === screen.id);

  if (presentMode) {
    return (
      <div className="fixed inset-0 z-[60] bg-[#0c0f15] text-white flex flex-col overflow-hidden select-none">
        <div className="px-5 py-3 border-b border-white/10 bg-[#121620]/90 backdrop-blur-md flex flex-wrap items-center justify-between gap-3 shrink-0">
          <div className="flex items-center gap-2.5 min-w-0">
            <span className="px-2 py-0.5 rounded-md bg-[var(--accent)] text-white text-[11px] font-semibold">
              原型演示
            </span>
            <span className="font-semibold text-sm truncate">{screen.title}</span>
            <span className="text-xs font-mono text-white/50">
              {currentIdx >= 0 ? `${currentIdx + 1} / ${allScreens.length}` : ""} · {screen.route}
            </span>
          </div>

          <div className="flex items-center gap-2 flex-wrap text-xs">
            <div className="inline-flex items-center gap-0.5 rounded-lg bg-white/8 p-0.5">
              {PREVIEW_STATE_META.map((st, i) => (
                <button
                  key={st.id}
                  type="button"
                  onClick={() => setPreviewState(st.id)}
                  className={`px-2 py-1 rounded-md text-[11px] transition ${
                    previewState === st.id
                      ? "bg-[var(--accent)] text-white font-semibold"
                      : "text-white/65 hover:text-white"
                  }`}
                >
                  {i + 1}.{st.label}
                </button>
              ))}
            </div>
            <button
              type="button"
              onClick={() => setShowHotspotsHint((v) => !v)}
              className={`px-2.5 py-1 rounded-lg border text-[11px] inline-flex items-center gap-1 transition ${
                showHotspotsHint
                  ? "border-sky-400/50 bg-sky-500/20 text-sky-200"
                  : "border-white/15 bg-white/5 text-white/65"
              }`}
            >
              <Eye className="w-3.5 h-3.5" />
              热区提示 (H)
            </button>
            {!initialPresent && (
              <button
                type="button"
                onClick={() => setPresentMode(false)}
                className="px-2.5 py-1 rounded-lg border border-white/15 bg-white/8 hover:bg-white/15 text-[11.5px]"
              >
                返回精审
              </button>
            )}
            <button
              type="button"
              onClick={onClose}
              className="px-2.5 py-1 rounded-lg bg-white/10 hover:bg-white/20 text-[11.5px] inline-flex items-center gap-1"
            >
              <X className="w-3.5 h-3.5" />
              退出 (Esc)
            </button>
          </div>
        </div>

        <div className="flex-1 flex flex-col items-center justify-center p-5 overflow-auto gap-4">
          <div
            className={
              isDesktop
                ? "rounded-2xl bg-[#181b22] p-2.5 shadow-[0_32px_90px_-20px_rgba(0,0,0,0.85)] border border-white/15"
                : "rounded-[38px] bg-[#181b22] p-3 shadow-[0_32px_90px_-20px_rgba(0,0,0,0.85)] border border-white/15"
            }
          >
            {isDesktop && (
              <div className="flex items-center gap-1.5 px-2 pb-2 text-[10px] text-white/45">
                <span className="w-2.5 h-2.5 rounded-full bg-rose-400/80" />
                <span className="w-2.5 h-2.5 rounded-full bg-amber-400/80" />
                <span className="w-2.5 h-2.5 rounded-full bg-emerald-400/80" />
                <span className="ml-2 font-mono">{screen.route}</span>
              </div>
            )}
            <div
              className={`relative overflow-hidden bg-white ${
                isDesktop ? "w-[960px] max-w-[90vw] h-[600px] rounded-xl" : "w-[375px] h-[660px] rounded-[28px]"
              }`}
            >
              <LiveScreenRenderer
                screen={previewScreen}
                tokens={tokens}
                interactive
                previewState={previewState}
                onResetPreviewState={() => setPreviewState("normal")}
                onNavigate={(targetId) => navigateWithHistory(targetId)}
              />
              {hotspotEdges.map(({ edge, hotspot, targetScreen }) =>
                hotspot && targetScreen ? (
                  <button
                    key={edge.id}
                    type="button"
                    onClick={() => navigateWithHistory(targetScreen.id)}
                    title={`${edge.label} → ${targetScreen.title}`}
                    style={{
                      left: `${hotspot.x}%`,
                      top: `${hotspot.y}%`,
                      width: `${hotspot.w}%`,
                      height: `${hotspot.h}%`,
                    }}
                    className={`absolute z-30 rounded-lg cursor-pointer transition flex items-center justify-center ${
                      showHotspotsHint
                        ? "border-2 border-sky-400 bg-sky-400/20 hover:bg-sky-400/35 shadow-[0_0_0_3px_rgba(56,189,248,0.2)]"
                        : "bg-transparent hover:bg-sky-400/15"
                    }`}
                  >
                    {showHotspotsHint && (
                      <span className="px-1.5 py-0.5 rounded bg-sky-600 text-white text-[10px] font-semibold shadow-sm truncate max-w-full">
                        {edge.label} → {targetScreen.title}
                      </span>
                    )}
                  </button>
                ) : null
              )}
            </div>
          </div>

          <div className="flex flex-wrap items-center justify-center gap-2 text-xs">
            {navHistory.length > 0 && (
              <button
                type="button"
                onClick={navigateBack}
                className="px-3 py-1.5 rounded-lg bg-white/10 hover:bg-white/20 inline-flex items-center gap-1"
              >
                <ArrowLeft className="w-3.5 h-3.5" />
                返回上一页
              </button>
            )}
            {allScreens.length > 1 && (
              <>
                <button
                  type="button"
                  onClick={() =>
                    onSelectScreen(
                      allScreens[(currentIdx - 1 + allScreens.length) % allScreens.length].id
                    )
                  }
                  className="px-3 py-1.5 rounded-lg bg-white/8 hover:bg-white/15 text-white/80"
                >
                  ← 上一屏
                </button>
                <button
                  type="button"
                  onClick={() =>
                    onSelectScreen(allScreens[(currentIdx + 1) % allScreens.length].id)
                  }
                  className="px-3 py-1.5 rounded-lg bg-white/8 hover:bg-white/15 text-white/80"
                >
                  下一屏 →
                </button>
              </>
            )}
            {outgoingEdges.map(({ edge, targetScreen }) => (
              <button
                key={edge.id}
                type="button"
                onClick={() => targetScreen && navigateWithHistory(targetScreen.id)}
                className="px-3 py-1.5 rounded-lg bg-[var(--accent)] hover:opacity-90 text-white font-medium inline-flex items-center gap-1"
              >
                {edge.label || "跳转"}
                <ArrowRight className="w-3.5 h-3.5" />
                {targetScreen?.title}
              </button>
            ))}
          </div>
        </div>
      </div>
    );
  }

  return (
    <div
      className="fixed inset-0 z-50 bg-black/65 backdrop-blur-[2px] flex items-center justify-center p-3 md:p-4"
      onClick={onClose}
    >
      <div
        onClick={(e) => e.stopPropagation()}
        className="bg-[var(--card)] text-[var(--text)] w-full max-w-[1380px] h-[94vh] rounded-2xl shadow-2xl border border-[var(--line-strong)] flex flex-col overflow-hidden"
      >
        {/* Top bar */}
        <div className="px-4 py-2.5 border-b border-[var(--line)] bg-[var(--panel)] flex flex-wrap items-center justify-between gap-2.5 shrink-0">
          <div className="flex items-center gap-2 min-w-0">
            {navHistory.length > 0 && (
              <button
                type="button"
                onClick={navigateBack}
                title="返回上一浏览页面"
                className="studio-btn-secondary !h-8 !px-2 text-xs shrink-0"
              >
                <ArrowLeft className="w-3.5 h-3.5" />
                返回
              </button>
            )}

            <select
              value={screen.id}
              onChange={(e) => {
                setNavHistory([]);
                onSelectScreen(e.target.value);
              }}
              className="studio-select !h-8 text-xs font-semibold max-w-[260px]"
            >
              {allScreens.map((s) => (
                <option key={s.id} value={s.id}>
                  {s.title} ({s.route})
                </option>
              ))}
            </select>

            <span className="text-[11px] px-2 py-0.5 rounded-full bg-[var(--accent-soft)] text-[var(--accent)] font-mono font-semibold shrink-0">
              v{latestVersion}
            </span>

            {/* Viewport switcher */}
            <div className="flex items-center bg-[var(--surface-subtle)] border border-[var(--line)] rounded-lg p-0.5 text-[11px] shrink-0">
              <button
                type="button"
                disabled={!canWrite}
                onClick={() => void onUpdateScreen(screen.id, { viewport: "mobile" })}
                className={`px-2 py-1 rounded flex items-center gap-1 transition-colors ${
                  !isDesktop
                    ? "bg-[var(--accent)] text-white font-medium"
                    : "text-[var(--muted)] hover:text-[var(--text)]"
                }`}
              >
                <Smartphone className="w-3 h-3" />
                手机
              </button>
              <button
                type="button"
                disabled={!canWrite}
                onClick={() => void onUpdateScreen(screen.id, { viewport: "desktop" })}
                className={`px-2 py-1 rounded flex items-center gap-1 transition-colors ${
                  isDesktop
                    ? "bg-[var(--accent)] text-white font-medium"
                    : "text-[var(--muted)] hover:text-[var(--text)]"
                }`}
              >
                <Monitor className="w-3 h-3" />
                PC
              </button>
            </div>

            <button
              type="button"
              onClick={() => setStageScaleWide((v) => !v)}
              className="studio-btn-ghost !h-7 !px-2 !text-[11px] font-mono hidden sm:inline-flex"
              title="切换预览画幅尺寸"
            >
              {isDesktop
                ? stageScaleWide
                  ? "900px"
                  : "740px"
                : stageScaleWide
                  ? "390px"
                  : "360px"}
            </button>
          </div>

          {/* 4-mode switcher */}
          <div className="flex items-center bg-[var(--surface-subtle)] border border-[var(--line)] rounded-xl p-1 gap-1">
            <button
              type="button"
              onClick={() => {
                setMode("interact");
                setDraftPinPos(null);
                setDraftHotspot(null);
              }}
              className={`px-2.5 py-1 rounded-lg text-xs font-medium flex items-center gap-1.5 transition ${
                mode === "interact"
                  ? "bg-[var(--accent)] text-white"
                  : "text-[var(--muted)] hover:bg-[var(--panel)] hover:text-[var(--text)]"
              }`}
            >
              <Hand className="w-3.5 h-3.5" />
              交互体验
            </button>
            <button
              type="button"
              onClick={() => {
                setMode("hotspot");
                setDraftPinPos(null);
              }}
              className={`px-2.5 py-1 rounded-lg text-xs font-medium flex items-center gap-1.5 transition ${
                mode === "hotspot"
                  ? "bg-sky-600 text-white"
                  : "text-[var(--muted)] hover:bg-[var(--panel)] hover:text-[var(--text)]"
              }`}
            >
              <MousePointerClick className="w-3.5 h-3.5" />
              热点跳转 ({hotspotEdges.length})
            </button>
            <button
              type="button"
              onClick={() => {
                setMode("pin");
                setDraftHotspot(null);
                setRightTab("inspect");
              }}
              className={`px-2.5 py-1 rounded-lg text-xs font-medium flex items-center gap-1.5 transition ${
                mode === "pin"
                  ? "bg-[var(--accent)] text-white"
                  : "text-[var(--muted)] hover:bg-[var(--panel)] hover:text-[var(--text)]"
              }`}
            >
              <MapPin className="w-3.5 h-3.5" />
              图钉 ({screenPins.filter((p) => !p.resolved).length})
            </button>
            <button
              type="button"
              onClick={() => {
                setMode("redline");
                setDraftHotspot(null);
                setRightTab("inspect");
              }}
              className={`px-2.5 py-1 rounded-lg text-xs font-medium flex items-center gap-1.5 transition ${
                mode === "redline"
                  ? "bg-rose-600 text-white"
                  : "text-[var(--muted)] hover:bg-[var(--panel)] hover:text-[var(--text)]"
              }`}
            >
              <Ruler className="w-3.5 h-3.5" />
              红线 (A↔B)
            </button>
          </div>

          <div className="flex items-center gap-1.5 shrink-0">
            <button
              type="button"
              onClick={() => setPresentMode(true)}
              className="studio-btn-primary !h-8 !px-2.5 !text-xs"
              title="全屏沉浸式演示模式（支持方向键切换与点击热区跳转）"
            >
              <Play className="w-3 h-3" />
              沉浸演示
            </button>
            <button
              type="button"
              title="关闭 (Esc)"
              onClick={onClose}
              className="p-1.5 rounded-lg hover:bg-[var(--surface-subtle)] text-[var(--muted)] hover:text-[var(--text)]"
            >
              <X className="w-5 h-5" />
            </button>
          </div>
        </div>

        {/* Stale warning banner */}
        {screen.stale && (
          <div className="px-4 py-2 bg-amber-500/12 border-b border-amber-500/25 flex flex-wrap items-center justify-between gap-2 text-xs text-amber-700 dark:text-amber-300 shrink-0">
            <span className="flex items-center gap-1.5 font-medium">
              <AlertTriangle className="w-4 h-4 text-amber-500 shrink-0" />
              上游变更提醒：{screen.staleReason || "关联的 PRD 规则已更新，当前页面需要同步"}
            </span>
            <div className="flex items-center gap-2">
              <button
                type="button"
                onClick={() =>
                  dispatchToAstmora(
                    `上游 PRD 已更新（${screen.staleReason || "请读取关联 PRD 最新规则"}），请按最新 PRD 同步更新本页 htmlCode。`
                  )
                }
                className="px-3 py-1 rounded-lg bg-amber-600 hover:bg-amber-700 text-white font-semibold flex items-center gap-1"
              >
                <Copy className="w-3 h-3" />
                复制同步指令给 Agent
              </button>
              {canWrite && (
                <button
                  type="button"
                  onClick={() => onMarkScreenSynced(screen.id)}
                  className="px-2.5 py-1 rounded-lg border border-amber-500/35 bg-[var(--panel)] text-amber-700 dark:text-amber-300 font-medium flex items-center gap-1 hover:bg-amber-500/10"
                >
                  <RefreshCw className="w-3 h-3" />
                  标为已同步
                </button>
              )}
            </div>
          </div>
        )}

        {/* Main body */}
        <div className="flex-1 flex min-h-0 overflow-hidden">
          {/* Center preview stage */}
          <div className="flex-1 bg-[var(--canvas-bg)] flex flex-col items-center justify-between p-4 overflow-auto relative min-w-0">
            {/* Top Stage Bar: 4-State Preview Switcher & Hint */}
            <div className="w-full flex flex-wrap items-center justify-between gap-2 mb-2 shrink-0">
              <div className="inline-flex items-center gap-1 rounded-xl border border-[var(--line)] bg-[var(--panel)] p-1 text-[11.5px]">
                <span className="px-2 text-[var(--muted)] font-medium">4 态舞台预览:</span>
                {PREVIEW_STATE_META.map((st) => (
                  <button
                    key={st.id}
                    type="button"
                    onClick={() => setPreviewState(st.id)}
                    className={`px-2.5 py-0.5 rounded-lg transition ${
                      previewState === st.id
                        ? st.id === "error"
                          ? "bg-rose-600 text-white font-semibold"
                          : "bg-[var(--accent)] text-white font-semibold"
                        : "text-[var(--muted)] hover:text-[var(--text)]"
                    }`}
                  >
                    {st.label}
                  </button>
                ))}
              </div>

              <span className="text-[11.5px] text-[var(--muted)]">
                {mode === "interact" && "可实时交互体验原型 · 点击蓝框热区可跳转下一页 (按 H 显隐热区)"}
                {mode === "hotspot" && "按住鼠标直接在画面上拖拉框选热区，或点击已有蓝框二次编辑"}
                {mode === "pin" && "点击画面任意坐标扎编号图钉，支持一键转 Bug 单"}
                {mode === "redline" &&
                  (lockedMeasure
                    ? "已锁定元素 A（蓝框）· 悬停元素 B（红框）测 A↔B 间距"
                    : "悬停看四边距离，单击锁定元素 A 再悬停 B 测相对间距")}
              </span>
            </div>

            {/* Device / Browser Frame */}
            <div className="my-auto py-1">
              <div
                className={
                  isDesktop
                    ? "rounded-2xl bg-[#1a1a1e] p-2 shadow-2xl border border-black/25"
                    : "rounded-[34px] bg-[#1a1a1e] p-2.5 shadow-2xl border border-black/25"
                }
              >
                {isDesktop && (
                  <div className="flex items-center gap-1.5 px-2 pb-1.5 text-[10px] text-neutral-400">
                    <span className="w-2.5 h-2.5 rounded-full bg-red-400" />
                    <span className="w-2.5 h-2.5 rounded-full bg-amber-400" />
                    <span className="w-2.5 h-2.5 rounded-full bg-emerald-400" />
                    <span className="ml-2 font-mono opacity-80">{routeDraft || screen.route}</span>
                  </div>
                )}
                <div
                  ref={stageRef}
                  onMouseMove={handleStageMouseMove}
                  onMouseLeave={() => mode === "redline" && setHoveredMeasure(null)}
                  onPointerDown={handleHotspotPointerDown}
                  onPointerMove={handleHotspotPointerMove}
                  onPointerUp={handleHotspotPointerUp}
                  onClickCapture={handleStageClick}
                  className={`relative overflow-hidden bg-white transition-all ${stageSizeClass} ${
                    mode === "pin" || mode === "hotspot"
                      ? "cursor-crosshair"
                      : mode === "redline"
                        ? "cursor-pointer"
                        : ""
                  }`}
                >
                  <LiveScreenRenderer
                    screen={previewScreen}
                    tokens={tokens}
                    interactive={mode === "interact"}
                    redlineEnabled={mode === "redline"}
                    previewState={previewState}
                    onResetPreviewState={() => setPreviewState("normal")}
                    onSandboxRedlineHover={(m) => setHoveredMeasure(m)}
                    onSandboxRedlineLock={(m) => setLockedMeasure(m)}
                    onNavigate={(targetId) => navigateWithHistory(targetId)}
                  />

                  {(mode === "pin" || mode === "hotspot") && isIframeSandbox && (
                    <div className="absolute inset-0 z-20 cursor-crosshair bg-transparent" />
                  )}

                  {/* Interactive Clickable Hotspot Overlays */}
                  {(mode === "interact" || mode === "hotspot") &&
                    hotspotEdges.map(({ edge, hotspot, targetScreen }) =>
                      hotspot && targetScreen ? (
                        <div
                          key={edge.id}
                          data-hotspot-ui="1"
                          onClick={(e) => {
                            e.stopPropagation();
                            if (mode === "interact") {
                              navigateWithHistory(targetScreen.id);
                            } else if (mode === "hotspot" && canWrite) {
                              setDraftHotspot({
                                edgeId: edge.id,
                                x: hotspot.x,
                                y: hotspot.y,
                                w: hotspot.w,
                                h: hotspot.h,
                                targetId: targetScreen.id,
                                label: edge.label,
                              });
                            }
                          }}
                          title={
                            mode === "hotspot"
                              ? `点击编辑热区：${edge.label} → ${targetScreen.title}`
                              : `${edge.label} → ${targetScreen.title}`
                          }
                          style={{
                            left: `${hotspot.x}%`,
                            top: `${hotspot.y}%`,
                            width: `${hotspot.w}%`,
                            height: `${hotspot.h}%`,
                          }}
                          className={`absolute z-30 rounded-lg transition flex items-center justify-center ${
                            mode === "hotspot" || showHotspotsHint
                              ? "border-2 border-sky-500 bg-sky-500/18 hover:bg-sky-500/30 cursor-pointer"
                              : "bg-transparent hover:bg-sky-500/15 cursor-pointer"
                          }`}
                        >
                          {(mode === "hotspot" || showHotspotsHint) && (
                            <span className="px-1.5 py-0.5 rounded bg-sky-600 text-white text-[9.5px] font-semibold shadow-xs truncate max-w-full flex items-center gap-1">
                              <span>{edge.label} → {targetScreen.title}</span>
                              {mode === "hotspot" && canWrite && onDeleteEdge && (
                                <button
                                  type="button"
                                  title="删除此热点连线"
                                  onClick={(ev) => {
                                    ev.stopPropagation();
                                    void onDeleteEdge(edge.id);
                                  }}
                                  className="hover:text-rose-200 ml-0.5"
                                >
                                  <Trash2 className="w-2.5 h-2.5" />
                                </button>
                              )}
                            </span>
                          )}
                        </div>
                      ) : null
                    )}

                  {/* Live Drag-to-Draw Marquee Preview */}
                  {hotspotDrag && mode === "hotspot" && (
                    <div
                      style={{
                        left: `${Math.min(hotspotDrag.startX, hotspotDrag.curX)}%`,
                        top: `${Math.min(hotspotDrag.startY, hotspotDrag.curY)}%`,
                        width: `${Math.abs(hotspotDrag.curX - hotspotDrag.startX)}%`,
                        height: `${Math.abs(hotspotDrag.curY - hotspotDrag.startY)}%`,
                      }}
                      className="absolute z-35 rounded-lg border-2 border-sky-500 bg-sky-500/20 pointer-events-none"
                    />
                  )}

                  {/* Draft Hotspot Box + Config Popover */}
                  {draftHotspot && mode === "hotspot" && (
                    <>
                      <div
                        style={{
                          left: `${draftHotspot.x}%`,
                          top: `${draftHotspot.y}%`,
                          width: `${draftHotspot.w}%`,
                          height: `${draftHotspot.h}%`,
                        }}
                        className="absolute z-30 rounded-lg border-2 border-dashed border-sky-500 bg-sky-500/25 pointer-events-none"
                      />
                      <div
                        data-hotspot-ui="1"
                        onClick={(e) => e.stopPropagation()}
                        className="absolute z-40 left-3 right-3 bottom-3 bg-[var(--card)] text-[var(--text)] rounded-xl shadow-2xl border border-[var(--line-strong)] p-3 space-y-2 text-xs"
                      >
                        <div className="flex items-center justify-between font-semibold">
                          <span>
                            {draftHotspot.edgeId ? "编辑跳转热区" : "配置跳转热区"} ({draftHotspot.x}%, {draftHotspot.y}%)
                          </span>
                          <span className="font-mono text-[10.5px] text-[var(--muted)]">
                            {draftHotspot.w}% × {draftHotspot.h}%
                          </span>
                        </div>
                        <div className="grid grid-cols-2 gap-2">
                          <select
                            value={draftHotspot.targetId}
                            onChange={(e) =>
                              setDraftHotspot({ ...draftHotspot, targetId: e.target.value })
                            }
                            className="studio-select !h-7 !text-[11px]"
                          >
                            <option value="">选择目标跳转页...</option>
                            {allScreens
                              .filter((s) => s.id !== screen.id)
                              .map((s) => (
                                <option key={s.id} value={s.id}>
                                  {s.title} ({s.route})
                                </option>
                              ))}
                          </select>
                          <input
                            value={draftHotspot.label}
                            onChange={(e) =>
                              setDraftHotspot({ ...draftHotspot, label: e.target.value })
                            }
                            placeholder="触发动作（如：点击提交）"
                            className="studio-input !h-7 !text-[11px]"
                          />
                        </div>
                        <div className="grid grid-cols-2 gap-2 text-[10.5px] text-[var(--muted)]">
                          <label className="flex items-center gap-1.5">
                            宽度
                            <input
                              type="range"
                              min={10}
                              max={96}
                              value={draftHotspot.w}
                              onChange={(e) =>
                                setDraftHotspot({ ...draftHotspot, w: Number(e.target.value) })
                              }
                              className="flex-1 accent-sky-500"
                            />
                          </label>
                          <label className="flex items-center gap-1.5">
                            高度
                            <input
                              type="range"
                              min={5}
                              max={45}
                              value={draftHotspot.h}
                              onChange={(e) =>
                                setDraftHotspot({ ...draftHotspot, h: Number(e.target.value) })
                              }
                              className="flex-1 accent-sky-500"
                            />
                          </label>
                        </div>
                        <div className="flex justify-end gap-2">
                          <button
                            type="button"
                            onClick={() => setDraftHotspot(null)}
                            className="studio-btn-secondary !h-7 !text-xs"
                          >
                            取消
                          </button>
                          <button
                            type="button"
                            disabled={!draftHotspot.targetId}
                            onClick={() => void saveHotspot()}
                            className="studio-btn-primary !h-7 !text-xs disabled:opacity-45"
                          >
                            保存热区连线
                          </button>
                        </div>
                      </div>
                    </>
                  )}

                  {/* Redline overlay */}
                  {mode === "redline" && (
                    <div className="pointer-events-none absolute inset-0 z-30">
                      {lockedMeasure && (
                        <div
                          className="absolute border-2 border-[#2563eb] bg-[#2563eb]/10"
                          style={{
                            left: lockedMeasure.left,
                            top: lockedMeasure.top,
                            width: lockedMeasure.width,
                            height: lockedMeasure.height,
                          }}
                        >
                          <span className="absolute -top-5 left-0 bg-[#2563eb] text-white text-[10px] font-mono px-1.5 py-0.5 rounded whitespace-nowrap shadow-xs">
                            A: {lockedMeasure.width}×{lockedMeasure.height}
                          </span>
                        </div>
                      )}

                      {hoveredMeasure && (
                        <div
                          className="absolute border-[1.5px] border-[#ef4444] bg-[#ef4444]/10"
                          style={{
                            left: hoveredMeasure.left,
                            top: hoveredMeasure.top,
                            width: hoveredMeasure.width,
                            height: hoveredMeasure.height,
                          }}
                        >
                          <span className="absolute -top-5 right-0 bg-[#ef4444] text-white text-[10px] font-mono px-1.5 py-0.5 rounded whitespace-nowrap shadow-xs">
                            {showingRelative ? "B: " : ""}
                            {hoveredMeasure.width}×{hoveredMeasure.height}
                          </span>
                        </div>
                      )}

                      {showingRelative &&
                        relativeGuides.map((g, idx) =>
                          g.orientation === "v" ? (
                            <div
                              key={idx}
                              className="absolute border-l-[1.5px] border-[#ef4444]"
                              style={{ left: g.x, top: g.y, height: g.length }}
                            >
                              <span className="absolute top-1/2 left-1.5 -translate-y-1/2 bg-[#ef4444] text-white text-[9px] font-mono px-1 rounded shadow-xs whitespace-nowrap">
                                {g.label}px
                              </span>
                            </div>
                          ) : (
                            <div
                              key={idx}
                              className="absolute border-t-[1.5px] border-[#ef4444]"
                              style={{ left: g.x, top: g.y, width: g.length }}
                            >
                              <span className="absolute left-1/2 -top-4 -translate-x-1/2 bg-[#ef4444] text-white text-[9px] font-mono px-1 rounded shadow-xs whitespace-nowrap">
                                {g.label}px
                              </span>
                            </div>
                          )
                        )}

                      {!showingRelative && activeMeasure && (
                        <>
                          {activeMeasure.top > 0 && (
                            <div
                              className="absolute border-l border-dashed border-[#ef4444]"
                              style={{
                                left: activeMeasure.left + activeMeasure.width / 2,
                                top: 0,
                                height: activeMeasure.top,
                              }}
                            >
                              <span className="absolute top-1/2 left-1 -translate-y-1/2 bg-[#ef4444] text-white text-[9px] font-mono px-1 rounded">
                                {activeMeasure.top}
                              </span>
                            </div>
                          )}
                          {activeMeasure.left > 0 && (
                            <div
                              className="absolute border-t border-dashed border-[#ef4444]"
                              style={{
                                left: 0,
                                top: activeMeasure.top + activeMeasure.height / 2,
                                width: activeMeasure.left,
                              }}
                            >
                              <span className="absolute left-1/2 -top-4 -translate-x-1/2 bg-[#ef4444] text-white text-[9px] font-mono px-1 rounded">
                                {activeMeasure.left}
                              </span>
                            </div>
                          )}
                          {activeMeasure.rightGap > 0 && (
                            <div
                              className="absolute border-t border-dashed border-[#ef4444]"
                              style={{
                                left: activeMeasure.left + activeMeasure.width,
                                top: activeMeasure.top + activeMeasure.height / 2,
                                width: activeMeasure.rightGap,
                              }}
                            >
                              <span className="absolute left-1/2 -top-4 -translate-x-1/2 bg-[#ef4444] text-white text-[9px] font-mono px-1 rounded">
                                {activeMeasure.rightGap}
                              </span>
                            </div>
                          )}
                          {activeMeasure.bottomGap > 0 && (
                            <div
                              className="absolute border-l border-dashed border-[#ef4444]"
                              style={{
                                left: activeMeasure.left + activeMeasure.width / 2,
                                top: activeMeasure.top + activeMeasure.height,
                                height: activeMeasure.bottomGap,
                              }}
                            >
                              <span className="absolute top-1/2 left-1 -translate-y-1/2 bg-[#ef4444] text-white text-[9px] font-mono px-1 rounded">
                                {activeMeasure.bottomGap}
                              </span>
                            </div>
                          )}
                        </>
                      )}
                    </div>
                  )}

                  {/* Existing pins overlay */}
                  {mode !== "redline" &&
                    screenPins.map((pin, idx) => (
                      <div
                        key={pin.id}
                        title={`${pin.authorName}: ${pin.content}`}
                        className={`absolute -translate-x-1/2 -translate-y-1/2 z-30 w-6 h-6 rounded-full text-[11px] font-bold flex items-center justify-center shadow-md border-2 border-white ${
                          pin.resolved ? "bg-emerald-600 text-white" : "bg-rose-500 text-white"
                        }`}
                        style={{ left: `${pin.xPercent}%`, top: `${pin.yPercent}%` }}
                      >
                        {idx + 1}
                      </div>
                    ))}

                  {/* Draft pin popover */}
                  {draftPinPos && mode === "pin" && (
                    <div
                      onClick={(e) => e.stopPropagation()}
                      className="absolute z-40 left-3 right-3 bottom-4 bg-[var(--card)] text-[var(--text)] rounded-xl shadow-2xl border border-[var(--line-strong)] p-3 space-y-2"
                    >
                      <div className="flex items-center justify-between text-xs">
                        <span className="font-semibold">
                          新增图钉批注 ({draftPinPos.x}%, {draftPinPos.y}%)
                        </span>
                        <select
                          value={draftAuthorRole}
                          onChange={(e) =>
                            setDraftAuthorRole(e.target.value as "pm" | "ui" | "dev" | "qa")
                          }
                          className="studio-select !h-7 !text-[11px]"
                        >
                          <option value="pm">产品经理</option>
                          <option value="ui">UI 设计师</option>
                          <option value="dev">研发工程师</option>
                          <option value="qa">测试工程师</option>
                        </select>
                      </div>
                      <textarea
                        rows={2}
                        autoFocus
                        value={draftPinText}
                        onChange={(e) => setDraftPinText(e.target.value)}
                        placeholder="输入评审意见，例如：主按钮增加安全区留白 / 提交需带幂等键..."
                        className="studio-textarea text-xs"
                      />
                      <div className="flex justify-end gap-2">
                        <button
                          type="button"
                          onClick={() => setDraftPinPos(null)}
                          className="studio-btn-secondary !h-7 !text-xs"
                        >
                          取消
                        </button>
                        <button
                          type="button"
                          onClick={submitPin}
                          className="studio-btn-primary !h-7 !text-xs"
                        >
                          保存图钉
                        </button>
                      </div>
                    </div>
                  )}
                </div>
              </div>
            </div>

            {/* Flow Walkthrough Transitions + Agent Dispatch Bar */}
            <div className="w-full max-w-[740px] space-y-2 mt-2 shrink-0">
              {mode === "interact" && outgoingEdges.length > 0 && (
                <div className="flex flex-wrap items-center gap-1.5 px-3 py-2 rounded-xl border border-[var(--line)] bg-[var(--panel)] text-[11.5px]">
                  <span className="text-[var(--muted)] font-medium mr-1">
                    原型流跳转（{outgoingEdges.length} 条连线）：
                  </span>
                  {outgoingEdges.map(({ edge, targetScreen }) => (
                    <button
                      key={edge.id}
                      type="button"
                      onClick={() => targetScreen && navigateWithHistory(targetScreen.id)}
                      className="inline-flex items-center gap-1 px-2.5 py-1 rounded-lg bg-[var(--accent-soft)] text-[var(--accent)] hover:bg-[var(--accent)] hover:text-white font-medium transition"
                    >
                      <span>{edge.label || "点击跳转"}</span>
                      <ArrowRight className="w-3 h-3" />
                      <span>{targetScreen?.title}</span>
                    </button>
                  ))}
                </div>
              )}

              <div className="flex items-center gap-2 bg-[var(--panel)] border border-[var(--line-strong)] rounded-xl px-3 py-1.5 shadow-xs">
                <Plug className="w-4 h-4 text-[var(--accent)] shrink-0" />
                <input
                  type="text"
                  value={agentTaskNote}
                  onChange={(e) => setAgentTaskNote(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" && agentTaskNote.trim()) {
                      dispatchToAstmora(agentTaskNote.trim());
                    }
                  }}
                  placeholder="输入改造需求，一键生成附带 screenId/PRD 上下文的 Skill + CLI 指令交给 AI Agent..."
                  className="flex-1 text-xs outline-none bg-transparent text-[var(--text)]"
                />
                <button
                  type="button"
                  disabled={!agentTaskNote.trim()}
                  onClick={() => dispatchToAstmora(agentTaskNote.trim())}
                  className="studio-btn-primary !h-7 !text-xs shrink-0"
                >
                  <Copy className="w-3 h-3" />
                  发给 Agent
                </button>
              </div>
            </div>
          </div>

          {/* Right detail panel (100% dark-mode native!) */}
          <div className="w-[430px] border-l border-[var(--line)] bg-[var(--panel)] flex flex-col min-h-0 shrink-0">
            <div className="flex border-b border-[var(--line)] px-1.5 pt-2 gap-0.5 text-[11px] shrink-0 overflow-x-auto">
              {[
                {
                  id: "inspect" as const,
                  label: mode === "redline" ? "红线" : `图钉 (${screenPins.length})`,
                  icon: mode === "redline" ? <Ruler className="w-3.5 h-3.5" /> : <MapPin className="w-3.5 h-3.5" />,
                },
                {
                  id: "spec" as const,
                  label: `规格/PRD`,
                  icon: <FileText className="w-3.5 h-3.5" />,
                },
                {
                  id: "blocks" as const,
                  label: "积木拼装",
                  icon: <Blocks className="w-3.5 h-3.5" />,
                },
                {
                  id: "code" as const,
                  label: "活代码",
                  icon: <Code2 className="w-3.5 h-3.5" />,
                },
                {
                  id: "states" as const,
                  label: "4态/版本",
                  icon: <History className="w-3.5 h-3.5" />,
                },
              ].map((t) => (
                <button
                  key={t.id}
                  type="button"
                  onClick={() => setRightTab(t.id)}
                  className={`px-2.5 py-2 font-medium border-b-2 transition inline-flex items-center gap-1 whitespace-nowrap ${
                    rightTab === t.id
                      ? "border-[var(--accent)] text-[var(--accent)]"
                      : "border-transparent text-[var(--muted)] hover:text-[var(--text)]"
                  }`}
                >
                  {t.icon}
                  {t.label}
                </button>
              ))}
            </div>

            <div className="flex-1 overflow-y-auto p-4 space-y-4">
              {/* TAB 1: Redline OR Pins */}
              {rightTab === "inspect" && mode === "redline" && (
                <>
                  {!activeMeasure ? (
                    <div className="rounded-xl bg-[var(--surface-subtle)] border border-dashed border-[var(--line-strong)] p-6 text-center text-xs text-[var(--muted)] space-y-2">
                      <div>将鼠标悬停在左侧画面任意元素上实时查看四边距离与样式。</div>
                      <div className="text-sky-600 dark:text-sky-400 font-medium">
                        进阶：单击锁定元素 A（蓝框），再悬停元素 B（红框），直接测 A↔B 间距！
                      </div>
                    </div>
                  ) : (
                    <div className="space-y-3">
                      <div className="flex items-center justify-between gap-2">
                        <div className="min-w-0">
                          <div className="text-xs font-mono font-semibold text-[var(--text)] truncate">
                            {activeMeasure.inspectKey}
                          </div>
                          <div className="text-[11px] text-[var(--muted)] truncate">
                            &lt;{activeMeasure.tag}&gt; ·{" "}
                            {showingRelative
                              ? `A(${lockedMeasure?.inspectKey}) ↔ B(${hoveredMeasure?.inspectKey})`
                              : lockedMeasure
                                ? "已锁定基准元素 A（悬停其他元素测距）"
                                : "单击锁定为基准元素 A"}
                          </div>
                        </div>
                        {lockedMeasure && (
                          <button
                            type="button"
                            onClick={() => setLockedMeasure(null)}
                            className="text-[11px] text-sky-600 dark:text-sky-400 hover:underline shrink-0"
                          >
                            清除锁定 A
                          </button>
                        )}
                      </div>

                      {showingRelative && relativeGuides.length > 0 && (
                        <div className="p-2.5 rounded-xl bg-rose-500/10 border border-rose-500/30 text-xs space-y-1.5">
                          <div className="font-semibold text-rose-700 dark:text-rose-300">
                            元素 A ↔ 元素 B 相对间距
                          </div>
                          <div className="flex flex-wrap gap-2 font-mono text-[11px]">
                            {relativeGuides.map((g, i) => (
                              <span
                                key={i}
                                className="px-2 py-0.5 rounded bg-[var(--panel)] border border-rose-500/30 text-rose-700 dark:text-rose-300"
                              >
                                {g.orientation === "v" ? "垂直" : "水平"}：{g.label}px
                              </span>
                            ))}
                          </div>
                        </div>
                      )}

                      <div className="grid grid-cols-2 gap-2 text-xs">
                        <div className="p-2.5 rounded-lg bg-[var(--surface-subtle)] border border-[var(--line)]">
                          <div className="text-[10px] text-[var(--muted)]">尺寸 (W × H)</div>
                          <div className="font-mono font-semibold mt-0.5">
                            {activeMeasure.width}px × {activeMeasure.height}px
                          </div>
                        </div>
                        <div className="p-2.5 rounded-lg bg-[var(--surface-subtle)] border border-[var(--line)]">
                          <div className="text-[10px] text-[var(--muted)]">距画布四边 (T/R/B/L)</div>
                          <div className="font-mono font-semibold mt-0.5">
                            {activeMeasure.top} / {activeMeasure.rightGap} / {activeMeasure.bottomGap} /{" "}
                            {activeMeasure.left}
                          </div>
                        </div>
                        <div className="p-2.5 rounded-lg bg-[var(--surface-subtle)] border border-[var(--line)] flex items-center gap-2">
                          <span
                            className="w-4 h-4 rounded border border-[var(--line-strong)] shrink-0"
                            style={{ backgroundColor: activeMeasure.color }}
                          />
                          <div className="min-w-0">
                            <div className="text-[10px] text-[var(--muted)]">文字颜色 / 字号</div>
                            <div className="font-mono text-[11px] truncate">
                              {activeMeasure.color} · {activeMeasure.fontSize}
                            </div>
                          </div>
                        </div>
                        <div className="p-2.5 rounded-lg bg-[var(--surface-subtle)] border border-[var(--line)] flex items-center gap-2">
                          <span
                            className="w-4 h-4 rounded border border-[var(--line-strong)] shrink-0"
                            style={{ backgroundColor: activeMeasure.backgroundColor }}
                          />
                          <div className="min-w-0">
                            <div className="text-[10px] text-[var(--muted)]">背景 / 圆角</div>
                            <div className="font-mono text-[11px] truncate">
                              {activeMeasure.backgroundColor} · {activeMeasure.borderRadius}
                            </div>
                          </div>
                        </div>
                      </div>

                      {/* Point-and-Prompt Human-AI Element Co-Creation */}
                      <div className="p-3 rounded-xl border border-[var(--accent)]/35 bg-[var(--accent-soft)]/45 space-y-2">
                        <div className="text-[11.5px] font-semibold text-[var(--accent)] flex items-center gap-1.5">
                          <Sparkles className="w-3.5 h-3.5" />
                          点选元素 → 直连 Astmora AI 局部修改
                        </div>
                        <form
                          onSubmit={(e) => {
                            e.preventDefault();
                            dispatchElementPrompt(activeMeasure, elementAiPrompt);
                          }}
                          className="flex items-center gap-1.5"
                        >
                          <input
                            value={elementAiPrompt}
                            onChange={(e) => setElementAiPrompt(e.target.value)}
                            placeholder={`怎么改「${activeMeasure.inspectKey}」？如：加个图标、换双列布局...`}
                            className="studio-input flex-1 !h-7 !text-[11.5px]"
                          />
                          <button
                            type="submit"
                            disabled={!elementAiPrompt.trim()}
                            className="studio-btn-primary !h-7 !px-2.5 disabled:opacity-40"
                            title="直连 Astmora AI 局部改造该元素"
                          >
                            <Send className="w-3 h-3" />
                          </button>
                        </form>
                      </div>

                      <div className="space-y-1.5">
                        <div className="flex items-center justify-between text-xs">
                          <span className="font-medium">CSS 标注代码</span>
                          <button
                            type="button"
                            onClick={() => copyText("css", activeMeasure.cssSnippet)}
                            className="text-[11px] text-[var(--accent)] flex items-center gap-1"
                          >
                            {copiedKey === "css" ? <Check className="w-3 h-3" /> : <Copy className="w-3 h-3" />}
                            {copiedKey === "css" ? "已复制" : "复制 CSS"}
                          </button>
                        </div>
                        <pre className="p-3 rounded-xl bg-slate-950 text-slate-100 text-[11px] font-mono overflow-x-auto leading-relaxed">
                          {activeMeasure.cssSnippet}
                        </pre>
                      </div>

                      <div className="space-y-1.5">
                        <div className="flex items-center justify-between text-xs">
                          <span className="font-medium">Tailwind 建议类</span>
                          <button
                            type="button"
                            onClick={() => copyText("tw", activeMeasure.tailwindHint)}
                            className="text-[11px] text-[var(--accent)] flex items-center gap-1"
                          >
                            {copiedKey === "tw" ? <Check className="w-3 h-3" /> : <Copy className="w-3 h-3" />}
                            {copiedKey === "tw" ? "已复制" : "复制"}
                          </button>
                        </div>
                        <div className="p-2.5 rounded-lg bg-[var(--surface-subtle)] border border-[var(--line)] font-mono text-[11px] break-all">
                          {activeMeasure.tailwindHint}
                        </div>
                      </div>
                    </div>
                  )}
                </>
              )}

              {rightTab === "inspect" && mode !== "redline" && (
                <div className="space-y-2.5">
                  <div className="text-xs font-semibold text-[var(--text)]">
                    本页评审图钉 ({screenPins.length})
                  </div>
                  {screenPins.length === 0 ? (
                    <div className="p-4 rounded-xl bg-[var(--surface-subtle)] border border-dashed border-[var(--line)] text-xs text-[var(--muted)] text-center">
                      暂无图钉。切换到顶部「图钉批注」即可在页面任意位置打点留言。
                    </div>
                  ) : (
                    screenPins.map((pin, i) => (
                      <div
                        key={pin.id}
                        className="p-3 rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)] space-y-2"
                      >
                        <div className="flex items-center justify-between text-xs gap-1.5">
                          <span className="flex items-center gap-1.5 font-medium min-w-0">
                            <span
                              className={`w-5 h-5 rounded-full text-[10px] text-white flex items-center justify-center font-bold shrink-0 ${
                                pin.resolved ? "bg-emerald-600" : "bg-rose-500"
                              }`}
                            >
                              {i + 1}
                            </span>
                            <span className="truncate">{pin.authorName}</span>
                            {pin.linkedBugId && (
                              <span className="text-[10px] px-1.5 py-0.5 rounded bg-rose-600 text-white font-mono font-semibold flex items-center gap-0.5 shrink-0">
                                <Bug className="w-2.5 h-2.5" />
                                {pin.linkedBugId}
                              </span>
                            )}
                          </span>
                          <span
                            className={`text-[10px] px-1.5 py-0.5 rounded shrink-0 ${
                              pin.resolved
                                ? "bg-emerald-500/15 text-emerald-700 dark:text-emerald-300"
                                : "bg-rose-500/15 text-rose-700 dark:text-rose-300"
                            }`}
                          >
                            {pin.resolved ? "已解决" : "待处理"}
                          </span>
                        </div>
                        <p className="text-xs text-[var(--text)] leading-relaxed">{pin.content}</p>
                        {pin.aiAppliedNote && (
                          <div className="text-[11px] bg-[var(--accent-soft)] text-[var(--accent)] p-2 rounded-lg flex items-start gap-1.5">
                            <CheckCircle2 className="w-3.5 h-3.5 shrink-0 mt-0.5" />
                            <span>{pin.aiAppliedNote}</span>
                          </div>
                        )}
                        {!pin.resolved && (
                          <div className="flex flex-wrap gap-1.5">
                            <button
                              type="button"
                              onClick={() =>
                                onCopyAgentTask(
                                  `请通过 astmora-studio Skill + CLI（\`astmora app call astmora-studio <method>\`）处理项目 ${projectId} 迭代 ${epicId} 页面 ${screen.id} 的评审图钉 ${pin.id}：「${pin.content}」。修改页面后请调用 studio_upsert_screen 写回并调用 studio_resolve_pin 关闭该图钉。`
                                )
                              }
                              className="flex-1 py-1.5 px-2 rounded-lg bg-[var(--accent)] hover:opacity-90 text-white text-xs font-medium flex items-center justify-center gap-1"
                            >
                              <Copy className="w-3 h-3" />
                              发给 Agent
                            </button>
                            {canWrite && !pin.linkedBugId && onConvertPinToBug && (
                              <button
                                type="button"
                                onClick={() => onConvertPinToBug(pin)}
                                className="px-2.5 py-1.5 rounded-lg border border-rose-500/35 bg-rose-500/10 hover:bg-rose-500/20 text-rose-700 dark:text-rose-300 text-xs font-medium flex items-center gap-1"
                              >
                                <Bug className="w-3 h-3" />
                                转 Bug 单
                              </button>
                            )}
                            {canWrite && (
                              <button
                                type="button"
                                onClick={() => onResolvePin(pin.id)}
                                className="studio-btn-secondary !h-7 !text-xs"
                              >
                                <Check className="w-3.5 h-3.5 text-[var(--accent)]" />
                                已解决
                              </button>
                            )}
                          </div>
                        )}
                      </div>
                    ))
                  )}
                </div>
              )}

              {/* TAB 2: Screen Spec & Side-by-Side PRD Review */}
              {rightTab === "spec" && (
                <div className="space-y-4">
                  <div className="space-y-2.5 p-3.5 rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)]">
                    <div className="flex items-center justify-between">
                      <span className="text-xs font-semibold">页面基本信息</span>
                      {canWrite && metaDirty && (
                        <button
                          type="button"
                          disabled={savingDraft}
                          onClick={() => void saveMetadata()}
                          className="studio-btn-primary !h-7 !text-[11px]"
                        >
                          <Save className="w-3 h-3" />
                          保存元信息
                        </button>
                      )}
                    </div>
                    <div className="space-y-2 text-xs">
                      <div>
                        <label className="block text-[11px] text-[var(--muted)] mb-1">页面标题</label>
                        <input
                          disabled={!canWrite}
                          value={titleDraft}
                          onChange={(e) => setTitleDraft(e.target.value)}
                          className="studio-input w-full !h-8 !text-xs"
                        />
                      </div>
                      <div>
                        <label className="block text-[11px] text-[var(--muted)] mb-1">路由路径</label>
                        <input
                          disabled={!canWrite}
                          value={routeDraft}
                          onChange={(e) => setRouteDraft(e.target.value)}
                          className="studio-input w-full !h-8 !text-xs font-mono"
                        />
                      </div>
                      <div>
                        <label className="block text-[11px] text-[var(--muted)] mb-1">页面目标与交互摘要</label>
                        <textarea
                          rows={2}
                          disabled={!canWrite}
                          value={summaryDraft}
                          onChange={(e) => setSummaryDraft(e.target.value)}
                          className="studio-textarea text-xs"
                        />
                      </div>
                    </div>
                  </div>

                  {/* Bind / Unbind PRD Blocks */}
                  <div className="space-y-2">
                    <div className="text-xs font-semibold flex items-center justify-between">
                      <span>绑定 PRD 需求规格 ({linkedPrdBlocks.length})</span>
                      <span className="text-[11px] text-[var(--muted)]">点击切换绑定</span>
                    </div>
                    {prdBlocks.length === 0 ? (
                      <div className="p-3 rounded-xl border border-dashed border-[var(--line)] text-xs text-[var(--muted)] text-center">
                        当前迭代暂无 PRD 规格块
                      </div>
                    ) : (
                      <div className="flex flex-wrap gap-1.5">
                        {prdBlocks.map((b) => {
                          const linked =
                            screen.linkedBlockIds.includes(b.id) || b.screenIds.includes(screen.id);
                          return (
                            <button
                              key={b.id}
                              type="button"
                              disabled={!canWrite}
                              onClick={() => void togglePrdLink(b.id)}
                              className={`px-2 py-1 rounded-lg border text-[11px] transition ${
                                linked
                                  ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--accent)] font-semibold"
                                  : "border-[var(--line)] text-[var(--muted)] hover:bg-[var(--surface-subtle)]"
                              }`}
                            >
                              {linked ? "✓ " : "+ "}
                              {b.id} · {b.title}
                            </button>
                          );
                        })}
                      </div>
                    )}
                  </div>

                  {/* Side-by-side PRD content review & inline editing */}
                  {linkedPrdBlocks.length > 0 && (
                    <div className="space-y-2.5 pt-2 border-t border-[var(--line)]">
                      <div className="flex items-center justify-between gap-2 text-xs">
                        <span className="font-semibold text-[var(--text)]">
                          对照验收 & 就地编辑 PRD
                        </span>
                        <button
                          type="button"
                          onClick={() =>
                            onCopyAgentTask(
                              `请阅读 astmora-studio 的 SKILL.md，对照项目 ${projectId} 迭代 ${epicId} 的当前原型屏「${screen.title}」(screenId=${screen.id}, route=${screen.route})，反向检查并同步更新其关联的 PRD 规格块（${linkedPrdBlocks.map((x) => x.id).join(", ")}），确保文档规则与界面交互完全一致。`,
                              `已派发「${screen.title}」反向同步 PRD 任务`
                            )
                          }
                          className="inline-flex items-center gap-1 text-[11px] text-[var(--accent)] hover:underline font-medium"
                        >
                          <Sparkles className="w-3 h-3" />
                          AI 按画面反向同步 PRD
                        </button>
                      </div>
                      {linkedPrdBlocks.map((b) => {
                        const isEditingThis = editingPrdId === b.id;
                        return (
                          <div
                            key={b.id}
                            className="p-3 rounded-xl bg-[var(--surface-subtle)] border border-[var(--line)] space-y-2"
                          >
                            <div className="flex items-center justify-between gap-2 text-xs">
                              <div className="flex items-center gap-1.5 min-w-0">
                                <span className="font-mono font-semibold text-[var(--accent)] shrink-0">
                                  {b.id}
                                </span>
                                <span className="font-semibold truncate">{b.title}</span>
                              </div>
                              <div className="flex items-center gap-2 shrink-0">
                                {canWrite && onUpdatePrdBlock && !isEditingThis && (
                                  <button
                                    type="button"
                                    onClick={() => {
                                      setEditingPrdId(b.id);
                                      setEditingPrdContent(b.content);
                                    }}
                                    className="inline-flex items-center gap-0.5 text-[11px] text-[var(--muted)] hover:text-[var(--accent)]"
                                  >
                                    <Pencil className="w-3 h-3" />
                                    就地改
                                  </button>
                                )}
                                <button
                                  type="button"
                                  onClick={() => {
                                    onClose();
                                    onOpenPrdBlock(b.id);
                                  }}
                                  className="text-[11px] text-[var(--accent)] hover:underline"
                                >
                                  详情
                                </button>
                              </div>
                            </div>
                            {isEditingThis ? (
                              <div className="space-y-2">
                                <textarea
                                  rows={6}
                                  value={editingPrdContent}
                                  onChange={(e) => setEditingPrdContent(e.target.value)}
                                  className="studio-textarea font-mono !text-[11.5px] bg-[var(--panel)]"
                                />
                                <div className="flex justify-end gap-1.5">
                                  <button
                                    type="button"
                                    onClick={() => setEditingPrdId(null)}
                                    className="studio-btn-secondary !h-7 !text-[11px]"
                                  >
                                    取消
                                  </button>
                                  <button
                                    type="button"
                                    onClick={async () => {
                                      if (!onUpdatePrdBlock) return;
                                      await onUpdatePrdBlock({ ...b, content: editingPrdContent });
                                      setEditingPrdId(null);
                                    }}
                                    className="studio-btn-primary !h-7 !text-[11px]"
                                  >
                                    <Save className="w-3 h-3" />
                                    保存 PRD
                                  </button>
                                </div>
                              </div>
                            ) : (
                              <MarkdownView content={b.content} />
                            )}
                          </div>
                        );
                      })}
                    </div>
                  )}
                </div>
              )}

              {/* TAB 2.5: Visual No-Code Block Builder */}
              {rightTab === "blocks" && (
                <VisualBlockBuilderPanel
                  sections={sectionsDraft}
                  canWrite={canWrite}
                  saving={savingDraft}
                  onChange={(next) => {
                    setSectionsDraft(next);
                    setSectionsLiveActive(true);
                  }}
                  onCompileAndSave={saveVisualBlocks}
                />
              )}

              {/* TAB 3: Live HTML Code & Preset Templates */}
              {rightTab === "code" && (
                <div className="space-y-3">
                  {canWrite && screen.template !== "uploaded-image" && (
                    <div className="p-3 rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)] space-y-2">
                      <div className="text-xs font-semibold flex items-center gap-1.5">
                        <Sparkles className="w-3.5 h-3.5 text-[var(--accent)]" />
                        一键套用高保真交互原型模板（{isDesktop ? "PC 桌面" : "手机端"}）
                      </div>
                      <div className="grid grid-cols-2 gap-1.5">
                        {presetsForViewport.map((preset) => (
                          <button
                            key={preset.id}
                            type="button"
                            onClick={async () => {
                              if (htmlDraft.trim()) {
                                const ok = await confirmDialog({
                                  title: `套用模板「${preset.name}」`,
                                  description: "将替换当前编辑区 HTML 代码（可在版本历史中随时回滚），是否继续？",
                                  confirmLabel: "套用模板",
                                });
                                if (!ok) return;
                              }
                              const nextHtml = preset.buildHtml(
                                titleDraft || preset.name,
                                routeDraft || preset.defaultRoute
                              );
                              setHtmlDraft(nextHtml);
                              setStatesDraft(preset.states);
                              await onUpdateScreen(
                                screen.id,
                                {
                                  template: "live-html",
                                  htmlCode: nextHtml,
                                  states: preset.states,
                                  stale: false,
                                  staleReason: null,
                                },
                                `套用模板「${preset.name}」`
                              );
                              notifyToast(`已套用「${preset.name}」交互原型模板`, "success");
                            }}
                            className="text-left p-2 rounded-lg border border-[var(--line)] bg-[var(--panel)] hover:border-[var(--accent)] transition"
                          >
                            <div className="text-[11.5px] font-semibold truncate">{preset.name}</div>
                            <div className="text-[10.5px] text-[var(--muted)] truncate mt-0.5">
                              {preset.category}
                            </div>
                          </button>
                        ))}
                      </div>
                    </div>
                  )}

                  {screen.template !== "uploaded-image" ? (
                    <>
                      <div className="flex items-center justify-between gap-2 text-xs">
                        <span className="font-semibold">
                          实时 HTML 活代码 {htmlDirty ? "（未保存 *）" : ""}
                        </span>
                        <div className="flex items-center gap-2">
                          <button
                            type="button"
                            onClick={() => copyText("html", htmlDraft)}
                            className="text-[11px] text-[var(--accent)] inline-flex items-center gap-1"
                          >
                            {copiedKey === "html" ? <Check className="w-3 h-3" /> : <Copy className="w-3 h-3" />}
                            复制 HTML
                          </button>
                          {canWrite && (
                            <button
                              type="button"
                              disabled={!htmlDirty || savingDraft}
                              onClick={() => void saveHtmlCode()}
                              className="studio-btn-primary !h-7 !text-[11px] disabled:opacity-45"
                            >
                              <Save className="w-3 h-3" />
                              保存快照
                            </button>
                          )}
                        </div>
                      </div>
                      <textarea
                        rows={17}
                        disabled={!canWrite}
                        value={htmlDraft}
                        onChange={(e) => setHtmlDraft(e.target.value)}
                        onKeyDown={(e) => {
                          if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "s") {
                            e.preventDefault();
                            if (canWrite && htmlDirty) void saveHtmlCode();
                          }
                        }}
                        placeholder="编写自包含 HTML/CSS/JS（可使用 --studio-brand / --studio-radius CSS 变量与 data-inspect 属性）..."
                        className="w-full p-3 rounded-xl bg-slate-950 text-slate-100 text-[11px] font-mono outline-none leading-relaxed border border-[var(--line)]"
                      />
                    </>
                  ) : (
                    <div className="p-4 rounded-xl bg-[var(--surface-subtle)] border border-[var(--line)] text-xs text-[var(--muted)] space-y-2">
                      <div className="font-semibold text-[var(--text)] flex items-center gap-1.5">
                        <Layers className="w-3.5 h-3.5 text-[var(--accent)]" />
                        当前画面为上传设计稿图片
                      </div>
                      <div>支持在左侧进行图钉批注与红线测量；下方提供 React 壳代码参考。</div>
                    </div>
                  )}

                  <div className="space-y-1.5 pt-2 border-t border-[var(--line)]">
                    <div className="flex items-center justify-between text-xs">
                      <span className="font-medium">React + Tailwind 脚手架导出</span>
                      <button
                        type="button"
                        onClick={() => copyText("react", generateReactCodeExport(previewScreen, tokens))}
                        className="text-[11px] text-[var(--accent)] flex items-center gap-1"
                      >
                        {copiedKey === "react" ? <Check className="w-3 h-3" /> : <Copy className="w-3 h-3" />}
                        {copiedKey === "react" ? "已复制" : "复制组件"}
                      </button>
                    </div>
                    <pre className="p-3 rounded-xl bg-slate-950 text-slate-100 text-[11px] font-mono overflow-x-auto leading-relaxed max-h-48">
                      {generateReactCodeExport(previewScreen, tokens)}
                    </pre>
                  </div>
                </div>
              )}

              {/* TAB 4: 4-States Specs & Revision Rollback */}
              {rightTab === "states" && (
                <div className="space-y-4">
                  <div className="space-y-2">
                    <div className="flex items-center justify-between">
                      <span className="text-xs font-semibold">页面 4 态规范（点击卡片立即在舞台预览）</span>
                      {canWrite && statesDirty && (
                        <button
                          type="button"
                          disabled={savingDraft}
                          onClick={() => void saveStates()}
                          className="studio-btn-primary !h-7 !text-[11px]"
                        >
                          <Save className="w-3 h-3" />
                          保存 4 态
                        </button>
                      )}
                    </div>
                    {(
                      [
                        ["normal", "正常态 (Normal)"],
                        ["empty", "空状态 (Empty)"],
                        ["loading", "加载态 (Loading)"],
                        ["error", "异常态 (Error)"],
                      ] as const
                    ).map(([key, label]) => {
                      const active = previewState === key;
                      return (
                        <div
                          key={key}
                          onClick={() => setPreviewState(key)}
                          className={`p-2.5 rounded-xl border cursor-pointer transition space-y-1.5 ${
                            active
                              ? "border-[var(--accent)] bg-[var(--accent-soft)]/50"
                              : "border-[var(--line)] bg-[var(--surface-subtle)] hover:border-[var(--line-strong)]"
                          }`}
                        >
                          <div className="flex items-center justify-between text-[11px]">
                            <span className="font-semibold text-[var(--text)]">{label}</span>
                            {active && (
                              <span className="text-[10px] px-1.5 py-0.5 rounded bg-[var(--accent)] text-white">
                                预览中
                              </span>
                            )}
                          </div>
                          <input
                            disabled={!canWrite}
                            value={statesDraft[key] || ""}
                            onClick={(e) => e.stopPropagation()}
                            onChange={(e) =>
                              setStatesDraft((prev) => ({ ...prev, [key]: e.target.value }))
                            }
                            placeholder={`描述${label}下的文案、骨架或兜底策略...`}
                            className="studio-input w-full !h-7 !text-[11.5px]"
                          />
                        </div>
                      );
                    })}
                  </div>

                  <div className="space-y-2 pt-2 border-t border-[var(--line)]">
                    <div className="text-xs font-semibold">
                      修订版本历史 ({screen.revisions.length})
                    </div>
                    {screen.revisions.length === 0 ? (
                      <div className="p-3 rounded-xl border border-dashed border-[var(--line)] text-xs text-[var(--muted)] text-center">
                        保存 HTML 或套用模板后会自动生成可回滚版本快照
                      </div>
                    ) : (
                      [...screen.revisions].reverse().map((rev) => (
                        <div
                          key={`${rev.version}-${rev.at}`}
                          className="p-2.5 rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)] text-xs space-y-1"
                        >
                          <div className="flex items-center justify-between gap-2">
                            <span className="font-mono font-semibold text-[var(--accent)]">
                              v{rev.version}
                            </span>
                            <div className="flex items-center gap-2">
                              <span className="text-[10.5px] text-[var(--muted)]">
                                {rev.at.slice(0, 16).replace("T", " ")}
                              </span>
                              {canWrite && rev.htmlBlobSha256 && rev.version !== latestVersion && (
                                <button
                                  type="button"
                                  onClick={async () => {
                                    const ok = await confirmDialog({
                                      title: `回滚到 v${rev.version}`,
                                      description: `确认将页面「${screen.title}」的 HTML 活代码恢复到版本 v${rev.version}（${rev.note}）？`,
                                      confirmLabel: "确认回滚",
                                    });
                                    if (!ok) return;
                                    await onRollbackScreen(screen.id, rev.version);
                                  }}
                                  className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md border border-[var(--line-strong)] bg-[var(--panel)] hover:border-[var(--accent)] text-[10.5px] font-medium"
                                >
                                  <RotateCcw className="w-3 h-3" />
                                  回滚
                                </button>
                              )}
                            </div>
                          </div>
                          <div className="text-[11.5px] text-[var(--text)]">{rev.note}</div>
                        </div>
                      ))
                    )}
                  </div>
                </div>
              )}
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
