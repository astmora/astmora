import { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { AlertCircle, Check, Copy, FileText, Inbox, Plus, Search, XCircle } from "lucide-react";
import { CommentsPanel } from "@/components/CommentsPanel";
import { MarkdownView } from "@/components/MarkdownView";
import { EmptyState, ModalShell, PageHeader, PriorityBadge, StatusBadge } from "@/components/ui";
import { apiClient } from "@/lib/apiClient";
import { formatShortTime } from "@/lib/studioHelpers";
import { notifyToast } from "@/stores/feedbackStore";
import { useWorkbenchStore } from "@/stores/workbenchStore";

const SOURCE_LABELS: Record<string, string> = {
  human: "人工提出",
  agent: "AI Agent",
  meeting: "评审会议",
  webhook: "Webhook",
  ops_alert: "线上告警",
};

export function IntakeView() {
  const qc = useQueryClient();
  const projectId = useWorkbenchStore((s) => s.selectedProjectId);
  const embedMode = useWorkbenchStore((s) => s.embedMode);
  const canWrite = useWorkbenchStore((s) => s.canWrite);
  const openDrawer = useWorkbenchStore((s) => s.openDrawer);
  const setActiveSection = useWorkbenchStore((s) => s.setActiveSection);
  const openProjectSettings = useWorkbenchStore((s) => s.openProjectSettings);

  const [statusFilter, setStatusFilter] = useState("pending");
  const [searchQ, setSearchQ] = useState("");
  const [selectedId, setSelectedId] = useState("");
  const [createOpen, setCreateOpen] = useState(false);
  const [title, setTitle] = useState("");
  const [description, setDescription] = useState("");
  const [priority, setPriority] = useState("P1");
  const [source, setSource] = useState<"human" | "agent" | "webhook" | "meeting">("human");

  const [triageType, setTriageType] = useState<"story" | "bug" | "task">("story");
  const [triageEpicId, setTriageEpicId] = useState("");
  const [triageCycleId, setTriageCycleId] = useState("");
  const [triageModuleId, setTriageModuleId] = useState("");

  const { data: intakeData } = useQuery({
    queryKey: ["intake", projectId],
    queryFn: () => apiClient.listIntake(projectId),
    enabled: Boolean(projectId),
  });

  const { data: workspace } = useQuery({
    queryKey: ["workspace", projectId],
    queryFn: () => apiClient.getWorkspace(projectId),
    enabled: Boolean(projectId),
  });

  const { data: workItemsData } = useQuery({
    queryKey: ["workItems", projectId],
    queryFn: () => apiClient.listWorkItems(projectId),
    enabled: Boolean(projectId),
  });

  const { data: cyclesData } = useQuery({
    queryKey: ["cycles", projectId],
    queryFn: () => apiClient.listCycles(projectId),
    enabled: Boolean(projectId),
  });

  const { data: modulesData } = useQuery({
    queryKey: ["modules", projectId],
    queryFn: () => apiClient.listModules(projectId),
    enabled: Boolean(projectId),
  });

  const allItems = intakeData?.intake ?? [];
  const filtered = useMemo(() => {
    const q = searchQ.trim().toLowerCase();
    return allItems.filter((item) => {
      if (statusFilter !== "all" && item.status !== statusFilter) return false;
      if (q && !item.title.toLowerCase().includes(q) && !item.description.toLowerCase().includes(q)) {
        return false;
      }
      return true;
    });
  }, [allItems, statusFilter, searchQ]);

  const activeItem = filtered.find((i) => i.id === selectedId) ?? filtered[0] ?? null;

  // Compute potential similar existing WorkItems for Plane-style duplicate hints
  const similarWorkItems = useMemo(() => {
    if (!activeItem) return [];
    const words = activeItem.title
      .replace(/[^\u4e00-\u9fa5a-zA-Z0-9\s]/g, " ")
      .split(/\s+/)
      .filter((w) => w.length >= 2);
    const wis = workItemsData?.workItems ?? [];
    return wis
      .map((w) => {
        let score = 0;
        for (const kw of words) {
          if (w.title.includes(kw)) score += 2;
        }
        // also check 2-char Chinese n-grams from title
        const titleChars = activeItem.title.replace(/\s+/g, "");
        for (let i = 0; i < titleChars.length - 1; i++) {
          const gram = titleChars.slice(i, i + 2);
          if (w.title.includes(gram)) score += 1;
        }
        return { item: w, score };
      })
      .filter((x) => x.score >= 2)
      .sort((a, b) => b.score - a.score)
      .slice(0, 3);
  }, [activeItem, workItemsData?.workItems]);

  if (!projectId) {
    return (
      <EmptyState
        icon={<Inbox className="w-5 h-5" />}
        title="未选择项目"
        description="请在左侧边栏选择一个项目后进入需求收件箱分拣台。"
      />
    );
  }

  const epics = workspace?.epics ?? [];
  const cycles = cyclesData?.cycles ?? [];
  const modules = modulesData?.modules ?? [];

  const submitIntake = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!title.trim()) return;
    try {
      const now = new Date().toISOString();
      const res = await apiClient.upsertIntake(projectId, {
        id: `INT-${Date.now().toString(36).toUpperCase()}`,
        projectId,
        title: title.trim(),
        description: description.trim(),
        source,
        status: "pending",
        priority,
        reporter: "当前成员",
        version: 1,
        createdAt: now,
        updatedAt: now,
      });
      setTitle("");
      setDescription("");
      setStatusFilter("pending");
      setSelectedId(res.intake.id);
      setCreateOpen(false);
      await qc.invalidateQueries({ queryKey: ["intake", projectId] });
      notifyToast("已提交需求线索至收件箱", "success");
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "提交线索失败", "error");
    }
  };

  const convertIntakeToPrd = async (item: (typeof allItems)[number]) => {
    const targetEid = triageEpicId || epics[0]?.id;
    if (!targetEid) {
      notifyToast("当前项目尚无迭代，请先在 PRD 中创建迭代", "warning");
      return;
    }
    try {
      const bid = `PRD-${Date.now().toString(36).toUpperCase()}`;
      await apiClient.upsertPrdBlock(projectId, targetEid, {
        id: bid,
        projectId,
        epicId: targetEid,
        kind: "feature",
        title: item.title,
        content:
          item.description?.trim() ||
          `### 来源线索 (${item.id})\n由需求收件箱转化，请补充详细规则与验收清单。\n\n- [ ] 核心交互与主流程验证`,
        priority: item.priority || "P1",
        screenIds: item.linkedScreenId ? [item.linkedScreenId] : [],
        status: "draft",
        checked: false,
        version: 1,
      });
      await apiClient.upsertIntake(projectId, { ...item, status: "accepted" });
      await qc.invalidateQueries({ queryKey: ["intake", projectId] });
      await qc.invalidateQueries({ queryKey: ["workspace", projectId] });
      notifyToast(`已沉淀为 PRD 规格块 ${bid}`, "success");
      setActiveSection("prd");
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "转化为 PRD 失败", "error");
    }
  };

  const triage = async (iid: string, decision: "accept" | "decline" | "duplicate") => {
    try {
      const res = await apiClient.triageIntake(projectId, iid, {
        decision,
        itemType: decision === "accept" ? triageType : undefined,
        epicId: triageEpicId || epics[0]?.id,
        cycleId: triageCycleId || undefined,
        moduleId: triageModuleId || undefined,
      });
      await qc.invalidateQueries({ queryKey: ["intake", projectId] });
      await qc.invalidateQueries({ queryKey: ["workItems", projectId] });
      if (res.workItem) {
        notifyToast(`已采纳并创建工单 ${res.workItem.id}`, "success");
        openDrawer({ type: "work_item", id: res.workItem.id });
      } else {
        notifyToast(decision === "duplicate" ? "已标记为重复线索" : "已拒绝关闭该线索", "info");
      }
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "分拣操作失败", "error");
    }
  };

  return (
    <div className="h-full flex flex-col">
      <PageHeader
        icon={<Inbox className="w-4 h-4" />}
        title="需求收件箱"
        count={allItems.filter((i) => i.status === "pending").length}
        subtitle="排队审阅需求与缺陷线索、自动查重并一键转入研发任务"
        tabs={
          <div className="inline-flex rounded-lg border border-[var(--line)] bg-[var(--surface-subtle)] p-0.5 text-[12px]">
            {[
              { id: "pending", label: "待分拣" },
              { id: "all", label: "全部" },
              { id: "accepted", label: "已采纳" },
              { id: "declined", label: "已拒绝" },
            ].map((t) => (
              <button
                key={t.id}
                type="button"
                onClick={() => setStatusFilter(t.id)}
                className={`px-2.5 py-1 rounded-md transition ${
                  statusFilter === t.id
                    ? "bg-[var(--panel)] text-[var(--text)] font-medium shadow-xs"
                    : "text-[var(--muted)] hover:text-[var(--text)]"
                }`}
              >
                {t.label}
              </button>
            ))}
          </div>
        }
        actions={
          <>
            <button
              type="button"
              onClick={() => openProjectSettings("pipelines")}
              className="studio-btn-secondary"
            >
              配置告警回流 Webhook
            </button>
            <button
              type="button"
              onClick={() => setActiveSection("work-items")}
              className="studio-btn-secondary"
            >
              进入正式任务池
            </button>
            {canWrite && (
              <button type="button" onClick={() => setCreateOpen(true)} className="studio-btn-primary">
                <Plus className="w-3.5 h-3.5" />
                提交需求线索
              </button>
            )}
          </>
        }
      />

      <div className="flex-1 min-h-0 flex">
        {/* Left Triage Queue */}
        <aside
          className={`${
            embedMode ? "w-[220px]" : "w-[260px] lg:w-[340px]"
          } shrink-0 border-r border-[var(--line)] bg-[var(--sidebar-bg)] flex flex-col`}
        >
          <div className="p-3 border-b border-[var(--line)]">
            <div className="relative">
              <Search className="w-3.5 h-3.5 text-[var(--muted)] absolute left-2.5 top-2.5" />
              <input
                value={searchQ}
                onChange={(e) => setSearchQ(e.target.value)}
                placeholder="筛选需求标题或描述..."
                className="studio-input w-full !h-8 pl-8 !text-[12px]"
              />
            </div>
          </div>

          <div className="flex-1 overflow-y-auto divide-y divide-[var(--line)]">
            {filtered.length === 0 ? (
              <div className="p-8 text-center text-[12px] text-[var(--muted)]">
                该分类下暂无线索
              </div>
            ) : (
              filtered.map((item) => {
                const active = item.id === activeItem?.id;
                return (
                  <button
                    key={item.id}
                    type="button"
                    onClick={() => setSelectedId(item.id)}
                    className={`w-full text-left p-4 transition border-l-2 ${
                      active
                        ? "bg-[var(--panel)] border-l-[var(--accent)]"
                        : "border-l-transparent hover:bg-black/5"
                    }`}
                  >
                    <div className="flex items-center justify-between gap-2 mb-1">
                      <span className="font-mono text-[11px] text-[var(--muted)]">{item.id}</span>
                      <StatusBadge status={item.status} />
                    </div>
                    <div className="font-semibold text-[13px] text-[var(--text)] line-clamp-2">
                      {item.title}
                    </div>
                    <div className="flex items-center gap-2 mt-2 text-[11px] text-[var(--muted)] flex-wrap">
                      <PriorityBadge priority={item.priority} />
                      <span
                        className={
                          item.source === "ops_alert"
                            ? "text-rose-600 dark:text-rose-400 font-medium"
                            : ""
                        }
                      >
                        {SOURCE_LABELS[item.source] ?? item.source}
                      </span>
                      {(item.occurrenceCount ?? 1) > 1 && (
                        <span className="px-1.5 py-0.2 rounded bg-rose-500/12 text-rose-700 dark:text-rose-300 font-mono font-semibold">
                          ×{item.occurrenceCount}
                        </span>
                      )}
                      <span>· {item.reporter}</span>
                    </div>
                  </button>
                );
              })
            )}
          </div>
        </aside>

        {/* Right Detail & Triage Action Canvas */}
        <div className="flex-1 min-w-0 overflow-y-auto bg-[var(--canvas-bg)] p-6">
          {!activeItem ? (
            <EmptyState
              icon={<Inbox className="w-5 h-5" />}
              title="选择左侧线索进行审阅分拣"
              description="选中任意待分拣线索可查看自动查重提示、直接指派周期与模块并转化正式工作项。"
              action={
                <button
                  type="button"
                  onClick={() => setCreateOpen(true)}
                  className="studio-btn-primary"
                >
                  <Plus className="w-3.5 h-3.5" />
                  提交第一条需求线索
                </button>
              }
            />
          ) : (
            <div className="space-y-6">
              <div className="flex flex-wrap items-start justify-between gap-4 pb-4 border-b border-[var(--line)]">
                <div className="space-y-1.5">
                  <div className="flex items-center gap-2">
                    <span className="font-mono text-[12px] text-[var(--muted)]">{activeItem.id}</span>
                    <StatusBadge status={activeItem.status} />
                    <PriorityBadge priority={activeItem.priority} />
                    <span className="px-2 py-0.5 rounded-md bg-[var(--surface-subtle)] border border-[var(--line)] text-[11px]">
                      来源：{SOURCE_LABELS[activeItem.source] ?? activeItem.source}
                    </span>
                  </div>
                  <h2 className="text-[18px] font-bold text-[var(--text)]">{activeItem.title}</h2>
                  <div className="text-[12px] text-[var(--muted)]">
                    提出人：{activeItem.reporter} · 提交于 {formatShortTime(activeItem.createdAt)}
                  </div>
                </div>

                {activeItem.linkedWorkItemId && (
                  <button
                    type="button"
                    onClick={() =>
                      openDrawer({ type: "work_item", id: activeItem.linkedWorkItemId! })
                    }
                    className="studio-btn-primary"
                  >
                    打开已转化工单 {activeItem.linkedWorkItemId}
                  </button>
                )}
              </div>

              <div className="p-4 rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)]/50">
                <MarkdownView content={activeItem.description || "暂无详细描述"} />
              </div>

              {/* Automatic Duplicate Detector */}
              {similarWorkItems.length > 0 && (
                <div className="p-4 rounded-xl border border-amber-500/30 bg-amber-500/5 space-y-2">
                  <div className="text-[12.5px] font-semibold text-amber-800 dark:text-amber-300 flex items-center gap-1.5">
                    <AlertCircle className="w-4 h-4" />
                    相似工单自动查重提示 ({similarWorkItems.length})
                  </div>
                  <div className="space-y-1.5">
                    {similarWorkItems.map(({ item: wi }) => (
                      <button
                        key={wi.id}
                        type="button"
                        onClick={() => openDrawer({ type: "work_item", id: wi.id })}
                        className="w-full text-left px-3 py-2 rounded-lg bg-[var(--panel)] border border-[var(--line)] hover:border-[var(--accent)] flex items-center justify-between text-[12px]"
                      >
                        <span className="truncate font-medium">
                          <span className="font-mono text-[var(--muted)] mr-2">{wi.id}</span>
                          {wi.title}
                        </span>
                        <StatusBadge
                          status={wi.status}
                          context={wi.itemType === "bug" ? "bug" : "default"}
                        />
                      </button>
                    ))}
                  </div>
                </div>
              )}

              {/* Triage Control Bar */}
              {canWrite && activeItem.status === "pending" && (
                <div className="p-5 rounded-xl border border-[var(--line)] bg-[var(--panel)] space-y-4">
                  <div className="font-semibold text-[13.5px]">分拣转化配置</div>
                  <div className="grid grid-cols-1 md:grid-cols-4 gap-3">
                    <div>
                      <label className="block text-[11.5px] text-[var(--muted)] mb-1">转化类型</label>
                      <select
                        value={triageType}
                        onChange={(e) => setTriageType(e.target.value as typeof triageType)}
                        className="studio-select w-full"
                      >
                        <option value="story">转为 Story 需求</option>
                        <option value="bug">转为 Bug 缺陷</option>
                        <option value="task">转为 Task 任务</option>
                      </select>
                    </div>
                    <div>
                      <label className="block text-[11.5px] text-[var(--muted)] mb-1">关联 Epic</label>
                      <select
                        value={triageEpicId}
                        onChange={(e) => setTriageEpicId(e.target.value)}
                        className="studio-select w-full"
                      >
                        <option value="">默认当前 Epic</option>
                        {epics.map((ep) => (
                          <option key={ep.id} value={ep.id}>
                            {ep.name}
                          </option>
                        ))}
                      </select>
                    </div>
                    <div>
                      <label className="block text-[11.5px] text-[var(--muted)] mb-1">排入 Cycle</label>
                      <select
                        value={triageCycleId}
                        onChange={(e) => setTriageCycleId(e.target.value)}
                        className="studio-select w-full"
                      >
                        <option value="">暂放入 Backlog</option>
                        {cycles.map((c) => (
                          <option key={c.id} value={c.id}>
                            {c.name}
                          </option>
                        ))}
                      </select>
                    </div>
                    <div>
                      <label className="block text-[11.5px] text-[var(--muted)] mb-1">归属 Module</label>
                      <select
                        value={triageModuleId}
                        onChange={(e) => setTriageModuleId(e.target.value)}
                        className="studio-select w-full"
                      >
                        <option value="">不限制模块</option>
                        {modules.map((m) => (
                          <option key={m.id} value={m.id}>
                            {m.name}
                          </option>
                        ))}
                      </select>
                    </div>
                  </div>
                  <div className="flex flex-wrap gap-2 pt-1">
                    <button
                      type="button"
                      onClick={() => triage(activeItem.id, "accept")}
                      className="studio-btn-primary"
                    >
                      <Check className="w-3.5 h-3.5" />
                      采纳并创建正式工单
                    </button>
                    <button
                      type="button"
                      onClick={() => void convertIntakeToPrd(activeItem)}
                      className="studio-btn-secondary !border-[var(--accent)]/40 !text-[var(--accent)]"
                    >
                      <FileText className="w-3.5 h-3.5" />
                      沉淀为 PRD 规格块
                    </button>
                    <button
                      type="button"
                      onClick={() => triage(activeItem.id, "duplicate")}
                      className="studio-btn-secondary"
                    >
                      <Copy className="w-3.5 h-3.5" />
                      标记为重复
                    </button>
                    <button
                      type="button"
                      onClick={() => triage(activeItem.id, "decline")}
                      className="studio-btn-ghost text-rose-600 hover:!bg-rose-500/10"
                    >
                      <XCircle className="w-3.5 h-3.5" />
                      拒绝关闭
                    </button>
                  </div>
                </div>
              )}

              <div className="pt-2 border-t border-[var(--line)]">
                <CommentsPanel projectId={projectId} entityType="intake" entityId={activeItem.id} />
              </div>
            </div>
          )}
        </div>
      </div>

      <ModalShell
        open={createOpen}
        onClose={() => setCreateOpen(false)}
        title="提交需求 / 问题线索"
        icon={<Inbox className="w-4 h-4" />}
      >
        <form onSubmit={submitIntake} className="space-y-3.5">
          <div>
            <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">标题 *</label>
            <input
              autoFocus
              required
              value={title}
              onChange={(e) => setTitle(e.target.value)}
              placeholder="简明描述需求或问题..."
              className="studio-input w-full"
            />
          </div>
          <div className="grid grid-cols-2 gap-3">
            <div>
              <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">线索来源</label>
              <select
                value={source}
                onChange={(e) => setSource(e.target.value as typeof source)}
                className="studio-select w-full"
              >
                <option value="human">人工提出</option>
                <option value="agent">AI Agent</option>
                <option value="meeting">评审会议</option>
                <option value="webhook">Webhook</option>
              </select>
            </div>
            <div>
              <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">优先级</label>
              <select
                value={priority}
                onChange={(e) => setPriority(e.target.value)}
                className="studio-select w-full"
              >
                <option value="P0">P0</option>
                <option value="P1">P1</option>
                <option value="P2">P2</option>
              </select>
            </div>
          </div>
          <div>
            <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">背景说明</label>
            <textarea
              rows={4}
              value={description}
              onChange={(e) => setDescription(e.target.value)}
              placeholder="补充场景上下文或复现条件..."
              className="studio-textarea"
            />
          </div>
          <div className="flex justify-end gap-2 pt-2">
            <button type="button" onClick={() => setCreateOpen(false)} className="studio-btn-secondary">
              取消
            </button>
            <button type="submit" className="studio-btn-primary">
              提交线索
            </button>
          </div>
        </form>
      </ModalShell>
    </div>
  );
}
