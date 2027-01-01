import { useEffect, useMemo, useState } from "react";
import {
  AlertTriangle,
  ArrowRight,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  ExternalLink,
  GitBranch,
  Layers,
  Link2,
  Maximize2,
  Monitor,
  Pencil,
  Plus,
  RefreshCw,
  Search,
  Send,
  Smartphone,
  Sparkles,
  Target,
  Wand2,
} from "lucide-react";
import { MarkdownView } from "@/components/MarkdownView";
import { PriorityBadge, StatusBadge } from "@/components/ui";
import type { PrototypePreviewState } from "@/features/canvas/LiveHtmlSandbox";
import { LiveScreenRenderer } from "@/features/canvas/LiveScreenRenderer";
import { resolveApiUrl } from "@/lib/apiClient";
import { dispatchAgentPrompt, publishStudioContext } from "@/lib/astmoraHostBridge";
import type {
  DesignTokens,
  PrdBlock,
  PrdBlockKind,
  PrdBlockStatus,
  ProjectMeta,
  ScreenNodeData,
  StudioEpic,
  TestCase,
  WorkItem,
} from "@/types";
import { MermaidPreview } from "./MermaidPreview";

const KIND_LABELS: Record<PrdBlockKind, string> = {
  feature: "功能规格",
  rule: "业务规则",
  edge_case: "边界异常",
  acceptance: "验收条件",
  rfc: "技术方案",
};

const PREVIEW_STATES: { id: PrototypePreviewState; label: string }[] = [
  { id: "normal", label: "正常" },
  { id: "empty", label: "空态" },
  { id: "loading", label: "加载" },
  { id: "error", label: "异常" },
];

interface PrdLiveDocWorkspaceProps {
  project: ProjectMeta;
  epic: StudioEpic;
  blocks: PrdBlock[];
  screens: ScreenNodeData[];
  tokens: DesignTokens;
  workItems: WorkItem[];
  testCases: TestCase[];
  lintIssues: { blockId: string; severity: string; message: string; suggestion: string }[];
  canWrite: boolean;
  selectedBlockId: string;
  onSelectBlock: (blockId: string) => void;
  onEditBlock: (blockId: string) => void;
  onSaveBlock: (b: PrdBlock) => Promise<void>;
  onApproveBlock: (b: PrdBlock) => void;
  onGeneratePrototype: (b: PrdBlock) => Promise<void>;
  onBindScreen: (b: PrdBlock, screenId: string) => Promise<void>;
  onInspectScreen: (screenId: string, mode?: "interact" | "pin" | "redline" | "hotspot") => void;
  onOpenWorkItem: (workItemId: string) => void;
  onOpenOverviewEditor: () => void;
  onOpenMermaidEditor: () => void;
  onOpenCanvas?: () => void;
  onAddBlock: () => void;
}

export function PrdLiveDocWorkspace({
  project,
  epic,
  blocks,
  screens,
  tokens,
  workItems,
  testCases,
  lintIssues,
  canWrite,
  selectedBlockId,
  onSelectBlock,
  onEditBlock,
  onSaveBlock,
  onApproveBlock,
  onGeneratePrototype,
  onBindScreen,
  onInspectScreen,
  onOpenWorkItem,
  onOpenOverviewEditor,
  onOpenMermaidEditor,
  onOpenCanvas,
  onAddBlock,
}: PrdLiveDocWorkspaceProps) {
  const [searchQuery, setSearchQuery] = useState("");
  const [kindFilter, setKindFilter] = useState<string>("all");
  const [showFlowChart, setShowFlowChart] = useState(false);
  const [activeScreenIdx, setActiveScreenIdx] = useState(0);
  const [previewState, setPreviewState] = useState<PrototypePreviewState>("normal");
  const [aiNote, setAiNote] = useState("");
  const [bindPickerOpen, setBindPickerOpen] = useState(false);

  const visibleBlocks = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return blocks.filter((b) => {
      if (kindFilter !== "all" && b.kind !== kindFilter) return false;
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
  }, [blocks, searchQuery, kindFilter]);

  const focusedBlock =
    visibleBlocks.find((b) => b.id === selectedBlockId) ?? visibleBlocks[0] ?? blocks[0] ?? null;

  const linkedScreens = useMemo(() => {
    if (!focusedBlock) return [];
    const ids = new Set(focusedBlock.screenIds);
    return screens.filter(
      (s) => ids.has(s.id) || s.linkedBlockIds.includes(focusedBlock.id)
    );
  }, [focusedBlock, screens]);

  const currentScreen = linkedScreens[activeScreenIdx] ?? linkedScreens[0] ?? null;

  useEffect(() => {
    setActiveScreenIdx(0);
    setPreviewState("normal");
    setBindPickerOpen(false);
  }, [focusedBlock?.id]);

  // Publish live reading focus to Astmora host AI
  useEffect(() => {
    if (!focusedBlock) return;
    publishStudioContext({
      subtitle: `${project.name} · 需求活文档`,
      details: {
        当前项目: `${project.name} (${project.id})`,
        当前迭代: `${epic.name} (${epic.id})`,
        当前查看需求: `${focusedBlock.id} ${focusedBlock.title} [${focusedBlock.status}]`,
        ...(currentScreen
          ? { 关联原型屏: `${currentScreen.title} (${currentScreen.id} ${currentScreen.route})` }
          : {}),
      },
    });
  }, [project.id, project.name, epic.id, epic.name, focusedBlock, currentScreen]);

  const focusedWorkItems = useMemo(() => {
    if (!focusedBlock) return [];
    return workItems.filter((w) => w.linkedBlockIds.includes(focusedBlock.id));
  }, [workItems, focusedBlock]);

  const focusedTests = useMemo(() => {
    if (!focusedBlock) return [];
    return testCases.filter((t) => t.linkedBlockId === focusedBlock.id);
  }, [testCases, focusedBlock]);

  const handleInlineCheckboxToggle = async (b: PrdBlock, lineIndex: number, checked: boolean) => {
    if (!canWrite) return;
    const lines = (b.content || "").split("\n");
    if (lineIndex < 0 || lineIndex >= lines.length) return;
    lines[lineIndex] = checked
      ? lines[lineIndex].replace(/-\s*\[\s*\]/, "- [x]")
      : lines[lineIndex].replace(/-\s*\[[xX]\]/, "- [ ]");
    await onSaveBlock({ ...b, content: lines.join("\n") });
  };

  const sendFocusedAiInstruction = async (instruction: string) => {
    const clean = instruction.trim();
    if (!clean || !focusedBlock) return;
    const screenCtx = currentScreen
      ? `，当前关联原型屏为「${currentScreen.title}」(screenId=${currentScreen.id}, route=${currentScreen.route})`
      : "（当前尚未绑定原型屏）";
    const prompt = `请先阅读 astmora-studio 的 SKILL.md，针对项目 ${project.id}（${project.name}）迭代 ${epic.id} 的需求「${focusedBlock.id} ${focusedBlock.title}」${screenCtx}，执行以下人机协同修改：\n${clean}\n完成后请通过 studio_upsert_prd_block / studio_upsert_screen 直接写回 Studio，界面会实时同步展示。`;
    await dispatchAgentPrompt({
      prompt,
      label: `已派发针对 ${focusedBlock.id} 的 AI 协同任务`,
    });
    setAiNote("");
  };

  const isDesktopPreview = currentScreen?.viewport === "desktop";
  const previewInnerW = isDesktopPreview ? 960 : 375;
  const previewInnerH = isDesktopPreview ? 600 : 580;
  const previewBoxW = 368;
  const previewScale = previewBoxW / previewInnerW;
  const previewBoxH = Math.round(previewInnerH * previewScale);

  const unboundScreens = useMemo(() => {
    if (!focusedBlock) return [];
    const linkedSet = new Set(linkedScreens.map((s) => s.id));
    return screens.filter((s) => !linkedSet.has(s.id));
  }, [focusedBlock, linkedScreens, screens]);

  return (
    <div className="flex-1 min-h-0 flex flex-col xl:flex-row overflow-hidden">
      {/* Left: Clean Editorial Requirements Stream */}
      <div className="flex-1 min-w-0 overflow-y-auto px-6 py-6 lg:px-10">
        <div className="max-w-3xl mx-auto space-y-6">
          {/* Executive Brief Card: Always-visible Project Scope, Goals & Non-Goals */}
          <section className="rounded-2xl bg-[var(--panel)] border border-[var(--line)]/80 p-6 space-y-4 shadow-[0_1px_2px_rgba(15,23,42,0.04)]">
            <div className="flex items-start justify-between gap-3">
              <div className="space-y-1.5 min-w-0">
                <div className="flex items-center gap-2 text-[11.5px] font-mono text-[var(--muted)]">
                  <span>{project.name}</span>
                  <span>/</span>
                  <span>{epic.id}</span>
                  <span className="px-2 py-0.5 rounded-full bg-[var(--accent-soft)] text-[var(--accent)] font-sans font-semibold text-[10.5px]">
                    {blocks.filter((b) => b.status === "approved").length}/{blocks.length} 条已定稿
                  </span>
                </div>
                <h2 className="text-[21px] font-bold tracking-tight text-[var(--text)]">
                  {epic.name}
                </h2>
                <p className="text-[13.5px] leading-relaxed text-[var(--muted)]">
                  {epic.summary || "点击右侧「编辑立项范围」补充一句话业务背景与核心价值目标。"}
                </p>
              </div>
              {canWrite && (
                <button
                  type="button"
                  onClick={onOpenOverviewEditor}
                  className="studio-btn-ghost !h-8 shrink-0 text-[12px]"
                >
                  <Target className="w-3.5 h-3.5 text-[var(--accent)]" />
                  编辑立项范围
                </button>
              )}
            </div>

            {(epic.goals.length > 0 || epic.nonGoals.length > 0) && (
              <div className="grid grid-cols-1 md:grid-cols-2 gap-3 pt-1">
                <div className="rounded-xl bg-emerald-500/[0.06] px-4 py-3 space-y-1.5">
                  <div className="text-[11.5px] font-semibold text-emerald-700 dark:text-emerald-300 flex items-center gap-1.5">
                    <CheckCircle2 className="w-3.5 h-3.5" />
                    本期必达目标 (Goals)
                  </div>
                  {epic.goals.length === 0 ? (
                    <div className="text-[12px] text-[var(--muted)]">暂未设定</div>
                  ) : (
                    <ul className="space-y-1 text-[12.5px] text-[var(--text)]/90">
                      {epic.goals.map((g, i) => (
                        <li key={i} className="flex items-start gap-2 leading-relaxed">
                          <span className="text-emerald-600 font-bold mt-0.5">•</span>
                          <span>{g}</span>
                        </li>
                      ))}
                    </ul>
                  )}
                </div>

                <div className="rounded-xl bg-amber-500/[0.06] px-4 py-3 space-y-1.5">
                  <div className="text-[11.5px] font-semibold text-amber-700 dark:text-amber-300 flex items-center gap-1.5">
                    <AlertTriangle className="w-3.5 h-3.5" />
                    本期不做 (Non-Goals)
                  </div>
                  {epic.nonGoals.length === 0 ? (
                    <div className="text-[12px] text-[var(--muted)]">建议写明范围边界防止蔓延</div>
                  ) : (
                    <ul className="space-y-1 text-[12.5px] text-[var(--text)]/90">
                      {epic.nonGoals.map((g, i) => (
                        <li key={i} className="flex items-start gap-2 leading-relaxed">
                          <span className="text-amber-600 font-bold mt-0.5">×</span>
                          <span>{g}</span>
                        </li>
                      ))}
                    </ul>
                  )}
                </div>
              </div>
            )}

            {/* Collapsible Core Flow / State Machine */}
            {epic.stateMachineMermaid?.trim() && (
              <div className="pt-2 border-t border-[var(--line)]/60">
                <div className="flex items-center justify-between">
                  <button
                    type="button"
                    onClick={() => setShowFlowChart((v) => !v)}
                    className="inline-flex items-center gap-1.5 text-[12px] font-semibold text-[var(--muted)] hover:text-[var(--text)] transition"
                  >
                    {showFlowChart ? (
                      <ChevronDown className="w-3.5 h-3.5" />
                    ) : (
                      <ChevronRight className="w-3.5 h-3.5" />
                    )}
                    <GitBranch className="w-3.5 h-3.5 text-[var(--accent)]" />
                    核心业务状态机 / 流程图
                  </button>
                  {canWrite && (
                    <button
                      type="button"
                      onClick={onOpenMermaidEditor}
                      className="text-[11.5px] text-[var(--muted)] hover:text-[var(--accent)]"
                    >
                      编辑图表
                    </button>
                  )}
                </div>
                {showFlowChart && (
                  <div className="mt-2.5">
                    <MermaidPreview chart={epic.stateMachineMermaid} />
                  </div>
                )}
              </div>
            )}
          </section>

          {/* Clean Inline Filter Strip */}
          <div className="flex flex-wrap items-center justify-between gap-2.5">
            <div className="flex flex-wrap items-center gap-1">
              {(
                [
                  ["all", `全部 (${blocks.length})`],
                  ["feature", "功能规格"],
                  ["rule", "业务规则"],
                  ["edge_case", "边界异常"],
                  ["acceptance", "验收条件"],
                  ["rfc", "技术方案"],
                ] as const
              ).map(([fid, label]) => (
                <button
                  key={fid}
                  type="button"
                  onClick={() => setKindFilter(fid)}
                  className={`px-2.5 py-1 rounded-full text-[12px] transition ${
                    kindFilter === fid
                      ? "bg-[var(--text)] text-[var(--canvas-bg)] font-semibold"
                      : "bg-[var(--surface-subtle)] text-[var(--muted)] hover:text-[var(--text)]"
                  }`}
                >
                  {label}
                </button>
              ))}
            </div>
            <div className="relative">
              <Search className="w-3.5 h-3.5 text-[var(--muted)] absolute left-2.5 top-1/2 -translate-y-1/2" />
              <input
                value={searchQuery}
                onChange={(e) => setSearchQuery(e.target.value)}
                placeholder="筛选需求关键词..."
                className="studio-input !h-8 !pl-8 w-44 !text-[12px] !rounded-full"
              />
            </div>
          </div>

          {/* Flowing Requirement Chapters */}
          {visibleBlocks.length === 0 ? (
            <div className="rounded-2xl border border-dashed border-[var(--line-strong)] bg-[var(--panel)] p-10 text-center space-y-3">
              <div className="text-[14px] font-semibold">
                {blocks.length === 0 ? "当前迭代还没有需求规格" : "没有匹配当前筛选条件的需求"}
              </div>
              <div className="text-[12.5px] text-[var(--muted)]">
                你可以手动新增一条，或直接告诉 Astmora 智能体帮你生成完整结构化 PRD 与交互原型。
              </div>
              {blocks.length === 0 && canWrite && (
                <div className="flex items-center justify-center gap-2 pt-1">
                  <button type="button" onClick={onAddBlock} className="studio-btn-primary">
                    <Plus className="w-3.5 h-3.5" />
                    新增第一条需求
                  </button>
                  <button
                    type="button"
                    onClick={() =>
                      void dispatchAgentPrompt({
                        prompt: `请阅读 astmora-studio 的 SKILL.md，为项目 ${project.id}（${project.name}）迭代 ${epic.id}（${epic.name}）梳理立项目标、核心功能规格、业务规则、边界异常与 Given/When/Then 验收标准，通过 studio_batch_upsert_prd_blocks 写入 Studio，并同步生成关键页面活原型。`,
                        label: "已派发 AI 生成首版 PRD 与原型任务",
                      })
                    }
                    className="studio-btn-secondary"
                  >
                    <Sparkles className="w-3.5 h-3.5 text-[var(--accent)]" />
                    让 AI 帮我起草整份 PRD
                  </button>
                </div>
              )}
            </div>
          ) : (
            <div className="space-y-4 pb-10">
              {visibleBlocks.map((b, idx) => {
                const isFocused = focusedBlock?.id === b.id;
                const blockScreens = screens.filter(
                  (s) => b.screenIds.includes(s.id) || s.linkedBlockIds.includes(b.id)
                );
                const blockItems = workItems.filter((w) => w.linkedBlockIds.includes(b.id));
                const blockDone = blockItems.filter(
                  (w) => w.status === "done" || w.status === "closed"
                ).length;
                const blockTcs = testCases.filter((t) => t.linkedBlockId === b.id);
                const blockIssues = lintIssues.filter((i) => i.blockId === b.id);

                return (
                  <article
                    key={b.id}
                    onClick={() => onSelectBlock(b.id)}
                    className={`group rounded-2xl p-6 transition-all cursor-pointer border ${
                      isFocused
                        ? "bg-[var(--panel)] border-[var(--accent)]/50 shadow-[0_10px_30px_-14px_rgba(31,122,76,0.22)] ring-2 ring-[var(--accent-soft)]"
                        : "bg-[var(--panel)] border-[var(--line)]/75 hover:border-[var(--line-strong)]"
                    }`}
                  >
                    {/* Header Row */}
                    <div className="flex flex-wrap items-start justify-between gap-2 pb-3">
                      <div className="space-y-1.5 min-w-0 flex-1">
                        <div className="flex items-center gap-2 flex-wrap">
                          <span className="text-[11px] font-mono font-semibold text-[var(--accent)] bg-[var(--accent-soft)] px-2 py-0.5 rounded-md">
                            {String(idx + 1).padStart(2, "0")} · {b.id}
                          </span>
                          <span className="text-[11px] text-[var(--muted)] px-2 py-0.5 rounded-md bg-[var(--surface-subtle)]">
                            {KIND_LABELS[b.kind]}
                          </span>
                          <PriorityBadge priority={b.priority} />
                          <StatusBadge status={b.status} />
                        </div>
                        <h3 className="text-[16.5px] font-bold text-[var(--text)] leading-snug">
                          {b.title}
                        </h3>
                      </div>

                      <div className="flex items-center gap-1 shrink-0 opacity-85 group-hover:opacity-100 transition">
                        {canWrite && b.status !== "approved" && (
                          <button
                            type="button"
                            onClick={(e) => {
                              e.stopPropagation();
                              onApproveBlock(b);
                            }}
                            className="studio-btn-ghost !h-7 !px-2 !text-[11.5px] text-emerald-700 dark:text-emerald-300"
                          >
                            <CheckCircle2 className="w-3.5 h-3.5" />
                            定稿
                          </button>
                        )}
                        <button
                          type="button"
                          onClick={(e) => {
                            e.stopPropagation();
                            onEditBlock(b.id);
                          }}
                          className="studio-btn-secondary !h-7 !px-2.5 !text-[11.5px]"
                        >
                          <Pencil className="w-3 h-3" />
                          精编
                        </button>
                      </div>
                    </div>

                    {/* Readable Markdown Prose */}
                    <div className="studio-prose py-1">
                      {b.content?.trim() ? (
                        <MarkdownView
                          content={b.content}
                          onToggleCheckbox={
                            canWrite
                              ? (lineIndex, checked) =>
                                  void handleInlineCheckboxToggle(b, lineIndex, checked)
                              : undefined
                          }
                        />
                      ) : (
                        <div className="text-[12.5px] text-[var(--muted)] italic">
                          暂未填写规格正文，点击「精编」或右侧 AI 协同框快速补全。
                        </div>
                      )}
                    </div>

                    {/* Inline Lint Alert with 1-Click AI Fix */}
                    {blockIssues.length > 0 && (
                      <div className="mt-3 px-3.5 py-2.5 rounded-xl bg-amber-500/8 border border-amber-500/25 flex flex-wrap items-center justify-between gap-2 text-[12px]">
                        <div className="flex items-center gap-2 text-amber-800 dark:text-amber-200 min-w-0">
                          <AlertTriangle className="w-3.5 h-3.5 text-amber-600 shrink-0" />
                          <span className="truncate">{blockIssues[0].message}</span>
                        </div>
                        <button
                          type="button"
                          onClick={(e) => {
                            e.stopPropagation();
                            onSelectBlock(b.id);
                            void dispatchAgentPrompt({
                              prompt: `请阅读 astmora-studio 的 SKILL.md，修复项目 ${project.id} 迭代 ${epic.id} 需求 ${b.id}（${b.title}）的规范体检问题：「${blockIssues[0].message}」（建议：${blockIssues[0].suggestion}），并通过 studio_upsert_prd_block 写回高质量修订版本。`,
                              label: `已派发 AI 修复 ${b.id} 体检问题`,
                            });
                          }}
                          className="shrink-0 inline-flex items-center gap-1 px-2.5 py-1 rounded-lg bg-amber-600 hover:bg-amber-700 text-white text-[11px] font-semibold transition"
                        >
                          <Sparkles className="w-3 h-3" />
                          让 AI 修复
                        </button>
                      </div>
                    )}

                    {/* Traceability Footer Strip */}
                    <div className="mt-4 pt-3 border-t border-[var(--line)]/60 flex flex-wrap items-center justify-between gap-2 text-[11.5px]">
                      <div className="flex flex-wrap items-center gap-2 text-[var(--muted)]">
                        <span
                          className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-md ${
                            blockScreens.length > 0
                              ? "bg-[var(--accent-soft)] text-[var(--accent)] font-medium"
                              : "bg-[var(--surface-subtle)]"
                          }`}
                        >
                          <Layers className="w-3 h-3" />
                          {blockScreens.length > 0
                            ? `${blockScreens.length} 个关联原型屏`
                            : "未绑原型"}
                        </span>
                        <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md bg-[var(--surface-subtle)]">
                          研发 {blockItems.length > 0 ? `${blockDone}/${blockItems.length}` : "待拆"}
                        </span>
                        <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md bg-[var(--surface-subtle)]">
                          用例 {blockTcs.length}
                        </span>
                      </div>

                      {isFocused && (
                        <span className="inline-flex items-center gap-1 text-[11px] font-medium text-[var(--accent)]">
                          右侧实时对照中
                          <ArrowRight className="w-3 h-3" />
                        </span>
                      )}
                    </div>
                  </article>
                );
              })}
            </div>
          )}

          {/* Spatial Canvas Rich Content Blocks (Tables, Code, Mermaid, Images, Docs, Stickies) rendered seamlessly in linear document reading stream */}
          {(epic.canvasBlocks ?? []).filter((cb) => cb.blockType !== "frame" && !cb.linkedBlockId).length > 0 && (
            <section className="pt-4 space-y-3">
              <div className="flex items-center justify-between gap-2">
                <h2 className="text-[13px] font-semibold text-[var(--muted)] uppercase tracking-wider flex items-center gap-1.5">
                  <Layers className="w-3.5 h-3.5 text-[var(--accent)]" />
                  无限画布同步素材（表格 / 代码 / 图表 / 图片）
                </h2>
                <button
                  type="button"
                  onClick={() => onOpenCanvas?.()}
                  className="text-[11.5px] font-medium text-[var(--accent)] hover:underline"
                >
                  回到无限画布编辑 →
                </button>
              </div>

              <div className="space-y-3">
                {(epic.canvasBlocks ?? [])
                  .filter((cb) => cb.blockType !== "frame" && !cb.linkedBlockId)
                  .sort((a, b) => (Math.abs(a.y - b.y) > 120 ? a.y - b.y : a.x - b.x))
                  .map((cb) => (
                    <div
                      key={cb.id}
                      className="rounded-2xl border border-[var(--line)] bg-[var(--panel)] p-4 space-y-2.5"
                    >
                      <div className="flex items-center justify-between gap-2">
                        <div className="flex items-center gap-2 min-w-0">
                          <span className="px-1.5 py-0.5 rounded-md text-[10.5px] font-mono bg-[var(--surface-subtle)] border border-[var(--line)] text-[var(--muted)]">
                            {cb.blockType}
                          </span>
                          <span className="text-[13.5px] font-semibold truncate">
                            {cb.title || cb.id}
                          </span>
                        </div>
                        <button
                          type="button"
                          onClick={() => onOpenCanvas?.()}
                          className="text-[11px] text-[var(--muted)] hover:text-[var(--accent)] shrink-0"
                        >
                          在画布查看
                        </button>
                      </div>

                      {cb.blockType === "table" && (
                        <div className="overflow-x-auto">
                          <table className="w-full border-collapse text-[12px]">
                            <thead>
                              <tr>
                                {(Array.isArray(cb.data?.columns) ? cb.data.columns : []).map((col, idx) => (
                                  <th
                                    key={idx}
                                    className="border border-[var(--line)] bg-[var(--surface-subtle)] px-2.5 py-1.5 text-left font-semibold"
                                  >
                                    {String(col)}
                                  </th>
                                ))}
                              </tr>
                            </thead>
                            <tbody>
                              {(Array.isArray(cb.data?.rows) ? cb.data.rows : []).map((row, rIdx) => (
                                <tr key={rIdx}>
                                  {(Array.isArray(cb.data?.columns) ? cb.data.columns : []).map((_, cIdx) => (
                                    <td key={cIdx} className="border border-[var(--line)] px-2.5 py-1.5">
                                      {String((Array.isArray(row) ? row[cIdx] : "") ?? "")}
                                    </td>
                                  ))}
                                </tr>
                              ))}
                            </tbody>
                          </table>
                        </div>
                      )}

                      {cb.blockType === "code" && (
                        <pre className="p-3 rounded-xl bg-[var(--surface-subtle)] border border-[var(--line)] font-mono text-[12px] overflow-x-auto">
                          <code>{cb.content}</code>
                        </pre>
                      )}

                      {cb.blockType === "mermaid" && (
                        <div className="p-2 rounded-xl bg-[var(--surface-subtle)]/50 border border-[var(--line)]">
                          <MermaidPreview chart={cb.content} />
                        </div>
                      )}

                      {cb.blockType === "image" && cb.imageUrl && (
                        <img
                          src={cb.imageUrl.startsWith("/api/") ? resolveApiUrl(cb.imageUrl) : cb.imageUrl}
                          alt={cb.title}
                          className="max-h-96 rounded-xl border border-[var(--line)] object-contain"
                        />
                      )}

                      {(cb.blockType === "doc" || cb.blockType === "sticky") && (
                        <div className="studio-prose text-[13px]">
                          <MarkdownView content={cb.content} />
                        </div>
                      )}
                    </div>
                  ))}
              </div>
            </section>
          )}
        </div>
      </div>

      {/* Right: Sticky Live Prototype & Human-AI Co-Creation Companion */}
      <aside className="xl:w-[420px] shrink-0 border-t xl:border-t-0 xl:border-l border-[var(--line)] bg-[var(--sidebar-bg)] flex flex-col min-h-0">
        {!focusedBlock ? (
          <div className="flex-1 flex items-center justify-center p-6 text-center text-[12.5px] text-[var(--muted)]">
            选择左侧任意需求条目，即可在此实时对照交互原型并唤醒 AI 共创。
          </div>
        ) : (
          <>
            {/* Companion Header */}
            <div className="px-4 py-3 border-b border-[var(--line)] bg-[var(--panel)] flex items-center justify-between gap-2 shrink-0">
              <div className="min-w-0">
                <div className="text-[11px] font-mono text-[var(--accent)] font-semibold">
                  {focusedBlock.id} · 关联活原型对照
                </div>
                <div className="text-[13px] font-semibold truncate">{focusedBlock.title}</div>
              </div>
              {currentScreen && (
                <button
                  type="button"
                  onClick={() => onInspectScreen(currentScreen.id, "interact")}
                  className="studio-btn-secondary !h-7 !px-2.5 !text-[11.5px] shrink-0"
                >
                  <Maximize2 className="w-3 h-3" />
                  全屏精审
                </button>
              )}
            </div>

            {/* Live Screen Preview Body */}
            <div className="flex-1 overflow-y-auto p-4 space-y-4">
              {linkedScreens.length > 0 && currentScreen ? (
                <div className="space-y-3">
                  {/* Multi-screen switcher & 4-state switcher */}
                  <div className="flex flex-wrap items-center justify-between gap-1.5">
                    <div className="flex flex-wrap items-center gap-1">
                      {linkedScreens.map((sc, i) => (
                        <button
                          key={sc.id}
                          type="button"
                          onClick={() => setActiveScreenIdx(i)}
                          className={`inline-flex items-center gap-1 px-2 py-1 rounded-lg text-[11px] transition ${
                            i === activeScreenIdx
                              ? "bg-[var(--panel)] border border-[var(--accent)]/50 text-[var(--accent)] font-semibold shadow-2xs"
                              : "text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--panel)]"
                          }`}
                        >
                          {sc.viewport === "desktop" ? (
                            <Monitor className="w-3 h-3" />
                          ) : (
                            <Smartphone className="w-3 h-3" />
                          )}
                          <span className="max-w-[110px] truncate">{sc.title}</span>
                        </button>
                      ))}
                    </div>

                    <div className="inline-flex rounded-lg bg-[var(--panel)] border border-[var(--line)] p-0.5 text-[10.5px]">
                      {PREVIEW_STATES.map((st) => (
                        <button
                          key={st.id}
                          type="button"
                          onClick={() => setPreviewState(st.id)}
                          className={`px-1.5 py-0.5 rounded-md transition ${
                            previewState === st.id
                              ? "bg-[var(--accent)] text-white font-semibold"
                              : "text-[var(--muted)] hover:text-[var(--text)]"
                          }`}
                        >
                          {st.label}
                        </button>
                      ))}
                    </div>
                  </div>

                  {/* Stale Sync Warning with Direct AI Sync */}
                  {currentScreen.stale && (
                    <div className="px-3 py-2 rounded-xl bg-amber-500/10 border border-amber-500/30 flex items-center justify-between gap-2 text-[11.5px]">
                      <span className="text-amber-800 dark:text-amber-200 truncate">
                        需求已改，原型待同步
                      </span>
                      <button
                        type="button"
                        onClick={() =>
                          void sendFocusedAiInstruction(
                            `上游需求 ${focusedBlock.id} 已更新，请按最新规则与验收条件同步更新画布屏幕 ${currentScreen.id} 的交互原型 htmlCode，并清除 stale 标记。`
                          )
                        }
                        className="shrink-0 inline-flex items-center gap-1 px-2 py-0.5 rounded-md bg-amber-600 hover:bg-amber-700 text-white text-[11px] font-semibold"
                      >
                        <RefreshCw className="w-3 h-3" />
                        AI 同步原型
                      </button>
                    </div>
                  )}

                  {/* Scaled Interactive Live Frame */}
                  <div className="rounded-2xl border border-[var(--line-strong)] bg-[var(--panel)] overflow-hidden shadow-md">
                    <div className="px-3 py-1.5 border-b border-[var(--line)] bg-[var(--surface-subtle)] flex items-center justify-between text-[10.5px] text-[var(--muted)]">
                      <span className="font-mono truncate">{currentScreen.route}</span>
                      <span className="shrink-0">
                        {isDesktopPreview ? "Desktop 960" : "Mobile 375"} · 可交互
                      </span>
                    </div>
                    <div
                      className="relative overflow-hidden mx-auto"
                      style={{
                        width: previewBoxW,
                        height: Math.min(previewBoxH, 420),
                        backgroundColor: tokens.surfaceBg,
                      }}
                    >
                      <div
                        className="origin-top-left"
                        style={{
                          width: previewInnerW,
                          height: previewInnerH,
                          transform: `scale(${previewScale})`,
                        }}
                      >
                        <LiveScreenRenderer
                          screen={currentScreen}
                          tokens={tokens}
                          interactive
                          previewState={previewState}
                          onResetPreviewState={() => setPreviewState("normal")}
                        />
                      </div>
                    </div>
                  </div>
                </div>
              ) : (
                /* No linked screen CTA */
                <div className="rounded-2xl border border-dashed border-[var(--line-strong)] bg-[var(--panel)] p-5 text-center space-y-3">
                  <div className="w-10 h-10 rounded-xl bg-[var(--accent-soft)] text-[var(--accent)] mx-auto flex items-center justify-center">
                    <Layers className="w-5 h-5" />
                  </div>
                  <div className="space-y-1">
                    <div className="text-[13px] font-semibold">此需求暂未绑定交互原型</div>
                    <div className="text-[11.5px] text-[var(--muted)] leading-relaxed">
                      可直接一键生成初始原型，或让 Astmora UI Agent 按高审美规范设计并挂载到此处。
                    </div>
                  </div>
                  {canWrite && (
                    <div className="flex flex-wrap items-center justify-center gap-2 pt-1">
                      <button
                        type="button"
                        onClick={() => void onGeneratePrototype(focusedBlock)}
                        className="studio-btn-primary !h-8 !text-[12px]"
                      >
                        <Wand2 className="w-3.5 h-3.5" />
                        一键生成原型
                      </button>
                      <button
                        type="button"
                        onClick={() =>
                          void sendFocusedAiInstruction(
                            `请为本需求设计一套现代、高保真、可交互的 HTML 活原型页面（避免厚重渐变顶栏，采用简洁清晰的现代 SaaS/Apple 级视觉规范），通过 studio_upsert_screen 写入并绑定 linkedBlockIds: ["${focusedBlock.id}"]。`
                          )
                        }
                        className="studio-btn-secondary !h-8 !text-[12px]"
                      >
                        <Sparkles className="w-3.5 h-3.5 text-[var(--accent)]" />
                        让 AI 设计界面
                      </button>
                    </div>
                  )}
                  {canWrite && unboundScreens.length > 0 && (
                    <div className="pt-2 border-t border-[var(--line)]/70">
                      <button
                        type="button"
                        onClick={() => setBindPickerOpen((v) => !v)}
                        className="text-[11.5px] text-[var(--muted)] hover:text-[var(--accent)] inline-flex items-center gap-1"
                      >
                        <Link2 className="w-3 h-3" />
                        或关联画布已有屏幕 ({unboundScreens.length})
                      </button>
                      {bindPickerOpen && (
                        <div className="mt-2 flex flex-wrap gap-1.5 justify-center">
                          {unboundScreens.map((sc) => (
                            <button
                              key={sc.id}
                              type="button"
                              onClick={() => void onBindScreen(focusedBlock, sc.id)}
                              className="px-2 py-1 rounded-lg border border-[var(--line)] bg-[var(--surface-subtle)] hover:border-[var(--accent)] text-[11px]"
                            >
                              + {sc.title}
                            </button>
                          ))}
                        </div>
                      )}
                    </div>
                  )}
                </div>
              )}

              {/* Downstream Delivery Links */}
              <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] p-3.5 space-y-2.5 text-[12px]">
                <div className="font-semibold text-[var(--muted)] text-[11.5px]">
                  下游研发与验收追踪
                </div>
                {focusedWorkItems.length === 0 && focusedTests.length === 0 ? (
                  <div className="text-[11.5px] text-[var(--muted)]">
                    尚未拆解研发工单或测试用例
                  </div>
                ) : (
                  <div className="space-y-1.5">
                    {focusedWorkItems.map((wi) => (
                      <button
                        key={wi.id}
                        type="button"
                        onClick={() => onOpenWorkItem(wi.id)}
                        className="w-full text-left px-2.5 py-1.5 rounded-lg bg-[var(--surface-subtle)] hover:bg-[var(--accent-soft)] flex items-center justify-between gap-2 transition"
                      >
                        <span className="truncate">
                          <span className="font-mono text-[11px] text-[var(--muted)] mr-1.5">
                            {wi.id}
                          </span>
                          {wi.title}
                        </span>
                        <StatusBadge
                          status={wi.status}
                          context={wi.itemType === "bug" ? "bug" : "default"}
                        />
                      </button>
                    ))}
                    {focusedTests.slice(0, 4).map((tc) => (
                      <div
                        key={tc.id}
                        className="px-2.5 py-1.5 rounded-lg bg-[var(--surface-subtle)] flex items-center justify-between gap-2"
                      >
                        <span className="truncate text-[11.5px]">
                          <span className="font-mono text-[var(--muted)] mr-1.5">{tc.id}</span>
                          {tc.title}
                        </span>
                        <StatusBadge status={tc.status} />
                      </div>
                    ))}
                  </div>
                )}
              </div>
            </div>

            {/* Bottom Pinned Human-AI Co-Creation Composer */}
            <div className="p-3.5 border-t border-[var(--line)] bg-[var(--panel)] space-y-2 shrink-0">
              <div className="flex flex-wrap gap-1">
                {[
                  { label: "补边界异常", text: "补充关键边界异常场景与可量化的降级提示文案" },
                  { label: "改 Given/When/Then", text: "将验收条件整理为标准 Given / When / Then 句式" },
                  { label: "同步重绘原型", text: "按当前最新需求规则重新优化关联画布屏幕的现代交互原型" },
                  { label: "拆解研发任务", text: "将该需求拆解为清晰可验收的前后端研发 Story 并绑定关联" },
                ].map((q) => (
                  <button
                    key={q.label}
                    type="button"
                    onClick={() => void sendFocusedAiInstruction(q.text)}
                    className="px-2 py-0.5 rounded-full bg-[var(--surface-subtle)] hover:bg-[var(--accent-soft)] hover:text-[var(--accent)] text-[10.5px] text-[var(--muted)] transition"
                  >
                    ✦ {q.label}
                  </button>
                ))}
              </div>
              <form
                onSubmit={(e) => {
                  e.preventDefault();
                  void sendFocusedAiInstruction(aiNote);
                }}
                className="flex items-center gap-1.5"
              >
                <input
                  value={aiNote}
                  onChange={(e) => setAiNote(e.target.value)}
                  placeholder={`对 ${focusedBlock.id} 或右侧原型提 AI 修改意见...`}
                  className="studio-input flex-1 !h-8 !text-[12px]"
                />
                <button
                  type="submit"
                  disabled={!aiNote.trim()}
                  className="studio-btn-primary !h-8 !px-2.5 disabled:opacity-40"
                  title="直连 Astmora AI 执行"
                >
                  <Send className="w-3.5 h-3.5" />
                </button>
              </form>
              {currentScreen && (
                <div className="flex items-center justify-between text-[10.5px] text-[var(--muted)] pt-0.5">
                  <span>回车直接派发给 Astmora AI 协同改写</span>
                  <button
                    type="button"
                    onClick={() => onInspectScreen(currentScreen.id, "pin")}
                    className="inline-flex items-center gap-1 hover:text-[var(--accent)]"
                  >
                    去画布扎钉评审
                    <ExternalLink className="w-2.5 h-2.5" />
                  </button>
                </div>
              )}
            </div>
          </>
        )}
      </aside>
    </div>
  );
}
