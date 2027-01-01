import { CheckCircle2, ChevronRight, Sparkles } from "lucide-react";
import { dispatchAgentPrompt } from "@/lib/astmoraHostBridge";
import type { ProjectMeta, StudioEpic, WorkbenchSection, WorkItem } from "@/types";

interface EngineeringStageBarProps {
  project: ProjectMeta;
  epic: StudioEpic;
  workItems: WorkItem[];
  activeSection: WorkbenchSection;
  onSelectSection: (sec: WorkbenchSection) => void;
}

interface StageDef {
  id: string;
  step: string;
  label: string;
  section: WorkbenchSection;
  statusText: string;
  ready: boolean;
  warn?: boolean;
  aiHint: string;
}

export function EngineeringStageBar({
  project,
  epic,
  workItems,
  activeSection,
  onSelectSection,
}: EngineeringStageBarProps) {
  const blocks = epic.prdBlocks ?? [];
  const approvedPrds = blocks.filter((b) => b.status === "approved").length;
  const screens = epic.screens ?? [];
  const staleScreens = screens.filter((s) => s.stale).length;
  const openPins = (epic.pins ?? []).filter((p) => !p.resolved).length;

  const epicItems = workItems.filter(
    (w) => (!w.epicId || w.epicId === epic.id) && w.itemType !== "sub_item"
  );
  const doneItems = epicItems.filter((w) => w.status === "done" || w.status === "closed").length;
  const openBlockers = epicItems.filter(
    (w) =>
      w.itemType === "bug" &&
      (w.severity === "blocker" || w.severity === "critical") &&
      w.status !== "closed"
  ).length;

  const testCases = epic.testCases ?? [];
  const passedTests = testCases.filter((t) => t.status === "passed").length;
  const isHeadless = ["cli", "api", "backend", "service", "worker", "library"].includes(
    (project.platform || "").toLowerCase()
  );

  const stages: StageDef[] = [
    {
      id: "prd",
      step: "1",
      label: "需求与规格",
      section: "prd",
      statusText: blocks.length ? `${approvedPrds}/${blocks.length} 定稿` : "待立项",
      ready: blocks.length > 0 && approvedPrds === blocks.length,
      warn: blocks.length === 0,
      aiHint: `请阅读 astmora-studio 的 SKILL.md，检查项目 ${project.id}（${project.name}）迭代 ${epic.id}（${epic.name}）的立项目标、Non-Goals、状态机与全部 PRD 规格块：补充缺失的边界异常与 Given/When/Then 验收标准，执行 studio_audit_prd 体检并修复所有问题。`,
    },
    {
      id: "canvas",
      step: "2",
      label: isHeadless ? "流程与接口" : "原型与设计",
      section: isHeadless ? "api-specs" : "canvas",
      statusText: isHeadless
        ? `${epic.apiSpecs.length} 契约`
        : staleScreens > 0
          ? `${staleScreens} 屏待同步`
          : openPins > 0
            ? `${openPins} 图钉待处理`
            : `${screens.length} 屏就绪`,
      ready: isHeadless
        ? epic.apiSpecs.length > 0
        : screens.length > 0 && staleScreens === 0 && openPins === 0,
      warn: !isHeadless && (staleScreens > 0 || openPins > 0),
      aiHint: isHeadless
        ? `请阅读 astmora-studio 的 SKILL.md，根据项目 ${project.id} 迭代 ${epic.id} 的 PRD 规格块，补齐核心 API 接口契约与 Mock 响应示例。`
        : `请阅读 astmora-studio 的 SKILL.md，根据项目 ${project.id}（${project.name}）迭代 ${epic.id} 的最新 PRD 规则，为未绑定画布的需求生成高颜值现代交互原型（使用 --studio-brand / --studio-radius 与 data-inspect），并同步修复待同步屏幕与未解决图钉。`,
    },
    {
      id: "dev",
      step: "3",
      label: "研发交付",
      section: "work-items",
      statusText: epicItems.length ? `${doneItems}/${epicItems.length} 完成` : "待拆解",
      ready: epicItems.length > 0 && doneItems === epicItems.length,
      aiHint: `请阅读 astmora-studio 的 SKILL.md，先调用 studio_get_traceability_matrix(project_id="${project.id}") 盘点缺口，将项目 ${project.id} 迭代 ${epic.id} 中尚未拆解研发工单的已定稿 PRD 拆解为清晰可验收的 Story/Task 并绑定关联 PRD 与屏幕。`,
    },
    {
      id: "qa",
      step: "4",
      label: "质量与发版",
      section: "qa",
      statusText:
        openBlockers > 0
          ? `${openBlockers} 阻断缺陷`
          : testCases.length > 0
            ? `用例 ${passedTests}/${testCases.length}`
            : "待建用例",
      ready: openBlockers === 0 && testCases.length > 0 && passedTests === testCases.length,
      warn: openBlockers > 0,
      aiHint: `请阅读 astmora-studio 的 SKILL.md，针对项目 ${project.id} 迭代 ${epic.id} 执行测试左移与回归核查：通过 studio_generate_test_cases_from_prd 补齐测试用例，检查未关闭缺陷并汇总发版门禁状态。`,
    },
  ];

  const activeStage =
    stages.find((s) => s.section === activeSection) ??
    stages.find((s) => !s.ready) ??
    stages[0];

  return (
    <div className="shrink-0 border-b border-[var(--line)] bg-[var(--panel)]/80 backdrop-blur-xs px-4 py-1.5 flex items-center justify-between gap-3 overflow-x-auto">
      <div className="flex items-center gap-1 min-w-0">
        {stages.map((st, idx) => {
          const isCurrent = activeSection === st.section;
          return (
            <div key={st.id} className="flex items-center gap-1 shrink-0">
              <button
                type="button"
                onClick={() => onSelectSection(st.section)}
                className={`group flex items-center gap-2 px-2.5 py-1 rounded-lg text-[12px] transition ${
                  isCurrent
                    ? "bg-[var(--accent-soft)] text-[var(--accent)] font-semibold ring-1 ring-[var(--accent)]/25"
                    : "text-[var(--muted)] hover:text-[var(--text)] hover:bg-[var(--surface-subtle)]"
                }`}
              >
                <span
                  className={`w-4 h-4 rounded-full text-[10px] font-bold flex items-center justify-center shrink-0 ${
                    st.ready
                      ? "bg-emerald-500/18 text-emerald-700 dark:text-emerald-300"
                      : st.warn
                        ? "bg-amber-500/20 text-amber-700 dark:text-amber-300"
                        : isCurrent
                          ? "bg-[var(--accent)] text-white"
                          : "bg-[var(--surface-subtle)] text-[var(--muted)]"
                  }`}
                >
                  {st.ready ? <CheckCircle2 className="w-3 h-3" /> : st.step}
                </span>
                <span>{st.label}</span>
                <span
                  className={`text-[10.5px] font-mono px-1.5 py-0.2 rounded-md ${
                    st.warn
                      ? "bg-amber-500/15 text-amber-700 dark:text-amber-300"
                      : st.ready
                        ? "bg-emerald-500/12 text-emerald-700 dark:text-emerald-300"
                        : "bg-[var(--surface-subtle)] text-[var(--muted)]"
                  }`}
                >
                  {st.statusText}
                </span>
              </button>
              {idx < stages.length - 1 && (
                <ChevronRight className="w-3.5 h-3.5 text-[var(--subtle)]/70 shrink-0" />
              )}
            </div>
          );
        })}
      </div>

      <button
        type="button"
        onClick={() =>
          void dispatchAgentPrompt({
            prompt: activeStage.aiHint,
            label: `已派发「${activeStage.label}」AI 协同推进任务`,
          })
        }
        className="shrink-0 inline-flex items-center gap-1.5 h-7 px-3 rounded-lg bg-[var(--accent)]/10 hover:bg-[var(--accent)] text-[var(--accent)] hover:text-white border border-[var(--accent)]/25 text-[11.5px] font-semibold transition"
        title="直连 Astmora 智能体协同推进当前工程阶段"
      >
        <Sparkles className="w-3.5 h-3.5" />
        AI 协同推进「{activeStage.label}」
      </button>
    </div>
  );
}
