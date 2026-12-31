export type AstmoraThemeMessage = {
  type: "astmora:theme";
  mode?: "light" | "dark";
  theme?: string;
  vars?: Record<string, string>;
};

const VAR_BRIDGE: ReadonlyArray<[string, string[]]> = [
  ["--astmora-bg", ["--canvas-bg"]],
  ["--astmora-panel", ["--sidebar-bg", "--panel"]],
  ["--astmora-card", ["--card"]],
  ["--astmora-muted", ["--surface-subtle"]],
  ["--astmora-border", ["--line", "--border"]],
  ["--astmora-border-accent", ["--line-strong", "--border-accent"]],
  ["--astmora-fg", ["--text", "--foreground"]],
  ["--astmora-muted-fg", ["--muted", "--muted-foreground", "--subtle"]],
  ["--astmora-brand", ["--accent", "--brand"]],
  ["--astmora-brand-bright", ["--accent-hover", "--brand-bright"]],
  ["--astmora-destructive", ["--danger"]],
  ["--astmora-status-warning", ["--warning"]],
];

export function applyAstmoraThemeVars(msg: AstmoraThemeMessage) {
  if (typeof document === "undefined") return;
  const root = document.documentElement;
  if (msg.mode === "dark" || msg.mode === "light") {
    root.dataset.theme = msg.mode;
    root.style.colorScheme = msg.mode;
    root.classList.toggle("dark", msg.mode === "dark");
  }
  const vars = msg.vars;
  if (!vars || typeof vars !== "object") return;
  for (const [src, targets] of VAR_BRIDGE) {
    const val = vars[src];
    if (typeof val === "string" && val.trim()) {
      for (const dst of targets) {
        root.style.setProperty(dst, val.trim());
      }
    }
  }
  const brand = vars["--astmora-brand"];
  if (typeof brand === "string" && brand.trim()) {
    root.style.setProperty("--accent-soft", `color-mix(in srgb, ${brand.trim()} 12%, transparent)`);
    root.style.setProperty("--brand-soft", `color-mix(in srgb, ${brand.trim()} 14%, transparent)`);
  }
}

export function initAstmoraThemeSync(onModeChange?: (mode: "light" | "dark") => void): () => void {
  if (typeof window === "undefined") return () => {};
  const handler = (ev: MessageEvent) => {
    const data = ev.data as AstmoraThemeMessage | null;
    if (!data || typeof data !== "object" || data.type !== "astmora:theme") return;
    applyAstmoraThemeVars(data);
    if (data.mode === "light" || data.mode === "dark") {
      onModeChange?.(data.mode);
    }
  };
  window.addEventListener("message", handler);
  try {
    if (window.parent && window.parent !== window) {
      window.parent.postMessage({ type: "astmora:theme:request" }, "*");
    }
  } catch {
    // ignore
  }
  return () => {
    window.removeEventListener("message", handler);
  };
}
