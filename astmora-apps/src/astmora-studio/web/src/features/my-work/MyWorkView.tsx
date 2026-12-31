import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Bell, CheckCheck, FileText, KanbanSquare, Undo2 } from "lucide-react";
import { PageHeader, PriorityBadge, StatusBadge } from "@/components/ui";
import { apiClient } from "@/lib/apiClient";
import { formatShortTime } from "@/lib/studioHelpers";
import { confirmDialog, notifyToast } from "@/stores/feedbackStore";
import { useWorkbenchStore } from "@/stores/workbenchStore";
import type { Notification } from "@/types";

export function MyWorkView() {
  const qc = useQueryClient();
  const { canAdmin, setSelectedProjectId, setActiveSection, openDrawer } = useWorkbenchStore();
  const [scope, setScope] = useState<"mine" | "all">("mine");
  const [onlyUnreadNotifs, setOnlyUnreadNotifs] = useState(false);

  const { data, isLoading } = useQuery({
    queryKey: ["myWork", scope],
    queryFn: () => apiClient.myWork(scope),
  });

  const handleNotificationClick = async (n: Notification) => {
    if (!n.readAt) {
      void apiClient.markNotificationsRead(n.id).then(() => {
        void qc.invalidateQueries({ queryKey: ["myWork"] });
        void qc.invalidateQueries({ queryKey: ["notifications"] });
      });
    }
    if (n.projectId) {
      setSelectedProjectId(n.projectId);
    }
    const et = n.entityType || "";
    const eid = n.entityId || "";
    if (et === "work_item" && eid) {
      setActiveSection("work-items");
      openDrawer({ type: "work_item", id: eid });
    } else if (et === "prd_block" && eid) {
      setActiveSection("prd");
      openDrawer({ type: "prd_block", id: eid });
    } else if (et === "screen" && eid) {
      setActiveSection("canvas");
      openDrawer({ type: "screen", id: eid });
    } else if (et === "test_case" && eid) {
      setActiveSection("qa");
      openDrawer({ type: "test_case", id: eid });
    } else if (et === "intake") {
      setActiveSection("intake");
    } else if (et === "release") {
      setActiveSection("qa");
    }
  };

  return (
    <div className="h-full flex flex-col">
      <PageHeader
        icon={<Bell className="w-4 h-4" />}
        title="我的待办与消息中心"
        subtitle="跨项目聚合指派工作项、待评审 PRD、实时通知提醒与 AI Agent 操作轨迹"
        tabs={
          <div className="inline-flex rounded-lg border border-[var(--line)] bg-[var(--surface-subtle)] p-0.5 text-[12px]">
            <button
              type="button"
              onClick={() => setScope("mine")}
              className={`px-3 py-1 rounded-md transition ${
                scope === "mine"
                  ? "bg-[var(--panel)] text-[var(--text)] font-medium shadow-xs"
                  : "text-[var(--muted)] hover:text-[var(--text)]"
              }`}
            >
              指派给我 ({data?.assignedCount ?? 0})
            </button>
            <button
              type="button"
              onClick={() => setScope("all")}
              className={`px-3 py-1 rounded-md transition ${
                scope === "all"
                  ? "bg-[var(--panel)] text-[var(--text)] font-medium shadow-xs"
                  : "text-[var(--muted)] hover:text-[var(--text)]"
              }`}
            >
              空间全部 ({data?.totalOpenCount ?? data?.openWorkItems.length ?? 0})
            </button>
          </div>
        }
        actions={
          <button
            type="button"
            onClick={async () => {
              await apiClient.markNotificationsRead();
              await qc.invalidateQueries({ queryKey: ["myWork"] });
              await qc.invalidateQueries({ queryKey: ["notifications"] });
            }}
            className="studio-btn-secondary"
          >
            <CheckCheck className="w-3.5 h-3.5 text-[var(--accent)]" />
            全部标为已读
          </button>
        }
      />

      {isLoading || !data ? (
        <div className="p-6 text-[var(--muted)]">正在汇总跨项目待办与消息...</div>
      ) : (
        <div className="flex-1 overflow-y-auto p-6 grid grid-cols-1 lg:grid-cols-2 gap-5">
          {/* Open WorkItems */}
          <section className="rounded-xl border border-[var(--line)] bg-[var(--panel)] flex flex-col overflow-hidden">
            <div className="px-4 py-3 border-b border-[var(--line)] bg-[var(--surface-subtle)] flex items-center justify-between">
              <span className="font-semibold text-[13px] flex items-center gap-2">
                <KanbanSquare className="w-4 h-4 text-[var(--accent)]" />
                {scope === "mine" ? "指派给我的未关闭工作项" : "空间全部未关闭工作项 & 缺陷"}
              </span>
              <span className="text-[11.5px] text-[var(--muted)]">
                {data.openWorkItems.length} 项
              </span>
            </div>
            <div className="divide-y divide-[var(--line)] max-h-80 overflow-y-auto">
              {data.openWorkItems.length === 0 ? (
                <div className="py-10 text-center text-[var(--muted)] space-y-2">
                  <div>{scope === "mine" ? "当前没有直接指派给你的未关闭工作项" : "暂无未关闭工作项"}</div>
                  {scope === "mine" && (data.totalOpenCount ?? 0) > 0 && (
                    <button
                      type="button"
                      onClick={() => setScope("all")}
                      className="text-[12px] text-[var(--accent)] hover:underline"
                    >
                      查看空间全部 {data.totalOpenCount} 个未关闭工作项 →
                    </button>
                  )}
                </div>
              ) : (
                data.openWorkItems.map((wi) => (
                  <button
                    key={wi.id}
                    type="button"
                    onClick={() => {
                      setSelectedProjectId(wi.projectId);
                      setActiveSection("work-items");
                      openDrawer({ type: "work_item", id: wi.id });
                    }}
                    className="w-full text-left px-4 py-3 hover:bg-[var(--surface-subtle)] flex items-center justify-between gap-3 transition"
                  >
                    <div className="min-w-0">
                      <div className="font-medium truncate text-[var(--text)]">{wi.title}</div>
                      <div className="text-[11.5px] text-[var(--muted)] flex items-center gap-2 mt-0.5">
                        <span>{wi.projectId}</span>
                        <span>· {wi.assignee}</span>
                        <PriorityBadge priority={wi.priority} />
                      </div>
                    </div>
                    <StatusBadge
                      status={wi.status}
                      context={wi.itemType === "bug" ? "bug" : "default"}
                    />
                  </button>
                ))
              )}
            </div>
          </section>

          {/* Pending PRD Reviews */}
          <section className="rounded-xl border border-[var(--line)] bg-[var(--panel)] flex flex-col overflow-hidden">
            <div className="px-4 py-3 border-b border-[var(--line)] bg-[var(--surface-subtle)] flex items-center justify-between">
              <span className="font-semibold text-[13px] flex items-center gap-2">
                <FileText className="w-4 h-4 text-amber-600" />
                待审批 / 需同步 PRD 区块
              </span>
              <span className="text-[11.5px] text-[var(--muted)]">{data.pendingPrds.length} 项</span>
            </div>
            <div className="divide-y divide-[var(--line)] max-h-80 overflow-y-auto">
              {data.pendingPrds.length === 0 ? (
                <div className="py-10 text-center text-[var(--muted)]">所有受控 PRD 均已审批</div>
              ) : (
                data.pendingPrds.map((b) => (
                  <button
                    key={b.id}
                    type="button"
                    onClick={() => {
                      setSelectedProjectId(b.projectId);
                      setActiveSection("prd");
                      openDrawer({ type: "prd_block", id: b.id });
                    }}
                    className="w-full text-left px-4 py-3 hover:bg-[var(--surface-subtle)] flex items-center justify-between gap-3 transition"
                  >
                    <div className="min-w-0">
                      <div className="font-medium truncate text-[var(--text)]">{b.title}</div>
                      <div className="text-[11.5px] text-[var(--muted)] mt-0.5">
                        {b.projectId} · <span className="font-mono">{b.id}</span>
                      </div>
                    </div>
                    <StatusBadge status={b.status} />
                  </button>
                ))
              )}
            </div>
          </section>

          {/* Notifications */}
          <section className="rounded-xl border border-[var(--line)] bg-[var(--panel)] flex flex-col overflow-hidden">
            <div className="px-4 py-3 border-b border-[var(--line)] bg-[var(--surface-subtle)] flex items-center justify-between gap-2">
              <span className="font-semibold text-[13px] flex items-center gap-2">
                <Bell className="w-4 h-4 text-[var(--accent)]" />
                通知提醒 ({data.notifications.filter((n) => !n.readAt).length} 未读)
              </span>
              <button
                type="button"
                onClick={() => setOnlyUnreadNotifs((v) => !v)}
                className={`text-[11px] px-2 py-0.5 rounded-md border transition ${
                  onlyUnreadNotifs
                    ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--accent)] font-medium"
                    : "border-[var(--line)] text-[var(--muted)] hover:text-[var(--text)]"
                }`}
              >
                {onlyUnreadNotifs ? "仅看未读 ✓" : "仅看未读"}
              </button>
            </div>
            <div className="divide-y divide-[var(--line)] max-h-72 overflow-y-auto">
              {(() => {
                const visibleNotifs = onlyUnreadNotifs
                  ? data.notifications.filter((n) => !n.readAt)
                  : data.notifications;
                if (visibleNotifs.length === 0) {
                  return (
                    <div className="py-10 text-center text-[var(--muted)]">
                      {onlyUnreadNotifs ? "暂无未读消息" : "暂无消息"}
                    </div>
                  );
                }
                return visibleNotifs.map((n) => (
                  <button
                    key={n.id}
                    type="button"
                    onClick={() => void handleNotificationClick(n)}
                    className={`w-full text-left px-4 py-3 hover:bg-[var(--surface-subtle)] transition ${
                      n.readAt ? "opacity-75" : "bg-[var(--accent-soft)]/50"
                    }`}
                  >
                    <div className="flex justify-between gap-2">
                      <span className="font-medium text-[var(--text)] flex items-center gap-1.5">
                        {!n.readAt && (
                          <span className="w-1.5 h-1.5 rounded-full bg-[var(--accent)] shrink-0" />
                        )}
                        {n.title}
                      </span>
                      <span className="text-[11px] text-[var(--muted)] shrink-0">
                        {formatShortTime(n.createdAt)}
                      </span>
                    </div>
                    <div className="text-[12px] text-[var(--muted)] mt-0.5">{n.body}</div>
                  </button>
                ));
              })()}
            </div>
          </section>

          {/* Agent Activity + Undo */}
          <section className="rounded-xl border border-[var(--line)] bg-[var(--panel)] flex flex-col overflow-hidden">
            <div className="px-4 py-3 border-b border-[var(--line)] bg-[var(--surface-subtle)] flex items-center justify-between">
              <span className="font-semibold text-[13px] flex items-center gap-2">
                <Undo2 className="w-4 h-4 text-amber-600" />
                最近 AI Agent 变更轨迹
              </span>
              <span className="text-[11.5px] text-[var(--muted)]">
                {data.recentAgentActivity.length} 条
              </span>
            </div>
            <div className="divide-y divide-[var(--line)] max-h-72 overflow-y-auto">
              {data.recentAgentActivity.length === 0 ? (
                <div className="py-10 text-center text-[var(--muted)]">暂无 AI Agent 变更记录</div>
              ) : (
                data.recentAgentActivity.map((ev) => (
                  <div
                    key={ev.id}
                    className="px-4 py-3 flex items-center justify-between gap-3"
                  >
                    <div className="min-w-0">
                      <div className="font-medium truncate">{ev.summary}</div>
                      <div className="text-[11.5px] text-[var(--muted)] mt-0.5">
                        {ev.projectId} · {ev.actorName} · {formatShortTime(ev.createdAt)}
                      </div>
                    </div>
                    {canAdmin && ev.agentRunId && ev.action !== "undo" && (
                      <button
                        type="button"
                        onClick={async () => {
                          const ok = await confirmDialog({
                            title: `撤销 AI Agent 运行记录`,
                            description: `确认回滚批次 ${ev.agentRunId} 对项目 ${ev.projectId} 所做的全部更新与新增？`,
                            confirmLabel: "确认回滚",
                            danger: true,
                          });
                          if (!ok) return;
                          try {
                            const res = await apiClient.undoAgentRun(ev.projectId, ev.agentRunId!);
                            await qc.invalidateQueries({ queryKey: ["myWork"] });
                            await qc.invalidateQueries({ queryKey: ["workItems", ev.projectId] });
                            await qc.invalidateQueries({ queryKey: ["workspace", ev.projectId] });
                            notifyToast(`已回滚该批次 ${res.reverted} 项变更`, "success");
                          } catch (err) {
                            notifyToast(err instanceof Error ? err.message : "撤销失败", "error");
                          }
                        }}
                        className="studio-btn-secondary !h-7 !px-2.5 text-amber-700 dark:text-amber-300 shrink-0"
                      >
                        撤销 Run
                      </button>
                    )}
                  </div>
                ))
              )}
            </div>
          </section>
        </div>
      )}
    </div>
  );
}
