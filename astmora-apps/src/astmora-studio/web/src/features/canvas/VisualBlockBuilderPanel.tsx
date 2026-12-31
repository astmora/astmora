import { ArrowDown, ArrowUp, Blocks, Plus, Save, Trash2 } from "lucide-react";
import type { CustomSection } from "@/types";

const BLOCK_TYPE_CATALOG: {
  type: string;
  label: string;
  defaultTitle: string;
  defaultSub: string;
  defaultItems: string[];
}[] = [
  {
    type: "hero",
    label: "品牌顶栏 / Hero",
    defaultTitle: "页面核心标题",
    defaultSub: "一句精准的页面定位与路由说明",
    defaultItems: [],
  },
  {
    type: "kpi",
    label: "KPI 指标卡",
    defaultTitle: "关键指标概览",
    defaultSub: "",
    defaultItems: ["活跃用户: 12.8k", "转化率: 38.4%", "P95 延迟: 118ms"],
  },
  {
    type: "search",
    label: "搜索与筛选栏",
    defaultTitle: "检索筛选",
    defaultSub: "输入关键词实时过滤列表...",
    defaultItems: ["全部", "进行中", "已完成"],
  },
  {
    type: "form",
    label: "表单字段组",
    defaultTitle: "基础配置表单",
    defaultSub: "填写必填参数并校验合法性",
    defaultItems: ["方案名称 *", "生效策略", "负责人", "备注说明"],
  },
  {
    type: "list",
    label: "业务列表卡片",
    defaultTitle: "核心记录列表",
    defaultSub: "点击条目可体验交互反馈",
    defaultItems: ["订单风控策略 #101", "多端换肤引擎 #102", "支付回调幂等校验 #103"],
  },
  {
    type: "checklist",
    label: "验收清单模块",
    defaultTitle: "关键验收核对",
    defaultSub: "",
    defaultItems: ["主流程提交并持久化", "异常重试与空态提示完整"],
  },
  {
    type: "cta",
    label: "底部吸底操作栏",
    defaultTitle: "底部提交操作",
    defaultSub: "",
    defaultItems: ["确认并提交", "暂存草稿"],
  },
];

export function VisualBlockBuilderPanel({
  sections,
  canWrite,
  saving,
  onChange,
  onCompileAndSave,
}: {
  sections: CustomSection[];
  canWrite: boolean;
  saving: boolean;
  onChange: (next: CustomSection[]) => void;
  onCompileAndSave: () => Promise<void>;
}) {
  const addSection = (tpl: (typeof BLOCK_TYPE_CATALOG)[number]) => {
    const next: CustomSection = {
      id: `blk-${Date.now().toString(36)}`,
      type: tpl.type,
      title: tpl.defaultTitle,
      subtitle: tpl.defaultSub,
      badge: "",
      items: [...tpl.defaultItems],
    };
    onChange([...sections, next]);
  };

  const updateAt = (idx: number, patch: Partial<CustomSection>) => {
    onChange(sections.map((s, i) => (i === idx ? { ...s, ...patch } : s)));
  };

  const moveAt = (idx: number, delta: -1 | 1) => {
    const target = idx + delta;
    if (target < 0 || target >= sections.length) return;
    const arr = [...sections];
    const [m] = arr.splice(idx, 1);
    arr.splice(target, 0, m);
    onChange(arr);
  };

  const removeAt = (idx: number) => {
    onChange(sections.filter((_, i) => i !== idx));
  };

  return (
    <div className="space-y-3 text-xs">
      <div className="flex items-center justify-between gap-2">
        <span className="font-semibold flex items-center gap-1.5">
          <Blocks className="w-3.5 h-3.5 text-[var(--accent)]" />
          零代码积木拼装 ({sections.length} 块)
        </span>
        {canWrite && (
          <button
            type="button"
            disabled={saving || sections.length === 0}
            onClick={() => void onCompileAndSave()}
            className="studio-btn-primary !h-7 !text-[11px] disabled:opacity-45"
          >
            <Save className="w-3 h-3" />
            {saving ? "编译保存..." : "编译并保存原型"}
          </button>
        )}
      </div>

      <div className="text-[11px] text-[var(--muted)] leading-relaxed">
        无需手写 HTML！增删或调整下方业务积木，左侧真机舞台实时预览，保存后自动生成带 Design Tokens 与红线标注的交互活原型。
      </div>

      {/* Add Block Palette */}
      {canWrite && (
        <div className="flex flex-wrap gap-1.5 p-2.5 rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)]">
          {BLOCK_TYPE_CATALOG.map((tpl) => (
            <button
              key={tpl.type}
              type="button"
              onClick={() => addSection(tpl)}
              className="inline-flex items-center gap-1 px-2 py-1 rounded-lg border border-[var(--line)] bg-[var(--panel)] hover:border-[var(--accent)] hover:text-[var(--accent)] text-[11px] font-medium transition"
            >
              <Plus className="w-3 h-3" />
              {tpl.label}
            </button>
          ))}
        </div>
      )}

      {/* Sections List */}
      {sections.length === 0 ? (
        <div className="p-6 rounded-xl border border-dashed border-[var(--line)] text-center text-[var(--muted)]">
          点击上方积木标签添加「品牌顶栏」「表单字段」「列表卡片」「底部操作栏」快速拼装高保真交互原型。
        </div>
      ) : (
        <div className="space-y-2.5">
          {sections.map((sec, idx) => {
            const meta = BLOCK_TYPE_CATALOG.find((c) => c.type === sec.type);
            return (
              <div
                key={sec.id}
                className="p-3 rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)] space-y-2"
              >
                <div className="flex items-center justify-between gap-2">
                  <span className="px-2 py-0.5 rounded bg-[var(--accent-soft)] text-[var(--accent)] font-semibold text-[10.5px]">
                    #{idx + 1} · {meta?.label ?? sec.type}
                  </span>
                  {canWrite && (
                    <div className="flex items-center gap-0.5">
                      <button
                        type="button"
                        disabled={idx === 0}
                        onClick={() => moveAt(idx, -1)}
                        className="p-1 rounded hover:bg-[var(--panel)] disabled:opacity-30"
                        title="上移"
                      >
                        <ArrowUp className="w-3 h-3" />
                      </button>
                      <button
                        type="button"
                        disabled={idx === sections.length - 1}
                        onClick={() => moveAt(idx, 1)}
                        className="p-1 rounded hover:bg-[var(--panel)] disabled:opacity-30"
                        title="下移"
                      >
                        <ArrowDown className="w-3 h-3" />
                      </button>
                      <button
                        type="button"
                        onClick={() => removeAt(idx)}
                        className="p-1 rounded hover:bg-rose-500/15 text-rose-600 dark:text-rose-400"
                        title="移除区块"
                      >
                        <Trash2 className="w-3 h-3" />
                      </button>
                    </div>
                  )}
                </div>

                <div className="grid grid-cols-3 gap-1.5">
                  <input
                    disabled={!canWrite}
                    value={sec.title}
                    onChange={(e) => updateAt(idx, { title: e.target.value })}
                    placeholder="区块标题"
                    className="col-span-2 studio-input !h-7 !text-[11.5px]"
                  />
                  <input
                    disabled={!canWrite}
                    value={sec.badge || ""}
                    onChange={(e) => updateAt(idx, { badge: e.target.value })}
                    placeholder="角标 (可选)"
                    className="studio-input !h-7 !text-[11.5px]"
                  />
                </div>

                <input
                  disabled={!canWrite}
                  value={sec.subtitle || ""}
                  onChange={(e) => updateAt(idx, { subtitle: e.target.value })}
                  placeholder="副标题或占位提示文案（可选）"
                  className="studio-input w-full !h-7 !text-[11.5px]"
                />

                {sec.type !== "hero" && (
                  <div>
                    <label className="block text-[10.5px] text-[var(--muted)] mb-1">
                      {sec.type === "kpi"
                        ? "指标项（每行一项，格式 指标名: 数值）"
                        : sec.type === "cta"
                          ? "按钮文案（第 1 行主按钮，第 2 行次按钮）"
                          : "子条目 / 字段 / 选项（每行一项）"}
                    </label>
                    <textarea
                      rows={3}
                      disabled={!canWrite}
                      value={(sec.items ?? []).join("\n")}
                      onChange={(e) =>
                        updateAt(idx, { items: e.target.value.split("\n") })
                      }
                      className="studio-textarea !text-[11.5px] font-mono"
                    />
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}
