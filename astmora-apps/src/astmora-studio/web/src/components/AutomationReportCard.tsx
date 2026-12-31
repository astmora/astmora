import { useState } from "react";
import {
  Bug,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Clock,
  Copy,
  XCircle,
} from "lucide-react";
import type { ApiExecutionStepResult, AutomationRun } from "@/types";

export function formatPrettyJson(raw: string): string {
  const t = raw.trim();
  if (!t) return "";
  try {
    return JSON.stringify(JSON.parse(t), null, 2);
  } catch {
    return raw;
  }
}

export const METHOD_BADGE_COLORS: Record<string, string> = {
  GET: "bg-emerald-500/12 text-emerald-700 dark:text-emerald-300 border-emerald-500/25",
  POST: "bg-amber-500/12 text-amber-700 dark:text-amber-300 border-amber-500/25",
  PUT: "bg-sky-500/12 text-sky-700 dark:text-sky-300 border-sky-500/25",
  PATCH: "bg-indigo-500/12 text-indigo-700 dark:text-indigo-300 border-indigo-500/25",
  DELETE: "bg-rose-500/12 text-rose-700 dark:text-rose-300 border-rose-500/25",
};

export function AutomationStepDetails({
  step,
  onCreateBug,
}: {
  step: ApiExecutionStepResult;
  onCreateBug?: (step: ApiExecutionStepResult) => Promise<void>;
}) {
  const [bodyTab, setBodyTab] = useState<"pretty" | "headers">("pretty");
  const [copiedBody, setCopiedBody] = useState(false);

  return (
    <div className="p-3.5 space-y-3 bg-[var(--canvas-bg)] border-t border-[var(--line)] text-[12px]">
      {step.error && (
        <div className="p-2.5 rounded-lg bg-rose-500/10 border border-rose-500/30 text-rose-700 dark:text-rose-300 font-mono">
          {step.error}
        </div>
      )}

      {/* Assertions */}
      {step.assertions.length > 0 && (
        <div className="space-y-1.5">
          <div className="text-[11px] font-semibold uppercase tracking-wider text-[var(--muted)]">
            断言校验结果 ({step.assertions.filter((a) => a.passed).length}/{step.assertions.length})
          </div>
          <div className="space-y-1">
            {step.assertions.map((a, idx) => (
              <div
                key={`${a.assertionId}-${idx}`}
                className={`px-2.5 py-1.5 rounded-lg border flex items-center justify-between gap-2 ${
                  a.passed
                    ? "border-emerald-500/25 bg-emerald-500/5 text-emerald-800 dark:text-emerald-200"
                    : "border-rose-500/30 bg-rose-500/10 text-rose-700 dark:text-rose-300"
                }`}
              >
                <span className="flex items-center gap-1.5 min-w-0">
                  {a.passed ? (
                    <CheckCircle2 className="w-3.5 h-3.5 text-emerald-600 shrink-0" />
                  ) : (
                    <XCircle className="w-3.5 h-3.5 text-rose-600 shrink-0" />
                  )}
                  <span className="truncate">{a.message}</span>
                </span>
                <span className="font-mono text-[11px] shrink-0 opacity-80">{a.actual}</span>
              </div>
            ))}
          </div>
        </div>
      )}

      {/* Extracted Vars */}
      {Object.keys(step.extractedVars).length > 0 && (
        <div className="flex flex-wrap items-center gap-1.5">
          <span className="text-[11px] font-semibold text-[var(--muted)]">提取环境变量：</span>
          {Object.entries(step.extractedVars).map(([k, v]) => (
            <span
              key={k}
              className="px-2 py-0.5 rounded bg-[var(--accent-soft)] text-[var(--accent)] font-mono text-[11px]"
            >
              {k} = {v}
            </span>
          ))}
        </div>
      )}

      {/* Body / Headers */}
      <div className="rounded-lg border border-[var(--line)] overflow-hidden">
        <div className="px-3 py-1.5 border-b border-[var(--line)] bg-[var(--sidebar-bg)] flex items-center justify-between">
          <div className="flex items-center gap-2 text-[11.5px]">
            <button
              type="button"
              onClick={() => setBodyTab("pretty")}
              className={`font-medium ${
                bodyTab === "pretty" ? "text-[var(--accent)]" : "text-[var(--muted)]"
              }`}
            >
              Response Body ({step.responseSize} B)
            </button>
            <button
              type="button"
              onClick={() => setBodyTab("headers")}
              className={`font-medium ${
                bodyTab === "headers" ? "text-[var(--accent)]" : "text-[var(--muted)]"
              }`}
            >
              Headers ({Object.keys(step.responseHeaders).length})
            </button>
          </div>
          <div className="flex items-center gap-2">
            {step.responseBody && (
              <button
                type="button"
                onClick={async () => {
                  await navigator.clipboard?.writeText(formatPrettyJson(step.responseBody));
                  setCopiedBody(true);
                  setTimeout(() => setCopiedBody(false), 1500);
                }}
                className="inline-flex items-center gap-1 px-2 py-0.5 rounded border border-[var(--line)] bg-[var(--panel)] text-[11px] text-[var(--muted)] hover:text-[var(--text)]"
              >
                {copiedBody ? <Check className="w-3 h-3 text-emerald-600" /> : <Copy className="w-3 h-3" />}
                {copiedBody ? "已复制" : "复制响应"}
              </button>
            )}
            {!step.passed && onCreateBug && (
              <button
                type="button"
                onClick={() => onCreateBug(step)}
                className="inline-flex items-center gap-1 px-2 py-0.5 rounded bg-rose-600 text-white text-[11px] font-medium hover:bg-rose-700"
              >
                <Bug className="w-3 h-3" />
                断言失败提 Bug
              </button>
            )}
          </div>
        </div>
        {bodyTab === "pretty" ? (
          <pre className="p-3 bg-[var(--panel)] font-mono text-[11.5px] leading-relaxed max-h-60 overflow-auto whitespace-pre-wrap break-all">
            {formatPrettyJson(step.responseBody) || "(空响应体)"}
          </pre>
        ) : (
          <div className="p-3 bg-[var(--panel)] divide-y divide-[var(--line)] max-h-52 overflow-auto font-mono text-[11px]">
            {Object.entries(step.responseHeaders).map(([hk, hv]) => (
              <div key={hk} className="py-1 flex gap-3">
                <span className="text-[var(--muted)] w-44 shrink-0 truncate">{hk}</span>
                <span className="break-all">{hv}</span>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}

export function AutomationReportCard({
  run,
  onCreateBug,
}: {
  run: AutomationRun;
  onCreateBug?: (step: ApiExecutionStepResult) => Promise<void>;
}) {
  const [expandedIdx, setExpandedIdx] = useState<number | null>(() => {
    const firstFailed = run.results.findIndex((r) => !r.passed);
    return firstFailed >= 0 ? firstFailed : run.results.length > 0 ? 0 : null;
  });

  const passPct = run.totalCount > 0 ? Math.round((run.passedCount * 100) / run.totalCount) : 0;

  return (
    <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] overflow-hidden space-y-0">
      {/* KPI Header */}
      <div className="p-4 border-b border-[var(--line)] bg-[var(--surface-subtle)] flex flex-wrap items-center justify-between gap-3">
        <div className="flex items-center gap-2.5 flex-wrap">
          {run.status === "passed" ? (
            <span className="inline-flex items-center gap-1 px-2.5 py-0.5 rounded-full bg-emerald-500/15 text-emerald-700 dark:text-emerald-300 text-[12px] font-semibold">
              <CheckCircle2 className="w-3.5 h-3.5" />
              全部通过
            </span>
          ) : (
            <span className="inline-flex items-center gap-1 px-2.5 py-0.5 rounded-full bg-rose-500/15 text-rose-700 dark:text-rose-300 text-[12px] font-semibold">
              <XCircle className="w-3.5 h-3.5" />
              存在失败
            </span>
          )}
          <span className="font-semibold text-[13.5px]">{run.targetName}</span>
          {run.environmentName && (
            <span className="px-2 py-0.5 rounded bg-[var(--panel)] border border-[var(--line)] text-[11px] text-[var(--muted)]">
              环境：{run.environmentName}
            </span>
          )}
        </div>

        <div className="flex items-center gap-4 text-[12px]">
          <span>
            通过率{" "}
            <strong className="font-mono text-[var(--text)]">
              {run.passedCount}/{run.totalCount} ({passPct}%)
            </strong>
          </span>
          <span className="inline-flex items-center gap-1 text-[var(--muted)] font-mono">
            <Clock className="w-3.5 h-3.5" />
            {run.durationMs}ms
          </span>
        </div>
      </div>

      {/* Step Results */}
      {run.results.length === 0 ? (
        <div className="py-10 text-center text-[12.5px] text-[var(--muted)]">
          本次目标下没有关联可执行步骤（请先添加 API 步骤或绑定关联接口）。
        </div>
      ) : (
        <div className="divide-y divide-[var(--line)]">
          {run.results.map((step, idx) => {
            const isOpen = expandedIdx === idx;
            return (
              <div key={`${step.stepName}-${idx}`}>
                <button
                  type="button"
                  onClick={() => setExpandedIdx(isOpen ? null : idx)}
                  className="w-full px-4 py-2.5 flex items-center justify-between gap-3 text-left hover:bg-[var(--surface-subtle)]/60 transition"
                >
                  <div className="flex items-center gap-2.5 min-w-0 flex-1">
                    {isOpen ? (
                      <ChevronDown className="w-3.5 h-3.5 text-[var(--muted)] shrink-0" />
                    ) : (
                      <ChevronRight className="w-3.5 h-3.5 text-[var(--muted)] shrink-0" />
                    )}
                    {step.passed ? (
                      <CheckCircle2 className="w-4 h-4 text-emerald-600 shrink-0" />
                    ) : (
                      <XCircle className="w-4 h-4 text-rose-600 shrink-0" />
                    )}
                    <span
                      className={`px-1.5 py-0.5 rounded border font-mono text-[10.5px] font-semibold shrink-0 ${
                        METHOD_BADGE_COLORS[step.method] ?? "bg-[var(--surface-subtle)]"
                      }`}
                    >
                      {step.method}
                    </span>
                    <span className="font-medium text-[12.5px] truncate">{step.stepName}</span>
                    <span className="font-mono text-[11px] text-[var(--muted)] truncate hidden md:inline">
                      {step.resolvedUrl}
                    </span>
                  </div>

                  <div className="flex items-center gap-2.5 shrink-0 font-mono text-[11.5px]">
                    <span
                      className={
                        step.statusCode >= 200 && step.statusCode < 300
                          ? "text-emerald-600 font-semibold"
                          : "text-rose-600 font-semibold"
                      }
                    >
                      HTTP {step.statusCode || "ERR"}
                    </span>
                    <span className="text-[var(--muted)]">{step.durationMs}ms</span>
                  </div>
                </button>
                {isOpen && <AutomationStepDetails step={step} onCreateBug={onCreateBug} />}
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}
