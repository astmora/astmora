import React, { lazy, Suspense, useState } from "react";
import { useWorkbenchStore } from "@/stores/workbenchStore";

const LazyMermaidPreview = lazy(() =>
  import("@/features/prd/MermaidPreview").then((m) => ({ default: m.MermaidPreview }))
);

interface MarkdownViewProps {
  content: string;
  onToggleCheckbox?: (lineIndex: number, checked: boolean) => void;
  className?: string;
}

function isSafeHref(raw: string): boolean {
  const url = raw.trim().toLowerCase();
  return (
    url.startsWith("https://") ||
    url.startsWith("http://") ||
    url.startsWith("mailto:") ||
    url.startsWith("/") ||
    url.startsWith("./") ||
    url.startsWith("#")
  );
}

function isSafeImgSrc(raw: string): boolean {
  const url = raw.trim().toLowerCase();
  return (
    url.startsWith("https://") ||
    url.startsWith("http://") ||
    url.startsWith("/") ||
    url.startsWith("./") ||
    url.startsWith("data:image/")
  );
}

const INLINE_RE =
  /(`[^`]+`|!\[[^\]]*\]\([^)\s]+\)|\[[^\]]+\]\([^)\s]+\)|\*\*[^*\n]+\*\*|~~[^~\n]+~~|\*(?!\s)[^*\n]+?(?<!\s)\*|#[A-Z]+-[A-Za-z0-9-]+)/g;

function renderInline(
  text: string,
  onRefClick: (refId: string) => void,
  onImageClick: (src: string, alt: string) => void
): React.ReactNode[] {
  const tokens = text.split(INLINE_RE);
  return tokens.map((tok, i) => {
    if (!tok) return null;
    if (tok.startsWith("`") && tok.endsWith("`") && tok.length > 2) {
      return (
        <code
          key={i}
          className="px-1.5 py-0.5 rounded bg-[var(--surface-subtle)] border border-[var(--line)] font-mono text-[11.5px] text-[var(--text)]"
        >
          {tok.slice(1, -1)}
        </code>
      );
    }
    const imgMatch = tok.match(/^!\[([^\]]*)\]\(([^)\s]+)\)$/);
    if (imgMatch && isSafeImgSrc(imgMatch[2])) {
      return (
        <img
          key={i}
          src={imgMatch[2]}
          alt={imgMatch[1]}
          loading="lazy"
          onClick={(e) => {
            e.stopPropagation();
            onImageClick(imgMatch[2], imgMatch[1]);
          }}
          title="点击放大查看图片"
          className="max-w-full max-h-72 rounded-lg border border-[var(--line)] my-1.5 inline-block cursor-zoom-in hover:opacity-95 transition"
        />
      );
    }
    const linkMatch = tok.match(/^\[([^\]]+)\]\(([^)\s]+)\)$/);
    if (linkMatch && isSafeHref(linkMatch[2])) {
      const external = /^https?:\/\//i.test(linkMatch[2]);
      return (
        <a
          key={i}
          href={linkMatch[2]}
          target={external ? "_blank" : undefined}
          rel={external ? "noopener noreferrer" : undefined}
          className="text-[var(--accent)] underline decoration-[var(--accent)]/40 hover:decoration-[var(--accent)]"
        >
          {linkMatch[1]}
        </a>
      );
    }
    if (tok.startsWith("**") && tok.endsWith("**") && tok.length > 4) {
      return (
        <strong key={i} className="font-semibold text-[var(--text)]">
          {tok.slice(2, -2)}
        </strong>
      );
    }
    if (tok.startsWith("~~") && tok.endsWith("~~") && tok.length > 4) {
      return (
        <del key={i} className="line-through text-[var(--muted)]">
          {tok.slice(2, -2)}
        </del>
      );
    }
    if (tok.startsWith("*") && tok.endsWith("*") && tok.length > 2) {
      return (
        <em key={i} className="italic">
          {tok.slice(1, -1)}
        </em>
      );
    }
    if (/^#[A-Z]+-[A-Za-z0-9-]+$/.test(tok)) {
      const refId = tok.slice(1);
      return (
        <button
          key={i}
          type="button"
          onClick={(e) => {
            e.stopPropagation();
            onRefClick(refId);
          }}
          className="inline-flex items-center px-1.5 py-0.5 mx-0.5 rounded bg-[var(--accent-soft)] text-[var(--accent)] font-mono text-[11.5px] font-medium hover:underline"
        >
          {tok}
        </button>
      );
    }
    return tok;
  });
}

function splitTableRow(line: string): string[] {
  const trimmed = line.trim().replace(/^\|/, "").replace(/\|$/, "");
  return trimmed.split("|").map((cell) => cell.trim());
}

function isTableSeparator(line: string): boolean {
  const trimmed = line.trim();
  if (!trimmed.includes("|") && !trimmed.includes("-")) return false;
  const cells = splitTableRow(trimmed);
  return cells.length >= 1 && cells.every((c) => /^:?-{3,}:?$/.test(c));
}

function parseTableAlignments(line: string): Array<"left" | "center" | "right"> {
  return splitTableRow(line).map((c) => {
    if (c.startsWith(":") && c.endsWith(":")) return "center";
    if (c.endsWith(":")) return "right";
    return "left";
  });
}

export function MarkdownView({
  content,
  onToggleCheckbox,
  className = "",
}: MarkdownViewProps) {
  const openDrawer = useWorkbenchStore((s) => s.openDrawer);
  const [lightbox, setLightbox] = useState<{ src: string; alt: string } | null>(null);

  const handleImageClick = (src: string, alt: string) => setLightbox({ src, alt });

  const handleRefClick = (refId: string) => {
    if (
      refId.startsWith("PRD") ||
      refId.startsWith("FEAT") ||
      refId.startsWith("AC") ||
      refId.startsWith("RULE")
    ) {
      openDrawer({ type: "prd_block", id: refId });
    } else if (refId.startsWith("SCR") || refId.startsWith("IMG") || refId.startsWith("scr-")) {
      openDrawer({ type: "screen", id: refId });
    } else if (refId.startsWith("TC-")) {
      openDrawer({ type: "test_case", id: refId });
    } else {
      openDrawer({ type: "work_item", id: refId });
    }
  };

  const lines = (content || "").split(/\r?\n/);
  const nodes: React.ReactNode[] = [];

  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i];
    const trimmed = line.trim();

    // Fenced code blocks
    if (trimmed.startsWith("```")) {
      const lang = trimmed.slice(3).trim();
      const codeLines: string[] = [];
      let j = i + 1;
      while (j < lines.length && !lines[j].trim().startsWith("```")) {
        codeLines.push(lines[j]);
        j += 1;
      }
      const codeBody = codeLines.join("\n");
      if (lang.toLowerCase() === "mermaid") {
        nodes.push(
          <div key={`mmd-${i}`} className="my-2.5">
            <Suspense
              fallback={
                <div className="p-3 rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)] text-[11.5px] text-[var(--muted)]">
                  正在渲染 Mermaid 流程图...
                </div>
              }
            >
              <LazyMermaidPreview chart={codeBody} />
            </Suspense>
          </div>
        );
      } else {
        nodes.push(
          <div key={`code-${i}`} className="my-2 rounded-xl overflow-hidden border border-slate-800 bg-slate-950">
            {lang && (
              <div className="px-3 py-1 text-[10.5px] font-mono uppercase tracking-wider text-slate-400 border-b border-slate-800/80 bg-slate-900/70">
                {lang}
              </div>
            )}
            <pre className="p-3 text-slate-100 font-mono text-[12px] overflow-x-auto leading-relaxed">
              {codeBody}
            </pre>
          </div>
        );
      }
      i = j;
      continue;
    }

    // Blank spacer
    if (!trimmed) {
      nodes.push(<div key={`sp-${i}`} className="h-2" />);
      continue;
    }

    // Horizontal rule
    if (/^(?:-{3,}|\*{3,}|_{3,})$/.test(trimmed)) {
      nodes.push(<hr key={`hr-${i}`} className="my-3 border-[var(--line)]" />);
      continue;
    }

    // GFM Table
    if (
      trimmed.includes("|") &&
      i + 1 < lines.length &&
      isTableSeparator(lines[i + 1])
    ) {
      const headers = splitTableRow(line);
      const alignments = parseTableAlignments(lines[i + 1]);
      const rows: string[][] = [];
      let j = i + 2;
      while (j < lines.length && lines[j].trim().includes("|") && !lines[j].trim().startsWith("```")) {
        rows.push(splitTableRow(lines[j]));
        j += 1;
      }
      nodes.push(
        <div
          key={`tbl-${i}`}
          className="my-2.5 overflow-x-auto rounded-xl border border-[var(--line)] bg-[var(--panel)]"
        >
          <table className="w-full text-left border-collapse text-[12px]">
            <thead>
              <tr className="bg-[var(--surface-subtle)] border-b border-[var(--line)]">
                {headers.map((h, ci) => (
                  <th
                    key={ci}
                    style={{ textAlign: alignments[ci] ?? "left" }}
                    className="px-3 py-2 font-semibold text-[var(--text)] border-r border-[var(--line)] last:border-0"
                  >
                    {renderInline(h, handleRefClick, handleImageClick)}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody className="divide-y divide-[var(--line)]">
              {rows.map((row, ri) => (
                <tr key={ri} className="hover:bg-[var(--surface-subtle)]/50">
                  {headers.map((_, ci) => (
                    <td
                      key={ci}
                      style={{ textAlign: alignments[ci] ?? "left" }}
                      className="px-3 py-2 text-[var(--text)] border-r border-[var(--line)] last:border-0 align-top"
                    >
                      {renderInline(row[ci] ?? "", handleRefClick, handleImageClick)}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      );
      i = j - 1;
      continue;
    }

    // Headings
    if (trimmed.startsWith("#### ")) {
      nodes.push(
        <h5 key={i} className="text-[13px] font-semibold text-[var(--text)] mt-2 mb-1">
          {renderInline(trimmed.slice(5), handleRefClick, handleImageClick)}
        </h5>
      );
      continue;
    }
    if (trimmed.startsWith("### ")) {
      nodes.push(
        <h4 key={i} className="text-[13.5px] font-semibold text-[var(--text)] mt-2.5 mb-1">
          {renderInline(trimmed.slice(4), handleRefClick, handleImageClick)}
        </h4>
      );
      continue;
    }
    if (trimmed.startsWith("## ")) {
      nodes.push(
        <h3
          key={i}
          className="text-[14.5px] font-bold text-[var(--text)] mt-3 mb-1.5 pb-1 border-b border-[var(--line)]"
        >
          {renderInline(trimmed.slice(3), handleRefClick, handleImageClick)}
        </h3>
      );
      continue;
    }
    if (trimmed.startsWith("# ")) {
      nodes.push(
        <h2 key={i} className="text-[16px] font-bold text-[var(--text)] mt-2 mb-2">
          {renderInline(trimmed.slice(2), handleRefClick, handleImageClick)}
        </h2>
      );
      continue;
    }

    // Blockquotes (group consecutive lines)
    if (trimmed.startsWith("> ")) {
      const quoteLines: string[] = [trimmed.slice(2)];
      let j = i + 1;
      while (j < lines.length && lines[j].trim().startsWith("> ")) {
        quoteLines.push(lines[j].trim().slice(2));
        j += 1;
      }
      nodes.push(
        <blockquote
          key={`bq-${i}`}
          className="pl-3 py-0.5 border-l-2 border-[var(--accent)] bg-[var(--accent-soft)]/30 rounded-r-md text-[var(--muted)] my-1.5 space-y-0.5"
        >
          {quoteLines.map((ql, qi) => (
            <p key={qi} className="text-[12.5px] leading-relaxed">
              {renderInline(ql, handleRefClick, handleImageClick)}
            </p>
          ))}
        </blockquote>
      );
      i = j - 1;
      continue;
    }

    // Checkbox task item
    const checkMatch = line.match(/^(\s*)[-*]\s+\[( |x|X)\]\s+(.*)$/);
    if (checkMatch) {
      const indentPx = Math.min(48, Math.floor(checkMatch[1].length / 2) * 14);
      const checked = checkMatch[2].toLowerCase() === "x";
      const lineIndex = i;
      nodes.push(
        <label
          key={i}
          style={{ paddingLeft: `${indentPx}px` }}
          onMouseDown={(e) => {
            if (onToggleCheckbox) e.stopPropagation();
          }}
          className={`flex items-start gap-2 my-1 cursor-pointer text-[13px] ${
            onToggleCheckbox ? "nodrag" : ""
          }`}
        >
          <input
            type="checkbox"
            checked={checked}
            disabled={!onToggleCheckbox}
            onChange={(e) => onToggleCheckbox?.(lineIndex, e.target.checked)}
            className="nodrag mt-0.5 accent-[var(--accent)]"
          />
          <span className={checked ? "line-through text-[var(--muted)]" : "text-[var(--text)]"}>
            {renderInline(checkMatch[3], handleRefClick, handleImageClick)}
          </span>
        </label>
      );
      continue;
    }

    // Unordered list item (with nesting support)
    const ulMatch = line.match(/^(\s*)[-*]\s+(.*)$/);
    if (ulMatch) {
      const indentPx = 8 + Math.min(48, Math.floor(ulMatch[1].length / 2) * 14);
      nodes.push(
        <div
          key={i}
          style={{ paddingLeft: `${indentPx}px` }}
          className="flex items-start gap-2 my-0.5 text-[13px]"
        >
          <span className="text-[var(--accent)] font-bold shrink-0">•</span>
          <span className="leading-relaxed">
            {renderInline(ulMatch[2], handleRefClick, handleImageClick)}
          </span>
        </div>
      );
      continue;
    }

    // Ordered list item (with nesting support)
    const olMatch = line.match(/^(\s*)(\d+\.)\s+(.*)$/);
    if (olMatch) {
      const indentPx = 8 + Math.min(48, Math.floor(olMatch[1].length / 2) * 14);
      nodes.push(
        <div
          key={i}
          style={{ paddingLeft: `${indentPx}px` }}
          className="flex items-start gap-2 my-0.5 text-[13px]"
        >
          <span className="font-mono text-[11.5px] text-[var(--muted)] shrink-0 mt-0.5">
            {olMatch[2]}
          </span>
          <span className="leading-relaxed">
            {renderInline(olMatch[3], handleRefClick, handleImageClick)}
          </span>
        </div>
      );
      continue;
    }

    // Regular paragraph
    nodes.push(
      <p key={i} className="text-[13px] leading-relaxed text-[var(--text)]">
        {renderInline(line, handleRefClick, handleImageClick)}
      </p>
    );
  }

  return (
    <>
      <div className={`space-y-0.5 ${className}`}>{nodes}</div>
      {lightbox && (
        <div
          onClick={() => setLightbox(null)}
          className="fixed inset-0 z-[70] bg-black/80 backdrop-blur-xs flex items-center justify-center p-6 cursor-zoom-out"
        >
          <img
            src={lightbox.src}
            alt={lightbox.alt}
            className="max-w-[92vw] max-h-[88vh] rounded-xl shadow-2xl border border-white/15"
          />
        </div>
      )}
    </>
  );
}
