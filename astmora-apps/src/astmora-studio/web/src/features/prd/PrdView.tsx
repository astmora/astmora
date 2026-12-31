import { useEffect, useMemo, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  Bold,
  BookOpen,
  Camera,
  CheckCircle2,
  CheckSquare,
  Code,
  Columns2,
  Download,
  Eye,
  FileCode2,
  FileText,
  GitBranch,
  GitCompare,
  Hash,
  Heading3,
  ImagePlus,
  Italic,
  Layers,
  List,
  Monitor,
  Network,
  Pencil,
  Plus,
  Quote,
  Search,
  ShieldAlert,
  Smartphone,
  Sparkles,
  Table2,
  Target,
  Trash2,
  Wand2,
} from "lucide-react";
import { CommentsPanel } from "@/components/CommentsPanel";
import { MarkdownView } from "@/components/MarkdownView";
import { EmptyState, ModalShell, PageHeader, PriorityBadge, StatusBadge } from "@/components/ui";
import { buildPrototypeFromPrdBlock } from "@/features/canvas/prdToPrototype";
import { apiClient } from "@/lib/apiClient";
import { defaultTemplateForPrdKind, DOC_TEMPLATES } from "@/lib/docTemplates";
import { extractPastedImageFile, uploadImageAsMarkdown } from "@/lib/markdownMedia";
import { formatShortTime, lintPrdBlocksClient } from "@/lib/studioHelpers";
import { confirmDialog, notifyToast } from "@/stores/feedbackStore";
import { useWorkbenchStore } from "@/stores/workbenchStore";
import type {
  EpicTraceabilityReport,
  PrdBlock,
  PrdBlockKind,
  PrdBlockStatus,
  ScreenNodeData,
} from "@/types";
import { MermaidPreview } from "./MermaidPreview";

const KIND_LABELS: Record<PrdBlockKind, string> = {
  feature: "功能规格",
  rule: "业务规则",
  edge_case: "边界异常",
  acceptance: "验收条件",
  rfc: "技术方案 / ADR",
};

type EditorMode = "split" | "edit" | "preview";

interface DiffLine {
  type: "same" | "add" | "del";
  text: string;
}

function computeLineDiff(oldText: string, newText: string): DiffLine[] {
  const a = (oldText || "").split(/\r?\n/);
  const b = (newText || "").split(/\r?\n/);
  const n = a.length;
  const m = b.length;
  // Guard huge blocks with simple fallback
  if (n * m > 40000) {
    return [
      ...a.map((text) => ({ type: "del" as const, text })),
      ...b.map((text) => ({ type: "add" as const, text })),
    ];
  }
  const dp: number[][] = Array.from({ length: n + 1 }, () => new Array<number>(m + 1).fill(0));
  for (let i = n - 1; i >= 0; i -= 1) {
    for (let j = m - 1; j >= 0; j -= 1) {
      dp[i][j] = a[i] === b[j] ? dp[i + 1][j + 1] + 1 : Math.max(dp[i + 1][j], dp[i][j + 1]);
    }
  }
  const out: DiffLine[] = [];
  let i = 0;
  let j = 0;
  while (i < n && j < m) {
    if (a[i] === b[j]) {
      out.push({ type: "same", text: a[i] });
      i += 1;
      j += 1;
    } else if (dp[i + 1][j] >= dp[i][j + 1]) {
      out.push({ type: "del", text: a[i] });
      i += 1;
    } else {
      out.push({ type: "add", text: b[j] });
      j += 1;
    }
  }
  while (i < n) out.push({ type: "del", text: a[i++] });
  while (j < m) out.push({ type: "add", text: b[j++] });
  return out;
}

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
  const [viewMode, setViewMode] = useState<"blocks" | "doc" | "matrix">("blocks");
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
    const lines = [
      `# ${workspace.project.name} · ${activeEpic.name} 需求规格文档 (PRD)`,
      "",
      activeEpic.summary ? `> ${activeEpic.summary}\n` : "",
      ...(activeEpic.goals.length > 0
        ? ["## 本期目标 (Goals)", ...activeEpic.goals.map((g) => `- ${g}`), ""]
        : []),
      ...(activeEpic.nonGoals.length > 0
        ? ["## 本期不做 (Non-Goals)", ...activeEpic.nonGoals.map((g) => `- ${g}`), ""]
        : []),
      ...blocks.flatMap((b, i) => [
        `## ${i + 1}. [${b.id}] ${b.title}`,
        `- **分类**: ${KIND_LABELS[b.kind]} | **优先级**: ${b.priority} | **状态**: ${b.status} | **关联画面**: ${b.screenIds.join(", ") || "无"}`,
        b.approvedBy ? `- **审批人**: ${b.approvedBy}${b.reviewNote ? `（${b.reviewNote}）` : ""}` : "",
        "",
        b.content || "_（暂无正文）_",
        "",
      ]),
    ].filter((x) => x !== undefined);
    const blob = new Blob([lines.join("\n")], { type: "text/markdown;charset=utf-8" });
    const a = document.createElement("a");
    a.href = URL.createObjectURL(blob);
    a.download = `${workspace.project.id}-${activeEpic.id}-PRD.md`;
    a.click();
    notify("已导出当前迭代 PRD Markdown 文件", "success");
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
        title={`${activeEpic.name} · 文档与 PRD`}
        count={blocks.length}
        subtitle={activeEpic.summary || "分屏规格编写 · 需求追溯矩阵 · 评审审批 · 画布双向绑定"}
        tabs={
          <div className="inline-flex rounded-lg border border-[var(--line)] bg-[var(--surface-subtle)] p-0.5 text-[12px]">
            {[
              { id: "blocks" as const, label: "分块编辑", icon: <Pencil className="w-3.5 h-3.5" /> },
              { id: "doc" as const, label: "整篇阅读", icon: <BookOpen className="w-3.5 h-3.5" /> },
              { id: "matrix" as const, label: "追溯矩阵 RTM", icon: <Network className="w-3.5 h-3.5" /> },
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
              onClick={() => {
                setEpicSummaryDraft(activeEpic.summary || "");
                setShowOverview((v) => !v);
              }}
              className={`studio-btn-secondary ${
                showOverview ? "!border-[var(--accent)] !text-[var(--accent)] !bg-[var(--accent-soft)]" : ""
              }`}
            >
              <Target className="w-3.5 h-3.5 text-[var(--accent)]" />
              立项目标 ({activeEpic.goals.length})
            </button>
            <button
              type="button"
              onClick={handleExportPrdMarkdown}
              className="studio-btn-secondary"
              title="导出当前迭代 PRD Markdown"
            >
              <Download className="w-3.5 h-3.5" />
              导出 .md
            </button>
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
            >
              <ShieldAlert className="w-3.5 h-3.5 text-amber-600 dark:text-amber-400" />
              质量体检 ({lintIssues.length})
            </button>
            <button
              type="button"
              onClick={() => setShowMermaid((v) => !v)}
              className="studio-btn-secondary"
            >
              {showMermaid ? "隐藏状态机" : "状态机图"}
            </button>
            <button
              type="button"
              onClick={() => setShowSnapshots((v) => !v)}
              className="studio-btn-secondary"
            >
              <GitCompare className="w-3.5 h-3.5 text-[var(--accent)]" />
              快照对比 ({activeEpic.snapshots.length})
            </button>
            {canWrite && (
              <button
                type="button"
                onClick={() => setAdding(true)}
                className="studio-btn-primary"
              >
                <Plus className="w-3.5 h-3.5" />
                新增规格块
              </button>
            )}
          </>
        }
      />

      <div className="flex-1 min-h-0 flex">
        {/* PRD Outline */}
        <aside className="w-[280px] shrink-0 border-r border-[var(--line)] bg-[var(--sidebar-bg)] flex flex-col">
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
            <article className="max-w-4xl mx-auto rounded-2xl border border-[var(--line)] bg-[var(--panel)] p-8 space-y-8">
              <header className="pb-5 border-b border-[var(--line)] space-y-3">
                <div className="text-[11.5px] font-mono text-[var(--muted)]">
                  {workspace.project.name} / {activeEpic.id}
                </div>
                <h2 className="text-[22px] font-bold">{activeEpic.name} · 需求规格文档</h2>
                {activeEpic.summary && (
                  <p className="text-[13.5px] text-[var(--muted)]">{activeEpic.summary}</p>
                )}
                {(activeEpic.goals.length > 0 || activeEpic.nonGoals.length > 0) && (
                  <div className="grid grid-cols-1 md:grid-cols-2 gap-3 pt-2 text-[12.5px]">
                    {activeEpic.goals.length > 0 && (
                      <div className="p-3 rounded-xl bg-emerald-500/5 border border-emerald-500/20 space-y-1">
                        <div className="font-semibold text-emerald-700 dark:text-emerald-300">
                          本期目标 (Goals)
                        </div>
                        <ul className="list-disc pl-4 space-y-0.5">
                          {activeEpic.goals.map((g, i) => (
                            <li key={i}>{g}</li>
                          ))}
                        </ul>
                      </div>
                    )}
                    {activeEpic.nonGoals.length > 0 && (
                      <div className="p-3 rounded-xl bg-amber-500/5 border border-amber-500/20 space-y-1">
                        <div className="font-semibold text-amber-700 dark:text-amber-300">
                          明确不做 (Non-Goals)
                        </div>
                        <ul className="list-disc pl-4 space-y-0.5">
                          {activeEpic.nonGoals.map((g, i) => (
                            <li key={i}>{g}</li>
                          ))}
                        </ul>
                      </div>
                    )}
                  </div>
                )}
              </header>
              {blocks.length === 0 ? (
                <div className="py-12 text-center text-[var(--muted)]">暂无 PRD 规格块</div>
              ) : (
                blocks.map((b, idx) => (
                  <section key={b.id} className="space-y-3 pb-6 border-b border-[var(--line)] last:border-0">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="flex items-center gap-2 flex-wrap">
                        <span className="font-mono text-[12px] text-[var(--muted)]">
                          {idx + 1}. {b.id}
                        </span>
                        <h3 className="text-[16px] font-bold">{b.title}</h3>
                        <StatusBadge status={b.status} />
                        <PriorityBadge priority={b.priority} />
                      </div>
                      <button
                        type="button"
                        onClick={() => {
                          setSelectedBlockId(b.id);
                          setViewMode("blocks");
                        }}
                        className="studio-btn-ghost !h-7 !text-[11.5px]"
                      >
                        <Pencil className="w-3 h-3" />
                        编辑此块
                      </button>
                    </div>
                    <MarkdownView content={b.content} />
                  </section>
                ))
              )}
            </article>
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

function PrdBlockEditorCard({
  projectId,
  block,
  canWrite,
  screens,
  linkedWorkItemCount,
  refCandidates,
  issues,
  onDirtyChange,
  onSave,
  onTransition,
  onDelete,
  onGeneratePrototype,
  onJumpCanvas,
  onInspectScreen,
}: {
  projectId: string;
  block: PrdBlock;
  canWrite: boolean;
  screens: ScreenNodeData[];
  linkedWorkItemCount: number;
  refCandidates: { id: string; label: string; group: string }[];
  issues: { severity: string; message: string; suggestion: string }[];
  onDirtyChange: (dirty: boolean) => void;
  onSave: (b: PrdBlock) => Promise<void>;
  onTransition: (status: PrdBlockStatus) => Promise<void>;
  onDelete: () => Promise<void>;
  onGeneratePrototype: () => Promise<void>;
  onJumpCanvas: (screenIds: string[]) => void;
  onInspectScreen: (screenId: string) => void;
}) {
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const imgInputRef = useRef<HTMLInputElement>(null);
  const [title, setTitle] = useState(block.title);
  const [content, setContent] = useState(block.content);
  const [priority, setPriority] = useState(block.priority);
  const [screenIds, setScreenIds] = useState<string[]>(block.screenIds);
  const [editorMode, setEditorMode] = useState<EditorMode>("split");
  const [saving, setSaving] = useState(false);
  const [uploadingImg, setUploadingImg] = useState(false);
  const [tplOpen, setTplOpen] = useState(false);
  const [refOpen, setRefOpen] = useState(false);
  const [refQuery, setRefQuery] = useState("");

  const [lastKey, setLastKey] = useState(`${block.id}:${block.version}`);
  const curKey = `${block.id}:${block.version}`;
  if (curKey !== lastKey) {
    setLastKey(curKey);
    setTitle(block.title);
    setContent(block.content);
    setPriority(block.priority);
    setScreenIds(block.screenIds);
  }

  const isDirty =
    title !== block.title ||
    content !== block.content ||
    priority !== block.priority ||
    JSON.stringify(screenIds) !== JSON.stringify(block.screenIds);

  useEffect(() => {
    onDirtyChange(isDirty);
  }, [isDirty, onDirtyChange]);

  const triggerSave = async () => {
    if (!canWrite || saving) return;
    setSaving(true);
    try {
      await onSave({ ...block, title, content, priority, screenIds });
    } finally {
      setSaving(false);
    }
  };

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "s") {
        e.preventDefault();
        void triggerSave();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  const insertSyntax = (prefix: string, suffix = "", placeholder = "") => {
    const el = textareaRef.current;
    if (!el) {
      setContent((prev) => `${prev}${prev ? "\n" : ""}${prefix}${placeholder}${suffix}`);
      return;
    }
    const start = el.selectionStart ?? content.length;
    const end = el.selectionEnd ?? content.length;
    const selected = content.slice(start, end) || placeholder;
    const next = `${content.slice(0, start)}${prefix}${selected}${suffix}${content.slice(end)}`;
    setContent(next);
    requestAnimationFrame(() => {
      el.focus();
      const cursor = start + prefix.length + selected.length;
      el.setSelectionRange(cursor, cursor);
    });
  };

  const handleToggleCheckbox = (lineIndex: number, checked: boolean) => {
    const lines = content.split("\n");
    if (lineIndex < 0 || lineIndex >= lines.length) return;
    lines[lineIndex] = checked
      ? lines[lineIndex].replace(/-\s*\[\s*\]/, "- [x]")
      : lines[lineIndex].replace(/-\s*\[[xX]\]/, "- [ ]");
    setContent(lines.join("\n"));
  };

  const handleImageUpload = async (file: File) => {
    if (!canWrite || uploadingImg) return;
    setUploadingImg(true);
    try {
      const md = await uploadImageAsMarkdown(projectId, file);
      insertSyntax(`\n${md}\n`, "", "");
      notifyToast("图片已上传并插入 PRD 正文", "success");
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "上传图片失败", "error");
    } finally {
      setUploadingImg(false);
    }
  };

  const checklistStats = useMemo(() => {
    const matches = content.match(/^\s*[-*]\s+\[( |x|X)\]/gm) ?? [];
    const done = matches.filter((m) => /\[[xX]\]/.test(m)).length;
    return { total: matches.length, done };
  }, [content]);

  const linkedScreens = screens.filter((s) => screenIds.includes(s.id));

  return (
    <div className="space-y-5">
      <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] p-6 space-y-5">
        {/* Header + View Switcher + Approval Stepper */}
        <div className="flex flex-wrap items-center justify-between gap-3 pb-4 border-b border-[var(--line)]">
          <div className="flex items-center gap-2.5 flex-wrap">
            <span className="font-mono font-bold text-[14px]">{block.id}</span>
            <span className="px-2 py-0.5 rounded-md bg-[var(--surface-subtle)] border border-[var(--line)] text-[11.5px]">
              {KIND_LABELS[block.kind]}
            </span>
            <StatusBadge status={block.status} />
            <PriorityBadge priority={block.priority} />
            <span className="text-[11.5px] text-[var(--muted)]">v{block.version}</span>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            {/* Split / Edit / Preview Mode Switcher */}
            <div className="flex items-center rounded-lg border border-[var(--line)] bg-[var(--surface-subtle)] p-0.5 text-[11.5px]">
              <button
                type="button"
                onClick={() => setEditorMode("split")}
                className={`px-2.5 py-1 rounded-md inline-flex items-center gap-1 transition ${
                  editorMode === "split"
                    ? "bg-[var(--panel)] text-[var(--accent)] font-semibold shadow-2xs"
                    : "text-[var(--muted)] hover:text-[var(--text)]"
                }`}
              >
                <Columns2 className="w-3.5 h-3.5" />
                分屏预览
              </button>
              <button
                type="button"
                onClick={() => setEditorMode("edit")}
                className={`px-2.5 py-1 rounded-md inline-flex items-center gap-1 transition ${
                  editorMode === "edit"
                    ? "bg-[var(--panel)] text-[var(--accent)] font-semibold shadow-2xs"
                    : "text-[var(--muted)] hover:text-[var(--text)]"
                }`}
              >
                <Pencil className="w-3.5 h-3.5" />
                纯编辑
              </button>
              <button
                type="button"
                onClick={() => setEditorMode("preview")}
                className={`px-2.5 py-1 rounded-md inline-flex items-center gap-1 transition ${
                  editorMode === "preview"
                    ? "bg-[var(--panel)] text-[var(--accent)] font-semibold shadow-2xs"
                    : "text-[var(--muted)] hover:text-[var(--text)]"
                }`}
              >
                <Eye className="w-3.5 h-3.5" />
                纯阅读
              </button>
            </div>

            {canWrite && block.status !== "in_review" && block.status !== "approved" && (
              <button
                type="button"
                onClick={() => onTransition("in_review")}
                className="studio-btn-secondary !h-8 text-amber-700 dark:text-amber-300"
              >
                提交评审
              </button>
            )}
            {canWrite && block.status !== "approved" && (
              <button
                type="button"
                onClick={() => onTransition("approved")}
                className="studio-btn-primary !h-8"
              >
                <CheckCircle2 className="w-3.5 h-3.5" />
                批准生效
              </button>
            )}
            {canWrite && block.status === "approved" && (
              <button
                type="button"
                onClick={() => onTransition("superseded")}
                className="studio-btn-secondary !h-8"
              >
                标记废弃
              </button>
            )}
            {canWrite && (
              <button
                type="button"
                onClick={onDelete}
                title="移入回收站"
                className="studio-btn-ghost !h-8 text-rose-600 dark:text-rose-400 hover:!bg-rose-500/10"
              >
                <Trash2 className="w-3.5 h-3.5" />
              </button>
            )}
          </div>
        </div>

        {/* Approval Audit Info + AC Checklist Progress Strip */}
        {(block.approvedBy || block.reviewNote || checklistStats.total > 0) && (
          <div className="flex flex-wrap items-center justify-between gap-3 px-3.5 py-2 rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)] text-[11.5px]">
            <div className="flex items-center gap-2 min-w-0 flex-wrap">
              {block.approvedBy && (
                <span className="inline-flex items-center gap-1 text-emerald-700 dark:text-emerald-300 font-medium">
                  <CheckCircle2 className="w-3.5 h-3.5" />
                  批准人：{block.approvedBy}
                  {block.approvedAt ? ` (${formatShortTime(block.approvedAt)})` : ""}
                </span>
              )}
              {block.reviewNote && (
                <span className="text-[var(--muted)] truncate">
                  · 评审备注：{block.reviewNote}
                </span>
              )}
            </div>
            {checklistStats.total > 0 && (
              <div className="flex items-center gap-2 shrink-0">
                <span className="text-[var(--muted)]">验收清单</span>
                <div className="w-20 h-1.5 rounded-full bg-[var(--panel)] overflow-hidden border border-[var(--line)]">
                  <div
                    className="h-full bg-[var(--accent)] transition-all"
                    style={{
                      width: `${Math.round((checklistStats.done * 100) / checklistStats.total)}%`,
                    }}
                  />
                </div>
                <span className="font-mono font-semibold text-[var(--text)]">
                  {checklistStats.done}/{checklistStats.total}
                </span>
              </div>
            )}
          </div>
        )}

        <div className="grid grid-cols-1 md:grid-cols-5 gap-3">
          <input
            value={title}
            onChange={(e) => setTitle(e.target.value)}
            className="md:col-span-4 studio-input font-semibold"
          />
          <select
            value={priority}
            onChange={(e) => setPriority(e.target.value)}
            className="studio-select"
          >
            <option value="P0">P0</option>
            <option value="P1">P1</option>
            <option value="P2">P2</option>
          </select>
        </div>

        {/* Markdown Formatting Toolbar (visible in Edit or Split mode) */}
        {editorMode !== "preview" && (
          <div className="flex flex-wrap items-center gap-1 px-2.5 py-1.5 rounded-lg border border-[var(--line)] bg-[var(--sidebar-bg)]">
            <button
              type="button"
              onClick={() => insertSyntax("### ", "", "子章节标题")}
              title="小标题"
              className="p-1.5 rounded hover:bg-black/5 text-[var(--muted)] hover:text-[var(--text)]"
            >
              <Heading3 className="w-3.5 h-3.5" />
            </button>
            <button
              type="button"
              onClick={() => insertSyntax("**", "**", "关键规则")}
              title="加粗"
              className="p-1.5 rounded hover:bg-black/5 text-[var(--muted)] hover:text-[var(--text)]"
            >
              <Bold className="w-3.5 h-3.5" />
            </button>
            <button
              type="button"
              onClick={() => insertSyntax("*", "*", "补充说明")}
              title="斜体"
              className="p-1.5 rounded hover:bg-black/5 text-[var(--muted)] hover:text-[var(--text)]"
            >
              <Italic className="w-3.5 h-3.5" />
            </button>
            <button
              type="button"
              onClick={() => insertSyntax("- ", "", "列表要点")}
              title="无序列表"
              className="p-1.5 rounded hover:bg-black/5 text-[var(--muted)] hover:text-[var(--text)]"
            >
              <List className="w-3.5 h-3.5" />
            </button>
            <button
              type="button"
              onClick={() => insertSyntax("- [ ] ", "", "验收检查项")}
              title="插入验收复选框"
              className="p-1.5 rounded hover:bg-black/5 text-[var(--muted)] hover:text-[var(--text)]"
            >
              <CheckSquare className="w-3.5 h-3.5" />
            </button>
            <button
              type="button"
              onClick={() => insertSyntax("`", "`", "fieldName")}
              title="行内代码"
              className="p-1.5 rounded hover:bg-black/5 dark:hover:bg-white/10 text-[var(--muted)] hover:text-[var(--text)]"
            >
              <Code className="w-3.5 h-3.5" />
            </button>
            <button
              type="button"
              onClick={() => insertSyntax("\n```json\n", "\n```\n", '{\n  "key": "value"\n}')}
              title="代码块"
              className="p-1.5 rounded hover:bg-black/5 dark:hover:bg-white/10 text-[var(--muted)] hover:text-[var(--text)]"
            >
              <FileCode2 className="w-3.5 h-3.5" />
            </button>
            <button
              type="button"
              onClick={() => insertSyntax("\n> ", "\n", "重要约束或设计说明")}
              title="引用/提示块"
              className="p-1.5 rounded hover:bg-black/5 dark:hover:bg-white/10 text-[var(--muted)] hover:text-[var(--text)]"
            >
              <Quote className="w-3.5 h-3.5" />
            </button>
            <button
              type="button"
              onClick={() =>
                insertSyntax(
                  "\n| 字段 | 约束 | 默认值 |\n| :--- | :--- | :--- |\n| ",
                  " | 必填 | 无 |\n",
                  "名称"
                )
              }
              title="插入 GFM 表格"
              className="p-1.5 rounded hover:bg-black/5 dark:hover:bg-white/10 text-[var(--muted)] hover:text-[var(--text)]"
            >
              <Table2 className="w-3.5 h-3.5" />
            </button>
            <button
              type="button"
              onClick={() =>
                insertSyntax(
                  "\n```mermaid\nflowchart LR\n  A[发起请求] --> B{权限校验}\n  B -->|通过| C[状态流转并落库]\n  B -->|拒绝| D[返回 403 提示]\n```\n",
                  "",
                  ""
                )
              }
              title="插入 Mermaid 流程图（右侧实时渲染 SVG）"
              className="px-2 py-1 rounded text-[11.5px] font-medium text-[var(--muted)] hover:text-[var(--accent)] hover:bg-[var(--surface-subtle)] inline-flex items-center gap-1"
            >
              <GitBranch className="w-3 h-3" />
              流程图
            </button>
            {canWrite && (
              <>
                <button
                  type="button"
                  disabled={uploadingImg}
                  onClick={() => imgInputRef.current?.click()}
                  title="上传或直接 Ctrl+V 粘贴截图"
                  className="px-2 py-1 rounded text-[11.5px] font-medium text-[var(--muted)] hover:text-[var(--accent)] hover:bg-[var(--surface-subtle)] inline-flex items-center gap-1"
                >
                  <ImagePlus className="w-3.5 h-3.5" />
                  {uploadingImg ? "上传中..." : "插图"}
                </button>
                <input
                  ref={imgInputRef}
                  type="file"
                  accept="image/*"
                  className="hidden"
                  onChange={(e) => {
                    const f = e.target.files?.[0];
                    e.target.value = "";
                    if (f) void handleImageUpload(f);
                  }}
                />
              </>
            )}
            <span className="h-4 w-px bg-[var(--line)] mx-1" />

            {/* Structured Template Picker */}
            <div className="relative">
              <button
                type="button"
                onClick={() => {
                  setTplOpen((v) => !v);
                  setRefOpen(false);
                }}
                className="px-2 py-1 rounded text-[11.5px] font-medium text-[var(--accent)] hover:bg-[var(--accent-soft)] inline-flex items-center gap-1"
              >
                <Sparkles className="w-3 h-3" />
                插入结构化模板 ▾
              </button>
              {tplOpen && (
                <div className="absolute left-0 top-8 z-30 w-72 rounded-xl border border-[var(--line-strong)] bg-[var(--panel)] shadow-2xl p-1.5 space-y-0.5">
                  {DOC_TEMPLATES.map((tpl) => (
                    <button
                      key={tpl.id}
                      type="button"
                      onClick={() => {
                        insertSyntax(content.trim() ? `\n\n${tpl.body}` : tpl.body, "", "");
                        setTplOpen(false);
                      }}
                      className="w-full text-left px-2.5 py-2 rounded-lg hover:bg-[var(--surface-subtle)] transition"
                    >
                      <div className="text-[12px] font-semibold text-[var(--text)]">{tpl.label}</div>
                      <div className="text-[10.5px] text-[var(--muted)]">{tpl.desc}</div>
                    </button>
                  ))}
                </div>
              )}
            </div>

            {/* Entity #Reference Picker */}
            <div className="relative">
              <button
                type="button"
                onClick={() => {
                  setRefOpen((v) => !v);
                  setTplOpen(false);
                  setRefQuery("");
                }}
                className="px-2 py-1 rounded text-[11.5px] font-medium text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--surface-subtle)] inline-flex items-center gap-1"
              >
                <Hash className="w-3 h-3" />
                引用 #工单/画布
              </button>
              {refOpen && (
                <div className="absolute left-0 top-8 z-30 w-72 rounded-xl border border-[var(--line-strong)] bg-[var(--panel)] shadow-2xl p-2 space-y-2">
                  <input
                    autoFocus
                    value={refQuery}
                    onChange={(e) => setRefQuery(e.target.value)}
                    placeholder="搜索 PRD / 画布 / 工单 / 接口..."
                    className="studio-input !h-7 w-full !text-[11.5px]"
                  />
                  <div className="max-h-48 overflow-y-auto space-y-0.5">
                    {refCandidates
                      .filter(
                        (c) =>
                          !refQuery.trim() ||
                          c.id.toLowerCase().includes(refQuery.toLowerCase()) ||
                          c.label.toLowerCase().includes(refQuery.toLowerCase())
                      )
                      .slice(0, 14)
                      .map((c) => (
                        <button
                          key={`${c.group}-${c.id}`}
                          type="button"
                          onClick={() => {
                            insertSyntax(`#${c.id} `, "", "");
                            setRefOpen(false);
                          }}
                          className="w-full text-left px-2 py-1.5 rounded-lg hover:bg-[var(--surface-subtle)] flex items-center justify-between gap-2 text-[11.5px]"
                        >
                          <span className="truncate">
                            <span className="font-mono text-[var(--accent)] font-semibold mr-1.5">
                              #{c.id}
                            </span>
                            {c.label}
                          </span>
                          <span className="text-[10px] px-1.5 py-0.2 rounded bg-[var(--surface-subtle)] text-[var(--muted)] shrink-0">
                            {c.group}
                          </span>
                        </button>
                      ))}
                  </div>
                </div>
              )}
            </div>
          </div>
        )}

        {/* Split / Edit / Preview Canvas */}
        <div
          className={
            editorMode === "split"
              ? "grid grid-cols-1 lg:grid-cols-2 gap-4 items-stretch"
              : "space-y-2"
          }
        >
          {editorMode !== "preview" && (
            <textarea
              ref={textareaRef}
              rows={11}
              value={content}
              onChange={(e) => setContent(e.target.value)}
              onPaste={(e) => {
                const img = extractPastedImageFile(e);
                if (img && canWrite) {
                  e.preventDefault();
                  void handleImageUpload(img);
                }
              }}
              placeholder="编写受控 PRD 规格内容，支持 Markdown、GFM 表格、```mermaid 流程图、Ctrl+V 贴截图、#工单引用及 - [ ] 验收清单..."
              className="studio-textarea bg-[var(--surface-subtle)] leading-relaxed font-mono text-[12.5px] min-h-[260px]"
            />
          )}

          {editorMode !== "edit" && (
            <div className="rounded-xl border border-[var(--line)] bg-[var(--canvas-bg)] p-4 min-h-[260px] overflow-y-auto">
              <div className="text-[11px] font-semibold uppercase tracking-wider text-[var(--muted)] pb-2 mb-2 border-b border-[var(--line)] flex items-center justify-between">
                <span>实时渲染预览（支持直接勾选验收清单）</span>
                <span className="font-mono">#ID 自动高亮</span>
              </div>
              {content.trim() ? (
                <MarkdownView content={content} onToggleCheckbox={handleToggleCheckbox} />
              ) : (
                <div className="py-12 text-center text-[12px] text-[var(--muted)]">
                  暂无规格正文内容
                </div>
              )}
            </div>
          )}
        </div>

        {issues.length > 0 && (
          <div className="space-y-2">
            {issues.map((is, idx) => (
              <div
                key={idx}
                className="p-3 rounded-xl bg-amber-500/10 border border-amber-500/25 flex items-start gap-2.5"
              >
                <AlertTriangle className="w-4 h-4 text-amber-600 shrink-0 mt-0.5" />
                <div>
                  <div className="font-semibold text-[12.5px] text-amber-800 dark:text-amber-200">
                    {is.message}
                  </div>
                  <div className="text-[12px] text-[var(--muted)] mt-0.5">{is.suggestion}</div>
                </div>
              </div>
            ))}
          </div>
        )}

        {/* Linked Canvas Screen Cards + Screen Toggle Chips */}
        <div className="space-y-3 pt-2 border-t border-[var(--line)]">
          <div className="text-[12.5px] font-semibold flex items-center justify-between">
            <span>关联画布界面 ({screenIds.length})</span>
            {screenIds.length > 0 && (
              <button
                type="button"
                onClick={() => onJumpCanvas(screenIds)}
                className="inline-flex items-center gap-1 text-[var(--accent)] hover:underline font-medium"
              >
                <Layers className="w-3.5 h-3.5" />
                在画布中定位全部关联画面
              </button>
            )}
          </div>

          {/* Visual Linked Screen Cards */}
          {linkedScreens.length > 0 && (
            <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-2.5">
              {linkedScreens.map((scr) => (
                <button
                  key={scr.id}
                  type="button"
                  onClick={() => onInspectScreen(scr.id)}
                  className="text-left p-3 rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)] hover:border-[var(--accent)] transition group"
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="inline-flex items-center gap-1 text-[11px] font-mono text-[var(--accent)]">
                      {scr.viewport === "mobile" ? (
                        <Smartphone className="w-3.5 h-3.5" />
                      ) : (
                        <Monitor className="w-3.5 h-3.5" />
                      )}
                      {scr.viewport}
                    </span>
                    {scr.stale && (
                      <span className="px-1.5 py-0.5 rounded bg-amber-500/15 text-amber-700 text-[10px]">
                        需同步
                      </span>
                    )}
                  </div>
                  <div className="font-semibold text-[13px] mt-1 group-hover:text-[var(--accent)] truncate">
                    {scr.title}
                  </div>
                  <div className="text-[11px] font-mono text-[var(--muted)] truncate mt-0.5">
                    {scr.route || scr.template}
                  </div>
                  {scr.summary && (
                    <div className="text-[11.5px] text-[var(--muted)] line-clamp-1 mt-1">
                      {scr.summary}
                    </div>
                  )}
                </button>
              ))}
            </div>
          )}

          {/* Toggle Chips for all epic screens */}
          <div className="flex flex-wrap gap-1.5">
            {screens.map((scr) => {
              const linked = screenIds.includes(scr.id);
              return (
                <button
                  key={scr.id}
                  type="button"
                  onClick={() =>
                    setScreenIds((prev) =>
                      prev.includes(scr.id) ? prev.filter((x) => x !== scr.id) : [...prev, scr.id]
                    )
                  }
                  className={`px-2.5 py-1 rounded-lg border text-[12px] transition ${
                    linked
                      ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--accent)] font-medium"
                      : "border-[var(--line)] text-[var(--muted)] hover:bg-[var(--surface-subtle)]"
                  }`}
                >
                  {linked ? "✓ " : "+ "}
                  {scr.title}
                </button>
              );
            })}
          </div>
        </div>

        {/* Downstream Change Impact Preview when dirty */}
        {canWrite &&
          isDirty &&
          (content !== block.content || title !== block.title) &&
          (linkedScreens.length > 0 || linkedWorkItemCount > 0) && (
            <div className="px-3.5 py-2 rounded-xl border border-amber-500/35 bg-amber-500/10 text-[12px] text-amber-800 dark:text-amber-200 flex items-center gap-2">
              <AlertTriangle className="w-4 h-4 text-amber-600 shrink-0" />
              <span>
                变更影响预警：保存本次 PRD 修改后，系统将自动标脏下游{" "}
                <strong>{linkedScreens.length} 个画布原型</strong> 与{" "}
                <strong>{linkedWorkItemCount} 个关联工作项</strong> 并推送实时同步通知。
              </span>
            </div>
          )}

        <div className="pt-4 border-t border-[var(--line)] flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap gap-2">
            {canWrite && (
              <>
                <button
                  type="button"
                  onClick={() => void onGeneratePrototype()}
                  className="studio-btn-secondary !border-[var(--accent)]/40 !text-[var(--accent)]"
                >
                  <Wand2 className="w-3.5 h-3.5" />
                  一键生成交互原型
                </button>
              </>
            )}
          </div>

          {canWrite && (
            <div className="flex items-center gap-2.5">
              {isDirty && (
                <span className="text-[11.5px] text-amber-600 dark:text-amber-300 font-medium">
                  有未保存修改 (⌘S)
                </span>
              )}
              <button
                type="button"
                disabled={saving}
                onClick={() => void triggerSave()}
                className="studio-btn-primary"
              >
                {saving ? "保存中..." : isDirty ? "保存修改 *" : "保存修改"}
              </button>
            </div>
          )}
        </div>
      </div>

      {/* Block Discussion Comments */}
      <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] p-5">
        <CommentsPanel projectId={projectId} entityType="prd_block" entityId={block.id} />
      </div>
    </div>
  );
}

const GAP_LABELS: Record<string, { label: string; cls: string }> = {
  unapproved_prd: { label: "待审批", cls: "bg-slate-500/12 text-[var(--muted)]" },
  no_screen: { label: "缺 UI 原型", cls: "bg-amber-500/15 text-amber-700 dark:text-amber-300" },
  stale_screen: { label: "原型待同步", cls: "bg-rose-500/15 text-rose-700 dark:text-rose-300" },
  no_work_item: { label: "缺研发工单", cls: "bg-sky-500/15 text-sky-700 dark:text-sky-300" },
  no_test_case: { label: "缺测试用例", cls: "bg-purple-500/15 text-purple-700 dark:text-purple-300" },
};

function TraceabilityMatrixPanel({
  report,
  blocks,
  canWrite,
  onEditBlock,
  onInspectScreen,
  onOpenWorkItem,
  onGeneratePrototype,
}: {
  report: EpicTraceabilityReport | null;
  blocks: PrdBlock[];
  canWrite: boolean;
  onEditBlock: (blockId: string) => void;
  onInspectScreen: (screenId: string) => void;
  onOpenWorkItem: (workItemId: string) => void;
  onGeneratePrototype: (b: PrdBlock) => void;
}) {
  if (!report) {
    return (
      <div className="py-16 text-center text-xs text-[var(--muted)]">
        正在计算端到端需求追溯矩阵 (RTM)...
      </div>
    );
  }
  const s = report.summary;
  const pct = (n: number) => (s.totalBlocks > 0 ? Math.round((n * 100) / s.totalBlocks) : 0);

  return (
    <div className="space-y-5">
      {/* Coverage KPIs */}
      <div className="grid grid-cols-2 md:grid-cols-3 xl:grid-cols-6 gap-3">
        {[
          { label: "PRD 规格总数", val: `${s.totalBlocks}`, sub: `已批准 ${s.approvedBlocks} (${pct(s.approvedBlocks)}%)` },
          { label: "UI 原型覆盖", val: `${pct(s.withScreens)}%`, sub: `${s.withScreens}/${s.totalBlocks} 项已绑画布` },
          { label: "研发工单覆盖", val: `${pct(s.withWorkItems)}%`, sub: `${s.withWorkItems}/${s.totalBlocks} 项已拆工单` },
          { label: "QA 用例覆盖", val: `${pct(s.withTests)}%`, sub: `${s.withTests}/${s.totalBlocks} 项已建用例` },
          { label: "全链路齐备", val: `${s.fullyCovered}`, sub: `UI+研发+QA 全覆盖 (${pct(s.fullyCovered)}%)` },
          { label: "待同步风险", val: `${s.staleCount}`, sub: s.staleCount > 0 ? "存在上游变更未同步" : "全部上下游一致" },
        ].map((k) => (
          <div
            key={k.label}
            className="p-3.5 rounded-xl border border-[var(--line)] bg-[var(--panel)] space-y-1"
          >
            <div className="text-[11px] text-[var(--muted)]">{k.label}</div>
            <div className="text-[20px] font-bold font-mono tabular-nums">{k.val}</div>
            <div className="text-[11px] text-[var(--muted)] truncate">{k.sub}</div>
          </div>
        ))}
      </div>

      {/* RTM Table */}
      <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] overflow-x-auto">
        <table className="w-full text-left border-collapse text-[12px]">
          <thead>
            <tr className="border-b border-[var(--line)] bg-[var(--surface-subtle)] text-[11.5px] text-[var(--muted)]">
              <th className="px-3.5 py-2.5 font-semibold min-w-[200px]">PRD 规格块</th>
              <th className="px-3 py-2.5 font-semibold min-w-[160px]">UI 交互原型</th>
              <th className="px-3 py-2.5 font-semibold min-w-[180px]">研发工作项</th>
              <th className="px-3 py-2.5 font-semibold min-w-[150px]">测试用例</th>
              <th className="px-3 py-2.5 font-semibold min-w-[140px]">覆盖状态 / 缺口</th>
            </tr>
          </thead>
          <tbody className="divide-y divide-[var(--line)]">
            {report.rows.length === 0 ? (
              <tr>
                <td colSpan={5} className="py-12 text-center text-[var(--muted)]">
                  当前迭代暂无 PRD 规格块
                </td>
              </tr>
            ) : (
              report.rows.map((row) => {
                const rawBlock = blocks.find((b) => b.id === row.blockId);
                return (
                  <tr key={row.blockId} className="hover:bg-[var(--surface-subtle)]/45 align-top">
                    <td className="px-3.5 py-3 space-y-1">
                      <button
                        type="button"
                        onClick={() => onEditBlock(row.blockId)}
                        className="text-left group"
                      >
                        <div className="flex items-center gap-1.5 flex-wrap">
                          <span className="font-mono text-[11px] font-semibold text-[var(--accent)]">
                            {row.blockId}
                          </span>
                          <PriorityBadge priority={row.priority} />
                          <StatusBadge status={row.status} />
                        </div>
                        <div className="font-semibold text-[13px] mt-1 group-hover:text-[var(--accent)]">
                          {row.title}
                        </div>
                      </button>
                    </td>

                    <td className="px-3 py-3 space-y-1">
                      {row.screens.length === 0 ? (
                        canWrite && rawBlock ? (
                          <button
                            type="button"
                            onClick={() => onGeneratePrototype(rawBlock)}
                            className="text-[11px] text-[var(--accent)] hover:underline font-medium inline-flex items-center gap-1"
                          >
                            <Wand2 className="w-3 h-3" />
                            一键生成原型屏
                          </button>
                        ) : (
                          <span className="text-[11px] text-[var(--muted)]">未关联画布</span>
                        )
                      ) : (
                        row.screens.map((sc) => (
                          <button
                            key={sc.id}
                            type="button"
                            onClick={() => onInspectScreen(sc.id)}
                            className={`w-full text-left px-2 py-1 rounded-lg border text-[11px] flex items-center justify-between gap-1.5 transition ${
                              sc.stale
                                ? "border-amber-500/40 bg-amber-500/10 text-amber-800 dark:text-amber-300"
                                : "border-[var(--line)] bg-[var(--surface-subtle)] hover:border-[var(--accent)]"
                            }`}
                          >
                            <span className="truncate font-medium">{sc.title}</span>
                            {sc.stale && <span className="text-[9.5px] shrink-0">待同步</span>}
                          </button>
                        ))
                      )}
                    </td>

                    <td className="px-3 py-3 space-y-1">
                      {row.workItems.map((wi) => (
                        <button
                          key={wi.id}
                          type="button"
                          onClick={() => onOpenWorkItem(wi.id)}
                          className="w-full text-left px-2 py-1 rounded-lg border border-[var(--line)] bg-[var(--surface-subtle)] hover:border-[var(--accent)] text-[11px] flex items-center justify-between gap-1.5"
                        >
                          <span className="truncate">
                            <span className="font-mono text-[var(--muted)] mr-1">{wi.id}</span>
                            {wi.title}
                          </span>
                          <StatusBadge status={wi.status} context={wi.itemType === "bug" ? "bug" : "default"} />
                        </button>
                      ))}
                      {row.workItems.length === 0 && (
                        <span className="text-[11px] text-[var(--muted)]">待研发拆解</span>
                      )}
                    </td>

                    <td className="px-3 py-3 space-y-1">
                      {row.testCases.map((tc) => (
                        <div
                          key={tc.id}
                          className="px-2 py-1 rounded-lg border border-[var(--line)] bg-[var(--surface-subtle)] text-[11px] flex items-center justify-between gap-1.5"
                        >
                          <span className="truncate">{tc.title}</span>
                          <StatusBadge status={tc.status} />
                        </div>
                      ))}
                      {row.testCases.length === 0 && (
                        <span className="text-[11px] text-[var(--muted)]">待 QA 设计</span>
                      )}
                    </td>

                    <td className="px-3 py-3">
                      {row.gaps.length === 0 ? (
                        <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-emerald-500/15 text-emerald-700 dark:text-emerald-300 text-[11px] font-semibold">
                          <CheckCircle2 className="w-3 h-3" />
                          全链路齐备
                        </span>
                      ) : (
                        <div className="flex flex-wrap gap-1">
                          {row.gaps.map((g) => {
                            const meta = GAP_LABELS[g] ?? { label: g, cls: "bg-[var(--surface-subtle)] text-[var(--muted)]" };
                            return (
                              <span
                                key={g}
                                className={`px-1.5 py-0.5 rounded-md text-[10.5px] font-medium ${meta.cls}`}
                              >
                                {meta.label}
                              </span>
                            );
                          })}
                        </div>
                      )}
                    </td>
                  </tr>
                );
              })
            )}
          </tbody>
        </table>
      </div>

      {/* Orphan Assets Warning */}
      {(s.orphanScreens.length > 0 || s.orphanWorkItems.length > 0) && (
        <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
          {s.orphanScreens.length > 0 && (
            <div className="p-4 rounded-xl border border-amber-500/30 bg-amber-500/5 space-y-2">
              <div className="text-[12.5px] font-semibold text-amber-800 dark:text-amber-200">
                未绑定 PRD 的游离原型屏 ({s.orphanScreens.length})
              </div>
              <div className="flex flex-wrap gap-1.5">
                {s.orphanScreens.map((sc) => (
                  <button
                    key={sc.id}
                    type="button"
                    onClick={() => onInspectScreen(sc.id)}
                    className="px-2.5 py-1 rounded-lg border border-amber-500/30 bg-[var(--panel)] hover:border-[var(--accent)] text-[11.5px]"
                  >
                    {sc.title} ({sc.route})
                  </button>
                ))}
              </div>
            </div>
          )}

          {s.orphanWorkItems.length > 0 && (
            <div className="p-4 rounded-xl border border-sky-500/30 bg-sky-500/5 space-y-2">
              <div className="text-[12.5px] font-semibold text-sky-800 dark:text-sky-200">
                未绑定 PRD 的游离工作项 ({s.orphanWorkItems.length})
              </div>
              <div className="flex flex-wrap gap-1.5">
                {s.orphanWorkItems.map((wi) => (
                  <button
                    key={wi.id}
                    type="button"
                    onClick={() => onOpenWorkItem(wi.id)}
                    className="px-2.5 py-1 rounded-lg border border-sky-500/30 bg-[var(--panel)] hover:border-[var(--accent)] text-[11.5px]"
                  >
                    <span className="font-mono text-[var(--muted)] mr-1">{wi.id}</span>
                    {wi.title}
                  </button>
                ))}
              </div>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
