import { useEffect, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Boxes,
  CalendarRange,
  Code2,
  Copy,
  FileText,
  Inbox,
  KeyRound,
  Layers,
  RefreshCw,
  Save,
  Settings2,
  ShieldCheck,
  SlidersHorizontal,
  Trash2,
  Webhook,
  X,
} from "lucide-react";
import { apiClient, resolveApiUrl } from "@/lib/apiClient";
import { confirmDialog, notifyToast } from "@/stores/feedbackStore";
import { useWorkbenchStore } from "@/stores/workbenchStore";
import type { ProjectMeta, WorkbenchSection } from "@/types";

const FEATURE_MODULES: {
  key: WorkbenchSection;
  title: string;
  desc: string;
  icon: React.ReactNode;
}[] = [
  {
    key: "cycles",
    title: "迭代周期",
    desc: "冲刺周期排期、实时燃尽图追踪与未完成项结转",
    icon: <CalendarRange className="w-4 h-4 text-emerald-600" />,
  },
  {
    key: "modules",
    title: "功能模块",
    desc: "按产品领域聚合需求任务与多段进度统计",
    icon: <Boxes className="w-4 h-4 text-sky-600" />,
  },
  {
    key: "intake",
    title: "需求收件箱",
    desc: "待分拣需求线索、缺陷反馈与 Agent 提交提案",
    icon: <Inbox className="w-4 h-4 text-amber-600" />,
  },
  {
    key: "prd",
    title: "文档与 PRD",
    desc: "分屏 Markdown 规格编辑、审批流、基线快照 Diff 与体检",
    icon: <FileText className="w-4 h-4 text-emerald-700" />,
  },
  {
    key: "canvas",
    title: "交互画布",
    desc: "可拖拽流程图画布、高保真活原型与视觉红线标注",
    icon: <Layers className="w-4 h-4 text-teal-600" />,
  },
  {
    key: "api-specs",
    title: "接口管理与调试",
    desc: "接口目录树、在线调试断言、Mock 网关与 Git 仓库状态",
    icon: <Code2 className="w-4 h-4 text-slate-600 dark:text-slate-300" />,
  },
  {
    key: "qa",
    title: "测试与质量",
    desc: "自动化场景、用例库、测试计划、回归批次与发布门禁",
    icon: <ShieldCheck className="w-4 h-4 text-emerald-600 dark:text-emerald-400" />,
  },
];

export function ProjectSettingsModal() {
  const qc = useQueryClient();
  const open = useWorkbenchStore((s) => s.projectSettingsOpen);
  const tab = useWorkbenchStore((s) => s.projectSettingsTab);
  const openProjectSettings = useWorkbenchStore((s) => s.openProjectSettings);
  const setOpen = useWorkbenchStore((s) => s.setProjectSettingsOpen);
  const projectId = useWorkbenchStore((s) => s.selectedProjectId);
  const setSelectedProjectId = useWorkbenchStore((s) => s.setSelectedProjectId);
  const setActiveSection = useWorkbenchStore((s) => s.setActiveSection);
  const projectFeatures = useWorkbenchStore((s) => s.projectFeatures);
  const setProjectFeature = useWorkbenchStore((s) => s.setProjectFeature);

  const { data: workspace } = useQuery({
    queryKey: ["workspace", projectId],
    queryFn: () => apiClient.getWorkspace(projectId),
    enabled: open && Boolean(projectId),
  });

  const { data: pipelineConfig, refetch: refetchPipeline } = useQuery({
    queryKey: ["pipelineConfig", projectId],
    queryFn: () => apiClient.getPipelineConfig(projectId),
    enabled: open && tab === "pipelines" && Boolean(projectId),
  });

  const [draft, setDraft] = useState<ProjectMeta | null>(null);
  const [msg, setMsg] = useState<string | null>(null);
  const [rotatingSecret, setRotatingSecret] = useState(false);

  useEffect(() => {
    if (workspace?.project) {
      setDraft(workspace.project);
      setMsg(null);
    }
  }, [workspace?.project, open]);

  if (!open || !draft) return null;

  const featureMap = draft.featureFlags ?? projectFeatures[draft.id] ?? {};

  const persistFeatures = async (nextFlags: Partial<Record<WorkbenchSection, boolean>>) => {
    const nextDraft = { ...draft, featureFlags: nextFlags };
    setDraft(nextDraft);
    for (const [k, v] of Object.entries(nextFlags)) {
      if (v !== undefined) setProjectFeature(draft.id, k as WorkbenchSection, v);
    }
    try {
      const res = await apiClient.patchProject(draft.id, nextDraft, draft.version);
      setDraft(res.project);
      await qc.invalidateQueries({ queryKey: ["workspace", draft.id] });
      await qc.invalidateQueries({ queryKey: ["projects"] });
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "模块开关同步失败", "error");
    }
  };

  const save = async () => {
    try {
      const res = await apiClient.patchProject(draft.id, draft, draft.version);
      setDraft(res.project);
      await qc.invalidateQueries({ queryKey: ["projects"] });
      await qc.invalidateQueries({ queryKey: ["workspace", draft.id] });
      setMsg("项目设置已保存");
      notifyToast("项目设置已保存", "success");
    } catch (err) {
      const text = err instanceof Error ? err.message : String(err);
      setMsg(text);
      notifyToast(text, "error");
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 bg-black/45 flex items-center justify-center p-4"
      onClick={() => setOpen(false)}
    >
      <div
        onClick={(e) => e.stopPropagation()}
        className="w-full max-w-2xl rounded-2xl border border-[var(--line)] bg-[var(--panel)] shadow-2xl overflow-hidden"
      >
        {/* Header */}
        <div className="px-5 py-3.5 border-b border-[var(--line)] flex items-center justify-between">
          <div className="flex items-center gap-2 font-bold text-sm">
            <Settings2 className="w-4 h-4 text-[var(--accent)]" />
            项目设置 · {draft.name} (v{draft.version})
          </div>
          <button type="button" onClick={() => setOpen(false)} className="p-1 text-[var(--muted)]">
            <X className="w-4 h-4" />
          </button>
        </div>

        {/* Plane Tabs */}
        <div className="px-5 pt-2.5 border-b border-[var(--line)] bg-[var(--sidebar-bg)] flex items-center gap-2 text-[12.5px]">
          <button
            type="button"
            onClick={() => openProjectSettings("general")}
            className={`px-3 py-2 border-b-2 font-semibold transition inline-flex items-center gap-1.5 ${
              tab === "general"
                ? "border-[var(--accent)] text-[var(--accent)]"
                : "border-transparent text-[var(--muted)] hover:text-[var(--text)]"
            }`}
          >
            <Settings2 className="w-3.5 h-3.5" />
            基本信息
          </button>
          <button
            type="button"
            onClick={() => openProjectSettings("features")}
            className={`px-3 py-2 border-b-2 font-semibold transition inline-flex items-center gap-1.5 ${
              tab === "features"
                ? "border-[var(--accent)] text-[var(--accent)]"
                : "border-transparent text-[var(--muted)] hover:text-[var(--text)]"
            }`}
          >
            <SlidersHorizontal className="w-3.5 h-3.5" />
            项目模块开关
          </button>
          <button
            type="button"
            onClick={() => openProjectSettings("pipelines")}
            className={`px-3 py-2 border-b-2 font-semibold transition inline-flex items-center gap-1.5 ${
              tab === "pipelines"
                ? "border-[var(--accent)] text-[var(--accent)]"
                : "border-transparent text-[var(--muted)] hover:text-[var(--text)]"
            }`}
          >
            <Webhook className="w-3.5 h-3.5" />
            工程管道与 Webhook
          </button>
        </div>

        {tab === "general" ? (
          <>
            <div className="p-5 space-y-3 text-xs max-h-[66vh] overflow-y-auto">
              {msg && (
                <div className="p-2.5 rounded-lg bg-[var(--accent-soft)] text-[var(--accent)]">
                  {msg}
                </div>
              )}
              <div>
                <label className="block font-medium mb-1">项目名称</label>
                <input
                  value={draft.name}
                  onChange={(e) => setDraft({ ...draft, name: e.target.value })}
                  className="studio-input w-full"
                />
              </div>
              <div>
                <label className="block font-medium mb-1">项目描述</label>
                <input
                  value={draft.tagline}
                  onChange={(e) => setDraft({ ...draft, tagline: e.target.value })}
                  className="studio-input w-full"
                />
              </div>
              <div className="grid grid-cols-2 gap-3">
                <div>
                  <label className="block font-medium mb-1">终端形态</label>
                  <select
                    value={draft.platform}
                    onChange={(e) => setDraft({ ...draft, platform: e.target.value })}
                    className="studio-select w-full"
                  >
                    <option value="mobile-h5">mobile-h5</option>
                    <option value="web-saas">web-saas</option>
                    <option value="miniapp">miniapp</option>
                    <option value="desktop">desktop</option>
                    <option value="cli">cli</option>
                    <option value="backend">backend</option>
                    <option value="api">api</option>
                  </select>
                </div>
                <div>
                  <label className="block font-medium mb-1">主题主色 Brand Color</label>
                  <div className="flex items-center gap-2">
                    <input
                      type="color"
                      value={draft.tokens.brandColor}
                      onChange={(e) =>
                        setDraft({
                          ...draft,
                          tokens: { ...draft.tokens, brandColor: e.target.value },
                        })
                      }
                      className="h-8 w-10 rounded border border-[var(--line)]"
                    />
                    <input
                      value={draft.tokens.brandColor}
                      onChange={(e) =>
                        setDraft({
                          ...draft,
                          tokens: { ...draft.tokens, brandColor: e.target.value },
                        })
                      }
                      className="studio-input flex-1 font-mono"
                    />
                  </div>
                </div>
              </div>
              <div>
                <label className="block font-medium mb-1">关联本地 Git 仓库路径</label>
                <input
                  value={draft.repoPath}
                  onChange={(e) => setDraft({ ...draft, repoPath: e.target.value })}
                  className="studio-input w-full font-mono"
                />
              </div>
            </div>

            <div className="px-5 py-3 border-t border-[var(--line)] flex items-center justify-between text-xs">
              <button
                type="button"
                onClick={async () => {
                  const ok = await confirmDialog({
                    title: `删除项目「${draft.name}」`,
                    description: "项目将被软删除并从项目列表中移除，请确认是否继续。",
                    confirmLabel: "确认删除项目",
                    danger: true,
                  });
                  if (!ok) return;
                  try {
                    const res = await apiClient.deleteProject(draft.id);
                    await qc.invalidateQueries({ queryKey: ["projects"] });
                    setSelectedProjectId(res.projects[0]?.id ?? "");
                    setActiveSection("hub");
                    setOpen(false);
                    notifyToast(`已删除项目「${draft.name}」`, "success");
                  } catch (err) {
                    notifyToast(err instanceof Error ? err.message : "删除项目失败", "error");
                  }
                }}
                className="inline-flex items-center gap-1 text-rose-600 dark:text-rose-400 hover:underline"
              >
                <Trash2 className="w-3.5 h-3.5" />
                删除此项目
              </button>
              <div className="flex gap-2">
                <button
                  type="button"
                  onClick={() => setOpen(false)}
                  className="studio-btn-secondary"
                >
                  关闭
                </button>
                <button type="button" onClick={save} className="studio-btn-primary">
                  <Save className="w-3.5 h-3.5" />
                  保存设置
                </button>
              </div>
            </div>
          </>
        ) : tab === "features" ? (
          <>
            <div className="p-5 space-y-3 max-h-[66vh] overflow-y-auto">
              <p className="text-[12px] text-[var(--muted)]">
                按当前项目自由启用或隐藏侧边栏功能模块（配置会同步保存到服务端并对空间内成员生效；关闭仅隐藏导航入口，不会删除业务数据）。
              </p>
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
                {FEATURE_MODULES.map((feat) => {
                  const enabled = featureMap[feat.key] !== false;
                  return (
                    <label
                      key={feat.key}
                      className={`p-3 rounded-xl border flex items-start justify-between gap-3 cursor-pointer transition ${
                        enabled
                          ? "border-[var(--accent)]/40 bg-[var(--panel)]"
                          : "border-[var(--line)] bg-[var(--surface-subtle)] opacity-75"
                      }`}
                    >
                      <div className="flex items-start gap-2.5 min-w-0">
                        <div className="w-8 h-8 rounded-lg bg-[var(--surface-subtle)] border border-[var(--line)] flex items-center justify-center shrink-0 mt-0.5">
                          {feat.icon}
                        </div>
                        <div className="min-w-0">
                          <div className="font-semibold text-[12.5px]">{feat.title}</div>
                          <div className="text-[11px] text-[var(--muted)] leading-snug mt-0.5">
                            {feat.desc}
                          </div>
                        </div>
                      </div>
                      <input
                        type="checkbox"
                        checked={enabled}
                        onChange={() =>
                          void persistFeatures({ ...featureMap, [feat.key]: !enabled })
                        }
                        className="mt-1 h-4 w-4 accent-[var(--accent)] shrink-0 cursor-pointer"
                      />
                    </label>
                  );
                })}
              </div>
            </div>

            <div className="px-5 py-3 border-t border-[var(--line)] flex items-center justify-between text-xs">
              <button
                type="button"
                onClick={() => {
                  const allOn: Partial<Record<WorkbenchSection, boolean>> = {};
                  for (const feat of FEATURE_MODULES) allOn[feat.key] = true;
                  void persistFeatures(allOn);
                }}
                className="text-[var(--accent)] hover:underline font-medium"
              >
                全部恢复启用
              </button>
              <button type="button" onClick={() => setOpen(false)} className="studio-btn-primary">
                完成
              </button>
            </div>
          </>
        ) : (
          <>
            <div className="p-5 space-y-4 max-h-[66vh] overflow-y-auto text-[12px]">
              <div className="p-3.5 rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)]/70 space-y-2.5">
                <div className="flex items-center justify-between gap-2">
                  <span className="font-semibold flex items-center gap-1.5 text-[12.5px]">
                    <KeyRound className="w-3.5 h-3.5 text-[var(--accent)]" />
                    入站 Webhook 签名密钥（Git / CI / 告警共用）
                  </span>
                  <button
                    type="button"
                    disabled={rotatingSecret}
                    onClick={async () => {
                      setRotatingSecret(true);
                      try {
                        await apiClient.rotateWebhookSecret(draft.id);
                        await refetchPipeline();
                        notifyToast("已生成新的 Webhook 密钥", "success");
                      } catch (err) {
                        notifyToast(err instanceof Error ? err.message : "生成密钥失败", "error");
                      } finally {
                        setRotatingSecret(false);
                      }
                    }}
                    className="studio-btn-secondary !h-7 !px-2.5 !text-[11.5px]"
                  >
                    <RefreshCw className="w-3 h-3" />
                    {pipelineConfig?.hasWebhookSecret ? "轮换密钥" : "生成密钥"}
                  </button>
                </div>
                {pipelineConfig?.webhookSecret ? (
                  <div className="flex items-center gap-2">
                    <code className="flex-1 px-2.5 py-1.5 rounded-lg bg-[var(--panel)] border border-[var(--line)] font-mono text-[11.5px] truncate">
                      {pipelineConfig.webhookSecret}
                    </code>
                    <button
                      type="button"
                      onClick={() => {
                        void navigator.clipboard.writeText(pipelineConfig.webhookSecret);
                        notifyToast("已复制 Webhook 密钥", "success");
                      }}
                      className="studio-btn-secondary !h-7 !px-2"
                    >
                      <Copy className="w-3 h-3" />
                    </button>
                  </div>
                ) : (
                  <div className="text-[var(--muted)]">
                    {pipelineConfig?.hasWebhookSecret
                      ? "已配置密钥（仅空间管理员可见明文）"
                      : "尚未生成密钥；生成后可在 GitHub/GitLab、CI 流水线及监控告警中携带 X-Studio-Webhook-Secret 免登推送事件。"}
                  </div>
                )}
              </div>

              <div className="space-y-1.5">
                <label className="block font-semibold text-[12.5px]">
                  发布部署回调 Webhook URL（放行正式版本时触发）
                </label>
                <div className="flex gap-2">
                  <input
                    value={draft.deployWebhookUrl ?? ""}
                    onChange={(e) => setDraft({ ...draft, deployWebhookUrl: e.target.value })}
                    placeholder="https://ci.example.com/hooks/deploy"
                    className="studio-input flex-1 font-mono !text-[12px]"
                  />
                  <button type="button" onClick={save} className="studio-btn-primary">
                    <Save className="w-3.5 h-3.5" />
                    保存
                  </button>
                </div>
                <p className="text-[11px] text-[var(--muted)]">
                  在「测试与质量 → 门禁与发布」勾选触发部署时，将携带 HMAC 签名推送版本号、门禁指标与 Changelog。
                </p>
              </div>

              <div className="space-y-2 pt-2 border-t border-[var(--line)]">
                <div className="font-semibold text-[12.5px]">外部工程管道接入地址</div>
                {[
                  {
                    label: "Git / PR Webhook（自动关联提交并流转工单状态）",
                    url: `${window.location.origin}${resolveApiUrl(`/api/v2/projects/${draft.id}/git-webhook`)}`,
                  },
                  {
                    label: "CI / JUnit XML 报告上报（支持 JSON 或 -H 'Content-Type: application/xml'）",
                    url: `${window.location.origin}${resolveApiUrl(`/api/v2/projects/${draft.id}/ci-reports`)}`,
                  },
                  {
                    label: "线上告警回流 Webhook（严重告警自动建 P0 阻断 Bug，普通告警入收件箱）",
                    url: `${window.location.origin}${resolveApiUrl(`/api/v2/projects/${draft.id}/ops-webhook`)}`,
                  },
                ].map((ep) => (
                  <div
                    key={ep.label}
                    className="p-2.5 rounded-lg border border-[var(--line)] bg-[var(--panel)] space-y-1"
                  >
                    <div className="text-[11.5px] font-medium">{ep.label}</div>
                    <div className="flex items-center gap-2">
                      <code className="flex-1 text-[11px] font-mono text-[var(--accent)] truncate">
                        POST {ep.url}
                      </code>
                      <button
                        type="button"
                        onClick={() => {
                          void navigator.clipboard.writeText(ep.url);
                          notifyToast("已复制端点 URL", "success");
                        }}
                        className="studio-btn-ghost !h-6 !px-2 !text-[11px]"
                      >
                        <Copy className="w-3 h-3" />
                        复制
                      </button>
                    </div>
                  </div>
                ))}
              </div>
            </div>

            <div className="px-5 py-3 border-t border-[var(--line)] flex justify-end text-xs">
              <button type="button" onClick={() => setOpen(false)} className="studio-btn-primary">
                完成
              </button>
            </div>
          </>
        )}
      </div>
    </div>
  );
}
