import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import "./index.css";
import { App } from "./App";

const NON_TEXT_INPUT_TYPES = new Set([
  "button",
  "checkbox",
  "color",
  "file",
  "hidden",
  "image",
  "radio",
  "range",
  "reset",
  "submit",
]);

function installStudioContextMenuGuard() {
  if (typeof document === "undefined") return;
  const allowDevShift = Boolean((import.meta as { env?: { DEV?: boolean } }).env?.DEV);
  document.addEventListener("contextmenu", (event) => {
    if (event.defaultPrevented) return;
    if (allowDevShift && event.shiftKey) return;
    const raw = event.target;
    const el =
      raw instanceof Element
        ? raw
        : raw instanceof Node
          ? raw.parentElement
          : null;
    if (!el) {
      event.preventDefault();
      return;
    }
    if (el.closest("[data-allow-native-contextmenu]")) return;
    const tag = el.tagName.toUpperCase();
    if (
      (tag === "TEXTAREA" && !(el as HTMLTextAreaElement).disabled) ||
      (tag === "INPUT" &&
        !(el as HTMLInputElement).disabled &&
        !NON_TEXT_INPUT_TYPES.has(((el as HTMLInputElement).type || "text").toLowerCase())) ||
      (el as HTMLElement).isContentEditable ||
      el.closest('textarea, [contenteditable=""], [contenteditable="true"]')
    ) {
      return;
    }
    if (!el.closest('canvas, video, button, select, [role="menu"], [role="menuitem"], .react-flow')) {
      const sel = window.getSelection?.();
      if (sel && !sel.isCollapsed && sel.toString().trim().length > 0 && raw instanceof Node) {
        try {
          if (sel.containsNode(raw, true)) return;
        } catch {
          // ignore
        }
      }
    }
    event.preventDefault();
  });
}

installStudioContextMenuGuard();

const queryClient = new QueryClient({
  defaultOptions: {
    queries: {
      staleTime: 10_000,
      refetchOnWindowFocus: false,
    },
  },
});

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <QueryClientProvider client={queryClient}>
      <App />
    </QueryClientProvider>
  </StrictMode>
);
