import { Palette, RotateCcw, Save, X } from "lucide-react";
import type { DesignTokens } from "@/types";

const TOKEN_PRESETS: { name: string; patch: Partial<DesignTokens> }[] = [
  {
    name: "森林绿",
    patch: { brandColor: "#1f7a4c", brandSecondary: "#2fa36b", surfaceBg: "#f6f8f7", cardBg: "#ffffff" },
  },
  {
    name: "科技蓝",
    patch: { brandColor: "#2563eb", brandSecondary: "#3b82f6", surfaceBg: "#f4f7fb", cardBg: "#ffffff" },
  },
  {
    name: "活力橙",
    patch: { brandColor: "#ea580c", brandSecondary: "#f97316", surfaceBg: "#faf6f2", cardBg: "#ffffff" },
  },
  {
    name: "极光紫",
    patch: { brandColor: "#7c3aed", brandSecondary: "#a855f7", surfaceBg: "#f7f5fc", cardBg: "#ffffff" },
  },
  {
    name: "极简黑",
    patch: { brandColor: "#18181b", brandSecondary: "#3f3f46", surfaceBg: "#f5f5f6", cardBg: "#ffffff" },
  },
  {
    name: "玫瑰红",
    patch: { brandColor: "#e11d48", brandSecondary: "#f43f5e", surfaceBg: "#fdf5f7", cardBg: "#ffffff" },
  },
];

export function LiveTokenDrawer({
  tokens,
  dirty,
  saving,
  canWrite,
  onChange,
  onReset,
  onSave,
  onClose,
}: {
  tokens: DesignTokens;
  dirty: boolean;
  saving: boolean;
  canWrite: boolean;
  onChange: (next: DesignTokens) => void;
  onReset: () => void;
  onSave: () => Promise<void>;
  onClose: () => void;
}) {
  const set = <K extends keyof DesignTokens>(key: K, val: DesignTokens[K]) => {
    onChange({ ...tokens, [key]: val });
  };

  return (
    <div
      onContextMenu={(e) => e.stopPropagation()}
      className="absolute top-16 right-3 z-30 w-[308px] rounded-2xl border border-[var(--line-strong)] bg-[var(--card)]/96 backdrop-blur-md shadow-2xl overflow-hidden text-xs text-[var(--text)]"
    >
      <div className="px-3.5 py-2.5 border-b border-[var(--line)] bg-[var(--panel)] flex items-center justify-between">
        <span className="font-semibold flex items-center gap-1.5">
          <Palette className="w-3.5 h-3.5 text-[var(--accent)]" />
          Design Tokens 实时换肤
        </span>
        <button
          type="button"
          onClick={onClose}
          className="p-1 rounded hover:bg-[var(--surface-subtle)] text-[var(--muted)]"
        >
          <X className="w-3.5 h-3.5" />
        </button>
      </div>

      <div className="p-3.5 space-y-3.5 max-h-[72vh] overflow-y-auto">
        {/* Preset Swatches */}
        <div className="space-y-1.5">
          <div className="text-[11px] font-medium text-[var(--muted)]">
            一键配色主题（60fps 全画布实时生效）
          </div>
          <div className="grid grid-cols-3 gap-1.5">
            {TOKEN_PRESETS.map((p) => (
              <button
                key={p.name}
                type="button"
                onClick={() => onChange({ ...tokens, ...p.patch })}
                className="px-2 py-1.5 rounded-lg border border-[var(--line)] bg-[var(--panel)] hover:border-[var(--accent)] flex items-center gap-1.5 transition"
              >
                <span
                  className="w-3 h-3 rounded-full shrink-0 border border-black/15"
                  style={{ backgroundColor: p.patch.brandColor }}
                />
                <span className="truncate text-[11px] font-medium">{p.name}</span>
              </button>
            ))}
          </div>
        </div>

        {/* Color Pickers */}
        <div className="grid grid-cols-2 gap-2.5">
          {(
            [
              ["brandColor", "品牌主色"],
              ["brandSecondary", "品牌辅色"],
              ["surfaceBg", "页面底色"],
              ["cardBg", "卡片背景"],
            ] as const
          ).map(([key, label]) => (
            <label
              key={key}
              className="p-2 rounded-lg border border-[var(--line)] bg-[var(--surface-subtle)] flex items-center gap-2 cursor-pointer"
            >
              <input
                type="color"
                value={tokens[key]}
                onChange={(e) => set(key, e.target.value)}
                className="w-6 h-6 rounded border-0 bg-transparent cursor-pointer shrink-0"
              />
              <div className="min-w-0">
                <div className="text-[10.5px] text-[var(--muted)]">{label}</div>
                <div className="font-mono text-[10.5px] truncate">{tokens[key]}</div>
              </div>
            </label>
          ))}
        </div>

        {/* Radius Slider */}
        <div className="space-y-1">
          <div className="flex items-center justify-between text-[11px]">
            <span className="text-[var(--muted)]">全局圆角 (--studio-radius)</span>
            <span className="font-mono font-semibold">{tokens.radiusPx}px</span>
          </div>
          <input
            type="range"
            min={0}
            max={24}
            step={1}
            value={tokens.radiusPx}
            onChange={(e) => set("radiusPx", Number(e.target.value))}
            className="w-full accent-[var(--accent)]"
          />
        </div>

        {/* Font Scale Slider */}
        <div className="space-y-1">
          <div className="flex items-center justify-between text-[11px]">
            <span className="text-[var(--muted)]">字号比例 (--studio-font-scale)</span>
            <span className="font-mono font-semibold">{tokens.fontScale.toFixed(2)}×</span>
          </div>
          <input
            type="range"
            min={0.85}
            max={1.25}
            step={0.05}
            value={tokens.fontScale}
            onChange={(e) => set("fontScale", Number(e.target.value))}
            className="w-full accent-[var(--accent)]"
          />
        </div>

        {/* Safe Area Toggle */}
        <label className="flex items-center justify-between p-2.5 rounded-lg border border-[var(--line)] bg-[var(--surface-subtle)] cursor-pointer">
          <span className="text-[11.5px] font-medium">移动端底部安全区留白</span>
          <input
            type="checkbox"
            checked={tokens.safeAreaBottom}
            onChange={(e) => set("safeAreaBottom", e.target.checked)}
            className="accent-[var(--accent)] h-4 w-4"
          />
        </label>
      </div>

      {canWrite && (
        <div className="px-3.5 py-2.5 border-t border-[var(--line)] bg-[var(--panel)] flex items-center justify-between gap-2">
          <button
            type="button"
            disabled={!dirty}
            onClick={onReset}
            className="studio-btn-ghost !h-7 !text-[11.5px] disabled:opacity-40"
          >
            <RotateCcw className="w-3 h-3" />
            撤销预览
          </button>
          <button
            type="button"
            disabled={!dirty || saving}
            onClick={() => void onSave()}
            className="studio-btn-primary !h-7 !text-[11.5px] disabled:opacity-45"
          >
            <Save className="w-3 h-3" />
            {saving ? "保存中..." : "保存到项目"}
          </button>
        </div>
      )}
    </div>
  );
}
