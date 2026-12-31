import { create } from "zustand";

export type ToastTone = "info" | "success" | "warning" | "error";

export interface ToastMessage {
  id: string;
  text: string;
  tone: ToastTone;
}

export interface ConfirmOptions {
  title: string;
  description?: string;
  confirmLabel?: string;
  cancelLabel?: string;
  danger?: boolean;
}

interface PendingConfirm extends ConfirmOptions {
  resolve: (confirmed: boolean) => void;
}

interface FeedbackState {
  toasts: ToastMessage[];
  pendingConfirm: PendingConfirm | null;
  pushToast: (text: string, tone?: ToastTone, durationMs?: number) => void;
  dismissToast: (id: string) => void;
  askConfirm: (options: ConfirmOptions) => Promise<boolean>;
  resolveConfirm: (confirmed: boolean) => void;
}

export const useFeedbackStore = create<FeedbackState>((set, get) => ({
  toasts: [],
  pendingConfirm: null,

  pushToast: (text, tone = "info", durationMs = 3000) => {
    const id = `t-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`;
    set((s) => ({ toasts: [...s.toasts.slice(-3), { id, text, tone }] }));
    if (durationMs > 0) {
      setTimeout(() => {
        get().dismissToast(id);
      }, durationMs);
    }
  },

  dismissToast: (id) =>
    set((s) => ({ toasts: s.toasts.filter((t) => t.id !== id) })),

  askConfirm: (options) =>
    new Promise<boolean>((resolve) => {
      const prev = get().pendingConfirm;
      if (prev) prev.resolve(false);
      set({ pendingConfirm: { ...options, resolve } });
    }),

  resolveConfirm: (confirmed) => {
    const cur = get().pendingConfirm;
    set({ pendingConfirm: null });
    cur?.resolve(confirmed);
  },
}));

export function notifyToast(text: string, tone: ToastTone = "info", durationMs = 3000) {
  useFeedbackStore.getState().pushToast(text, tone, durationMs);
}

export function confirmDialog(options: ConfirmOptions): Promise<boolean> {
  return useFeedbackStore.getState().askConfirm(options);
}
