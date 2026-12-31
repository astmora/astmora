import { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowDown,
  ArrowUp,
  Bug,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  ClipboardCheck,
  Folder,
  FolderPlus,
  FolderTree,
  Link2,
  Pencil,
  Play,
  Plus,
  RotateCcw,
  Search,
  ShieldCheck,
  Sparkles,
  Trash2,
  Workflow,
} from "lucide-react";
import { AutomationReportCard, METHOD_BADGE_COLORS } from "@/components/AutomationReportCard";
import { CommentsPanel } from "@/components/CommentsPanel";
import { EmptyState, entityTypeLabel, ModalShell, PageHeader, PriorityBadge, StatusBadge } from "@/components/ui";
import { apiClient } from "@/lib/apiClient";
import { computeEpicGateMetrics, formatShortTime } from "@/lib/studioHelpers";
import { confirmDialog, notifyToast } from "@/stores/feedbackStore";
import { useWorkbenchStore } from "@/stores/workbenchStore";
import type {
  ApiExecutionStepResult,
  AutomationRun,
  TestCase,
  TestScenario,
  TestScenarioStep,
  TestSuite,
} from "@/types";

export function QaView() {
  const qc = useQueryClient();
  const projectId = useWorkbenchStore((s) => s.selectedProjectId);
  const epicId = useWorkbenchStore((s) => s.selectedEpicId);
  const canWrite = useWorkbenchStore((s) => s.canWrite);
  const canAdmin = useWorkbenchStore((s) => s.canAdmin);
  const openDrawer = useWorkbenchStore((s) => s.openDrawer);

  const [tab, setTab] = useState<"scenarios" | "suites" | "runs" | "bugs" | "gate">("scenarios");
  const [bugSearch, setBugSearch] = useState("");
  const [bugSevFilter, setBugSevFilter] = useState("all");
  const [quickBugOpen, setQuickBugOpen] = useState(false);
  const [quickBugTitle, setQuickBugTitle] = useState("");
  const [quickBugSev, setQuickBugSev] = useState<"blocker" | "critical" | "major" | "minor">("major");
  const [quickBugSteps, setQuickBugSteps] = useState("");

  // Scenarios state
  const [selectedScenarioId, setSelectedScenarioId] = useState("");
  const [scenarioDraft, setScenarioDraft] = useState<TestScenario | null>(null);
  const [addStepReqId, setAddStepReqId] = useState("");
  const [runningAuto, setRunningAuto] = useState(false);
  const [activeReport, setActiveReport] = useState<AutomationRun | null>(null);
  const [scenarioModalOpen, setScenarioModalOpen] = useState(false);
  const [newScnName, setNewScnName] = useState("");
  const [newScnDesc, setNewScnDesc] = useState("");
  const [importColId, setImportColId] = useState("");

  // Suites & Cases state
  const [selectedSuiteId, setSelectedSuiteId] = useState<string>("");
  const [expandedSuites, setExpandedSuites] = useState<Record<string, boolean>>({});
  const [caseSearch, setCaseSearch] = useState("");
  const [caseStatusFilter, setCaseStatusFilter] = useState("all");
  const [selectedCaseId, setSelectedCaseId] = useState("");
  const [caseDraft, setCaseDraft] = useState<TestCase | null>(null);
  const [caseReport, setCaseReport] = useState<AutomationRun | null>(null);

  // Plans & Runs state
  const [selectedRunId, setSelectedRunId] = useState<string>("");
  const [planReport, setPlanReport] = useState<AutomationRun | null>(null);

  // Modals
  const [suiteModal, setSuiteModal] = useState(false);
  const [editingSuite, setEditingSuite] = useState<TestSuite | null>(null);
  const [suiteParentId, setSuiteParentId] = useState<string | null>(null);
  const [suiteName, setSuiteName] = useState("");

  const [caseModal, setCaseModal] = useState(false);
  const [tcTitle, setTcTitle] = useState("");
  const [tcExpected, setTcExpected] = useState("");
  const [tcLinkedApiId, setTcLinkedApiId] = useState("");

  const [planModal, setPlanModal] = useState(false);
  const [planName, setPlanName] = useState("");
  const [selectedPlanIds, setSelectedPlanIds] = useState<string[]>([]);
  const [runModal, setRunModal] = useState(false);
  const [runName, setRunName] = useState("");
  const [runPlanId, setRunPlanId] = useState("");
  const [relVersion, setRelVersion] = useState("v1.0.0");
  const [relTitle, setRelTitle] = useState("");
  const [relStatus, setRelStatus] = useState<"testing" | "staging" | "released">("testing");
  const [relNotes, setRelNotes] = useState("");
  const [relTriggerDeploy, setRelTriggerDeploy] = useState(false);
  const [relForceOverride, setRelForceOverride] = useState(false);
  const [relOverrideReason, setRelOverrideReason] = useState("");
  const [relError, setRelError] = useState<string | null>(null);
  const [relSubmitting, setRelSubmitting] = useState(false);
  const [ciModalOpen, setCiModalOpen] = useState(false);
  const [ciSuiteName, setCiSuiteName] = useState("CI Unit & E2E");
  const [ciBranch, setCiBranch] = useState("main");
  const [ciCoverage, setCiCoverage] = useState("");
  const [ciJunitXml, setCiJunitXml] = useState("");

  const { data: workspace } = useQuery({
    queryKey: ["workspace", projectId],
    queryFn: () => apiClient.getWorkspace(projectId),
    enabled: Boolean(projectId),
  });

  const { data: suitesData } = useQuery({
    queryKey: ["qa", projectId, "suites"],
    queryFn: () => apiClient.listTestSuites(projectId),
    enabled: Boolean(projectId),
  });

  const { data: casesData } = useQuery({
    queryKey: ["qa", projectId, "cases"],
    queryFn: () => apiClient.listTestCases(projectId),
    enabled: Boolean(projectId),
  });

  const { data: plansData } = useQuery({
    queryKey: ["qa", projectId, "plans"],
    queryFn: () => apiClient.listTestPlans(projectId),
    enabled: Boolean(projectId),
  });

  const { data: runsData } = useQuery({
    queryKey: ["qa", projectId, "runs"],
    queryFn: () => apiClient.listTestRuns(projectId),
    enabled: Boolean(projectId),
  });

  const { data: workItemsData } = useQuery({
    queryKey: ["workItems", projectId],
    queryFn: () => apiClient.listWorkItems(projectId),
    enabled: Boolean(projectId),
  });

  const { data: trashData } = useQuery({
    queryKey: ["trash", projectId],
    queryFn: () => apiClient.listTrash(projectId),
    enabled: Boolean(projectId && tab === "gate"),
  });

  const { data: ciReportsData } = useQuery({
    queryKey: ["ciReports", projectId],
    queryFn: () => apiClient.listCiReports(projectId, 15),
    enabled: Boolean(projectId && tab === "gate"),
  });

  const { data: envData } = useQuery({
    queryKey: ["apifox", projectId, "envs"],
    queryFn: () => apiClient.listApiEnvironments(projectId),
    enabled: Boolean(projectId),
  });

  const { data: collsData } = useQuery({
    queryKey: ["apifox", projectId, "colls"],
    queryFn: () => apiClient.listApiCollections(projectId),
    enabled: Boolean(projectId),
  });

  const { data: reqsData } = useQuery({
    queryKey: ["apifox", projectId, "reqs"],
    queryFn: () => apiClient.listApiRequests(projectId),
    enabled: Boolean(projectId),
  });

  const { data: scenariosData } = useQuery({
    queryKey: ["automation", projectId, "scenarios"],
    queryFn: () => apiClient.listTestScenarios(projectId),
    enabled: Boolean(projectId),
  });

  const { data: autoRunsData } = useQuery({
    queryKey: ["automation", projectId, "runs"],
    queryFn: () => apiClient.listAutomationRuns(projectId),
    enabled: Boolean(projectId),
  });

  const envs = envData?.environments ?? [];
  const apiColls = collsData?.collections ?? [];
  const apiRequests = reqsData?.requests ?? [];
  const scenarios = scenariosData?.scenarios ?? [];
  const autoRuns = autoRunsData?.runs ?? [];

  const suites = suitesData?.suites ?? [];
  const allCases = casesData?.testCases ?? [];
  const plans = plansData?.plans ?? [];
  const runs = runsData?.runs ?? [];
  const activeRunId = selectedRunId || runs[0]?.id || "";

  const { data: runResultsData } = useQuery({
    queryKey: ["qa", projectId, "runResults", activeRunId],
    queryFn: () => apiClient.getTestRunResults(projectId, activeRunId),
    enabled: Boolean(projectId && activeRunId && tab === "runs"),
  });

  // Sync scenario draft when selection or data updates
  useEffect(() => {
    if (!scenarios.length) {
      setScenarioDraft(null);
      return;
    }
    const target =
      (selectedScenarioId && scenarios.find((s) => s.id === selectedScenarioId)) || scenarios[0];
    if (target) {
      setSelectedScenarioId(target.id);
      setScenarioDraft(target);
    }
  }, [projectId, scenarios.length, selectedScenarioId]);

  useEffect(() => {
    if (!apiRequests.length) return;
    if (!addStepReqId) setAddStepReqId(apiRequests[0].id);
  }, [apiRequests, addStepReqId]);

  // Compute filtered test cases (supporting nested sub-suites)
  const filteredCases = useMemo(() => {
    const q = caseSearch.trim().toLowerCase();
    let allowedSuites: Set<string> | null = null;
    if (selectedSuiteId) {
      allowedSuites = new Set([selectedSuiteId]);
      let changed = true;
      while (changed) {
        changed = false;
        for (const s of suites) {
          if (s.parentId && allowedSuites.has(s.parentId) && !allowedSuites.has(s.id)) {
            allowedSuites.add(s.id);
            changed = true;
          }
        }
      }
    }
    return allCases.filter((tc) => {
      if (allowedSuites && (!tc.suiteId || !allowedSuites.has(tc.suiteId))) return false;
      if (caseStatusFilter !== "all" && tc.status !== caseStatusFilter) return false;
      if (
        q &&
        !tc.title.toLowerCase().includes(q) &&
        !tc.id.toLowerCase().includes(q) &&
        !tc.expected.toLowerCase().includes(q)
      ) {
        return false;
      }
      return true;
    });
  }, [allCases, suites, selectedSuiteId, caseStatusFilter, caseSearch]);

  useEffect(() => {
    if (!filteredCases.length) {
      setCaseDraft(null);
      return;
    }
    const target =
      (selectedCaseId && allCases.find((c) => c.id === selectedCaseId)) || filteredCases[0];
    if (target) {
      setSelectedCaseId(target.id);
      setCaseDraft(target);
    }
  }, [projectId, filteredCases.length, selectedCaseId]);

  if (!projectId) {
    return (
      <EmptyState
        icon={<ShieldCheck className="w-5 h-5" />}
        title="未选择项目"
        description="请选择项目后查看接口自动化场景、用例集合库、计划批次与发布门禁。"
      />
    );
  }

  const activeEpic =
    workspace?.epics.find((e) => e.id === (epicId || workspace.project.activeEpicId)) ??
    workspace?.epics[0];
  const bugs = (workItemsData?.workItems ?? []).filter((w) => w.itemType === "bug");
  const gate = activeEpic ? computeEpicGateMetrics(activeEpic) : null;
  const trash = trashData?.items ?? [];
  const ciReports = ciReportsData?.reports ?? [];
  const latestCi = ciReports[0] ?? null;

  const refreshAll = async () => {
    await qc.invalidateQueries({ queryKey: ["qa", projectId] });
    await qc.invalidateQueries({ queryKey: ["ciReports", projectId] });
    await qc.invalidateQueries({ queryKey: ["automation", projectId] });
    await qc.invalidateQueries({ queryKey: ["workspace", projectId] });
    await qc.invalidateQueries({ queryKey: ["workItems", projectId] });
    await qc.invalidateQueries({ queryKey: ["projects"] });
  };

  const notify = (t: string, tone: "info" | "success" | "error" = "success") => {
    notifyToast(t, tone);
  };

  const handleCreateBugFromStep = async (step: ApiExecutionStepResult) => {
    const now = new Date().toISOString();
    const failedMsgs = step.assertions
      .filter((a) => !a.passed)
      .map((a) => `- ${a.message} (实际: ${a.actual})`)
      .join("\n");
    const res = await apiClient.upsertWorkItem(projectId, {
      id: `BUG-${Date.now().toString(36).toUpperCase()}`,
      projectId,
      epicId: activeEpic?.id,
      itemType: "bug",
      title: `[自动化失败] ${step.stepName}`,
      description: `请求：${step.method} ${step.resolvedUrl}\nHTTP 状态：${step.statusCode} · 耗时 ${step.durationMs}ms\n\n断言失败：\n${failedMsgs || step.error || "接口返回异常"}`,
      role: "backend",
      priority: "P0",
      severity: "critical",
      status: "active",
      assignee: "后端研发",
      reporter: "自动化测试",
      estimateHours: 2,
      labels: ["automation-bug"],
      linkedBlockIds: [],
      linkedScreenIds: [],
      stale: false,
      checklist: [`修复自动化步骤 ${step.stepName} 并复跑场景`],
      reproSteps: `${step.method} ${step.resolvedUrl}`,
      version: 1,
      createdAt: now,
      updatedAt: now,
    });
    await refreshAll();
    openDrawer({ type: "work_item", id: res.workItem.id });
    notify(`已转成缺陷工单 ${res.workItem.id}`);
  };

  const handleRunTarget = async (
    targetType: "test_scenario" | "test_suite" | "test_plan" | "test_case",
    targetId: string,
    envId?: string | null,
    onDone?: (run: AutomationRun) => void
  ) => {
    setRunningAuto(true);
    try {
      const res = await apiClient.runAutomation(projectId, {
        targetType,
        targetId,
        environmentId: envId,
      });
      onDone?.(res.run);
      await refreshAll();
      notify(
        `自动化执行完成：${res.run.passedCount}/${res.run.totalCount} 通过 (${res.run.durationMs}ms)`
      );
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err));
    } finally {
      setRunningAuto(false);
    }
  };

  const renderSuiteTree = (parentId: string | null, depth = 0) => {
    const children = suites.filter((s) => (s.parentId ?? null) === parentId);
    return children.map((s) => {
      const hasSub = suites.some((sub) => sub.parentId === s.id);
      const isExpanded = expandedSuites[s.id] ?? true;
      const count = allCases.filter((c) => c.suiteId === s.id).length;
      return (
        <div key={s.id} className="space-y-0.5">
          <div
            style={{ paddingLeft: `${6 + depth * 12}px` }}
            className={`group flex items-center justify-between gap-1 pr-1.5 py-1.5 rounded-lg text-[12px] transition ${
              selectedSuiteId === s.id
                ? "bg-[var(--accent-soft)] text-[var(--accent)] font-semibold"
                : "hover:bg-black/[0.04]"
            }`}
          >
            <button
              type="button"
              onClick={() => {
                setSelectedSuiteId(s.id);
                setExpandedSuites((p) => ({ ...p, [s.id]: !(p[s.id] ?? true) }));
              }}
              className="flex items-center gap-1 min-w-0 flex-1 text-left"
            >
              {hasSub ? (
                isExpanded ? (
                  <ChevronDown className="w-3 h-3 text-[var(--muted)] shrink-0" />
                ) : (
                  <ChevronRight className="w-3 h-3 text-[var(--muted)] shrink-0" />
                )
              ) : (
                <span className="w-3 shrink-0" />
              )}
              <Folder className="w-3.5 h-3.5 text-amber-500 shrink-0" />
              <span className="truncate">{s.name}</span>
              <span className="text-[10.5px] font-mono text-[var(--muted)]">({count})</span>
            </button>
            {canWrite && (
              <div className="opacity-0 group-hover:opacity-100 flex items-center gap-0.5 shrink-0">
                <button
                  type="button"
                  title="自动运行此集合下绑定的用例"
                  onClick={() =>
                    handleRunTarget("test_suite", s.id, undefined, (run) => setCaseReport(run))
                  }
                  className="p-1 rounded hover:bg-[var(--accent-soft)] text-[var(--accent)]"
                >
                  <Play className="w-3 h-3" />
                </button>
                <button
                  type="button"
                  title="新建子集合"
                  onClick={() => {
                    setEditingSuite(null);
                    setSuiteParentId(s.id);
                    setSuiteName("");
                    setSuiteModal(true);
                  }}
                  className="p-1 rounded hover:bg-black/5 text-[var(--muted)]"
                >
                  <FolderPlus className="w-3 h-3" />
                </button>
                <button
                  type="button"
                  title="重命名集合"
                  onClick={() => {
                    setEditingSuite(s);
                    setSuiteParentId(s.parentId ?? null);
                    setSuiteName(s.name);
                    setSuiteModal(true);
                  }}
                  className="p-1 rounded hover:bg-black/5 text-[var(--muted)]"
                >
                  <Pencil className="w-3 h-3" />
                </button>
                <button
                  type="button"
                  title="删除集合"
                  onClick={async () => {
                    const ok = await confirmDialog({
                      title: `删除测试集合「${s.name}」`,
                      description: "集合将被移入回收站，其下用例保留在全部用例列表中。",
                      confirmLabel: "确认删除",
                      danger: true,
                    });
                    if (!ok) return;
                    await apiClient.deleteTestSuite(projectId, s.id);
                    if (selectedSuiteId === s.id) setSelectedSuiteId("");
                    await refreshAll();
                    notify(`已删除测试集合「${s.name}」`);
                  }}
                  className="p-1 rounded hover:bg-rose-500/10 text-rose-600 dark:text-rose-400"
                >
                  <Trash2 className="w-3 h-3" />
                </button>
              </div>
            )}
          </div>
          {isExpanded && renderSuiteTree(s.id, depth + 1)}
        </div>
      );
    });
  };

  return (
    <div className="h-full flex flex-col">
      <PageHeader
        icon={<ShieldCheck className="w-4 h-4" />}
        title="测试与质量"
        subtitle="接口自动化场景 · 递归用例集合 · 测试计划批次 · 缺陷池与发布门禁"
        tabs={
          <div className="inline-flex rounded-lg border border-[var(--line)] bg-[var(--surface-subtle)] p-0.5 text-[12px] flex-wrap">
            {[
              {
                id: "scenarios" as const,
                label: `自动化场景 (${scenarios.length})`,
                icon: <Workflow className="w-3.5 h-3.5" />,
              },
              {
                id: "suites" as const,
                label: `用例与集合 (${allCases.length})`,
                icon: <FolderTree className="w-3.5 h-3.5" />,
              },
              {
                id: "runs" as const,
                label: `计划与执行 (${runs.length})`,
                icon: <Play className="w-3.5 h-3.5" />,
              },
              {
                id: "bugs" as const,
                label: `缺陷池 (${bugs.length})`,
                icon: <Bug className="w-3.5 h-3.5" />,
              },
              {
                id: "gate" as const,
                label: "门禁 & 回收站",
                icon: <ClipboardCheck className="w-3.5 h-3.5" />,
              },
            ].map((t) => (
              <button
                key={t.id}
                type="button"
                onClick={() => setTab(t.id)}
                className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md transition ${
                  tab === t.id
                    ? "bg-[var(--panel)] text-[var(--text)] font-medium shadow-xs"
                    : "text-[var(--muted)] hover:text-[var(--text)]"
                }`}
              >
                {t.icon}
                {t.label}
              </button>
            ))}
          </div>
        }
        actions={
          <>
            {canWrite && tab === "scenarios" && (
              <button
                type="button"
                onClick={() => {
                  setNewScnName("");
                  setNewScnDesc("");
                  setImportColId("");
                  setScenarioModalOpen(true);
                }}
                className="studio-btn-primary"
              >
                <Plus className="w-3.5 h-3.5" />
                新建自动化场景
              </button>
            )}
            {canWrite && tab === "suites" && (
              <>
                <button
                  type="button"
                  onClick={() => {
                    setEditingSuite(null);
                    setSuiteParentId(null);
                    setSuiteName("");
                    setSuiteModal(true);
                  }}
                  className="studio-btn-secondary"
                >
                  + 新建集合
                </button>
                <button
                  type="button"
                  onClick={() => {
                    setTcTitle("");
                    setTcExpected("");
                    setTcLinkedApiId("");
                    setCaseModal(true);
                  }}
                  className="studio-btn-primary"
                >
                  <Plus className="w-3.5 h-3.5" />
                  新增用例
                </button>
              </>
            )}
            {canWrite && tab === "runs" && (
              <>
                <button
                  type="button"
                  onClick={() => setPlanModal(true)}
                  className="studio-btn-secondary"
                >
                  + 新建计划 ({selectedPlanIds.length || allCases.length})
                </button>
                <button
                  type="button"
                  onClick={() => setRunModal(true)}
                  className="studio-btn-primary"
                >
                  <Play className="w-3.5 h-3.5" />
                  发起手工执行
                </button>
              </>
            )}
            {canWrite && tab === "bugs" && (
              <button
                type="button"
                onClick={() => {
                  setQuickBugTitle("");
                  setQuickBugSev("major");
                  setQuickBugSteps("");
                  setQuickBugOpen(true);
                }}
                className="studio-btn-primary"
              >
                <Plus className="w-3.5 h-3.5" />
                快速提 Bug
              </button>
            )}
          </>
        }
      />

      <div className="flex-1 min-h-0 overflow-y-auto">
        {/* Tab 1: Apifox Automated Scenarios */}
        {tab === "scenarios" && (
          <div className="h-full flex min-h-0">
            <aside className="w-[290px] shrink-0 border-r border-[var(--line)] bg-[var(--sidebar-bg)] flex flex-col">
              <div className="p-3 border-b border-[var(--line)] space-y-1.5 overflow-y-auto max-h-[54%]">
                <div className="px-1 text-[11px] font-semibold uppercase tracking-wider text-[var(--muted)]">
                  自动化测试场景 ({scenarios.length})
                </div>
                {scenarios.map((sc) => (
                  <div
                    key={sc.id}
                    onClick={() => {
                      setSelectedScenarioId(sc.id);
                      setScenarioDraft(sc);
                    }}
                    className={`group cursor-pointer p-2.5 rounded-lg border transition flex items-center justify-between gap-2 ${
                      scenarioDraft?.id === sc.id
                        ? "border-[var(--accent)] bg-[var(--panel)] shadow-xs"
                        : "border-transparent hover:bg-black/[0.04]"
                    }`}
                  >
                    <div className="min-w-0">
                      <div className="font-semibold text-[12.5px] truncate">{sc.name}</div>
                      <div className="text-[11px] text-[var(--muted)]">
                        {sc.steps.length} 个步骤
                      </div>
                    </div>
                    {canWrite && (
                      <button
                        type="button"
                        onClick={async (e) => {
                          e.stopPropagation();
                          const ok = await confirmDialog({
                            title: `删除自动化场景「${sc.name}」`,
                            description: "确认将该自动化测试场景移入回收站？",
                            confirmLabel: "移入回收站",
                            danger: true,
                          });
                          if (!ok) return;
                          await apiClient.deleteTestScenario(projectId, sc.id);
                          setSelectedScenarioId("");
                          await refreshAll();
                          notify(`已删除场景「${sc.name}」`);
                        }}
                        className="opacity-0 group-hover:opacity-100 p-1 rounded text-rose-600 hover:bg-rose-500/10"
                      >
                        <Trash2 className="w-3.5 h-3.5" />
                      </button>
                    )}
                  </div>
                ))}
              </div>

              <div className="flex-1 p-3 space-y-1.5 overflow-y-auto">
                <div className="px-1 text-[11px] font-semibold uppercase tracking-wider text-[var(--muted)]">
                  近期自动化运行报告 ({autoRuns.length})
                </div>
                {autoRuns.map((ar) => (
                  <button
                    key={ar.id}
                    type="button"
                    onClick={() => setActiveReport(ar)}
                    className={`w-full text-left p-2.5 rounded-lg border text-[12px] transition ${
                      activeReport?.id === ar.id
                        ? "border-[var(--accent)] bg-[var(--panel)]"
                        : "border-[var(--line)] bg-[var(--panel)]/60 hover:bg-[var(--panel)]"
                    }`}
                  >
                    <div className="flex items-center justify-between gap-1.5">
                      <span className="font-medium truncate">{ar.targetName}</span>
                      <StatusBadge status={ar.status} />
                    </div>
                    <div className="text-[11px] text-[var(--muted)] font-mono mt-1 flex justify-between">
                      <span>
                        {ar.passedCount}/{ar.totalCount} · {ar.durationMs}ms
                      </span>
                      <span>{formatShortTime(ar.createdAt)}</span>
                    </div>
                  </button>
                ))}
              </div>
            </aside>

            <div className="flex-1 min-w-0 overflow-y-auto p-6 space-y-5">
              {!scenarioDraft ? (
                <EmptyState
                  icon={<Workflow className="w-5 h-5" />}
                  title="暂无自动化测试场景"
                  description="新建场景或从现有 API 集合一键导入多步骤接口自动化测试链路。"
                  action={
                    <button
                      type="button"
                      onClick={() => setScenarioModalOpen(true)}
                      className="studio-btn-primary"
                    >
                      <Plus className="w-3.5 h-3.5" />
                      新建自动化场景
                    </button>
                  }
                />
              ) : (
                <>
                  {/* Scenario Config & Run Toolbar */}
                  <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] p-5 space-y-4">
                    <div className="flex flex-wrap items-center justify-between gap-3">
                      <div className="flex-1 min-w-[240px] space-y-1.5">
                        <input
                          value={scenarioDraft.name}
                          onChange={(e) =>
                            setScenarioDraft({ ...scenarioDraft, name: e.target.value })
                          }
                          className="studio-input font-semibold text-[15px] w-full"
                        />
                        <input
                          value={scenarioDraft.description}
                          onChange={(e) =>
                            setScenarioDraft({ ...scenarioDraft, description: e.target.value })
                          }
                          placeholder="场景描述与变量传导说明..."
                          className="studio-input !h-8 w-full !text-[12px]"
                        />
                      </div>

                      <div className="flex flex-wrap items-center gap-2">
                        <select
                          value={scenarioDraft.environmentId ?? ""}
                          onChange={(e) =>
                            setScenarioDraft({
                              ...scenarioDraft,
                              environmentId: e.target.value || null,
                            })
                          }
                          className="studio-select !h-9"
                        >
                          <option value="">默认项目环境</option>
                          {envs.map((ev) => (
                            <option key={ev.id} value={ev.id}>
                              {ev.name}
                            </option>
                          ))}
                        </select>
                        <button
                          type="button"
                          onClick={async () => {
                            const saved = await apiClient.upsertTestScenario(
                              projectId,
                              scenarioDraft
                            );
                            setScenarioDraft(saved.scenario);
                            await refreshAll();
                            notify("场景已保存");
                          }}
                          className="studio-btn-secondary"
                        >
                          保存步骤
                        </button>
                        <button
                          type="button"
                          disabled={runningAuto}
                          onClick={async () => {
                            const saved = await apiClient.upsertTestScenario(
                              projectId,
                              scenarioDraft
                            );
                            setScenarioDraft(saved.scenario);
                            await handleRunTarget(
                              "test_scenario",
                              saved.scenario.id,
                              saved.scenario.environmentId,
                              (run) => setActiveReport(run)
                            );
                          }}
                          className="studio-btn-primary"
                        >
                          <Play className="w-3.5 h-3.5" />
                          {runningAuto ? "正在执行场景..." : "一键运行自动化场景"}
                        </button>
                      </div>
                    </div>

                    {/* Step Builder */}
                    <div className="space-y-2 pt-3 border-t border-[var(--line)]">
                      <div className="flex items-center justify-between text-[12px] font-semibold">
                        <span>编排请求步骤（变量提取会自动传递到后续步骤）</span>
                        <span className="font-mono text-[var(--muted)]">
                          {scenarioDraft.steps.filter((s) => s.enabled).length} 启用 /{" "}
                          {scenarioDraft.steps.length} 总计
                        </span>
                      </div>

                      <div className="space-y-1.5">
                        {scenarioDraft.steps.map((st, idx) => {
                          const reqObj = apiRequests.find((r) => r.id === st.apiRequestId);
                          return (
                            <div
                              key={st.id}
                              className="px-3 py-2 rounded-lg border border-[var(--line)] bg-[var(--surface-subtle)] flex items-center justify-between gap-2 text-[12.5px]"
                            >
                              <div className="flex items-center gap-2 min-w-0 flex-1">
                                <input
                                  type="checkbox"
                                  checked={st.enabled}
                                  onChange={(e) => {
                                    const nextSteps = scenarioDraft.steps.map((x, i) =>
                                      i === idx ? { ...x, enabled: e.target.checked } : x
                                    );
                                    setScenarioDraft({ ...scenarioDraft, steps: nextSteps });
                                  }}
                                  className="h-4 w-4 accent-[var(--accent)]"
                                />
                                <span className="font-mono text-[11px] text-[var(--muted)] w-5">
                                  #{idx + 1}
                                </span>
                                {reqObj && (
                                  <span
                                    className={`px-1.5 py-0.5 rounded border font-mono text-[10px] font-bold shrink-0 ${
                                      METHOD_BADGE_COLORS[reqObj.method] ?? ""
                                    }`}
                                  >
                                    {reqObj.method}
                                  </span>
                                )}
                                <input
                                  value={st.name}
                                  onChange={(e) => {
                                    const nextSteps = scenarioDraft.steps.map((x, i) =>
                                      i === idx ? { ...x, name: e.target.value } : x
                                    );
                                    setScenarioDraft({ ...scenarioDraft, steps: nextSteps });
                                  }}
                                  className="bg-transparent font-medium flex-1 min-w-0 outline-none"
                                />
                                {reqObj && (
                                  <span className="font-mono text-[11px] text-[var(--muted)] truncate hidden lg:inline max-w-[260px]">
                                    {reqObj.url}
                                  </span>
                                )}
                              </div>
                              <div className="flex items-center gap-1 shrink-0">
                                <button
                                  type="button"
                                  disabled={idx === 0}
                                  onClick={() => {
                                    const next = [...scenarioDraft.steps];
                                    [next[idx - 1], next[idx]] = [next[idx], next[idx - 1]];
                                    setScenarioDraft({ ...scenarioDraft, steps: next });
                                  }}
                                  className="p-1 rounded hover:bg-black/5 disabled:opacity-30"
                                >
                                  <ArrowUp className="w-3.5 h-3.5" />
                                </button>
                                <button
                                  type="button"
                                  disabled={idx === scenarioDraft.steps.length - 1}
                                  onClick={() => {
                                    const next = [...scenarioDraft.steps];
                                    [next[idx + 1], next[idx]] = [next[idx], next[idx + 1]];
                                    setScenarioDraft({ ...scenarioDraft, steps: next });
                                  }}
                                  className="p-1 rounded hover:bg-black/5 disabled:opacity-30"
                                >
                                  <ArrowDown className="w-3.5 h-3.5" />
                                </button>
                                <button
                                  type="button"
                                  onClick={() =>
                                    setScenarioDraft({
                                      ...scenarioDraft,
                                      steps: scenarioDraft.steps.filter((_, i) => i !== idx),
                                    })
                                  }
                                  className="p-1 rounded text-rose-600 hover:bg-rose-500/10"
                                >
                                  <Trash2 className="w-3.5 h-3.5" />
                                </button>
                              </div>
                            </div>
                          );
                        })}
                      </div>

                      {/* Add Step Picker */}
                      <div className="flex gap-2 pt-1">
                        <select
                          value={addStepReqId}
                          onChange={(e) => setAddStepReqId(e.target.value)}
                          className="studio-select flex-1 !h-8 !text-[12px]"
                        >
                          {apiRequests.length === 0 ? (
                            <option value="">请先在「API 集合与契约」中添加接口</option>
                          ) : (
                            apiRequests.map((r) => (
                              <option key={r.id} value={r.id}>
                                [{r.method}] {r.name} ({r.url})
                              </option>
                            ))
                          )}
                        </select>
                        <button
                          type="button"
                          disabled={!addStepReqId}
                          onClick={() => {
                            const reqObj = apiRequests.find((r) => r.id === addStepReqId);
                            if (!reqObj) return;
                            const step: TestScenarioStep = {
                              id: `st-${Date.now().toString(36)}`,
                              apiRequestId: reqObj.id,
                              name: `${scenarioDraft.steps.length + 1}. ${reqObj.name}`,
                              enabled: true,
                            };
                            setScenarioDraft({
                              ...scenarioDraft,
                              steps: [...scenarioDraft.steps, step],
                            });
                          }}
                          className="studio-btn-secondary !h-8"
                        >
                          <Plus className="w-3.5 h-3.5" />
                          添加 API 步骤
                        </button>
                      </div>
                    </div>
                  </div>

                  {/* Run Report */}
                  {(activeReport || autoRuns[0]) && (
                    <AutomationReportCard
                      run={activeReport || autoRuns[0]}
                      onCreateBug={handleCreateBugFromStep}
                    />
                  )}
                </>
              )}
            </div>
          </div>
        )}

        {/* Tab 2: Recursive Test Suites Tree & Cases Editor + Automation Binder */}
        {tab === "suites" && (
          <div className="h-full flex min-h-0">
            <aside className="w-[250px] shrink-0 border-r border-[var(--line)] bg-[var(--sidebar-bg)] p-3 overflow-y-auto space-y-1.5">
              <div className="px-1.5 pb-1 text-[11px] font-semibold text-[var(--muted)] flex justify-between">
                <span>用例集合树 ({suites.length})</span>
              </div>
              <button
                type="button"
                onClick={() => setSelectedSuiteId("")}
                className={`w-full text-left px-2.5 py-1.5 rounded-lg text-[12.5px] ${
                  selectedSuiteId === ""
                    ? "bg-[var(--accent-soft)] text-[var(--accent)] font-semibold"
                    : "hover:bg-black/5"
                }`}
              >
                全部测试用例 ({allCases.length})
              </button>
              {renderSuiteTree(null, 0)}
            </aside>

            {/* Case Filter & List Column */}
            <div className="w-[340px] shrink-0 border-r border-[var(--line)] flex flex-col bg-[var(--canvas-bg)]">
              <div className="p-3 border-b border-[var(--line)] space-y-2 bg-[var(--sidebar-bg)]">
                <div className="relative">
                  <Search className="w-3.5 h-3.5 text-[var(--muted)] absolute left-2.5 top-1/2 -translate-y-1/2" />
                  <input
                    value={caseSearch}
                    onChange={(e) => setCaseSearch(e.target.value)}
                    placeholder="搜索用例编号、标题..."
                    className="studio-input !h-8 !pl-8 w-full !text-[12px]"
                  />
                </div>
                <div className="flex items-center justify-between gap-2 text-[11.5px]">
                  <select
                    value={caseStatusFilter}
                    onChange={(e) => setCaseStatusFilter(e.target.value)}
                    className="studio-select !h-7 !text-[11.5px] flex-1"
                  >
                    <option value="all">全部状态</option>
                    <option value="untested">未测试</option>
                    <option value="passed">已通过</option>
                    <option value="failed">失败</option>
                    <option value="blocked">阻塞</option>
                  </select>
                  <button
                    type="button"
                    onClick={() => {
                      setPlanName("");
                      setTab("runs");
                      setPlanModal(true);
                    }}
                    className="text-[var(--accent)] hover:underline font-medium shrink-0"
                  >
                    建计划 ({selectedPlanIds.length})
                  </button>
                </div>
              </div>

              <div className="flex-1 overflow-y-auto divide-y divide-[var(--line)]">
                {filteredCases.length === 0 ? (
                  <EmptyState
                    icon={<FolderTree className="w-5 h-5" />}
                    title="当前集合暂无用例"
                    description="点击右上角「新增用例」，或由 QA 智能体按需求设计编写。"
                  />
                ) : (
                  filteredCases.map((tc) => (
                    <div
                      key={tc.id}
                      onClick={() => {
                        setSelectedCaseId(tc.id);
                        setCaseDraft(tc);
                        setCaseReport(null);
                      }}
                      className={`p-3 cursor-pointer space-y-1.5 transition ${
                        caseDraft?.id === tc.id
                          ? "bg-[var(--accent-soft)]/50 border-l-2 border-l-[var(--accent)]"
                          : "hover:bg-[var(--surface-subtle)]/60"
                      }`}
                    >
                      <div className="flex items-center justify-between gap-2 text-[11px]">
                        <div className="flex items-center gap-1.5">
                          <input
                            type="checkbox"
                            checked={selectedPlanIds.includes(tc.id)}
                            onClick={(e) => e.stopPropagation()}
                            onChange={(e) =>
                              setSelectedPlanIds((prev) =>
                                e.target.checked
                                  ? [...prev, tc.id]
                                  : prev.filter((x) => x !== tc.id)
                              )
                            }
                            className="accent-[var(--accent)]"
                          />
                          <span className="font-mono text-[var(--muted)]">{tc.id}</span>
                          {tc.linkedApiRequestId && (
                            <span className="px-1.5 py-0.2 rounded bg-sky-500/12 text-sky-700 text-[10px] font-medium">
                              已绑 API
                            </span>
                          )}
                        </div>
                        <StatusBadge status={tc.status} />
                      </div>
                      <div className="font-semibold text-[12.5px] line-clamp-2">{tc.title}</div>
                      <div className="flex items-center justify-between text-[11px] text-[var(--muted)]">
                        <span>{tc.caseType}</span>
                        <PriorityBadge priority={tc.priority} />
                      </div>
                    </div>
                  ))
                )}
              </div>
            </div>

            {/* Case Detail Editor + Automation Executor */}
            <div className="flex-1 min-w-0 overflow-y-auto p-6 space-y-5">
              {!caseDraft ? (
                <EmptyState
                  icon={<ClipboardCheck className="w-5 h-5" />}
                  title="选择一条测试用例编辑或执行"
                  description="可编辑前置条件与步骤，并关联项目 API 接口实现一键自动执行与报告回填。"
                />
              ) : (
                <>
                  <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] p-5 space-y-4">
                    <div className="flex flex-wrap items-center justify-between gap-2 pb-3 border-b border-[var(--line)]">
                      <div className="flex items-center gap-2">
                        <span className="font-mono font-bold text-[13.5px]">{caseDraft.id}</span>
                        <StatusBadge status={caseDraft.status} />
                        <PriorityBadge priority={caseDraft.priority} />
                      </div>
                      <div className="flex items-center gap-2">
                        {caseDraft.linkedApiRequestId && (
                          <button
                            type="button"
                            disabled={runningAuto}
                            onClick={async () => {
                              await apiClient.upsertTestCase(projectId, caseDraft);
                              await handleRunTarget(
                                "test_case",
                                caseDraft.id,
                                undefined,
                                (run) => setCaseReport(run)
                              );
                            }}
                            className="studio-btn-primary !h-8"
                          >
                            <Play className="w-3.5 h-3.5" />
                            立即自动执行
                          </button>
                        )}
                        {canWrite && (
                          <>
                            <button
                              type="button"
                              onClick={async () => {
                                await apiClient.upsertTestCase(projectId, caseDraft);
                                await refreshAll();
                                notify(`已保存用例 ${caseDraft.id}`);
                              }}
                              className="studio-btn-secondary !h-8"
                            >
                              保存修改
                            </button>
                            <button
                              type="button"
                              onClick={async () => {
                                const ok = await confirmDialog({
                                  title: `删除测试用例 ${caseDraft.id}`,
                                  description: `确认将「${caseDraft.title}」移入回收站？`,
                                  confirmLabel: "移入回收站",
                                  danger: true,
                                });
                                if (!ok) return;
                                await apiClient.deleteTestCase(projectId, caseDraft.id);
                                setSelectedCaseId("");
                                await refreshAll();
                                notify("已将用例移入回收站");
                              }}
                              className="studio-btn-ghost !h-8 text-rose-600"
                            >
                              <Trash2 className="w-3.5 h-3.5" />
                            </button>
                          </>
                        )}
                      </div>
                    </div>

                    <div>
                      <label className="block text-[11.5px] font-medium text-[var(--muted)] mb-1">
                        用例标题
                      </label>
                      <input
                        value={caseDraft.title}
                        onChange={(e) => setCaseDraft({ ...caseDraft, title: e.target.value })}
                        className="studio-input w-full font-semibold"
                      />
                    </div>

                    <div className="grid grid-cols-2 lg:grid-cols-4 gap-3">
                      <div>
                        <label className="block text-[11.5px] text-[var(--muted)] mb-1">
                          所属集合 Suite
                        </label>
                        <select
                          value={caseDraft.suiteId ?? ""}
                          onChange={(e) =>
                            setCaseDraft({ ...caseDraft, suiteId: e.target.value || null })
                          }
                          className="studio-select w-full !h-8 !text-[12px]"
                        >
                          <option value="">未分类</option>
                          {suites.map((s) => (
                            <option key={s.id} value={s.id}>
                              {s.name}
                            </option>
                          ))}
                        </select>
                      </div>
                      <div>
                        <label className="block text-[11.5px] text-[var(--muted)] mb-1">
                          优先级
                        </label>
                        <select
                          value={caseDraft.priority}
                          onChange={(e) => setCaseDraft({ ...caseDraft, priority: e.target.value })}
                          className="studio-select w-full !h-8 !text-[12px]"
                        >
                          <option value="P0">P0</option>
                          <option value="P1">P1</option>
                          <option value="P2">P2</option>
                        </select>
                      </div>
                      <div>
                        <label className="block text-[11.5px] text-[var(--muted)] mb-1">
                          用例类型
                        </label>
                        <select
                          value={caseDraft.caseType}
                          onChange={(e) => setCaseDraft({ ...caseDraft, caseType: e.target.value })}
                          className="studio-select w-full !h-8 !text-[12px]"
                        >
                          <option value="functional">functional 功能</option>
                          <option value="api">api 接口自动</option>
                          <option value="regression">regression 回归</option>
                          <option value="smoke">smoke 冒烟</option>
                          <option value="e2e">e2e 端到端</option>
                        </select>
                      </div>
                      <div>
                        <label className="block text-[11.5px] text-[var(--muted)] mb-1">
                          执行状态
                        </label>
                        <select
                          value={caseDraft.status}
                          onChange={(e) =>
                            setCaseDraft({
                              ...caseDraft,
                              status: e.target.value as TestCase["status"],
                            })
                          }
                          className="studio-select w-full !h-8 !text-[12px]"
                        >
                          <option value="untested">untested 未测试</option>
                          <option value="passed">passed 通过</option>
                          <option value="failed">failed 失败</option>
                          <option value="blocked">blocked 阻塞</option>
                        </select>
                      </div>
                    </div>

                    {/* Linked API Request Selector */}
                    <div className="p-3 rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)] space-y-1.5">
                      <label className="text-[12px] font-semibold flex items-center gap-1.5">
                        <Link2 className="w-3.5 h-3.5 text-[var(--accent)]" />
                        绑定自动化 API 接口（支持一键自动运行并回填执行状态）
                      </label>
                      <select
                        value={caseDraft.linkedApiRequestId ?? ""}
                        onChange={(e) =>
                          setCaseDraft({
                            ...caseDraft,
                            linkedApiRequestId: e.target.value || null,
                          })
                        }
                        className="studio-select w-full !h-8 !text-[12px]"
                      >
                        <option value="">不绑定自动化接口（仅手工执行）</option>
                        {apiRequests.map((r) => (
                          <option key={r.id} value={r.id}>
                            [{r.method}] {r.name} ({r.url})
                          </option>
                        ))}
                      </select>
                    </div>

                    <div className="grid grid-cols-1 lg:grid-cols-2 gap-3">
                      <div>
                        <label className="block text-[11.5px] text-[var(--muted)] mb-1">
                          前置条件
                        </label>
                        <textarea
                          rows={2}
                          value={caseDraft.precondition}
                          onChange={(e) =>
                            setCaseDraft({ ...caseDraft, precondition: e.target.value })
                          }
                          className="studio-textarea text-[12px]"
                        />
                      </div>
                      <div>
                        <label className="block text-[11.5px] text-[var(--muted)] mb-1">
                          预期结果
                        </label>
                        <textarea
                          rows={2}
                          value={caseDraft.expected}
                          onChange={(e) =>
                            setCaseDraft({ ...caseDraft, expected: e.target.value })
                          }
                          className="studio-textarea text-[12px]"
                        />
                      </div>
                    </div>

                    <div>
                      <label className="block text-[11.5px] text-[var(--muted)] mb-1">
                        操作步骤（每行一步）
                      </label>
                      <textarea
                        rows={3}
                        value={caseDraft.steps.join("\n")}
                        onChange={(e) =>
                          setCaseDraft({
                            ...caseDraft,
                            steps: e.target.value.split("\n"),
                          })
                        }
                        className="studio-textarea text-[12px] font-mono"
                      />
                    </div>
                  </div>

                  {caseReport && (
                    <AutomationReportCard
                      run={caseReport}
                      onCreateBug={handleCreateBugFromStep}
                    />
                  )}

                  <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] p-5">
                    <CommentsPanel
                      projectId={projectId}
                      entityType="test_case"
                      entityId={caseDraft.id}
                    />
                  </div>
                </>
              )}
            </div>
          </div>
        )}

        {/* Tab 3: Plans & Runs */}
        {tab === "runs" && (
          <div className="p-6 space-y-6">
            <div className="grid grid-cols-1 lg:grid-cols-4 gap-5">
              <div className="space-y-4">
                {/* Test Plans Card */}
                <div className="space-y-2">
                  <div className="text-[12px] font-semibold text-[var(--muted)]">
                    测试计划 TestPlans ({plans.length})
                  </div>
                  {plans.map((p) => (
                    <div
                      key={p.id}
                      className="p-3 rounded-xl border border-[var(--line)] bg-[var(--panel)] space-y-2"
                    >
                      <div className="flex items-center justify-between gap-2">
                        <span className="font-semibold text-[13px] truncate">{p.name}</span>
                        {canWrite && (
                          <button
                            type="button"
                            onClick={async () => {
                              const ok = await confirmDialog({
                                title: `删除测试计划「${p.name}」`,
                                description: "计划将被移入回收站，其关联测试用例不受影响。",
                                confirmLabel: "确认删除",
                                danger: true,
                              });
                              if (!ok) return;
                              await apiClient.deleteTestPlan(projectId, p.id);
                              await refreshAll();
                              notify(`已删除测试计划「${p.name}」`);
                            }}
                            className="text-rose-600 p-1 hover:bg-rose-500/10 rounded"
                          >
                            <Trash2 className="w-3.5 h-3.5" />
                          </button>
                        )}
                      </div>
                      <div className="text-[11.5px] text-[var(--muted)]">
                        包含 {p.testCaseIds.length} 条用例
                      </div>
                      <div className="flex gap-1.5">
                        <button
                          type="button"
                          disabled={runningAuto}
                          onClick={() =>
                            handleRunTarget("test_plan", p.id, undefined, (run) => setPlanReport(run))
                          }
                          className="studio-btn-primary !h-7 !px-2.5 !text-[11.5px] flex-1"
                        >
                          <Play className="w-3 h-3" />
                          自动执行计划
                        </button>
                      </div>
                    </div>
                  ))}
                </div>

                {/* Test Runs List */}
                <div className="space-y-2 pt-2 border-t border-[var(--line)]">
                  <div className="text-[12px] font-semibold text-[var(--muted)]">
                    执行批次 ({runs.length})
                  </div>
                  {runs.map((r) => (
                    <button
                      key={r.id}
                      type="button"
                      onClick={() => setSelectedRunId(r.id)}
                      className={`w-full text-left p-3.5 rounded-xl border transition ${
                        r.id === activeRunId
                          ? "border-[var(--accent)] bg-[var(--accent-soft)]"
                          : "border-[var(--line)] bg-[var(--panel)] hover:border-[var(--line-strong)]"
                      }`}
                    >
                      <div className="font-semibold text-[13px] truncate">{r.name}</div>
                      <div className="text-[11.5px] text-[var(--muted)] mt-1">
                        {r.environment} · {formatShortTime(r.createdAt)}
                      </div>
                    </button>
                  ))}
                </div>
              </div>

              <div className="lg:col-span-3 space-y-5">
                {planReport && (
                  <AutomationReportCard
                    run={planReport}
                    onCreateBug={handleCreateBugFromStep}
                  />
                )}

                <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] divide-y divide-[var(--line)] overflow-hidden">
                  {(runResultsData?.results ?? []).length === 0 ? (
                    <EmptyState
                      icon={<Play className="w-5 h-5" />}
                      title="尚无执行结果"
                      description="点击右上角「发起手工执行」或点击左侧计划的「自动执行计划」开始回归验证。"
                    />
                  ) : (
                    (runResultsData?.results ?? []).map((rr) => (
                      <div
                        key={rr.id}
                        className="px-4 py-3.5 flex items-center justify-between gap-3"
                      >
                        <div className="min-w-0">
                          <div className="font-semibold text-[13px]">
                            <span className="font-mono text-[var(--muted)] mr-2">
                              {rr.testCaseId}
                            </span>
                            {rr.testCaseTitle}
                          </div>
                          {rr.notes && (
                            <div className="text-[12px] text-[var(--muted)] mt-0.5">{rr.notes}</div>
                          )}
                        </div>
                        <div className="flex items-center gap-1.5 shrink-0">
                          {(
                            [
                              {
                                id: "passed",
                                label: "通过",
                                activeCls: "bg-emerald-600 text-white border-emerald-600",
                              },
                              {
                                id: "failed",
                                label: "失败",
                                activeCls: "bg-rose-600 text-white border-rose-600",
                              },
                              {
                                id: "blocked",
                                label: "阻塞",
                                activeCls: "bg-amber-600 text-white border-amber-600",
                              },
                            ] as const
                          ).map((st) => (
                            <button
                              key={st.id}
                              type="button"
                              onClick={async () => {
                                await apiClient.recordTestRunResult(projectId, activeRunId, {
                                  testCaseId: rr.testCaseId,
                                  status: st.id,
                                  notes: `执行标记: ${st.label}`,
                                });
                                await qc.invalidateQueries({
                                  queryKey: ["qa", projectId, "runResults", activeRunId],
                                });
                                await refreshAll();
                              }}
                              className={`px-2.5 py-1 rounded-lg border text-[12px] font-medium ${
                                rr.status === st.id
                                  ? st.activeCls
                                  : "border-[var(--line)] hover:bg-[var(--surface-subtle)]"
                              }`}
                            >
                              {st.label}
                            </button>
                          ))}
                          {rr.status === "failed" && (
                            <button
                              type="button"
                              onClick={async () => {
                                const now = new Date().toISOString();
                                const bug = await apiClient.upsertWorkItem(projectId, {
                                  id: `BUG-${Date.now().toString(36).toUpperCase()}`,
                                  projectId,
                                  epicId: activeEpic?.id,
                                  itemType: "bug",
                                  title: `[测试失败] ${rr.testCaseTitle}`,
                                  description: `来源于 TestRun ${activeRunId} 用例 ${rr.testCaseId}`,
                                  role: "fullstack",
                                  priority: "P0",
                                  severity: "critical",
                                  status: "active",
                                  assignee: "研发负责人",
                                  reporter: "QA",
                                  estimateHours: 2,
                                  labels: ["qa-run"],
                                  linkedBlockIds: [],
                                  linkedScreenIds: [],
                                  stale: false,
                                  checklist: [],
                                  reproSteps: rr.notes || "TestRun 验证不通过",
                                  version: 1,
                                  createdAt: now,
                                  updatedAt: now,
                                });
                                await refreshAll();
                                openDrawer({ type: "work_item", id: bug.workItem.id });
                              }}
                              className="px-2.5 py-1 rounded-lg bg-rose-500/12 text-rose-700 font-medium text-[12px]"
                            >
                              提 Bug
                            </button>
                          )}
                        </div>
                      </div>
                    ))
                  )}
                </div>
              </div>
            </div>
          </div>
        )}

        {/* Tab 4: Bugs */}
        {tab === "bugs" && (
          <div className="flex flex-col">
            <div className="px-6 py-3 border-b border-[var(--line)] bg-[var(--sidebar-bg)] flex flex-wrap items-center gap-2 text-[12px]">
              <div className="relative">
                <Search className="w-3.5 h-3.5 text-[var(--muted)] absolute left-2.5 top-2.5" />
                <input
                  value={bugSearch}
                  onChange={(e) => setBugSearch(e.target.value)}
                  placeholder="搜索缺陷编号、标题或负责人..."
                  className="studio-input !h-8 pl-8 w-56 !text-[12px]"
                />
              </div>
              <select
                value={bugSevFilter}
                onChange={(e) => setBugSevFilter(e.target.value)}
                className="studio-select !h-8 !text-[12px]"
              >
                <option value="all">全部严重程度</option>
                <option value="blocker">Blocker 阻断</option>
                <option value="critical">Critical 严重</option>
                <option value="major">Major 一般</option>
                <option value="minor">Minor 轻微</option>
              </select>
            </div>
            <div className="divide-y divide-[var(--line)]">
              {(() => {
                const q = bugSearch.trim().toLowerCase();
                const visibleBugs = bugs.filter((b) => {
                  if (bugSevFilter !== "all" && (b.severity || "major") !== bugSevFilter) {
                    return false;
                  }
                  if (
                    q &&
                    !b.id.toLowerCase().includes(q) &&
                    !b.title.toLowerCase().includes(q) &&
                    !b.assignee.toLowerCase().includes(q)
                  ) {
                    return false;
                  }
                  return true;
                });
                if (visibleBugs.length === 0) {
                  return (
                    <EmptyState
                      icon={<Bug className="w-5 h-5" />}
                      title={bugs.length === 0 ? "当前项目暂无缺陷" : "未找到匹配缺陷"}
                      description="画布批注、接口断言失败、CI 失败或手工测试均可一键转化为缺陷工单。"
                    />
                  );
                }
                return visibleBugs.map((b) => (
                  <div
                    key={b.id}
                    className="px-6 py-3.5 hover:bg-[var(--surface-subtle)]/60 flex items-center justify-between gap-4"
                  >
                    <button
                      type="button"
                      onClick={() => openDrawer({ type: "work_item", id: b.id })}
                      className="text-left min-w-0 flex-1"
                    >
                      <div className="flex items-center gap-2.5">
                        <span className="font-mono text-[11.5px] text-[var(--muted)]">{b.id}</span>
                        <PriorityBadge priority={b.severity || "major"} />
                        <StatusBadge status={b.status} context="bug" />
                        <span className="font-semibold text-[13.5px] truncate">{b.title}</span>
                      </div>
                    </button>
                    <select
                      disabled={!canWrite}
                      value={b.status}
                      onChange={async (e) => {
                        await apiClient.patchWorkItem(
                          projectId,
                          b.id,
                          { ...b, status: e.target.value },
                          b.version
                        );
                        await refreshAll();
                      }}
                      className="studio-select !h-8 !text-[12px] disabled:opacity-60"
                    >
                      <option value="active">待确认</option>
                      <option value="confirmed">修复中</option>
                      <option value="resolved">待回归</option>
                      <option value="closed">已关闭</option>
                    </select>
                  </div>
                ));
              })()}
            </div>
          </div>
        )}

        {/* Tab 5: Gate, CI Reports & Trash */}
        {tab === "gate" && (
          <div className="p-6 space-y-6">
            {gate && (
              <div className="grid grid-cols-2 lg:grid-cols-5 gap-4">
                <div className="p-4 rounded-xl border border-[var(--line)] bg-[var(--panel)]">
                  <div className="text-[12px] text-[var(--muted)]">PRD 批准完成率</div>
                  <div className="text-2xl font-bold mt-1 tabular-nums">{gate.prdApprovedRatio}%</div>
                </div>
                <div className="p-4 rounded-xl border border-[var(--line)] bg-[var(--panel)]">
                  <div className="text-[12px] text-[var(--muted)]">研发任务完成率</div>
                  <div className="text-2xl font-bold mt-1 tabular-nums">{gate.storyDoneRatio}%</div>
                </div>
                <div className="p-4 rounded-xl border border-[var(--line)] bg-[var(--panel)]">
                  <div className="text-[12px] text-[var(--muted)]">用例执行通过率</div>
                  <div className="text-2xl font-bold mt-1 tabular-nums">{gate.testPassRatio}%</div>
                </div>
                <div className="p-4 rounded-xl border border-[var(--line)] bg-[var(--panel)]">
                  <div className="text-[12px] text-[var(--muted)]">最新 CI 流水线</div>
                  <div
                    className={`text-2xl font-bold mt-1 tabular-nums ${
                      !latestCi
                        ? "text-[var(--muted)]"
                        : latestCi.status === "passed"
                          ? "text-emerald-600 dark:text-emerald-400"
                          : "text-rose-600 dark:text-rose-400"
                    }`}
                  >
                    {latestCi
                      ? `${latestCi.totalCount > 0 ? Math.round((latestCi.passedCount * 100) / latestCi.totalCount) : 100}%`
                      : "暂无"}
                  </div>
                  {latestCi && (
                    <div className="text-[11px] text-[var(--muted)] mt-0.5 truncate">
                      {latestCi.passedCount}/{latestCi.totalCount}
                      {latestCi.coveragePct !== null && latestCi.coveragePct !== undefined
                        ? ` · 覆盖率 ${latestCi.coveragePct}%`
                        : ""}
                    </div>
                  )}
                </div>
                <div className="p-4 rounded-xl border border-[var(--line)] bg-[var(--panel)]">
                  <div className="text-[12px] text-[var(--muted)]">阻断级缺陷</div>
                  <div
                    className={`text-2xl font-bold mt-1 tabular-nums ${
                      gate.openBlockerBugs === 0
                        ? "text-emerald-600 dark:text-emerald-400"
                        : "text-rose-600 dark:text-rose-400"
                    }`}
                  >
                    {gate.openBlockerBugs} {gate.openBlockerBugs === 0 ? "· 可放行" : "· 拦截"}
                  </div>
                </div>
              </div>
            )}

            {/* CI Test Reports Panel */}
            <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] overflow-hidden">
              <div className="px-4 py-3 border-b border-[var(--line)] bg-[var(--surface-subtle)] flex flex-wrap items-center justify-between gap-2">
                <span className="font-semibold text-[13px] flex items-center gap-2">
                  <Workflow className="w-4 h-4 text-[var(--accent)]" />
                  CI 单测 / E2E 报告回流 ({ciReports.length})
                </span>
                <button
                  type="button"
                  onClick={() => setCiModalOpen(true)}
                  className="studio-btn-secondary !h-7 !text-[11.5px]"
                >
                  <Plus className="w-3 h-3" />
                  导入 JUnit XML / 上报 CI 报告
                </button>
              </div>
              {ciReports.length === 0 ? (
                <div className="py-8 text-center text-[12px] text-[var(--muted)]">
                  尚未收到 CI 测试报告。可通过「项目设置 → 工程管道与 Webhook」配置 CI 自动上报，或点击右上角手动导入 JUnit XML。
                </div>
              ) : (
                <div className="divide-y divide-[var(--line)]">
                  {ciReports.slice(0, 6).map((cr) => (
                    <div key={cr.id} className="p-3.5 space-y-2 text-[12px]">
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div className="flex items-center gap-2 min-w-0">
                          <StatusBadge status={cr.status} />
                          <span className="font-semibold truncate">{cr.suiteName}</span>
                          {cr.branch && (
                            <span className="px-1.5 py-0.5 rounded bg-[var(--surface-subtle)] font-mono text-[11px] text-[var(--muted)]">
                              {cr.branch}
                            </span>
                          )}
                          {cr.commitSha && (
                            <code className="text-[11px] text-[var(--accent)]">
                              {cr.commitSha.slice(0, 7)}
                            </code>
                          )}
                        </div>
                        <div className="flex items-center gap-3 font-mono text-[11.5px] text-[var(--muted)]">
                          <span>
                            {cr.passedCount}/{cr.totalCount} 通过
                          </span>
                          {cr.coveragePct !== null && cr.coveragePct !== undefined && (
                            <span>覆盖率 {cr.coveragePct}%</span>
                          )}
                          <span>{cr.durationMs}ms</span>
                          <span>{formatShortTime(cr.createdAt)}</span>
                        </div>
                      </div>
                      {cr.failedTests.length > 0 && (
                        <div className="space-y-1 pl-2 border-l-2 border-rose-500/40">
                          {cr.failedTests.slice(0, 5).map((ft, idx) => (
                            <div
                              key={idx}
                              className="flex items-center justify-between gap-2 text-[11.5px]"
                            >
                              <div className="min-w-0">
                                <span className="font-mono text-rose-700 dark:text-rose-300 font-medium">
                                  {ft.name}
                                </span>
                                {ft.message && (
                                  <span className="text-[var(--muted)] ml-2 truncate">
                                    {ft.message.slice(0, 90)}
                                  </span>
                                )}
                              </div>
                              <button
                                type="button"
                                onClick={async () => {
                                  const now = new Date().toISOString();
                                  const created = await apiClient.upsertWorkItem(projectId, {
                                    id: `BUG-CI-${Date.now().toString(36).toUpperCase().slice(-5)}`,
                                    projectId,
                                    epicId: activeEpic?.id,
                                    itemType: "bug",
                                    title: `[CI 失败] ${ft.name}`,
                                    description: `CI 套件：${cr.suiteName}\n分支：${cr.branch || "unknown"} ${cr.commitSha}\n\n失败详情：\n${ft.message}`,
                                    role: "backend",
                                    priority: "P0",
                                    severity: "critical",
                                    status: "active",
                                    assignee: "待认领",
                                    reporter: "CI 流水线",
                                    estimateHours: 2,
                                    labels: ["ci-failure"],
                                    linkedBlockIds: [],
                                    linkedScreenIds: [],
                                    stale: false,
                                    checklist: [`修复失败用例 ${ft.name} 并重跑 CI`],
                                    reproSteps: ft.message,
                                    version: 1,
                                    createdAt: now,
                                    updatedAt: now,
                                  });
                                  await refreshAll();
                                  openDrawer({ type: "work_item", id: created.workItem.id });
                                  notify(`已为 CI 失败用例创建缺陷 ${created.workItem.id}`);
                                }}
                                className="px-2 py-0.5 rounded bg-rose-500/12 text-rose-700 dark:text-rose-300 font-medium shrink-0"
                              >
                                转 Bug
                              </button>
                            </div>
                          ))}
                        </div>
                      )}
                    </div>
                  ))}
                </div>
              )}
            </div>

            {/* Release Gate & Release Record Creation */}
            {activeEpic && gate && (
              <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] overflow-hidden">
                <div className="px-4 py-3 border-b border-[var(--line)] bg-[var(--surface-subtle)] flex items-center justify-between gap-2">
                  <span className="font-semibold text-[13px] flex items-center gap-2">
                    <ShieldCheck className="w-4 h-4 text-[var(--accent)]" />
                    发布门禁签发与提测单 ({activeEpic.releases.length})
                  </span>
                  <span className="text-[11.5px] text-[var(--muted)]">
                    当前迭代：{activeEpic.name}
                  </span>
                </div>
                <div className="p-4 grid grid-cols-1 lg:grid-cols-12 gap-5">
                  <form
                    className="lg:col-span-5 space-y-3"
                    onSubmit={async (e) => {
                      e.preventDefault();
                      setRelError(null);
                      setRelSubmitting(true);
                      try {
                        await apiClient.createRelease(projectId, activeEpic.id, {
                          version: relVersion.trim() || "v1.0.0",
                          title: relTitle.trim() || `${activeEpic.name} 发布单`,
                          status: relStatus,
                          notes: relNotes.trim(),
                          triggerDeploy: relTriggerDeploy,
                          forceOverride: relForceOverride,
                          overrideReason: relOverrideReason.trim(),
                        });
                        setRelTitle("");
                        setRelNotes("");
                        setRelTriggerDeploy(false);
                        setRelForceOverride(false);
                        setRelOverrideReason("");
                        await refreshAll();
                        notify(`发布单 ${relVersion.trim()} 已创建 (${relStatus})`);
                      } catch (err) {
                        setRelError(err instanceof Error ? err.message : String(err));
                      } finally {
                        setRelSubmitting(false);
                      }
                    }}
                  >
                    <div className="grid grid-cols-2 gap-2.5">
                      <div>
                        <label className="block text-[11.5px] text-[var(--muted)] mb-1">版本号 *</label>
                        <input
                          required
                          value={relVersion}
                          onChange={(e) => setRelVersion(e.target.value)}
                          placeholder="v1.0.0"
                          className="studio-input w-full !h-8 font-mono !text-[12px]"
                        />
                      </div>
                      <div>
                        <label className="block text-[11.5px] text-[var(--muted)] mb-1">发布状态</label>
                        <select
                          value={relStatus}
                          onChange={(e) => {
                            setRelStatus(e.target.value as "testing" | "staging" | "released");
                            setRelError(null);
                          }}
                          className="studio-select w-full !h-8 !text-[12px]"
                        >
                          <option value="testing">提测中 (testing)</option>
                          <option value="staging">预发布 (staging)</option>
                          <option value="released">正式放行 (released)</option>
                        </select>
                      </div>
                    </div>
                    <div>
                      <label className="block text-[11.5px] text-[var(--muted)] mb-1">发布标题 *</label>
                      <input
                        required
                        value={relTitle}
                        onChange={(e) => setRelTitle(e.target.value)}
                        placeholder="例如：支付闭环全量灰度放行"
                        className="studio-input w-full !h-8 !text-[12px]"
                      />
                    </div>
                    <div>
                      <div className="flex items-center justify-between mb-1">
                        <label className="text-[11.5px] text-[var(--muted)]">变更日志 / 回滚预案</label>
                        <button
                          type="button"
                          onClick={async () => {
                            try {
                              const res = await apiClient.generateChangelog(
                                projectId,
                                activeEpic.id,
                                relVersion.trim() || "v1.0.0"
                              );
                              setRelNotes(res.markdown);
                              notify("已自动生成本迭代 Changelog");
                            } catch (err) {
                              notify(err instanceof Error ? err.message : "生成失败", "error");
                            }
                          }}
                          className="text-[11px] text-[var(--accent)] hover:underline inline-flex items-center gap-1"
                        >
                          <Sparkles className="w-3 h-3" />
                          自动生成 Changelog
                        </button>
                      </div>
                      <textarea
                        rows={4}
                        value={relNotes}
                        onChange={(e) => setRelNotes(e.target.value)}
                        placeholder="核心改动、灰度比例与监控观察项..."
                        className="studio-textarea !text-[12px] font-mono"
                      />
                    </div>

                    {relStatus === "released" && workspace?.project.deployWebhookUrl && (
                      <label className="flex items-center gap-2 text-[12px] cursor-pointer">
                        <input
                          type="checkbox"
                          checked={relTriggerDeploy}
                          onChange={(e) => setRelTriggerDeploy(e.target.checked)}
                          className="accent-[var(--accent)]"
                        />
                        <span>放行后自动触发部署 Webhook</span>
                      </label>
                    )}

                    {relStatus === "released" && gate.openBlockerBugs > 0 && (
                      <div className="p-3 rounded-lg border border-rose-500/35 bg-rose-500/10 space-y-2 text-[12px]">
                        <div className="font-semibold text-rose-700 dark:text-rose-300">
                          门禁拦截警告：存在 {gate.openBlockerBugs} 个未关闭阻断级（blocker/critical）缺陷
                        </div>
                        {canAdmin && (
                          <label className="flex items-center gap-2 cursor-pointer text-[var(--text)]">
                            <input
                              type="checkbox"
                              checked={relForceOverride}
                              onChange={(e) => setRelForceOverride(e.target.checked)}
                              className="accent-rose-600"
                            />
                            <span>管理员强制越过门禁放行（将写入审计日志）</span>
                          </label>
                        )}
                        {canAdmin && relForceOverride && (
                          <input
                            required
                            value={relOverrideReason}
                            onChange={(e) => setRelOverrideReason(e.target.value)}
                            placeholder="必填：填写特批放行原因与应急方案..."
                            className="studio-input w-full !h-8 !text-[12px]"
                          />
                        )}
                      </div>
                    )}

                    {relError && (
                      <div className="p-2.5 rounded-lg border border-rose-500/40 bg-rose-500/10 text-rose-700 dark:text-rose-300 text-[12px]">
                        {relError}
                      </div>
                    )}

                    {canWrite && (
                      <button
                        type="submit"
                        disabled={relSubmitting}
                        className="studio-btn-primary w-full"
                      >
                        <CheckCircle2 className="w-3.5 h-3.5" />
                        {relSubmitting
                          ? "校验门禁并创建..."
                          : relStatus === "released"
                          ? "校验门禁并正式放行"
                          : "创建提测 / 预发布单"}
                      </button>
                    )}
                  </form>

                  <div className="lg:col-span-7 space-y-2">
                    <div className="text-[12px] font-semibold text-[var(--muted)]">历史发布单记录</div>
                    {activeEpic.releases.length === 0 ? (
                      <div className="py-10 text-center text-[12px] text-[var(--muted)] rounded-xl border border-dashed border-[var(--line)]">
                        当前迭代尚无发布记录，可在左侧签发提测单或正式发布单。
                      </div>
                    ) : (
                      <div className="divide-y divide-[var(--line)] rounded-xl border border-[var(--line)] overflow-hidden">
                        {activeEpic.releases.map((rel) => (
                          <div key={rel.id} className="p-3 space-y-1 text-[12px]">
                            <div className="flex items-center justify-between gap-2">
                              <div className="flex items-center gap-2 min-w-0">
                                <span className="font-mono font-bold text-[var(--accent)]">
                                  {rel.version}
                                </span>
                                <StatusBadge status={rel.status} />
                                <span className="font-semibold truncate">{rel.title}</span>
                              </div>
                              <span className="text-[11px] text-[var(--muted)] shrink-0">
                                {formatShortTime(rel.createdAt)}
                              </span>
                            </div>
                            {rel.notes && (
                              <div className="text-[var(--muted)] whitespace-pre-wrap">{rel.notes}</div>
                            )}
                            <div className="text-[11px] font-mono text-[var(--muted)] flex flex-wrap gap-3 pt-0.5">
                              <span>PRD {rel.gateMetrics.prdApprovedRatio}%</span>
                              <span>Story {rel.gateMetrics.storyDoneRatio}%</span>
                              <span>QA {rel.gateMetrics.testPassRatio}%</span>
                              {rel.gateMetrics.latestCiPassRatio !== null &&
                                rel.gateMetrics.latestCiPassRatio !== undefined && (
                                  <span>CI {rel.gateMetrics.latestCiPassRatio}%</span>
                                )}
                              <span>Blocker {rel.gateMetrics.openBlockerBugs}</span>
                              {rel.deployStatus && (
                                <span className="text-[var(--accent)]">
                                  部署: {rel.deployStatus}
                                </span>
                              )}
                            </div>
                          </div>
                        ))}
                      </div>
                    )}
                  </div>
                </div>
              </div>
            )}

            <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] overflow-hidden">
              <div className="px-4 py-3 border-b border-[var(--line)] bg-[var(--surface-subtle)] font-semibold flex items-center gap-2">
                <Trash2 className="w-4 h-4 text-[var(--muted)]" />
                软删回收站 ({trash.length})
              </div>
              {trash.length === 0 ? (
                <div className="py-10 text-center text-[var(--muted)]">回收站为空</div>
              ) : (
                <div className="divide-y divide-[var(--line)]">
                  {trash.map((item) => (
                    <div
                      key={`${item.entityType}:${item.entityId}`}
                      className="px-4 py-3 flex items-center justify-between gap-3"
                    >
                      <div>
                        <span className="px-2 py-0.5 rounded bg-[var(--surface-subtle)] border border-[var(--line)] text-[11px] mr-2">
                          {entityTypeLabel(item.entityType)}
                        </span>
                        <span className="font-medium">{item.title || item.entityId}</span>
                        <span className="ml-2 text-[11.5px] text-[var(--muted)]">
                          删除于 {formatShortTime(item.deletedAt)}
                        </span>
                      </div>
                      {canWrite && (
                        <button
                          type="button"
                          onClick={async () => {
                            await apiClient.restoreTrash(projectId, item.entityType, item.entityId);
                            await qc.invalidateQueries({ queryKey: ["trash", projectId] });
                            await refreshAll();
                            notify(`已从回收站恢复 ${item.title}`);
                          }}
                          className="studio-btn-secondary !h-7 text-[var(--accent)]"
                        >
                          <RotateCcw className="w-3 h-3" />
                          恢复数据
                        </button>
                      )}
                    </div>
                  ))}
                </div>
              )}
            </div>

            <div className="p-4 rounded-xl border border-emerald-500/25 bg-emerald-500/5 flex items-center gap-3">
              <CheckCircle2 className="w-5 h-5 text-emerald-600 dark:text-emerald-400 shrink-0" />
              <div className="text-[12.5px] text-[var(--muted)]">
                四维发布质量门禁基于实时数据统计；存在未关闭阻断级缺陷时，正式放行将自动拦截并记录管理员特批审计日志。
              </div>
            </div>
          </div>
        )}
      </div>

      {/* Modals */}
      <ModalShell
        open={scenarioModalOpen}
        onClose={() => setScenarioModalOpen(false)}
        title="新建自动化测试场景"
      >
        <form
          onSubmit={async (e) => {
            e.preventDefault();
            if (!newScnName.trim()) return;
            const now = new Date().toISOString();
            const initialSteps: TestScenarioStep[] = importColId
              ? apiRequests
                  .filter((r) => r.collectionId === importColId)
                  .map((r, i) => ({
                    id: `st-${Date.now().toString(36)}-${i}`,
                    apiRequestId: r.id,
                    name: `${i + 1}. ${r.name}`,
                    enabled: true,
                  }))
              : [];
            const res = await apiClient.upsertTestScenario(projectId, {
              id: `SCN-${Date.now().toString(36).toUpperCase()}`,
              projectId,
              name: newScnName.trim(),
              description: newScnDesc.trim(),
              environmentId: envs[0]?.id ?? null,
              steps: initialSteps,
              createdAt: now,
              updatedAt: now,
            });
            setSelectedScenarioId(res.scenario.id);
            setScenarioDraft(res.scenario);
            setScenarioModalOpen(false);
            await refreshAll();
            notify(`已创建自动化场景「${res.scenario.name}」`);
          }}
          className="space-y-3.5"
        >
          <div>
            <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">
              场景名称 *
            </label>
            <input
              autoFocus
              required
              value={newScnName}
              onChange={(e) => setNewScnName(e.target.value)}
              placeholder="例如：下单 -> 支付 -> 对账闭环测试"
              className="studio-input w-full"
            />
          </div>
          <div>
            <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">
              从 API 集合一键导入初始步骤（可选）
            </label>
            <select
              value={importColId}
              onChange={(e) => setImportColId(e.target.value)}
              className="studio-select w-full"
            >
              <option value="">创建空白场景（手动添加步骤）</option>
              {apiColls.map((c) => (
                <option key={c.id} value={c.id}>
                  导入目录「{c.name}」下全部接口 (
                  {apiRequests.filter((r) => r.collectionId === c.id).length} 条)
                </option>
              ))}
            </select>
          </div>
          <div>
            <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">
              场景描述
            </label>
            <textarea
              rows={2}
              value={newScnDesc}
              onChange={(e) => setNewScnDesc(e.target.value)}
              className="studio-textarea"
            />
          </div>
          <div className="flex justify-end gap-2">
            <button
              type="button"
              onClick={() => setScenarioModalOpen(false)}
              className="studio-btn-secondary"
            >
              取消
            </button>
            <button type="submit" className="studio-btn-primary">
              创建场景
            </button>
          </div>
        </form>
      </ModalShell>

      <ModalShell
        open={suiteModal}
        onClose={() => setSuiteModal(false)}
        title={editingSuite ? "编辑测试集合" : suiteParentId ? "新建子集合" : "新建测试集合"}
        maxWidth="max-w-sm"
      >
        <form
          onSubmit={async (e) => {
            e.preventDefault();
            if (!suiteName.trim()) return;
            const now = new Date().toISOString();
            await apiClient.upsertTestSuite(projectId, {
              id: editingSuite?.id || `TS-${Date.now().toString(36).toUpperCase()}`,
              projectId,
              parentId: suiteParentId,
              name: suiteName.trim(),
              description: editingSuite?.description || "",
              createdAt: editingSuite?.createdAt ?? now,
              updatedAt: now,
            });
            setSuiteName("");
            setSuiteModal(false);
            await refreshAll();
          }}
          className="space-y-3"
        >
          <input
            autoFocus
            required
            value={suiteName}
            onChange={(e) => setSuiteName(e.target.value)}
            placeholder="集合名称 (如 订单支付核心链路)..."
            className="studio-input w-full"
          />
          <div className="flex justify-end gap-2">
            <button
              type="button"
              onClick={() => setSuiteModal(false)}
              className="studio-btn-secondary"
            >
              取消
            </button>
            <button type="submit" className="studio-btn-primary">
              保存集合
            </button>
          </div>
        </form>
      </ModalShell>

      <ModalShell open={caseModal} onClose={() => setCaseModal(false)} title="新增测试用例">
        <form
          onSubmit={async (e) => {
            e.preventDefault();
            if (!tcTitle.trim()) return;
            const res = await apiClient.upsertTestCase(projectId, {
              id: `TC-${Date.now().toString(36).toUpperCase()}`,
              projectId,
              epicId: activeEpic?.id ?? "",
              suiteId: selectedSuiteId || null,
              title: tcTitle.trim(),
              priority: "P0",
              caseType: tcLinkedApiId ? "api" : "functional",
              reviewStatus: "approved",
              linkedApiRequestId: tcLinkedApiId || null,
              precondition: "系统正常运行",
              steps: ["执行核心业务流"],
              expected: tcExpected.trim() || "接口与界面状态均符合预期",
              status: "untested",
              version: 1,
            });
            setSelectedCaseId(res.testCase.id);
            setCaseDraft(res.testCase);
            setCaseModal(false);
            await refreshAll();
          }}
          className="space-y-3.5"
        >
          <div>
            <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">
              用例标题 *
            </label>
            <input
              autoFocus
              required
              value={tcTitle}
              onChange={(e) => setTcTitle(e.target.value)}
              placeholder="例如：验证优惠券满减接口返回金额准确性"
              className="studio-input w-full"
            />
          </div>
          <div>
            <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">
              关联自动化 API 接口（可选）
            </label>
            <select
              value={tcLinkedApiId}
              onChange={(e) => setTcLinkedApiId(e.target.value)}
              className="studio-select w-full"
            >
              <option value="">不绑定接口（仅手工测试）</option>
              {apiRequests.map((r) => (
                <option key={r.id} value={r.id}>
                  [{r.method}] {r.name} ({r.url})
                </option>
              ))}
            </select>
          </div>
          <div>
            <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">
              预期结果
            </label>
            <textarea
              rows={3}
              value={tcExpected}
              onChange={(e) => setTcExpected(e.target.value)}
              placeholder="接口返回 200 且订单总额扣减正确..."
              className="studio-textarea"
            />
          </div>
          <div className="flex justify-end gap-2">
            <button
              type="button"
              onClick={() => setCaseModal(false)}
              className="studio-btn-secondary"
            >
              取消
            </button>
            <button type="submit" className="studio-btn-primary">
              创建用例
            </button>
          </div>
        </form>
      </ModalShell>

      <ModalShell open={planModal} onClose={() => setPlanModal(false)} title="新建测试计划" maxWidth="max-w-sm">
        <form
          onSubmit={async (e) => {
            e.preventDefault();
            if (!planName.trim()) return;
            const now = new Date().toISOString();
            const res = await apiClient.upsertTestPlan(projectId, {
              id: `TP-${Date.now().toString(36).toUpperCase()}`,
              projectId,
              name: planName.trim(),
              description: "回归测试计划",
              testCaseIds:
                selectedPlanIds.length > 0 ? selectedPlanIds : allCases.map((c) => c.id),
              createdAt: now,
              updatedAt: now,
            });
            setPlanName("");
            setRunPlanId(res.plan.id);
            setPlanModal(false);
            await refreshAll();
            notify(`已创建测试计划 ${res.plan.name}`);
          }}
          className="space-y-3"
        >
          <input
            autoFocus
            required
            value={planName}
            onChange={(e) => setPlanName(e.target.value)}
            placeholder="测试计划名称 (如 v2.0 回归测试)..."
            className="studio-input w-full"
          />
          <div className="flex justify-end gap-2">
            <button
              type="button"
              onClick={() => setPlanModal(false)}
              className="studio-btn-secondary"
            >
              取消
            </button>
            <button type="submit" className="studio-btn-primary">
              创建计划
            </button>
          </div>
        </form>
      </ModalShell>

      <ModalShell
        open={ciModalOpen}
        onClose={() => setCiModalOpen(false)}
        title="导入 JUnit XML / 上报 CI 测试报告"
        maxWidth="max-w-xl"
      >
        <form
          onSubmit={async (e) => {
            e.preventDefault();
            if (!ciJunitXml.trim()) return;
            try {
              const res = await apiClient.ingestCiReport(projectId, {
                epicId: activeEpic?.id,
                suiteName: ciSuiteName.trim() || "CI Suite",
                branch: ciBranch.trim() || "main",
                coveragePct: ciCoverage.trim() ? Number(ciCoverage) : null,
                junitXml: ciJunitXml.trim(),
              });
              setCiJunitXml("");
              setCiModalOpen(false);
              await refreshAll();
              notify(
                `CI 报告已入库：${res.report.passedCount}/${res.report.totalCount} 通过 (${res.report.status})`
              );
            } catch (err) {
              notify(err instanceof Error ? err.message : "CI 上报失败", "error");
            }
          }}
          className="space-y-3"
        >
          <div className="grid grid-cols-3 gap-2.5">
            <div>
              <label className="block text-[11.5px] text-[var(--muted)] mb-1">测试套件名</label>
              <input
                value={ciSuiteName}
                onChange={(e) => setCiSuiteName(e.target.value)}
                className="studio-input w-full !h-8 !text-[12px]"
              />
            </div>
            <div>
              <label className="block text-[11.5px] text-[var(--muted)] mb-1">分支</label>
              <input
                value={ciBranch}
                onChange={(e) => setCiBranch(e.target.value)}
                className="studio-input w-full !h-8 font-mono !text-[12px]"
              />
            </div>
            <div>
              <label className="block text-[11.5px] text-[var(--muted)] mb-1">覆盖率 %（可选）</label>
              <input
                type="number"
                step="0.1"
                value={ciCoverage}
                onChange={(e) => setCiCoverage(e.target.value)}
                placeholder="86.5"
                className="studio-input w-full !h-8 font-mono !text-[12px]"
              />
            </div>
          </div>
          <div>
            <label className="block text-[11.5px] text-[var(--muted)] mb-1">
              粘贴标准 JUnit XML（Vitest / Jest / Pytest / Cargo / Go test 均可导出）*
            </label>
            <textarea
              required
              rows={8}
              value={ciJunitXml}
              onChange={(e) => setCiJunitXml(e.target.value)}
              placeholder='<testsuite name="unit" tests="2" failures="0"><testcase classname="order" name="pays" time="0.12"/></testsuite>'
              className="studio-textarea font-mono text-[11.5px]"
            />
          </div>
          <div className="flex justify-end gap-2">
            <button
              type="button"
              onClick={() => setCiModalOpen(false)}
              className="studio-btn-secondary"
            >
              取消
            </button>
            <button type="submit" className="studio-btn-primary">
              解析并入库
            </button>
          </div>
        </form>
      </ModalShell>

      <ModalShell open={quickBugOpen} onClose={() => setQuickBugOpen(false)} title="快速提交缺陷工单 (Bug)">
        <form
          onSubmit={async (e) => {
            e.preventDefault();
            if (!quickBugTitle.trim()) return;
            const now = new Date().toISOString();
            const res = await apiClient.upsertWorkItem(projectId, {
              id: `BUG-${Date.now().toString(36).toUpperCase()}`,
              projectId,
              epicId: activeEpic?.id,
              itemType: "bug",
              title: quickBugTitle.trim(),
              description: quickBugSteps.trim(),
              role: "fullstack",
              priority: quickBugSev === "blocker" || quickBugSev === "critical" ? "P0" : "P1",
              severity: quickBugSev,
              status: "active",
              assignee: "待认领",
              reporter: "QA 提单",
              estimateHours: 2,
              labels: ["qa-bug"],
              linkedBlockIds: [],
              linkedScreenIds: [],
              stale: false,
              checklist: [],
              reproSteps: quickBugSteps.trim(),
              version: 1,
              createdAt: now,
              updatedAt: now,
            });
            setQuickBugOpen(false);
            await refreshAll();
            openDrawer({ type: "work_item", id: res.workItem.id });
            notify(`已提交缺陷 ${res.workItem.id}`);
          }}
          className="space-y-3"
        >
          <div>
            <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">缺陷标题 *</label>
            <input
              autoFocus
              required
              value={quickBugTitle}
              onChange={(e) => setQuickBugTitle(e.target.value)}
              placeholder="简明描述故障现象与发生页面..."
              className="studio-input w-full"
            />
          </div>
          <div>
            <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">严重程度</label>
            <select
              value={quickBugSev}
              onChange={(e) => setQuickBugSev(e.target.value as typeof quickBugSev)}
              className="studio-select w-full"
            >
              <option value="blocker">Blocker（阻断发布）</option>
              <option value="critical">Critical（严重阻断）</option>
              <option value="major">Major（一般功能缺陷）</option>
              <option value="minor">Minor（轻微样式/文案）</option>
            </select>
          </div>
          <div>
            <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">复现步骤与预期</label>
            <textarea
              rows={4}
              value={quickBugSteps}
              onChange={(e) => setQuickBugSteps(e.target.value)}
              placeholder="1. 前置条件&#10;2. 操作步骤&#10;3. 预期 vs 实际结果"
              className="studio-textarea"
            />
          </div>
          <div className="flex justify-end gap-2">
            <button type="button" onClick={() => setQuickBugOpen(false)} className="studio-btn-secondary">
              取消
            </button>
            <button type="submit" className="studio-btn-primary">
              提交缺陷
            </button>
          </div>
        </form>
      </ModalShell>

      <ModalShell open={runModal} onClose={() => setRunModal(false)} title="发起手工测试执行" maxWidth="max-w-md">
        <form
          onSubmit={async (e) => {
            e.preventDefault();
            if (!runName.trim()) return;
            const res = await apiClient.createTestRun(projectId, {
              epicId: activeEpic?.id,
              testPlanId: runPlanId || plans[0]?.id,
              name: runName.trim(),
              environment: envs[0]?.name || "Staging / Local",
            });
            setRunName("");
            setSelectedRunId(res.run.id);
            setRunModal(false);
            await refreshAll();
          }}
          className="space-y-3.5"
        >
          <div>
            <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">
              关联计划
            </label>
            <select
              value={runPlanId || plans[0]?.id || ""}
              onChange={(e) => setRunPlanId(e.target.value)}
              className="studio-select w-full"
            >
              <option value="">全部用例</option>
              {plans.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.name}
                </option>
              ))}
            </select>
          </div>
          <div>
            <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">
              执行批次名称 *
            </label>
            <input
              autoFocus
              required
              value={runName}
              onChange={(e) => setRunName(e.target.value)}
              placeholder="例如：Run #1 验收回归"
              className="studio-input w-full"
            />
          </div>
          <div className="flex justify-end gap-2">
            <button
              type="button"
              onClick={() => setRunModal(false)}
              className="studio-btn-secondary"
            >
              取消
            </button>
            <button type="submit" className="studio-btn-primary">
              立即发起
            </button>
          </div>
        </form>
      </ModalShell>
    </div>
  );
}
