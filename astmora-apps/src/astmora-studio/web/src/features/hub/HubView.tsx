import { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  ArrowRight,
  Bug,
  CheckCircle2,
  FileText,
  FolderKanban,
  FolderPlus,
  KanbanSquare,
  Layers,
  MapPin,
  Search,
  Sparkles,
  Upload,
} from "lucide-react";
import { EmptyState, PageHeader, PriorityBadge } from "@/components/ui";
import { apiClient } from "@/lib/apiClient";
import { formatShortTime } from "@/lib/studioHelpers";
import { notifyToast } from "@/stores/feedbackStore";
import { useWorkbenchStore } from "@/stores/workbenchStore";

export function HubView() {
  const qc = useQueryClient();
  const {
    canWrite,
    setSelectedProjectId,
    setActiveSection,
    setNewProjectOpen,
    setLocalDataModalOpen,
  } = useWorkbenchStore();

  const [seeding, setSeeding] = useState(false);
  const [importing, setImporting] = useState(false);
  const [searchQ, setSearchQ] = useState("");
  const [platformFilter, setPlatformFilter] = useState("all");

  const { data, isLoading } = useQuery({
    queryKey: ["projects"],
    queryFn: () => apiClient.listProjects(),
  });

  const projects = data?.projects ?? [];

  const filteredProjects = useMemo(() => {
    const q = searchQ.trim().toLowerCase();
    return projects.filter((p) => {
      if (platformFilter !== "all" && p.platform !== platformFilter) return false;
      if (
        q &&
        !p.name.toLowerCase().includes(q) &&
        !p.tagline.toLowerCase().includes(q) &&
        !p.id.toLowerCase().includes(q)
      ) {
        return false;
      }
      return true;
    });
  }, [projects, searchQ, platformFilter]);

  const totals = projects.reduce(
    (acc, p) => ({
      prd: acc.prd + p.prdCount,
      screens: acc.screens + p.screenCount,
      bugs: acc.bugs + p.openBugCount,
      workItems: acc.workItems + p.workItemCount,
    }),
    { prd: 0, screens: 0, bugs: 0, workItems: 0 }
  );

  const handleImportFile = async (f: File) => {
    setImporting(true);
    try {
      const res = await apiClient.importBundle(f);
      await qc.invalidateQueries({ queryKey: ["projects"] });
      setSelectedProjectId(res.project.id);
      notifyToast(`已导入项目「${res.project.name}」`, "success");
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "导入归档包失败", "error");
    } finally {
      setImporting(false);
    }
  };

  const handleLoadDemo = async () => {
    setSeeding(true);
    try {
      const res = await apiClient.resetProjects();
      await qc.invalidateQueries({ queryKey: ["projects"] });
      if (res.projects[0]) {
        setSelectedProjectId(res.projects[0].id);
        setActiveSection("canvas");
      }
      notifyToast("已载入示范项目，已进入无限画布工作台", "success");
    } catch (err) {
      notifyToast(err instanceof Error ? err.message : "载入示范项目失败", "error");
    } finally {
      setSeeding(false);
    }
  };

  return (
    <div className="h-full flex flex-col">
      <PageHeader
        icon={<FolderKanban className="w-4 h-4" />}
        title="项目空间总览"
        count={projects.length}
        subtitle="集中管理产品需求、原型画布、迭代任务与质量交付"
        actions={
          <>
            {canWrite && (
              <label className="studio-btn-secondary cursor-pointer">
                <Upload className="w-3.5 h-3.5 text-[var(--accent)]" />
                {importing ? "导入中..." : "导入归档包"}
                <input
                  type="file"
                  disabled={importing}
                  accept=".gz,.tar.gz,.tgz,.json"
                  className="hidden"
                  onChange={(e) => {
                    const f = e.target.files?.[0];
                    e.target.value = "";
                    if (f) void handleImportFile(f);
                  }}
                />
              </label>
            )}

            <button
              type="button"
              onClick={() => setLocalDataModalOpen(true)}
              className="studio-btn-secondary"
            >
              数据备份与导出
            </button>

            {canWrite && (
              <button
                type="button"
                onClick={() => setNewProjectOpen(true)}
                className="studio-btn-primary"
              >
                <FolderPlus className="w-3.5 h-3.5" />
                新建项目
              </button>
            )}
          </>
        }
      />

      <div className="flex-1 overflow-y-auto p-6 space-y-6">
        {/* Workspace Summary KPI Strip */}
        <div className="grid grid-cols-2 md:grid-cols-4 gap-3">
          {[
            {
              label: "PRD 规格块",
              value: totals.prd,
              icon: <FileText className="w-4 h-4 text-[var(--accent)]" />,
            },
            {
              label: "交互画布画面",
              value: totals.screens,
              icon: <Layers className="w-4 h-4 text-sky-600 dark:text-sky-400" />,
            },
            {
              label: "研发工作项",
              value: totals.workItems,
              icon: <KanbanSquare className="w-4 h-4 text-emerald-600 dark:text-emerald-400" />,
            },
            {
              label: "待解决缺陷",
              value: totals.bugs,
              icon: <Bug className="w-4 h-4 text-rose-500 dark:text-rose-400" />,
            },
          ].map((stat) => (
            <div
              key={stat.label}
              className="p-4 rounded-xl border border-[var(--line)] bg-[var(--panel)] flex items-center justify-between"
            >
              <div>
                <div className="text-[12px] text-[var(--muted)]">{stat.label}</div>
                <div className="text-xl font-bold mt-1 tabular-nums">{stat.value}</div>
              </div>
              <div className="w-9 h-9 rounded-lg bg-[var(--surface-subtle)] border border-[var(--line)] flex items-center justify-center">
                {stat.icon}
              </div>
            </div>
          ))}
        </div>

        {/* Project Cards Grid / Empty Onboarding */}
        {isLoading ? (
          <div className="grid grid-cols-1 md:grid-cols-2 xl:grid-cols-3 gap-4">
            {[1, 2, 3].map((i) => (
              <div
                key={i}
                className="h-52 rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)] animate-pulse"
              />
            ))}
          </div>
        ) : projects.length === 0 ? (
          <div className="rounded-2xl border border-dashed border-[var(--line-strong)] bg-[var(--panel)]">
            <EmptyState
              icon={<FolderKanban className="w-5 h-5 text-[var(--accent)]" />}
              title="欢迎来到项目管理 Studio"
              description="当前空间尚无项目。你可以立即创建首个研发项目，或载入一套包含 PRD、交互画布、迭代任务与自动化测试的示范项目快速上手。"
              action={
                canWrite ? (
                  <div className="flex flex-wrap items-center justify-center gap-2.5">
                    <button
                      type="button"
                      onClick={() => setNewProjectOpen(true)}
                      className="studio-btn-primary"
                    >
                      <FolderPlus className="w-3.5 h-3.5" />
                      新建首个项目
                    </button>
                    <button
                      type="button"
                      disabled={seeding}
                      onClick={() => void handleLoadDemo()}
                      className="studio-btn-secondary"
                    >
                      <Sparkles className="w-3.5 h-3.5 text-amber-500" />
                      {seeding ? "正在初始化示范项目..." : "一键载入示范项目"}
                    </button>
                  </div>
                ) : undefined
              }
            />
          </div>
        ) : (
          <div className="space-y-4">
            {projects.length > 1 && (
              <div className="flex flex-wrap items-center justify-between gap-2 text-[12px]">
                <div className="relative">
                  <Search className="w-3.5 h-3.5 text-[var(--muted)] absolute left-2.5 top-2.5" />
                  <input
                    value={searchQ}
                    onChange={(e) => setSearchQ(e.target.value)}
                    placeholder="搜索项目名称、标识或定位..."
                    className="studio-input !h-8 pl-8 w-64 !text-[12px]"
                  />
                </div>
                <select
                  value={platformFilter}
                  onChange={(e) => setPlatformFilter(e.target.value)}
                  className="studio-select !h-8 !text-[12px]"
                >
                  <option value="all">全部终端形态 ({projects.length})</option>
                  <option value="web-saas">Web SaaS</option>
                  <option value="mobile-h5">Mobile H5 / App</option>
                  <option value="miniapp">微信小程序</option>
                  <option value="desktop">桌面端</option>
                  <option value="cli">CLI / 无 UI</option>
                  <option value="backend">后端 / API</option>
                </select>
              </div>
            )}
            <div className="grid grid-cols-1 md:grid-cols-2 xl:grid-cols-3 gap-4">
              {filteredProjects.map((p) => {
              const prdPct = p.prdCount ? Math.round((p.approvedPrdCount * 100) / p.prdCount) : null;
              const qaPct = p.testCaseCount
                ? Math.round((p.testPassedCount * 100) / p.testCaseCount)
                : null;
              return (
                <div
                  key={p.id}
                  className="rounded-xl border border-[var(--line)] bg-[var(--panel)] p-5 flex flex-col justify-between gap-4 hover:border-[var(--line-strong)] transition"
                >
                  <div className="space-y-3.5">
                    <div className="flex items-start justify-between gap-2">
                      <div className="flex items-center gap-3 min-w-0">
                        <span
                          className="w-2.5 h-9 rounded-full shrink-0"
                          style={{ backgroundColor: p.brandColor || "#1f7a4c" }}
                        />
                        <div className="min-w-0">
                          <h3 className="font-semibold text-[14.5px] truncate">{p.name}</h3>
                          <div className="text-[12px] text-[var(--muted)] truncate mt-0.5">
                            {p.tagline || "全链路需求与原型协同空间"}
                          </div>
                        </div>
                      </div>
                      <PriorityBadge priority={p.platform} />
                    </div>

                    <div className="grid grid-cols-2 gap-3 text-[12px]">
                      <div className="space-y-1.5">
                        <div className="flex justify-between text-[var(--muted)]">
                          <span>PRD 批准率</span>
                          <span className="font-medium text-[var(--text)] tabular-nums">
                            {prdPct === null ? "待开始" : `${prdPct}%`}
                          </span>
                        </div>
                        <div className="h-1.5 rounded-full bg-[var(--surface-subtle)] overflow-hidden">
                          <div
                            className="h-full bg-[var(--accent)] rounded-full"
                            style={{ width: `${prdPct ?? 0}%` }}
                          />
                        </div>
                      </div>
                      <div className="space-y-1.5">
                        <div className="flex justify-between text-[var(--muted)]">
                          <span>测试通过率</span>
                          <span className="font-medium text-[var(--text)] tabular-nums">
                            {qaPct === null ? "待开始" : `${qaPct}%`}
                          </span>
                        </div>
                        <div className="h-1.5 rounded-full bg-[var(--surface-subtle)] overflow-hidden">
                          <div
                            className="h-full bg-emerald-500 rounded-full"
                            style={{ width: `${qaPct ?? 0}%` }}
                          />
                        </div>
                      </div>
                    </div>

                    <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-[12px] text-[var(--muted)] pt-1">
                      <span className="inline-flex items-center gap-1">
                        <Layers className="w-3.5 h-3.5" />
                        {p.screenCount} 画面
                      </span>
                      <span className="inline-flex items-center gap-1">
                        <CheckCircle2 className="w-3.5 h-3.5" />
                        {p.storyDoneCount}/{p.storyTotalCount} 任务
                      </span>
                      <span className="inline-flex items-center gap-1">
                        <Bug className="w-3.5 h-3.5 text-rose-500" />
                        {p.openBugCount} 缺陷
                      </span>
                      {p.staleScreenCount > 0 && (
                        <span className="inline-flex items-center gap-1 text-amber-600 dark:text-amber-400 font-medium">
                          <AlertTriangle className="w-3.5 h-3.5" />
                          {p.staleScreenCount} 待同步
                        </span>
                      )}
                      {p.openPinCount > 0 && (
                        <span className="inline-flex items-center gap-1 text-sky-600 dark:text-sky-400">
                          <MapPin className="w-3.5 h-3.5" />
                          {p.openPinCount} 图钉
                        </span>
                      )}
                    </div>
                  </div>

                  <div className="flex items-center justify-between pt-3 border-t border-[var(--line)]">
                    <span className="text-[11.5px] text-[var(--muted)]">
                      更新于 {formatShortTime(p.updatedAt)}
                    </span>
                    <div className="flex items-center gap-2">
                      <button
                        type="button"
                        onClick={() => {
                          setSelectedProjectId(p.id);
                          setActiveSection("prd");
                        }}
                        className="studio-btn-secondary !h-7 !px-2.5 !text-[12px]"
                      >
                        文档阅读
                      </button>
                      <button
                        type="button"
                        onClick={() => {
                          setSelectedProjectId(p.id);
                          setActiveSection("canvas");
                        }}
                        className="studio-btn-primary !h-7 !px-3 !text-[12px]"
                      >
                        进入画布工作台 <ArrowRight className="w-3 h-3" />
                      </button>
                    </div>
                  </div>
                </div>
              );
            })}
            </div>
          </div>
        )}
      </div>
    </div>
  );
}
