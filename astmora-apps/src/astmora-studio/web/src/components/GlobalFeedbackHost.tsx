import { useEffect } from "react";
import { AlertTriangle, CheckCircle2, Info, X, XCircle } from "lucide-react";
import { useFeedbackStore } from "@/stores/feedbackStore";

const TONE_STYLES = {
  info: "border-[var(--line-strong)] bg-[var(--panel)] text-[var(--text)]",
  success: "border-emerald-500/35 bg-[var(--panel)] text-emerald-700 dark:text-emerald-300",
  warning: "border-amber-500/35 bg-[var(--panel)] text-amber-700 dark:text-amber-300",
  error: "border-rose-500/40 bg-[var(--panel)] text-rose-700 dark:text-rose-300",
};

export function GlobalFeedbackHost() {
  const toasts = useFeedbackStore((s) => s.toasts);
  const dismissToast = useFeedbackStore((s) => s.dismissToast);
  const pendingConfirm = useFeedbackStore((s) => s.pendingConfirm);
  const resolveConfirm = useFeedbackStore((s) => s.resolveConfirm);

  useEffect(() => {
    if (!pendingConfirm) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        resolveConfirm(false);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [pendingConfirm, resolveConfirm]);

  return (
    <>
      {/* Global Toast Stack (top-center so it never collides with bottom canvas Dock) */}
      {toasts.length > 0 && (
        <div
          role="status"
          aria-live="polite"
          className="fixed top-14 left-1/2 -translate-x-1/2 z-[70] flex flex-col items-center gap-2 pointer-events-none max-w-[92vw]"
        >
          {toasts.map((t) => (
            <div
              key={t.id}
              className={`pointer-events-auto flex items-center gap-2.5 px-4 py-2.5 rounded-xl border shadow-xl text-[12.5px] font-medium ${TONE_STYLES[t.tone]}`}
            >
              {t.tone === "success" && <CheckCircle2 className="w-4 h-4 shrink-0" />}
              {t.tone === "warning" && <AlertTriangle className="w-4 h-4 shrink-0" />}
              {t.tone === "error" && <XCircle className="w-4 h-4 shrink-0" />}
              {t.tone === "info" && <Info className="w-4 h-4 text-[var(--accent)] shrink-0" />}
              <span className="break-words max-w-[440px]">{t.text}</span>
              <button
                type="button"
                onClick={() => dismissToast(t.id)}
                className="p-0.5 rounded hover:bg-black/10 dark:hover:bg-white/10 text-[var(--muted)] shrink-0"
              >
                <X className="w-3.5 h-3.5" />
              </button>
            </div>
          ))}
        </div>
      )}

      {/* Global Built-in Confirm Dialog */}
      {pendingConfirm && (
        <div
          className="fixed inset-0 z-[80] bg-black/45 backdrop-blur-[2px] flex items-center justify-center p-4"
          onClick={() => resolveConfirm(false)}
        >
          <div
            onClick={(e) => e.stopPropagation()}
            className="w-full max-w-md rounded-2xl border border-[var(--line)] bg-[var(--panel)] shadow-2xl overflow-hidden"
          >
            <div className="px-5 py-4 border-b border-[var(--line)] flex items-center gap-2.5">
              <span
                className={`w-8 h-8 rounded-lg flex items-center justify-center shrink-0 ${
                  pendingConfirm.danger
                    ? "bg-rose-500/12 text-rose-600 dark:text-rose-400"
                    : "bg-[var(--accent-soft)] text-[var(--accent)]"
                }`}
              >
                <AlertTriangle className="w-4 h-4" />
              </span>
              <h3 className="font-semibold text-[14.5px] text-[var(--text)]">
                {pendingConfirm.title}
              </h3>
            </div>
            {pendingConfirm.description && (
              <div className="px-5 py-4 text-[13px] text-[var(--muted)] leading-relaxed">
                {pendingConfirm.description}
              </div>
            )}
            <div className="px-5 py-3 border-t border-[var(--line)] bg-[var(--sidebar-bg)] flex items-center justify-end gap-2">
              <button
                type="button"
                onClick={() => resolveConfirm(false)}
                className="studio-btn-secondary"
              >
                {pendingConfirm.cancelLabel || "取消"}
              </button>
              <button
                type="button"
                autoFocus
                onClick={() => resolveConfirm(true)}
                className={
                  pendingConfirm.danger
                    ? "inline-flex items-center justify-center gap-1.5 h-8 px-3.5 rounded-lg bg-rose-600 hover:bg-rose-700 text-white text-[12.5px] font-medium transition"
                    : "studio-btn-primary"
                }
              >
                {pendingConfirm.confirmLabel || "确认"}
              </button>
            </div>
          </div>
        </div>
      )}
    </>
  );
}
