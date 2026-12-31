import { useEffect, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Bold,
  CheckCircle2,
  CheckSquare,
  Code,
  ExternalLink,
  FileText,
  GitBranch,
  ImagePlus,
  Layers,
  Link2,
  ListChecks,
  Maximize2,
  Minimize2,
  Paperclip,
  Pencil,
  Plus,
  Sparkles,
  Table2,
  Trash2,
  Upload,
  X,
} from "lucide-react";
import { CommentsPanel } from "@/components/CommentsPanel";
import { MarkdownView } from "@/components/MarkdownView";
import { entityTypeLabel, PriorityBadge, StatusBadge } from "@/components/ui";
import { apiClient, HttpError, resolveBlobUrl } from "@/lib/apiClient";
import { DOC_TEMPLATES } from "@/lib/docTemplates";
import { extractPastedImageFile, uploadImageAsMarkdown } from "@/lib/markdownMedia";
import { formatShortTime } from "@/lib/studioHelpers";
import { confirmDialog, notifyToast, useFeedbackStore } from "@/stores/feedbackStore";
import { useWorkbenchStore } from "@/stores/workbenchStore";
import type { WorkItem, WorkItemRelation } from "@/types";

export function DetailDrawer() {
  const qc = useQueryClient();
  const drawer = useWorkbenchStore((s) => s.drawer);
  const openDrawer = useWorkbenchStore((s) => s.openDrawer);
  const projectId = useWorkbenchStore((s) => s.selectedProjectId);
  const epicId = useWorkbenchStore((s) => s.selectedEpicId);
  const embedMode = useWorkbenchStore((s) => s.embedMode);
  const canWrite = useWorkbenchStore((s) => s.canWrite);
  const setActiveSection = useWorkbenchStore((s) => s.setActiveSection);
  const openInspector = useWorkbenchStore((s) => s.openInspector);

  const [expanded, setExpanded] = useState(false);
  const [bottomTab, setBottomTab] = useState<"comments" | "timeline">("comments");

  // WorkItem controlled editing buffers
  const [titleDraft, setTitleDraft] = useState("");
  const [descDraft, setDescDraft] = useState("");
  const [descMode, setDescMode] = useState<"preview" | "edit">("preview");
  const [assigneeDraft, setAssigneeDraft] = useState("");
  const [branchDraft, setBranchDraft] = useState("");
  const [subTitle, setSubTitle] = useState("");
  const [checkText, setCheckText] = useState("");
  const [labelText, setLabelText] = useState("");
  const [relTargetId, setRelTargetId] = useState("");
  const [relType, setRelType] = useState<WorkItemRelation["relationType"]>("relates_to");
  const [linkBlockId, setLinkBlockId] = useState("");
  const [linkScreenId, setLinkScreenId] = useState("");
  const [conflictMsg, setConflictMsg] = useState<string | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [uploadingDescImg, setUploadingDescImg] = useState(false);
  const descImgRef = useRef<HTMLInputElement>(null);

  // Esc closes drawer when no confirmation dialog is open
  useEffect(() => {
    if (!drawer) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !useFeedbackStore.getState().pendingConfirm) {
        openDrawer(null);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [drawer, openDrawer]);

  const { data: workspace } = useQuery({
    queryKey: ["workspace", projectId],
    queryFn: () => apiClient.getWorkspace(projectId),
    enabled: Boolean(drawer && projectId),
  });

  const { data: workItemsData } = useQuery({
    queryKey: ["workItems", projectId],
    queryFn: () => apiClient.listWorkItems(projectId),
    enabled: Boolean(drawer && projectId),
  });

  const { data: cyclesData } = useQuery({
    queryKey: ["cycles", projectId],
    queryFn: () => apiClient.listCycles(projectId),
    enabled: Boolean(drawer && projectId && drawer.type === "work_item"),
  });

  const { data: modulesData } = useQuery({
    queryKey: ["modules", projectId],
    queryFn: () => apiClient.listModules(projectId),
    enabled: Boolean(drawer && projectId && drawer.type === "work_item"),
  });

  const { data: relationsData } = useQuery({
    queryKey: ["workItemRelations", projectId, drawer?.id],
    queryFn: () => apiClient.listRelations(projectId, drawer!.id),
    enabled: Boolean(drawer && projectId && drawer.type === "work_item"),
  });

  const { data: gitLinksData } = useQuery({
    queryKey: ["gitLinks", projectId, drawer?.id],
    queryFn: () => apiClient.listGitLinks(projectId, drawer!.id),
    enabled: Boolean(drawer && projectId && drawer.type === "work_item"),
  });

  const { data: attachmentsData } = useQuery({
    queryKey: ["attachments", projectId, drawer?.type, drawer?.id],
    queryFn: () => apiClient.listAttachments(projectId, drawer!.type, drawer!.id),
    enabled: Boolean(drawer && projectId),
  });

  const { data: activityData } = useQuery({
    queryKey: ["activity", projectId],
    queryFn: () => apiClient.listActivity(projectId, 40),
    enabled: Boolean(drawer && projectId && bottomTab === "timeline"),
  });

  const { data: membersData } = useQuery({
    queryKey: ["members"],
    queryFn: () => apiClient.listMembers(),
    enabled: Boolean(drawer),
  });
  const memberAssignees = membersData?.members ?? [];

  const allWorkItems = workItemsData?.workItems ?? [];
  const workItem = allWorkItems.find((w) => w.id === drawer?.id);

  useEffect(() => {
    if (workItem) {
      setTitleDraft(workItem.title);
      setDescDraft(workItem.description || workItem.reproSteps || "");
      setAssigneeDraft(workItem.assignee || "");
      setBranchDraft(workItem.branchName || "");
      setDescMode("preview");
      setConflictMsg(null);
    }
  }, [
    workItem?.id,
    workItem?.title,
    workItem?.description,
    workItem?.reproSteps,
    workItem?.assignee,
    workItem?.branchName,
    workItem?.version,
  ]);

  if (!drawer || !projectId) return null;

  const activeEpic =
    workspace?.epics.find((e) => e.id === (epicId || workspace.project.activeEpicId)) ??
    workspace?.epics[0];
  const allPrdBlocks = workspace?.epics.flatMap((e) => e.prdBlocks) ?? [];
  const allScreens = workspace?.epics.flatMap((e) => e.screens) ?? [];
  const prdBlock = allPrdBlocks.find((b) => b.id === drawer.id);
  const screen = allScreens.find((s) => s.id === drawer.id);
  const testCase = workspace?.epics.flatMap((e) => e.testCases).find((tc) => tc.id === drawer.id);
  const attachments = attachmentsData?.attachments ?? [];

  const subItems = workItem ? allWorkItems.filter((w) => w.parentId === workItem.id) : [];
  const relations = relationsData?.relations ?? [];
  const gitLinks = gitLinksData?.links ?? [];
  const cycles = cyclesData?.cycles ?? [];
  const modules = modulesData?.modules ?? [];
  const epics = workspace?.epics ?? [];
  const entityEvents = (activityData?.events ?? []).filter((ev) => ev.entityId === drawer.id);

  const patchItem = async (next: WorkItem) => {
    if (!canWrite) {
      notifyToast("当前账号为只读访客，无法修改工作项", "warning");
      return;
    }
    try {
      setConflictMsg(null);
      await apiClient.patchWorkItem(projectId, next.id, next, next.version);
      await qc.invalidateQueries({ queryKey: ["workItems", projectId] });
      await qc.invalidateQueries({ queryKey: ["workspace", projectId] });
      await qc.invalidateQueries({ queryKey: ["burndown", projectId] });
      await qc.invalidateQueries({ queryKey: ["projects"] });
    } catch (err) {
      if (err instanceof HttpError && err.status === 409) {
        setConflictMsg("该工单已被其他成员或智能体更新，请刷新最新内容后再修改。");
      } else {
        const message = err instanceof Error ? err.message : "保存失败，请重试";
        setConflictMsg(message);
        notifyToast(message, "error");
      }
    }
  };

  const handleDeleteWorkItem = async () => {
    if (!workItem || !canWrite || deleting) return;
    const ok = await confirmDialog({
      title: `移入回收站：${workItem.id}`,
      description: `确认将「${workItem.title}」移入回收站？后续可在「测试与质量 → 门禁与回收站」随时恢复。`,
      confirmLabel: "移入回收站",
      danger: true,
    });
    if (!ok) return;
    setDeleting(true);
    try {
      await apiClient.deleteWorkItem(projectId, workItem.id);
      await qc.invalidateQueries({ queryKey: ["workItems", projectId] });
      await qc.invalidateQueries({ queryKey: ["workspace", projectId] });
      await qc.invalidateQueries({ queryKey: ["burndown", projectId] });
      await qc.invalidateQueries({ queryKey: ["projects"] });
      await qc.invalidateQueries({ queryKey: ["trash", projectId] });
      openDrawer(null);
      notifyToast(`已将 ${workItem.id} 移入回收站，可在回收站恢复`, "success");
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "删除失败", "error");
    } finally {
      setDeleting(false);
    }
  };

  const handleToggleDescCheckbox = (lineIndex: number, checked: boolean) => {
    if (!workItem || !canWrite) return;
    const lines = descDraft.split("\n");
    if (lineIndex < 0 || lineIndex >= lines.length) return;
    lines[lineIndex] = checked
      ? lines[lineIndex].replace(/-\s*\[\s*\]/, "- [x]")
      : lines[lineIndex].replace(/-\s*\[[xX]\]/, "- [ ]");
    const nextDesc = lines.join("\n");
    setDescDraft(nextDesc);
    void patchItem({ ...workItem, description: nextDesc });
  };

  const widthCls =
    drawer.type === "work_item"
      ? embedMode
        ? "w-[560px] max-w-[96vw]"
        : expanded
          ? "w-[960px] max-w-[96vw]"
          : "w-[740px] max-w-[94vw]"
      : "w-[440px] max-w-[92vw]";

  return (
    <aside
      className={`${widthCls} border-l border-[var(--line)] bg-[var(--panel)] h-full flex flex-col shrink-0 shadow-2xl z-30 transition-all`}
    >
      <div className="h-[52px] px-5 border-b border-[var(--line)] flex items-center justify-between gap-2 shrink-0">
        <div className="flex items-center gap-2 min-w-0">
          <span className="px-2 py-0.5 rounded-md text-[11px] bg-[var(--accent-soft)] text-[var(--accent)] font-semibold shrink-0">
            {entityTypeLabel(drawer.type)}
          </span>
          <span className="text-[12.5px] font-mono text-[var(--muted)] truncate">
            {drawer.id}
          </span>
          {workItem && (
            <StatusBadge
              status={workItem.status}
              context={workItem.itemType === "bug" ? "bug" : "default"}
            />
          )}
        </div>
        <div className="flex items-center gap-1 shrink-0">
          {drawer.type === "work_item" && workItem && canWrite && (
            <button
              type="button"
              disabled={deleting}
              onClick={() => void handleDeleteWorkItem()}
              title="移入回收站"
              className="p-1.5 rounded-lg hover:bg-rose-500/10 text-[var(--muted)] hover:text-rose-600 dark:hover:text-rose-400 transition"
            >
              <Trash2 className="w-4 h-4" />
            </button>
          )}
          {drawer.type === "work_item" && !embedMode && (
            <button
              type="button"
              onClick={() => setExpanded((v) => !v)}
              title={expanded ? "收缩抽屉宽度" : "宽屏聚焦视图"}
              className="p-1.5 rounded-lg hover:bg-[var(--surface-subtle)] text-[var(--muted)]"
            >
              {expanded ? <Minimize2 className="w-4 h-4" /> : <Maximize2 className="w-4 h-4" />}
            </button>
          )}
          <button
            type="button"
            onClick={() => openDrawer(null)}
            title="关闭 (Esc)"
            className="p-1.5 rounded-lg hover:bg-[var(--surface-subtle)] text-[var(--muted)]"
          >
            <X className="w-4 h-4" />
          </button>
        </div>
      </div>

      <div
        className={`flex-1 min-h-0 flex overflow-hidden ${
          embedMode ? "flex-col" : "flex-col md:flex-row"
        }`}
      >
        {/* Main Detail Column */}
        <div className="flex-1 min-w-0 overflow-y-auto p-5 space-y-5 text-[13px]">
          {conflictMsg && (
            <div className="p-3 rounded-xl border border-amber-500/40 bg-amber-500/10 text-amber-800 dark:text-amber-200 flex items-center justify-between gap-2 text-[12px]">
              <span>{conflictMsg}</span>
              <button
                type="button"
                onClick={async () => {
                  setConflictMsg(null);
                  await qc.invalidateQueries({ queryKey: ["workItems", projectId] });
                  await qc.invalidateQueries({ queryKey: ["workspace", projectId] });
                }}
                className="studio-btn-secondary !h-7 !px-2.5 shrink-0"
              >
                刷新最新数据
              </button>
            </div>
          )}

          {drawer.type === "work_item" && workItem && (
            <>
              <input
                value={titleDraft}
                disabled={!canWrite}
                onChange={(e) => setTitleDraft(e.target.value)}
                onBlur={() => {
                  if (titleDraft.trim() && titleDraft !== workItem.title) {
                    void patchItem({ ...workItem, title: titleDraft.trim() });
                  }
                }}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && titleDraft.trim()) {
                    void patchItem({ ...workItem, title: titleDraft.trim() });
                  }
                }}
                className="w-full text-[17px] font-bold bg-transparent border border-transparent hover:border-[var(--line)] focus:border-[var(--accent)] rounded-lg px-2 py-1 -mx-2 outline-none disabled:opacity-80"
              />

              {/* Markdown Description with explicit Edit / Preview controls */}
              <div className="space-y-2">
                <div className="flex items-center justify-between">
                  <span className="text-[12px] font-semibold text-[var(--muted)]">详细规格 / 描述</span>
                  {canWrite && (
                    <div className="inline-flex items-center gap-1">
                      {descMode === "preview" ? (
                        <button
                          type="button"
                          onClick={() => setDescMode("edit")}
                          className="studio-btn-ghost !h-7 !px-2 !text-[11.5px]"
                        >
                          <Pencil className="w-3 h-3" />
                          编辑描述
                        </button>
                      ) : (
                        <button
                          type="button"
                          onClick={() => {
                            setDescDraft(workItem.description || workItem.reproSteps || "");
                            setDescMode("preview");
                          }}
                          className="studio-btn-ghost !h-7 !px-2 !text-[11.5px]"
                        >
                          取消编辑
                        </button>
                      )}
                    </div>
                  )}
                </div>

                {descMode === "edit" ? (
                  <div className="space-y-2">
                    {/* Compact Markdown & Template Toolbar */}
                    <div className="flex flex-wrap items-center gap-1 px-2 py-1 rounded-lg border border-[var(--line)] bg-[var(--sidebar-bg)] text-[11px]">
                      <button
                        type="button"
                        title="加粗"
                        onClick={() => setDescDraft((d) => `${d}${d ? " " : ""}**关键信息**`)}
                        className="p-1 rounded hover:bg-black/5 dark:hover:bg-white/10 text-[var(--muted)] hover:text-[var(--text)]"
                      >
                        <Bold className="w-3.5 h-3.5" />
                      </button>
                      <button
                        type="button"
                        title="验收复选框"
                        onClick={() => setDescDraft((d) => `${d}${d ? "\n" : ""}- [ ] 验收检查项`)}
                        className="p-1 rounded hover:bg-black/5 dark:hover:bg-white/10 text-[var(--muted)] hover:text-[var(--text)]"
                      >
                        <CheckSquare className="w-3.5 h-3.5" />
                      </button>
                      <button
                        type="button"
                        title="代码块"
                        onClick={() => setDescDraft((d) => `${d}${d ? "\n" : ""}\`\`\`\n\n\`\`\``)}
                        className="p-1 rounded hover:bg-black/5 dark:hover:bg-white/10 text-[var(--muted)] hover:text-[var(--text)]"
                      >
                        <Code className="w-3.5 h-3.5" />
                      </button>
                      <button
                        type="button"
                        title="插入表格"
                        onClick={() =>
                          setDescDraft(
                            (d) =>
                              `${d}${d ? "\n\n" : ""}| 项目 | 说明 | 状态 |\n| :--- | :--- | :--- |\n| 示例 | 规则描述 | 待确认 |`
                          )
                        }
                        className="p-1 rounded hover:bg-black/5 dark:hover:bg-white/10 text-[var(--muted)] hover:text-[var(--text)]"
                      >
                        <Table2 className="w-3.5 h-3.5" />
                      </button>
                      <button
                        type="button"
                        disabled={uploadingDescImg}
                        title="插入或 Ctrl+V 粘贴截图"
                        onClick={() => descImgRef.current?.click()}
                        className="p-1 rounded hover:bg-black/5 dark:hover:bg-white/10 text-[var(--muted)] hover:text-[var(--accent)]"
                      >
                        <ImagePlus className="w-3.5 h-3.5" />
                      </button>
                      <input
                        ref={descImgRef}
                        type="file"
                        accept="image/*"
                        className="hidden"
                        onChange={async (e) => {
                          const f = e.target.files?.[0];
                          e.target.value = "";
                          if (!f) return;
                          setUploadingDescImg(true);
                          try {
                            const md = await uploadImageAsMarkdown(projectId, f);
                            setDescDraft((d) => `${d}${d ? "\n" : ""}${md}\n`);
                            notifyToast("截图已上传并插入描述", "success");
                          } catch (err) {
                            notifyToast(err instanceof Error ? err.message : "上传图片失败", "error");
                          } finally {
                            setUploadingDescImg(false);
                          }
                        }}
                      />
                      <span className="h-3.5 w-px bg-[var(--line)] mx-0.5" />
                      <Sparkles className="w-3 h-3 text-[var(--accent)] ml-0.5" />
                      <select
                        defaultValue=""
                        onChange={(e) => {
                          const tpl = DOC_TEMPLATES.find((t) => t.id === e.target.value);
                          if (tpl) {
                            setDescDraft((d) => (d.trim() ? `${d}\n\n${tpl.body}` : tpl.body));
                          }
                          e.target.value = "";
                        }}
                        className="bg-transparent text-[11px] font-medium text-[var(--accent)] outline-none cursor-pointer"
                      >
                        <option value="">插入需求 / 缺陷模板...</option>
                        {DOC_TEMPLATES.map((t) => (
                          <option key={t.id} value={t.id}>
                            {t.label}
                          </option>
                        ))}
                      </select>
                    </div>
                    <textarea
                      autoFocus
                      rows={8}
                      value={descDraft}
                      onChange={(e) => setDescDraft(e.target.value)}
                      onPaste={async (e) => {
                        const img = extractPastedImageFile(e);
                        if (!img || !canWrite) return;
                        e.preventDefault();
                        setUploadingDescImg(true);
                        try {
                          const md = await uploadImageAsMarkdown(projectId, img);
                          setDescDraft((d) => `${d}${d ? "\n" : ""}${md}\n`);
                          notifyToast("剪贴板截图已插入描述", "success");
                        } catch (err) {
                          notifyToast(err instanceof Error ? err.message : "贴图上传失败", "error");
                        } finally {
                          setUploadingDescImg(false);
                        }
                      }}
                      onKeyDown={(e) => {
                        if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "s") {
                          e.preventDefault();
                          void patchItem({ ...workItem, description: descDraft }).then(() =>
                            setDescMode("preview")
                          );
                        }
                      }}
                      className="studio-textarea font-mono text-[12.5px]"
                      placeholder="支持 GFM 表格、```mermaid 流程图、Ctrl+V 贴截图、- [ ] 清单、#WI-1 引用..."
                    />
                    <div className="flex items-center justify-between">
                      <span className="text-[11px] text-[var(--muted)]">快捷键 ⌘S / Ctrl+S 保存</span>
                      <button
                        type="button"
                        onClick={async () => {
                          await patchItem({ ...workItem, description: descDraft });
                          setDescMode("preview");
                        }}
                        className="studio-btn-primary !h-7"
                      >
                        保存描述
                      </button>
                    </div>
                  </div>
                ) : (
                  <div className="p-3.5 rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)]/50">
                    {descDraft ? (
                      <MarkdownView
                        content={descDraft}
                        onToggleCheckbox={canWrite ? handleToggleDescCheckbox : undefined}
                      />
                    ) : (
                      <div className="flex items-center justify-between text-[var(--muted)] text-[12px]">
                        <span>暂无详细描述</span>
                        {canWrite && (
                          <button
                            type="button"
                            onClick={() => setDescMode("edit")}
                            className="text-[var(--accent)] hover:underline"
                          >
                            + 编写描述
                          </button>
                        )}
                      </div>
                    )}
                  </div>
                )}
              </div>

              {/* Traceability: Linked PRD Blocks & Canvas Screens */}
              <div className="space-y-3 pt-2 border-t border-[var(--line)]">
                <div className="text-[12.5px] font-semibold flex items-center gap-1.5">
                  <Layers className="w-3.5 h-3.5 text-[var(--accent)]" />
                  上游追溯（关联 PRD 与画布）
                </div>

                {/* Linked PRD Blocks */}
                <div className="space-y-1.5">
                  <div className="text-[11.5px] text-[var(--muted)] flex items-center gap-1">
                    <FileText className="w-3 h-3" />
                    关联 PRD 规格 ({workItem.linkedBlockIds.length})
                  </div>
                  <div className="flex flex-wrap gap-1.5">
                    {workItem.linkedBlockIds.map((bid) => {
                      const b = allPrdBlocks.find((x) => x.id === bid);
                      return (
                        <span
                          key={bid}
                          className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg border border-[var(--line)] bg-[var(--surface-subtle)] text-[12px]"
                        >
                          <button
                            type="button"
                            onClick={() => openDrawer({ type: "prd_block", id: bid })}
                            className="text-[var(--accent)] hover:underline font-medium truncate max-w-[220px]"
                          >
                            {bid}
                            {b ? ` · ${b.title}` : ""}
                          </button>
                          {canWrite && (
                            <button
                              type="button"
                              title="解除 PRD 关联"
                              onClick={() =>
                                void patchItem({
                                  ...workItem,
                                  linkedBlockIds: workItem.linkedBlockIds.filter((x) => x !== bid),
                                })
                              }
                              className="text-[var(--muted)] hover:text-rose-600"
                            >
                              ×
                            </button>
                          )}
                        </span>
                      );
                    })}
                    {workItem.linkedBlockIds.length === 0 && (
                      <span className="text-[11.5px] text-[var(--muted)]">暂未关联 PRD 规格块</span>
                    )}
                  </div>
                  {canWrite && allPrdBlocks.length > 0 && (
                    <div className="flex gap-1.5">
                      <select
                        value={linkBlockId}
                        onChange={(e) => setLinkBlockId(e.target.value)}
                        className="studio-select flex-1 !h-7 !text-[11.5px]"
                      >
                        <option value="">选择要关联的 PRD 规格块...</option>
                        {allPrdBlocks
                          .filter((b) => !workItem.linkedBlockIds.includes(b.id))
                          .map((b) => (
                            <option key={b.id} value={b.id}>
                              {b.id} · {b.title}
                            </option>
                          ))}
                      </select>
                      <button
                        type="button"
                        disabled={!linkBlockId}
                        onClick={() => {
                          if (!linkBlockId) return;
                          void patchItem({
                            ...workItem,
                            linkedBlockIds: [...workItem.linkedBlockIds, linkBlockId],
                          });
                          setLinkBlockId("");
                        }}
                        className="studio-btn-secondary !h-7 !px-2.5 !text-[11.5px]"
                      >
                        关联 PRD
                      </button>
                    </div>
                  )}
                </div>

                {/* Linked Canvas Screens */}
                <div className="space-y-1.5">
                  <div className="text-[11.5px] text-[var(--muted)] flex items-center gap-1">
                    <Layers className="w-3 h-3" />
                    关联交互画布 ({workItem.linkedScreenIds.length})
                  </div>
                  <div className="flex flex-wrap gap-1.5">
                    {workItem.linkedScreenIds.map((sid) => {
                      const s = allScreens.find((x) => x.id === sid);
                      return (
                        <span
                          key={sid}
                          className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg border border-[var(--line)] bg-[var(--surface-subtle)] text-[12px]"
                        >
                          <button
                            type="button"
                            onClick={() => {
                              setActiveSection("canvas");
                              openInspector(sid, "interact");
                            }}
                            className="text-[var(--accent)] hover:underline font-medium truncate max-w-[220px]"
                          >
                            {s ? s.title : sid}
                          </button>
                          {canWrite && (
                            <button
                              type="button"
                              title="解除画布关联"
                              onClick={() =>
                                void patchItem({
                                  ...workItem,
                                  linkedScreenIds: workItem.linkedScreenIds.filter((x) => x !== sid),
                                })
                              }
                              className="text-[var(--muted)] hover:text-rose-600"
                            >
                              ×
                            </button>
                          )}
                        </span>
                      );
                    })}
                    {workItem.linkedScreenIds.length === 0 && (
                      <span className="text-[11.5px] text-[var(--muted)]">暂未关联画布画面</span>
                    )}
                  </div>
                  {canWrite && allScreens.length > 0 && (
                    <div className="flex gap-1.5">
                      <select
                        value={linkScreenId}
                        onChange={(e) => setLinkScreenId(e.target.value)}
                        className="studio-select flex-1 !h-7 !text-[11.5px]"
                      >
                        <option value="">选择要关联的画布画面...</option>
                        {allScreens
                          .filter((s) => !workItem.linkedScreenIds.includes(s.id))
                          .map((s) => (
                            <option key={s.id} value={s.id}>
                              {s.title} ({s.route})
                            </option>
                          ))}
                      </select>
                      <button
                        type="button"
                        disabled={!linkScreenId}
                        onClick={() => {
                          if (!linkScreenId) return;
                          void patchItem({
                            ...workItem,
                            linkedScreenIds: [...workItem.linkedScreenIds, linkScreenId],
                          });
                          setLinkScreenId("");
                        }}
                        className="studio-btn-secondary !h-7 !px-2.5 !text-[11.5px]"
                      >
                        关联画布
                      </button>
                    </div>
                  )}
                </div>
              </div>

              {/* Sub-Items Tree */}
              <div className="space-y-2.5 pt-2 border-t border-[var(--line)]">
                <div className="flex items-center justify-between">
                  <span className="text-[12.5px] font-semibold flex items-center gap-1.5">
                    <ListChecks className="w-3.5 h-3.5 text-[var(--accent)]" />
                    子任务拆解 ({subItems.filter((s) => s.status === "done" || s.status === "closed").length}/{subItems.length})
                  </span>
                </div>
                {subItems.length > 0 && (
                  <div className="divide-y divide-[var(--line)] rounded-xl border border-[var(--line)] overflow-hidden">
                    {subItems.map((sub) => (
                      <div
                        key={sub.id}
                        className="px-3 py-2 flex items-center justify-between gap-2 hover:bg-[var(--surface-subtle)]"
                      >
                        <label className="flex items-center gap-2.5 min-w-0 flex-1 cursor-pointer">
                          <input
                            type="checkbox"
                            disabled={!canWrite}
                            checked={sub.status === "done" || sub.status === "closed"}
                            onChange={(e) =>
                              void patchItem({
                                ...sub,
                                status: e.target.checked ? "done" : "todo",
                              })
                            }
                            className="accent-[var(--accent)]"
                          />
                          <span
                            className={`text-[12.5px] truncate ${
                              sub.status === "done" || sub.status === "closed"
                                ? "line-through text-[var(--muted)]"
                                : ""
                            }`}
                          >
                            {sub.title}
                          </span>
                        </label>
                        <button
                          type="button"
                          onClick={() => openDrawer({ type: "work_item", id: sub.id })}
                          className="text-[11px] font-mono text-[var(--muted)] hover:text-[var(--accent)]"
                        >
                          {sub.id}
                        </button>
                      </div>
                    ))}
                  </div>
                )}
                {canWrite && (
                  <form
                    onSubmit={async (e) => {
                      e.preventDefault();
                      if (!subTitle.trim()) return;
                      const now = new Date().toISOString();
                      try {
                        await apiClient.upsertWorkItem(projectId, {
                          id: `SUB-${Date.now().toString(36).toUpperCase()}`,
                          projectId,
                          epicId: workItem.epicId,
                          cycleId: workItem.cycleId,
                          moduleId: workItem.moduleId,
                          parentId: workItem.id,
                          itemType: "sub_item",
                          title: subTitle.trim(),
                          description: "",
                          role: workItem.role,
                          priority: "P1",
                          status: "todo",
                          assignee: workItem.assignee,
                          reporter: "子任务拆解",
                          estimateHours: 2,
                          labels: [],
                          linkedBlockIds: [],
                          linkedScreenIds: [],
                          stale: false,
                          checklist: [],
                          reproSteps: "",
                          version: 1,
                          createdAt: now,
                          updatedAt: now,
                        });
                        setSubTitle("");
                        await qc.invalidateQueries({ queryKey: ["workItems", projectId] });
                      } catch (err) {
                        notifyToast(err instanceof Error ? err.message : "添加子任务失败", "error");
                      }
                    }}
                    className="flex gap-2"
                  >
                    <input
                      value={subTitle}
                      onChange={(e) => setSubTitle(e.target.value)}
                      placeholder="+ 输入子任务标题并回车..."
                      className="studio-input flex-1 !h-8 !text-[12px]"
                    />
                    <button type="submit" className="studio-btn-secondary !h-8">
                      添加子项
                    </button>
                  </form>
                )}
              </div>

              {/* Checklist */}
              <div className="space-y-2 pt-2 border-t border-[var(--line)]">
                <div className="text-[12.5px] font-semibold">
                  验收检查清单 ({workItem.checklist.length})
                </div>
                {workItem.checklist.map((ck, idx) => (
                  <div
                    key={idx}
                    className="px-3 py-1.5 rounded-lg bg-[var(--surface-subtle)] flex items-center justify-between text-[12px]"
                  >
                    <span>{ck}</span>
                    {canWrite && (
                      <button
                        type="button"
                        onClick={() =>
                          void patchItem({
                            ...workItem,
                            checklist: workItem.checklist.filter((_, i) => i !== idx),
                          })
                        }
                        className="text-[var(--muted)] hover:text-rose-600"
                      >
                        <Trash2 className="w-3.5 h-3.5" />
                      </button>
                    )}
                  </div>
                ))}
                {canWrite && (
                  <form
                    onSubmit={(e) => {
                      e.preventDefault();
                      if (!checkText.trim()) return;
                      void patchItem({
                        ...workItem,
                        checklist: [...workItem.checklist, checkText.trim()],
                      });
                      setCheckText("");
                    }}
                    className="flex gap-2"
                  >
                    <input
                      value={checkText}
                      onChange={(e) => setCheckText(e.target.value)}
                      placeholder="+ 添加验收检查项..."
                      className="studio-input flex-1 !h-8 !text-[12px]"
                    />
                    <button type="submit" className="studio-btn-secondary !h-8">
                      添加
                    </button>
                  </form>
                )}
              </div>

              {/* Dependencies & Relations */}
              <div className="space-y-2 pt-2 border-t border-[var(--line)]">
                <div className="text-[12.5px] font-semibold flex items-center gap-1.5">
                  <Link2 className="w-3.5 h-3.5 text-[var(--accent)]" />
                  依赖与关联关系 ({relations.length})
                </div>
                {relations.map((rel) => {
                  const otherId = rel.sourceId === workItem.id ? rel.targetId : rel.sourceId;
                  const other = allWorkItems.find((w) => w.id === otherId);
                  return (
                    <div
                      key={rel.id}
                      className="px-3 py-2 rounded-lg border border-[var(--line)] flex items-center justify-between gap-2 text-[12px]"
                    >
                      <div className="flex items-center gap-2 min-w-0">
                        <span className="px-1.5 py-0.5 rounded bg-[var(--surface-subtle)] font-mono text-[11px]">
                          {rel.relationType}
                        </span>
                        <button
                          type="button"
                          onClick={() => openDrawer({ type: "work_item", id: otherId })}
                          className="font-medium text-[var(--accent)] hover:underline truncate"
                        >
                          {otherId} {other ? `· ${other.title}` : ""}
                        </button>
                      </div>
                      {canWrite && (
                        <button
                          type="button"
                          title="解除关联"
                          onClick={async () => {
                            await apiClient.deleteRelation(projectId, workItem.id, rel.id);
                            await qc.invalidateQueries({
                              queryKey: ["workItemRelations", projectId, workItem.id],
                            });
                          }}
                          className="p-1 rounded text-[var(--muted)] hover:text-rose-600 hover:bg-rose-500/10 shrink-0"
                        >
                          <Trash2 className="w-3.5 h-3.5" />
                        </button>
                      )}
                    </div>
                  );
                })}
                {canWrite && (
                  <div className="flex gap-2">
                    <select
                      value={relType}
                      onChange={(e) =>
                        setRelType(e.target.value as WorkItemRelation["relationType"])
                      }
                      className="studio-select !h-8 !text-[12px]"
                    >
                      <option value="blocks">阻塞</option>
                      <option value="blocked_by">被阻塞</option>
                      <option value="relates_to">关联</option>
                      <option value="duplicate">重复</option>
                    </select>
                    <select
                      value={relTargetId}
                      onChange={(e) => setRelTargetId(e.target.value)}
                      className="studio-select flex-1 !h-8 !text-[12px]"
                    >
                      <option value="">选择关联工单...</option>
                      {allWorkItems
                        .filter((w) => w.id !== workItem.id)
                        .map((w) => (
                          <option key={w.id} value={w.id}>
                            {w.id} · {w.title}
                          </option>
                        ))}
                    </select>
                    <button
                      type="button"
                      disabled={!relTargetId}
                      onClick={async () => {
                        if (!relTargetId) return;
                        await apiClient.addRelation(projectId, workItem.id, relTargetId, relType);
                        setRelTargetId("");
                        await qc.invalidateQueries({
                          queryKey: ["workItemRelations", projectId, workItem.id],
                        });
                      }}
                      className="studio-btn-secondary !h-8"
                    >
                      建立关联
                    </button>
                  </div>
                )}
              </div>

              {/* Linked Git Commits & Pull Requests */}
              {(gitLinks.length > 0 || workItem.prUrl) && (
                <div className="space-y-2 pt-2 border-t border-[var(--line)]">
                  <div className="text-[12.5px] font-semibold flex items-center gap-1.5">
                    <GitBranch className="w-3.5 h-3.5 text-[var(--accent)]" />
                    关联代码提交与 PR ({gitLinks.length})
                  </div>
                  {workItem.prUrl && (
                    <a
                      href={workItem.prUrl}
                      target="_blank"
                      rel="noreferrer"
                      className="inline-flex items-center gap-1.5 text-[12px] text-[var(--accent)] hover:underline"
                    >
                      <ExternalLink className="w-3.5 h-3.5" />
                      打开关联 PR：{workItem.prUrl}
                    </a>
                  )}
                  <div className="space-y-1.5">
                    {gitLinks.map((gl) => (
                      <div
                        key={gl.id}
                        className="px-3 py-2 rounded-lg border border-[var(--line)] bg-[var(--surface-subtle)]/60 flex items-center justify-between gap-2 text-[12px]"
                      >
                        <div className="min-w-0 flex items-center gap-2">
                          <span
                            className={`px-1.5 py-0.5 rounded font-mono text-[10.5px] font-semibold shrink-0 ${
                              gl.linkType === "pr"
                                ? "bg-violet-500/15 text-violet-700 dark:text-violet-300"
                                : "bg-sky-500/15 text-sky-700 dark:text-sky-300"
                            }`}
                          >
                            {gl.linkType === "pr" ? `PR ${gl.refId}` : gl.refId.slice(0, 7)}
                          </span>
                          <span className="truncate font-medium">{gl.title}</span>
                        </div>
                        <div className="flex items-center gap-2 shrink-0 text-[11px] text-[var(--muted)]">
                          <span>{gl.status}</span>
                          {gl.url && (
                            <a
                              href={gl.url}
                              target="_blank"
                              rel="noreferrer"
                              className="text-[var(--accent)] hover:underline"
                            >
                              查看
                            </a>
                          )}
                        </div>
                      </div>
                    ))}
                  </div>
                </div>
              )}
            </>
          )}

          {drawer.type === "prd_block" && prdBlock && (
            <div className="space-y-3">
              <h3 className="text-[16px] font-bold text-[var(--text)]">{prdBlock.title}</h3>
              <div className="flex gap-2 items-center">
                <StatusBadge status={prdBlock.status} />
                <PriorityBadge priority={prdBlock.priority} />
                <span className="text-[12px] text-[var(--muted)]">v{prdBlock.version}</span>
              </div>
              <div className="p-4 rounded-xl bg-[var(--surface-subtle)] border border-[var(--line)]">
                <MarkdownView content={prdBlock.content} />
              </div>
              {canWrite && prdBlock.status !== "approved" && activeEpic && (
                <button
                  type="button"
                  onClick={async () => {
                    await apiClient.transitionPrdStatus(
                      projectId,
                      prdBlock.epicId || activeEpic.id,
                      prdBlock.id,
                      "approved",
                      "侧边抽屉快速批准"
                    );
                    await qc.invalidateQueries({ queryKey: ["workspace", projectId] });
                    notifyToast(`已批准 ${prdBlock.id}`, "success");
                  }}
                  className="studio-btn-primary"
                >
                  <CheckCircle2 className="w-3.5 h-3.5" />
                  批准此 PRD 规格
                </button>
              )}
            </div>
          )}

          {drawer.type === "screen" && screen && (
            <div className="space-y-3">
              <h3 className="text-[16px] font-bold text-[var(--text)]">{screen.title}</h3>
              <div className="text-[12.5px] text-[var(--muted)]">
                路由：<code className="font-mono">{screen.route}</code> · 模板：{screen.template}
              </div>
              <p className="text-[var(--muted)]">{screen.summary}</p>
              <button
                type="button"
                onClick={() => {
                  setActiveSection("canvas");
                  openInspector(screen.id, "interact");
                }}
                className="studio-btn-primary"
              >
                <ExternalLink className="w-3.5 h-3.5" />
                打开交互检验与红线标尺
              </button>
            </div>
          )}

          {drawer.type === "test_case" && testCase && (
            <div className="space-y-3">
              <h3 className="text-[16px] font-bold text-[var(--text)]">{testCase.title}</h3>
              <div className="flex items-center gap-2">
                <StatusBadge status={testCase.status} />
                <PriorityBadge priority={testCase.priority} />
              </div>
              <div className="text-[var(--muted)]">前置条件：{testCase.precondition || "无"}</div>
              <ol className="list-decimal pl-5 space-y-1 text-[var(--text)]">
                {testCase.steps.map((st, idx) => (
                  <li key={idx}>{st}</li>
                ))}
              </ol>
              <div className="p-3 rounded-xl bg-[var(--surface-subtle)] border border-[var(--line)]">
                预期结果：{testCase.expected}
              </div>
            </div>
          )}

          {/* Attachments */}
          <div className="pt-3 border-t border-[var(--line)] space-y-2.5">
            <div className="flex items-center justify-between">
              <span className="font-semibold text-[12.5px] flex items-center gap-1.5">
                <Paperclip className="w-3.5 h-3.5 text-[var(--accent)]" />
                附件 ({attachments.length})
              </span>
              {canWrite && (
                <label className="studio-btn-secondary !h-7 !px-2.5 cursor-pointer !text-[11.5px]">
                  <Upload className="w-3 h-3" />
                  上传附件
                  <input
                    type="file"
                    className="hidden"
                    onChange={async (e) => {
                      const f = e.target.files?.[0];
                      if (!f) return;
                      try {
                        const uploaded = await apiClient.uploadDriveFile(
                          projectId,
                          f,
                          f.name,
                          null,
                          `挂载至 ${drawer.type}:${drawer.id}`
                        );
                        await apiClient.addAttachment(
                          projectId,
                          drawer.type,
                          drawer.id,
                          uploaded.node.id
                        );
                        await qc.invalidateQueries({
                          queryKey: ["attachments", projectId, drawer.type, drawer.id],
                        });
                        notifyToast(`已上传附件 ${f.name}`, "success");
                      } catch (err) {
                        notifyToast(err instanceof Error ? err.message : "上传失败", "error");
                      }
                    }}
                  />
                </label>
              )}
            </div>

            {attachments.map((att) => (
              <div
                key={att.id}
                className="flex items-center justify-between p-2.5 rounded-xl bg-[var(--surface-subtle)] border border-[var(--line)] gap-2"
              >
                <span className="truncate font-medium text-[12.5px]">{att.driveNodeName}</span>
                {att.blobSha256 && (
                  <a
                    href={resolveBlobUrl(att.blobSha256, att.driveNodeName)}
                    target="_blank"
                    rel="noreferrer"
                    className="text-[var(--accent)] hover:underline shrink-0 text-[12px]"
                  >
                    下载/预览
                  </a>
                )}
              </div>
            ))}
          </div>

          {/* Bottom Collaboration Tabs */}
          <div className="pt-3 border-t border-[var(--line)] space-y-3">
            <div className="flex gap-2 border-b border-[var(--line)] pb-2">
              <button
                type="button"
                onClick={() => setBottomTab("comments")}
                className={`px-2.5 py-1 rounded-md text-[12px] font-medium ${
                  bottomTab === "comments"
                    ? "bg-[var(--accent-soft)] text-[var(--accent)]"
                    : "text-[var(--muted)]"
                }`}
              >
                评论讨论
              </button>
              <button
                type="button"
                onClick={() => setBottomTab("timeline")}
                className={`px-2.5 py-1 rounded-md text-[12px] font-medium ${
                  bottomTab === "timeline"
                    ? "bg-[var(--accent-soft)] text-[var(--accent)]"
                    : "text-[var(--muted)]"
                }`}
              >
                动态时间线
              </button>
            </div>

            {bottomTab === "comments" ? (
              <CommentsPanel
                projectId={projectId}
                entityType={drawer.type}
                entityId={drawer.id}
              />
            ) : (
              <div className="space-y-2">
                {entityEvents.length === 0 ? (
                  <div className="text-[12px] text-[var(--muted)] py-4 text-center">
                    暂无历史变更记录
                  </div>
                ) : (
                  entityEvents.map((ev) => (
                    <div
                      key={ev.id}
                      className="p-2.5 rounded-lg border border-[var(--line)] text-[12px] flex justify-between gap-2"
                    >
                      <span>{ev.summary}</span>
                      <span className="text-[var(--muted)] shrink-0">
                        {ev.actorName} · {formatShortTime(ev.createdAt)}
                      </span>
                    </div>
                  ))
                )}
              </div>
            )}
          </div>
        </div>

        {/* Right / Bottom Properties Rail */}
        {drawer.type === "work_item" && workItem && (
          <div
            className={`${
              embedMode
                ? "w-full max-h-[42%] border-t"
                : "w-full md:w-[240px] border-t md:border-t-0 md:border-l"
            } shrink-0 border-[var(--line)] bg-[var(--sidebar-bg)] p-4 overflow-y-auto space-y-3.5 text-[12px]`}
          >
            <div className="font-semibold text-[11.5px] text-[var(--muted)] uppercase tracking-wider">
              工作项属性
            </div>

            <div>
              <label className="block text-[var(--muted)] mb-1">状态</label>
              <select
                disabled={!canWrite}
                value={workItem.status}
                onChange={(e) => void patchItem({ ...workItem, status: e.target.value })}
                className="studio-select w-full !h-8 !text-[12px]"
              >
                {workItem.itemType === "bug" ? (
                  <>
                    <option value="active">待确认</option>
                    <option value="confirmed">修复中</option>
                    <option value="resolved">待回归</option>
                    <option value="closed">已关闭</option>
                  </>
                ) : (
                  <>
                    <option value="todo">待办</option>
                    <option value="in_progress">开发中</option>
                    <option value="in_review">评审中</option>
                    <option value="done">已完成</option>
                  </>
                )}
              </select>
            </div>

            <div className="grid grid-cols-2 gap-2">
              <div>
                <label className="block text-[var(--muted)] mb-1">优先级</label>
                <select
                  disabled={!canWrite}
                  value={workItem.priority}
                  onChange={(e) => void patchItem({ ...workItem, priority: e.target.value })}
                  className="studio-select w-full !h-8 !text-[12px]"
                >
                  <option value="P0">P0</option>
                  <option value="P1">P1</option>
                  <option value="P2">P2</option>
                </select>
              </div>
              <div>
                <label className="block text-[var(--muted)] mb-1">工时 (h)</label>
                <input
                  type="number"
                  disabled={!canWrite}
                  step={0.5}
                  value={workItem.estimateHours}
                  onChange={(e) =>
                    void patchItem({
                      ...workItem,
                      estimateHours: Number(e.target.value) || 0,
                    })
                  }
                  className="studio-input w-full !h-8 !text-[12px]"
                />
              </div>
            </div>

            <div>
              <label className="block text-[var(--muted)] mb-1">负责人</label>
              <input
                key={`assignee-${workItem.id}`}
                list="studio-member-assignees"
                disabled={!canWrite}
                value={assigneeDraft}
                onChange={(e) => setAssigneeDraft(e.target.value)}
                onBlur={() => {
                  const v = assigneeDraft.trim();
                  if (v && v !== workItem.assignee) {
                    void patchItem({ ...workItem, assignee: v });
                  }
                }}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    const v = assigneeDraft.trim();
                    if (v && v !== workItem.assignee) {
                      void patchItem({ ...workItem, assignee: v });
                    }
                  }
                }}
                className="studio-input w-full !h-8 !text-[12px]"
              />
              <datalist id="studio-member-assignees">
                {memberAssignees.map((m) => (
                  <option key={m.id} value={m.displayName || m.handle}>
                    @{m.handle}
                  </option>
                ))}
              </datalist>
            </div>

            <div>
              <label className="block text-[var(--muted)] mb-1">迭代周期</label>
              <select
                disabled={!canWrite}
                value={workItem.cycleId ?? ""}
                onChange={(e) =>
                  void patchItem({ ...workItem, cycleId: e.target.value || null })
                }
                className="studio-select w-full !h-8 !text-[12px]"
              >
                <option value="">未排入周期</option>
                {cycles.map((c) => (
                  <option key={c.id} value={c.id}>
                    {c.name}
                  </option>
                ))}
              </select>
            </div>

            <div>
              <label className="block text-[var(--muted)] mb-1">功能模块</label>
              <select
                disabled={!canWrite}
                value={workItem.moduleId ?? ""}
                onChange={(e) =>
                  void patchItem({ ...workItem, moduleId: e.target.value || null })
                }
                className="studio-select w-full !h-8 !text-[12px]"
              >
                <option value="">未归属模块</option>
                {modules.map((m) => (
                  <option key={m.id} value={m.id}>
                    {m.name}
                  </option>
                ))}
              </select>
            </div>

            <div>
              <label className="block text-[var(--muted)] mb-1">所属迭代 (Epic)</label>
              <select
                disabled={!canWrite}
                value={workItem.epicId ?? ""}
                onChange={(e) =>
                  void patchItem({ ...workItem, epicId: e.target.value || null })
                }
                className="studio-select w-full !h-8 !text-[12px]"
              >
                <option value="">未归属迭代</option>
                {epics.map((ep) => (
                  <option key={ep.id} value={ep.id}>
                    {ep.name}
                  </option>
                ))}
              </select>
            </div>

            <div className="grid grid-cols-2 gap-2">
              <div>
                <label className="block text-[var(--muted)] mb-1">开始日期</label>
                <input
                  type="date"
                  disabled={!canWrite}
                  value={workItem.startDate ? workItem.startDate.slice(0, 10) : ""}
                  onChange={(e) =>
                    void patchItem({ ...workItem, startDate: e.target.value || null })
                  }
                  className="studio-input w-full !h-8 !px-2 !text-[11.5px]"
                />
              </div>
              <div>
                <label className="block text-[var(--muted)] mb-1">截止日期</label>
                <input
                  type="date"
                  disabled={!canWrite}
                  value={workItem.dueDate ? workItem.dueDate.slice(0, 10) : ""}
                  onChange={(e) =>
                    void patchItem({ ...workItem, dueDate: e.target.value || null })
                  }
                  className="studio-input w-full !h-8 !px-2 !text-[11.5px]"
                />
              </div>
            </div>

            <div>
              <label className="block text-[var(--muted)] mb-1">Git 分支 / PR</label>
              <div className="flex items-center gap-1.5">
                <GitBranch className="w-3.5 h-3.5 text-[var(--muted)] shrink-0" />
                <input
                  key={`branch-${workItem.id}`}
                  disabled={!canWrite}
                  value={branchDraft}
                  onChange={(e) => setBranchDraft(e.target.value)}
                  placeholder="feat/..."
                  onBlur={() => {
                    const v = branchDraft.trim();
                    if (v !== (workItem.branchName ?? "")) {
                      void patchItem({ ...workItem, branchName: v || null });
                    }
                  }}
                  className="studio-input w-full !h-8 !text-[12px] font-mono"
                />
              </div>
            </div>

            <div className="space-y-1.5">
              <label className="block text-[var(--muted)]">标签</label>
              <div className="flex flex-wrap gap-1">
                {workItem.labels.map((lb) => (
                  <span
                    key={lb}
                    className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-[var(--panel)] border border-[var(--line)] text-[11px]"
                  >
                    {lb}
                    {canWrite && (
                      <button
                        type="button"
                        onClick={() =>
                          void patchItem({
                            ...workItem,
                            labels: workItem.labels.filter((x) => x !== lb),
                          })
                        }
                        className="text-[var(--muted)] hover:text-rose-600"
                      >
                        ×
                      </button>
                    )}
                  </span>
                ))}
              </div>
              {canWrite && (
                <form
                  onSubmit={(e) => {
                    e.preventDefault();
                    const clean = labelText.trim();
                    if (!clean || workItem.labels.includes(clean)) return;
                    void patchItem({ ...workItem, labels: [...workItem.labels, clean] });
                    setLabelText("");
                  }}
                  className="flex gap-1"
                >
                  <input
                    value={labelText}
                    onChange={(e) => setLabelText(e.target.value)}
                    placeholder="+ 标签"
                    className="studio-input flex-1 !h-7 !text-[11.5px]"
                  />
                  <button type="submit" className="studio-btn-secondary !h-7 !px-2">
                    <Plus className="w-3 h-3" />
                  </button>
                </form>
              )}
            </div>
          </div>
        )}
      </div>
    </aside>
  );
}
