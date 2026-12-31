import { useCallback, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Layers, Monitor, Smartphone, Sparkles } from "lucide-react";
import { ModalShell } from "@/components/ui";
import { apiClient } from "@/lib/apiClient";
import { buildFallbackLiveHtml } from "@/lib/studioHelpers";
import { confirmDialog, notifyToast } from "@/stores/feedbackStore";
import { useWorkbenchStore } from "@/stores/workbenchStore";
import type { DesignTokens, ProjectWorkspaceData, ScreenNodeData } from "@/types";
import { getScreenCardMetrics, LanhuFlowCanvas } from "./LanhuFlowCanvas";
import { LiveTokenDrawer } from "./LiveTokenDrawer";
import { ScreenInspectorModal, type InspectorMode } from "./ScreenInspectorModal";
import { getTemplatesForViewport, type ScreenTemplatePreset } from "./screenTemplates";

export function CanvasView() {
  const qc = useQueryClient();
  const projectId = useWorkbenchStore((s) => s.selectedProjectId);
  const epicId = useWorkbenchStore((s) => s.selectedEpicId);
  const canWrite = useWorkbenchStore((s) => s.canWrite);
  const highlightedScreenIds = useWorkbenchStore((s) => s.highlightedScreenIds);
  const inspectorState = useWorkbenchStore((s) => s.inspectorState);
  const openInspector = useWorkbenchStore((s) => s.openInspector);
  const closeInspector = useWorkbenchStore((s) => s.closeInspector);
  const openDrawer = useWorkbenchStore((s) => s.openDrawer);

  const [focusRequest, setFocusRequest] = useState<{ screenIds: string[]; nonce: number } | null>(null);
  const [templatePickerVp, setTemplatePickerVp] = useState<"mobile" | "desktop" | null>(null);
  const [selectedTemplateId, setSelectedTemplateId] = useState<string>("__first__");
  const [newScreenTitle, setNewScreenTitle] = useState("");
  const [newScreenRoute, setNewScreenRoute] = useState("");
  const [creatingScreen, setCreatingScreen] = useState(false);
  const [tokensDrawerOpen, setTokensDrawerOpen] = useState(false);
  const [tokensDraft, setTokensDraft] = useState<DesignTokens | null>(null);
  const [savingTokens, setSavingTokens] = useState(false);
  const [presentOnOpen, setPresentOnOpen] = useState(false);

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

  const nextScreenX = () => {
    if (activeEpic.screens.length === 0) return 80;
    let maxRightEdge = 0;
    for (const s of activeEpic.screens) {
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

  const handleUploadImageScreen = async (title: string, dataUrl: string) => {
    try {
      const id = `IMG-${Date.now().toString(36).toUpperCase()}`;
      await apiClient.upsertScreen(
        workspace.project.id,
        activeEpic.id,
        {
          id,
          projectId: workspace.project.id,
          epicId: activeEpic.id,
          title: title || "设计稿图片",
          route: `/design/${id.toLowerCase()}`,
          viewport: "mobile",
          template: "uploaded-image",
          summary: "上传高保真设计稿图片",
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
      notifyToast(`设计稿「${title || "图片"}」已上墙`, "success");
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
    await apiClient.upsertEdge(workspace.project.id, activeEpic.id, {
      id: `EDGE-${Date.now().toString(36).toUpperCase()}`,
      projectId: workspace.project.id,
      epicId: activeEpic.id,
      source,
      target,
      label,
      condition,
    });
    await refresh();
  };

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
    await apiClient.upsertEdge(workspace.project.id, activeEpic.id, { ...existing, label });
    await refresh();
  };

  const handleDeleteEdge = async (edgeId: string) => {
    const nextEpic = {
      ...activeEpic,
      edges: activeEpic.edges.filter((e) => e.id !== edgeId),
    };
    await apiClient.saveEpic(workspace.project.id, nextEpic);
    await refresh();
  };

  const handleAutoLayout = async () => {
    const cols = 3;
    const hGap = 72;
    const vGap = 76;
    const updatedScreens: ScreenNodeData[] = [];
    let cursorY = 80;

    for (let rowStart = 0; rowStart < activeEpic.screens.length; rowStart += cols) {
      const rowItems = activeEpic.screens.slice(rowStart, rowStart + cols);
      let cursorX = 80;
      let maxRowHeight = 0;
      for (const s of rowItems) {
        const { cardWidth, estimatedHeight } = getScreenCardMetrics(s.viewport);
        updatedScreens.push({ ...s, x: cursorX, y: cursorY });
        cursorX += cardWidth + hGap;
        maxRowHeight = Math.max(maxRowHeight, estimatedHeight);
      }
      cursorY += maxRowHeight + vGap;
    }

    await apiClient.saveEpic(workspace.project.id, { ...activeEpic, screens: updatedScreens });
    await refresh();
  };

  const inspectedScreen = inspectorState
    ? activeEpic.screens.find((s) => s.id === inspectorState.screenId) ?? null
    : null;

  const pickerPresets = templatePickerVp ? getTemplatesForViewport(templatePickerVp) : [];

  return (
    <div className="relative h-full w-full overflow-hidden">
      <LanhuFlowCanvas
        screens={activeEpic.screens}
        edges={activeEpic.edges}
        tokens={effectiveTokens}
        pins={activeEpic.pins}
        canWrite={canWrite}
        highlightedScreenIds={highlightedScreenIds}
        focusRequest={focusRequest}
        onMoveScreen={handleMoveScreen}
        onAddScreen={openTemplatePicker}
        onUploadImageScreen={handleUploadImageScreen}
        onDeleteScreen={handleDeleteScreen}
        onToggleViewport={(sid, nextVp) => void handleToggleViewport(sid, nextVp)}
        onInspectInDrawer={(sid) => openDrawer({ type: "screen", id: sid })}
        onOpenPrdBlock={(bid) => openDrawer({ type: "prd_block", id: bid })}
        onToggleTokensDrawer={() => setTokensDrawerOpen((v) => !v)}
        tokensDrawerOpen={tokensDrawerOpen}
        onStartPresentMode={() => {
          if (activeEpic.screens[0]) {
            setPresentOnOpen(true);
            openInspector(activeEpic.screens[0].id, "interact");
          }
        }}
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
          onSaveHotspotEdge={async (sourceId, targetId, label, condition) => {
            await handleAddEdge(sourceId, targetId, label, condition);
          }}
          onDeleteEdge={handleDeleteEdge}
          onOpenPrdBlock={(bid) => openDrawer({ type: "prd_block", id: bid })}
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
          onCopyAgentTask={async (prompt) => {
            await navigator.clipboard.writeText(prompt);
            notifyToast("已复制 Agent 任务提示词到剪贴板", "success");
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
  );
}
