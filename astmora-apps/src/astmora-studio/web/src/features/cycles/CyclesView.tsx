import { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Activity,
  ArrowLeft,
  ArrowRightLeft,
  CalendarRange,
  CheckCircle2,
  Flame,
  PanelRightClose,
  PanelRightOpen,
  Pencil,
  Plus,
  Sparkles,
  Trash2,
  UserPlus,
} from "lucide-react";
import {
  Bar,
  BarChart,
  CartesianGrid,
  Legend,
  Line,
  LineChart,
  ResponsiveContainer,
  Tooltip,
  XAxis,
  YAxis,
} from "recharts";
import { CommentsPanel } from "@/components/CommentsPanel";
import {
  AssignWorkItemsModal,
  BreakdownStatsPanel,
  computeWorkItemBreakdown,
  ScopedWorkItemsPane,
  StackedProgressBar,
} from "@/components/PlaneCollectionParts";
import { EmptyState, ModalShell, PageHeader, StatusBadge } from "@/components/ui";
import { apiClient } from "@/lib/apiClient";
import { confirmDialog, notifyToast } from "@/stores/feedbackStore";
import { useWorkbenchStore } from "@/stores/workbenchStore";
import type { Cycle } from "@/types";

export function CyclesView() {
  const qc = useQueryClient();
  const projectId = useWorkbenchStore((s) => s.selectedProjectId);
  const embedMode = useWorkbenchStore((s) => s.embedMode);
  const canWrite = useWorkbenchStore((s) => s.canWrite);
  const openDrawer = useWorkbenchStore((s) => s.openDrawer);

  const [activeCycleId, setActiveCycleId] = useState<string | null>(null);
  const [statusFilter, setStatusFilter] = useState<"all" | "active" | "draft" | "completed">("all");
  const [sidebarOpen, setSidebarOpen] = useState(() => !embedMode);

  const [modalOpen, setModalOpen] = useState(false);
  const [editingCycle, setEditingCycle] = useState<Cycle | null>(null);
  const [formName, setFormName] = useState("");
  const [formDesc, setFormDesc] = useState("");
  const [formStatus, setFormStatus] = useState<Cycle["status"]>("active");
  const [startDate, setStartDate] = useState(() => new Date().toISOString().slice(0, 10));
  const [endDate, setEndDate] = useState(() =>
    new Date(Date.now() + 14 * 86400_000).toISOString().slice(0, 10)
  );

  const [assignModalOpen, setAssignModalOpen] = useState(false);
  const [assignTargetCycle, setAssignTargetCycle] = useState<Cycle | null>(null);
  const [rolloverOpen, setRolloverOpen] = useState(false);
  const [rolloverSource, setRolloverSource] = useState<Cycle | null>(null);
  const [targetCycleId, setTargetCycleId] = useState("");
  const [retroWell, setRetroWell] = useState<string[]>([]);
  const [retroImprove, setRetroImprove] = useState<string[]>([]);
  const [retroActions, setRetroActions] = useState<
    { id: string; text: string; done?: boolean; linkedWorkItemId?: string | null }[]
  >([]);
  const [retroSummary, setRetroSummary] = useState("");
  const [wellInput, setWellInput] = useState("");
  const [improveInput, setImproveInput] = useState("");
  const [actionInput, setActionInput] = useState("");

  const { data: cyclesData } = useQuery({
    queryKey: ["cycles", projectId],
    queryFn: () => apiClient.listCycles(projectId),
    enabled: Boolean(projectId),
  });

  const { data: workItemsData } = useQuery({
    queryKey: ["workItems", projectId],
    queryFn: () => apiClient.listWorkItems(projectId),
    enabled: Boolean(projectId),
  });

  const cycles = cyclesData?.cycles ?? [];
  const workItems = (workItemsData?.workItems ?? []).filter((w) => w.itemType !== "sub_item");
  const activeCycle = activeCycleId
    ? cycles.find((c) => c.id === activeCycleId) ?? null
    : null;
  const spotlightCycle = cycles.find((c) => c.status === "active") ?? null;
  const burndownTargetCycle = activeCycle ?? spotlightCycle;

  const { data: burndownData } = useQuery({
    queryKey: ["burndown", projectId, burndownTargetCycle?.id],
    queryFn: () => apiClient.cycleBurndown(projectId, burndownTargetCycle!.id),
    enabled: Boolean(projectId && burndownTargetCycle?.id),
  });

  const { data: metricsData } = useQuery({
    queryKey: ["metrics", projectId],
    queryFn: () => apiClient.getEngineeringMetrics(projectId),
    enabled: Boolean(projectId && !activeCycle),
  });

  const { data: retroData } = useQuery({
    queryKey: ["cycleRetro", projectId, activeCycle?.id],
    queryFn: () => apiClient.getCycleRetro(projectId, activeCycle!.id),
    enabled: Boolean(projectId && activeCycle?.id),
  });

  useEffect(() => {
    const r = retroData?.retro;
    if (!r) return;
    setRetroWell(r.wentWell ?? []);
    setRetroImprove(r.toImprove ?? []);
    setRetroActions(r.actionItems ?? []);
    setRetroSummary(r.summary ?? "");
  }, [retroData?.retro?.cycleId, retroData?.retro?.updatedAt]);

  const filteredCycles = useMemo(
    () =>
      statusFilter === "all"
        ? cycles
        : cycles.filter((c) => c.status === statusFilter),
    [cycles, statusFilter]
  );

  if (!projectId) {
    return (
      <EmptyState
        icon={<CalendarRange className="w-5 h-5" />}
        title="未选择项目"
        description="请在左侧边栏选择项目以规划迭代冲刺周期。"
      />
    );
  }

  const refreshAll = async () => {
    await qc.invalidateQueries({ queryKey: ["cycles", projectId] });
    await qc.invalidateQueries({ queryKey: ["workItems", projectId] });
    await qc.invalidateQueries({ queryKey: ["burndown", projectId] });
  };

  const notify = (msg: string, tone: "info" | "success" | "error" = "success") => {
    notifyToast(msg, tone);
  };

  const daysRemaining = (end: string) =>
    Math.max(0, Math.ceil((new Date(end).getTime() - Date.now()) / 86400_000));

  const openCreateModal = () => {
    setEditingCycle(null);
    setFormName("");
    setFormDesc("");
    setFormStatus("active");
    setStartDate(new Date().toISOString().slice(0, 10));
    setEndDate(new Date(Date.now() + 14 * 86400_000).toISOString().slice(0, 10));
    setModalOpen(true);
  };

  const openEditModal = (c: Cycle) => {
    setEditingCycle(c);
    setFormName(c.name);
    setFormDesc(c.description);
    setFormStatus(c.status);
    setStartDate(c.startDate.slice(0, 10));
    setEndDate(c.endDate.slice(0, 10));
    setModalOpen(true);
  };

  const openRolloverFor = (c: Cycle) => {
    setRolloverSource(c);
    const other = cycles.find((x) => x.id !== c.id);
    setTargetCycleId(other?.id ?? "");
    setRolloverOpen(true);
  };

  const handleDeleteCycle = async (c: Cycle) => {
    const ok = await confirmDialog({
      title: `删除迭代周期「${c.name}」`,
      description: "周期将被移入回收站，周期内的工作项将保留在待排期列表中。",
      confirmLabel: "确认删除",
      danger: true,
    });
    if (!ok) return;
    try {
      await apiClient.deleteCycle(projectId, c.id);
      if (activeCycleId === c.id) setActiveCycleId(null);
      await refreshAll();
      notify(`已删除周期「${c.name}」`, "success");
    } catch (err) {
      notify(err instanceof Error ? err.message : "删除失败", "error");
    }
  };

  const detailItems = activeCycle
    ? workItems.filter((w) => w.cycleId === activeCycle.id)
    : [];
  const detailBreakdown = computeWorkItemBreakdown(detailItems);

  const spotlightItems = spotlightCycle
    ? workItems.filter((w) => w.cycleId === spotlightCycle.id)
    : [];
  const spotlightBreakdown = computeWorkItemBreakdown(spotlightItems);

  const renderBurndownChart = (heightClass: string) =>
    burndownData?.burndown?.length ? (
      <div className={`${heightClass} w-full`}>
        <ResponsiveContainer width="100%" height="100%">
          <LineChart data={burndownData.burndown}>
            <CartesianGrid strokeDasharray="3 3" strokeOpacity={0.25} />
            <XAxis dataKey="date" tick={{ fontSize: 10.5 }} />
            <YAxis tick={{ fontSize: 10.5 }} width={34} />
            <Tooltip />
            <Legend wrapperStyle={{ fontSize: 11 }} />
            <Line
              type="monotone"
              dataKey="idealHours"
              name="理想剩余(h)"
              stroke="#94a3b8"
              strokeDasharray="4 4"
            />
            <Line
              type="monotone"
              dataKey="remainingHours"
              name="实际剩余(h)"
              stroke="#1f7a4c"
              strokeWidth={2}
              connectNulls={false}
              dot={{ r: 2.5 }}
            />
          </LineChart>
        </ResponsiveContainer>
      </div>
    ) : (
      <div className="py-8 text-center text-[12px] text-[var(--muted)]">
        移入带预估工时的工单即可绘制实时燃尽线
      </div>
    );

  return (
    <div className="h-full flex flex-col">
      <PageHeader
        icon={<CalendarRange className="w-4 h-4" />}
        title={activeCycle ? `迭代周期 / ${activeCycle.name}` : "迭代周期"}
        count={activeCycle ? detailItems.length : cycles.length}
        subtitle={
          activeCycle
            ? `${activeCycle.startDate.slice(0, 10)} → ${activeCycle.endDate.slice(0, 10)} · 剩余 ${daysRemaining(activeCycle.endDate)} 天`
            : "当前冲刺看板、每日工时燃尽曲线与未完成项跨期结转"
        }
        actions={
          activeCycle ? (
            <>
              <button
                type="button"
                onClick={() => setActiveCycleId(null)}
                className="studio-btn-secondary"
              >
                <ArrowLeft className="w-3.5 h-3.5" />
                返回周期列表
              </button>
              {canWrite && (
                <button
                  type="button"
                  onClick={() => {
                    setAssignTargetCycle(activeCycle);
                    setAssignModalOpen(true);
                  }}
                  className="studio-btn-secondary"
                >
                  <UserPlus className="w-3.5 h-3.5 text-[var(--accent)]" />
                  关联已有工单
                </button>
              )}
              {canWrite && cycles.length >= 2 && (
                <button
                  type="button"
                  onClick={() => openRolloverFor(activeCycle)}
                  className="studio-btn-primary"
                >
                  <ArrowRightLeft className="w-3.5 h-3.5" />
                  结转未完成项
                </button>
              )}
              <button
                type="button"
                onClick={() => setSidebarOpen((v) => !v)}
                className="studio-btn-secondary"
              >
                {sidebarOpen ? (
                  <PanelRightClose className="w-3.5 h-3.5" />
                ) : (
                  <PanelRightOpen className="w-3.5 h-3.5" />
                )}
                属性侧栏
              </button>
            </>
          ) : canWrite ? (
            <button type="button" onClick={openCreateModal} className="studio-btn-primary">
              <Plus className="w-3.5 h-3.5" />
              新建迭代周期
            </button>
          ) : null
        }
      />

      {!activeCycle ? (
        <div className="flex-1 min-h-0 flex flex-col">
          {/* Status Filter Tabs */}
          <div className="px-6 py-3 border-b border-[var(--line)] bg-[var(--sidebar-bg)] flex items-center gap-1.5 flex-wrap text-[12px]">
            {[
              { id: "all" as const, label: "全部周期", count: cycles.length },
              {
                id: "active" as const,
                label: "进行中",
                count: cycles.filter((c) => c.status === "active").length,
              },
              {
                id: "draft" as const,
                label: "规划中",
                count: cycles.filter((c) => c.status === "draft").length,
              },
              {
                id: "completed" as const,
                label: "已结束",
                count: cycles.filter((c) => c.status === "completed").length,
              },
            ].map((t) => (
              <button
                key={t.id}
                type="button"
                onClick={() => setStatusFilter(t.id)}
                className={`px-3 py-1 rounded-lg border transition ${
                  statusFilter === t.id
                    ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--accent)] font-semibold"
                    : "border-[var(--line)] bg-[var(--panel)] text-[var(--muted)] hover:text-[var(--text)]"
                }`}
              >
                {t.label} ({t.count})
              </button>
            ))}
          </div>

          <div className="flex-1 overflow-y-auto p-6 space-y-6">
            {cycles.length === 0 ? (
              <EmptyState
                icon={<CalendarRange className="w-5 h-5" />}
                title="暂无冲刺迭代周期"
                description="创建 Sprint 周期并纳入工作项后，自动生成工时燃尽曲线与结转流转。"
                action={
                  <button type="button" onClick={openCreateModal} className="studio-btn-primary">
                    <Plus className="w-3.5 h-3.5" />
                    新建首个迭代周期
                  </button>
                }
              />
            ) : (
              <>
                {/* Active Cycle Spotlight Banner */}
                {spotlightCycle && (statusFilter === "all" || statusFilter === "active") && (
                  <section className="rounded-2xl border border-[var(--accent)]/35 bg-[var(--panel)] p-5 grid grid-cols-1 lg:grid-cols-12 gap-5 items-center shadow-xs">
                    <div className="lg:col-span-7 space-y-3.5">
                      <div className="flex items-center gap-2 flex-wrap">
                        <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full bg-emerald-500/15 text-emerald-700 dark:text-emerald-300 text-[11px] font-semibold">
                          <Flame className="w-3.5 h-3.5" />
                          当前冲刺周期
                        </span>
                        <span className="px-2 py-0.5 rounded-full bg-amber-500/12 text-amber-700 dark:text-amber-300 text-[11px] font-medium">
                          剩余 {daysRemaining(spotlightCycle.endDate)} 天
                        </span>
                      </div>

                      <div>
                        <h2 className="text-[18px] font-bold">{spotlightCycle.name}</h2>
                        <p className="text-[12.5px] text-[var(--muted)] mt-0.5">
                          {spotlightCycle.startDate.slice(0, 10)} →{" "}
                          {spotlightCycle.endDate.slice(0, 10)}
                          {spotlightCycle.description ? ` · ${spotlightCycle.description}` : ""}
                        </p>
                      </div>

                      <div className="space-y-1.5">
                        <div className="flex justify-between text-[12px]">
                          <span>
                            交付完成 {spotlightBreakdown.done}/{spotlightBreakdown.total} 项 · 累计{" "}
                            {spotlightBreakdown.totalHours}h
                          </span>
                          <span className="font-mono font-bold text-[var(--accent)]">
                            {spotlightBreakdown.pct}%
                          </span>
                        </div>
                        <StackedProgressBar breakdown={spotlightBreakdown} heightClass="h-2.5" />
                      </div>

                      <div className="flex flex-wrap gap-2 pt-1">
                        <button
                          type="button"
                          onClick={() => setActiveCycleId(spotlightCycle.id)}
                          className="studio-btn-primary"
                        >
                          进入周期工作台
                        </button>
                        {canWrite && (
                          <button
                            type="button"
                            onClick={() => {
                              setAssignTargetCycle(spotlightCycle);
                              setAssignModalOpen(true);
                            }}
                            className="studio-btn-secondary"
                          >
                            <UserPlus className="w-3.5 h-3.5 text-[var(--accent)]" />
                            关联已有工单
                          </button>
                        )}
                        {canWrite && cycles.length >= 2 && (
                          <button
                            type="button"
                            onClick={() => openRolloverFor(spotlightCycle)}
                            className="studio-btn-secondary"
                          >
                            <ArrowRightLeft className="w-3.5 h-3.5" />
                            结转未完成项
                          </button>
                        )}
                      </div>
                    </div>

                    <div className="lg:col-span-5 rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)] p-3">
                      <div className="text-[11.5px] font-semibold text-[var(--muted)] mb-1">
                        实时工时燃尽曲线
                      </div>
                      {renderBurndownChart("h-44")}
                    </div>
                  </section>
                )}

                {/* Cycle Cards Grid */}
                <div className="grid grid-cols-1 md:grid-cols-2 xl:grid-cols-3 gap-4">
                  {filteredCycles.map((c) => {
                    const bd = computeWorkItemBreakdown(
                      workItems.filter((w) => w.cycleId === c.id)
                    );
                    return (
                      <div
                        key={c.id}
                        onClick={() => setActiveCycleId(c.id)}
                        className="group cursor-pointer rounded-xl border border-[var(--line)] bg-[var(--panel)] hover:border-[var(--accent)]/60 p-5 flex flex-col justify-between gap-4 transition"
                      >
                        <div className="space-y-2">
                          <div className="flex items-start justify-between gap-2">
                            <div className="min-w-0">
                              <h3 className="font-semibold text-[14.5px] truncate group-hover:text-[var(--accent)]">
                                {c.name}
                              </h3>
                              <div className="text-[11.5px] font-mono text-[var(--muted)] mt-0.5">
                                {c.startDate.slice(0, 10)} → {c.endDate.slice(0, 10)}
                              </div>
                            </div>
                            <StatusBadge status={c.status} />
                          </div>
                          <p className="text-[12px] text-[var(--muted)] line-clamp-2 min-h-[32px]">
                            {c.description || "Sprint 迭代交付周期"}
                          </p>
                        </div>

                        <div className="space-y-3 pt-2 border-t border-[var(--line)]">
                          <div className="space-y-1.5">
                            <div className="flex justify-between text-[11.5px]">
                              <span className="text-[var(--muted)]">
                                {bd.done}/{bd.total} 项 · 剩 {daysRemaining(c.endDate)} 天
                              </span>
                              <span className="font-mono font-semibold">{bd.pct}%</span>
                            </div>
                            <StackedProgressBar breakdown={bd} />
                          </div>

                          <div className="flex items-center justify-between gap-2">
                            <span className="text-[11.5px] text-[var(--muted)]">
                              总工时 {bd.totalHours}h
                            </span>
                            {canWrite && (
                              <div
                                className="flex items-center gap-1"
                                onClick={(e) => e.stopPropagation()}
                              >
                                <button
                                  type="button"
                                  onClick={() => openEditModal(c)}
                                  title="编辑周期"
                                  className="p-1.5 rounded-lg hover:bg-[var(--surface-subtle)] text-[var(--muted)] hover:text-[var(--text)]"
                                >
                                  <Pencil className="w-3.5 h-3.5" />
                                </button>
                                <button
                                  type="button"
                                  onClick={() => handleDeleteCycle(c)}
                                  title="删除周期"
                                  className="p-1.5 rounded-lg hover:bg-rose-500/10 text-[var(--muted)] hover:text-rose-600"
                                >
                                  <Trash2 className="w-3.5 h-3.5" />
                                </button>
                              </div>
                            )}
                          </div>
                        </div>
                      </div>
                    );
                  })}
                </div>

                {/* Engineering Flow & DORA Metrics */}
                {metricsData && (
                  <section className="rounded-2xl border border-[var(--line)] bg-[var(--panel)] p-5 space-y-4">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="font-semibold text-[14px] flex items-center gap-2">
                        <Activity className="w-4 h-4 text-[var(--accent)]" />
                        工程效能与交付健康度 (SDLC Metrics)
                      </div>
                      <span className="text-[11.5px] text-[var(--muted)]">
                        基于真实工单、代码联动、CI 报告与发布单实时统计
                      </span>
                    </div>

                    <div className="grid grid-cols-2 md:grid-cols-5 gap-3">
                      <div className="p-3 rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)]/60">
                        <div className="text-[11px] text-[var(--muted)]">平均交付周期 Lead Time</div>
                        <div className="text-lg font-bold mt-1 tabular-nums">
                          {metricsData.avgLeadTimeHours}h
                        </div>
                      </div>
                      <div className="p-3 rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)]/60">
                        <div className="text-[11px] text-[var(--muted)]">累计正式发布</div>
                        <div className="text-lg font-bold mt-1 tabular-nums">
                          {metricsData.releasedCount} 次
                        </div>
                      </div>
                      <div className="p-3 rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)]/60">
                        <div className="text-[11px] text-[var(--muted)]">CI 构建通过率</div>
                        <div className="text-lg font-bold mt-1 tabular-nums">
                          {metricsData.ciPassRate !== null ? `${metricsData.ciPassRate}%` : "暂无"}
                        </div>
                        {metricsData.avgCoveragePct !== null && (
                          <div className="text-[10.5px] text-[var(--muted)]">
                            均覆盖率 {metricsData.avgCoveragePct}%
                          </div>
                        )}
                      </div>
                      <div className="p-3 rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)]/60">
                        <div className="text-[11px] text-[var(--muted)]">线上缺陷逃逸率</div>
                        <div
                          className={`text-lg font-bold mt-1 tabular-nums ${
                            metricsData.defectEscapeRate > 20
                              ? "text-rose-600 dark:text-rose-400"
                              : "text-emerald-600 dark:text-emerald-400"
                          }`}
                        >
                          {metricsData.defectEscapeRate}%
                        </div>
                        <div className="text-[10.5px] text-[var(--muted)]">
                          线上告警 Bug {metricsData.opsAlertBugs}/{metricsData.totalBugs}
                        </div>
                      </div>
                      <div className="p-3 rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)]/60">
                        <div className="text-[11px] text-[var(--muted)]">代码/PR 联动次数</div>
                        <div className="text-lg font-bold mt-1 tabular-nums">
                          {metricsData.gitLinkCount}
                        </div>
                      </div>
                    </div>

                    <div className="h-44 w-full">
                      <ResponsiveContainer width="100%" height="100%">
                        <BarChart data={metricsData.weeklyTrend}>
                          <CartesianGrid strokeDasharray="3 3" strokeOpacity={0.2} />
                          <XAxis dataKey="week" tick={{ fontSize: 10.5 }} />
                          <YAxis tick={{ fontSize: 10.5 }} width={30} allowDecimals={false} />
                          <Tooltip />
                          <Legend wrapperStyle={{ fontSize: 11 }} />
                          <Bar dataKey="created" name="新增工单" fill="#94a3b8" radius={[4, 4, 0, 0]} />
                          <Bar dataKey="completed" name="交付完成" fill="#1f7a4c" radius={[4, 4, 0, 0]} />
                        </BarChart>
                      </ResponsiveContainer>
                    </div>
                  </section>
                )}
              </>
            )}
          </div>
        </div>
      ) : (
        /* Plane Cycle Detail Workspace */
        <div className="flex-1 min-h-0 flex">
          <div className="flex-1 min-w-0 overflow-y-auto p-6 space-y-5">
            <ScopedWorkItemsPane
              items={detailItems}
              quickPlaceholder={`在「${activeCycle.name}」周期内速建工作项（输入标题后按回车）...`}
              emptyLabel="此周期暂未包含工作项，可在上方输入框速建或点击「关联已有工单」。"
              removeLabel="移出当前周期"
              onQuickCreate={async (title) => {
                const now = new Date().toISOString();
                await apiClient.upsertWorkItem(projectId, {
                  id: `WI-${Date.now().toString(36).toUpperCase()}`,
                  projectId,
                  cycleId: activeCycle.id,
                  itemType: "story",
                  title,
                  description: "",
                  role: "fullstack",
                  priority: "P1",
                  status: "todo",
                  assignee: "待认领",
                  reporter: "周期速建",
                  estimateHours: 4,
                  dueDate: activeCycle.endDate.slice(0, 10),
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
                await refreshAll();
                notify(`已创建工作项并加入「${activeCycle.name}」`);
              }}
              onOpenItem={(id) => openDrawer({ type: "work_item", id })}
              onRemoveItem={async (wi) => {
                await apiClient.patchWorkItem(
                  projectId,
                  wi.id,
                  { ...wi, cycleId: null },
                  wi.version
                );
                await refreshAll();
              }}
            />

            {/* Sprint Retrospective Panel */}
            <section className="rounded-xl border border-[var(--line)] bg-[var(--panel)] p-5 space-y-4">
              <div className="flex flex-wrap items-center justify-between gap-2 pb-3 border-b border-[var(--line)]">
                <span className="font-semibold text-[13.5px] flex items-center gap-2">
                  <Sparkles className="w-4 h-4 text-[var(--accent)]" />
                  迭代复盘 (Retrospective)
                </span>
                {canWrite && (
                  <button
                    type="button"
                    onClick={async () => {
                      await apiClient.upsertCycleRetro(projectId, activeCycle.id, {
                        wentWell: retroWell,
                        toImprove: retroImprove,
                        actionItems: retroActions,
                        summary: retroSummary,
                      });
                      await qc.invalidateQueries({
                        queryKey: ["cycleRetro", projectId, activeCycle.id],
                      });
                      notify("迭代复盘已保存", "success");
                    }}
                    className="studio-btn-primary !h-7 !text-[12px]"
                  >
                    <CheckCircle2 className="w-3.5 h-3.5" />
                    保存复盘
                  </button>
                )}
              </div>

              <div className="grid grid-cols-1 md:grid-cols-3 gap-4 text-[12px]">
                {/* Went Well */}
                <div className="space-y-2 p-3 rounded-xl bg-emerald-500/5 border border-emerald-500/20">
                  <div className="font-semibold text-emerald-700 dark:text-emerald-300">
                    做得好的 ({retroWell.length})
                  </div>
                  <div className="space-y-1.5">
                    {retroWell.map((it, idx) => (
                      <div
                        key={idx}
                        className="px-2.5 py-1.5 rounded-lg bg-[var(--panel)] border border-[var(--line)] flex items-center justify-between gap-2"
                      >
                        <span>{it}</span>
                        {canWrite && (
                          <button
                            type="button"
                            onClick={() => setRetroWell((p) => p.filter((_, i) => i !== idx))}
                            className="text-[var(--muted)] hover:text-rose-600"
                          >
                            ×
                          </button>
                        )}
                      </div>
                    ))}
                  </div>
                  {canWrite && (
                    <form
                      onSubmit={(e) => {
                        e.preventDefault();
                        if (!wellInput.trim()) return;
                        setRetroWell((p) => [...p, wellInput.trim()]);
                        setWellInput("");
                      }}
                      className="flex gap-1"
                    >
                      <input
                        value={wellInput}
                        onChange={(e) => setWellInput(e.target.value)}
                        placeholder="+ 添加亮点..."
                        className="studio-input flex-1 !h-7 !text-[11.5px]"
                      />
                      <button type="submit" className="studio-btn-secondary !h-7 !px-2">
                        加
                      </button>
                    </form>
                  )}
                </div>

                {/* To Improve */}
                <div className="space-y-2 p-3 rounded-xl bg-amber-500/5 border border-amber-500/20">
                  <div className="font-semibold text-amber-700 dark:text-amber-300">
                    待改进项 ({retroImprove.length})
                  </div>
                  <div className="space-y-1.5">
                    {retroImprove.map((it, idx) => (
                      <div
                        key={idx}
                        className="px-2.5 py-1.5 rounded-lg bg-[var(--panel)] border border-[var(--line)] flex items-center justify-between gap-2"
                      >
                        <span>{it}</span>
                        {canWrite && (
                          <button
                            type="button"
                            onClick={() => setRetroImprove((p) => p.filter((_, i) => i !== idx))}
                            className="text-[var(--muted)] hover:text-rose-600"
                          >
                            ×
                          </button>
                        )}
                      </div>
                    ))}
                  </div>
                  {canWrite && (
                    <form
                      onSubmit={(e) => {
                        e.preventDefault();
                        if (!improveInput.trim()) return;
                        setRetroImprove((p) => [...p, improveInput.trim()]);
                        setImproveInput("");
                      }}
                      className="flex gap-1"
                    >
                      <input
                        value={improveInput}
                        onChange={(e) => setImproveInput(e.target.value)}
                        placeholder="+ 添加痛点..."
                        className="studio-input flex-1 !h-7 !text-[11.5px]"
                      />
                      <button type="submit" className="studio-btn-secondary !h-7 !px-2">
                        加
                      </button>
                    </form>
                  )}
                </div>

                {/* Action Items (Convertible to WorkItem!) */}
                <div className="space-y-2 p-3 rounded-xl bg-sky-500/5 border border-sky-500/20">
                  <div className="font-semibold text-sky-700 dark:text-sky-300">
                    改进行动项 ({retroActions.length})
                  </div>
                  <div className="space-y-1.5">
                    {retroActions.map((act, idx) => (
                      <div
                        key={act.id}
                        className="px-2.5 py-1.5 rounded-lg bg-[var(--panel)] border border-[var(--line)] space-y-1"
                      >
                        <div className="flex items-center justify-between gap-2">
                          <span>{act.text}</span>
                          {canWrite && (
                            <button
                              type="button"
                              onClick={() => setRetroActions((p) => p.filter((_, i) => i !== idx))}
                              className="text-[var(--muted)] hover:text-rose-600"
                            >
                              ×
                            </button>
                          )}
                        </div>
                        <div className="flex items-center justify-between text-[11px]">
                          {act.linkedWorkItemId ? (
                            <button
                              type="button"
                              onClick={() =>
                                openDrawer({ type: "work_item", id: act.linkedWorkItemId! })
                              }
                              className="font-mono text-[var(--accent)] hover:underline"
                            >
                              已转工单 {act.linkedWorkItemId}
                            </button>
                          ) : canWrite ? (
                            <button
                              type="button"
                              onClick={async () => {
                                const now = new Date().toISOString();
                                const created = await apiClient.upsertWorkItem(projectId, {
                                  id: `WI-RETRO-${Date.now().toString(36).toUpperCase().slice(-4)}`,
                                  projectId,
                                  itemType: "task",
                                  title: `[复盘改进] ${act.text}`,
                                  description: `来源于迭代周期「${activeCycle.name}」复盘行动项`,
                                  role: "fullstack",
                                  priority: "P1",
                                  status: "todo",
                                  assignee: "待认领",
                                  reporter: "迭代复盘",
                                  estimateHours: 2,
                                  labels: ["retro-action"],
                                  linkedBlockIds: [],
                                  linkedScreenIds: [],
                                  stale: false,
                                  checklist: [],
                                  reproSteps: "",
                                  version: 1,
                                  createdAt: now,
                                  updatedAt: now,
                                });
                                const nextActions = retroActions.map((x, i) =>
                                  i === idx ? { ...x, linkedWorkItemId: created.workItem.id } : x
                                );
                                setRetroActions(nextActions);
                                await apiClient.upsertCycleRetro(projectId, activeCycle.id, {
                                  wentWell: retroWell,
                                  toImprove: retroImprove,
                                  actionItems: nextActions,
                                  summary: retroSummary,
                                });
                                await refreshAll();
                                notify(`已转为改进工单 ${created.workItem.id}`, "success");
                              }}
                              className="text-[var(--accent)] hover:underline"
                            >
                              一键转为正式任务 →
                            </button>
                          ) : null}
                        </div>
                      </div>
                    ))}
                  </div>
                  {canWrite && (
                    <form
                      onSubmit={(e) => {
                        e.preventDefault();
                        if (!actionInput.trim()) return;
                        setRetroActions((p) => [
                          ...p,
                          { id: `act-${Date.now().toString(36)}`, text: actionInput.trim() },
                        ]);
                        setActionInput("");
                      }}
                      className="flex gap-1"
                    >
                      <input
                        value={actionInput}
                        onChange={(e) => setActionInput(e.target.value)}
                        placeholder="+ 添加改进行动..."
                        className="studio-input flex-1 !h-7 !text-[11.5px]"
                      />
                      <button type="submit" className="studio-btn-secondary !h-7 !px-2">
                        加
                      </button>
                    </form>
                  )}
                </div>
              </div>

              <div>
                <label className="block text-[11.5px] text-[var(--muted)] mb-1">
                  周期总结备注
                </label>
                <textarea
                  rows={2}
                  disabled={!canWrite}
                  value={retroSummary}
                  onChange={(e) => setRetroSummary(e.target.value)}
                  placeholder="总结本迭代交付偏差、需求变更原因或跨团队协作经验..."
                  className="studio-textarea !text-[12px]"
                />
              </div>
            </section>
          </div>

          {sidebarOpen && (
            <aside className="w-[340px] shrink-0 border-l border-[var(--line)] bg-[var(--panel)] overflow-y-auto p-5 space-y-5">
              <div className="space-y-3 pb-4 border-b border-[var(--line)]">
                <div className="flex items-center justify-between">
                  <span className="font-semibold text-[13px]">周期属性</span>
                  {canWrite && (
                    <div className="flex items-center gap-1">
                      <button
                        type="button"
                        onClick={() => openEditModal(activeCycle)}
                        className="studio-btn-ghost !h-7 !px-2 text-[11.5px]"
                      >
                        <Pencil className="w-3 h-3" />
                        编辑
                      </button>
                      <button
                        type="button"
                        onClick={() => handleDeleteCycle(activeCycle)}
                        className="studio-btn-ghost !h-7 !px-2 text-rose-600 text-[11.5px]"
                      >
                        <Trash2 className="w-3 h-3" />
                      </button>
                    </div>
                  )}
                </div>

                <div>
                  <label className="block text-[11px] font-medium text-[var(--muted)] mb-1">
                    周期状态
                  </label>
                  <select
                    disabled={!canWrite}
                    value={activeCycle.status}
                    onChange={async (e) => {
                      await apiClient.upsertCycle(projectId, {
                        ...activeCycle,
                        status: e.target.value as Cycle["status"],
                      });
                      await refreshAll();
                    }}
                    className="studio-select w-full !h-8 !text-[12px] disabled:opacity-60"
                  >
                    <option value="draft">规划中 (Draft)</option>
                    <option value="active">进行中 (Active)</option>
                    <option value="completed">已完成 (Completed)</option>
                  </select>
                </div>

                <div className="grid grid-cols-2 gap-2 text-[12px]">
                  <div>
                    <span className="block text-[11px] text-[var(--muted)]">时间跨度</span>
                    <span className="font-mono text-[11px]">
                      {activeCycle.startDate.slice(0, 10)} ~ {activeCycle.endDate.slice(0, 10)}
                    </span>
                  </div>
                  <div>
                    <span className="block text-[11px] text-[var(--muted)]">总预估工时</span>
                    <span className="font-mono font-semibold">{detailBreakdown.totalHours}h</span>
                  </div>
                </div>
              </div>

              <div className="space-y-2 pb-4 border-b border-[var(--line)]">
                <div className="text-[12px] font-semibold">工时燃尽曲线</div>
                {renderBurndownChart("h-44")}
              </div>

              <BreakdownStatsPanel breakdown={detailBreakdown} />

              <div className="pt-4 border-t border-[var(--line)]">
                <CommentsPanel
                  projectId={projectId}
                  entityType="cycle"
                  entityId={activeCycle.id}
                />
              </div>
            </aside>
          )}
        </div>
      )}

      {/* Create / Edit Cycle Modal */}
      <ModalShell
        open={modalOpen}
        onClose={() => setModalOpen(false)}
        title={editingCycle ? `编辑周期：${editingCycle.name}` : "新建迭代周期"}
      >
        <form
          onSubmit={async (e) => {
            e.preventDefault();
            if (!formName.trim()) return;
            const now = new Date().toISOString();
            const res = await apiClient.upsertCycle(projectId, {
              id: editingCycle?.id || `CYC-${Date.now().toString(36).toUpperCase()}`,
              projectId,
              name: formName.trim(),
              description: formDesc.trim() || "Sprint 迭代周期",
              status: formStatus,
              startDate,
              endDate,
              version: editingCycle?.version ?? 1,
              createdAt: editingCycle?.createdAt ?? now,
              updatedAt: now,
            });
            setModalOpen(false);
            if (!editingCycle) setActiveCycleId(res.cycle.id);
            await refreshAll();
            notify(editingCycle ? "周期已更新" : "迭代周期已创建");
          }}
          className="space-y-3.5"
        >
          <div>
            <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">
              周期名称 *
            </label>
            <input
              autoFocus
              required
              value={formName}
              onChange={(e) => setFormName(e.target.value)}
              placeholder="例如：Sprint 14 · 灰度上线"
              className="studio-input w-full"
            />
          </div>
          <div>
            <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">
              周期目标描述
            </label>
            <textarea
              rows={2}
              value={formDesc}
              onChange={(e) => setFormDesc(e.target.value)}
              placeholder="描述本冲刺的核心交付里程碑..."
              className="studio-textarea"
            />
          </div>
          <div>
            <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">
              周期状态
            </label>
            <select
              value={formStatus}
              onChange={(e) => setFormStatus(e.target.value as Cycle["status"])}
              className="studio-select w-full"
            >
              <option value="draft">规划中 (Draft)</option>
              <option value="active">进行中 (Active)</option>
              <option value="completed">已完成 (Completed)</option>
            </select>
          </div>
          <div className="grid grid-cols-2 gap-3">
            <div>
              <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">
                开始日期
              </label>
              <input
                type="date"
                value={startDate}
                onChange={(e) => setStartDate(e.target.value)}
                className="studio-input w-full"
              />
            </div>
            <div>
              <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">
                结束日期
              </label>
              <input
                type="date"
                value={endDate}
                onChange={(e) => setEndDate(e.target.value)}
                className="studio-input w-full"
              />
            </div>
          </div>
          <div className="flex justify-end gap-2 pt-2">
            <button
              type="button"
              onClick={() => setModalOpen(false)}
              className="studio-btn-secondary"
            >
              取消
            </button>
            <button type="submit" className="studio-btn-primary">
              {editingCycle ? "保存修改" : "创建周期"}
            </button>
          </div>
        </form>
      </ModalShell>

      <AssignWorkItemsModal
        open={assignModalOpen}
        onClose={() => setAssignModalOpen(false)}
        title={`关联工作项至「${assignTargetCycle?.name ?? ""}」`}
        items={workItems.filter((w) => w.cycleId !== assignTargetCycle?.id)}
        onAssign={async (wi) => {
          if (!assignTargetCycle) return;
          await apiClient.patchWorkItem(
            projectId,
            wi.id,
            { ...wi, cycleId: assignTargetCycle.id },
            wi.version
          );
          await refreshAll();
        }}
      />

      {/* Rollover Modal */}
      <ModalShell
        open={rolloverOpen}
        onClose={() => setRolloverOpen(false)}
        title={`结转未完成项 (${rolloverSource?.name ?? ""})`}
        maxWidth="max-w-md"
      >
        <div className="space-y-3.5 text-[12.5px]">
          <p className="text-[var(--muted)]">
            将当前周期内尚未完成（非 done / closed 状态）的工作项批量结转到目标周期，并将本周期标记为已完成。
          </p>
          <div>
            <label className="block font-medium text-[var(--muted)] mb-1">目标承接周期</label>
            <select
              value={targetCycleId}
              onChange={(e) => setTargetCycleId(e.target.value)}
              className="studio-select w-full"
            >
              {cycles
                .filter((c) => c.id !== rolloverSource?.id)
                .map((c) => (
                  <option key={c.id} value={c.id}>
                    {c.name}
                  </option>
                ))}
            </select>
          </div>
          <div className="flex justify-end gap-2 pt-2">
            <button
              type="button"
              onClick={() => setRolloverOpen(false)}
              className="studio-btn-secondary"
            >
              取消
            </button>
            <button
              type="button"
              disabled={!rolloverSource || !targetCycleId}
              onClick={async () => {
                if (!rolloverSource || !targetCycleId) return;
                const res = await apiClient.rolloverCycle(
                  projectId,
                  rolloverSource.id,
                  targetCycleId
                );
                setRolloverOpen(false);
                if (activeCycleId === rolloverSource.id) {
                  setActiveCycleId(targetCycleId);
                }
                await refreshAll();
                notify(`已结转 ${res.moved} 个未完成工作项至目标周期`);
              }}
              className="studio-btn-primary"
            >
              确认执行结转
            </button>
          </div>
        </div>
      </ModalShell>
    </div>
  );
}
