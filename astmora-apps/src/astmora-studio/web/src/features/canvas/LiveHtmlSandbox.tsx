import React, { useEffect, useMemo, useRef } from "react";
import type { DesignTokens, ScreenStates } from "@/types";

export type PrototypePreviewState = "normal" | "empty" | "loading" | "error";

export interface SandboxRedlineMeasure {
  tag: string;
  inspectKey: string;
  left: number;
  top: number;
  width: number;
  height: number;
  rightGap: number;
  bottomGap: number;
  fontSize: string;
  fontWeight: string;
  color: string;
  backgroundColor: string;
  borderRadius: string;
  padding: string;
  cssSnippet: string;
  tailwindHint: string;
  outerHtmlSnippet?: string;
}

interface LiveHtmlSandboxProps {
  screenId: string;
  htmlCode: string;
  tokens: DesignTokens;
  interactive: boolean;
  redlineEnabled?: boolean;
  previewState?: PrototypePreviewState;
  stateDescriptions?: ScreenStates;
  onRedlineHover?: (measure: SandboxRedlineMeasure | null) => void;
  onRedlineLock?: (measure: SandboxRedlineMeasure) => void;
  onNavigate?: (targetScreenId: string) => void;
  onResetState?: () => void;
}

function sanitizeCssToken(raw: unknown, fallback: string): string {
  const s = String(raw ?? "").trim();
  if (!s || /[;{}<>\\]|url\s*\(|expression\s*\(|@import/i.test(s) || /[\r\n\0]/.test(s)) {
    return fallback;
  }
  return s.slice(0, 64);
}

function clampTokenNumber(raw: unknown, min: number, max: number, fallback: number): number {
  const n = Number(raw);
  if (!Number.isFinite(n)) return fallback;
  return Math.min(max, Math.max(min, n));
}

function buildSandboxedDocument(
  screenId: string,
  htmlCode: string,
  tokens: DesignTokens,
  interactive: boolean,
  allowScroll: boolean
): string {
  const safeBottom = tokens.safeAreaBottom ? "18px" : "8px";
  const brandColor = sanitizeCssToken(tokens.brandColor, "#20744a");
  const brandSecondary = sanitizeCssToken(tokens.brandSecondary, "#239956");
  const surfaceBg = sanitizeCssToken(tokens.surfaceBg, "#F4F4F4");
  const cardBg = sanitizeCssToken(tokens.cardBg, "#FFFFFF");
  const textPrimary = sanitizeCssToken(tokens.textPrimary, "#1A1A1E");
  const textMuted = sanitizeCssToken(tokens.textMuted, "#6C6D76");
  const radiusPx = clampTokenNumber(tokens.radiusPx, 0, 64, 12);
  const fontScale = clampTokenNumber(tokens.fontScale, 0.7, 2.0, 1.0);
  return `<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<style>
  :root {
    --studio-brand: ${brandColor};
    --studio-brand-2: ${brandSecondary};
    --studio-surface: ${surfaceBg};
    --studio-card: ${cardBg};
    --studio-text: ${textPrimary};
    --studio-muted: ${textMuted};
    --studio-radius: ${radiusPx}px;
    --studio-font-scale: ${fontScale};
    --studio-safe-bottom: ${safeBottom};
  }
  * { box-sizing: border-box; }
  html, body {
    margin: 0;
    padding: 0;
    width: 100%;
    height: 100%;
    overflow-x: hidden;
    ${interactive || allowScroll ? "overflow-y: auto;" : "overflow: hidden;"}
    font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, "PingFang SC", "Microsoft YaHei", sans-serif;
    background: var(--studio-surface);
    color: var(--studio-text);
  }
  #__studio_state_overlay {
    position: fixed;
    inset: 0;
    z-index: 99999;
    background: var(--studio-surface);
    color: var(--studio-text);
    display: none;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    padding: 24px;
    text-align: center;
  }
  @keyframes __studio_pulse {
    0%, 100% { opacity: 0.45; }
    50% { opacity: 0.95; }
  }
  .__studio_skel {
    background: rgba(148, 163, 184, 0.28);
    border-radius: var(--studio-radius);
    animation: __studio_pulse 1.3s ease-in-out infinite;
  }
</style>
</head>
<body>
${htmlCode}
<div id="__studio_state_overlay"></div>
<script>
(function() {
  var SCREEN_ID = ${JSON.stringify(screenId)};
  var redlineOn = false;
  document.addEventListener('contextmenu', function(e) {
    if (!e.target || !(e.target.closest && e.target.closest('input, textarea, [contenteditable="true"]'))) {
      e.preventDefault();
    }
  });

  function escHtml(s) {
    return String(s || '').replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;');
  }

  function renderStateOverlay(state, desc) {
    var box = document.getElementById('__studio_state_overlay');
    if (!box) return;
    if (!state || state === 'normal') {
      box.style.display = 'none';
      box.innerHTML = '';
      return;
    }
    box.style.display = 'flex';
    if (state === 'loading') {
      box.innerHTML =
        '<div style="width:100%;max-width:340px;display:flex;flex-direction:column;gap:12px">' +
        '<div class="__studio_skel" style="height:28px;width:55%"></div>' +
        '<div class="__studio_skel" style="height:84px;width:100%"></div>' +
        '<div class="__studio_skel" style="height:64px;width:100%"></div>' +
        '<div class="__studio_skel" style="height:64px;width:85%"></div>' +
        '<div style="font-size:11.5px;color:var(--studio-muted);margin-top:6px">加载态预览 · ' + escHtml(desc || '正在拉取业务数据...') + '</div>' +
        '</div>';
    } else if (state === 'empty') {
      box.innerHTML =
        '<div style="max-width:290px;background:var(--studio-card);border:1px dashed rgba(148,163,184,0.5);border-radius:var(--studio-radius);padding:24px 18px;display:flex;flex-direction:column;align-items:center;gap:10px">' +
        '<div style="width:44px;height:44px;border-radius:999px;background:rgba(148,163,184,0.16);display:flex;align-items:center;justify-content:center;font-size:20px">📭</div>' +
        '<div style="font-weight:700;font-size:14px">暂无数据（空态）</div>' +
        '<div style="font-size:12px;color:var(--studio-muted);line-height:1.6">' + escHtml(desc || '当前页面还没有可展示的业务记录') + '</div>' +
        '<button type="button" onclick="window.parent.postMessage({type:\\'STUDIO_RESET_STATE\\',screenId:SCREEN_ID},\\'*\\')" style="margin-top:4px;border:0;background:var(--studio-brand);color:#fff;padding:8px 16px;border-radius:var(--studio-radius);font-size:12px;font-weight:600;cursor:pointer">返回正常态</button>' +
        '</div>';
    } else if (state === 'error') {
      box.innerHTML =
        '<div style="max-width:300px;background:var(--studio-card);border:1px solid rgba(239,68,68,0.35);border-radius:var(--studio-radius);padding:24px 18px;display:flex;flex-direction:column;align-items:center;gap:10px">' +
        '<div style="width:44px;height:44px;border-radius:999px;background:rgba(239,68,68,0.12);color:#dc2626;display:flex;align-items:center;justify-content:center;font-size:20px;font-weight:800">!</div>' +
        '<div style="font-weight:700;font-size:14px;color:#dc2626">加载异常（异常态）</div>' +
        '<div style="font-size:12px;color:var(--studio-muted);line-height:1.6">' + escHtml(desc || '接口响应超时或服务异常，请稍后重试') + '</div>' +
        '<button type="button" onclick="window.parent.postMessage({type:\\'STUDIO_RESET_STATE\\',screenId:SCREEN_ID},\\'*\\')" style="margin-top:4px;border:0;background:#dc2626;color:#fff;padding:8px 16px;border-radius:var(--studio-radius);font-size:12px;font-weight:600;cursor:pointer">重新加载</button>' +
        '</div>';
    }
  }

  function rgbToHex(rgb) {
    var m = /^rgba?\\((\\d+),\\s*(\\d+),\\s*(\\d+)/.exec(rgb || '');
    if (!m) return rgb || 'transparent';
    var h = function(n){ return Number(n).toString(16).padStart(2, '0'); };
    return ('#' + h(m[1]) + h(m[2]) + h(m[3])).toUpperCase();
  }

  function measure(el) {
    if (!el || el === document.body || el === document.documentElement) return null;
    var node = el.closest ? (el.closest('[data-inspect]') || el) : el;
    if (!node || node === document.body || node === document.documentElement || node.id === '__studio_state_overlay') return null;
    var r = node.getBoundingClientRect();
    var cs = window.getComputedStyle(node);
    var left = Math.max(0, Math.round(r.left));
    var top = Math.max(0, Math.round(r.top));
    var width = Math.round(r.width);
    var height = Math.round(r.height);
    var rightGap = Math.max(0, Math.round(window.innerWidth - r.right));
    var bottomGap = Math.max(0, Math.round(window.innerHeight - r.bottom));
    var color = rgbToHex(cs.color);
    var bg = cs.backgroundColor === 'rgba(0, 0, 0, 0)' ? 'transparent' : rgbToHex(cs.backgroundColor);
    return {
      tag: node.tagName.toLowerCase(),
      inspectKey: node.getAttribute('data-inspect') || node.tagName.toLowerCase(),
      left: left,
      top: top,
      width: width,
      height: height,
      rightGap: rightGap,
      bottomGap: bottomGap,
      fontSize: cs.fontSize,
      fontWeight: cs.fontWeight,
      color: color,
      backgroundColor: bg,
      borderRadius: cs.borderRadius,
      padding: cs.padding,
      cssSnippet: [
        'width: ' + width + 'px;',
        'height: ' + height + 'px;',
        'font-size: ' + cs.fontSize + ';',
        'font-weight: ' + cs.fontWeight + ';',
        'color: ' + color + ';',
        'background: ' + bg + ';',
        'border-radius: ' + cs.borderRadius + ';',
        'padding: ' + cs.padding + ';'
      ].join('\\n'),
      tailwindHint: 'w-[' + width + 'px] h-[' + height + 'px] text-[' + cs.fontSize + '] rounded-[' + cs.borderRadius + '] text-[' + color + ']',
      outerHtmlSnippet: String(node.outerHTML || '').replace(/\\s+/g, ' ').slice(0, 360)
    };
  }

  window.addEventListener('message', function(ev) {
    if (ev.source !== window.parent) return;
    var d = ev.data || {};
    if (d.screenId !== SCREEN_ID) return;
    if (d.type === 'STUDIO_SET_REDLINE') {
      redlineOn = !!d.enabled;
      document.body.style.cursor = redlineOn ? 'pointer' : '';
    } else if (d.type === 'STUDIO_SET_STATE') {
      renderStateOverlay(d.state, d.desc);
    } else if (d.type === 'STUDIO_SET_TOKENS' && d.tokens) {
      var t = d.tokens;
      var root = document.documentElement.style;
      root.setProperty('--studio-brand', t.brandColor);
      root.setProperty('--studio-brand-2', t.brandSecondary);
      root.setProperty('--studio-surface', t.surfaceBg);
      root.setProperty('--studio-card', t.cardBg);
      root.setProperty('--studio-text', t.textPrimary);
      root.setProperty('--studio-muted', t.textMuted);
      root.setProperty('--studio-radius', t.radiusPx + 'px');
      root.setProperty('--studio-font-scale', String(t.fontScale));
      root.setProperty('--studio-safe-bottom', t.safeAreaBottom ? '18px' : '8px');
    }
  });

  document.addEventListener('mousemove', function(e) {
    if (!redlineOn) return;
    var m = measure(e.target);
    if (m) window.parent.postMessage({ type: 'STUDIO_REDLINE_HOVER', screenId: SCREEN_ID, measure: m }, '*');
  }, true);

  document.addEventListener('mouseleave', function() {
    if (!redlineOn) return;
    window.parent.postMessage({ type: 'STUDIO_REDLINE_HOVER', screenId: SCREEN_ID, measure: null }, '*');
  });

  document.addEventListener('click', function(e) {
    if (redlineOn) {
      e.preventDefault();
      e.stopPropagation();
      var m = measure(e.target);
      if (m) window.parent.postMessage({ type: 'STUDIO_REDLINE_LOCK', screenId: SCREEN_ID, measure: m }, '*');
      return;
    }
    var navNode = e.target && e.target.closest ? e.target.closest('[data-studio-nav]') : null;
    if (navNode) {
      var targetId = navNode.getAttribute('data-studio-nav');
      if (targetId) {
        e.preventDefault();
        window.parent.postMessage({ type: 'STUDIO_NAVIGATE', screenId: SCREEN_ID, targetScreenId: targetId }, '*');
      }
    }
  }, true);
})();
</script>
</body>
</html>`;
}

export const LiveHtmlSandbox = React.memo(function LiveHtmlSandbox({
  screenId,
  htmlCode,
  tokens,
  interactive,
  redlineEnabled = false,
  previewState = "normal",
  stateDescriptions,
  onRedlineHover,
  onRedlineLock,
  onNavigate,
  onResetState,
}: LiveHtmlSandboxProps) {
  const iframeRef = useRef<HTMLIFrameElement>(null);

  const initialTokensRef = useRef(tokens);
  const srcDoc = useMemo(
    () => buildSandboxedDocument(screenId, htmlCode, initialTokensRef.current, interactive, redlineEnabled),
    [screenId, htmlCode, interactive, redlineEnabled]
  );

  const stateDesc = stateDescriptions?.[previewState] || "";

  useEffect(() => {
    const win = iframeRef.current?.contentWindow;
    if (!win) return;
    win.postMessage({ type: "STUDIO_SET_TOKENS", screenId, tokens }, "*");
  }, [screenId, tokens]);

  useEffect(() => {
    const win = iframeRef.current?.contentWindow;
    if (!win) return;
    win.postMessage({ type: "STUDIO_SET_REDLINE", screenId, enabled: redlineEnabled }, "*");
  }, [screenId, redlineEnabled]);

  useEffect(() => {
    const win = iframeRef.current?.contentWindow;
    if (!win) return;
    win.postMessage({ type: "STUDIO_SET_STATE", screenId, state: previewState, desc: stateDesc }, "*");
  }, [screenId, previewState, stateDesc]);

  useEffect(() => {
    const handler = (ev: MessageEvent) => {
      if (ev.source !== iframeRef.current?.contentWindow) return;
      const data = ev.data as
        | {
            type?: string;
            screenId?: string;
            measure?: SandboxRedlineMeasure | null;
            targetScreenId?: string;
          }
        | undefined;
      if (!data || data.screenId !== screenId) return;
      if (redlineEnabled && data.type === "STUDIO_REDLINE_HOVER") {
        onRedlineHover?.(data.measure ?? null);
      } else if (redlineEnabled && data.type === "STUDIO_REDLINE_LOCK" && data.measure) {
        onRedlineLock?.(data.measure);
      } else if (data.type === "STUDIO_NAVIGATE" && data.targetScreenId) {
        onNavigate?.(data.targetScreenId);
      } else if (data.type === "STUDIO_RESET_STATE") {
        onResetState?.();
      }
    };
    window.addEventListener("message", handler);
    return () => window.removeEventListener("message", handler);
  }, [screenId, redlineEnabled, onRedlineHover, onRedlineLock, onNavigate, onResetState]);

  const handleLoad = () => {
    const win = iframeRef.current?.contentWindow;
    if (!win) return;
    win.postMessage({ type: "STUDIO_SET_TOKENS", screenId, tokens }, "*");
    win.postMessage({ type: "STUDIO_SET_REDLINE", screenId, enabled: redlineEnabled }, "*");
    win.postMessage({ type: "STUDIO_SET_STATE", screenId, state: previewState, desc: stateDesc }, "*");
  };

  return (
    <iframe
      ref={iframeRef}
      title={`live-sandbox-${screenId}`}
      srcDoc={srcDoc}
      sandbox="allow-scripts"
      onLoad={handleLoad}
      className={`w-full h-full border-0 block ${
        interactive || redlineEnabled ? "pointer-events-auto" : "pointer-events-none"
      }`}
      style={{ backgroundColor: tokens.surfaceBg }}
    />
  );
});
