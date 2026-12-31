import { useEffect, useId, useState } from "react";
import { useWorkbenchStore } from "@/stores/workbenchStore";

interface MermaidPreviewProps {
  chart: string;
}

export function MermaidPreview({ chart }: MermaidPreviewProps) {
  const reactId = useId().replace(/:/g, "");
  const theme = useWorkbenchStore((s) => s.theme);
  const isDark = theme === "dark";
  const [svg, setSvg] = useState<string>("");
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    async function renderChart() {
      if (!chart.trim()) {
        setSvg("");
        return;
      }
      try {
        const mermaid = (await import("mermaid")).default;
        mermaid.initialize({
          startOnLoad: false,
          theme: isDark ? "dark" : "neutral",
          securityLevel: "strict",
          fontFamily: "inherit",
        });
        const rendered = await mermaid.render(`mmd_${reactId}_${Date.now()}`, chart);
        if (!cancelled) {
          setSvg(rendered.svg);
          setError(null);
        }
      } catch (err) {
        if (!cancelled) {
          setError(err instanceof Error ? err.message : "Mermaid 渲染失败");
        }
      }
    }
    void renderChart();
    return () => {
      cancelled = true;
    };
  }, [chart, reactId, isDark]);

  if (error) {
    return (
      <div className="p-3 rounded-xl bg-amber-500/10 border border-amber-500/30 text-xs text-amber-800 dark:text-amber-200 space-y-2">
        <div className="font-semibold">状态机语法预览异常</div>
        <pre className="text-[11px] font-mono whitespace-pre-wrap">{chart}</pre>
      </div>
    );
  }

  return (
    <div
      className="p-3 rounded-xl bg-[var(--panel)] border border-[var(--line)] overflow-x-auto [&_svg]:max-w-full [&_svg]:h-auto"
      dangerouslySetInnerHTML={{ __html: svg }}
    />
  );
}
