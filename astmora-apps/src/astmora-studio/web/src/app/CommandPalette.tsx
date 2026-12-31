import { useEffect, useMemo, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { FileText, FolderKanban, Layers, Search, X } from "lucide-react";
import { entityTypeLabel } from "@/components/ui";
import { apiClient } from "@/lib/apiClient";
import { useWorkbenchStore } from "@/stores/workbenchStore";
import type { SearchHit, WorkbenchSection } from "@/types";

const QUICK_NAV: { section: WorkbenchSection; label: string; hint: string }[] = [
  { section: "hub", label: "项目总览", hint: "全局指标与多项目切换" },
  { section: "my-work", label: "我的待办", hint: "指派工作项、待审 PRD 与通知" },
  { section: "work-items", label: "工作项", hint: "看板 · 列表 · 表格 · 月历 · 甘特" },
  { section: "cycles", label: "迭代周期", hint: "冲刺排期 · 燃尽曲线 · 未完成结转" },
  { section: "modules", label: "功能模块", hint: "跨周期领域模块与进度统计" },
  { section: "intake", label: "需求收件箱", hint: "分拣需求线索与缺陷反馈" },
  { section: "prd", label: "文档与 PRD", hint: "分屏规格 · 体检 · 逐行快照 Diff" },
  { section: "canvas", label: "交互画布", hint: "流程图 · 活原型 · 红线标注" },
  { section: "api-specs", label: "接口管理与调试", hint: "接口集合 · 调试断言 · Mock · Git" },
  { section: "qa", label: "测试与质量", hint: "自动化场景 · 用例库 · 批次 · 发布门禁" },
];

type PaletteEntry =
  | { kind: "hit"; key: string; hit: SearchHit }
  | { kind: "nav"; key: string; nav: (typeof QUICK_NAV)[number] };

export function CommandPalette() {
  const open = useWorkbenchStore((s) => s.commandPaletteOpen);
  const setOpen = useWorkbenchStore((s) => s.setCommandPaletteOpen);
  const projectId = useWorkbenchStore((s) => s.selectedProjectId);
  const setActiveSection = useWorkbenchStore((s) => s.setActiveSection);
  const openDrawer = useWorkbenchStore((s) => s.openDrawer);
  const setSelectedProjectId = useWorkbenchStore((s) => s.setSelectedProjectId);

  const [query, setQuery] = useState("");
  const [debounced, setDebounced] = useState("");
  const [activeIdx, setActiveIdx] = useState(0);
  const listRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const t = setTimeout(() => setDebounced(query.trim()), 160);
    return () => clearTimeout(t);
  }, [query]);

  useEffect(() => {
    if (!open) {
      setQuery("");
      setDebounced("");
      setActiveIdx(0);
    }
  }, [open]);

  const { data, isFetching } = useQuery({
    queryKey: ["ftsSearch", debounced, projectId],
    queryFn: () => apiClient.search(debounced, undefined, 24),
    enabled: open && debounced.length >= 1,
  });

  const hits = data?.hits ?? [];
  const filteredNav = useMemo(
    () =>
      QUICK_NAV.filter(
        (n) =>
          !debounced ||
          n.label.toLowerCase().includes(debounced.toLowerCase()) ||
          n.hint.toLowerCase().includes(debounced.toLowerCase())
      ),
    [debounced]
  );

  const entries = useMemo<PaletteEntry[]>(() => {
    const list: PaletteEntry[] = [];
    if (debounced.length > 0) {
      for (const h of hits) {
        list.push({ kind: "hit", key: `hit:${h.entityType}:${h.entityId}`, hit: h });
      }
    }
    for (const n of filteredNav) {
      list.push({ kind: "nav", key: `nav:${n.section}`, nav: n });
    }
    return list;
  }, [debounced, hits, filteredNav]);

  useEffect(() => {
    setActiveIdx(0);
  }, [debounced, hits.length]);

  useEffect(() => {
    const el = listRef.current?.querySelector(`[data-palette-idx="${activeIdx}"]`);
    if (el instanceof HTMLElement) {
      el.scrollIntoView({ block: "nearest" });
    }
  }, [activeIdx]);

  if (!open) return null;

  const executeEntry = (entry: PaletteEntry | undefined) => {
    if (!entry) return;
    if (entry.kind === "nav") {
      setActiveSection(entry.nav.section);
      setOpen(false);
      return;
    }
    const hit = entry.hit;
    if (hit.projectId && hit.projectId !== projectId) {
      setSelectedProjectId(hit.projectId);
    }
    if (hit.entityType === "work_item") {
      setActiveSection("work-items");
      openDrawer({ type: "work_item", id: hit.entityId });
    } else if (hit.entityType === "prd_block") {
      setActiveSection("prd");
      openDrawer({ type: "prd_block", id: hit.entityId });
    } else if (hit.entityType === "screen") {
      setActiveSection("canvas");
      openDrawer({ type: "screen", id: hit.entityId });
    } else if (hit.entityType === "test_case") {
      setActiveSection("qa");
      openDrawer({ type: "test_case", id: hit.entityId });
    } else if (hit.entityType === "api_request") {
      setActiveSection("api-specs");
    } else if (hit.entityType === "cycle") {
      setActiveSection("cycles");
    } else if (hit.entityType === "module") {
      setActiveSection("modules");
    } else if (hit.entityType === "intake") {
      setActiveSection("intake");
    }
    setOpen(false);
  };

  const hitCount = debounced.length > 0 ? hits.length : 0;

  return (
    <div
      className="fixed inset-0 z-50 bg-black/40 backdrop-blur-[2px] flex items-start justify-center pt-[12vh] px-4"
      onClick={() => setOpen(false)}
    >
      <div
        className="w-full max-w-2xl rounded-xl border border-[var(--line)] bg-[var(--panel)] shadow-2xl overflow-hidden"
        onClick={(e) => e.stopPropagation()}
        onKeyDown={(e) => {
          if (e.key === "Escape") {
            e.preventDefault();
            setOpen(false);
          } else if (e.key === "ArrowDown") {
            e.preventDefault();
            if (entries.length > 0) setActiveIdx((i) => (i + 1) % entries.length);
          } else if (e.key === "ArrowUp") {
            e.preventDefault();
            if (entries.length > 0) setActiveIdx((i) => (i - 1 + entries.length) % entries.length);
          } else if (e.key === "Enter") {
            e.preventDefault();
            executeEntry(entries[activeIdx]);
          }
        }}
      >
        <div className="flex items-center gap-2.5 px-4 py-3 border-b border-[var(--line)]">
          <Search className="w-4 h-4 text-[var(--accent)]" />
          <input
            autoFocus
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="输入关键字全文检索或快速切换工作区..."
            className="flex-1 bg-transparent text-sm text-[var(--text)] outline-none placeholder:text-[var(--muted)]"
          />
          {isFetching && <span className="text-[11px] text-[var(--muted)]">检索中...</span>}
          <button
            type="button"
            onClick={() => setOpen(false)}
            className="p-1 rounded hover:bg-black/5 dark:hover:bg-white/10 text-[var(--muted)]"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        <div ref={listRef} className="max-h-[58vh] overflow-y-auto p-2 space-y-3">
          {debounced.length > 0 && (
            <div>
              <div className="px-2 py-1 text-[11px] font-semibold text-[var(--muted)] uppercase tracking-wider">
                全文检索结果 ({hits.length})
              </div>
              {hits.length === 0 ? (
                <div className="px-3 py-4 text-xs text-[var(--muted)]">
                  未匹配到 “{debounced}”
                </div>
              ) : (
                <div className="space-y-1">
                  {hits.map((h, idx) => {
                    const selected = activeIdx === idx;
                    return (
                      <button
                        key={`${h.entityType}:${h.entityId}`}
                        type="button"
                        data-palette-idx={idx}
                        onMouseEnter={() => setActiveIdx(idx)}
                        onClick={() => executeEntry(entries[idx])}
                        className={`w-full text-left px-3 py-2 rounded-lg flex items-start gap-2.5 transition ${
                          selected ? "bg-[var(--accent-soft)]" : "hover:bg-black/5"
                        }`}
                      >
                        <span className="mt-0.5 px-1.5 py-0.5 rounded text-[10px] bg-[var(--surface-subtle)] border border-[var(--line)] text-[var(--muted)] shrink-0">
                          {entityTypeLabel(h.entityType)}
                        </span>
                        <div className="min-w-0 flex-1">
                          <div className="text-xs font-semibold text-[var(--text)] truncate">
                            {h.title || h.entityId}
                          </div>
                          {h.snippet && (
                            <div className="text-[11px] text-[var(--muted)] line-clamp-1">
                              {h.snippet}
                            </div>
                          )}
                        </div>
                        <span className="text-[10px] font-mono text-[var(--muted)] shrink-0">
                          {h.projectId}
                        </span>
                      </button>
                    );
                  })}
                </div>
              )}
            </div>
          )}

          {filteredNav.length > 0 && (
            <div>
              <div className="px-2 py-1 text-[11px] font-semibold text-[var(--muted)] uppercase tracking-wider">
                快速导航视图
              </div>
              <div className="grid grid-cols-2 gap-1">
                {filteredNav.map((nav, i) => {
                  const idx = hitCount + i;
                  const selected = activeIdx === idx;
                  return (
                    <button
                      key={nav.section}
                      type="button"
                      data-palette-idx={idx}
                      onMouseEnter={() => setActiveIdx(idx)}
                      onClick={() => executeEntry(entries[idx])}
                      className={`text-left px-3 py-2 rounded-lg flex items-center gap-2 transition ${
                        selected ? "bg-[var(--accent-soft)]" : "hover:bg-black/5"
                      }`}
                    >
                      {nav.section === "prd" ? (
                        <FileText className="w-3.5 h-3.5 text-[var(--accent)]" />
                      ) : nav.section === "canvas" ? (
                        <Layers className="w-3.5 h-3.5 text-[var(--accent)]" />
                      ) : (
                        <FolderKanban className="w-3.5 h-3.5 text-[var(--accent)]" />
                      )}
                      <div className="min-w-0">
                        <div className="text-xs font-medium text-[var(--text)] truncate">
                          {nav.label}
                        </div>
                        <div className="text-[10px] text-[var(--muted)] truncate">{nav.hint}</div>
                      </div>
                    </button>
                  );
                })}
              </div>
            </div>
          )}
        </div>

        <div className="px-4 py-2 border-t border-[var(--line)] bg-[var(--sidebar-bg)] flex items-center justify-between text-[11px] text-[var(--muted)]">
          <span>↑↓ 选择 · Enter 打开 · Esc 关闭</span>
          <span>全局快捷键：⌘K 搜索 · C 新建工作项</span>
        </div>
      </div>
    </div>
  );
}
