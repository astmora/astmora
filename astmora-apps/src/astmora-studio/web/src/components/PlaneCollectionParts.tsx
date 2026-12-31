import { useMemo, useState } from "react";
import { KanbanSquare, List, Plus, Search, X } from "lucide-react";
import { ModalShell, PriorityBadge, StatusBadge } from "@/components/ui";
import { notifyToast } from "@/stores/feedbackStore";
import { useWorkbenchStore } from "@/stores/workbenchStore";
import type { WorkItem } from "@/types";

export interface WorkItemBreakdown {
  total: number;
  done: number;
  inReview: number;
  inProgress: number;
  todo: number;
  pct: number;
  totalHours: number;
  assignees: { name: string; total: number; done: number; pct: number }[];
}

export function normalizeCollectionBucket(
  status: string
): "todo" | "in_progress" | "in_review" | "done" {
  if (status === "done" || status === "closed") return "done";
  if (status === "in_review" || status === "resolved") return "in_review";
  if (status === "in_progress" || status === "confirmed") return "in_progress";
  return "todo";
}

export function computeWorkItemBreakdown(items: WorkItem[]): WorkItemBreakdown {
  let done = 0;
  let inReview = 0;
  let inProgress = 0;
  let todo = 0;
  let totalHours = 0;
  const byAssignee = new Map<string, { total: number; done: number }>();

  for (const w of items) {
    totalHours += w.estimateHours || 0;
    const bucket = normalizeCollectionBucket(w.status);
    if (bucket === "done") done += 1;
    else if (bucket === "in_review") inReview += 1;
    else if (bucket === "in_progress") inProgress += 1;
    else todo += 1;

    const who = w.assignee?.trim() || "待认领";
    const cur = byAssignee.get(who) ?? { total: 0, done: 0 };
    cur.total += 1;
    if (bucket === "done") cur.done += 1;
    byAssignee.set(who, cur);
  }

  const total = items.length;
  const pct = total ? Math.round((done * 100) / total) : 0;
  const assignees = Array.from(byAssignee.entries())
    .map(([name, st]) => ({
      name,
      total: st.total,
      done: st.done,
      pct: st.total ? Math.round((st.done * 100) / st.total) : 0,
    }))
    .sort((a, b) => b.total - a.total);

  return { total, done, inReview, inProgress, todo, pct, totalHours, assignees };
}

export function StackedProgressBar({
  breakdown,
  heightClass = "h-2",
}: {
  breakdown: WorkItemBreakdown;
  heightClass?: string;
}) {
  const { total, done, inReview, inProgress, todo } = breakdown;
  if (total === 0) {
    return <div className={`${heightClass} rounded-full bg-[var(--surface-subtle)]`} />;
  }
  const seg = (n: number) => `${(n * 100) / total}%`;
  return (
    <div
      className={`${heightClass} rounded-full bg-[var(--surface-subtle)] overflow-hidden flex gap-px`}
      title={`已完成 ${done} · 评审 ${inReview} · 开发中 ${inProgress} · 待办 ${todo}`}
    >
      {done > 0 && <div className="bg-emerald-500 h-full" style={{ width: seg(done) }} />}
      {inReview > 0 && <div className="bg-amber-500 h-full" style={{ width: seg(inReview) }} />}
      {inProgress > 0 && <div className="bg-sky-500 h-full" style={{ width: seg(inProgress) }} />}
      {todo > 0 && <div className="bg-slate-300 dark:bg-slate-600 h-full" style={{ width: seg(todo) }} />}
    </div>
  );
}

export function BreakdownStatsPanel({ breakdown }: { breakdown: WorkItemBreakdown }) {
  const statusRows = [
    { label: "已完成", count: breakdown.done, dot: "bg-emerald-500" },
    { label: "评审 / 回归", count: breakdown.inReview, dot: "bg-amber-500" },
    { label: "开发中", count: breakdown.inProgress, dot: "bg-sky-500" },
    { label: "待办", count: breakdown.todo, dot: "bg-slate-400" },
  ];

  return (
    <div className="space-y-4">
      <div className="space-y-2">
        <div className="flex items-center justify-between text-[12px]">
          <span className="font-semibold">交付进度</span>
          <span className="font-mono text-[11.5px] text-[var(--muted)]">
            {breakdown.done}/{breakdown.total} ({breakdown.pct}%)
          </span>
        </div>
        <StackedProgressBar breakdown={breakdown} heightClass="h-2.5" />
        <div className="grid grid-cols-2 gap-1.5 pt-1 text-[11.5px]">
          {statusRows.map((row) => (
            <div
              key={row.label}
              className="flex items-center justify-between px-2 py-1 rounded bg-[var(--surface-subtle)]"
            >
              <span className="flex items-center gap-1.5 text-[var(--muted)]">
                <span className={`w-2 h-2 rounded-full ${row.dot}`} />
                {row.label}
              </span>
              <span className="font-mono font-semibold tabular-nums">{row.count}</span>
            </div>
          ))}
        </div>
      </div>

      {breakdown.assignees.length > 0 && (
        <div className="space-y-2 pt-3 border-t border-[var(--line)]">
          <div className="text-[12px] font-semibold">成员负载 (Assignees)</div>
          <div className="space-y-2">
            {breakdown.assignees.map((a) => (
              <div key={a.name} className="space-y-1">
                <div className="flex items-center justify-between text-[11.5px]">
                  <span className="flex items-center gap-1.5 truncate">
                    <span className="w-5 h-5 rounded-full bg-[var(--accent-soft)] text-[var(--accent)] font-bold text-[10px] flex items-center justify-center shrink-0">
                      {a.name.slice(0, 1).toUpperCase()}
                    </span>
                    <span className="truncate">{a.name}</span>
                  </span>
                  <span className="font-mono text-[11px] text-[var(--muted)] shrink-0">
                    {a.done}/{a.total}
                  </span>
                </div>
                <div className="h-1.5 rounded-full bg-[var(--surface-subtle)] overflow-hidden">
                  <div className="h-full bg-[var(--accent)]" style={{ width: `${a.pct}%` }} />
                </div>
              </div>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}

const BOARD_COLS = [
  { id: "todo", label: "待办", dot: "bg-slate-400" },
  { id: "in_progress", label: "开发中", dot: "bg-sky-500" },
  { id: "in_review", label: "评审/回归中", dot: "bg-amber-500" },
  { id: "done", label: "已完成", dot: "bg-emerald-500" },
] as const;

export function ScopedWorkItemsPane({
  items,
  quickPlaceholder,
  emptyLabel,
  removeLabel,
  onQuickCreate,
  onOpenItem,
  onRemoveItem,
}: {
  items: WorkItem[];
  quickPlaceholder: string;
  emptyLabel: string;
  removeLabel: string;
  onQuickCreate: (title: string) => Promise<void>;
  onOpenItem: (id: string) => void;
  onRemoveItem: (item: WorkItem) => Promise<void>;
}) {
  const canWrite = useWorkbenchStore((s) => s.canWrite);
  const [viewMode, setViewMode] = useState<"list" | "board">("list");
  const [quickTitle, setQuickTitle] = useState("");
  const [submitting, setSubmitting] = useState(false);

  return (
    <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] overflow-hidden">
      <div className="px-4 py-2.5 border-b border-[var(--line)] bg-[var(--surface-subtle)] flex flex-wrap items-center justify-between gap-2">
        <span className="font-semibold text-[13px]">关联工作项 ({items.length})</span>
        <div className="flex items-center rounded-lg border border-[var(--line)] bg-[var(--panel)] p-0.5 text-[11.5px]">
          <button
            type="button"
            onClick={() => setViewMode("list")}
            className={`px-2 py-0.5 rounded-md inline-flex items-center gap-1 transition ${
              viewMode === "list"
                ? "bg-[var(--accent-soft)] text-[var(--accent)] font-semibold"
                : "text-[var(--muted)]"
            }`}
          >
            <List className="w-3.5 h-3.5" />
            列表
          </button>
          <button
            type="button"
            onClick={() => setViewMode("board")}
            className={`px-2 py-0.5 rounded-md inline-flex items-center gap-1 transition ${
              viewMode === "board"
                ? "bg-[var(--accent-soft)] text-[var(--accent)] font-semibold"
                : "text-[var(--muted)]"
            }`}
          >
            <KanbanSquare className="w-3.5 h-3.5" />
            看板
          </button>
        </div>
      </div>

      {/* Inline Quick-Create Row */}
      {canWrite && (
        <form
          onSubmit={async (e) => {
            e.preventDefault();
            if (!quickTitle.trim() || submitting) return;
            setSubmitting(true);
            try {
              await onQuickCreate(quickTitle.trim());
              setQuickTitle("");
            } catch (err) {
              notifyToast(err instanceof Error ? err.message : "快速创建失败", "error");
            } finally {
              setSubmitting(false);
            }
          }}
          className="px-4 py-2 border-b border-[var(--line)] flex items-center gap-2 bg-[var(--panel)]"
        >
          <Plus className="w-3.5 h-3.5 text-[var(--accent)] shrink-0" />
          <input
            value={quickTitle}
            onChange={(e) => setQuickTitle(e.target.value)}
            placeholder={quickPlaceholder}
            className="flex-1 bg-transparent text-[12.5px] outline-none placeholder:text-[var(--muted)]"
          />
          {quickTitle.trim() && (
            <button
              type="submit"
              disabled={submitting}
              className="studio-btn-primary !h-7 !px-2.5 !text-[11.5px]"
            >
              回车创建
            </button>
          )}
        </form>
      )}

      {items.length === 0 ? (
        <div className="py-12 text-center text-[12.5px] text-[var(--muted)]">{emptyLabel}</div>
      ) : viewMode === "list" ? (
        <div className="divide-y divide-[var(--line)]">
          {items.map((wi) => (
            <div
              key={wi.id}
              className="px-4 py-2.5 flex items-center justify-between gap-3 hover:bg-[var(--surface-subtle)]/60"
            >
              <button
                type="button"
                onClick={() => onOpenItem(wi.id)}
                className="flex items-center gap-2.5 min-w-0 flex-1 text-left"
              >
                <span className="font-mono text-[11.5px] text-[var(--muted)] shrink-0">
                  {wi.id}
                </span>
                <PriorityBadge priority={wi.priority} />
                <span className="font-medium text-[13px] truncate">{wi.title}</span>
              </button>
              <div className="flex items-center gap-2 shrink-0">
                <StatusBadge
                  status={wi.status}
                  context={wi.itemType === "bug" ? "bug" : "default"}
                />
                <span className="text-[11.5px] text-[var(--muted)] hidden sm:inline">
                  {wi.assignee}
                </span>
                {canWrite && (
                  <button
                    type="button"
                    title={removeLabel}
                    onClick={() => void onRemoveItem(wi)}
                    className="studio-btn-ghost !h-7 !px-2 !text-[11.5px] text-[var(--muted)] hover:text-rose-600"
                  >
                    <X className="w-3.5 h-3.5" />
                  </button>
                )}
              </div>
            </div>
          ))}
        </div>
      ) : (
        <div className="p-3 grid grid-cols-1 md:grid-cols-2 xl:grid-cols-4 gap-3 bg-[var(--canvas-bg)]">
          {BOARD_COLS.map((col) => {
            const colItems = items.filter((w) => normalizeCollectionBucket(w.status) === col.id);
            return (
              <div
                key={col.id}
                className="rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)] p-2.5 space-y-2 min-h-[220px]"
              >
                <div className="flex items-center justify-between px-1 text-[12px] font-semibold">
                  <span className="flex items-center gap-1.5">
                    <span className={`w-2 h-2 rounded-full ${col.dot}`} />
                    {col.label}
                  </span>
                  <span className="font-mono text-[11px] text-[var(--muted)]">
                    {colItems.length}
                  </span>
                </div>
                {colItems.map((wi) => (
                  <div
                    key={wi.id}
                    onClick={() => onOpenItem(wi.id)}
                    className="p-2.5 rounded-lg border border-[var(--line)] bg-[var(--panel)] hover:border-[var(--line-strong)] cursor-pointer space-y-1.5"
                  >
                    <div className="flex items-center justify-between text-[10.5px]">
                      <span className="font-mono text-[var(--muted)]">{wi.id}</span>
                      <PriorityBadge priority={wi.priority} />
                    </div>
                    <div className="text-[12.5px] font-medium line-clamp-2">{wi.title}</div>
                    <div className="text-[11px] text-[var(--muted)] flex justify-between">
                      <span className="truncate">{wi.assignee}</span>
                      <span>{wi.estimateHours}h</span>
                    </div>
                  </div>
                ))}
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}

export function AssignWorkItemsModal({
  open,
  onClose,
  title,
  items,
  onAssign,
}: {
  open: boolean;
  onClose: () => void;
  title: string;
  items: WorkItem[];
  onAssign: (item: WorkItem) => Promise<void>;
}) {
  const [query, setQuery] = useState("");
  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return items;
    return items.filter(
      (w) =>
        w.id.toLowerCase().includes(q) ||
        w.title.toLowerCase().includes(q) ||
        w.assignee.toLowerCase().includes(q)
    );
  }, [items, query]);

  return (
    <ModalShell open={open} onClose={onClose} title={title} maxWidth="max-w-lg">
      <div className="space-y-3">
        <div className="relative">
          <Search className="w-3.5 h-3.5 text-[var(--muted)] absolute left-2.5 top-1/2 -translate-y-1/2" />
          <input
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="搜索工单编号、标题或负责人..."
            className="studio-input !pl-8 w-full"
          />
        </div>
        <div className="divide-y divide-[var(--line)] max-h-80 overflow-y-auto">
          {filtered.length === 0 ? (
            <div className="py-10 text-center text-[12px] text-[var(--muted)]">
              暂无可关联的未加入工作项
            </div>
          ) : (
            filtered.map((wi) => (
              <div key={wi.id} className="py-2.5 flex items-center justify-between gap-2">
                <div className="min-w-0 flex items-center gap-2">
                  <span className="font-mono text-[11px] text-[var(--muted)] shrink-0">
                    {wi.id}
                  </span>
                  <PriorityBadge priority={wi.priority} />
                  <span className="font-medium text-[12.5px] truncate">{wi.title}</span>
                </div>
                <button
                  type="button"
                  onClick={() => onAssign(wi)}
                  className="studio-btn-secondary !h-7 !px-2.5 shrink-0"
                >
                  + 移入
                </button>
              </div>
            ))
          )}
        </div>
      </div>
    </ModalShell>
  );
}
