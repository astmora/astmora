import React from "react";
import { AlertTriangle, Inbox, Layers, Sparkles } from "lucide-react";
import type { DesignTokens, ScreenNodeData } from "@/types";
import {
  LiveHtmlSandbox,
  type PrototypePreviewState,
  type SandboxRedlineMeasure,
} from "./LiveHtmlSandbox";

interface LiveScreenRendererProps {
  screen: ScreenNodeData;
  tokens: DesignTokens;
  interactive?: boolean;
  redlineEnabled?: boolean;
  previewState?: PrototypePreviewState;
  onResetPreviewState?: () => void;
  onSandboxRedlineHover?: (measure: SandboxRedlineMeasure | null) => void;
  onSandboxRedlineLock?: (measure: SandboxRedlineMeasure) => void;
  onNavigate?: (targetScreenId: string) => void;
}

export const LiveScreenRenderer = React.memo(function LiveScreenRenderer({
  screen,
  tokens,
  interactive = false,
  redlineEnabled = false,
  previewState = "normal",
  onResetPreviewState,
  onSandboxRedlineHover,
  onSandboxRedlineLock,
  onNavigate,
}: LiveScreenRendererProps) {
  const baseStyle: React.CSSProperties = {
    backgroundColor: tokens.surfaceBg,
    color: tokens.textPrimary,
    fontSize: `${Math.round(13 * tokens.fontScale)}px`,
  };

  const cardStyle: React.CSSProperties = {
    backgroundColor: tokens.cardBg,
    borderRadius: `${tokens.radiusPx}px`,
  };

  const btnPrimaryStyle: React.CSSProperties = {
    background: `linear-gradient(90deg, ${tokens.brandSecondary}, ${tokens.brandColor})`,
    borderRadius: `${Math.min(tokens.radiusPx + 8, 999)}px`,
    color: "#ffffff",
  };

  // 1. Uploaded design image / high-fidelity mockup
  if ((screen.template === "uploaded-image" || screen.imageDataUrl) && screen.imageDataUrl) {
    return (
      <div
        style={baseStyle}
        className="w-full h-full flex flex-col overflow-auto bg-[#f4f5f7] items-center relative"
      >
        <img
          src={screen.imageDataUrl}
          alt={screen.title}
          data-inspect="uploaded-design-image"
          className="w-full h-auto block select-none"
        />
        {previewState !== "normal" && (
          <NonHtmlStateOverlay
            state={previewState}
            desc={screen.states?.[previewState] || ""}
            tokens={tokens}
            onReset={onResetPreviewState}
          />
        )}
      </div>
    );
  }

  // 2. Sandboxed interactive HTML prototype (templates + AI-generated + user-edited)
  if (screen.htmlCode && screen.htmlCode.trim().length > 0) {
    return (
      <LiveHtmlSandbox
        screenId={screen.id}
        htmlCode={screen.htmlCode}
        tokens={tokens}
        interactive={interactive}
        redlineEnabled={redlineEnabled}
        previewState={previewState}
        stateDescriptions={screen.states}
        onRedlineHover={onSandboxRedlineHover}
        onRedlineLock={onSandboxRedlineLock}
        onNavigate={onNavigate}
        onResetState={onResetPreviewState}
      />
    );
  }

  // 3. Structured custom sections / wireframe fallback
  const sections = screen.customSections ?? [];

  return (
    <div style={baseStyle} className="w-full h-full flex flex-col overflow-hidden relative select-none">
      <div
        data-inspect="screen-header"
        className="px-4 py-3 shrink-0 text-white"
        style={{
          background: `linear-gradient(135deg, ${tokens.brandColor}, ${tokens.brandSecondary})`,
        }}
      >
        <div className="font-bold text-[15px] truncate">{screen.title}</div>
        <div className="text-[11px] font-mono opacity-85 truncate mt-0.5">
          {screen.route || `/${screen.id}`}
        </div>
      </div>

      <div className="flex-1 overflow-y-auto p-3.5 space-y-3">
        {screen.summary && (
          <div
            data-inspect="screen-summary-card"
            style={cardStyle}
            className="p-3 border border-black/8 text-[12px] leading-relaxed"
          >
            <div className="text-[11px] font-semibold mb-1 flex items-center gap-1" style={{ color: tokens.brandColor }}>
              <Sparkles className="w-3 h-3" />
              页面目标说明
            </div>
            <div style={{ color: tokens.textMuted }}>{screen.summary}</div>
          </div>
        )}

        {sections.length > 0 ? (
          sections.map((sec) => (
            <div
              key={sec.id}
              data-inspect={`section-${sec.id}`}
              style={cardStyle}
              className="p-3 border border-black/8 space-y-1.5"
            >
              <div className="flex items-center justify-between gap-2">
                <span className="font-semibold text-[13px]">{sec.title}</span>
                {sec.badge && (
                  <span
                    className="px-2 py-0.5 rounded-full text-[10px] font-semibold text-white"
                    style={{ backgroundColor: tokens.brandColor }}
                  >
                    {sec.badge}
                  </span>
                )}
              </div>
              {sec.subtitle && (
                <div className="text-[11.5px]" style={{ color: tokens.textMuted }}>
                  {sec.subtitle}
                </div>
              )}
              {sec.items && sec.items.length > 0 && (
                <ul className="space-y-1 pt-1 text-[11.5px]" style={{ color: tokens.textPrimary }}>
                  {sec.items.map((it, idx) => (
                    <li key={idx} className="flex items-center gap-1.5">
                      <span
                        className="w-1.5 h-1.5 rounded-full shrink-0"
                        style={{ backgroundColor: tokens.brandColor }}
                      />
                      <span>{it}</span>
                    </li>
                  ))}
                </ul>
              )}
            </div>
          ))
        ) : (
          <div
            data-inspect="empty-wireframe-hint"
            style={cardStyle}
            className="p-5 border border-dashed border-black/15 text-center space-y-2"
          >
            <Layers className="w-6 h-6 mx-auto opacity-45" />
            <div className="font-semibold text-[12.5px]">空白交互画板</div>
            <div className="text-[11px]" style={{ color: tokens.textMuted }}>
              双击打开精审，可一键套用交互原型模板或实时编辑 HTML 活代码
            </div>
          </div>
        )}
      </div>

      <div
        data-inspect="screen-footer-cta"
        className={`px-3.5 pt-2 border-t border-black/8 bg-white/95 shrink-0 ${
          tokens.safeAreaBottom ? "pb-4" : "pb-2.5"
        }`}
      >
        <button
          type="button"
          disabled={!interactive}
          style={btnPrimaryStyle}
          className="w-full py-2 font-semibold text-[12.5px]"
        >
          主操作按钮
        </button>
      </div>

      {previewState !== "normal" && (
        <NonHtmlStateOverlay
          state={previewState}
          desc={screen.states?.[previewState] || ""}
          tokens={tokens}
          onReset={onResetPreviewState}
        />
      )}
    </div>
  );
});

function NonHtmlStateOverlay({
  state,
  desc,
  tokens,
  onReset,
}: {
  state: Exclude<PrototypePreviewState, "normal">;
  desc: string;
  tokens: DesignTokens;
  onReset?: () => void;
}) {
  return (
    <div
      className="absolute inset-0 z-20 flex flex-col items-center justify-center p-6 text-center backdrop-blur-[1px]"
      style={{ backgroundColor: tokens.surfaceBg, color: tokens.textPrimary }}
    >
      {state === "loading" ? (
        <div className="w-full max-w-[280px] space-y-3">
          <div className="h-6 w-1/2 rounded bg-slate-300/60 animate-pulse" />
          <div className="h-20 w-full rounded-xl bg-slate-300/60 animate-pulse" />
          <div className="h-14 w-full rounded-xl bg-slate-300/60 animate-pulse" />
          <div className="text-[11px]" style={{ color: tokens.textMuted }}>
            加载态 · {desc || "数据加载中..."}
          </div>
        </div>
      ) : state === "empty" ? (
        <div
          className="max-w-[260px] p-5 border border-dashed border-black/20 space-y-2.5"
          style={{ backgroundColor: tokens.cardBg, borderRadius: `${tokens.radiusPx}px` }}
        >
          <Inbox className="w-7 h-7 mx-auto opacity-50" />
          <div className="font-bold text-[13.5px]">暂无数据（空态）</div>
          <div className="text-[11.5px]" style={{ color: tokens.textMuted }}>
            {desc || "当前暂无可展示内容"}
          </div>
          {onReset && (
            <button
              type="button"
              onClick={onReset}
              className="px-3.5 py-1.5 rounded-lg text-white text-[11.5px] font-semibold"
              style={{ backgroundColor: tokens.brandColor }}
            >
              返回正常态
            </button>
          )}
        </div>
      ) : (
        <div
          className="max-w-[260px] p-5 border border-red-400/50 space-y-2.5"
          style={{ backgroundColor: tokens.cardBg, borderRadius: `${tokens.radiusPx}px` }}
        >
          <AlertTriangle className="w-7 h-7 mx-auto text-red-500" />
          <div className="font-bold text-[13.5px] text-red-600">异常态预览</div>
          <div className="text-[11.5px]" style={{ color: tokens.textMuted }}>
            {desc || "请求失败，请检查网络后重试"}
          </div>
          {onReset && (
            <button
              type="button"
              onClick={onReset}
              className="px-3.5 py-1.5 rounded-lg bg-red-600 text-white text-[11.5px] font-semibold"
            >
              重试并恢复
            </button>
          )}
        </div>
      )}
    </div>
  );
}
