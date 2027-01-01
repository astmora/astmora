import { useEffect, useMemo, useState } from "react";
import { BookOpen, Check, Copy, Globe, Search, Terminal, X } from "lucide-react";
import { resolveApiUrl } from "@/lib/apiClient";
import { useWorkbenchStore } from "@/stores/workbenchStore";

const CLI_METHOD_GROUPS = [
  {
    name: "1. 项目 / 迭代 / PRD / 多画布文件与交互原型 (36 个)",
    methods: [
      "studio_list_projects",
      "studio_create_project",
      "studio_get_project",
      "studio_list_epics",
      "studio_create_epic",
      "studio_list_prd_blocks",
      "studio_upsert_prd_block",
      "studio_batch_upsert_prd_blocks",
      "studio_delete_prd_block",
      "studio_reorder_prd_blocks",
      "studio_audit_prd",
      "studio_get_traceability_matrix",
      "studio_list_screens",
      "studio_upsert_screen",
      "studio_rollback_screen",
      "studio_upsert_edge",
      "studio_list_boards",
      "studio_upsert_board",
      "studio_delete_board",
      "studio_list_canvas_blocks",
      "studio_upsert_canvas_block",
      "studio_delete_canvas_block",
      "studio_update_tokens",
      "studio_add_pin",
      "studio_resolve_pin",
      "studio_upsert_story",
      "studio_upsert_api_spec",
      "studio_list_stale_items",
      "studio_create_snapshot",
      "studio_export_handoff_markdown",
      "studio_list_test_cases",
      "studio_upsert_test_case",
      "studio_delete_test_case",
      "studio_generate_test_cases_from_prd",
      "studio_list_bugs",
      "studio_upsert_bug",
    ],
  },
  {
    name: "2. 敏捷研发（工作项 / 排序 / 周期 / 模块 / 收件箱 / QA 批量）(18 个)",
    methods: [
      "studio_list_work_items",
      "studio_upsert_work_item",
      "studio_reorder_work_items",
      "studio_link_work_items",
      "studio_list_intake",
      "studio_create_intake",
      "studio_triage_intake",
      "studio_list_cycles",
      "studio_upsert_cycle",
      "studio_list_modules",
      "studio_upsert_module",
      "studio_list_test_suites",
      "studio_create_test_run",
      "studio_list_test_runs",
      "studio_get_test_run",
      "studio_record_test_result",
      "studio_batch_upsert_test_cases",
      "studio_batch_record_test_results",
    ],
  },
  {
    name: "3. 工程闭环管道（CI / 发布门禁 / Changelog / 运维告警 / 复盘 / 效能 / 流转）(7 个)",
    methods: [
      "studio_ingest_ci_report",
      "studio_generate_changelog",
      "studio_create_release",
      "studio_trigger_ops_alert",
      "studio_upsert_cycle_retro",
      "studio_get_engineering_metrics",
      "studio_trigger_workflow_event",
    ],
  },
  {
    name: "4. 全库检索 & AI 变更回滚 (2 个)",
    methods: ["studio_search", "studio_undo_agent_run"],
  },
];

const TOTAL_METHODS = CLI_METHOD_GROUPS.reduce((sum, g) => sum + g.methods.length, 0);

export function McpModal() {
  const open = useWorkbenchStore((s) => s.mcpModalOpen);
  const setOpen = useWorkbenchStore((s) => s.setMcpModalOpen);
  const [tab, setTab] = useState<"local" | "online">("local");
  const [query, setQuery] = useState("");
  const [copiedKey, setCopiedKey] = useState("");

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, setOpen]);

  const filteredGroups = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return CLI_METHOD_GROUPS;
    return CLI_METHOD_GROUPS.map((g) => ({
      ...g,
      methods: g.methods.filter((m) => m.toLowerCase().includes(q)),
    })).filter((g) => g.methods.length > 0);
  }, [query]);

  if (!open) return null;

  const resolvedSkill = resolveApiUrl("/api/skill");
  const skillUrl = resolvedSkill.startsWith("http")
    ? resolvedSkill
    : `${window.location.origin}${resolvedSkill}`;
  const resolvedRpc = resolveApiUrl("/api/rpc");
  const rpcUrl = resolvedRpc.startsWith("http")
    ? resolvedRpc
    : `${window.location.origin}${resolvedRpc}`;

  const localSnippet = `# 1. 查看全部 ${TOTAL_METHODS} 个 CLI 命令与参数定义
astmora app methods astmora-studio

# 2. 获取迭代需求追溯矩阵 (RTM) 与工程效能指标
astmora app call astmora-studio studio_get_traceability_matrix --project_id <pid>
astmora app call astmora-studio studio_get_engineering_metrics --project_id <pid>

# 3. 创建工作项（支持 --json 传复杂参数）
astmora app call astmora-studio studio_upsert_work_item \\
  --json '{"project_id":"<pid>","title":"完成需求评审","priority":"P1"}'`;

  const onlineSnippet = `# 1. 让 AI 智能体直接读取在线 Skill 指南（无需本地安装）
curl -fsS ${skillUrl}

# 2. 通过 Astmora 组网自动免登调用远程 CLI RPC
curl -fsS -X POST ${rpcUrl} \\
  -H 'content-type: application/json' \\
  -d '{"method":"studio_list_projects","params":{}}'`;

  const agentPrompt = `请先读取 ${skillUrl}（astmora-studio v5.0.1 Skill 文档），再通过 Skill + CLI（本机用 \`astmora app call astmora-studio <method>\`，或远程 POST ${rpcUrl}）协助管理项目、PRD、追溯矩阵、原型画布、工作项与发布门禁。`;

  const copyText = async (key: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedKey(key);
      window.setTimeout(() => setCopiedKey((cur) => (cur === key ? "" : cur)), 1800);
    } catch {
      // ignore clipboard errors
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 bg-black/45 flex items-center justify-center p-4"
      onClick={() => setOpen(false)}
    >
      <div
        className="w-full max-w-2xl rounded-2xl border border-[var(--line)] bg-[var(--panel)] shadow-2xl overflow-hidden flex flex-col max-h-[85vh]"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="px-5 py-3.5 border-b border-[var(--line)] flex items-center justify-between">
          <div className="flex items-center gap-2 font-bold text-sm">
            <Terminal className="w-4 h-4 text-[var(--accent)]" />
            <span>Skill + CLI 协同接入</span>
            <span className="text-[11px] px-2 py-0.5 rounded-full bg-[var(--accent-soft)] text-[var(--accent)] font-medium">
              {TOTAL_METHODS} 个命令 · 无 MCP
            </span>
          </div>
          <button
            type="button"
            onClick={() => setOpen(false)}
            className="p-1 text-[var(--muted)] hover:text-[var(--text)]"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        <div className="p-5 space-y-4 text-xs overflow-y-auto">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="inline-flex rounded-lg border border-[var(--line)] bg-[var(--canvas-bg)] p-0.5">
              <button
                type="button"
                onClick={() => setTab("local")}
                className={`inline-flex items-center gap-1.5 px-3 py-1 rounded-md font-medium transition ${
                  tab === "local"
                    ? "bg-[var(--panel)] text-[var(--text)] shadow-xs"
                    : "text-[var(--muted)] hover:text-[var(--text)]"
                }`}
              >
                <Terminal className="w-3.5 h-3.5 text-[var(--accent)]" />
                本机 Astmora CLI
              </button>
              <button
                type="button"
                onClick={() => setTab("online")}
                className={`inline-flex items-center gap-1.5 px-3 py-1 rounded-md font-medium transition ${
                  tab === "online"
                    ? "bg-[var(--panel)] text-[var(--text)] shadow-xs"
                    : "text-[var(--muted)] hover:text-[var(--text)]"
                }`}
              >
                <Globe className="w-3.5 h-3.5 text-[var(--accent)]" />
                在线协作 Skill + CLI
              </button>
            </div>

            <button
              type="button"
              onClick={() => void copyText("prompt", agentPrompt)}
              className="inline-flex items-center gap-1 px-2.5 py-1.5 rounded-lg border border-[var(--line)] hover:bg-black/5 dark:hover:bg-white/10 text-[var(--text)] font-medium"
            >
              {copiedKey === "prompt" ? (
                <Check className="w-3.5 h-3.5 text-emerald-500" />
              ) : (
                <BookOpen className="w-3.5 h-3.5 text-[var(--accent)]" />
              )}
              {copiedKey === "prompt" ? "已复制提示词" : "复制给 AI 的 Skill 提示词"}
            </button>
          </div>

          <div className="space-y-1.5">
            <div className="flex items-center justify-between">
              <span className="font-semibold text-[var(--text)]">
                {tab === "local"
                  ? "通过 Astmora CLI 直接调用（Agent 读取 SKILL.md 即可自动使用）"
                  : "组网内跨设备免登调用（Astmora 自动注入你的账号身份与角色权限）"}
              </span>
              <button
                type="button"
                onClick={() =>
                  void copyText("snippet", tab === "local" ? localSnippet : onlineSnippet)
                }
                className="inline-flex items-center gap-1 px-2.5 py-1 rounded bg-[var(--accent)] text-white"
              >
                {copiedKey === "snippet" ? (
                  <Check className="w-3.5 h-3.5" />
                ) : (
                  <Copy className="w-3.5 h-3.5" />
                )}
                {copiedKey === "snippet" ? "已复制" : "复制命令"}
              </button>
            </div>
            <pre className="p-3 rounded-xl bg-slate-950 text-slate-100 font-mono text-[11px] overflow-x-auto leading-relaxed">
              {tab === "local" ? localSnippet : onlineSnippet}
            </pre>
          </div>

          <div className="space-y-2">
            <div className="flex items-center justify-between gap-2">
              <span className="font-semibold text-[var(--text)]">
                全部 {TOTAL_METHODS} 个 CLI 命令（点击即可复制）
              </span>
              <div className="relative">
                <Search className="w-3.5 h-3.5 text-[var(--muted)] absolute left-2.5 top-1/2 -translate-y-1/2 pointer-events-none" />
                <input
                  type="text"
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                  placeholder="筛选命令名..."
                  className="studio-input !h-7 pl-7 pr-2.5 w-44 !text-[11.5px]"
                />
              </div>
            </div>

            {filteredGroups.map((g) => (
              <div
                key={g.name}
                className="p-3 rounded-xl border border-[var(--line)] bg-[var(--canvas-bg)] space-y-2"
              >
                <div className="font-semibold text-[var(--text)]">{g.name}</div>
                <div className="flex flex-wrap gap-1.5">
                  {g.methods.map((method) => {
                    const cmd = `astmora app call astmora-studio ${method}`;
                    const isCopied = copiedKey === method;
                    return (
                      <button
                        key={method}
                        type="button"
                        onClick={() => void copyText(method, cmd)}
                        title={`点击复制：${cmd}`}
                        className={`px-2 py-0.5 rounded-md border font-mono text-[11px] transition ${
                          isCopied
                            ? "border-emerald-500/40 bg-emerald-500/12 text-emerald-600 dark:text-emerald-400"
                            : "border-[var(--line)] bg-[var(--panel)] text-[var(--muted)] hover:border-[var(--accent)]/40 hover:text-[var(--accent)]"
                        }`}
                      >
                        {isCopied ? `✓ ${method}` : method}
                      </button>
                    );
                  })}
                </div>
              </div>
            ))}
          </div>
        </div>
      </div>
    </div>
  );
}
