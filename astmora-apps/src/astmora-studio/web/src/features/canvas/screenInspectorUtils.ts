import type { SandboxRedlineMeasure } from "@/features/canvas/LiveHtmlSandbox";
import type { DesignTokens, ScreenNodeData } from "@/types";

export interface HotspotRect {
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface RelativeGuideLine {
  orientation: "h" | "v";
  x: number;
  y: number;
  length: number;
  label: string;
}

export function parseEdgeHotspot(condition?: string | null): HotspotRect | null {
  if (!condition) return null;
  try {
    const parsed = JSON.parse(condition) as { hotspot?: HotspotRect };
    const h = parsed?.hotspot;
    if (
      h &&
      typeof h.x === "number" &&
      typeof h.y === "number" &&
      typeof h.w === "number" &&
      typeof h.h === "number"
    ) {
      return h;
    }
  } catch {
    return null;
  }
  return null;
}

export function serializeEdgeHotspot(rect: HotspotRect): string {
  return JSON.stringify({ hotspot: rect });
}

export function computeRelativeGuides(
  a: SandboxRedlineMeasure,
  b: SandboxRedlineMeasure
): RelativeGuideLine[] {
  const lines: RelativeGuideLine[] = [];
  const aRight = a.left + a.width;
  const aBottom = a.top + a.height;
  const bRight = b.left + b.width;
  const bBottom = b.top + b.height;

  const aCenterX = Math.round(a.left + a.width / 2);
  const aCenterY = Math.round(a.top + a.height / 2);
  const bCenterX = Math.round(b.left + b.width / 2);
  const bCenterY = Math.round(b.top + b.height / 2);

  const bInsideA =
    b.left >= a.left && bRight <= aRight && b.top >= a.top && bBottom <= aBottom;
  const aInsideB =
    a.left >= b.left && aRight <= bRight && a.top >= b.top && aBottom <= bBottom;

  if (bInsideA || aInsideB) {
    const outer = bInsideA ? a : b;
    const inner = bInsideA ? b : a;
    const outerRight = outer.left + outer.width;
    const outerBottom = outer.top + outer.height;
    const innerRight = inner.left + inner.width;
    const innerBottom = inner.top + inner.height;
    const midX = Math.round(inner.left + inner.width / 2);
    const midY = Math.round(inner.top + inner.height / 2);

    const topGap = inner.top - outer.top;
    const bottomGap = outerBottom - innerBottom;
    const leftGap = inner.left - outer.left;
    const rightGap = outerRight - innerRight;

    if (topGap > 0) lines.push({ orientation: "v", x: midX, y: outer.top, length: topGap, label: `${topGap}` });
    if (bottomGap > 0) lines.push({ orientation: "v", x: midX, y: innerBottom, length: bottomGap, label: `${bottomGap}` });
    if (leftGap > 0) lines.push({ orientation: "h", x: outer.left, y: midY, length: leftGap, label: `${leftGap}` });
    if (rightGap > 0) lines.push({ orientation: "h", x: innerRight, y: midY, length: rightGap, label: `${rightGap}` });
    return lines;
  }

  if (b.top >= aBottom) {
    const gap = b.top - aBottom;
    if (gap > 0) lines.push({ orientation: "v", x: bCenterX, y: aBottom, length: gap, label: `${gap}` });
  } else if (a.top >= bBottom) {
    const gap = a.top - bBottom;
    if (gap > 0) lines.push({ orientation: "v", x: bCenterX, y: bBottom, length: gap, label: `${gap}` });
  } else {
    const diff = Math.abs(b.top - a.top);
    if (diff > 0) {
      lines.push({
        orientation: "v",
        x: Math.min(aCenterX, bCenterX),
        y: Math.min(a.top, b.top),
        length: diff,
        label: `Δy ${diff}`,
      });
    }
  }

  if (b.left >= aRight) {
    const gap = b.left - aRight;
    if (gap > 0) lines.push({ orientation: "h", x: aRight, y: bCenterY, length: gap, label: `${gap}` });
  } else if (a.left >= bRight) {
    const gap = a.left - bRight;
    if (gap > 0) lines.push({ orientation: "h", x: bRight, y: bCenterY, length: gap, label: `${gap}` });
  } else {
    const diff = Math.abs(b.left - a.left);
    if (diff > 0) {
      lines.push({
        orientation: "h",
        x: Math.min(a.left, b.left),
        y: Math.min(aCenterY, bCenterY),
        length: diff,
        label: `Δx ${diff}`,
      });
    }
  }

  return lines;
}

export function rgbToHex(rgb: string): string {
  const m = rgb.match(/^rgba?\((\d+),\s*(\d+),\s*(\d+)/);
  if (!m) return rgb;
  const toHex = (v: string) => Number(v).toString(16).padStart(2, "0");
  return `#${toHex(m[1])}${toHex(m[2])}${toHex(m[3])}`.toUpperCase();
}

function escJsxText(raw: string): string {
  return String(raw || "").replace(/[{}<>]/g, "").trim();
}

export function generateReactCodeExport(screen: ScreenNodeData, tokens: DesignTokens): string {
  const compName = screen.id.replace(/[^a-zA-Z0-9]/g, "") || "Screen";
  const sections = screen.customSections ?? [];

  const renderSectionsJsx = () => {
    if (sections.length === 0) {
      return `        <section
          className="p-5 rounded-xl border border-slate-200/80 shadow-xs space-y-2"
          style={{ backgroundColor: "${tokens.cardBg}", borderRadius: "${tokens.radiusPx}px" }}
        >
          <h1 className="font-bold text-base">${escJsxText(screen.title)}</h1>
          <p className="text-xs leading-relaxed" style={{ color: "${tokens.textMuted}" }}>
            ${escJsxText(screen.summary || "由 Astmora Studio 活原型导出的 React 组件骨架")}
          </p>
        </section>`;
    }

    return sections
      .map((sec) => {
        const items = (sec.items ?? []).filter((x) => x.trim());
        const title = escJsxText(sec.title);
        const sub = escJsxText(sec.subtitle || "");
        if (sec.type === "hero") {
          return `        <header className="flex items-center justify-between gap-3 pb-3 border-b border-slate-200/70">
          <div>
            <h1 className="font-bold text-lg tracking-tight">${title}</h1>
            ${sub ? `<p className="text-xs text-slate-500 mt-0.5">${sub}</p>` : ""}
          </div>
          ${sec.badge ? `<span className="px-2.5 py-0.5 rounded-full text-xs font-semibold bg-emerald-50 text-emerald-700">${escJsxText(sec.badge)}</span>` : ""}
        </header>`;
        }
        if (sec.type === "kpi") {
          const cards = (items.length ? items : ["指标: 98%"])
            .map((it) => {
              const [k, v] = it.split(/[:：]/, 2);
              return `          <div className="p-4 rounded-xl border border-slate-200/80" style={{ backgroundColor: "${tokens.cardBg}" }}>
            <div className="text-xs text-slate-500">${escJsxText(k)}</div>
            <div className="text-xl font-bold mt-1 tabular-nums">${escJsxText(v || "—")}</div>
          </div>`;
            })
            .join("\n");
          return `        <div className="grid grid-cols-2 md:grid-cols-3 gap-3">\n${cards}\n        </div>`;
        }
        if (sec.type === "form") {
          const fields = (items.length ? items : ["名称 *"])
            .map(
              (f) => `            <label className="flex flex-col gap-1 text-xs font-medium">
              <span>${escJsxText(f)}</span>
              <input className="h-9 px-3 rounded-lg border border-slate-200 bg-transparent text-xs" placeholder="请输入${escJsxText(f.replace(/\*/g, ""))}" />
            </label>`
            )
            .join("\n");
          return `        <section className="p-4 rounded-xl border border-slate-200/80 space-y-3" style={{ backgroundColor: "${tokens.cardBg}" }}>
          <h2 className="font-semibold text-sm">${title}</h2>
          <div className="grid grid-cols-1 md:grid-cols-2 gap-3">\n${fields}\n          </div>
        </section>`;
        }
        if (sec.type === "list") {
          const rows = (items.length ? items : ["业务记录 #1"])
            .map(
              (it) => `            <li className="py-2.5 flex items-center justify-between text-xs border-b border-slate-100 last:border-0">
              <span className="font-medium">${escJsxText(it)}</span>
              <button type="button" className="px-2.5 py-1 rounded-md border border-slate-200 text-[11px]">查看</button>
            </li>`
            )
            .join("\n");
          return `        <section className="p-4 rounded-xl border border-slate-200/80 space-y-2" style={{ backgroundColor: "${tokens.cardBg}" }}>
          <h2 className="font-semibold text-sm">${title}</h2>
          <ul>\n${rows}\n          </ul>
        </section>`;
        }
        if (sec.type === "cta") {
          const pri = escJsxText(items[0] || title || "确认提交");
          const secBtn = items[1] ? escJsxText(items[1]) : "";
          return `        <footer className="pt-3 flex items-center justify-end gap-2">
          ${secBtn ? `<button type="button" className="px-4 py-2 rounded-lg border border-slate-200 text-xs font-semibold">${secBtn}</button>` : ""}
          <button type="button" className="px-5 py-2 rounded-lg text-white text-xs font-semibold" style={{ backgroundColor: "${tokens.brandColor}" }}>${pri}</button>
        </footer>`;
        }
        return `        <section className="p-4 rounded-xl border border-slate-200/80 space-y-1.5" style={{ backgroundColor: "${tokens.cardBg}" }}>
          <h2 className="font-semibold text-sm">${title}</h2>
          ${sub ? `<p className="text-xs text-slate-500">${sub}</p>` : ""}
        </section>`;
      })
      .join("\n");
  };

  return `// Auto-exported from Astmora Studio (${escJsxText(screen.title)} · ${screen.route})
// Viewport: ${screen.viewport} | Brand: ${tokens.brandColor} | Radius: ${tokens.radiusPx}px
// Linked PRD Blocks: ${screen.linkedBlockIds.join(", ") || "None"}

export function ${compName}Page() {
  return (
    <main
      className="min-h-screen flex flex-col"
      style={{ backgroundColor: "${tokens.surfaceBg}", color: "${tokens.textPrimary}" }}
    >
      <div className="max-w-4xl w-full mx-auto flex-1 p-5 space-y-4">
${renderSectionsJsx()}
      </div>
    </main>
  );
}
`;
}
