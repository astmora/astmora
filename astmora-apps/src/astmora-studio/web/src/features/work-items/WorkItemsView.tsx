import { memo, useCallback, useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  DndContext,
  DragOverlay,
  PointerSensor,
  useDraggable,
  useDroppable,
  useSensor,
  useSensors,
  type DragEndEvent,
  type DragStartEvent,
} from "@dnd-kit/core";
import {
  createColumnHelper,
  flexRender,
  getCoreRowModel,
  getSortedRowModel,
  useReactTable,
  type SortingState,
} from "@tanstack/react-table";
import {
  ArrowDown,
  ArrowUp,
  BookmarkPlus,
  Calendar,
  ChevronLeft,
  ChevronRight,
  GanttChartSquare,
  KanbanSquare,
  List,
  Plus,
  Search,
  Table2,
  Trash2,
  UserCheck,
} from "lucide-react";
import { EmptyState, ModalShell, PageHeader, PriorityBadge, StatusBadge } from "@/components/ui";
import { apiClient, HttpError } from "@/lib/apiClient";
import { confirmDialog, notifyToast } from "@/stores/feedbackStore";
import { useWorkbenchStore } from "@/stores/workbenchStore";
import type { SavedView, WorkItem, WorkItemType } from "@/types";

type ViewLayout = "kanban" | "list" | "table" | "calendar" | "gantt";
type GroupByMode = "status" | "priority" | "assignee" | "cycle" | "module";

const STATUS_COLS = [
  { id: "todo", label: "待办", dot: "bg-slate-400" },
  { id: "in_progress", label: "开发中", dot: "bg-sky-500" },
  { id: "in_review", label: "评审/回归中", dot: "bg-amber-500" },
  { id: "done", label: "已完成", dot: "bg-emerald-500" },
];

const TYPE_LABELS: Record<string, string> = {
  story: "需求",
  bug: "缺陷",
  task: "任务",
  sub_item: "子任务",
};

function normalizeStatus(status: string): string {
  if (status === "active") return "todo";
  if (status === "confirmed") return "in_progress";
  if (status === "resolved") return "in_review";
  if (status === "closed") return "done";
  return STATUS_COLS.some((c) => c.id === status) ? status : "todo";
}

function mapColToItemStatus(itemType: string, colId: string): string {
  if (itemType === "bug") {
    if (colId === "todo") return "active";
    if (colId === "in_progress") return "confirmed";
    if (colId === "in_review") return "resolved";
    return "closed";
  }
  return colId;
}

function shiftIsoDate(dateStr: string, deltaDays: number): string {
  const d = new Date(`${dateStr.slice(0, 10)}T00:00:00Z`);
  if (Number.isNaN(d.getTime())) return dateStr.slice(0, 10);
  d.setUTCDate(d.getUTCDate() + deltaDays);
  return d.toISOString().slice(0, 10);
}

function KanbanCardContent({
  item,
  selected,
  subDone,
  subTotal,
  onToggleSelect,
}: {
  item: WorkItem;
  selected: boolean;
  subDone: number;
  subTotal: number;
  onToggleSelect?: () => void;
}) {
  return (
    <>
      <div className="flex items-center justify-between gap-2 text-[11px]">
        <div className="flex items-center gap-1.5">
          <input
            type="checkbox"
            checked={selected}
            readOnly={!onToggleSelect}
            onClick={(e) => e.stopPropagation()}
            onChange={onToggleSelect}
            className="accent-[var(--accent)]"
          />
          <span className="font-mono text-[var(--muted)]">{item.id}</span>
        </div>
        <div className="flex items-center gap-1.5">
          <span
            className={`px-1.5 py-0.5 rounded-md border text-[10.5px] font-medium ${
              item.itemType === "bug"
                ? "bg-rose-500/10 text-rose-700 dark:text-rose-300 border-rose-500/20"
                : "bg-[var(--surface-subtle)] text-[var(--muted)] border-[var(--line)]"
            }`}
          >
            {TYPE_LABELS[item.itemType] ?? item.itemType}
          </span>
          <PriorityBadge priority={item.priority} />
        </div>
      </div>

      <div className="font-semibold text-[13px] text-[var(--text)] line-clamp-2">{item.title}</div>

      {subTotal > 0 && (
        <div className="flex items-center gap-2 text-[11px] text-[var(--muted)]">
          <div className="flex-1 h-1 rounded-full bg-[var(--surface-subtle)] overflow-hidden">
            <div
              className="h-full bg-[var(--accent)]"
              style={{ width: `${Math.round((subDone * 100) / subTotal)}%` }}
            />
          </div>
          <span className="tabular-nums">
            {subDone}/{subTotal}
          </span>
        </div>
      )}

      <div className="flex items-center justify-between text-[11.5px] text-[var(--muted)] pt-0.5">
        <span className="truncate">{item.assignee}</span>
        <span className="shrink-0">
          {item.dueDate ? item.dueDate.slice(0, 10) : `${item.estimateHours}h`}
        </span>
      </div>
    </>
  );
}

const DraggableCard = memo(function DraggableCard({
  item,
  index,
  totalInCol,
  canWrite,
  selected,
  subDone,
  subTotal,
  onToggleSelect,
  onReorderInCol,
  onOpen,
}: {
  item: WorkItem;
  index: number;
  totalInCol: number;
  canWrite: boolean;
  selected: boolean;
  subDone: number;
  subTotal: number;
  onToggleSelect: (id: string) => void;
  onReorderInCol?: (itemId: string, delta: -1 | 1) => void;
  onOpen: (id: string) => void;
}) {
  const { attributes, listeners, setNodeRef: setDragRef, isDragging } = useDraggable({
    id: item.id,
    disabled: !canWrite,
  });
  const { setNodeRef: setDropRef, isOver } = useDroppable({
    id: `card:${item.id}`,
  });

  const setRefs = (el: HTMLDivElement | null) => {
    setDragRef(el);
    setDropRef(el);
  };

  return (
    <div
      ref={setRefs}
      {...listeners}
      {...attributes}
      onClick={() => onOpen(item.id)}
      className={`group/kcard relative p-3.5 rounded-xl border bg-[var(--panel)] space-y-2 ${
        canWrite ? "cursor-grab active:cursor-grabbing" : "cursor-pointer"
      } hover:border-[var(--line-strong)] transition-colors select-none touch-none ${
        selected ? "border-[var(--accent)] ring-1 ring-[var(--accent)]" : "border-[var(--line)]"
      } ${isOver && !isDragging ? "ring-2 ring-[var(--accent)]/60 border-[var(--accent)]" : ""} ${
        isDragging ? "opacity-35 border-dashed border-[var(--accent)]" : ""
      }`}
    >
      {canWrite && onReorderInCol && totalInCol > 1 && (
        <div
          onClick={(e) => e.stopPropagation()}
          className="opacity-0 group-hover/kcard:opacity-100 absolute right-2 top-2 z-10 inline-flex items-center gap-0.5 rounded-md border border-[var(--line)] bg-[var(--panel)]/95 p-0.5 shadow-xs transition"
        >
          <button
            type="button"
            disabled={index === 0}
            title="同列上移"
            onClick={() => onReorderInCol(item.id, -1)}
            className="p-0.5 rounded hover:bg-[var(--surface-subtle)] text-[var(--muted)] hover:text-[var(--text)] disabled:opacity-25"
          >
            <ArrowUp className="w-3 h-3" />
          </button>
          <button
            type="button"
            disabled={index === totalInCol - 1}
            title="同列下移"
            onClick={() => onReorderInCol(item.id, 1)}
            className="p-0.5 rounded hover:bg-[var(--surface-subtle)] text-[var(--muted)] hover:text-[var(--text)] disabled:opacity-25"
          >
            <ArrowDown className="w-3 h-3" />
          </button>
        </div>
      )}
      <KanbanCardContent
        item={item}
        selected={selected}
        subDone={subDone}
        subTotal={subTotal}
        onToggleSelect={() => onToggleSelect(item.id)}
      />
    </div>
  );
});

const DroppableColumn = memo(function DroppableColumn({
  id,
  label,
  dot,
  items,
  canWrite,
  subStatsMap,
  selectedSet,
  onToggleSelect,
  onReorderInCol,
  onQuickAdd,
  onOpen,
}: {
  id: string;
  label: string;
  dot: string;
  items: WorkItem[];
  canWrite: boolean;
  subStatsMap: Map<string, { done: number; total: number }>;
  selectedSet: Set<string>;
  onToggleSelect: (id: string) => void;
  onReorderInCol: (colId: string, itemId: string, delta: -1 | 1) => void;
  onQuickAdd: (groupId: string, title: string) => Promise<void>;
  onOpen: (id: string) => void;
}) {
  const { setNodeRef, isOver } = useDroppable({ id });
  const [adding, setAdding] = useState(false);
  const [quickTitle, setQuickTitle] = useState("");

  return (
    <div
      ref={setNodeRef}
      className={`rounded-xl border p-3 flex flex-col gap-2.5 min-h-[440px] transition-colors ${
        isOver
          ? "border-[var(--accent)] bg-[var(--accent-soft)]"
          : "border-[var(--line)] bg-[var(--surface-subtle)]"
      }`}
    >
      <div className="flex items-center justify-between px-1 pb-1">
        <span className="font-semibold text-[12.5px] flex items-center gap-2 truncate">
          <span className={`w-2 h-2 rounded-full shrink-0 ${dot}`} />
          <span className="truncate">{label}</span>
        </span>
        <span className="px-2 py-0.5 rounded-md bg-[var(--panel)] border border-[var(--line)] text-[11px] text-[var(--muted)] tabular-nums">
          {items.length}
        </span>
      </div>

      <div className="space-y-2 flex-1">
        {items.map((wi, idx) => {
          const stats = subStatsMap.get(wi.id);
          return (
            <DraggableCard
              key={wi.id}
              item={wi}
              index={idx}
              totalInCol={items.length}
              canWrite={canWrite}
              selected={selectedSet.has(wi.id)}
              subDone={stats?.done ?? 0}
              subTotal={stats?.total ?? 0}
              onToggleSelect={onToggleSelect}
              onReorderInCol={(itemId, delta) => onReorderInCol(id, itemId, delta)}
              onOpen={onOpen}
            />
          );
        })}
      </div>

      {canWrite && (adding ? (
        <form
          onSubmit={async (e) => {
            e.preventDefault();
            if (!quickTitle.trim()) return;
            await onQuickAdd(id, quickTitle.trim());
            setQuickTitle("");
            setAdding(false);
          }}
          className="space-y-1.5"
        >
          <input
            autoFocus
            value={quickTitle}
            onChange={(e) => setQuickTitle(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Escape") setAdding(false);
            }}
            placeholder="输入标题后回车创建..."
            className="studio-input w-full !h-8 !text-[12px]"
          />
          <div className="flex justify-end gap-1.5">
            <button
              type="button"
              onClick={() => setAdding(false)}
              className="studio-btn-ghost !h-7 !text-[11.5px]"
            >
              取消
            </button>
            <button type="submit" className="studio-btn-primary !h-7 !text-[11.5px]">
              添加
            </button>
          </div>
        </form>
      ) : (
        <button
          type="button"
          onClick={() => setAdding(true)}
          className="w-full py-1.5 rounded-lg text-[12px] text-[var(--muted)] hover:bg-[var(--panel)] hover:text-[var(--text)] flex items-center justify-center gap-1 transition"
        >
          <Plus className="w-3.5 h-3.5" />
          速建工作项
        </button>
      ))}
    </div>
  );
});

const colHelper = createColumnHelper<WorkItem>();

export function WorkItemsView() {
  const qc = useQueryClient();
  const projectId = useWorkbenchStore((s) => s.selectedProjectId);
  const selectedEpicId = useWorkbenchStore((s) => s.selectedEpicId);
  const canWrite = useWorkbenchStore((s) => s.canWrite);
  const openDrawer = useWorkbenchStore((s) => s.openDrawer);
  const pendingSavedView = useWorkbenchStore((s) => s.pendingSavedView);
  const clearPendingSavedView = useWorkbenchStore((s) => s.clearPendingSavedView);

  const [layout, setLayout] = useState<ViewLayout>("kanban");
  const [groupBy, setGroupBy] = useState<GroupByMode>("status");
  const [searchQ, setSearchQ] = useState("");
  const [epicFilter, setEpicFilter] = useState("all");
  const [typeFilter, setTypeFilter] = useState("all");
  const [priorityFilter, setPriorityFilter] = useState("all");
  const [cycleFilter, setCycleFilter] = useState("all");
  const [moduleFilter, setModuleFilter] = useState("all");
  const [onlyMine, setOnlyMine] = useState(false);
  const [includeSubItems, setIncludeSubItems] = useState(false);

  const [selectedIds, setSelectedIds] = useState<string[]>([]);
  const [activeDragId, setActiveDragId] = useState<string | null>(null);
  const [sorting, setSorting] = useState<SortingState>([]);

  const [createOpen, setCreateOpen] = useState(false);
  const [saveViewOpen, setSaveViewOpen] = useState(false);
  const [newTitle, setNewTitle] = useState("");
  const [newType, setNewType] = useState<WorkItemType>("story");
  const [newPriority, setNewPriority] = useState("P1");
  const [newAssignee, setNewAssignee] = useState("待认领");
  const [newStart, setNewStart] = useState("");
  const [newDue, setNewDue] = useState("");
  const [newCycleId, setNewCycleId] = useState("");
  const [newModuleId, setNewModuleId] = useState("");
  const [newHours, setNewHours] = useState("4");
  const [viewName, setViewName] = useState("");
  const [bannerError, setBannerError] = useState<string | null>(null);
  const [calendarMonth, setCalendarMonth] = useState(() => {
    const now = new Date();
    return { year: now.getFullYear(), month: now.getMonth() };
  });
  const [ganttOffsetDays, setGanttOffsetDays] = useState(-5);
  const [ganttSpanDays, setGanttSpanDays] = useState<14 | 28>(28);

  const sensors = useSensors(useSensor(PointerSensor, { activationConstraint: { distance: 4 } }));

  const applyViewConfig = useCallback((sv: SavedView) => {
    setLayout(sv.layout as ViewLayout);
    if (sv.groupBy) setGroupBy(sv.groupBy as GroupByMode);
    try {
      const p = JSON.parse(sv.filtersJson || "{}") as {
        typeFilter?: string;
        priorityFilter?: string;
        cycleFilter?: string;
        moduleFilter?: string;
      };
      setTypeFilter(p.typeFilter ?? "all");
      setPriorityFilter(p.priorityFilter ?? "all");
      setCycleFilter(p.cycleFilter !== undefined ? p.cycleFilter : "all");
      setModuleFilter(p.moduleFilter ?? "all");
    } catch {
      // ignore invalid filter JSON
    }
  }, []);

  useEffect(() => {
    if (pendingSavedView) {
      applyViewConfig(pendingSavedView);
      clearPendingSavedView();
    }
  }, [pendingSavedView, applyViewConfig, clearPendingSavedView]);

  useEffect(() => {
    const onQuick = () => setCreateOpen(true);
    window.addEventListener("studio:create-work-item", onQuick);
    return () => window.removeEventListener("studio:create-work-item", onQuick);
  }, []);

  const { data: workspace } = useQuery({
    queryKey: ["workspace", projectId],
    queryFn: () => apiClient.getWorkspace(projectId),
    enabled: Boolean(projectId),
  });

  const { data: itemsData } = useQuery({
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

  const { data: viewsData } = useQuery({
    queryKey: ["savedViews", projectId],
    queryFn: () => apiClient.listSavedViews(projectId),
    enabled: Boolean(projectId),
  });

  const { data: membersData } = useQuery({
    queryKey: ["members"],
    queryFn: () => apiClient.listMembers(),
  });

  const { data: meData } = useQuery({
    queryKey: ["authMe"],
    queryFn: () => apiClient.me(),
  });

  const myIdentities = useMemo(() => {
    const a = meData?.actor;
    return [a?.actorName, a?.handle, a?.actorId]
      .filter(Boolean)
      .map((s) => String(s).trim().toLowerCase());
  }, [meData?.actor]);

  const allItems = itemsData?.workItems ?? [];
  const epics = workspace?.epics ?? [];
  const cycles = cyclesData?.cycles ?? [];
  const modules = modulesData?.modules ?? [];
  const savedViews = viewsData?.views ?? [];
  const members = membersData?.members ?? [];

  const subStatsMap = useMemo(() => {
    const m = new Map<string, { done: number; total: number }>();
    for (const s of allItems) {
      if (!s.parentId) continue;
      const cur = m.get(s.parentId) ?? { done: 0, total: 0 };
      cur.total += 1;
      if (s.status === "done" || s.status === "closed") cur.done += 1;
      m.set(s.parentId, cur);
    }
    return m;
  }, [allItems]);

  const selectedSet = useMemo(() => new Set(selectedIds), [selectedIds]);
  const activeDragItem = useMemo(
    () => (activeDragId ? allItems.find((i) => i.id === activeDragId) ?? null : null),
    [allItems, activeDragId]
  );

  const toggleSelect = useCallback(
    (id: string) =>
      setSelectedIds((prev) =>
        prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]
      ),
    []
  );

  const handleOpenItem = useCallback(
    (id: string) => openDrawer({ type: "work_item", id }),
    [openDrawer]
  );

  const handleDragStart = useCallback((event: DragStartEvent) => {
    setActiveDragId(String(event.active.id));
  }, []);

  const items = useMemo(() => {
    const q = searchQ.trim().toLowerCase();
    return allItems.filter((w) => {
      if (!includeSubItems && w.itemType === "sub_item") return false;
      if (epicFilter === "__current__") {
        const curEid = selectedEpicId || workspace?.project?.activeEpicId || "";
        if (curEid && (w.epicId ?? "") !== curEid) return false;
      } else if (epicFilter !== "all" && (w.epicId ?? "") !== epicFilter) {
        return false;
      }
      if (typeFilter !== "all" && w.itemType !== typeFilter) return false;
      if (priorityFilter !== "all" && w.priority !== priorityFilter) return false;
      if (cycleFilter !== "all" && (w.cycleId ?? "") !== cycleFilter) return false;
      if (moduleFilter !== "all" && (w.moduleId ?? "") !== moduleFilter) return false;
      if (onlyMine && myIdentities.length > 0) {
        const who = (w.assignee || "").trim().toLowerCase();
        if (!myIdentities.includes(who)) return false;
      }
      if (
        q &&
        !w.title.toLowerCase().includes(q) &&
        !w.id.toLowerCase().includes(q) &&
        !w.assignee.toLowerCase().includes(q)
      ) {
        return false;
      }
      return true;
    });
  }, [
    allItems,
    includeSubItems,
    epicFilter,
    selectedEpicId,
    workspace?.project?.activeEpicId,
    typeFilter,
    priorityFilter,
    cycleFilter,
    moduleFilter,
    onlyMine,
    myIdentities,
    searchQ,
  ]);

  const groups = useMemo(() => {
    if (groupBy === "status") {
      return STATUS_COLS.map((c) => ({
        id: c.id,
        label: c.label,
        dot: c.dot,
        items: items.filter((i) => normalizeStatus(i.status) === c.id),
      }));
    }
    if (groupBy === "priority") {
      return ["P0", "P1", "P2"].map((p) => ({
        id: p,
        label: `${p} 优先级`,
        dot: p === "P0" ? "bg-rose-500" : p === "P1" ? "bg-amber-500" : "bg-slate-400",
        items: items.filter((i) => i.priority === p),
      }));
    }
    if (groupBy === "cycle") {
      const list = cycles.map((c) => ({
        id: c.id,
        label: c.name,
        dot: c.status === "active" ? "bg-emerald-500" : "bg-slate-400",
        items: items.filter((i) => i.cycleId === c.id),
      }));
      list.push({
        id: "__none__",
        label: "Backlog（未排期）",
        dot: "bg-zinc-400",
        items: items.filter((i) => !i.cycleId),
      });
      return list;
    }
    if (groupBy === "module") {
      const list = modules.map((m) => ({
        id: m.id,
        label: m.name,
        dot: "bg-sky-500",
        items: items.filter((i) => i.moduleId === m.id),
      }));
      list.push({
        id: "__none__",
        label: "未归属模块",
        dot: "bg-zinc-400",
        items: items.filter((i) => !i.moduleId),
      });
      return list;
    }
    const assignees = Array.from(new Set(items.map((i) => i.assignee || "待认领")));
    return (assignees.length ? assignees : ["待认领"]).map((name) => ({
      id: name,
      label: name,
      dot: "bg-[var(--accent)]",
      items: items.filter((i) => (i.assignee || "待认领") === name),
    }));
  }, [groupBy, items, cycles, modules]);

  const columns = useMemo(
    () => [
      colHelper.display({
        id: "sel",
        header: "",
        cell: (c) => (
          <input
            type="checkbox"
            checked={selectedIds.includes(c.row.original.id)}
            onClick={(e) => e.stopPropagation()}
            onChange={() =>
              setSelectedIds((prev) =>
                prev.includes(c.row.original.id)
                  ? prev.filter((x) => x !== c.row.original.id)
                  : [...prev, c.row.original.id]
              )
            }
            className="accent-[var(--accent)]"
          />
        ),
      }),
      colHelper.accessor("id", { header: "编号" }),
      colHelper.accessor("itemType", {
        header: "类型",
        cell: (c) => TYPE_LABELS[c.getValue()] ?? c.getValue(),
      }),
      colHelper.accessor("title", { header: "标题" }),
      colHelper.accessor("priority", {
        header: "优先级",
        cell: (c) => <PriorityBadge priority={c.getValue()} />,
      }),
      colHelper.accessor("status", {
        header: "状态",
        cell: (c) => (
          <StatusBadge
            status={c.getValue()}
            context={c.row.original.itemType === "bug" ? "bug" : "default"}
          />
        ),
      }),
      colHelper.accessor("assignee", { header: "负责人" }),
      colHelper.accessor("dueDate", {
        header: "截止日",
        cell: (c) => (c.getValue() ? String(c.getValue()).slice(0, 10) : "-"),
      }),
      colHelper.accessor("estimateHours", {
        header: "工时",
        cell: (c) => `${c.getValue()}h`,
      }),
    ],
    [selectedIds]
  );

  const table = useReactTable({
    data: items,
    columns,
    state: { sorting },
    onSortingChange: setSorting,
    getCoreRowModel: getCoreRowModel(),
    getSortedRowModel: getSortedRowModel(),
  });

  // Compute Gantt range (14-day or 28-day movable window)
  const ganttDays = useMemo(() => {
    const start = new Date();
    start.setDate(start.getDate() + ganttOffsetDays);
    return Array.from({ length: ganttSpanDays }, (_, idx) => {
      const d = new Date(start);
      d.setDate(start.getDate() + idx);
      return d.toISOString().slice(0, 10);
    });
  }, [ganttOffsetDays, ganttSpanDays]);

  // Compute real 7-column Mon-Sun month calendar grid
  const calendarGrid = useMemo(() => {
    const { year, month } = calendarMonth;
    const firstDay = new Date(year, month, 1);
    const startWeekday = (firstDay.getDay() + 6) % 7; // Mon=0 ... Sun=6
    const gridStart = new Date(year, month, 1 - startWeekday);
    const cells: { dateStr: string; dayNum: number; inMonth: boolean }[] = [];
    for (let i = 0; i < 42; i += 1) {
      const d = new Date(gridStart);
      d.setDate(gridStart.getDate() + i);
      const yyyy = d.getFullYear();
      const mm = String(d.getMonth() + 1).padStart(2, "0");
      const dd = String(d.getDate()).padStart(2, "0");
      cells.push({
        dateStr: `${yyyy}-${mm}-${dd}`,
        dayNum: d.getDate(),
        inMonth: d.getMonth() === month,
      });
    }
    return cells;
  }, [calendarMonth]);

  const itemsByDueDate = useMemo(() => {
    const map = new Map<string, WorkItem[]>();
    const unscheduled: WorkItem[] = [];
    for (const wi of items) {
      if (!wi.dueDate) {
        unscheduled.push(wi);
      } else {
        const key = wi.dueDate.slice(0, 10);
        const list = map.get(key) ?? [];
        list.push(wi);
        map.set(key, list);
      }
    }
    return { map, unscheduled };
  }, [items]);

  if (!projectId) {
    return (
      <EmptyState
        icon={<KanbanSquare className="w-5 h-5" />}
        title="未选择项目"
        description="请在左侧边栏选择一个项目以管理需求、任务与缺陷。"
      />
    );
  }

  const refresh = async () => {
    await qc.invalidateQueries({ queryKey: ["workItems", projectId] });
    await qc.invalidateQueries({ queryKey: ["workspace", projectId] });
    await qc.invalidateQueries({ queryKey: ["projects"] });
  };

  const quickCreateInGroup = async (groupId: string, title: string) => {
    const now = new Date().toISOString();
    await apiClient.upsertWorkItem(projectId, {
      id: `WI-${Date.now().toString(36).toUpperCase()}`,
      projectId,
      cycleId: groupBy === "cycle" && groupId !== "__none__" ? groupId : null,
      moduleId: groupBy === "module" && groupId !== "__none__" ? groupId : null,
      itemType: "story",
      title,
      description: "",
      role: "fullstack",
      priority: groupBy === "priority" ? groupId : "P1",
      status: groupBy === "status" ? groupId : "todo",
      assignee: groupBy === "assignee" ? groupId : "待认领",
      reporter: "速建",
      estimateHours: 4,
      dueDate: now.slice(0, 10),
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
    await refresh();
  };

  const optimisticPatchItem = async (item: WorkItem, patch: Partial<WorkItem>) => {
    const nextItem: WorkItem = { ...item, ...patch };
    const prevData = qc.getQueryData<{ workItems: WorkItem[] }>(["workItems", projectId]);
    setBannerError(null);
    qc.setQueryData<{ workItems: WorkItem[] }>(["workItems", projectId], (old) =>
      old ? { workItems: old.workItems.map((w) => (w.id === item.id ? nextItem : w)) } : old
    );
    try {
      const res = await apiClient.patchWorkItem(projectId, item.id, nextItem, item.version);
      qc.setQueryData<{ workItems: WorkItem[] }>(["workItems", projectId], (old) =>
        old ? { workItems: old.workItems.map((w) => (w.id === item.id ? res.workItem : w)) } : old
      );
      void qc.invalidateQueries({ queryKey: ["burndown", projectId] });
    } catch (err) {
      if (prevData) {
        qc.setQueryData(["workItems", projectId], prevData);
      }
      if (err instanceof HttpError && err.status === 409) {
        setBannerError(`工单 ${item.id} 发生并发修改冲突 (409)，已自动回滚并重新拉取最新数据。`);
      } else {
        setBannerError(err instanceof Error ? err.message : "更新失败，请重试");
      }
      await qc.invalidateQueries({ queryKey: ["workItems", projectId] });
    }
  };

  const persistColumnOrder = async (orderedColumnItems: WorkItem[]) => {
    const payload = orderedColumnItems.map((w, idx) => ({ id: w.id, sortOrder: idx + 1 }));
    const orderMap = new Map(payload.map((x) => [x.id, x.sortOrder]));
    qc.setQueryData<{ workItems: WorkItem[] }>(["workItems", projectId], (old) =>
      old
        ? {
            workItems: [...old.workItems]
              .map((w) => (orderMap.has(w.id) ? { ...w, sortOrder: orderMap.get(w.id)! } : w))
              .sort((a, b) => (a.sortOrder ?? 0) - (b.sortOrder ?? 0)),
          }
        : old
    );
    try {
      await apiClient.reorderWorkItems(projectId, payload);
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "排序保存失败", "error");
      await qc.invalidateQueries({ queryKey: ["workItems", projectId] });
    }
  };

  const handleReorderInCol = async (colId: string, itemId: string, delta: -1 | 1) => {
    const col = groups.find((g) => g.id === colId);
    if (!col) return;
    const idx = col.items.findIndex((i) => i.id === itemId);
    const nextIdx = idx + delta;
    if (idx < 0 || nextIdx < 0 || nextIdx >= col.items.length) return;
    const next = [...col.items];
    const [moved] = next.splice(idx, 1);
    next.splice(nextIdx, 0, moved);
    await persistColumnOrder(next);
  };

  const handleDragEnd = async (event: DragEndEvent) => {
    setActiveDragId(null);
    const { active, over } = event;
    if (!over) return;
    const activeId = String(active.id);
    const rawOverId = String(over.id);
    const item = allItems.find((i) => i.id === activeId);
    if (!item) return;

    // Resolve whether dropped onto a card or a column
    let targetGroup = rawOverId;
    let targetCardId: string | null = null;
    if (rawOverId.startsWith("card:")) {
      targetCardId = rawOverId.slice(5);
      if (targetCardId === activeId) return;
      const hostCol = groups.find((g) => g.items.some((x) => x.id === targetCardId));
      if (!hostCol) return;
      targetGroup = hostCol.id;
    }

    const sourceCol = groups.find((g) => g.items.some((x) => x.id === activeId));
    const destCol = groups.find((g) => g.id === targetGroup);

    // Intra-column reorder when dropped onto another card in the same column
    if (sourceCol && destCol && sourceCol.id === destCol.id) {
      if (!targetCardId) return;
      const list = [...sourceCol.items];
      const fromIdx = list.findIndex((x) => x.id === activeId);
      const toIdx = list.findIndex((x) => x.id === targetCardId);
      if (fromIdx < 0 || toIdx < 0 || fromIdx === toIdx) return;
      const [moved] = list.splice(fromIdx, 1);
      list.splice(toIdx, 0, moved);
      await persistColumnOrder(list);
      return;
    }

    let patch: Partial<WorkItem> | null = null;
    if (groupBy === "status") {
      if (normalizeStatus(item.status) === targetGroup) return;
      patch = { status: mapColToItemStatus(item.itemType, targetGroup) };
    } else if (groupBy === "priority") {
      if (item.priority === targetGroup) return;
      patch = { priority: targetGroup };
    } else if (groupBy === "cycle") {
      const nextCid = targetGroup === "__none__" ? null : targetGroup;
      if (item.cycleId === nextCid) return;
      patch = { cycleId: nextCid };
    } else if (groupBy === "module") {
      const nextMid = targetGroup === "__none__" ? null : targetGroup;
      if (item.moduleId === nextMid) return;
      patch = { moduleId: nextMid };
    } else if (groupBy === "assignee") {
      if (item.assignee === targetGroup) return;
      patch = { assignee: targetGroup };
    }

    if (!patch) return;
    await optimisticPatchItem(item, patch);
  };

  return (
    <div className="h-full flex flex-col">
      <PageHeader
        icon={<KanbanSquare className="w-4 h-4" />}
        title="工作项"
        count={items.length}
        tabs={
          <div className="inline-flex rounded-lg border border-[var(--line)] bg-[var(--surface-subtle)] p-0.5 text-[12px]">
            {[
              { id: "kanban", label: "看板", icon: <KanbanSquare className="w-3.5 h-3.5" /> },
              { id: "list", label: "列表", icon: <List className="w-3.5 h-3.5" /> },
              { id: "table", label: "多维表格", icon: <Table2 className="w-3.5 h-3.5" /> },
              { id: "calendar", label: "日历", icon: <Calendar className="w-3.5 h-3.5" /> },
              { id: "gantt", label: "甘特时间轴", icon: <GanttChartSquare className="w-3.5 h-3.5" /> },
            ].map((v) => (
              <button
                key={v.id}
                type="button"
                onClick={() => setLayout(v.id as ViewLayout)}
                className={`inline-flex items-center gap-1 px-2.5 py-1 rounded-md transition ${
                  layout === v.id
                    ? "bg-[var(--panel)] text-[var(--text)] font-medium shadow-xs"
                    : "text-[var(--muted)] hover:text-[var(--text)]"
                }`}
              >
                {v.icon}
                {v.label}
              </button>
            ))}
          </div>
        }
        actions={
          <>
            {canWrite && (
              <>
                <button
                  type="button"
                  onClick={() => setSaveViewOpen(true)}
                  className="studio-btn-secondary"
                >
                  <BookmarkPlus className="w-3.5 h-3.5 text-[var(--accent)]" />
                  存为视图
                </button>
                <button
                  type="button"
                  onClick={() => setCreateOpen(true)}
                  className="studio-btn-primary"
                  title="快捷键 C"
                >
                  <Plus className="w-3.5 h-3.5" />
                  新建工作项 (C)
                </button>
              </>
            )}
          </>
        }
      />

      {/* Multi-Filter & Group-By Bar */}
      <div className="px-6 py-2.5 border-b border-[var(--line)] bg-[var(--sidebar-bg)] flex flex-wrap items-center justify-between gap-2 text-[12px]">
        <div className="flex flex-wrap items-center gap-2">
          <div className="relative">
            <Search className="w-3.5 h-3.5 text-[var(--muted)] absolute left-2.5 top-2.5" />
            <input
              value={searchQ}
              onChange={(e) => setSearchQ(e.target.value)}
              placeholder="搜索编号 / 标题 / 负责人..."
              className="studio-input !h-8 pl-8 w-48 !text-[12px]"
            />
          </div>

          <select
            value={groupBy}
            onChange={(e) => setGroupBy(e.target.value as GroupByMode)}
            className="studio-select !h-8 !text-[12px]"
          >
            <option value="status">分组：按状态</option>
            <option value="priority">分组：按优先级</option>
            <option value="assignee">分组：按负责人</option>
            <option value="cycle">分组：按迭代周期</option>
            <option value="module">分组：按模块</option>
          </select>

          {epics.length > 0 && (
            <select
              value={epicFilter}
              onChange={(e) => setEpicFilter(e.target.value)}
              className="studio-select !h-8 !text-[12px]"
            >
              <option value="all">全部迭代 (Epic)</option>
              <option value="__current__">仅当前侧栏迭代</option>
              {epics.map((ep) => (
                <option key={ep.id} value={ep.id}>
                  {ep.name}
                </option>
              ))}
            </select>
          )}

          <select
            value={typeFilter}
            onChange={(e) => setTypeFilter(e.target.value)}
            className="studio-select !h-8 !text-[12px]"
          >
            <option value="all">全部类型</option>
            <option value="story">需求 Story</option>
            <option value="bug">缺陷 Bug</option>
            <option value="task">任务 Task</option>
          </select>

          <select
            value={priorityFilter}
            onChange={(e) => setPriorityFilter(e.target.value)}
            className="studio-select !h-8 !text-[12px]"
          >
            <option value="all">全部优先级</option>
            <option value="P0">P0</option>
            <option value="P1">P1</option>
            <option value="P2">P2</option>
          </select>

          <select
            value={cycleFilter}
            onChange={(e) => setCycleFilter(e.target.value)}
            className="studio-select !h-8 !text-[12px]"
          >
            <option value="all">全部周期</option>
            <option value="">未排周期</option>
            {cycles.map((c) => (
              <option key={c.id} value={c.id}>
                {c.name}
              </option>
            ))}
          </select>

          <select
            value={moduleFilter}
            onChange={(e) => setModuleFilter(e.target.value)}
            className="studio-select !h-8 !text-[12px]"
          >
            <option value="all">全部模块</option>
            {modules.map((m) => (
              <option key={m.id} value={m.id}>
                {m.name}
              </option>
            ))}
          </select>

          <button
            type="button"
            onClick={() => setOnlyMine((v) => !v)}
            className={`inline-flex items-center gap-1 px-2.5 h-8 rounded-lg border text-[12px] font-medium transition ${
              onlyMine
                ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--accent)]"
                : "border-[var(--line)] bg-[var(--panel)] text-[var(--muted)] hover:text-[var(--text)]"
            }`}
          >
            <UserCheck className="w-3.5 h-3.5" />
            指派给我
          </button>

          <label className="inline-flex items-center gap-1.5 text-[var(--muted)] ml-1 cursor-pointer">
            <input
              type="checkbox"
              checked={includeSubItems}
              onChange={(e) => setIncludeSubItems(e.target.checked)}
              className="accent-[var(--accent)]"
            />
            显示子任务
          </label>
        </div>

        {savedViews.length > 0 && (
          <div className="flex flex-wrap items-center gap-1.5">
            {savedViews.map((sv) => (
              <span
                key={sv.id}
                className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full border border-[var(--line)] bg-[var(--panel)]"
              >
                <button
                  type="button"
                  onClick={() => applyViewConfig(sv)}
                  className="hover:text-[var(--accent)] font-medium"
                >
                  {sv.name}
                </button>
                <button
                  type="button"
                  onClick={async () => {
                    await apiClient.deleteSavedView(projectId, sv.id);
                    await qc.invalidateQueries({ queryKey: ["savedViews", projectId] });
                  }}
                  className="text-[var(--muted)] hover:text-rose-600"
                >
                  <Trash2 className="w-3 h-3" />
                </button>
              </span>
            ))}
          </div>
        )}
      </div>

      {/* Conflict / Error Banner */}
      {bannerError && (
        <div className="px-6 py-2 bg-amber-500/12 border-b border-amber-500/35 text-amber-800 dark:text-amber-200 flex items-center justify-between gap-2 text-[12px]">
          <span>{bannerError}</span>
          <button
            type="button"
            onClick={() => {
              setBannerError(null);
              void refresh();
            }}
            className="studio-btn-secondary !h-7 !px-2.5"
          >
            刷新并关闭
          </button>
        </div>
      )}

      {/* Batch Multi-Select Bar */}
      {selectedIds.length > 0 && (
        <div className="px-6 py-2 bg-[var(--accent-soft)] border-b border-[var(--accent)]/25 flex flex-wrap items-center justify-between gap-2 text-[12px]">
          <span className="font-semibold text-[var(--accent)]">
            已选中 {selectedIds.length} 个工作项
          </span>
          <div className="flex items-center gap-2">
            <select
              defaultValue=""
              onChange={async (e) => {
                const st = e.target.value;
                if (!st) return;
                for (const id of selectedIds) {
                  const target = allItems.find((w) => w.id === id);
                  if (target) {
                    await apiClient.patchWorkItem(
                      projectId,
                      id,
                      { ...target, status: mapColToItemStatus(target.itemType, st) },
                      target.version
                    );
                  }
                }
                setSelectedIds([]);
                await refresh();
              }}
              className="studio-select !h-7 !text-[12px]"
            >
              <option value="">批量更改状态...</option>
              <option value="todo">待办</option>
              <option value="in_progress">开发中</option>
              <option value="in_review">评审中</option>
              <option value="done">已完成</option>
            </select>

            <select
              defaultValue=""
              onChange={async (e) => {
                const cid = e.target.value;
                if (!cid) return;
                for (const id of selectedIds) {
                  const target = allItems.find((w) => w.id === id);
                  if (target) {
                    await apiClient.patchWorkItem(
                      projectId,
                      id,
                      { ...target, cycleId: cid === "__none__" ? null : cid },
                      target.version
                    );
                  }
                }
                setSelectedIds([]);
                await refresh();
              }}
              className="studio-select !h-7 !text-[12px]"
            >
              <option value="">批量移入周期...</option>
              <option value="__none__">移出周期</option>
              {cycles.map((c) => (
                <option key={c.id} value={c.id}>
                  {c.name}
                </option>
              ))}
            </select>

            {canWrite && (
              <button
                type="button"
                onClick={async () => {
                  const ok = await confirmDialog({
                    title: `批量移入回收站 (${selectedIds.length} 项)`,
                    description: "选中的工作项将被移入回收站，后续可在回收站恢复。",
                    confirmLabel: "移入回收站",
                    danger: true,
                  });
                  if (!ok) return;
                  try {
                    for (const id of selectedIds) {
                      await apiClient.deleteWorkItem(projectId, id);
                    }
                    notifyToast(`已将 ${selectedIds.length} 项移入回收站`, "success");
                    setSelectedIds([]);
                    await refresh();
                  } catch (err) {
                    notifyToast(err instanceof Error ? err.message : "批量删除失败", "error");
                  }
                }}
                className="studio-btn-ghost !h-7 text-rose-600 dark:text-rose-400 hover:!bg-rose-500/10"
              >
                <Trash2 className="w-3.5 h-3.5" />
                批量删除
              </button>
            )}

            <button
              type="button"
              onClick={() => setSelectedIds([])}
              className="studio-btn-ghost !h-7"
            >
              取消选择
            </button>
          </div>
        </div>
      )}

      <div className="flex-1 min-h-0 overflow-auto p-6">
        {layout === "kanban" && (
          <DndContext
            sensors={sensors}
            onDragStart={handleDragStart}
            onDragCancel={() => setActiveDragId(null)}
            onDragEnd={handleDragEnd}
          >
            <div className="grid grid-cols-1 md:grid-cols-2 xl:grid-cols-4 gap-4">
              {groups.map((col) => (
                <DroppableColumn
                  key={col.id}
                  id={col.id}
                  label={col.label}
                  dot={col.dot}
                  items={col.items}
                  canWrite={canWrite}
                  subStatsMap={subStatsMap}
                  selectedSet={selectedSet}
                  onToggleSelect={toggleSelect}
                  onReorderInCol={(cid, wid, delta) => void handleReorderInCol(cid, wid, delta)}
                  onQuickAdd={quickCreateInGroup}
                  onOpen={handleOpenItem}
                />
              ))}
            </div>
            <DragOverlay dropAnimation={null}>
              {activeDragItem ? (
                <div className="p-3.5 rounded-xl border border-[var(--accent)] bg-[var(--panel)] shadow-2xl ring-2 ring-[var(--accent)]/40 space-y-2 w-[280px] pointer-events-none select-none will-change-transform cursor-grabbing">
                  <KanbanCardContent
                    item={activeDragItem}
                    selected={selectedSet.has(activeDragItem.id)}
                    subDone={subStatsMap.get(activeDragItem.id)?.done ?? 0}
                    subTotal={subStatsMap.get(activeDragItem.id)?.total ?? 0}
                  />
                </div>
              ) : null}
            </DragOverlay>
          </DndContext>
        )}

        {layout === "list" && (
          <div className="space-y-4">
            {groups.map((col) => (
              <div
                key={col.id}
                className="rounded-xl border border-[var(--line)] bg-[var(--panel)] overflow-hidden"
              >
                <div className="px-4 py-2.5 bg-[var(--surface-subtle)] border-b border-[var(--line)] font-semibold flex items-center justify-between">
                  <span className="flex items-center gap-2">
                    <span className={`w-2 h-2 rounded-full ${col.dot}`} />
                    {col.label}
                  </span>
                  <span className="text-[12px] text-[var(--muted)]">{col.items.length}</span>
                </div>
                <div className="divide-y divide-[var(--line)]">
                  {col.items.length === 0 ? (
                    <div className="px-4 py-4 text-[12px] text-[var(--muted)]">暂无工作项</div>
                  ) : (
                    col.items.map((wi) => (
                      <div
                        key={wi.id}
                        onClick={() => openDrawer({ type: "work_item", id: wi.id })}
                        className="px-4 py-3 hover:bg-[var(--surface-subtle)] flex items-center justify-between gap-4 cursor-pointer transition"
                      >
                        <div className="flex items-center gap-2.5 min-w-0">
                          <input
                            type="checkbox"
                            checked={selectedIds.includes(wi.id)}
                            onClick={(e) => e.stopPropagation()}
                            onChange={() => toggleSelect(wi.id)}
                            className="accent-[var(--accent)]"
                          />
                          <span className="font-mono text-[11.5px] text-[var(--muted)] shrink-0">
                            {wi.id}
                          </span>
                          <PriorityBadge priority={wi.priority} />
                          <span className="font-medium text-[13px] truncate">{wi.title}</span>
                        </div>
                        <div className="flex items-center gap-3 shrink-0">
                          <StatusBadge
                            status={wi.status}
                            context={wi.itemType === "bug" ? "bug" : "default"}
                          />
                          <span className="text-[12px] text-[var(--muted)]">{wi.assignee}</span>
                        </div>
                      </div>
                    ))
                  )}
                </div>
              </div>
            ))}
          </div>
        )}

        {layout === "table" && (
          <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] overflow-x-auto">
            <table className="w-full text-left border-collapse">
              <thead>
                {table.getHeaderGroups().map((hg) => (
                  <tr
                    key={hg.id}
                    className="border-b border-[var(--line)] bg-[var(--surface-subtle)] text-[12px] text-[var(--muted)]"
                  >
                    {hg.headers.map((header) => (
                      <th
                        key={header.id}
                        onClick={header.column.getToggleSortingHandler()}
                        className="px-4 py-2.5 font-semibold cursor-pointer select-none"
                      >
                        {flexRender(header.column.columnDef.header, header.getContext())}
                      </th>
                    ))}
                  </tr>
                ))}
              </thead>
              <tbody className="divide-y divide-[var(--line)]">
                {table.getRowModel().rows.map((row) => (
                  <tr
                    key={row.id}
                    onClick={() => openDrawer({ type: "work_item", id: row.original.id })}
                    className="hover:bg-[var(--surface-subtle)] cursor-pointer transition"
                  >
                    {row.getVisibleCells().map((cell) => (
                      <td key={cell.id} className="px-4 py-3 text-[12.5px]">
                        {flexRender(cell.column.columnDef.cell, cell.getContext())}
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}

        {layout === "calendar" && (
          <div className="space-y-4">
            <div className="flex items-center justify-between gap-3">
              <div className="flex items-center gap-2">
                <button
                  type="button"
                  onClick={() =>
                    setCalendarMonth((prev) =>
                      prev.month === 0
                        ? { year: prev.year - 1, month: 11 }
                        : { year: prev.year, month: prev.month - 1 }
                    )
                  }
                  className="studio-btn-secondary !h-8 !px-2"
                >
                  <ChevronLeft className="w-4 h-4" />
                </button>
                <span className="font-semibold text-[14px] min-w-[116px] text-center tabular-nums">
                  {calendarMonth.year} 年 {String(calendarMonth.month + 1).padStart(2, "0")} 月
                </span>
                <button
                  type="button"
                  onClick={() =>
                    setCalendarMonth((prev) =>
                      prev.month === 11
                        ? { year: prev.year + 1, month: 0 }
                        : { year: prev.year, month: prev.month + 1 }
                    )
                  }
                  className="studio-btn-secondary !h-8 !px-2"
                >
                  <ChevronRight className="w-4 h-4" />
                </button>
                <button
                  type="button"
                  onClick={() => {
                    const now = new Date();
                    setCalendarMonth({ year: now.getFullYear(), month: now.getMonth() });
                  }}
                  className="studio-btn-ghost !h-8 !text-[12px]"
                >
                  回到今天
                </button>
              </div>
              <span className="text-[12px] text-[var(--muted)]">
                点击日期格子右上角 + 可快速排期新建工作项
              </span>
            </div>

            <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] overflow-hidden">
              <div className="grid grid-cols-7 border-b border-[var(--line)] bg-[var(--surface-subtle)] text-[11.5px] font-semibold text-[var(--muted)]">
                {["周一", "周二", "周三", "周四", "周五", "周六", "周日"].map((wd) => (
                  <div key={wd} className="px-3 py-2 text-center border-r border-[var(--line)] last:border-0">
                    {wd}
                  </div>
                ))}
              </div>
              <div className="grid grid-cols-7">
                {calendarGrid.map((cell) => {
                  const todayStr = new Date().toISOString().slice(0, 10);
                  const isToday = cell.dateStr === todayStr;
                  const dayItems = itemsByDueDate.map.get(cell.dateStr) ?? [];
                  return (
                    <div
                      key={cell.dateStr}
                      className={`min-h-[112px] p-2 border-r border-b border-[var(--line)] flex flex-col gap-1.5 group ${
                        !cell.inMonth ? "bg-[var(--surface-subtle)]/45 text-[var(--muted)]" : ""
                      } ${isToday ? "bg-[var(--accent-soft)]/35" : ""}`}
                    >
                      <div className="flex items-center justify-between text-[11.5px]">
                        <span
                          className={`inline-flex items-center justify-center w-6 h-6 rounded-full font-mono ${
                            isToday
                              ? "bg-[var(--accent)] text-white font-bold"
                              : cell.inMonth
                              ? "text-[var(--text)] font-medium"
                              : "text-[var(--muted)]"
                          }`}
                        >
                          {cell.dayNum}
                        </span>
                        <button
                          type="button"
                          title={`在 ${cell.dateStr} 新建工单`}
                          onClick={() => {
                            setNewStart(cell.dateStr);
                            setNewDue(cell.dateStr);
                            setCreateOpen(true);
                          }}
                          className="opacity-0 group-hover:opacity-100 p-0.5 rounded hover:bg-[var(--surface-subtle)] text-[var(--muted)] hover:text-[var(--accent)] transition"
                        >
                          <Plus className="w-3.5 h-3.5" />
                        </button>
                      </div>
                      <div className="space-y-1 flex-1">
                        {dayItems.map((wi) => {
                          const done = wi.status === "done" || wi.status === "closed";
                          const overdue = !done && cell.dateStr < todayStr;
                          return (
                            <button
                              key={wi.id}
                              type="button"
                              onClick={() => openDrawer({ type: "work_item", id: wi.id })}
                              className={`w-full text-left px-1.5 py-1 rounded-md text-[11px] truncate border transition ${
                                done
                                  ? "bg-emerald-500/10 border-emerald-500/20 text-emerald-700 dark:text-emerald-300 line-through"
                                  : overdue
                                  ? "bg-rose-500/12 border-rose-500/30 text-rose-700 dark:text-rose-300 font-medium"
                                  : wi.itemType === "bug"
                                  ? "bg-amber-500/12 border-amber-500/25 text-amber-800 dark:text-amber-300"
                                  : "bg-[var(--surface-subtle)] border-[var(--line)] hover:border-[var(--accent)] text-[var(--text)]"
                              }`}
                              title={`${wi.id} ${wi.title} (${wi.assignee})`}
                            >
                              {wi.title}
                            </button>
                          );
                        })}
                      </div>
                    </div>
                  );
                })}
              </div>
            </div>

            {itemsByDueDate.unscheduled.length > 0 && (
              <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] p-4 space-y-2.5">
                <div className="text-[12.5px] font-semibold flex items-center justify-between">
                  <span>未排截止日期 ({itemsByDueDate.unscheduled.length})</span>
                  <span className="text-[11px] text-[var(--muted)]">打开抽屉设置截止日期后自动上墙</span>
                </div>
                <div className="flex flex-wrap gap-2">
                  {itemsByDueDate.unscheduled.map((wi) => (
                    <button
                      key={wi.id}
                      type="button"
                      onClick={() => openDrawer({ type: "work_item", id: wi.id })}
                      className="px-2.5 py-1.5 rounded-lg border border-[var(--line)] bg-[var(--surface-subtle)] hover:border-[var(--accent)] text-[12px] flex items-center gap-2"
                    >
                      <span className="font-mono text-[11px] text-[var(--muted)]">{wi.id}</span>
                      <span className="max-w-[220px] truncate">{wi.title}</span>
                    </button>
                  ))}
                </div>
              </div>
            )}
          </div>
        )}

        {layout === "gantt" && (
          <div className="space-y-3">
            <div className="flex items-center justify-between gap-2 text-[12px]">
              <div className="flex items-center gap-1.5">
                <button
                  type="button"
                  onClick={() => setGanttOffsetDays((d) => d - 7)}
                  className="studio-btn-secondary !h-8"
                >
                  <ChevronLeft className="w-3.5 h-3.5" />
                  上一周
                </button>
                <button
                  type="button"
                  onClick={() => setGanttOffsetDays(-5)}
                  className="studio-btn-secondary !h-8"
                >
                  回到今天
                </button>
                <button
                  type="button"
                  onClick={() => setGanttOffsetDays((d) => d + 7)}
                  className="studio-btn-secondary !h-8"
                >
                  下一周
                  <ChevronRight className="w-3.5 h-3.5" />
                </button>
                <div className="inline-flex rounded-lg border border-[var(--line)] bg-[var(--surface-subtle)] p-0.5 ml-1">
                  {([14, 28] as const).map((span) => (
                    <button
                      key={span}
                      type="button"
                      onClick={() => setGanttSpanDays(span)}
                      className={`px-2 py-0.5 rounded-md text-[11.5px] transition ${
                        ganttSpanDays === span
                          ? "bg-[var(--panel)] text-[var(--accent)] font-semibold shadow-2xs"
                          : "text-[var(--muted)]"
                      }`}
                    >
                      {span === 14 ? "2 周" : "4 周"}
                    </button>
                  ))}
                </div>
              </div>
              <span className="text-[var(--muted)]">
                悬浮时间条可整体平移（‹/›）或独立延长/缩短截止日（-1d/+1d）
              </span>
            </div>

            <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] overflow-x-auto">
              <div className="min-w-[1120px]">
                {/* Gantt Header Dates */}
                <div className="flex border-b border-[var(--line)] bg-[var(--surface-subtle)] text-[11px] text-[var(--muted)] font-semibold">
                  <div className="w-64 shrink-0 px-4 py-2.5 border-r border-[var(--line)]">
                    工作项 / 负责人
                  </div>
                  <div
                    className="flex-1 grid"
                    style={{ gridTemplateColumns: `repeat(${ganttDays.length}, minmax(0, 1fr))` }}
                  >
                    {ganttDays.map((d) => {
                      const isToday = d === new Date().toISOString().slice(0, 10);
                      return (
                        <div
                          key={d}
                          className={`py-2.5 text-center border-r border-[var(--line)] last:border-0 ${
                            isToday ? "bg-[var(--accent-soft)] text-[var(--accent)] font-bold" : ""
                          }`}
                        >
                          {d.slice(5)}
                        </div>
                      );
                    })}
                  </div>
                </div>

                {/* Gantt Bars */}
                <div className="divide-y divide-[var(--line)]">
                  {items.map((wi) => {
                    const startStr = (wi.startDate || wi.createdAt).slice(0, 10);
                    const endStr = (wi.dueDate || wi.startDate || wi.createdAt).slice(0, 10);
                    const first = ganttDays[0];
                    const last = ganttDays[ganttDays.length - 1];
                    const startIdx = Math.max(
                      0,
                      ganttDays.findIndex((d) => d >= startStr)
                    );
                    let endIdx = ganttDays.findIndex((d) => d >= endStr);
                    if (endIdx < 0) {
                      endIdx =
                        endStr > last
                          ? ganttDays.length - 1
                          : Math.min(startIdx + 2, ganttDays.length - 1);
                    }
                    if (endIdx < startIdx) endIdx = startIdx;
                    const outOfWindow = endStr < first || startStr > last;
                    const leftPct = (startIdx / ganttDays.length) * 100;
                    const widthPct = Math.max(
                      100 / ganttDays.length,
                      ((endIdx - startIdx + 1) / ganttDays.length) * 100
                    );
                    const done = wi.status === "done" || wi.status === "closed";
                    const todayIdx = ganttDays.indexOf(new Date().toISOString().slice(0, 10));

                    return (
                      <div
                        key={wi.id}
                        onClick={() => openDrawer({ type: "work_item", id: wi.id })}
                        className="group flex items-center hover:bg-[var(--surface-subtle)]/60 cursor-pointer"
                      >
                        <div className="w-64 shrink-0 px-4 py-3 border-r border-[var(--line)] min-w-0">
                          <div className="font-medium text-[12.5px] truncate">{wi.title}</div>
                          <div className="text-[11px] text-[var(--muted)] flex items-center gap-2 mt-0.5">
                            <span className="font-mono">{wi.id}</span>
                            <span>{wi.assignee}</span>
                            <span className="font-mono text-[10px]">
                              {startStr.slice(5)}→{endStr.slice(5)}
                            </span>
                          </div>
                        </div>
                        <div className="flex-1 relative h-12 flex items-center">
                          {todayIdx >= 0 && (
                            <div
                              className="absolute top-0 bottom-0 w-px bg-[var(--accent)]/50 pointer-events-none"
                              style={{ left: `${((todayIdx + 0.5) / ganttDays.length) * 100}%` }}
                            />
                          )}
                          {!outOfWindow && (
                            <div
                              className={`absolute h-7 rounded-lg px-2 flex items-center justify-between gap-1 text-[11px] font-medium text-white shadow-xs ${
                                done
                                  ? "bg-emerald-600"
                                  : wi.itemType === "bug"
                                  ? "bg-rose-600"
                                  : "bg-[var(--accent)]"
                              }`}
                              style={{
                                left: `${startStr < first ? 0 : leftPct}%`,
                                width: `${Math.min(100 - (startStr < first ? 0 : leftPct), widthPct)}%`,
                              }}
                              title={`${wi.title} (${startStr} → ${endStr})`}
                            >
                              <button
                                type="button"
                                title="整体前移 1 天"
                                onClick={(e) => {
                                  e.stopPropagation();
                                  void optimisticPatchItem(wi, {
                                    startDate: shiftIsoDate(startStr, -1),
                                    dueDate: shiftIsoDate(endStr, -1),
                                  });
                                }}
                                className="opacity-0 group-hover:opacity-100 px-1 rounded hover:bg-black/25 shrink-0"
                              >
                                ‹
                              </button>
                              <span className="truncate flex-1">
                                {wi.estimateHours}h · {wi.title}
                              </span>
                              <button
                                type="button"
                                title="整体后移 1 天"
                                onClick={(e) => {
                                  e.stopPropagation();
                                  void optimisticPatchItem(wi, {
                                    startDate: shiftIsoDate(startStr, 1),
                                    dueDate: shiftIsoDate(endStr, 1),
                                  });
                                }}
                                className="opacity-0 group-hover:opacity-100 px-1 rounded hover:bg-black/25 shrink-0"
                              >
                                ›
                              </button>
                              <button
                                type="button"
                                title="截止日延长 1 天 (+1d)"
                                onClick={(e) => {
                                  e.stopPropagation();
                                  void optimisticPatchItem(wi, {
                                    startDate: startStr,
                                    dueDate: shiftIsoDate(endStr, 1),
                                  });
                                }}
                                className="opacity-0 group-hover:opacity-100 px-1 rounded bg-black/20 hover:bg-black/35 text-[9.5px] font-mono shrink-0"
                              >
                                +1d
                              </button>
                            </div>
                          )}
                        </div>
                      </div>
                    );
                  })}
                </div>
              </div>
            </div>
          </div>
        )}
      </div>

      {/* Create WorkItem Modal */}
      <ModalShell
        open={createOpen}
        onClose={() => setCreateOpen(false)}
        title="新建研发工作项"
        icon={<KanbanSquare className="w-4 h-4" />}
      >
        <form
          onSubmit={async (e) => {
            e.preventDefault();
            if (!newTitle.trim()) return;
            const now = new Date().toISOString();
            await apiClient.upsertWorkItem(projectId, {
              id: `${newType === "bug" ? "BUG" : "WI"}-${Date.now().toString(36).toUpperCase()}`,
              projectId,
              cycleId: newCycleId || null,
              moduleId: newModuleId || null,
              itemType: newType,
              title: newTitle.trim(),
              description: "",
              role: "fullstack",
              priority: newPriority,
              status: newType === "bug" ? "active" : "todo",
              assignee: newAssignee.trim() || "待认领",
              reporter: "当前成员",
              estimateHours: Number(newHours) || 4,
              startDate: newStart || now.slice(0, 10),
              dueDate: newDue || now.slice(0, 10),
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
            setNewTitle("");
            setNewStart("");
            setNewDue("");
            setCreateOpen(false);
            await refresh();
          }}
          className="space-y-3.5"
        >
          <div>
            <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">标题 *</label>
            <input
              autoFocus
              required
              value={newTitle}
              onChange={(e) => setNewTitle(e.target.value)}
              placeholder="输入任务、需求或缺陷标题..."
              className="studio-input w-full"
            />
          </div>
          <div className="grid grid-cols-2 gap-3">
            <div>
              <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">类型</label>
              <select
                value={newType}
                onChange={(e) => setNewType(e.target.value as WorkItemType)}
                className="studio-select w-full"
              >
                <option value="story">需求 Story</option>
                <option value="bug">缺陷 Bug</option>
                <option value="task">任务 Task</option>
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
          <div className="grid grid-cols-2 gap-3">
            <div>
              <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">迭代周期 Cycle</label>
              <select
                value={newCycleId}
                onChange={(e) => setNewCycleId(e.target.value)}
                className="studio-select w-full"
              >
                <option value="">暂不排入周期</option>
                {cycles.map((c) => (
                  <option key={c.id} value={c.id}>
                    {c.name}
                  </option>
                ))}
              </select>
            </div>
            <div>
              <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">功能模块 Module</label>
              <select
                value={newModuleId}
                onChange={(e) => setNewModuleId(e.target.value)}
                className="studio-select w-full"
              >
                <option value="">暂不归属模块</option>
                {modules.map((m) => (
                  <option key={m.id} value={m.id}>
                    {m.name}
                  </option>
                ))}
              </select>
            </div>
          </div>
          <div className="grid grid-cols-2 gap-3">
            <div>
              <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">负责人</label>
              <input
                list="workitem-create-members"
                value={newAssignee}
                onChange={(e) => setNewAssignee(e.target.value)}
                placeholder="输入姓名或选择空间成员"
                className="studio-input w-full"
              />
              <datalist id="workitem-create-members">
                {members.map((m) => (
                  <option key={m.id} value={m.displayName || m.handle}>
                    @{m.handle}
                  </option>
                ))}
              </datalist>
            </div>
            <div>
              <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">预估工时 (h)</label>
              <input
                type="number"
                min={0.5}
                step={0.5}
                value={newHours}
                onChange={(e) => setNewHours(e.target.value)}
                className="studio-input w-full"
              />
            </div>
          </div>
          <div className="grid grid-cols-2 gap-3">
            <div>
              <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">开始日期</label>
              <input
                type="date"
                value={newStart}
                onChange={(e) => setNewStart(e.target.value)}
                className="studio-input w-full"
              />
            </div>
            <div>
              <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">截止日期</label>
              <input
                type="date"
                value={newDue}
                onChange={(e) => setNewDue(e.target.value)}
                className="studio-input w-full"
              />
            </div>
          </div>
          <div className="flex justify-end gap-2 pt-2">
            <button type="button" onClick={() => setCreateOpen(false)} className="studio-btn-secondary">
              取消
            </button>
            <button type="submit" className="studio-btn-primary">
              创建工单
            </button>
          </div>
        </form>
      </ModalShell>

      <ModalShell
        open={saveViewOpen}
        onClose={() => setSaveViewOpen(false)}
        title="保存当前视图配置"
        maxWidth="max-w-sm"
      >
        <form
          onSubmit={async (e) => {
            e.preventDefault();
            if (!viewName.trim()) return;
            const now = new Date().toISOString();
            await apiClient.upsertSavedView(projectId, {
              id: `VIEW-${Date.now().toString(36).toUpperCase()}`,
              projectId,
              name: viewName.trim(),
              layout,
              filtersJson: JSON.stringify({
                typeFilter,
                priorityFilter,
                cycleFilter,
                moduleFilter,
              }),
              groupBy,
              createdBy: "当前成员",
              createdAt: now,
              updatedAt: now,
            });
            setViewName("");
            setSaveViewOpen(false);
            await qc.invalidateQueries({ queryKey: ["savedViews", projectId] });
          }}
          className="space-y-3"
        >
          <input
            autoFocus
            required
            value={viewName}
            onChange={(e) => setViewName(e.target.value)}
            placeholder="视图名称..."
            className="studio-input w-full"
          />
          <div className="flex justify-end gap-2">
            <button type="button" onClick={() => setSaveViewOpen(false)} className="studio-btn-secondary">
              取消
            </button>
            <button type="submit" className="studio-btn-primary">
              保存视图
            </button>
          </div>
        </form>
      </ModalShell>
    </div>
  );
}
