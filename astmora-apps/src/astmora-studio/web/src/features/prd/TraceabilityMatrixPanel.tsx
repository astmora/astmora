import { CheckCircle2, Wand2 } from "lucide-react";
import { PriorityBadge, StatusBadge } from "@/components/ui";
import type { EpicTraceabilityReport, PrdBlock } from "@/types";

const GAP_LABELS: Record<string, { label: string; cls: string }> = {
  unapproved_prd: { label: "待审批", cls: "bg-slate-500/12 text-[var(--muted)]" },
  no_screen: { label: "缺 UI 原型", cls: "bg-amber-500/15 text-amber-700 dark:text-amber-300" },
  stale_screen: { label: "原型待同步", cls: "bg-rose-500/15 text-rose-700 dark:text-rose-300" },
  no_work_item: { label: "缺研发工单", cls: "bg-sky-500/15 text-sky-700 dark:text-sky-300" },
  no_test_case: { label: "缺测试用例", cls: "bg-purple-500/15 text-purple-700 dark:text-purple-300" },
};

export function TraceabilityMatrixPanel({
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
