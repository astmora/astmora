import { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowDown,
  ArrowUp,
  BookOpen,
  Camera,
  Download,
  FileText,
  GitBranch,
  GitCompare,
  Layers,
  MoreHorizontal,
  Network,
  Pencil,
  Plus,
  Search,
  ShieldAlert,
  Sparkles,
  Target,
} from "lucide-react";
import { EmptyState, ModalShell, PageHeader, StatusBadge } from "@/components/ui";
import { buildPrototypeFromPrdBlock } from "@/features/canvas/prdToPrototype";
import { exportSpatialWorkspaceMarkdown } from "@/features/canvas/canvasBlocksUtils";
import { apiClient } from "@/lib/apiClient";
import { dispatchAgentPrompt } from "@/lib/astmoraHostBridge";
import { defaultTemplateForPrdKind } from "@/lib/docTemplates";
import { formatShortTime, lintPrdBlocksClient } from "@/lib/studioHelpers";
import { confirmDialog, notifyToast } from "@/stores/feedbackStore";
import { useWorkbenchStore } from "@/stores/workbenchStore";
import type {
  PrdBlock,
  PrdBlockKind,
  PrdBlockStatus,
} from "@/types";
import { MermaidPreview } from "./MermaidPreview";
import { PrdBlockEditorCard } from "./PrdBlockEditorCard";
import { computeLineDiff } from "./prdDiff";
import { PrdLiveDocWorkspace } from "./PrdLiveDocWorkspace";
import { TraceabilityMatrixPanel } from "./TraceabilityMatrixPanel";

const KIND_LABELS: Record<PrdBlockKind, string> = {
  feature: "功能规格",
  rule: "业务规则",
  edge_case: "边界异常",
  acceptance: "验收条件",
  rfc: "技术方案 / ADR",
};

export function PrdView() {
  const qc = useQueryClient();
  const projectId = useWorkbenchStore((s) => s.selectedProjectId);
  const epicId = useWorkbenchStore((s) => s.selectedEpicId);
  const canWrite = useWorkbenchStore((s) => s.canWrite);
  const setActiveSection = useWorkbenchStore((s) => s.setActiveSection);
  const setHighlightedScreenIds = useWorkbenchStore((s) => s.setHighlightedScreenIds);
  const openDrawer = useWorkbenchStore((s) => s.openDrawer);
  const openInspector = useWorkbenchStore((s) => s.openInspector);

  const [selectedBlockId, setSelectedBlockId] = useState<string>("");
  const [outlineSearch, setOutlineSearch] = useState("");
  const [kindFilter, setKindFilter] = useState<string>("all");
  const [statusFilter, setStatusFilter] = useState<string>("all");
  const [viewMode, setViewMode] = useState<"doc" | "blocks" | "matrix">("doc");
  const [moreMenuOpen, setMoreMenuOpen] = useState(false);
  const [editorDirty, setEditorDirty] = useState(false);
  const [newTitle, setNewTitle] = useState("");
  const [newKind, setNewKind] = useState<PrdBlockKind>("feature");
  const [newPriority, setNewPriority] = useState("P0");
  const [newContent, setNewContent] = useState("");
  const [adding, setAdding] = useState(false);

  const [showSnapshots, setShowSnapshots] = useState(false);
  const [snapLabel, setSnapLabel] = useState("");
  const [compareSnapId, setCompareSnapId] = useState("");
  const [showMermaid, setShowMermaid] = useState(false);
  const [mermaidDraft, setMermaidDraft] = useState<string | null>(null);
  const [showOverview, setShowOverview] = useState(false);
  const [epicSummaryDraft, setEpicSummaryDraft] = useState("");
  const [goalInput, setGoalInput] = useState("");
  const [nonGoalInput, setNonGoalInput] = useState("");
  const [reviewModal, setReviewModal] = useState<{
    block: PrdBlock;
    targetStatus: PrdBlockStatus;
    note: string;
  } | null>(null);

  const { data: workspace } = useQuery({
    queryKey: ["workspace", projectId],
    queryFn: () => apiClient.getWorkspace(projectId),
    enabled: Boolean(projectId),
  });

  const activeEpic =
    workspace?.epics.find((e) => e.id === (epicId || workspace.project.activeEpicId)) ??
    workspace?.epics[0];

  const { data: traceability } = useQuery({
    queryKey: ["traceability", projectId, activeEpic?.id],
    queryFn: () => apiClient.getTraceability(projectId, activeEpic!.id),
    enabled: Boolean(projectId && activeEpic?.id && viewMode === "matrix"),
  });

  const { data: workItemsData } = useQuery({
    queryKey: ["workItems", projectId],
    queryFn: () => apiClient.listWorkItems(projectId),
    enabled: Boolean(projectId),
  });

  const { data: apiReqsData } = useQuery({
    queryKey: ["apifox", projectId, "reqs"],
    queryFn: () => apiClient.listApiRequests(projectId),
    enabled: Boolean(projectId),
  });

  const blocks = activeEpic?.prdBlocks ?? [];
  const lintIssues = useMemo(
    () => lintPrdBlocksClient(blocks, activeEpic?.screens ?? [], workspace?.project?.platform ?? ""),
    [blocks, activeEpic?.screens, workspace?.project?.platform]
  );

  const refCandidates = useMemo(() => {
    const out: { id: string; label: string; group: string }[] = [];
    for (const b of blocks) out.push({ id: b.id, label: b.title, group: "PRD" });
    for (const s of activeEpic?.screens ?? []) out.push({ id: s.id, label: s.title, group: "画布" });
    for (const w of (workItemsData?.workItems ?? []).slice(0, 40)) {
      out.push({ id: w.id, label: w.title, group: "工单" });
    }
    for (const r of (apiReqsData?.requests ?? []).slice(0, 30)) {
      out.push({ id: r.id, label: `${r.method} ${r.name}`, group: "接口" });
    }
    return out;
  }, [blocks, activeEpic?.screens, workItemsData?.workItems, apiReqsData?.requests]);

  const filteredOutline = useMemo(() => {
    const q = outlineSearch.trim().toLowerCase();
    return blocks.filter((b) => {
      if (kindFilter !== "all" && b.kind !== kindFilter) return false;
      if (statusFilter !== "all" && b.status !== statusFilter) return false;
      if (
        q &&
        !b.id.toLowerCase().includes(q) &&
        !b.title.toLowerCase().includes(q) &&
        !b.content.toLowerCase().includes(q)
      ) {
        return false;
      }
      return true;
    });
  }, [blocks, outlineSearch, kindFilter, statusFilter]);

  if (!workspace || !activeEpic) {
    return (
      <EmptyState
        icon={<FileText className="w-5 h-5" />}
        title="未选择项目或迭代"
        description="请在左侧边栏选择项目后进入受控 PRD 工作台。"
      />
    );
  }

  const activeBlock = blocks.find((b) => b.id === selectedBlockId) ?? blocks[0] ?? null;

  const refresh = async () => {
    await qc.invalidateQueries({ queryKey: ["workspace", workspace.project.id] });
    await qc.invalidateQueries({ queryKey: ["traceability", workspace.project.id] });
    await qc.invalidateQueries({ queryKey: ["projects"] });
  };

  const notify = (text: string, tone: "info" | "success" | "error" = "success") => {
    notifyToast(text, tone);
  };

  const handleExportPrdMarkdown = () => {
    const md = exportSpatialWorkspaceMarkdown(workspace.project, activeEpic);
    const blob = new Blob([md], { type: "text/markdown;charset=utf-8" });
    const a = document.createElement("a");
    a.href = URL.createObjectURL(blob);
    a.download = `${workspace.project.id}-${activeEpic.id}-PRD.md`;
    a.click();
    notify("已导出完整 Markdown 文档（含 PRD、表格、代码、流程图与画布素材）", "success");
  };

  const generatePrototypeFromPrd = async (b: PrdBlock) => {
    try {
      const viewport: "mobile" | "desktop" =
        workspace.project.platform === "web-saas" ? "desktop" : "mobile";
      const gen = buildPrototypeFromPrdBlock(b, viewport);
      const sid = `SCR-${Date.now().toString(36).toUpperCase()}`;
      const maxX = activeEpic.screens.reduce((m, s) => Math.max(m, s.x + (s.viewport === "desktop" ? 500 : 340)), 80);
      await apiClient.upsertScreen(
        workspace.project.id,
        activeEpic.id,
        {
          id: sid,
          projectId: workspace.project.id,
          epicId: activeEpic.id,
          title: gen.title,
          route: gen.route,
          viewport,
          template: "live-html",
          summary: gen.summary,
          x: activeEpic.screens.length === 0 ? 80 : maxX,
          y: 80,
          linkedBlockIds: [b.id],
          stale: false,
          staleReason: null,
          htmlCode: gen.htmlCode,
          customSections: gen.customSections,
          states: gen.states,
          revisions: [],
          version: 1,
        },
        `由 PRD ${b.id} 自动生成交互原型`
      );
      const nextScreenIds = Array.from(new Set([...b.screenIds, sid]));
      await apiClient.upsertPrdBlock(workspace.project.id, activeEpic.id, {
        ...b,
        screenIds: nextScreenIds,
      });
      await refresh();
      setHighlightedScreenIds([sid]);
      openInspector(sid, "interact");
      setActiveSection("canvas");
      notify(`已由 ${b.id} 一键生成交互原型屏「${gen.title}」并双向绑定`, "success");
    } catch (err) {
      notify(err instanceof Error ? err.message : "生成原型失败", "error");
    }
  };

  const handleMoveBlock = async (blockId: string, delta: -1 | 1) => {
    const idx = blocks.findIndex((b) => b.id === blockId);
    const nextIdx = idx + delta;
    if (idx < 0 || nextIdx < 0 || nextIdx >= blocks.length) return;
    const ids = blocks.map((b) => b.id);
    const [moved] = ids.splice(idx, 1);
    ids.splice(nextIdx, 0, moved);
    try {
      await apiClient.reorderPrdBlocks(workspace.project.id, activeEpic.id, ids);
      await refresh();
    } catch (err) {
      notify(err instanceof Error ? err.message : "调整顺序失败", "error");
    }
  };

  const trySelectBlock = async (nextId: string) => {
    if (nextId === activeBlock?.id && viewMode === "blocks") return;
    if (editorDirty) {
      const ok = await confirmDialog({
        title: "存在未保存的 PRD 修改",
        description: "切换规格块将丢失当前编辑区的未保存内容，是否继续切换？",
        confirmLabel: "放弃修改并切换",
        danger: true,
      });
      if (!ok) return;
    }
    setEditorDirty(false);
    setViewMode("blocks");
    setSelectedBlockId(nextId);
  };

  const saveBlock = async (b: PrdBlock) => {
    try {
      await apiClient.upsertPrdBlock(workspace.project.id, activeEpic.id, b);
      setEditorDirty(false);
      await refresh();
      notify(`已保存 ${b.id}`, "success");
    } catch (err) {
      notify(err instanceof Error ? err.message : "保存失败", "error");
    }
  };

  const comparedSnapshot = activeEpic.snapshots.find((s) => s.id === compareSnapId);

  return (
    <div className="h-full flex flex-col">
      <PageHeader
        icon={<FileText className="w-4 h-4" />}
        title={`${activeEpic.name} · 需求规格`}
        count={blocks.length}
        subtitle={activeEpic.summary || "活文档图文对照 · 评审审批 · 人机 AI 共创"}
        tabs={
          <div className="inline-flex rounded-lg border border-[var(--line)] bg-[var(--surface-subtle)] p-0.5 text-[12px]">
            <button
              type="button"
              onClick={() => setActiveSection("canvas")}
              className="inline-flex items-center gap-1 px-2.5 py-1 rounded-md text-[var(--muted)] hover:text-[var(--accent)] transition"
            >
              <Layers className="w-3.5 h-3.5" />
              无限画布
            </button>
            {[
              { id: "doc" as const, label: "文档阅读流", icon: <BookOpen className="w-3.5 h-3.5" /> },
              { id: "blocks" as const, label: "精编模式", icon: <Pencil className="w-3.5 h-3.5" /> },
              { id: "matrix" as const, label: "追溯矩阵", icon: <Network className="w-3.5 h-3.5" /> },
            ].map((t) => (
              <button
                key={t.id}
                type="button"
                onClick={() => setViewMode(t.id)}
                className={`inline-flex items-center gap-1 px-2.5 py-1 rounded-md transition ${
                  viewMode === t.id
                    ? "bg-[var(--panel)] text-[var(--accent)] font-semibold shadow-2xs"
                    : "text-[var(--muted)] hover:text-[var(--text)]"
                }`}
              >
                {t.icon}
                {t.label}
              </button>
            ))}
          </div>
        }
        actions={
          <>
            <button
              type="button"
              onClick={async () => {
                try {
                  const res = await apiClient.auditEpic(workspace.project.id, activeEpic.id);
                  await refresh();
                  notify(res.summary, res.issueCount > 0 ? "info" : "success");
                } catch (err) {
                  notify(err instanceof Error ? err.message : "体检失败", "error");
                }
              }}
              className="studio-btn-secondary"
              title="执行确定性 PRD 规范体检"
            >
              <ShieldAlert className="w-3.5 h-3.5 text-amber-600 dark:text-amber-400" />
              体检{lintIssues.length > 0 ? ` (${lintIssues.length})` : ""}
            </button>

            <button
              type="button"
              onClick={() =>
                void dispatchAgentPrompt({
                  prompt: `请先阅读 astmora-studio 的 SKILL.md，针对项目 ${workspace.project.id}（${workspace.project.name}）迭代 ${activeEpic.id}（${activeEpic.name}），先读取全部 PRD 块并执行 studio_audit_prd，补齐缺失的边界异常与 Given/When/Then 验收标准，并同步更新关联画布交互原型。`,
                  label: "已派发 AI 审查与补全 PRD 任务",
                })
              }
              className="studio-btn-secondary !border-[var(--accent)]/35 !text-[var(--accent)]"
            >
              <Sparkles className="w-3.5 h-3.5" />
              AI 审查补全
            </button>

            {canWrite && (
              <button
                type="button"
                onClick={() => setAdding(true)}
                className="studio-btn-primary"
              >
                <Plus className="w-3.5 h-3.5" />
                新增需求
              </button>
            )}

            <div className="relative">
              <button
                type="button"
                onClick={() => setMoreMenuOpen((v) => !v)}
                className="studio-btn-secondary !px-2"
                title="更多文档工具"
              >
                <MoreHorizontal className="w-4 h-4" />
              </button>
              {moreMenuOpen && (
                <div
                  onMouseLeave={() => setMoreMenuOpen(false)}
                  className="absolute right-0 top-9 z-40 w-48 rounded-xl border border-[var(--line-strong)] bg-[var(--panel)] shadow-2xl p-1 text-[12px] space-y-0.5"
                >
                  <button
                    type="button"
                    onClick={() => {
                      setMoreMenuOpen(false);
                      setEpicSummaryDraft(activeEpic.summary || "");
                      setShowOverview((v) => !v);
                    }}
                    className="w-full text-left px-2.5 py-1.5 rounded-lg hover:bg-[var(--surface-subtle)] flex items-center gap-2"
                  >
                    <Target className="w-3.5 h-3.5 text-[var(--accent)]" />
                    立项目标 & Non-Goals
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      setMoreMenuOpen(false);
                      setShowMermaid((v) => !v);
                    }}
                    className="w-full text-left px-2.5 py-1.5 rounded-lg hover:bg-[var(--surface-subtle)] flex items-center gap-2"
                  >
                    <GitBranch className="w-3.5 h-3.5 text-[var(--accent)]" />
                    {showMermaid ? "隐藏状态机编辑" : "编辑状态机 / 流程图"}
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      setMoreMenuOpen(false);
                      setShowSnapshots((v) => !v);
                    }}
                    className="w-full text-left px-2.5 py-1.5 rounded-lg hover:bg-[var(--surface-subtle)] flex items-center gap-2"
                  >
                    <GitCompare className="w-3.5 h-3.5 text-[var(--accent)]" />
                    基线快照对比 ({activeEpic.snapshots.length})
                  </button>
                  <div className="my-1 h-px bg-[var(--line)]" />
                  <button
                    type="button"
                    onClick={() => {
                      setMoreMenuOpen(false);
                      handleExportPrdMarkdown();
                    }}
                    className="w-full text-left px-2.5 py-1.5 rounded-lg hover:bg-[var(--surface-subtle)] flex items-center gap-2"
                  >
                    <Download className="w-3.5 h-3.5 text-[var(--muted)]" />
                    导出 Markdown (.md)
                  </button>
                </div>
              )}
            </div>
          </>
        }
      />

      {viewMode === "doc" && !showOverview && !showMermaid && !showSnapshots ? (
        <PrdLiveDocWorkspace
          project={workspace.project}
          epic={activeEpic}
          blocks={blocks}
          screens={activeEpic.screens}
          tokens={workspace.project.tokens}
          workItems={workItemsData?.workItems ?? []}
          testCases={activeEpic.testCases ?? []}
          lintIssues={lintIssues}
          canWrite={canWrite}
          selectedBlockId={activeBlock?.id ?? ""}
          onSelectBlock={(bid) => setSelectedBlockId(bid)}
          onEditBlock={(bid) => {
            setSelectedBlockId(bid);
            setViewMode("blocks");
          }}
          onSaveBlock={saveBlock}
          onApproveBlock={(b) =>
            setReviewModal({
              block: b,
              targetStatus: "approved",
              note: "规格清晰，边界与验收条件完整，批准进入设计与研发",
            })
          }
          onGeneratePrototype={generatePrototypeFromPrd}
          onBindScreen={async (b, sid) => {
            const nextIds = Array.from(new Set([...b.screenIds, sid]));
            await saveBlock({ ...b, screenIds: nextIds });
          }}
          onInspectScreen={(sid, mode = "interact") => {
            setHighlightedScreenIds([sid]);
            openInspector(sid, mode);
            setActiveSection("canvas");
          }}
          onOpenWorkItem={(wid) => openDrawer({ type: "work_item", id: wid })}
          onOpenOverviewEditor={() => {
            setEpicSummaryDraft(activeEpic.summary || "");
            setShowOverview(true);
          }}
          onOpenMermaidEditor={() => setShowMermaid(true)}
          onOpenCanvas={() => setActiveSection("canvas")}
          onAddBlock={() => setAdding(true)}
        />
      ) : (
      <div className="flex-1 min-h-0 flex">
        {/* PRD Outline (shown cleanly in Edit mode) */}
        {viewMode === "blocks" && (
        <aside className="w-[268px] shrink-0 border-r border-[var(--line)] bg-[var(--sidebar-bg)] flex flex-col">
          <div className="p-2.5 border-b border-[var(--line)] space-y-2">
            <div className="text-[11.5px] font-semibold text-[var(--muted)] px-1 flex justify-between">
              <span>需求目录大纲</span>
              <span className="font-mono">{filteredOutline.length}/{blocks.length}</span>
            </div>
            <div className="relative">
              <Search className="w-3.5 h-3.5 text-[var(--muted)] absolute left-2.5 top-1/2 -translate-y-1/2" />
              <input
                value={outlineSearch}
                onChange={(e) => setOutlineSearch(e.target.value)}
                placeholder="筛选 PRD 编号或标题..."
                className="studio-input !h-8 !pl-8 w-full !text-[12px]"
              />
            </div>
            <div className="grid grid-cols-2 gap-1.5">
              <select
                value={kindFilter}
                onChange={(e) => setKindFilter(e.target.value)}
                className="studio-select !h-7 !text-[11px] !px-2"
              >
                <option value="all">全部分类</option>
                <option value="feature">功能规格</option>
                <option value="rule">业务规则</option>
                <option value="edge_case">边界异常</option>
                <option value="acceptance">验收条件</option>
                <option value="rfc">技术方案</option>
              </select>
              <select
                value={statusFilter}
                onChange={(e) => setStatusFilter(e.target.value)}
                className="studio-select !h-7 !text-[11px] !px-2"
              >
                <option value="all">全部状态</option>
                <option value="draft">草稿</option>
                <option value="in_review">评审中</option>
                <option value="approved">已批准</option>
                <option value="stale">待同步</option>
              </select>
            </div>
          </div>
          <div className="flex-1 overflow-y-auto p-2 space-y-1">
            {filteredOutline.map((b, idx) => {
              const active = viewMode === "blocks" && b.id === activeBlock?.id;
              const canReorder =
                canWrite && !outlineSearch && kindFilter === "all" && statusFilter === "all";
              return (
                <div
                  key={b.id}
                  onClick={() => void trySelectBlock(b.id)}
                  className={`group w-full text-left px-3 py-2.5 rounded-lg transition border cursor-pointer ${
                    active
                      ? "border-[var(--accent)]/40 bg-[var(--panel)] shadow-xs"
                      : "border-transparent hover:bg-black/5 dark:hover:bg-white/5"
                  }`}
                >
                  <div className="flex items-center justify-between gap-1.5">
                    <span className="font-mono text-[11px] text-[var(--muted)] flex items-center gap-1.5">
                      {b.id}
                      {active && editorDirty && (
                        <span className="w-1.5 h-1.5 rounded-full bg-amber-500" title="有未保存改动" />
                      )}
                    </span>
                    <div className="flex items-center gap-1">
                      {canReorder && (
                        <span className="opacity-0 group-hover:opacity-100 inline-flex items-center gap-0.5 mr-0.5 transition">
                          <button
                            type="button"
                            disabled={idx === 0}
                            title="上移"
                            onClick={(e) => {
                              e.stopPropagation();
                              void handleMoveBlock(b.id, -1);
                            }}
                            className="p-0.5 rounded hover:bg-[var(--surface-subtle)] text-[var(--muted)] disabled:opacity-25"
                          >
                            <ArrowUp className="w-3 h-3" />
                          </button>
                          <button
                            type="button"
                            disabled={idx === filteredOutline.length - 1}
                            title="下移"
                            onClick={(e) => {
                              e.stopPropagation();
                              void handleMoveBlock(b.id, 1);
                            }}
                            className="p-0.5 rounded hover:bg-[var(--surface-subtle)] text-[var(--muted)] disabled:opacity-25"
                          >
                            <ArrowDown className="w-3 h-3" />
                          </button>
                        </span>
                      )}
                      <StatusBadge status={b.status} />
                    </div>
                  </div>
                  <div className="font-medium text-[13px] truncate mt-1">{b.title}</div>
                  <div className="flex items-center justify-between text-[11px] text-[var(--muted)] mt-1">
                    <span>{KIND_LABELS[b.kind]}</span>
                    <span>
                      {b.priority} · {b.screenIds.length} 画面
                    </span>
                  </div>
                </div>
              );
            })}
          </div>
        </aside>
        )}

        {/* Main Split Editorial Canvas */}
        <div className="flex-1 min-w-0 overflow-y-auto p-6 space-y-5">
          {showOverview && (
            <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] p-5 space-y-4">
              <div className="flex flex-wrap items-center justify-between gap-2 pb-2.5 border-b border-[var(--line)]">
                <span className="font-semibold text-[13.5px] flex items-center gap-2">
                  <Target className="w-4 h-4 text-[var(--accent)]" />
                  迭代立项背景、目标 (Goals) 与非目标边界 (Non-Goals)
                </span>
                {canWrite && (
                  <button
                    type="button"
                    onClick={async () => {
                      await apiClient.saveEpic(workspace.project.id, {
                        ...activeEpic,
                        summary: epicSummaryDraft.trim(),
                      });
                      await refresh();
                      notify("立项背景摘要已更新", "success");
                    }}
                    className="studio-btn-primary !h-7 !text-[11.5px]"
                  >
                    保存摘要
                  </button>
                )}
              </div>

              <div>
                <label className="block text-[11.5px] font-medium text-[var(--muted)] mb-1">
                  立项背景与核心价值概述
                </label>
                <textarea
                  rows={2}
                  disabled={!canWrite}
                  value={epicSummaryDraft}
                  onChange={(e) => setEpicSummaryDraft(e.target.value)}
                  placeholder="阐述本期迭代的业务背景、核心痛点与预期量化收益..."
                  className="studio-textarea text-[12.5px]"
                />
              </div>

              <div className="grid grid-cols-1 md:grid-cols-2 gap-4 text-[12px]">
                {/* Goals */}
                <div className="p-3.5 rounded-xl bg-emerald-500/5 border border-emerald-500/20 space-y-2">
                  <div className="font-semibold text-emerald-700 dark:text-emerald-300">
                    本期目标 Goals ({activeEpic.goals.length})
                  </div>
                  <div className="space-y-1.5">
                    {activeEpic.goals.length === 0 ? (
                      <div className="text-[11.5px] text-[var(--muted)]">暂未填写本期必达目标</div>
                    ) : (
                      activeEpic.goals.map((g, i) => (
                        <div
                          key={i}
                          className="px-2.5 py-1.5 rounded-lg bg-[var(--panel)] border border-[var(--line)] flex items-center justify-between gap-2"
                        >
                          <span>{g}</span>
                          {canWrite && (
                            <button
                              type="button"
                              onClick={async () => {
                                await apiClient.saveEpic(workspace.project.id, {
                                  ...activeEpic,
                                  goals: activeEpic.goals.filter((_, idx) => idx !== i),
                                });
                                await refresh();
                              }}
                              className="text-[var(--muted)] hover:text-rose-600"
                            >
                              ×
                            </button>
                          )}
                        </div>
                      ))
                    )}
                  </div>
                  {canWrite && (
                    <form
                      onSubmit={async (e) => {
                        e.preventDefault();
                        if (!goalInput.trim()) return;
                        await apiClient.saveEpic(workspace.project.id, {
                          ...activeEpic,
                          goals: [...activeEpic.goals, goalInput.trim()],
                        });
                        setGoalInput("");
                        await refresh();
                      }}
                      className="flex gap-1.5"
                    >
                      <input
                        value={goalInput}
                        onChange={(e) => setGoalInput(e.target.value)}
                        placeholder="+ 添加本期目标（回车保存）..."
                        className="studio-input flex-1 !h-7 !text-[11.5px]"
                      />
                      <button type="submit" className="studio-btn-secondary !h-7 !px-2.5">
                        添加
                      </button>
                    </form>
                  )}
                </div>

                {/* Non-Goals */}
                <div className="p-3.5 rounded-xl bg-amber-500/5 border border-amber-500/20 space-y-2">
                  <div className="font-semibold text-amber-700 dark:text-amber-300">
                    明确不做 Non-Goals ({activeEpic.nonGoals.length})
                  </div>
                  <div className="space-y-1.5">
                    {activeEpic.nonGoals.length === 0 ? (
                      <div className="text-[11.5px] text-[var(--muted)]">暂未声明范围边界（推荐明确不做项防蔓延）</div>
                    ) : (
                      activeEpic.nonGoals.map((g, i) => (
                        <div
                          key={i}
                          className="px-2.5 py-1.5 rounded-lg bg-[var(--panel)] border border-[var(--line)] flex items-center justify-between gap-2"
                        >
                          <span>{g}</span>
                          {canWrite && (
                            <button
                              type="button"
                              onClick={async () => {
                                await apiClient.saveEpic(workspace.project.id, {
                                  ...activeEpic,
                                  nonGoals: activeEpic.nonGoals.filter((_, idx) => idx !== i),
                                });
                                await refresh();
                              }}
                              className="text-[var(--muted)] hover:text-rose-600"
                            >
                              ×
                            </button>
                          )}
                        </div>
                      ))
                    )}
                  </div>
                  {canWrite && (
                    <form
                      onSubmit={async (e) => {
                        e.preventDefault();
                        if (!nonGoalInput.trim()) return;
                        await apiClient.saveEpic(workspace.project.id, {
                          ...activeEpic,
                          nonGoals: [...activeEpic.nonGoals, nonGoalInput.trim()],
                        });
                        setNonGoalInput("");
                        await refresh();
                      }}
                      className="flex gap-1.5"
                    >
                      <input
                        value={nonGoalInput}
                        onChange={(e) => setNonGoalInput(e.target.value)}
                        placeholder="+ 添加范围排除项（防需求蔓延）..."
                        className="studio-input flex-1 !h-7 !text-[11.5px]"
                      />
                      <button type="submit" className="studio-btn-secondary !h-7 !px-2.5">
                        添加
                      </button>
                    </form>
                  )}
                </div>
              </div>
            </div>
          )}

          {showMermaid && (
            <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] p-4 space-y-3">
              <div className="flex items-center justify-between">
                <span className="font-semibold text-[13.5px]">业务状态机 (Mermaid)</span>
                <button
                  type="button"
                  onClick={async () => {
                    await apiClient.saveEpic(workspace.project.id, {
                      ...activeEpic,
                      stateMachineMermaid: mermaidDraft ?? activeEpic.stateMachineMermaid,
                    });
                    await refresh();
                    notify("状态机语法已保存");
                  }}
                  className="studio-btn-primary !h-7"
                >
                  保存语法
                </button>
              </div>
              <div className="grid grid-cols-1 lg:grid-cols-2 gap-4">
                <textarea
                  rows={8}
                  value={mermaidDraft ?? activeEpic.stateMachineMermaid}
                  onChange={(e) => setMermaidDraft(e.target.value)}
                  className="studio-textarea font-mono text-[12px] bg-[var(--surface-subtle)]"
                />
                <MermaidPreview chart={mermaidDraft ?? activeEpic.stateMachineMermaid} />
              </div>
            </div>
          )}

          {showSnapshots && (
            <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] p-4 space-y-3">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="font-semibold text-[13.5px]">基线快照与差异对比</span>
                <div className="flex gap-2">
                  <input
                    value={snapLabel}
                    onChange={(e) => setSnapLabel(e.target.value)}
                    placeholder="快照标签 (如 v1.2-定稿)"
                    className="studio-input w-56"
                  />
                  <button
                    type="button"
                    onClick={async () => {
                      await apiClient.createSnapshot(
                        workspace.project.id,
                        activeEpic.id,
                        snapLabel.trim() || `Snapshot-${new Date().toLocaleTimeString()}`,
                        "人工基线定稿"
                      );
                      setSnapLabel("");
                      await refresh();
                      notify("已生成 PRD 基线快照");
                    }}
                    className="studio-btn-primary"
                  >
                    <Camera className="w-3.5 h-3.5" />
                    拍摄快照
                  </button>
                </div>
              </div>

              {activeEpic.snapshots.length > 0 && (
                <div className="space-y-3">
                  <select
                    value={compareSnapId}
                    onChange={(e) => setCompareSnapId(e.target.value)}
                    className="studio-select w-80"
                  >
                    <option value="">选择历史快照与当前 PRD 对比...</option>
                    {activeEpic.snapshots.map((s) => (
                      <option key={s.id} value={s.id}>
                        {s.label} ({formatShortTime(s.createdAt)} · {s.prdBlocks.length} 块)
                      </option>
                    ))}
                  </select>
                  {comparedSnapshot && (
                    <div className="space-y-3 text-[12px]">
                      {blocks.map((cur) => {
                        const prev = comparedSnapshot.prdBlocks.find((pb) => pb.id === cur.id);
                        const titleChanged = prev && prev.title !== cur.title;
                        const contentChanged = !prev || prev.content !== cur.content;
                        const changed = !prev || titleChanged || contentChanged;
                        const diffLines = prev ? computeLineDiff(prev.content, cur.content) : null;
                        return (
                          <div
                            key={cur.id}
                            className={`p-3.5 rounded-xl border space-y-2 ${
                              changed
                                ? "border-amber-500/40 bg-amber-500/5"
                                : "border-[var(--line)] opacity-70"
                            }`}
                          >
                            <div className="flex items-center justify-between gap-2">
                              <span className="font-semibold">
                                <span className="font-mono mr-1.5 text-[var(--muted)]">{cur.id}</span>
                                {cur.title}
                              </span>
                              <span
                                className={`px-2 py-0.5 rounded-full text-[10.5px] font-medium ${
                                  !prev
                                    ? "bg-emerald-500/15 text-emerald-700 dark:text-emerald-300"
                                    : changed
                                      ? "bg-amber-500/15 text-amber-700 dark:text-amber-300"
                                      : "bg-[var(--surface-subtle)] text-[var(--muted)]"
                                }`}
                              >
                                {!prev ? "新增规格块" : changed ? "内容已变更" : "未变化"}
                              </span>
                            </div>
                            {titleChanged && prev && (
                              <div className="text-[11.5px] font-mono space-y-0.5">
                                <div className="text-rose-600 dark:text-rose-400">- 标题: {prev.title}</div>
                                <div className="text-emerald-700 dark:text-emerald-300">+ 标题: {cur.title}</div>
                              </div>
                            )}
                            {changed && (
                              <div className="rounded-lg border border-[var(--line)] bg-[var(--panel)] font-mono text-[11.5px] overflow-x-auto divide-y divide-[var(--line)]/40">
                                {diffLines ? (
                                  diffLines.map((dl, idx) => (
                                    <div
                                      key={idx}
                                      className={`px-2.5 py-0.5 whitespace-pre-wrap ${
                                        dl.type === "add"
                                          ? "bg-emerald-500/12 text-emerald-800 dark:text-emerald-300"
                                          : dl.type === "del"
                                            ? "bg-rose-500/12 text-rose-700 dark:text-rose-300 line-through"
                                            : "text-[var(--muted)]"
                                      }`}
                                    >
                                      {dl.type === "add" ? "+ " : dl.type === "del" ? "- " : "  "}
                                      {dl.text || " "}
                                    </div>
                                  ))
                                ) : (
                                  cur.content.split(/\r?\n/).map((line, idx) => (
                                    <div
                                      key={idx}
                                      className="px-2.5 py-0.5 whitespace-pre-wrap bg-emerald-500/12 text-emerald-800 dark:text-emerald-300"
                                    >
                                      + {line || " "}
                                    </div>
                                  ))
                                )}
                              </div>
                            )}
                          </div>
                        );
                      })}
                      {comparedSnapshot.prdBlocks
                        .filter((pb) => !blocks.some((cur) => cur.id === pb.id))
                        .map((removed) => (
                          <div
                            key={removed.id}
                            className="p-3.5 rounded-xl border border-rose-500/35 bg-rose-500/5 space-y-1"
                          >
                            <div className="font-semibold text-rose-700 dark:text-rose-300 line-through">
                              {removed.id} · {removed.title}（已移除）
                            </div>
                            <div className="text-[11.5px] text-[var(--muted)] whitespace-pre-wrap">
                              {removed.content}
                            </div>
                          </div>
                        ))}
                    </div>
                  )}
                </div>
              )}
            </div>
          )}

          {viewMode === "matrix" ? (
            <TraceabilityMatrixPanel
              report={traceability ?? null}
              blocks={blocks}
              canWrite={canWrite}
              onEditBlock={(bid) => {
                setSelectedBlockId(bid);
                setViewMode("blocks");
              }}
              onInspectScreen={(sid) => {
                setHighlightedScreenIds([sid]);
                openInspector(sid, "interact");
                setActiveSection("canvas");
              }}
              onOpenWorkItem={(wid) => openDrawer({ type: "work_item", id: wid })}
              onGeneratePrototype={(b) => void generatePrototypeFromPrd(b)}
            />
          ) : viewMode === "doc" ? (
            <div className="flex justify-end">
              <button
                type="button"
                onClick={() => {
                  setShowOverview(false);
                  setShowMermaid(false);
                  setShowSnapshots(false);
                }}
                className="studio-btn-primary"
              >
                完成设置，返回左文右图活文档视图
              </button>
            </div>
          ) : activeBlock ? (
            <PrdBlockEditorCard
              projectId={workspace.project.id}
              block={activeBlock}
              canWrite={canWrite}
              screens={activeEpic.screens}
              linkedWorkItemCount={
                (workItemsData?.workItems ?? []).filter((w) =>
                  w.linkedBlockIds.includes(activeBlock.id)
                ).length
              }
              refCandidates={refCandidates}
              issues={lintIssues.filter((i) => i.blockId === activeBlock.id)}
              onDirtyChange={setEditorDirty}
              onSave={saveBlock}
              onTransition={async (status) => {
                setReviewModal({
                  block: activeBlock,
                  targetStatus: status,
                  note:
                    status === "approved"
                      ? "规格清晰，边界与验收条件完整，批准进入设计与研发"
                      : status === "in_review"
                        ? "已完成初稿编写，请研发与测试评审"
                        : "需求变更由新规格替代",
                });
              }}
              onDelete={async () => {
                const ok = await confirmDialog({
                  title: `删除 PRD 规格块：${activeBlock.id}`,
                  description: `确认将「${activeBlock.title}」移入回收站？`,
                  confirmLabel: "移入回收站",
                  danger: true,
                });
                if (!ok) return;
                try {
                  await apiClient.deletePrdBlock(
                    workspace.project.id,
                    activeEpic.id,
                    activeBlock.id
                  );
                  setEditorDirty(false);
                  setSelectedBlockId("");
                  await refresh();
                  notify(`已将 ${activeBlock.id} 移入回收站`, "success");
                } catch (err) {
                  notify(err instanceof Error ? err.message : "删除失败", "error");
                }
              }}
              onGeneratePrototype={() => generatePrototypeFromPrd(activeBlock)}
              onJumpCanvas={(screenIds) => {
                setHighlightedScreenIds(screenIds);
                setActiveSection("canvas");
              }}
              onInspectScreen={(screenId) => {
                setHighlightedScreenIds([screenId]);
                openInspector(screenId, "interact");
                setActiveSection("canvas");
              }}
            />
          ) : (
            <EmptyState
              icon={<FileText className="w-5 h-5" />}
              title="当前 Epic 暂无 PRD 规格块"
              description="通过受控 PRD 文档定义业务规则与验收条件，并与画布原型和研发任务双向绑定。"
              action={
                <button type="button" onClick={() => setAdding(true)} className="studio-btn-primary">
                  <Plus className="w-3.5 h-3.5" />
                  新增第一个规格块
                </button>
              }
            />
          )}
        </div>
      </div>
      )}

      <ModalShell
        open={adding}
        onClose={() => setAdding(false)}
        title="新建受控 PRD 规格块"
        icon={<FileText className="w-4 h-4" />}
      >
        <form
          onSubmit={async (e) => {
            e.preventDefault();
            if (!newTitle.trim()) return;
            const id = `PRD-${Date.now().toString(36).toUpperCase()}`;
            await saveBlock({
              id,
              projectId: workspace.project.id,
              epicId: activeEpic.id,
              kind: newKind,
              title: newTitle.trim(),
              content: newContent.trim(),
              priority: newPriority,
              screenIds: [],
              status: "draft",
              checked: false,
              version: 1,
            });
            setSelectedBlockId(id);
            setNewTitle("");
            setNewContent("");
            setAdding(false);
          }}
          className="space-y-3.5"
        >
          <div>
            <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">规格标题 *</label>
            <input
              autoFocus
              required
              value={newTitle}
              onChange={(e) => setNewTitle(e.target.value)}
              placeholder="例如：下单风控拦截与金额校验规则"
              className="studio-input w-full"
            />
          </div>
          <div className="grid grid-cols-2 gap-3">
            <div>
              <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">规格分类</label>
              <select
                value={newKind}
                onChange={(e) => setNewKind(e.target.value as PrdBlockKind)}
                className="studio-select w-full"
              >
                <option value="feature">功能规格 (feature)</option>
                <option value="rule">业务规则 (rule)</option>
                <option value="edge_case">边界异常 (edge_case)</option>
                <option value="acceptance">验收条件 (acceptance)</option>
                <option value="rfc">技术方案 / ADR (rfc)</option>
              </select>
            </div>
            <div>
              <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">优先级</label>
              <select
                value={newPriority}
                onChange={(e) => setNewPriority(e.target.value)}
                className="studio-select w-full"
              >
                <option value="P0">P0</option>
                <option value="P1">P1</option>
                <option value="P2">P2</option>
              </select>
            </div>
          </div>
          <div>
            <div className="flex items-center justify-between mb-1">
              <label className="text-[12px] font-medium text-[var(--muted)]">
                详细规格（支持 Markdown、GFM 表格与 - [ ] 验收复选框）
              </label>
              <button
                type="button"
                onClick={() => setNewContent(defaultTemplateForPrdKind(newKind))}
                className="text-[11.5px] text-[var(--accent)] hover:underline inline-flex items-center gap-1 font-medium"
              >
                <Sparkles className="w-3 h-3" />
                填充「{KIND_LABELS[newKind]}」推荐模板
              </button>
            </div>
            <textarea
              rows={7}
              value={newContent}
              onChange={(e) => setNewContent(e.target.value)}
              placeholder="清晰描述背景目标、业务规则、异常边界与验收条件..."
              className="studio-textarea font-mono text-[12px]"
            />
          </div>
          <div className="flex justify-end gap-2 pt-2">
            <button type="button" onClick={() => setAdding(false)} className="studio-btn-secondary">
              取消
            </button>
            <button type="submit" className="studio-btn-primary">
              创建规格块
            </button>
          </div>
        </form>
      </ModalShell>

      {/* PRD Approval / Review Note Modal */}
      <ModalShell
        open={Boolean(reviewModal)}
        onClose={() => setReviewModal(null)}
        title={
          reviewModal?.targetStatus === "approved"
            ? `批准 PRD 生效：${reviewModal.block.id}`
            : reviewModal?.targetStatus === "in_review"
              ? `提交 PRD 评审：${reviewModal.block.id}`
              : `标记 PRD 废弃：${reviewModal?.block.id ?? ""}`
        }
        maxWidth="max-w-md"
      >
        {reviewModal && (
          <form
            onSubmit={async (e) => {
              e.preventDefault();
              try {
                await apiClient.transitionPrdStatus(
                  workspace.project.id,
                  activeEpic.id,
                  reviewModal.block.id,
                  reviewModal.targetStatus,
                  reviewModal.note.trim() || `变更为 ${reviewModal.targetStatus}`
                );
                setReviewModal(null);
                await refresh();
                notify(`PRD ${reviewModal.block.id} 评审状态已更新`, "success");
              } catch (err) {
                notify(err instanceof Error ? err.message : "状态更新失败", "error");
              }
            }}
            className="space-y-3.5"
          >
            <div className="text-[12px] text-[var(--muted)]">
              规格标题：<strong className="text-[var(--text)]">{reviewModal.block.title}</strong>
            </div>
            <div>
              <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">
                审批 / 评审意见备注
              </label>
              <textarea
                autoFocus
                rows={3}
                value={reviewModal.note}
                onChange={(e) => setReviewModal({ ...reviewModal, note: e.target.value })}
                placeholder="填写评审结论、确认要点或替代说明..."
                className="studio-textarea text-[12.5px]"
              />
            </div>
            <div className="flex justify-end gap-2 pt-1">
              <button
                type="button"
                onClick={() => setReviewModal(null)}
                className="studio-btn-secondary"
              >
                取消
              </button>
              <button type="submit" className="studio-btn-primary">
                确认提交
              </button>
            </div>
          </form>
        )}
      </ModalShell>
    </div>
  );
}
