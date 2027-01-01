import { useCallback, useEffect, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Layers, Monitor, Smartphone, Sparkles } from "lucide-react";
import { ModalShell } from "@/components/ui";
import { apiClient } from "@/lib/apiClient";
import { dispatchAgentPrompt } from "@/lib/astmoraHostBridge";
import { buildFallbackLiveHtml } from "@/lib/studioHelpers";
import { confirmDialog, notifyToast } from "@/stores/feedbackStore";
import { useWorkbenchStore } from "@/stores/workbenchStore";
import type {
  CanvasBlock,
  CanvasBlockType,
  CanvasBoard,
  CanvasBoardIcon,
  DesignTokens,
  FlowEdgeData,
  PrdBlock,
  ProjectWorkspaceData,
  ScreenNodeData,
} from "@/types";
import { BoardTreeSidebar, type BoardStarterTemplate } from "./BoardTreeSidebar";
import {
  CANVAS_BLOCK_META,
  createDefaultCanvasBlock,
  exportSpatialWorkspaceMarkdown,
  MERMAID_PRESETS,
  summarizeSelectionForAi,
} from "./canvasBlocksUtils";
import {
  CanvasHistoryStack,
  cloneBlocksForPaste,
  parseCsvToTableData,
  type CanvasCommand,
} from "./canvasHistory";
import { computeUnifiedCanvasLayout } from "./canvasLayout";
import { exportBoardToJsonCanvas, parseJsonCanvasFile } from "./jsonCanvas";
import { getScreenCardMetrics, LanhuFlowCanvas } from "./LanhuFlowCanvas";
import { LiveTokenDrawer } from "./LiveTokenDrawer";
import { buildPrototypeFromPrdBlock } from "./prdToPrototype";
import { ScreenInspectorModal, type InspectorMode } from "./ScreenInspectorModal";
import { getTemplatesForViewport, type ScreenTemplatePreset } from "./screenTemplates";

export function CanvasView() {
  const qc = useQueryClient();
  const projectId = useWorkbenchStore((s) => s.selectedProjectId);
  const epicId = useWorkbenchStore((s) => s.selectedEpicId);
  const canWrite = useWorkbenchStore((s) => s.canWrite);
  const embedMode = useWorkbenchStore((s) => s.embedMode);
  const highlightedScreenIds = useWorkbenchStore((s) => s.highlightedScreenIds);
  const inspectorState = useWorkbenchStore((s) => s.inspectorState);
  const openInspector = useWorkbenchStore((s) => s.openInspector);
  const closeInspector = useWorkbenchStore((s) => s.closeInspector);
  const openDrawer = useWorkbenchStore((s) => s.openDrawer);
  const setActiveSection = useWorkbenchStore((s) => s.setActiveSection);

  const [selectedBoardId, setSelectedBoardId] = useState<string>("board-main");
  const [boardTreeOpen, setBoardTreeOpen] = useState<boolean>(() => !embedMode);
  const [focusRequest, setFocusRequest] = useState<{ screenIds: string[]; nonce: number } | null>(null);
  const [selectIdsRequest, setSelectIdsRequest] = useState<{ ids: string[]; nonce: number } | null>(null);
  const [templatePickerVp, setTemplatePickerVp] = useState<"mobile" | "desktop" | null>(null);
  const [selectedTemplateId, setSelectedTemplateId] = useState<string>("__first__");
  const [newScreenTitle, setNewScreenTitle] = useState("");
  const [newScreenRoute, setNewScreenRoute] = useState("");
  const [creatingScreen, setCreatingScreen] = useState(false);
  const [tokensDrawerOpen, setTokensDrawerOpen] = useState(false);
  const [tokensDraft, setTokensDraft] = useState<DesignTokens | null>(null);
  const [savingTokens, setSavingTokens] = useState(false);
  const [presentOnOpen, setPresentOnOpen] = useState(false);

  // Local instant Canvas Command Undo/Redo Stack + Cross-Board Clipboard
  const historyRef = useRef(new CanvasHistoryStack(50));
  const [, setHistoryTick] = useState(0);
  const historyBusyRef = useRef(false);
  const bumpHistory = useCallback(() => setHistoryTick((t) => t + 1), []);
  const clipboardRef = useRef<{ blocks: CanvasBlock[]; edges: FlowEdgeData[] } | null>(null);

  useEffect(() => {
    historyRef.current.clear();
    bumpHistory();
  }, [projectId, epicId, bumpHistory]);

  const { data: workspace } = useQuery({
    queryKey: ["workspace", projectId],
    queryFn: () => apiClient.getWorkspace(projectId),
    enabled: Boolean(projectId),
  });

  const activeEpic =
    workspace?.epics.find((e) => e.id === (epicId || workspace.project.activeEpicId)) ??
    workspace?.epics[0];

  const workspaceRef = useRef(workspace);
  workspaceRef.current = workspace;
  const activeEpicRef = useRef(activeEpic);
  activeEpicRef.current = activeEpic;

  const refresh = useCallback(async () => {
    const pid = workspaceRef.current?.project.id;
    if (!pid) return;
    await qc.invalidateQueries({ queryKey: ["workspace", pid] });
    await qc.invalidateQueries({ queryKey: ["traceability", pid] });
    await qc.invalidateQueries({ queryKey: ["projects"] });
  }, [qc]);

  const handleMoveScreen = useCallback(
    async (screenId: string, x: number, y: number) => {
      const ws = workspaceRef.current;
      const epic = activeEpicRef.current;
      if (!ws || !epic) return;
      const scr = epic.screens.find((s) => s.id === screenId);
      if (!scr) return;
      const pid = ws.project.id;
      const eid = epic.id;

      qc.setQueryData<ProjectWorkspaceData>(["workspace", pid], (old) => {
        if (!old) return old;
        return {
          ...old,
          epics: old.epics.map((ep) =>
            ep.id !== eid
              ? ep
              : {
                  ...ep,
                  screens: ep.screens.map((s) =>
                    s.id === screenId ? { ...s, x, y } : s
                  ),
                }
          ),
        };
      });

      try {
        const res = await apiClient.upsertScreen(pid, eid, { ...scr, x, y });
        qc.setQueryData<ProjectWorkspaceData>(["workspace", pid], (old) => {
          if (!old) return old;
          return {
            ...old,
            epics: old.epics.map((ep) =>
              ep.id !== eid
                ? ep
                : {
                    ...ep,
                    screens: ep.screens.map((s) =>
                      s.id === screenId ? { ...s, ...res.screen, x, y } : s
                    ),
                  }
            ),
          };
        });
      } catch {
        await qc.invalidateQueries({ queryKey: ["workspace", pid] });
      }
    },
    [qc]
  );

  const handleDeleteScreen = useCallback(
    async (screenId: string) => {
      const ws = workspaceRef.current;
      const epic = activeEpicRef.current;
      if (!ws || !epic) return;
      const scr = epic.screens.find((s) => s.id === screenId);
      const ok = await confirmDialog({
        title: `移入回收站：${scr?.title || screenId}`,
        description: "确认将该交互原型画板移入回收站？后续可在回收站恢复。",
        confirmLabel: "移入回收站",
        danger: true,
      });
      if (!ok) return;
      try {
        await apiClient.deleteScreen(ws.project.id, epic.id, screenId);
        await refresh();
        notifyToast(`画面 ${scr?.title || screenId} 已移入回收站`, "success");
      } catch (err) {
        notifyToast(err instanceof Error ? err.message : "删除画面失败", "error");
      }
    },
    [refresh]
  );

  const handleQuickSyncScreen = useCallback(
    async (screenId: string) => {
      const ws = workspaceRef.current;
      const epic = activeEpicRef.current;
      if (!ws || !epic) return;
      const scr = epic.screens.find((s) => s.id === screenId);
      if (!scr) return;
      try {
        await apiClient.upsertScreen(
          ws.project.id,
          epic.id,
          { ...scr, stale: false, staleReason: null },
          "一键标记为已与 PRD 同步"
        );
        await refresh();
        notifyToast("已标记为与上游 PRD 同步", "success");
      } catch (err) {
        notifyToast(err instanceof Error ? err.message : "同步失败", "error");
      }
    },
    [refresh]
  );

  const handleOpenInspectorFromCanvas = useCallback(
    (sid: string, mode: InspectorMode) => {
      openInspector(sid, mode);
    },
    [openInspector]
  );

  if (!workspace || !activeEpic) {
    return (
      <div className="h-full flex items-center justify-center text-xs text-[var(--muted)]">
        请选择或创建一个项目进入交互画布...
      </div>
    );
  }

  const allBoards: CanvasBoard[] =
    activeEpic.canvasBoards && activeEpic.canvasBoards.length > 0
      ? activeEpic.canvasBoards
      : [
          {
            id: "board-main",
            projectId: workspace.project.id,
            epicId: activeEpic.id,
            parentId: null,
            nodeType: "board",
            name: "主画布",
            icon: "canvas",
            description: "默认画布文件",
            sortOrder: 0,
            version: 1,
          },
        ];
  const boardFiles = allBoards.filter((b) => b.nodeType !== "folder");
  const activeBoard = boardFiles.find((b) => b.id === selectedBoardId) ?? boardFiles[0];
  const activeBoardId = activeBoard?.id || "board-main";

  const boardScreens = activeEpic.screens.filter(
    (s) => (s.boardId || "board-main") === activeBoardId
  );
  const allCanvasBlocks = activeEpic.canvasBlocks ?? [];
  const boardBlocks = allCanvasBlocks.filter(
    (b) => (b.boardId || "board-main") === activeBoardId
  );
  const boardNodeIdSet = new Set([
    ...boardScreens.map((s) => s.id),
    ...boardBlocks.map((b) => b.id),
  ]);
  const boardEdges = activeEpic.edges.filter(
    (e) =>
      (e.boardId || "board-main") === activeBoardId ||
      (boardNodeIdSet.has(e.source) && boardNodeIdSet.has(e.target))
  );

  const nextScreenX = () => {
    if (boardScreens.length === 0) return 80;
    let maxRightEdge = 0;
    for (const s of boardScreens) {
      const { cardWidth } = getScreenCardMetrics(s.viewport);
      maxRightEdge = Math.max(maxRightEdge, s.x + cardWidth);
    }
    return maxRightEdge + 72;
  };

  const openTemplatePicker = (viewport: "mobile" | "desktop") => {
    const presets = getTemplatesForViewport(viewport);
    const first = presets[0];
    setTemplatePickerVp(viewport);
    setSelectedTemplateId(first ? first.id : "blank");
    setNewScreenTitle(
      first
        ? first.name
        : viewport === "desktop"
          ? `新 Web 页面 ${activeEpic.screens.length + 1}`
          : `新手机屏 ${activeEpic.screens.length + 1}`
    );
    setNewScreenRoute(first ? first.defaultRoute : `/page-${activeEpic.screens.length + 1}`);
  };

  const handleConfirmCreateScreen = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!templatePickerVp || creatingScreen) return;
    setCreatingScreen(true);
    try {
      const id = `SCR-${Date.now().toString(36).toUpperCase()}`;
      const presets = getTemplatesForViewport(templatePickerVp);
      const preset: ScreenTemplatePreset | null =
        selectedTemplateId === "blank"
          ? null
          : presets.find((p) => p.id === selectedTemplateId) ?? null;

      const title =
        newScreenTitle.trim() ||
        preset?.name ||
        (templatePickerVp === "desktop" ? "新 PC 页面" : "新手机屏");
      const route = newScreenRoute.trim() || preset?.defaultRoute || `/${id.toLowerCase()}`;

      const baseScreen: ScreenNodeData = {
        id,
        projectId: workspace.project.id,
        epicId: activeEpic.id,
        boardId: activeBoardId,
        title,
        route,
        viewport: templatePickerVp,
        template: "live-html",
        summary: preset?.defaultSummary || "新建交互原型画板",
        x: nextScreenX(),
        y: 80,
        linkedBlockIds: [],
        stale: false,
        staleReason: null,
        htmlCode: "",
        states: preset?.states ?? {
          normal: "默认正常态",
          empty: "暂无数据占位",
          loading: "骨架屏加载态",
          error: "异常重试态",
        },
        revisions: [],
        version: 1,
      };
      baseScreen.htmlCode = preset
        ? preset.buildHtml(title, route)
        : buildFallbackLiveHtml(baseScreen, workspace.project.tokens);

      await apiClient.upsertScreen(
        workspace.project.id,
        activeEpic.id,
        baseScreen,
        preset ? `基于模板「${preset.name}」新建画板` : "新建空白画板"
      );
      setTemplatePickerVp(null);
      await refresh();
      setFocusRequest({ screenIds: [id], nonce: Date.now() });
      notifyToast(`已创建交互原型「${title}」`, "success");
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "创建画板失败", "error");
    } finally {
      setCreatingScreen(false);
    }
  };

  const handleUploadImageScreen = async (
    title: string,
    dataUrl: string,
    detectedViewport: "mobile" | "desktop" = "mobile"
  ) => {
    try {
      const id = `IMG-${Date.now().toString(36).toUpperCase()}`;
      await apiClient.upsertScreen(
        workspace.project.id,
        activeEpic.id,
        {
          id,
          projectId: workspace.project.id,
          epicId: activeEpic.id,
          boardId: activeBoardId,
          title: title || "设计稿图片",
          route: `/design/${id.toLowerCase()}`,
          viewport: detectedViewport,
          template: "uploaded-image",
          summary: `上传高保真设计稿图片（自动识别为${detectedViewport === "desktop" ? "PC 宽屏" : "手机竖屏"}）`,
          x: nextScreenX(),
          y: 80,
          linkedBlockIds: [],
          stale: false,
          imageDataUrl: dataUrl,
          states: {
            normal: "设计稿原图",
            empty: "空状态占位规范",
            loading: "骨架加载规范",
            error: "网络异常兜底规范",
          },
          revisions: [],
          version: 1,
        },
        "上传设计图"
      );
      await refresh();
      setFocusRequest({ screenIds: [id], nonce: Date.now() });
      notifyToast(
        `设计稿「${title || "图片"}」已上墙（${detectedViewport === "desktop" ? "PC 屏" : "手机屏"}）`,
        "success"
      );
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "上传设计图失败", "error");
    }
  };

  const handleToggleViewport = async (screenId: string, nextViewport: "mobile" | "desktop") => {
    const target = activeEpic.screens.find((s) => s.id === screenId);
    if (!target) return;
    await apiClient.upsertScreen(workspace.project.id, activeEpic.id, {
      ...target,
      viewport: nextViewport,
    });
    await refresh();
    notifyToast(`已切换为${nextViewport === "desktop" ? "PC 屏" : "手机屏"}`, "success");
  };

  const handleAddEdge = async (
    source: string,
    target: string,
    label: string,
    condition: string | null = null
  ) => {
    const newEdge: FlowEdgeData = {
      id: `EDGE-${Date.now().toString(36).toUpperCase()}`,
      projectId: workspace.project.id,
      epicId: activeEpic.id,
      boardId: activeBoardId,
      source,
      target,
      label,
      condition,
    };
    await apiClient.upsertEdge(workspace.project.id, activeEpic.id, newEdge);
    historyRef.current.push("添加连线", { kind: "upsert_edge", before: null, after: newEdge });
    bumpHistory();
    await refresh();
  };

  const applyHistoryCommand = useCallback(
    async (cmd: CanvasCommand, dir: "undo" | "redo") => {
      const ws = workspaceRef.current;
      const epic = activeEpicRef.current;
      if (!ws || !epic) return;
      const pid = ws.project.id;
      const eid = epic.id;

      if (cmd.kind === "upsert_block") {
        const target = dir === "undo" ? cmd.before : cmd.after;
        if (target) {
          qc.setQueryData<ProjectWorkspaceData>(["workspace", pid], (old) =>
            !old
              ? old
              : {
                  ...old,
                  epics: old.epics.map((ep) =>
                    ep.id !== eid
                      ? ep
                      : {
                          ...ep,
                          canvasBlocks: (ep.canvasBlocks ?? []).some((b) => b.id === target.id)
                            ? (ep.canvasBlocks ?? []).map((b) => (b.id === target.id ? target : b))
                            : [...(ep.canvasBlocks ?? []), target],
                        }
                  ),
                }
          );
          await apiClient.upsertCanvasBlock(pid, eid, target);
        } else {
          await apiClient.deleteCanvasBlock(pid, eid, cmd.after.id);
        }
      } else if (cmd.kind === "create_blocks") {
        if (dir === "undo") {
          for (const e of cmd.edges ?? []) {
            await apiClient.deleteEdge(pid, eid, e.id).catch(() => {});
          }
          for (const b of cmd.blocks) {
            await apiClient.deleteCanvasBlock(pid, eid, b.id).catch(() => {});
          }
        } else {
          for (const b of cmd.blocks) {
            await apiClient.upsertCanvasBlock(pid, eid, b);
          }
          for (const e of cmd.edges ?? []) {
            await apiClient.upsertEdge(pid, eid, e);
          }
        }
      } else if (cmd.kind === "delete_blocks") {
        if (dir === "undo") {
          for (const b of cmd.blocks) {
            await apiClient.upsertCanvasBlock(pid, eid, b);
          }
          for (const e of cmd.edges) {
            await apiClient.upsertEdge(pid, eid, e);
          }
        } else {
          for (const e of cmd.edges) {
            await apiClient.deleteEdge(pid, eid, e.id).catch(() => {});
          }
          for (const b of cmd.blocks) {
            await apiClient.deleteCanvasBlock(pid, eid, b.id).catch(() => {});
          }
        }
      } else if (cmd.kind === "move_resize") {
        const blocksTarget = dir === "undo" ? cmd.beforeBlocks : cmd.afterBlocks;
        const screensTarget = dir === "undo" ? cmd.beforeScreens : cmd.afterScreens;
        const bMap = new Map(blocksTarget.map((b) => [b.id, b]));
        const sMap = new Map(screensTarget.map((s) => [s.id, s]));
        qc.setQueryData<ProjectWorkspaceData>(["workspace", pid], (old) =>
          !old
            ? old
            : {
                ...old,
                epics: old.epics.map((ep) =>
                  ep.id !== eid
                    ? ep
                    : {
                        ...ep,
                        canvasBlocks: (ep.canvasBlocks ?? []).map((b) => {
                          const p = bMap.get(b.id);
                          return p
                            ? {
                                ...b,
                                x: p.x,
                                y: p.y,
                                width: p.width ?? b.width,
                                height: p.height ?? b.height,
                              }
                            : b;
                        }),
                        screens: ep.screens.map((s) => {
                          const p = sMap.get(s.id);
                          return p ? { ...s, x: p.x, y: p.y } : s;
                        }),
                      }
                ),
              }
        );
        const jobs: Promise<unknown>[] = [];
        if (blocksTarget.length > 0) {
          jobs.push(apiClient.updateCanvasBlockLayout(pid, eid, blocksTarget));
        }
        if (screensTarget.length > 0) {
          jobs.push(apiClient.updateScreenPositions(pid, eid, screensTarget));
        }
        await Promise.all(jobs);
      } else if (cmd.kind === "upsert_edge") {
        const target = dir === "undo" ? cmd.before : cmd.after;
        if (target) {
          await apiClient.upsertEdge(pid, eid, target);
        } else {
          await apiClient.deleteEdge(pid, eid, cmd.after.id).catch(() => {});
        }
      } else if (cmd.kind === "delete_edge") {
        if (dir === "undo") {
          await apiClient.upsertEdge(pid, eid, cmd.edge);
        } else {
          await apiClient.deleteEdge(pid, eid, cmd.edge.id).catch(() => {});
        }
      }
      await refresh();
    },
    [qc, refresh]
  );

  const handleUndo = useCallback(async () => {
    if (historyBusyRef.current) return;
    const entry = historyRef.current.popUndo();
    if (!entry) return;
    historyBusyRef.current = true;
    bumpHistory();
    try {
      await applyHistoryCommand(entry.command, "undo");
      notifyToast(`已撤销：${entry.label}`, "info");
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "撤销失败", "error");
    } finally {
      historyBusyRef.current = false;
    }
  }, [applyHistoryCommand, bumpHistory]);

  const handleRedo = useCallback(async () => {
    if (historyBusyRef.current) return;
    const entry = historyRef.current.popRedo();
    if (!entry) return;
    historyBusyRef.current = true;
    bumpHistory();
    try {
      await applyHistoryCommand(entry.command, "redo");
      notifyToast(`已重做：${entry.label}`, "info");
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "重做失败", "error");
    } finally {
      historyBusyRef.current = false;
    }
  }, [applyHistoryCommand, bumpHistory]);

  const effectiveTokens = tokensDraft ?? workspace.project.tokens;
  const tokensDirty =
    tokensDraft !== null && JSON.stringify(tokensDraft) !== JSON.stringify(workspace.project.tokens);

  const handleSaveLiveTokens = async () => {
    if (!tokensDraft || savingTokens) return;
    setSavingTokens(true);
    try {
      await apiClient.patchProject(
        workspace.project.id,
        { ...workspace.project, tokens: tokensDraft },
        workspace.project.version
      );
      setTokensDraft(null);
      await refresh();
      notifyToast("项目级 Design Tokens 已保存并同步全画布", "success");
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "保存 Design Tokens 失败", "error");
    } finally {
      setSavingTokens(false);
    }
  };

  const handleUpdateEdge = async (edgeId: string, label: string) => {
    const existing = activeEpic.edges.find((e) => e.id === edgeId);
    if (!existing) return;
    const after = { ...existing, label };
    await apiClient.upsertEdge(workspace.project.id, activeEpic.id, after);
    historyRef.current.push("修改连线标签", { kind: "upsert_edge", before: existing, after });
    bumpHistory();
    await refresh();
  };

  const handleDeleteEdge = async (edgeId: string) => {
    const existing = activeEpic.edges.find((e) => e.id === edgeId);
    try {
      await apiClient.deleteEdge(workspace.project.id, activeEpic.id, edgeId);
      if (existing) {
        historyRef.current.push("删除连线", { kind: "delete_edge", edge: existing });
        bumpHistory();
      }
      await refresh();
      notifyToast("已删除连线（Ctrl+Z 可撤销）", "success");
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "删除连线失败", "error");
    }
  };

  const handleAutoLayout = async () => {
    const beforeScreens = boardScreens.map((s) => ({ id: s.id, x: s.x, y: s.y }));
    const beforeBlocks = boardBlocks.map((b) => ({
      id: b.id,
      x: b.x,
      y: b.y,
      width: b.width,
      height: b.height,
    }));
    const { screenPositions, blockLayouts } = computeUnifiedCanvasLayout(
      boardScreens,
      boardBlocks,
      boardEdges,
      getScreenCardMetrics
    );
    if (screenPositions.length === 0 && blockLayouts.length === 0) return;
    try {
      const jobs: Promise<unknown>[] = [];
      if (screenPositions.length > 0) {
        jobs.push(apiClient.updateScreenPositions(workspace.project.id, activeEpic.id, screenPositions));
      }
      if (blockLayouts.length > 0) {
        jobs.push(apiClient.updateCanvasBlockLayout(workspace.project.id, activeEpic.id, blockLayouts));
      }
      await Promise.all(jobs);
      historyRef.current.push("自动整理画布", {
        kind: "move_resize",
        beforeBlocks,
        afterBlocks: blockLayouts,
        beforeScreens,
        afterScreens: screenPositions,
      });
      bumpHistory();
      await refresh();
      notifyToast("已整理当前画布（Ctrl+Z 可恢复原位置）", "success");
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "自动整理失败", "error");
    }
  };

  const handleCommitCanvasMove = async (
    screenMoves: { id: string; x: number; y: number }[],
    blockMoves: { id: string; x: number; y: number; width?: number; height?: number }[],
    label = "移动卡片"
  ) => {
    if (screenMoves.length === 0 && blockMoves.length === 0) return;
    const pid = workspace.project.id;
    const eid = activeEpic.id;
    const beforeScreens = screenMoves
      .map((m) => activeEpic.screens.find((s) => s.id === m.id))
      .filter((s): s is ScreenNodeData => Boolean(s))
      .map((s) => ({ id: s.id, x: s.x, y: s.y }));
    const beforeBlocks = blockMoves
      .map((m) => (activeEpic.canvasBlocks ?? []).find((b) => b.id === m.id))
      .filter((b): b is CanvasBlock => Boolean(b))
      .map((b) => ({ id: b.id, x: b.x, y: b.y, width: b.width, height: b.height }));

    const sMap = new Map(screenMoves.map((p) => [p.id, p]));
    const bMap = new Map(blockMoves.map((p) => [p.id, p]));
    qc.setQueryData<ProjectWorkspaceData>(["workspace", pid], (old) => {
      if (!old) return old;
      return {
        ...old,
        epics: old.epics.map((ep) =>
          ep.id !== eid
            ? ep
            : {
                ...ep,
                screens: ep.screens.map((s) => {
                  const p = sMap.get(s.id);
                  return p ? { ...s, x: p.x, y: p.y } : s;
                }),
                canvasBlocks: (ep.canvasBlocks ?? []).map((b) => {
                  const p = bMap.get(b.id);
                  return p
                    ? {
                        ...b,
                        x: p.x,
                        y: p.y,
                        width: p.width ?? b.width,
                        height: p.height ?? b.height,
                      }
                    : b;
                }),
              }
        ),
      };
    });

    historyRef.current.push(label, {
      kind: "move_resize",
      beforeBlocks,
      afterBlocks: blockMoves,
      beforeScreens,
      afterScreens: screenMoves,
    });
    bumpHistory();

    try {
      const jobs: Promise<unknown>[] = [];
      if (screenMoves.length > 0) {
        jobs.push(apiClient.updateScreenPositions(pid, eid, screenMoves));
      }
      if (blockMoves.length > 0) {
        jobs.push(apiClient.updateCanvasBlockLayout(pid, eid, blockMoves));
      }
      await Promise.all(jobs);
    } catch {
      await refresh();
    }
  };

  const handleMoveScreensBatch = async (positions: { id: string; x: number; y: number }[]) => {
    await handleCommitCanvasMove(positions, [], "移动原型屏");
  };

  const getNextBlockZIndex = useCallback(
    (blockType: CanvasBlockType) => {
      if (blockType === "frame") return -10;
      const existingMax = boardBlocks
        .filter((b) => b.blockType !== "frame")
        .reduce((mx, b) => Math.max(mx, Number(b.zIndex || 1)), 1);
      return existingMax + 1;
    },
    [boardBlocks]
  );

  const handleCreateBlock = async (
    blockType: CanvasBlockType,
    pos: { x: number; y: number },
    overrides?: Partial<CanvasBlock> & { imageDataUrl?: string }
  ) => {
    try {
      const draft = createDefaultCanvasBlock(
        workspace.project.id,
        activeEpic.id,
        blockType,
        pos,
        { boardId: activeBoardId, zIndex: getNextBlockZIndex(blockType), ...overrides }
      );
      const res = await apiClient.upsertCanvasBlock(workspace.project.id, activeEpic.id, draft);
      const saved = res?.block ?? draft;
      historyRef.current.push(`新建${CANVAS_BLOCK_META[blockType]?.label || "卡片"}`, {
        kind: "create_blocks",
        blocks: [saved],
      });
      bumpHistory();
      await refresh();
      setSelectIdsRequest({ ids: [saved.id], nonce: Date.now() });
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "创建画布卡片失败", "error");
    }
  };

  const handleUpdateBlock = async (block: CanvasBlock) => {
    const pid = workspace.project.id;
    const eid = activeEpic.id;
    const prev = (activeEpic.canvasBlocks ?? []).find((b) => b.id === block.id) ?? null;
    qc.setQueryData<ProjectWorkspaceData>(["workspace", pid], (old) => {
      if (!old) return old;
      return {
        ...old,
        epics: old.epics.map((ep) =>
          ep.id !== eid
            ? ep
            : {
                ...ep,
                canvasBlocks: (ep.canvasBlocks ?? []).map((b) => (b.id === block.id ? block : b)),
              }
        ),
      };
    });
    if (prev) {
      historyRef.current.push(`编辑「${block.title || "卡片"}」`, {
        kind: "upsert_block",
        before: prev,
        after: block,
      });
      bumpHistory();
    }
    try {
      await apiClient.upsertCanvasBlock(pid, eid, block);
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "保存画布卡片失败", "error");
      await refresh();
    }
  };

  const handleUpdateBlockLayout = async (
    items: { id: string; x?: number; y?: number; width?: number; height?: number }[]
  ) => {
    if (items.length === 0) return;
    const normalized = items.map((it) => {
      const cur = (activeEpic.canvasBlocks ?? []).find((b) => b.id === it.id);
      return {
        id: it.id,
        x: it.x ?? cur?.x ?? 0,
        y: it.y ?? cur?.y ?? 0,
        width: it.width ?? cur?.width,
        height: it.height ?? cur?.height,
      };
    });
    await handleCommitCanvasMove([], normalized, items.some((i) => i.width !== undefined) ? "调整卡片尺寸" : "移动卡片");
  };

  const handleDeleteBlock = async (blockId: string) => {
    await handleBatchDelete([], [blockId], []);
  };

  const handleBatchDelete = async (screenIds: string[], blockIds: string[], edgeIds: string[]) => {
    const pid = workspace.project.id;
    const eid = activeEpic.id;
    const targetBlocks = (activeEpic.canvasBlocks ?? []).filter((b) => blockIds.includes(b.id));
    const blockIdSet = new Set(targetBlocks.map((b) => b.id));
    const targetEdges = activeEpic.edges.filter(
      (e) => edgeIds.includes(e.id) || blockIdSet.has(e.source) || blockIdSet.has(e.target)
    );

    if (targetBlocks.length === 0 && targetEdges.length === 0 && screenIds.length === 0) return;

    // Optimistically remove blocks & edges immediately for zero-lag BoardMix feel
    if (targetBlocks.length > 0 || targetEdges.length > 0) {
      const edgeIdSet = new Set(targetEdges.map((e) => e.id));
      qc.setQueryData<ProjectWorkspaceData>(["workspace", pid], (old) =>
        !old
          ? old
          : {
              ...old,
              epics: old.epics.map((ep) =>
                ep.id !== eid
                  ? ep
                  : {
                      ...ep,
                      canvasBlocks: (ep.canvasBlocks ?? []).filter((b) => !blockIdSet.has(b.id)),
                      edges: ep.edges.filter((e) => !edgeIdSet.has(e.id)),
                    }
              ),
            }
      );
      if (targetBlocks.length > 0) {
        historyRef.current.push(
          targetBlocks.length === 1 ? `删除「${targetBlocks[0].title || "卡片"}」` : `删除 ${targetBlocks.length} 张卡片`,
          { kind: "delete_blocks", blocks: targetBlocks, edges: targetEdges }
        );
        bumpHistory();
      } else if (targetEdges.length === 1) {
        historyRef.current.push("删除连线", { kind: "delete_edge", edge: targetEdges[0] });
        bumpHistory();
      }
      try {
        for (const e of targetEdges) {
          await apiClient.deleteEdge(pid, eid, e.id).catch(() => {});
        }
        for (const b of targetBlocks) {
          await apiClient.deleteCanvasBlock(pid, eid, b.id);
        }
      } catch (err) {
        notifyToast(err instanceof Error ? err.message : "删除卡片失败", "error");
        await refresh();
        return;
      }
    }

    if (screenIds.length > 0) {
      for (const sid of screenIds) {
        await apiClient.deleteScreen(pid, eid, sid).catch(() => {});
      }
    }

    await refresh();
    const total = targetBlocks.length + screenIds.length + (targetBlocks.length === 0 ? targetEdges.length : 0);
    notifyToast(`已删除 ${total} 项（按 Ctrl+Z 可撤销）`, "success");
  };

  const handleCopySelection = (blockIds: string[]) => {
    const picked = (activeEpic.canvasBlocks ?? []).filter((b) => blockIds.includes(b.id));
    if (picked.length === 0) return;
    const idSet = new Set(picked.map((b) => b.id));
    const internalEdges = activeEpic.edges.filter((e) => idSet.has(e.source) && idSet.has(e.target));
    clipboardRef.current = {
      blocks: picked.map((b) => ({ ...b, data: b.data ? JSON.parse(JSON.stringify(b.data)) : {} })),
      edges: internalEdges.map((e) => ({ ...e })),
    };
    notifyToast(`已复制 ${picked.length} 张画布卡片（可跨画布 Ctrl+V 粘贴）`, "info");
  };

  const handlePasteInternalClipboard = async (anchorOffset = { dx: 36, dy: 36 }): Promise<boolean> => {
    const clip = clipboardRef.current;
    if (!clip || clip.blocks.length === 0) return false;
    const pid = workspace.project.id;
    const eid = activeEpic.id;
    const { blocks: clones, edges: clonedEdges } = cloneBlocksForPaste(
      clip.blocks,
      clip.edges,
      activeBoardId,
      anchorOffset
    );
    try {
      const topZ = getNextBlockZIndex("doc");
      const savedBlocks: CanvasBlock[] = [];
      for (let i = 0; i < clones.length; i++) {
        const b = clones[i];
        const withZ = b.blockType === "frame" ? { ...b, zIndex: -10 } : { ...b, zIndex: topZ + i };
        const res = await apiClient.upsertCanvasBlock(pid, eid, withZ);
        savedBlocks.push(res?.block ?? withZ);
      }
      for (const e of clonedEdges) {
        await apiClient.upsertEdge(pid, eid, e);
      }
      historyRef.current.push(
        savedBlocks.length === 1 ? `粘贴「${savedBlocks[0].title || "卡片"}」` : `粘贴 ${savedBlocks.length} 张卡片`,
        { kind: "create_blocks", blocks: savedBlocks, edges: clonedEdges }
      );
      bumpHistory();
      await refresh();
      setSelectIdsRequest({ ids: savedBlocks.map((b) => b.id), nonce: Date.now() });
      // Shift stored clipboard slightly so repeated Ctrl+V cascades neatly
      clipboardRef.current = { blocks: savedBlocks, edges: clonedEdges };
      return true;
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "粘贴卡片失败", "error");
      return false;
    }
  };

  const handleDuplicateBlocks = async (blockIds: string[]) => {
    const picked = (activeEpic.canvasBlocks ?? []).filter((b) => blockIds.includes(b.id));
    if (picked.length === 0) return;
    const idSet = new Set(picked.map((b) => b.id));
    const internalEdges = activeEpic.edges.filter((e) => idSet.has(e.source) && idSet.has(e.target));
    const { blocks: clones, edges: clonedEdges } = cloneBlocksForPaste(
      picked,
      internalEdges,
      activeBoardId,
      { dx: 36, dy: 36 }
    );
    const pid = workspace.project.id;
    const eid = activeEpic.id;
    try {
      const topZ = getNextBlockZIndex("doc");
      const savedBlocks: CanvasBlock[] = [];
      for (let i = 0; i < clones.length; i++) {
        const b = clones[i];
        const withZ = b.blockType === "frame" ? { ...b, zIndex: -10 } : { ...b, zIndex: topZ + i };
        const res = await apiClient.upsertCanvasBlock(pid, eid, withZ);
        savedBlocks.push(res?.block ?? withZ);
      }
      for (const e of clonedEdges) {
        await apiClient.upsertEdge(pid, eid, e);
      }
      historyRef.current.push(
        savedBlocks.length === 1 ? `复制「${savedBlocks[0].title || "卡片"}」` : `复制 ${savedBlocks.length} 张卡片`,
        { kind: "create_blocks", blocks: savedBlocks, edges: clonedEdges }
      );
      bumpHistory();
      await refresh();
      setSelectIdsRequest({ ids: savedBlocks.map((b) => b.id), nonce: Date.now() });
      notifyToast(`已复制 ${savedBlocks.length} 张卡片`, "success");
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "复制卡片失败", "error");
    }
  };

  const handleDropFilesOnCanvas = async (files: File[], dropFlowPos: { x: number; y: number }) => {
    let offset = 0;
    for (const file of files) {
      const lower = file.name.toLowerCase();
      if (lower.endsWith(".canvas")) {
        await handleImportJsonCanvasFile(file);
        continue;
      }
      if (file.type.startsWith("image/") || /\.(png|jpe?g|webp|gif|svg)$/i.test(lower)) {
        if (file.size > 10 * 1024 * 1024) {
          notifyToast(`图片 ${file.name} 超过 10MB，已跳过`, "warning");
          continue;
        }
        const dataUrl = await new Promise<string>((resolve, reject) => {
          const reader = new FileReader();
          reader.onload = () => resolve(typeof reader.result === "string" ? reader.result : "");
          reader.onerror = () => reject(new Error("读取图片失败"));
          reader.readAsDataURL(file);
        });
        if (dataUrl) {
          await handleCreateBlock(
            "image",
            { x: Math.round(dropFlowPos.x + offset), y: Math.round(dropFlowPos.y + offset) },
            { title: file.name.replace(/\.[^.]+$/, ""), imageDataUrl: dataUrl, width: 420, height: 300 }
          );
          offset += 40;
        }
        continue;
      }
      if (lower.endsWith(".csv") || lower.endsWith(".tsv")) {
        const text = await file.text();
        const tbl = parseCsvToTableData(text);
        if (tbl) {
          await handleCreateBlock(
            "table",
            { x: Math.round(dropFlowPos.x + offset), y: Math.round(dropFlowPos.y + offset) },
            { title: file.name.replace(/\.[^.]+$/, ""), data: tbl, width: 620, height: 280 }
          );
          offset += 40;
        }
        continue;
      }
      if (lower.endsWith(".md") || lower.endsWith(".txt") || lower.endsWith(".json") || lower.endsWith(".sql")) {
        const text = await file.text();
        const isCode = lower.endsWith(".json") || lower.endsWith(".sql");
        await handleCreateBlock(
          isCode ? "code" : "doc",
          { x: Math.round(dropFlowPos.x + offset), y: Math.round(dropFlowPos.y + offset) },
          {
            title: file.name.replace(/\.[^.]+$/, ""),
            content: text.slice(0, 12000),
            data: isCode ? { language: lower.endsWith(".sql") ? "sql" : "json" } : {},
          }
        );
        offset += 40;
      }
    }
  };

  const handleUpdateLinkedPrd = async (prd: PrdBlock) => {
    try {
      await apiClient.upsertPrdBlock(workspace.project.id, activeEpic.id, prd);
      await refresh();
      notifyToast(`已更新需求 ${prd.id}`, "success");
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "保存需求失败", "error");
    }
  };

  const handlePromoteBlockToPrd = async (block: CanvasBlock) => {
    try {
      const prdId = `FEAT-${Date.now().toString(36).slice(-4).toUpperCase()}`;
      const newPrd: PrdBlock = {
        id: prdId,
        projectId: workspace.project.id,
        epicId: activeEpic.id,
        kind: "feature",
        title: block.title?.trim() || block.content.split("\n")[0]?.slice(0, 28) || "新功能需求",
        content: block.content || block.title || "",
        priority: "P1",
        screenIds: [],
        status: "draft",
        checked: false,
        version: 1,
      };
      await apiClient.upsertPrdBlock(workspace.project.id, activeEpic.id, newPrd);
      await apiClient.upsertCanvasBlock(workspace.project.id, activeEpic.id, {
        ...block,
        blockType: "doc",
        title: newPrd.title,
        linkedBlockId: prdId,
      });
      await refresh();
      notifyToast(`已转为正式结构化 PRD（${prdId}）并双向绑定到此画布卡片`, "success");
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "转需求失败", "error");
    }
  };

  const handleSyncPrdsToCanvas = async () => {
    const placedIds = new Set(boardBlocks.map((b) => b.linkedBlockId).filter(Boolean));
    const missing = activeEpic.prdBlocks.filter((p) => !placedIds.has(p.id));
    if (missing.length === 0) return;

    try {
      let screensMaxBottom = 80;
      for (const s of boardScreens) {
        const m = getScreenCardMetrics(s.viewport);
        screensMaxBottom = Math.max(screensMaxBottom, s.y + m.estimatedHeight);
      }
      const cols = missing.length >= 6 ? 4 : Math.max(2, Math.min(3, missing.length));
      const cardW = 370;
      const cardH = 240;
      const gapX = 36;
      const gapY = 32;
      const padX = 32;
      const padY = 32;
      const baseX = 80;
      const baseY = boardScreens.length > 0 ? Math.round(screensMaxBottom + 110) : 80;
      const rows = Math.ceil(missing.length / cols);
      const frameW = cols * cardW + (cols - 1) * gapX + padX * 2;
      const frameH = rows * cardH + (rows - 1) * gapY + padY * 2;

      await apiClient.upsertCanvasBlock(workspace.project.id, activeEpic.id, {
        id: `FRM-PRD-${Date.now().toString(36).toUpperCase()}`,
        boardId: activeBoardId,
        blockType: "frame",
        title: `01 · ${activeEpic.name} 需求规格 (${missing.length})`,
        color: "emerald",
        x: baseX,
        y: baseY,
        width: frameW,
        height: frameH,
        zIndex: -10,
      });

      const createdIds: string[] = [];
      for (let i = 0; i < missing.length; i++) {
        const prd = missing[i];
        const col = i % cols;
        const row = Math.floor(i / cols);
        const bid = `BLK-PRD-${activeBoardId === "board-main" ? "" : `${activeBoardId.slice(-4)}-`}${prd.id}`;
        createdIds.push(bid);
        await apiClient.upsertCanvasBlock(workspace.project.id, activeEpic.id, {
          id: bid,
          boardId: activeBoardId,
          blockType: "doc",
          title: prd.title,
          content: prd.content,
          linkedBlockId: prd.id,
          x: baseX + padX + col * (cardW + gapX),
          y: baseY + padY + row * (cardH + gapY),
          width: cardW,
          height: cardH,
        });
        for (const sid of prd.screenIds || []) {
          const exists = boardEdges.some((e) => e.source === bid && e.target === sid);
          if (!exists && boardScreens.some((s) => s.id === sid)) {
            await apiClient.upsertEdge(workspace.project.id, activeEpic.id, {
              id: `EDGE-${bid}-${sid}`,
              projectId: workspace.project.id,
              epicId: activeEpic.id,
              boardId: activeBoardId,
              source: bid,
              target: sid,
              label: "对应界面",
            });
          }
        }
      }
      await refresh();
      setFocusRequest({ screenIds: createdIds.slice(0, 6), nonce: Date.now() });
      notifyToast(`已将 ${missing.length} 条需求按 ${cols} 列网格铺入当前画布`, "success");
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "铺入 PRD 失败", "error");
    }
  };

  const handleGeneratePrototypeFromBlock = async (block: CanvasBlock) => {
    const viewport: "mobile" | "desktop" =
      workspace.project.platform === "web-saas" ? "desktop" : "mobile";

    if (block.blockType === "image") {
      await dispatchAgentPrompt({
        prompt: `请先阅读 astmora-studio 的 SKILL.md，参考项目 ${workspace.project.id} 迭代 ${activeEpic.id} 画布上的图片卡 ${block.id}（${block.title}，地址 ${block.imageUrl || "已上传图片"}），在其右侧 (x=${Math.round(block.x + block.width + 80)}, y=${Math.round(block.y)}) 用 studio_upsert_screen 生成一套现代高保真可交互 HTML 原型屏，并用 studio_upsert_edge 将 ${block.id} 连接到新屏幕。`,
        label: `已派发 AI 参考「${block.title}」生成原型`,
      });
      return;
    }

    const linkedPrd = block.linkedBlockId
      ? activeEpic.prdBlocks.find((p) => p.id === block.linkedBlockId)
      : null;
    const pseudoPrd: PrdBlock = linkedPrd ?? {
      id: block.id,
      projectId: workspace.project.id,
      epicId: activeEpic.id,
      kind: "feature",
      title: block.title || "新交互页面",
      content: block.content || block.title || "",
      priority: "P1",
      screenIds: [],
      status: "draft",
      checked: false,
      version: 1,
    };

    try {
      const gen = buildPrototypeFromPrdBlock(pseudoPrd, viewport);
      const sid = `SCR-${Date.now().toString(36).toUpperCase()}`;
      await apiClient.upsertScreen(
        workspace.project.id,
        activeEpic.id,
        {
          id: sid,
          projectId: workspace.project.id,
          epicId: activeEpic.id,
          boardId: activeBoardId,
          title: gen.title,
          route: gen.route,
          viewport,
          template: "live-html",
          summary: gen.summary,
          x: Math.round(block.x + block.width + 80),
          y: Math.round(block.y),
          linkedBlockIds: linkedPrd ? [linkedPrd.id] : [],
          stale: false,
          staleReason: null,
          htmlCode: gen.htmlCode,
          customSections: gen.customSections,
          states: gen.states,
          revisions: [],
          version: 1,
        },
        `由画布卡片 ${block.id} 生成原型`
      );
      await handleAddEdge(block.id, sid, "生成原型");
      await refresh();
      setFocusRequest({ screenIds: [sid], nonce: Date.now() });
      notifyToast(`已在右侧生成可交互原型屏「${gen.title}」`, "success");
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "生成原型失败", "error");
    }
  };

  const handleAskAiAboutBlock = (block: CanvasBlock) => {
    const meta = CANVAS_BLOCK_META[block.blockType];
    void dispatchAgentPrompt({
      prompt: `请先阅读 astmora-studio 的 SKILL.md，针对项目 ${workspace.project.id}（${workspace.project.name}）迭代 ${activeEpic.id} 无限画布中的${meta.label} ${block.id}（「${block.title}」，坐标 x=${block.x}, y=${block.y}），优化其内容并在需要时通过 studio_upsert_canvas_block / studio_upsert_screen / studio_upsert_edge 在右侧空位 (x=${Math.round(block.x + block.width + 80)}, y=${block.y}) 补全配套设计卡片。`,
      label: `已直连 AI 协同优化「${block.title || block.id}」`,
    });
  };

  const handleDispatchSelectionAi = (
    selectedScreens: ScreenNodeData[],
    selectedBlocks: CanvasBlock[],
    instruction: string
  ) => {
    const prdById = new Map(activeEpic.prdBlocks.map((p) => [p.id, p]));
    const { summaryText, anchorX, anchorY } = summarizeSelectionForAi(
      selectedScreens,
      selectedBlocks,
      prdById
    );
    void dispatchAgentPrompt({
      prompt: `请先阅读 astmora-studio 的 SKILL.md，我在项目 ${workspace.project.id}（${workspace.project.name}）迭代 ${activeEpic.id} 的无限画布上框选了以下卡片：\n${summaryText}\n\n请执行我的协同指令：\n${instruction}\n\n如需要新增画布卡片（doc/table/code/mermaid/sticky/frame），请调用 studio_upsert_canvas_block 放置在参考坐标 (x=${anchorX}, y=${anchorY}) 附近；如需要新增交互原型屏，请调用 studio_upsert_screen 并用 studio_upsert_edge 建立关联连线。完成后画布将实时自动同步展示。`,
      label: `已派发选中 ${selectedScreens.length + selectedBlocks.length} 项的 AI 空间协同任务`,
    });
  };

  const handleBranchBlock = async (block: CanvasBlock, side: "right" | "bottom") => {
    try {
      const nextType: CanvasBlockType = block.blockType === "sticky" ? "sticky" : "doc";
      const nextPos =
        side === "right"
          ? { x: Math.round(block.x + block.width + 84), y: Math.round(block.y) }
          : { x: Math.round(block.x), y: Math.round(block.y + block.height + 76) };
      const draft = createDefaultCanvasBlock(
        workspace.project.id,
        activeEpic.id,
        nextType,
        nextPos,
        {
          boardId: activeBoardId,
          title: nextType === "sticky" ? "延伸想法" : `${block.title || "节点"} · 延伸`,
          color: block.color || (nextType === "sticky" ? "sky" : ""),
        }
      );
      const created = await apiClient.upsertCanvasBlock(workspace.project.id, activeEpic.id, draft);
      await handleAddEdge(block.id, created.block.id, "");
      await refresh();
      setFocusRequest({ screenIds: [created.block.id], nonce: Date.now() });
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "延伸节点失败", "error");
    }
  };

  const handleCreateBoard = async (opts: {
    name: string;
    parentId?: string | null;
    template: BoardStarterTemplate;
    icon: CanvasBoardIcon;
    aiPrompt?: string;
  }) => {
    try {
      const res = await apiClient.upsertCanvasBoard(workspace.project.id, activeEpic.id, {
        name: opts.name,
        parentId: opts.parentId ?? null,
        nodeType: "board",
        icon: opts.icon,
      });
      const newBoard = res.board;
      const pid = workspace.project.id;
      const eid = activeEpic.id;
      const bid = newBoard.id;

      // Seed crisp starter cards cleanly according to chosen template
      if (opts.template === "prd") {
        await apiClient.upsertCanvasBlock(pid, eid, {
          boardId: bid,
          blockType: "frame",
          title: `01 · ${opts.name}`,
          color: "emerald",
          x: 48,
          y: 48,
          width: 960,
          height: 680,
          zIndex: -10,
        });
        const doc = await apiClient.upsertCanvasBlock(pid, eid, {
          boardId: bid,
          blockType: "doc",
          title: "背景与核心目标",
          content: "### 业务背景\n- 描述当前要解决的核心问题\n\n### 关键验收条件\n- [ ] 核心主流程完整可用\n- [ ] 边界异常可观测可兜底",
          x: 84,
          y: 92,
          width: 390,
          height: 270,
        });
        const mmd = await apiClient.upsertCanvasBlock(pid, eid, {
          boardId: bid,
          blockType: "mermaid",
          title: "核心业务流程图",
          content: MERMAID_PRESETS[0].code,
          x: 520,
          y: 92,
          width: 450,
          height: 270,
        });
        await apiClient.upsertCanvasBlock(pid, eid, {
          boardId: bid,
          blockType: "table",
          title: "核心字段与规则表",
          data: {
            columns: ["字段 / 规则", "类型", "必填", "说明"],
            rows: [
              ["id", "string", "是", "唯一标识"],
              ["status", "enum", "是", "状态流转值"],
            ],
          },
          x: 84,
          y: 400,
          width: 886,
          height: 280,
        });
        await apiClient.upsertEdge(pid, eid, {
          id: `EDGE-${doc.block.id}-${mmd.block.id}`,
          projectId: pid,
          epicId: eid,
          boardId: bid,
          source: doc.block.id,
          target: mmd.block.id,
          label: "流程拆解",
        });
      } else if (opts.template === "arch") {
        await apiClient.upsertCanvasBlock(pid, eid, {
          boardId: bid,
          blockType: "mermaid",
          title: "系统调用时序图",
          content: MERMAID_PRESETS[1].code,
          x: 80,
          y: 80,
          width: 520,
          height: 330,
        });
        await apiClient.upsertCanvasBlock(pid, eid, {
          boardId: bid,
          blockType: "code",
          title: "数据表 DDL / API 协议",
          content: "CREATE TABLE items (\n  id TEXT PRIMARY KEY,\n  status TEXT NOT NULL DEFAULT 'active',\n  created_at TEXT NOT NULL\n);",
          data: { language: "sql" },
          x: 640,
          y: 80,
          width: 460,
          height: 330,
        });
        await apiClient.upsertCanvasBlock(pid, eid, {
          boardId: bid,
          blockType: "table",
          title: "接口契约清单",
          data: {
            columns: ["Method", "Path", "说明", "鉴权"],
            rows: [
              ["GET", "/api/v1/items", "查询列表", "Bearer"],
              ["POST", "/api/v1/items", "创建记录（幂等）", "Bearer"],
            ],
          },
          x: 80,
          y: 450,
          width: 1020,
          height: 250,
        });
      } else if (opts.template === "meeting") {
        await apiClient.upsertCanvasBlock(pid, eid, {
          boardId: bid,
          blockType: "doc",
          title: `${opts.name} · 议题与结论`,
          content: "### 讨论议题\n1. 核心范围确认\n2. 风险与依赖\n\n### 行动项\n- [ ] @负责人 完成方案评审",
          x: 80,
          y: 80,
          width: 420,
          height: 280,
        });
        for (const [idx, [col, text]] of (
          [
            ["amber", "亮点 / 已有共识："],
            ["rose", "待解阻塞 / 风险点："],
            ["sky", "下步优化想法："],
          ] as const
        ).entries()) {
          await apiClient.upsertCanvasBlock(pid, eid, {
            boardId: bid,
            blockType: "sticky",
            title: "便签",
            color: col,
            content: text,
            x: 540 + idx * 270,
            y: 80,
            width: 245,
            height: 220,
          });
        }
      } else if (opts.template === "ui") {
        const vp: "mobile" | "desktop" =
          workspace.project.platform === "web-saas" ? "desktop" : "mobile";
        const sid = `SCR-${Date.now().toString(36).toUpperCase()}`;
        const scr: ScreenNodeData = {
          id: sid,
          projectId: pid,
          epicId: eid,
          boardId: bid,
          title: `${opts.name} · 主界面`,
          route: `/${sid.toLowerCase()}`,
          viewport: vp,
          template: "live-html",
          summary: "点击体验或双击精审编辑此交互原型",
          x: 80,
          y: 80,
          linkedBlockIds: [],
          stale: false,
          states: { normal: "正常态", empty: "空态", loading: "加载态", error: "异常态" },
          revisions: [],
          version: 1,
        };
        scr.htmlCode = buildFallbackLiveHtml(scr, workspace.project.tokens);
        await apiClient.upsertScreen(pid, eid, scr, "UI 模板初始屏");
        await apiClient.upsertCanvasBlock(pid, eid, {
          boardId: bid,
          blockType: "sticky",
          color: "amber",
          title: "交互评审备注",
          content: "双击左侧原型屏可进行 4 态切换、热区绘制、红线点选改元素与沉浸演示。",
          x: vp === "desktop" ? 570 : 410,
          y: 80,
          width: 260,
          height: 200,
        });
      }

      setSelectedBoardId(bid);
      await refresh();
      notifyToast(`已创建画布文件「${opts.name}」`, "success");

      if (opts.aiPrompt) {
        await dispatchAgentPrompt({
          prompt: `请先阅读 astmora-studio 的 SKILL.md，我刚在项目 ${pid}（${workspace.project.name}）迭代 ${eid} 中新建了独立画布文件「${opts.name}」（board_id="${bid}"）。请根据以下需求直接往 board_id="${bid}" 写入清晰整洁的画布卡片与交互原型（所有 studio_upsert_canvas_block / studio_upsert_screen / studio_upsert_edge 调用务必携带 board_id: "${bid}"）：\n${opts.aiPrompt}`,
          label: `已派发 AI 生成画布「${opts.name}」`,
        });
      }
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "新建画布失败", "error");
    }
  };

  const handleCreateFolder = async (name: string) => {
    try {
      await apiClient.upsertCanvasBoard(workspace.project.id, activeEpic.id, {
        name,
        nodeType: "folder",
        icon: "folder",
      });
      await refresh();
      notifyToast(`已创建文件夹「${name}」`, "success");
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "创建文件夹失败", "error");
    }
  };

  const handleRenameBoard = async (board: CanvasBoard, nextName: string) => {
    try {
      await apiClient.upsertCanvasBoard(workspace.project.id, activeEpic.id, {
        ...board,
        name: nextName,
      });
      await refresh();
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "重命名失败", "error");
    }
  };

  const handleMoveBoardToFolder = async (board: CanvasBoard, folderId: string | null) => {
    try {
      await apiClient.upsertCanvasBoard(workspace.project.id, activeEpic.id, {
        ...board,
        parentId: folderId,
      });
      await refresh();
      notifyToast(`已移动「${board.name}」`, "success");
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "移动画布失败", "error");
    }
  };

  const handleDeleteBoard = async (board: CanvasBoard) => {
    const ok = await confirmDialog({
      title: `删除${board.nodeType === "folder" ? "文件夹" : "画布文件"}：${board.name}`,
      description:
        board.nodeType === "folder"
          ? "文件夹内的画布文件会自动保留到根目录，不会被删除。"
          : "确认将该画布文件移入回收站？后续可在回收站恢复。",
      confirmLabel: "移入回收站",
      danger: true,
    });
    if (!ok) return;
    try {
      await apiClient.deleteCanvasBoard(workspace.project.id, activeEpic.id, board.id);
      if (board.id === activeBoardId) {
        const fallback = boardFiles.find((b) => b.id !== board.id);
        if (fallback) setSelectedBoardId(fallback.id);
      }
      await refresh();
      notifyToast(`已删除「${board.name}」`, "success");
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "删除失败", "error");
    }
  };

  const handleExportBoardJsonCanvas = (board: CanvasBoard) => {
    const bScreens = activeEpic.screens.filter((s) => (s.boardId || "board-main") === board.id);
    const bBlocks = allCanvasBlocks.filter((b) => (b.boardId || "board-main") === board.id);
    const nodeIds = new Set([...bScreens.map((s) => s.id), ...bBlocks.map((b) => b.id)]);
    const bEdges = activeEpic.edges.filter(
      (e) =>
        (e.boardId || "board-main") === board.id || (nodeIds.has(e.source) && nodeIds.has(e.target))
    );
    const prdById = new Map(activeEpic.prdBlocks.map((p) => [p.id, p]));
    const doc = exportBoardToJsonCanvas(board, bScreens, bBlocks, bEdges, prdById);
    const blob = new Blob([JSON.stringify(doc, null, 2)], {
      type: "application/json;charset=utf-8",
    });
    const safeName = (board.name || board.id).replace(/[\\/:*?"<>|]/g, "_");
    const a = document.createElement("a");
    a.href = URL.createObjectURL(blob);
    a.download = `${safeName}.canvas`;
    a.click();
    notifyToast(`已导出标准 JSON Canvas 1.0 文件「${safeName}.canvas」`, "success");
  };

  const handleExportBoardMarkdown = (board: CanvasBoard) => {
    const bScreens = activeEpic.screens.filter((s) => (s.boardId || "board-main") === board.id);
    const bBlocks = allCanvasBlocks.filter((b) => (b.boardId || "board-main") === board.id);
    const nodeIds = new Set([...bScreens.map((s) => s.id), ...bBlocks.map((b) => b.id)]);
    const bEdges = activeEpic.edges.filter(
      (e) =>
        (e.boardId || "board-main") === board.id || (nodeIds.has(e.source) && nodeIds.has(e.target))
    );
    const scopedEpic = {
      ...activeEpic,
      name: `${activeEpic.name} · ${board.name}`,
      screens: bScreens,
      canvasBlocks: bBlocks,
      edges: bEdges,
      prdBlocks:
        board.id === "board-main"
          ? activeEpic.prdBlocks
          : activeEpic.prdBlocks.filter((p) => bBlocks.some((cb) => cb.linkedBlockId === p.id)),
    };
    const md = exportSpatialWorkspaceMarkdown(workspace.project, scopedEpic);
    const blob = new Blob([md], { type: "text/markdown;charset=utf-8" });
    const safeName = (board.name || board.id).replace(/[\\/:*?"<>|]/g, "_");
    const a = document.createElement("a");
    a.href = URL.createObjectURL(blob);
    a.download = `${safeName}.md`;
    a.click();
    notifyToast(`已导出画布文档「${safeName}.md」`, "success");
  };

  const handleImportJsonCanvasFile = async (file: File) => {
    try {
      const text = await file.text();
      const baseName = file.name.replace(/\.(canvas|json)$/i, "").trim() || "导入画布";
      const createdBoard = await apiClient.upsertCanvasBoard(
        workspace.project.id,
        activeEpic.id,
        { name: baseName, nodeType: "board", icon: "canvas" }
      );
      const targetBid = createdBoard.board.id;
      const imported = parseJsonCanvasFile(text, workspace.project.id, activeEpic.id, targetBid);
      for (const blk of imported.blocks) {
        await apiClient.upsertCanvasBlock(workspace.project.id, activeEpic.id, blk);
      }
      for (const scr of imported.screens) {
        await apiClient.upsertScreen(
          workspace.project.id,
          activeEpic.id,
          scr as ScreenNodeData,
          `从 ${file.name} 导入`
        );
      }
      for (const edge of imported.edges) {
        await apiClient.upsertEdge(workspace.project.id, activeEpic.id, edge as typeof activeEpic.edges[number]);
      }
      setSelectedBoardId(targetBid);
      await refresh();
      notifyToast(
        `已导入「${file.name}」为新画布（${imported.blocks.length} 卡片 / ${imported.screens.length} 原型屏 / ${imported.edges.length} 连线）`,
        "success"
      );
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "导入 .canvas 文件失败", "error");
    }
  };

  const handleExportAllMarkdown = () => {
    if (activeBoard) {
      handleExportBoardMarkdown(activeBoard);
      return;
    }
    const md = exportSpatialWorkspaceMarkdown(workspace.project, activeEpic);
    const blob = new Blob([md], { type: "text/markdown;charset=utf-8" });
    const a = document.createElement("a");
    a.href = URL.createObjectURL(blob);
    a.download = `${workspace.project.id}-${activeEpic.id}-workspace.md`;
    a.click();
    notifyToast("已将画布完整导出为 .md", "success");
  };

  const handleDuplicateBoard = async (board: CanvasBoard) => {
    const pid = workspace.project.id;
    const eid = activeEpic.id;
    try {
      const res = await apiClient.upsertCanvasBoard(pid, eid, {
        name: `${board.name} 副本`,
        parentId: board.parentId ?? null,
        nodeType: "board",
        icon: board.icon || "canvas",
        description: board.description || "",
      });
      const targetBoardId = res.board.id;
      const srcBlocks = allCanvasBlocks.filter((b) => (b.boardId || "board-main") === board.id);
      const srcIds = new Set(srcBlocks.map((b) => b.id));
      const srcEdges = activeEpic.edges.filter(
        (e) => (e.boardId || "board-main") === board.id && srcIds.has(e.source) && srcIds.has(e.target)
      );
      const { blocks: clonedBlocks, edges: clonedEdges } = cloneBlocksForPaste(
        srcBlocks,
        srcEdges,
        targetBoardId,
        { dx: 0, dy: 0 }
      );
      for (const b of clonedBlocks) {
        await apiClient.upsertCanvasBlock(pid, eid, b);
      }
      for (const e of clonedEdges) {
        await apiClient.upsertEdge(pid, eid, e);
      }
      await refresh();
      setSelectedBoardId(targetBoardId);
      notifyToast(`已复制画布「${res.board.name}」（含 ${clonedBlocks.length} 张卡片）`, "success");
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "复制画布失败", "error");
    }
  };

  const inspectedScreen = inspectorState
    ? activeEpic.screens.find((s) => s.id === inspectorState.screenId) ?? null
    : null;

  const pickerPresets = templatePickerVp ? getTemplatesForViewport(templatePickerVp) : [];

  return (
    <div className="relative h-full w-full flex overflow-hidden">
      {/* Collapsible Built-in Multi-File Canvas Directory Tree */}
      {boardTreeOpen && (
        <BoardTreeSidebar
          boards={allBoards}
          activeBoardId={activeBoardId}
          allScreens={activeEpic.screens}
          allBlocks={allCanvasBlocks}
          canWrite={canWrite}
          onSelectBoard={(bid) => setSelectedBoardId(bid)}
          onCreateBoard={handleCreateBoard}
          onCreateFolder={handleCreateFolder}
          onRenameBoard={handleRenameBoard}
          onDuplicateBoard={handleDuplicateBoard}
          onMoveBoardToFolder={handleMoveBoardToFolder}
          onDeleteBoard={handleDeleteBoard}
          onExportBoardJsonCanvas={handleExportBoardJsonCanvas}
          onExportBoardMarkdown={handleExportBoardMarkdown}
          onImportJsonCanvasFile={handleImportJsonCanvasFile}
          onFocusFrame={(frameId) =>
            setFocusRequest({ screenIds: [frameId], nonce: Date.now() })
          }
          onCollapse={() => setBoardTreeOpen(false)}
        />
      )}

      <div className="relative flex-1 min-w-0 h-full overflow-hidden">
      <LanhuFlowCanvas
        screens={boardScreens}
        canvasBlocks={boardBlocks}
        prdBlocks={activeEpic.prdBlocks}
        edges={boardEdges}
        tokens={effectiveTokens}
        pins={activeEpic.pins}
        canWrite={canWrite}
        highlightedScreenIds={highlightedScreenIds}
        focusRequest={focusRequest}
        selectIdsRequest={selectIdsRequest}
        activeBoardId={activeBoardId}
        activeBoardName={activeBoard?.name || "主画布"}
        boardTreeOpen={boardTreeOpen}
        onToggleBoardTree={() => setBoardTreeOpen((v) => !v)}
        canUndo={historyRef.current.canUndo}
        canRedo={historyRef.current.canRedo}
        undoLabel={historyRef.current.undoLabel}
        redoLabel={historyRef.current.redoLabel}
        onUndo={() => void handleUndo()}
        onRedo={() => void handleRedo()}
        onCommitCanvasMove={(sm, bm, lbl) => void handleCommitCanvasMove(sm, bm, lbl)}
        onBatchDelete={(sids, bids, eids) => void handleBatchDelete(sids, bids, eids)}
        onDuplicateBlocks={(bids) => void handleDuplicateBlocks(bids)}
        onCopyBlocks={handleCopySelection}
        onPasteInternalBlocks={() => handlePasteInternalClipboard()}
        onDropFiles={(files, pos) => void handleDropFilesOnCanvas(files, pos)}
        onMoveScreen={handleMoveScreen}
        onMoveScreensBatch={(positions) => void handleMoveScreensBatch(positions)}
        onAddScreen={openTemplatePicker}
        onUploadImageScreen={handleUploadImageScreen}
        onDeleteScreen={handleDeleteScreen}
        onCreateBlock={(bType, pos, ov) => void handleCreateBlock(bType, pos, ov)}
        onUpdateBlock={(blk) => void handleUpdateBlock(blk)}
        onUpdateLinkedPrd={(prd) => void handleUpdateLinkedPrd(prd)}
        onPromoteBlockToPrd={(blk) => void handlePromoteBlockToPrd(blk)}
        onDeleteBlock={(bid) => void handleDeleteBlock(bid)}
        onUpdateBlockLayout={(items) => void handleUpdateBlockLayout(items)}
        onSyncPrdsToCanvas={() => void handleSyncPrdsToCanvas()}
        onGeneratePrototypeFromBlock={(blk) => void handleGeneratePrototypeFromBlock(blk)}
        onAskAiAboutBlock={handleAskAiAboutBlock}
        onBranchBlock={(blk, side) => void handleBranchBlock(blk, side)}
        onDispatchSelectionAi={handleDispatchSelectionAi}
        onToggleViewport={(sid, nextVp) => void handleToggleViewport(sid, nextVp)}
        onInspectInDrawer={(sid) => openDrawer({ type: "screen", id: sid })}
        onOpenPrdBlock={(bid) => openDrawer({ type: "prd_block", id: bid })}
        onToggleTokensDrawer={() => setTokensDrawerOpen((v) => !v)}
        tokensDrawerOpen={tokensDrawerOpen}
        onStartPresentMode={() => {
          const first = boardScreens[0] ?? activeEpic.screens[0];
          if (first) {
            setPresentOnOpen(true);
            openInspector(first.id, "interact");
          }
        }}
        onSwitchToDoc={() => setActiveSection("prd") /* 切换到文档阅读流 */}
        onExportJsonCanvas={() => activeBoard && handleExportBoardJsonCanvas(activeBoard)}
        onImportJsonCanvasFile={(file) => void handleImportJsonCanvasFile(file)}
        onExportMarkdown={handleExportAllMarkdown}
        onAiCoCreate={() =>
          void dispatchAgentPrompt({
            prompt: `请先阅读 astmora-studio 的 SKILL.md，针对项目 ${workspace.project.id}（${workspace.project.name}）迭代 ${activeEpic.id} 的画布文件「${activeBoard?.name || "主画布"}」（board_id="${activeBoardId}"），先查看该画布已有内容（studio_list_canvas_blocks / studio_list_screens），再通过 studio_upsert_canvas_block / studio_upsert_screen / studio_upsert_edge（务必传 board_id: "${activeBoardId}"）补齐清晰整洁的分区、需求文档卡、流程图、字段表格或可交互 UI 原型屏。`,
            label: `已直连 AI 共创画布「${activeBoard?.name || "主画布"}」`,
          })
        }
        onCopyInfo={(text, label) => {
          void navigator.clipboard?.writeText(text);
          notifyToast(`已复制${label}`, "success");
        }}
        onAddEdge={handleAddEdge}
        onUpdateEdge={handleUpdateEdge}
        onDeleteEdge={handleDeleteEdge}
        onAutoLayout={handleAutoLayout}
        onQuickSyncScreen={handleQuickSyncScreen}
        onOpenInspector={(sid, mode) => {
          setPresentOnOpen(false);
          handleOpenInspectorFromCanvas(sid, mode);
        }}
      />

      {tokensDrawerOpen && (
        <LiveTokenDrawer
          tokens={effectiveTokens}
          dirty={tokensDirty}
          saving={savingTokens}
          canWrite={canWrite}
          onChange={setTokensDraft}
          onReset={() => setTokensDraft(null)}
          onSave={handleSaveLiveTokens}
          onClose={() => setTokensDrawerOpen(false)}
        />
      )}

      {inspectedScreen && (
        <ScreenInspectorModal
          projectId={workspace.project.id}
          epicId={activeEpic.id}
          screen={inspectedScreen}
          allScreens={activeEpic.screens}
          edges={activeEpic.edges}
          tokens={effectiveTokens}
          prdBlocks={activeEpic.prdBlocks}
          pins={activeEpic.pins}
          initialMode={inspectorState!.mode}
          initialPresent={presentOnOpen}
          canWrite={canWrite}
          onSelectScreen={(sid) => openInspector(sid, inspectorState!.mode)}
          onUpdateScreen={async (sid, patch, revisionNote) => {
            const target = activeEpic.screens.find((s) => s.id === sid);
            if (!target) return;
            await apiClient.upsertScreen(
              workspace.project.id,
              activeEpic.id,
              { ...target, ...patch },
              revisionNote
            );
            await refresh();
          }}
          onRollbackScreen={async (sid, targetVersion) => {
            try {
              await apiClient.rollbackScreen(workspace.project.id, activeEpic.id, sid, targetVersion);
              await refresh();
              notifyToast(`已回滚至版本 v${targetVersion}`, "success");
            } catch (err) {
              notifyToast(err instanceof Error ? err.message : "版本回滚失败", "error");
            }
          }}
          onSaveHotspotEdge={async (sourceId, targetId, label, condition, edgeId) => {
            if (edgeId) {
              await apiClient.upsertEdge(workspace.project.id, activeEpic.id, {
                id: edgeId,
                projectId: workspace.project.id,
                epicId: activeEpic.id,
                source: sourceId,
                target: targetId,
                label,
                condition,
              });
              await refresh();
            } else {
              await handleAddEdge(sourceId, targetId, label, condition);
            }
          }}
          onDeleteEdge={handleDeleteEdge}
          onOpenPrdBlock={(bid) => openDrawer({ type: "prd_block", id: bid })}
          onUpdatePrdBlock={async (block: PrdBlock) => {
            await apiClient.upsertPrdBlock(workspace.project.id, activeEpic.id, block);
            await refresh();
            notifyToast(`已保存需求 ${block.id}`, "success");
          }}
          onAddPin={async (pinInput) => {
            await apiClient.upsertPin(workspace.project.id, activeEpic.id, {
              ...pinInput,
              id: `PIN-${Date.now().toString(36).toUpperCase()}`,
              projectId: workspace.project.id,
              epicId: activeEpic.id,
              createdAt: new Date().toISOString(),
            });
            await refresh();
            notifyToast("已添加定位评审图钉", "success");
          }}
          onResolvePin={async (pinId) => {
            await apiClient.resolvePin(
              workspace.project.id,
              activeEpic.id,
              pinId,
              "精审弹窗内已标记解决"
            );
            await refresh();
            notifyToast("图钉已标记解决", "success");
          }}
          onConvertPinToBug={async (pin) => {
            const now = new Date().toISOString();
            await apiClient.upsertWorkItem(workspace.project.id, {
              id: `BUG-${Date.now().toString(36).toUpperCase()}`,
              projectId: workspace.project.id,
              epicId: activeEpic.id,
              itemType: "bug",
              title: `[UI批注转缺陷] ${pin.content.slice(0, 48)}`,
              description: `来自画面 ${pin.screenId} (${pin.xPercent}%, ${pin.yPercent}%) 批注: ${pin.content}`,
              role: "frontend",
              priority: "P1",
              severity: "major",
              status: "active",
              assignee: "前端研发",
              reporter: pin.authorName,
              estimateHours: 2,
              labels: ["ui-pin"],
              linkedBlockIds: [],
              linkedScreenIds: [pin.screenId],
              linkedPinId: pin.id,
              stale: false,
              checklist: [],
              reproSteps: pin.content,
              version: 1,
              createdAt: now,
              updatedAt: now,
            });
            await qc.invalidateQueries({ queryKey: ["workItems", workspace.project.id] });
            await refresh();
            notifyToast("已一键转化为 Bug 工单", "success");
          }}
          onMarkScreenSynced={handleQuickSyncScreen}
          onCopyAgentTask={async (prompt, label) => {
            await dispatchAgentPrompt({
              prompt,
              label: label || "已派发原型协同任务给 Astmora AI",
            });
          }}
          onClose={() => {
            setPresentOnOpen(false);
            closeInspector();
          }}
        />
      )}

      {/* Template Picker Modal for creating rich interactive screens */}
      <ModalShell
        open={Boolean(templatePickerVp)}
        onClose={() => setTemplatePickerVp(null)}
        title={templatePickerVp === "desktop" ? "新建 PC 交互原型画板" : "新建手机端交互原型画板"}
        icon={
          templatePickerVp === "desktop" ? (
            <Monitor className="w-4 h-4" />
          ) : (
            <Smartphone className="w-4 h-4" />
          )
        }
        maxWidth="max-w-2xl"
      >
        <form onSubmit={handleConfirmCreateScreen} className="space-y-4">
          <div className="space-y-2">
            <div className="text-[12px] font-semibold flex items-center gap-1.5">
              <Sparkles className="w-3.5 h-3.5 text-[var(--accent)]" />
              选择高保真交互原型模板（自动继承项目 Design Tokens，支持红线与 4 态预览）
            </div>
            <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
              {pickerPresets.map((preset) => {
                const active = selectedTemplateId === preset.id;
                return (
                  <button
                    key={preset.id}
                    type="button"
                    onClick={() => {
                      setSelectedTemplateId(preset.id);
                      setNewScreenTitle(preset.name);
                      setNewScreenRoute(preset.defaultRoute);
                    }}
                    className={`text-left p-3 rounded-xl border transition space-y-1 ${
                      active
                        ? "border-[var(--accent)] bg-[var(--accent-soft)] ring-1 ring-[var(--accent)]"
                        : "border-[var(--line)] bg-[var(--surface-subtle)] hover:border-[var(--line-strong)]"
                    }`}
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="font-semibold text-[13px]">{preset.name}</span>
                      <span className="text-[10.5px] px-1.5 py-0.5 rounded bg-[var(--panel)] border border-[var(--line)] text-[var(--muted)]">
                        {preset.category}
                      </span>
                    </div>
                    <div className="text-[11.5px] text-[var(--muted)] leading-relaxed">
                      {preset.description}
                    </div>
                  </button>
                );
              })}

              <button
                type="button"
                onClick={() => {
                  setSelectedTemplateId("blank");
                  setNewScreenTitle(
                    templatePickerVp === "desktop"
                      ? `空白 PC 页 ${activeEpic.screens.length + 1}`
                      : `空白手机页 ${activeEpic.screens.length + 1}`
                  );
                  setNewScreenRoute(`/page-${activeEpic.screens.length + 1}`);
                }}
                className={`text-left p-3 rounded-xl border border-dashed transition space-y-1 ${
                  selectedTemplateId === "blank"
                    ? "border-[var(--accent)] bg-[var(--accent-soft)]"
                    : "border-[var(--line-strong)] hover:border-[var(--accent)]"
                }`}
              >
                <div className="font-semibold text-[13px] flex items-center gap-1.5">
                  <Layers className="w-3.5 h-3.5 text-[var(--muted)]" />
                  空白画板
                </div>
                <div className="text-[11.5px] text-[var(--muted)]">
                  从零自定义 HTML 活代码或交给 AI Agent 生成界面
                </div>
              </button>
            </div>
          </div>

          <div className="grid grid-cols-1 sm:grid-cols-2 gap-3 pt-1">
            <div>
              <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">
                页面名称 *
              </label>
              <input
                required
                value={newScreenTitle}
                onChange={(e) => setNewScreenTitle(e.target.value)}
                placeholder="例如：订单管理列表页"
                className="studio-input w-full"
              />
            </div>
            <div>
              <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">
                页面路由
              </label>
              <input
                value={newScreenRoute}
                onChange={(e) => setNewScreenRoute(e.target.value)}
                placeholder="/orders/list"
                className="studio-input w-full font-mono"
              />
            </div>
          </div>

          <div className="flex justify-end gap-2 pt-2 border-t border-[var(--line)]">
            <button
              type="button"
              onClick={() => setTemplatePickerVp(null)}
              className="studio-btn-secondary"
            >
              取消
            </button>
            <button type="submit" disabled={creatingScreen} className="studio-btn-primary">
              {creatingScreen ? "创建中..." : "创建并定位画板"}
            </button>
          </div>
        </form>
      </ModalShell>
      </div>
    </div>
  );
}
