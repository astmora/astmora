import { useEffect, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { X } from "lucide-react";

export const ENTITY_TYPE_LABELS: Record<string, string> = {
  work_item: "工作项",
  prd_block: "PRD 规格",
  screen: "交互画面",
  test_case: "测试用例",
  test_suite: "测试集合",
  test_plan: "测试计划",
  test_run: "测试批次",
  test_scenario: "自动化场景",
  cycle: "迭代周期",
  module: "功能模块",
  intake: "需求线索",
  api_request: "API 接口",
  api_collection: "API 目录",
  release: "发布单",
  project: "项目",
  epic: "迭代",
};

export function entityTypeLabel(type: string | null | undefined): string {
  if (!type) return "对象";
  return ENTITY_TYPE_LABELS[type] ?? type;
}

interface PageHeaderProps {
  icon?: ReactNode;
  title: string;
  subtitle?: string;
  count?: number;
  tabs?: ReactNode;
  actions?: ReactNode;
}

export function PageHeader({ icon, title, subtitle, count, tabs, actions }: PageHeaderProps) {
  return (
    <div className="shrink-0 min-h-[52px] border-b border-[var(--line)] bg-[var(--canvas-bg)] px-6 py-2 flex flex-wrap items-center justify-between gap-3">
      <div className="flex items-center gap-3 min-w-0 flex-wrap">
        {icon && (
          <span className="w-7 h-7 rounded-lg bg-[var(--accent-soft)] text-[var(--accent)] flex items-center justify-center shrink-0">
            {icon}
          </span>
        )}
        <div className="min-w-0">
          <div className="flex items-center gap-2">
            <h1 className="text-[15px] font-semibold text-[var(--text)] truncate">{title}</h1>
            {count !== undefined && (
              <span className="px-1.5 py-0.5 rounded-md bg-[var(--surface-subtle)] border border-[var(--line)] text-[11px] font-medium text-[var(--muted)] tabular-nums">
                {count}
              </span>
            )}
          </div>
          {subtitle && (
            <p className="text-[12px] text-[var(--muted)] truncate mt-0.5 max-w-[560px]">
              {subtitle}
            </p>
          )}
        </div>
        {tabs && <div className="flex items-center">{tabs}</div>}
      </div>

      {actions && <div className="flex flex-wrap items-center gap-2 shrink-0">{actions}</div>}
    </div>
  );
}

const STATUS_MAP: Record<string, { label: string; dot: string; pill: string }> = {
  todo: {
    label: "待办",
    dot: "bg-slate-400",
    pill: "bg-slate-500/10 text-slate-700 dark:text-slate-300 border-slate-500/20",
  },
  in_progress: {
    label: "开发中",
    dot: "bg-sky-500",
    pill: "bg-sky-500/10 text-sky-700 dark:text-sky-300 border-sky-500/20",
  },
  in_review: {
    label: "评审中",
    dot: "bg-amber-500",
    pill: "bg-amber-500/10 text-amber-700 dark:text-amber-300 border-amber-500/20",
  },
  done: {
    label: "已完成",
    dot: "bg-emerald-500",
    pill: "bg-emerald-500/10 text-emerald-700 dark:text-emerald-300 border-emerald-500/20",
  },
  active: {
    label: "进行中",
    dot: "bg-sky-500",
    pill: "bg-sky-500/10 text-sky-700 dark:text-sky-300 border-sky-500/20",
  },
  bug_active: {
    label: "待确认",
    dot: "bg-rose-500",
    pill: "bg-rose-500/10 text-rose-700 dark:text-rose-300 border-rose-500/20",
  },
  confirmed: {
    label: "修复中",
    dot: "bg-amber-500",
    pill: "bg-amber-500/10 text-amber-700 dark:text-amber-300 border-amber-500/20",
  },
  resolved: {
    label: "待回归",
    dot: "bg-violet-500",
    pill: "bg-violet-500/10 text-violet-700 dark:text-violet-300 border-violet-500/20",
  },
  closed: {
    label: "已关闭",
    dot: "bg-emerald-500",
    pill: "bg-emerald-500/10 text-emerald-700 dark:text-emerald-300 border-emerald-500/20",
  },
  draft: {
    label: "草稿",
    dot: "bg-slate-400",
    pill: "bg-slate-500/10 text-slate-700 dark:text-slate-300 border-slate-500/20",
  },
  approved: {
    label: "已批准",
    dot: "bg-emerald-500",
    pill: "bg-emerald-500/10 text-emerald-700 dark:text-emerald-300 border-emerald-500/20",
  },
  stale: {
    label: "需同步",
    dot: "bg-rose-500",
    pill: "bg-rose-500/10 text-rose-700 dark:text-rose-300 border-rose-500/20",
  },
  superseded: {
    label: "已废弃",
    dot: "bg-zinc-400",
    pill: "bg-zinc-500/10 text-zinc-500 dark:text-zinc-400 border-zinc-500/20 line-through",
  },
  pending: {
    label: "待分拣",
    dot: "bg-amber-500",
    pill: "bg-amber-500/10 text-amber-700 dark:text-amber-300 border-amber-500/20",
  },
  accepted: {
    label: "已采纳",
    dot: "bg-emerald-500",
    pill: "bg-emerald-500/10 text-emerald-700 dark:text-emerald-300 border-emerald-500/20",
  },
  declined: {
    label: "已拒绝",
    dot: "bg-rose-500",
    pill: "bg-rose-500/10 text-rose-700 dark:text-rose-300 border-rose-500/20",
  },
  duplicate: {
    label: "重复",
    dot: "bg-zinc-400",
    pill: "bg-zinc-500/10 text-zinc-600 dark:text-zinc-400 border-zinc-500/20",
  },
  untested: {
    label: "未测",
    dot: "bg-slate-400",
    pill: "bg-slate-500/10 text-slate-700 dark:text-slate-300 border-slate-500/20",
  },
  passed: {
    label: "通过",
    dot: "bg-emerald-500",
    pill: "bg-emerald-500/10 text-emerald-700 dark:text-emerald-300 border-emerald-500/20",
  },
  failed: {
    label: "失败",
    dot: "bg-rose-500",
    pill: "bg-rose-500/10 text-rose-700 dark:text-rose-300 border-rose-500/20",
  },
  blocked: {
    label: "阻塞",
    dot: "bg-amber-500",
    pill: "bg-amber-500/10 text-amber-700 dark:text-amber-300 border-amber-500/20",
  },
  backlog: {
    label: "规划中",
    dot: "bg-slate-400",
    pill: "bg-slate-500/10 text-slate-700 dark:text-slate-300 border-slate-500/20",
  },
  planned: {
    label: "已排期",
    dot: "bg-sky-500",
    pill: "bg-sky-500/10 text-sky-700 dark:text-sky-300 border-sky-500/20",
  },
  completed: {
    label: "已完成",
    dot: "bg-emerald-500",
    pill: "bg-emerald-500/10 text-emerald-700 dark:text-emerald-300 border-emerald-500/20",
  },
  paused: {
    label: "已暂停",
    dot: "bg-amber-500",
    pill: "bg-amber-500/10 text-amber-700 dark:text-amber-300 border-amber-500/20",
  },
  testing: {
    label: "提测中",
    dot: "bg-amber-500",
    pill: "bg-amber-500/10 text-amber-700 dark:text-amber-300 border-amber-500/20",
  },
  staging: {
    label: "预发布",
    dot: "bg-sky-500",
    pill: "bg-sky-500/10 text-sky-700 dark:text-sky-300 border-sky-500/20",
  },
  released: {
    label: "已放行",
    dot: "bg-emerald-500",
    pill: "bg-emerald-500/10 text-emerald-700 dark:text-emerald-300 border-emerald-500/20",
  },
  designing: {
    label: "设计中",
    dot: "bg-slate-400",
    pill: "bg-slate-500/10 text-slate-700 dark:text-slate-300 border-slate-500/20",
  },
  developing: {
    label: "开发中",
    dot: "bg-sky-500",
    pill: "bg-sky-500/10 text-sky-700 dark:text-sky-300 border-sky-500/20",
  },
  deprecated: {
    label: "已弃用",
    dot: "bg-rose-400",
    pill: "bg-rose-500/10 text-rose-700 dark:text-rose-300 border-rose-500/20",
  },
};

export function StatusBadge({
  status,
  customLabel,
  context,
}: {
  status: string;
  customLabel?: string;
  context?: "bug" | "default";
}) {
  const lookupKey = context === "bug" && status === "active" ? "bug_active" : status;
  const cfg = STATUS_MAP[lookupKey] ?? {
    label: status,
    dot: "bg-slate-400",
    pill: "bg-slate-500/10 text-[var(--muted)] border-[var(--line)]",
  };
  return (
    <span
      className={`inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full border text-[11px] font-medium whitespace-nowrap ${cfg.pill}`}
    >
      <span className={`w-1.5 h-1.5 rounded-full shrink-0 ${cfg.dot}`} />
      {customLabel ?? cfg.label}
    </span>
  );
}

const PRIORITY_MAP: Record<string, string> = {
  P0: "bg-rose-500/10 text-rose-700 dark:text-rose-300 border-rose-500/25",
  urgent: "bg-rose-500/10 text-rose-700 dark:text-rose-300 border-rose-500/25",
  blocker: "bg-rose-500/15 text-rose-700 dark:text-rose-300 border-rose-500/30",
  critical: "bg-orange-500/10 text-orange-700 dark:text-orange-300 border-orange-500/25",
  P1: "bg-amber-500/10 text-amber-700 dark:text-amber-300 border-amber-500/25",
  high: "bg-amber-500/10 text-amber-700 dark:text-amber-300 border-amber-500/25",
  major: "bg-amber-500/10 text-amber-700 dark:text-amber-300 border-amber-500/25",
  P2: "bg-slate-500/10 text-slate-600 dark:text-slate-300 border-slate-500/20",
  medium: "bg-slate-500/10 text-slate-600 dark:text-slate-300 border-slate-500/20",
  minor: "bg-slate-500/10 text-slate-600 dark:text-slate-300 border-slate-500/20",
  low: "bg-slate-500/10 text-slate-500 dark:text-slate-400 border-slate-500/15",
};

export function PriorityBadge({ priority }: { priority: string }) {
  const cls =
    PRIORITY_MAP[priority] ?? "bg-[var(--surface-subtle)] text-[var(--muted)] border-[var(--line)]";
  return (
    <span
      className={`inline-flex items-center px-1.5 py-0.5 rounded-md border text-[11px] font-medium whitespace-nowrap ${cls}`}
    >
      {priority}
    </span>
  );
}

export function EmptyState({
  icon,
  title,
  description,
  action,
}: {
  icon: ReactNode;
  title: string;
  description: string;
  action?: ReactNode;
}) {
  return (
    <div className="w-full py-16 px-6 flex flex-col items-center justify-center text-center">
      <div className="w-11 h-11 rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)] text-[var(--muted)] flex items-center justify-center mb-3">
        {icon}
      </div>
      <div className="text-[14px] font-semibold text-[var(--text)]">{title}</div>
      <p className="text-[12.5px] text-[var(--muted)] mt-1 max-w-md">{description}</p>
      {action && <div className="mt-4">{action}</div>}
    </div>
  );
}

export function ModalShell({
  open,
  onClose,
  title,
  icon,
  maxWidth = "max-w-lg",
  children,
  footer,
}: {
  open: boolean;
  onClose: () => void;
  title: string;
  icon?: ReactNode;
  maxWidth?: string;
  children: ReactNode;
  footer?: ReactNode;
}) {
  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, onClose]);

  if (!open) return null;

  const modalNode = (
    <div
      className="fixed inset-0 z-[120] bg-black/40 backdrop-blur-[2px] flex items-center justify-center p-4"
      onClick={onClose}
    >
      <div
        className={`w-full ${maxWidth} rounded-2xl border border-[var(--line)] bg-[var(--panel)] shadow-2xl overflow-hidden flex flex-col max-h-[86vh]`}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="h-12 px-5 border-b border-[var(--line)] flex items-center justify-between shrink-0">
          <div className="flex items-center gap-2 font-semibold text-[14px] text-[var(--text)]">
            {icon && <span className="text-[var(--accent)]">{icon}</span>}
            <span>{title}</span>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="p-1.5 rounded-lg text-[var(--muted)] hover:bg-[var(--surface-subtle)] hover:text-[var(--text)]"
          >
            <X className="w-4 h-4" />
          </button>
        </div>
        <div className="p-5 overflow-y-auto space-y-4">{children}</div>
        {footer && (
          <div className="px-5 py-3 border-t border-[var(--line)] bg-[var(--sidebar-bg)] flex items-center justify-end gap-2 shrink-0">
            {footer}
          </div>
        )}
      </div>
    </div>
  );

  return typeof document !== "undefined" ? createPortal(modalNode, document.body) : modalNode;
}
