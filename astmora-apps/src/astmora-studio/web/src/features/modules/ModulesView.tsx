import { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowLeft,
  Boxes,
  Calendar,
  LayoutGrid,
  List,
  PanelRightClose,
  PanelRightOpen,
  Pencil,
  Plus,
  Search,
  Trash2,
  UserPlus,
} from "lucide-react";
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
import type { Module } from "@/types";

const MODULE_STATUS_OPTIONS: { value: Module["status"]; label: string }[] = [
  { value: "backlog", label: "待排期 (Backlog)" },
  { value: "planned", label: "规划中 (Planned)" },
  { value: "active", label: "进行中 (Active)" },
  { value: "paused", label: "已暂停 (Paused)" },
  { value: "completed", label: "已完成 (Completed)" },
];

export function ModulesView() {
  const qc = useQueryClient();
  const projectId = useWorkbenchStore((s) => s.selectedProjectId);
  const embedMode = useWorkbenchStore((s) => s.embedMode);
  const canWrite = useWorkbenchStore((s) => s.canWrite);
  const openDrawer = useWorkbenchStore((s) => s.openDrawer);

  const [activeModuleId, setActiveModuleId] = useState<string | null>(null);
  const [viewMode, setViewMode] = useState<"grid" | "list">("grid");
  const [statusFilter, setStatusFilter] = useState<string>("all");
  const [searchQ, setSearchQ] = useState("");
  const [sidebarOpen, setSidebarOpen] = useState(() => !embedMode);

  const [modalOpen, setModalOpen] = useState(false);
  const [editingMod, setEditingMod] = useState<Module | null>(null);
  const [formName, setFormName] = useState("");
  const [formDesc, setFormDesc] = useState("");
  const [formLead, setFormLead] = useState("研发负责人");
  const [formStatus, setFormStatus] = useState<Module["status"]>("active");
  const [formStart, setFormStart] = useState(() => new Date().toISOString().slice(0, 10));
  const [formTarget, setFormTarget] = useState("");

  const [assignModalOpen, setAssignModalOpen] = useState(false);

  const { data: modulesData } = useQuery({
    queryKey: ["modules", projectId],
    queryFn: () => apiClient.listModules(projectId),
    enabled: Boolean(projectId),
  });

  const { data: workItemsData } = useQuery({
    queryKey: ["workItems", projectId],
    queryFn: () => apiClient.listWorkItems(projectId),
    enabled: Boolean(projectId),
  });

  const modules = modulesData?.modules ?? [];
  const workItems = (workItemsData?.workItems ?? []).filter((w) => w.itemType !== "sub_item");
  const activeModule = activeModuleId
    ? modules.find((m) => m.id === activeModuleId) ?? null
    : null;

  const filteredModules = useMemo(() => {
    const q = searchQ.trim().toLowerCase();
    return modules.filter((m) => {
      if (statusFilter !== "all" && m.status !== statusFilter) return false;
      if (
        q &&
        !m.name.toLowerCase().includes(q) &&
        !m.description.toLowerCase().includes(q) &&
        !m.lead.toLowerCase().includes(q)
      ) {
        return false;
      }
      return true;
    });
  }, [modules, statusFilter, searchQ]);

  if (!projectId) {
    return (
      <EmptyState
        icon={<Boxes className="w-5 h-5" />}
        title="未选择项目"
        description="请在左侧边栏选择项目以管理功能模块。"
      />
    );
  }

  const refreshAll = async () => {
    await qc.invalidateQueries({ queryKey: ["modules", projectId] });
    await qc.invalidateQueries({ queryKey: ["workItems", projectId] });
  };

  const notify = (msg: string, tone: "info" | "success" | "error" = "success") => {
    notifyToast(msg, tone);
  };

  const openCreateModal = () => {
    setEditingMod(null);
    setFormName("");
    setFormDesc("");
    setFormLead("研发负责人");
    setFormStatus("active");
    setFormStart(new Date().toISOString().slice(0, 10));
    setFormTarget("");
    setModalOpen(true);
  };

  const openEditModal = (m: Module) => {
    setEditingMod(m);
    setFormName(m.name);
    setFormDesc(m.description);
    setFormLead(m.lead);
    setFormStatus(m.status);
    setFormStart(m.startDate ?? "");
    setFormTarget(m.targetDate ?? "");
    setModalOpen(true);
  };

  const handleDeleteModule = async (m: Module) => {
    const ok = await confirmDialog({
      title: `删除功能模块「${m.name}」`,
      description: "模块将被移入回收站，模块内的工作项将保留并转为未归属模块。",
      confirmLabel: "确认删除",
      danger: true,
    });
    if (!ok) return;
    try {
      await apiClient.deleteModule(projectId, m.id);
      if (activeModuleId === m.id) setActiveModuleId(null);
      await refreshAll();
      notify(`已删除功能模块「${m.name}」`, "success");
    } catch (err) {
      notify(err instanceof Error ? err.message : "删除失败", "error");
    }
  };

  const activeItems = activeModule
    ? workItems.filter((w) => w.moduleId === activeModule.id)
    : [];
  const activeBreakdown = computeWorkItemBreakdown(activeItems);

  return (
    <div className="h-full flex flex-col">
      <PageHeader
        icon={<Boxes className="w-4 h-4" />}
        title={activeModule ? `功能模块 / ${activeModule.name}` : "功能模块"}
        count={activeModule ? activeItems.length : modules.length}
        subtitle={
          activeModule
            ? activeModule.description || `负责人：${activeModule.lead}`
            : "跨迭代按产品域聚合任务，跟踪交付进度与成员负载"
        }
        actions={
          activeModule ? (
            <>
              <button
                type="button"
                onClick={() => setActiveModuleId(null)}
                className="studio-btn-secondary"
              >
                <ArrowLeft className="w-3.5 h-3.5" />
                返回模块列表
              </button>
              {canWrite && (
                <button
                  type="button"
                  onClick={() => setAssignModalOpen(true)}
                  className="studio-btn-secondary"
                >
                  <UserPlus className="w-3.5 h-3.5 text-[var(--accent)]" />
                  关联已有工单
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
          ) : (
            <div className="flex items-center gap-2">
              <div className="flex items-center rounded-lg border border-[var(--line)] bg-[var(--panel)] p-0.5">
                <button
                  type="button"
                  onClick={() => setViewMode("grid")}
                  title="卡片视图"
                  className={`p-1.5 rounded-md transition ${
                    viewMode === "grid"
                      ? "bg-[var(--accent-soft)] text-[var(--accent)]"
                      : "text-[var(--muted)]"
                  }`}
                >
                  <LayoutGrid className="w-3.5 h-3.5" />
                </button>
                <button
                  type="button"
                  onClick={() => setViewMode("list")}
                  title="列表视图"
                  className={`p-1.5 rounded-md transition ${
                    viewMode === "list"
                      ? "bg-[var(--accent-soft)] text-[var(--accent)]"
                      : "text-[var(--muted)]"
                  }`}
                >
                  <List className="w-3.5 h-3.5" />
                </button>
              </div>
              {canWrite && (
                <button type="button" onClick={openCreateModal} className="studio-btn-primary">
                  <Plus className="w-3.5 h-3.5" />
                  新建模块
                </button>
              )}
            </div>
          )
        }
      />

      {!activeModule ? (
        /* Overview Mode */
        <div className="flex-1 min-h-0 flex flex-col">
          {/* Filter Bar */}
          <div className="px-6 py-3 border-b border-[var(--line)] bg-[var(--sidebar-bg)] flex flex-wrap items-center justify-between gap-3">
            <div className="flex items-center gap-1.5 flex-wrap text-[12px]">
              <button
                type="button"
                onClick={() => setStatusFilter("all")}
                className={`px-2.5 py-1 rounded-lg border transition ${
                  statusFilter === "all"
                    ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--accent)] font-semibold"
                    : "border-[var(--line)] bg-[var(--panel)] text-[var(--muted)] hover:text-[var(--text)]"
                }`}
              >
                全部 ({modules.length})
              </button>
              {MODULE_STATUS_OPTIONS.map((opt) => (
                <button
                  key={opt.value}
                  type="button"
                  onClick={() => setStatusFilter(opt.value)}
                  className={`px-2.5 py-1 rounded-lg border transition ${
                    statusFilter === opt.value
                      ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--accent)] font-semibold"
                      : "border-[var(--line)] bg-[var(--panel)] text-[var(--muted)] hover:text-[var(--text)]"
                  }`}
                >
                  {opt.label.split(" ")[0]} (
                  {modules.filter((m) => m.status === opt.value).length})
                </button>
              ))}
            </div>

            <div className="relative">
              <Search className="w-3.5 h-3.5 text-[var(--muted)] absolute left-2.5 top-1/2 -translate-y-1/2" />
              <input
                value={searchQ}
                onChange={(e) => setSearchQ(e.target.value)}
                placeholder="搜索模块名称、描述或负责人..."
                className="studio-input !h-8 !pl-8 w-60 !text-[12px]"
              />
            </div>
          </div>

          <div className="flex-1 overflow-y-auto p-6">
            {filteredModules.length === 0 ? (
              <EmptyState
                icon={<Boxes className="w-5 h-5" />}
                title={modules.length === 0 ? "暂无功能模块" : "未找到匹配模块"}
                description="将关联的需求与缺陷按业务模块归类，跨周期跟踪完整交付进度。"
                action={
                  <button type="button" onClick={openCreateModal} className="studio-btn-primary">
                    <Plus className="w-3.5 h-3.5" />
                    创建功能模块
                  </button>
                }
              />
            ) : viewMode === "grid" ? (
              <div className="grid grid-cols-1 md:grid-cols-2 xl:grid-cols-3 gap-4">
                {filteredModules.map((m) => {
                  const list = workItems.filter((w) => w.moduleId === m.id);
                  const bd = computeWorkItemBreakdown(list);
                  return (
                    <div
                      key={m.id}
                      onClick={() => setActiveModuleId(m.id)}
                      className="group cursor-pointer rounded-xl border border-[var(--line)] bg-[var(--panel)] hover:border-[var(--accent)]/60 p-5 flex flex-col justify-between gap-4 transition"
                    >
                      <div className="space-y-2.5">
                        <div className="flex items-start justify-between gap-2">
                          <div className="flex items-center gap-2 min-w-0">
                            <span className="w-8 h-8 rounded-lg bg-[var(--accent-soft)] text-[var(--accent)] flex items-center justify-center shrink-0">
                              <Boxes className="w-4 h-4" />
                            </span>
                            <div className="min-w-0">
                              <h3 className="font-semibold text-[14.5px] truncate group-hover:text-[var(--accent)]">
                                {m.name}
                              </h3>
                              <div className="text-[11.5px] text-[var(--muted)] flex items-center gap-1.5">
                                <Calendar className="w-3 h-3" />
                                <span>
                                  {m.startDate ? m.startDate.slice(0, 10) : "未设开始"} →{" "}
                                  {m.targetDate ? m.targetDate.slice(0, 10) : "未设目标日"}
                                </span>
                              </div>
                            </div>
                          </div>
                          <StatusBadge status={m.status} />
                        </div>

                        <p className="text-[12.5px] text-[var(--muted)] line-clamp-2 min-h-[36px]">
                          {m.description || "暂无模块描述，点击查看与配置详情。"}
                        </p>
                      </div>

                      <div className="space-y-3 pt-2 border-t border-[var(--line)]">
                        <div className="space-y-1.5">
                          <div className="flex items-center justify-between text-[11.5px]">
                            <span className="text-[var(--muted)]">
                              已完成 {bd.done}/{bd.total} 项
                            </span>
                            <span className="font-mono font-semibold text-[var(--text)]">
                              {bd.pct}%
                            </span>
                          </div>
                          <StackedProgressBar breakdown={bd} />
                        </div>

                        <div className="flex items-center justify-between gap-2">
                          <div className="flex items-center gap-1.5 min-w-0">
                            <span className="px-2 py-0.5 rounded-full bg-[var(--surface-subtle)] border border-[var(--line)] text-[11px] font-medium truncate">
                              负责人: {m.lead}
                            </span>
                            {bd.assignees.slice(0, 3).map((a) => (
                              <span
                                key={a.name}
                                title={`${a.name} (${a.done}/${a.total})`}
                                className="w-5 h-5 rounded-full bg-[var(--accent)]/15 text-[var(--accent)] text-[10px] font-bold flex items-center justify-center shrink-0"
                              >
                                {a.name.slice(0, 1).toUpperCase()}
                              </span>
                            ))}
                          </div>

                          {canWrite && (
                            <div
                              className="flex items-center gap-1 shrink-0"
                              onClick={(e) => e.stopPropagation()}
                            >
                              <button
                                type="button"
                                onClick={() => openEditModal(m)}
                                title="编辑模块"
                                className="p-1.5 rounded-lg hover:bg-[var(--surface-subtle)] text-[var(--muted)] hover:text-[var(--text)]"
                              >
                                <Pencil className="w-3.5 h-3.5" />
                              </button>
                              <button
                                type="button"
                                onClick={() => handleDeleteModule(m)}
                                title="删除模块"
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
            ) : (
              <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] overflow-hidden">
                <table className="w-full text-left border-collapse text-[12.5px]">
                  <thead>
                    <tr className="border-b border-[var(--line)] bg-[var(--surface-subtle)] text-[11.5px] text-[var(--muted)]">
                      <th className="py-2.5 px-4 font-semibold">模块名称</th>
                      <th className="py-2.5 px-3 font-semibold">状态</th>
                      <th className="py-2.5 px-3 font-semibold">负责人</th>
                      <th className="py-2.5 px-3 font-semibold">时间周期</th>
                      <th className="py-2.5 px-3 font-semibold w-52">交付进度</th>
                      <th className="py-2.5 px-4 font-semibold text-right">操作</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-[var(--line)]">
                    {filteredModules.map((m) => {
                      const bd = computeWorkItemBreakdown(
                        workItems.filter((w) => w.moduleId === m.id)
                      );
                      return (
                        <tr
                          key={m.id}
                          onClick={() => setActiveModuleId(m.id)}
                          className="cursor-pointer hover:bg-[var(--surface-subtle)]/60"
                        >
                          <td className="py-3 px-4 font-semibold">{m.name}</td>
                          <td className="py-3 px-3">
                            <StatusBadge status={m.status} />
                          </td>
                          <td className="py-3 px-3 text-[var(--muted)]">{m.lead}</td>
                          <td className="py-3 px-3 font-mono text-[11.5px] text-[var(--muted)]">
                            {m.startDate?.slice(0, 10) || "—"} → {m.targetDate?.slice(0, 10) || "—"}
                          </td>
                          <td className="py-3 px-3">
                            <div className="flex items-center gap-2">
                              <div className="flex-1">
                                <StackedProgressBar breakdown={bd} heightClass="h-1.5" />
                              </div>
                              <span className="font-mono text-[11px] text-[var(--muted)] w-12 text-right">
                                {bd.done}/{bd.total}
                              </span>
                            </div>
                          </td>
                          <td
                            className="py-3 px-4 text-right space-x-1"
                            onClick={(e) => e.stopPropagation()}
                          >
                            {canWrite && (
                              <>
                                <button
                                  type="button"
                                  onClick={() => openEditModal(m)}
                                  className="studio-btn-ghost !h-7 !px-2"
                                >
                                  <Pencil className="w-3.5 h-3.5" />
                                </button>
                                <button
                                  type="button"
                                  onClick={() => handleDeleteModule(m)}
                                  className="studio-btn-ghost !h-7 !px-2 text-rose-600"
                                >
                                  <Trash2 className="w-3.5 h-3.5" />
                                </button>
                              </>
                            )}
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            )}
          </div>
        </div>
      ) : (
        /* Plane Module Detail Workspace */
        <div className="flex-1 min-h-0 flex">
          <div className="flex-1 min-w-0 overflow-y-auto p-6 space-y-5">
            <ScopedWorkItemsPane
              items={activeItems}
              quickPlaceholder={`在「${activeModule.name}」模块内速建工作项（输入标题后按回车）...`}
              emptyLabel="此模块暂未关联工作项，可在上方输入框速建或点击「关联已有工单」。"
              removeLabel="移出此模块"
              onQuickCreate={async (title) => {
                const now = new Date().toISOString();
                await apiClient.upsertWorkItem(projectId, {
                  id: `WI-${Date.now().toString(36).toUpperCase()}`,
                  projectId,
                  moduleId: activeModule.id,
                  itemType: "story",
                  title,
                  description: "",
                  role: "fullstack",
                  priority: "P1",
                  status: "todo",
                  assignee: activeModule.lead || "待认领",
                  reporter: "模块速建",
                  estimateHours: 4,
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
                notify(`已创建工作项并归属「${activeModule.name}」`);
              }}
              onOpenItem={(id) => openDrawer({ type: "work_item", id })}
              onRemoveItem={async (wi) => {
                await apiClient.patchWorkItem(
                  projectId,
                  wi.id,
                  { ...wi, moduleId: null },
                  wi.version
                );
                await refreshAll();
              }}
            />
          </div>

          {/* Collapsible Plane Right Info Sidebar */}
          {sidebarOpen && (
            <aside className="w-[330px] shrink-0 border-l border-[var(--line)] bg-[var(--panel)] overflow-y-auto p-5 space-y-5">
              <div className="space-y-3 pb-4 border-b border-[var(--line)]">
                <div className="flex items-center justify-between">
                  <span className="font-semibold text-[13px]">模块属性</span>
                  {canWrite && (
                    <div className="flex items-center gap-1">
                      <button
                        type="button"
                        onClick={() => openEditModal(activeModule)}
                        className="studio-btn-ghost !h-7 !px-2 text-[11.5px]"
                      >
                        <Pencil className="w-3 h-3" />
                        编辑
                      </button>
                      <button
                        type="button"
                        onClick={() => handleDeleteModule(activeModule)}
                        className="studio-btn-ghost !h-7 !px-2 text-rose-600 text-[11.5px]"
                      >
                        <Trash2 className="w-3 h-3" />
                      </button>
                    </div>
                  )}
                </div>

                <div>
                  <label className="block text-[11px] font-medium text-[var(--muted)] mb-1">
                    模块状态
                  </label>
                  <select
                    disabled={!canWrite}
                    value={activeModule.status}
                    onChange={async (e) => {
                      await apiClient.upsertModule(projectId, {
                        ...activeModule,
                        status: e.target.value as Module["status"],
                      });
                      await refreshAll();
                    }}
                    className="studio-select w-full !h-8 !text-[12px] disabled:opacity-60"
                  >
                    {MODULE_STATUS_OPTIONS.map((opt) => (
                      <option key={opt.value} value={opt.value}>
                        {opt.label}
                      </option>
                    ))}
                  </select>
                </div>

                <div className="grid grid-cols-2 gap-2 text-[12px]">
                  <div>
                    <span className="block text-[11px] text-[var(--muted)]">负责人</span>
                    <span className="font-medium">{activeModule.lead}</span>
                  </div>
                  <div>
                    <span className="block text-[11px] text-[var(--muted)]">总工时</span>
                    <span className="font-mono font-medium">{activeBreakdown.totalHours}h</span>
                  </div>
                  <div>
                    <span className="block text-[11px] text-[var(--muted)]">开始日期</span>
                    <span className="font-mono text-[11.5px]">
                      {activeModule.startDate?.slice(0, 10) || "未设置"}
                    </span>
                  </div>
                  <div>
                    <span className="block text-[11px] text-[var(--muted)]">目标完成日</span>
                    <span className="font-mono text-[11.5px]">
                      {activeModule.targetDate?.slice(0, 10) || "未设置"}
                    </span>
                  </div>
                </div>
              </div>

              <BreakdownStatsPanel breakdown={activeBreakdown} />

              <div className="pt-4 border-t border-[var(--line)]">
                <CommentsPanel
                  projectId={projectId}
                  entityType="module"
                  entityId={activeModule.id}
                />
              </div>
            </aside>
          )}
        </div>
      )}

      {/* Create / Edit Module Modal */}
      <ModalShell
        open={modalOpen}
        onClose={() => setModalOpen(false)}
        title={editingMod ? `编辑模块：${editingMod.name}` : "新建功能模块"}
      >
        <form
          onSubmit={async (e) => {
            e.preventDefault();
            if (!formName.trim()) return;
            const now = new Date().toISOString();
            const res = await apiClient.upsertModule(projectId, {
              id: editingMod?.id || `MOD-${Date.now().toString(36).toUpperCase()}`,
              projectId,
              name: formName.trim(),
              description: formDesc.trim(),
              lead: formLead.trim() || "负责人",
              status: formStatus,
              startDate: formStart || null,
              targetDate: formTarget || null,
              version: editingMod?.version ?? 1,
              createdAt: editingMod?.createdAt ?? now,
              updatedAt: now,
            });
            setModalOpen(false);
            if (!editingMod) setActiveModuleId(res.module.id);
            await refreshAll();
            notify(editingMod ? "模块已更新" : "功能模块已创建");
          }}
          className="space-y-3.5"
        >
          <div>
            <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">
              模块名称 *
            </label>
            <input
              autoFocus
              required
              value={formName}
              onChange={(e) => setFormName(e.target.value)}
              placeholder="例如：支付与结算对账中心"
              className="studio-input w-full"
            />
          </div>
          <div>
            <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">
              模块说明
            </label>
            <textarea
              rows={2}
              value={formDesc}
              onChange={(e) => setFormDesc(e.target.value)}
              placeholder="描述该模块的职责边界与阶段目标..."
              className="studio-textarea"
            />
          </div>
          <div className="grid grid-cols-2 gap-3">
            <div>
              <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">
                负责人
              </label>
              <input
                value={formLead}
                onChange={(e) => setFormLead(e.target.value)}
                className="studio-input w-full"
              />
            </div>
            <div>
              <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">
                当前状态
              </label>
              <select
                value={formStatus}
                onChange={(e) => setFormStatus(e.target.value as Module["status"])}
                className="studio-select w-full"
              >
                {MODULE_STATUS_OPTIONS.map((opt) => (
                  <option key={opt.value} value={opt.value}>
                    {opt.label}
                  </option>
                ))}
              </select>
            </div>
          </div>
          <div className="grid grid-cols-2 gap-3">
            <div>
              <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">
                开始日期
              </label>
              <input
                type="date"
                value={formStart}
                onChange={(e) => setFormStart(e.target.value)}
                className="studio-input w-full"
              />
            </div>
            <div>
              <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">
                目标完成日
              </label>
              <input
                type="date"
                value={formTarget}
                onChange={(e) => setFormTarget(e.target.value)}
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
              {editingMod ? "保存修改" : "创建模块"}
            </button>
          </div>
        </form>
      </ModalShell>

      <AssignWorkItemsModal
        open={assignModalOpen}
        onClose={() => setAssignModalOpen(false)}
        title={`关联工作项至「${activeModule?.name ?? ""}」`}
        items={workItems.filter((w) => w.moduleId !== activeModule?.id)}
        onAssign={async (wi) => {
          if (!activeModule) return;
          await apiClient.patchWorkItem(
            projectId,
            wi.id,
            { ...wi, moduleId: activeModule.id },
            wi.version
          );
          await refreshAll();
        }}
      />
    </div>
  );
}
