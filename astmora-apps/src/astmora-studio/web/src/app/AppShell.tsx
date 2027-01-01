import type { ReactNode } from "react";
import { useEffect, useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Activity,
  Bell,
  Boxes,
  CalendarRange,
  CheckCheck,
  CheckCircle2,
  Code2,
  Database,
  Download,
  FolderKanban,
  Inbox,
  KanbanSquare,
  Laptop,
  Layers,
  MapPin,
  PanelLeft,
  PanelLeftClose,
  Plus,
  Search,
  Settings,
  ShieldCheck,
  SlidersHorizontal,
  Terminal,
  Undo2,
  Users,
  X,
} from "lucide-react";
import { EngineeringStageBar } from "@/components/EngineeringStageBar";
import { apiClient } from "@/lib/apiClient";
import { publishStudioContext } from "@/lib/astmoraHostBridge";
import { formatShortTime } from "@/lib/studioHelpers";
import { notifyToast } from "@/stores/feedbackStore";
import { useWorkbenchStore } from "@/stores/workbenchStore";
import type { Notification, WorkbenchSection } from "@/types";
import { DetailDrawer } from "./DetailDrawer";

interface AppShellProps {
  sseConnected: boolean;
  children: ReactNode;
}

const SECTION_LABELS: Record<WorkbenchSection, string> = {
  hub: "项目总览",
  "my-work": "我的待办",
  "work-items": "工作项",
  cycles: "迭代周期",
  modules: "功能模块",
  intake: "需求收件箱",
  prd: "文档阅读流",
  canvas: "无限画布 · 文档",
  "api-specs": "接口管理与调试",
  qa: "测试与质量",
};

export function AppShell({ sseConnected, children }: AppShellProps) {
  const qc = useQueryClient();
  const {
    embedMode,
    navigatorOpen,
    toggleNavigator,
    widgetsTab,
    toggleWidgetsTab,
    setCommandPaletteOpen,
    setLocalDataModalOpen,
    setTeamModalOpen,
    setMcpModalOpen,
    setNewProjectOpen,
    openProjectSettings,
    projectFeatures,
    syncProjectFeatures,
    setPermissions,
    activeSection,
    setActiveSection,
    selectedProjectId,
    setSelectedProjectId,
    selectedEpicId,
    setSelectedEpicId,
    openDrawer,
  } = useWorkbenchStore();

  const [newEpicName, setNewEpicName] = useState("");
  const [addingEpic, setAddingEpic] = useState(false);
  const [notifPopoverOpen, setNotifPopoverOpen] = useState(false);
  const [forceFullSidebar, setForceFullSidebar] = useState(false);
  const notifRef = useRef<HTMLDivElement>(null);

  const { data: authMeData } = useQuery({
    queryKey: ["authMe"],
    queryFn: () => apiClient.me(),
  });

  const { data: membersData } = useQuery({
    queryKey: ["members"],
    queryFn: () => apiClient.listMembers(),
  });

  const { data: projectsData } = useQuery({
    queryKey: ["projects"],
    queryFn: () => apiClient.listProjects(),
  });

  const { data: workspace } = useQuery({
    queryKey: ["workspace", selectedProjectId],
    queryFn: () => apiClient.getWorkspace(selectedProjectId),
    enabled: Boolean(selectedProjectId),
  });

  const { data: notifData } = useQuery({
    queryKey: ["notifications"],
    queryFn: () => apiClient.listNotifications(),
  });

  const { data: activityData } = useQuery({
    queryKey: ["activity", selectedProjectId],
    queryFn: () => apiClient.listActivity(selectedProjectId, 40),
    enabled: Boolean(selectedProjectId && widgetsTab === "activity"),
  });

  const { data: cyclesNavData } = useQuery({
    queryKey: ["cycles", selectedProjectId],
    queryFn: () => apiClient.listCycles(selectedProjectId),
    enabled: Boolean(selectedProjectId),
  });

  const { data: modulesNavData } = useQuery({
    queryKey: ["modules", selectedProjectId],
    queryFn: () => apiClient.listModules(selectedProjectId),
    enabled: Boolean(selectedProjectId),
  });

  const { data: stageWorkItemsData } = useQuery({
    queryKey: ["workItems", selectedProjectId],
    queryFn: () => apiClient.listWorkItems(selectedProjectId),
    enabled: Boolean(selectedProjectId),
  });

  const projects = projectsData?.projects ?? [];
  const activeProject = projects.find((p) => p.id === selectedProjectId) ?? projects[0];
  const epics = workspace?.epics ?? [];
  const activeEpic =
    epics.find((e) => e.id === (selectedEpicId || workspace?.project.activeEpicId)) ?? epics[0];
  const unreadCount = (notifData?.notifications ?? []).filter((n) => !n.readAt).length;
  const currentActor = authMeData?.actor;
  const ssoAuthenticated = Boolean(authMeData?.ssoAuthenticated ?? currentActor?.ssoAuthenticated);
  const canWrite = authMeData?.canWrite ?? currentActor?.canWrite ?? true;
  const canAdmin = authMeData?.canAdmin ?? currentActor?.canAdmin ?? true;
  const memberCount = membersData?.members?.length ?? 0;

  useEffect(() => {
    setPermissions(Boolean(canWrite), Boolean(canAdmin));
  }, [canWrite, canAdmin, setPermissions]);

  useEffect(() => {
    if (workspace?.project?.id && workspace.project.featureFlags) {
      syncProjectFeatures(workspace.project.id, workspace.project.featureFlags);
    }
  }, [workspace?.project?.id, workspace?.project?.featureFlags, syncProjectFeatures]);

  useEffect(() => {
    const details: Record<string, string> = {
      当前视图: SECTION_LABELS[activeSection],
    };
    if (activeProject) {
      details["当前项目"] = `${activeProject.name} (${activeProject.id})`;
    }
    if (activeEpic) {
      details["当前迭代"] = `${activeEpic.name} (${activeEpic.id})`;
    }
    publishStudioContext({
      subtitle: activeProject
        ? `${activeProject.name} · ${SECTION_LABELS[activeSection]}`
        : `项目管理 Studio · ${SECTION_LABELS[activeSection]}`,
      details,
    });
  }, [activeSection, activeProject, activeEpic]);

  useEffect(() => {
    if (!notifPopoverOpen) return;
    const onDown = (e: MouseEvent) => {
      if (notifRef.current && !notifRef.current.contains(e.target as Node)) {
        setNotifPopoverOpen(false);
      }
    };
    window.addEventListener("mousedown", onDown);
    return () => window.removeEventListener("mousedown", onDown);
  }, [notifPopoverOpen]);

  const notifications = notifData?.notifications ?? [];
  const handleNotificationJump = (n: Notification) => {
    setNotifPopoverOpen(false);
    if (!n.readAt) {
      void apiClient.markNotificationsRead(n.id).then(() => {
        void qc.invalidateQueries({ queryKey: ["notifications"] });
        void qc.invalidateQueries({ queryKey: ["myWork"] });
      });
    }
    if (n.projectId) setSelectedProjectId(n.projectId);
    const et = n.entityType || "";
    const eid = n.entityId || "";
    if (et === "work_item" && eid) {
      setActiveSection("work-items");
      openDrawer({ type: "work_item", id: eid });
    } else if (et === "prd_block" && eid) {
      setActiveSection("prd");
      openDrawer({ type: "prd_block", id: eid });
    } else if (et === "screen" && eid) {
      setActiveSection("canvas");
      openDrawer({ type: "screen", id: eid });
    } else if (et === "test_case" && eid) {
      setActiveSection("qa");
      openDrawer({ type: "test_case", id: eid });
    } else if (et === "intake") {
      setActiveSection("intake");
    } else if (et === "release") {
      setActiveSection("qa");
    }
  };

  const featureMap = selectedProjectId
    ? workspace?.project?.featureFlags ?? projectFeatures[selectedProjectId] ?? {}
    : {};
  const isFeatureOn = (id: WorkbenchSection) => featureMap[id] !== false;

  const rawNavGroups: {
    title: string;
    items: {
      id: WorkbenchSection;
      label: string;
      icon: ReactNode;
      badge?: number;
      warn?: boolean;
      pulse?: boolean;
    }[];
  }[] = [
    {
      title: "产研主线",
      items: [
        {
          id: "canvas",
          label: SECTION_LABELS.canvas,
          icon: <Layers className="w-4 h-4" />,
          badge: (activeProject?.screenCount ?? 0) + (activeProject?.prdCount ?? 0),
          warn: (activeProject?.staleScreenCount ?? 0) > 0,
        },
        {
          id: "work-items",
          label: SECTION_LABELS["work-items"],
          icon: <KanbanSquare className="w-4 h-4" />,
          badge: activeProject?.workItemCount,
        },
        {
          id: "qa",
          label: SECTION_LABELS.qa,
          icon: <ShieldCheck className="w-4 h-4" />,
          badge: activeProject?.openBugCount,
          warn: (activeProject?.openBugCount ?? 0) > 0,
        },
      ],
    },
    {
      title: "工程支撑",
      items: [
        {
          id: "api-specs",
          label: SECTION_LABELS["api-specs"],
          icon: <Code2 className="w-4 h-4" />,
        },
        {
          id: "cycles",
          label: SECTION_LABELS.cycles,
          icon: <CalendarRange className="w-4 h-4" />,
          badge: cyclesNavData?.cycles?.length,
        },
        {
          id: "modules",
          label: SECTION_LABELS.modules,
          icon: <Boxes className="w-4 h-4" />,
          badge: modulesNavData?.modules?.length,
        },
        { id: "intake", label: SECTION_LABELS.intake, icon: <Inbox className="w-4 h-4" /> },
      ],
    },
  ];

  const navGroups = rawNavGroups
    .map((g) => ({
      ...g,
      items: g.items.filter((it) => isFeatureOn(it.id)),
    }))
    .filter((g) => g.items.length > 0);

  const renderNavBtn = (item: {
    id: WorkbenchSection;
    label: string;
    icon: ReactNode;
    badge?: number;
    warn?: boolean;
    pulse?: boolean;
  }) => {
    const active =
      activeSection === item.id || (item.id === "canvas" && activeSection === "prd");
    return (
      <button
        key={item.id}
        type="button"
        onClick={() => setActiveSection(item.id)}
        className={`w-full h-8 px-2.5 rounded-lg flex items-center justify-between gap-2 text-[13px] transition ${
          active
            ? "bg-[var(--accent-soft)] text-[var(--accent)] font-semibold"
            : "text-[var(--text)]/80 hover:bg-black/5 hover:text-[var(--text)] font-medium"
        }`}
      >
        <span className="flex items-center gap-2.5 min-w-0 truncate">
          <span className={active ? "text-[var(--accent)]" : "text-[var(--muted)]"}>
            {item.icon}
          </span>
          <span className="truncate">{item.label}</span>
        </span>
        <span className="flex items-center gap-1 shrink-0">
          {item.pulse && (
            <span className="w-2 h-2 rounded-full bg-emerald-500 animate-pulse" />
          )}
          {item.badge !== undefined && item.badge > 0 && (
            <span
              className={`px-1.5 py-0.2 rounded-md text-[11px] tabular-nums ${
                item.warn
                  ? "bg-amber-500/15 text-amber-700 dark:text-amber-300 font-semibold"
                  : active
                  ? "bg-[var(--accent)]/15 text-[var(--accent)]"
                  : "text-[var(--muted)]"
              }`}
            >
              {item.badge}
            </span>
          )}
        </span>
      </button>
    );
  };

  const useSlimRail =
    !embedMode && navigatorOpen && !forceFullSidebar && activeSection === "canvas";

  return (
    <div className="h-screen w-screen overflow-hidden flex bg-[var(--canvas-bg)] text-[var(--text)]">
      {/* Slim 52px BoardMix Icon Rail when in Infinite Canvas mode */}
      {useSlimRail && (
        <aside className="w-[52px] shrink-0 border-r border-[var(--line)] bg-[var(--sidebar-bg)] flex flex-col items-center justify-between py-2.5 select-none z-20">
          <div className="flex flex-col items-center gap-1.5 w-full px-1.5">
            <button
              type="button"
              onClick={() => setForceFullSidebar(true)}
              title="Astmora Studio（点击展开完整侧边栏）"
              className="relative w-8 h-8 rounded-xl bg-[var(--accent)] text-white font-bold text-[11px] flex items-center justify-center mb-1.5 shadow-xs hover:opacity-90 transition"
            >
              AS
              <span
                className={`absolute -bottom-0.5 -right-0.5 w-2.5 h-2.5 rounded-full border-2 border-[var(--sidebar-bg)] ${
                  sseConnected ? "bg-emerald-500" : "bg-amber-500"
                }`}
              />
            </button>

            {[
              { id: "hub" as WorkbenchSection, label: SECTION_LABELS.hub, icon: <FolderKanban className="w-4 h-4" /> },
              { id: "my-work" as WorkbenchSection, label: SECTION_LABELS["my-work"], icon: <Bell className="w-4 h-4" /> },
            ].map((it) => {
              const active = activeSection === it.id;
              return (
                <button
                  key={it.id}
                  type="button"
                  title={it.label}
                  onClick={() => setActiveSection(it.id)}
                  className={`w-9 h-9 rounded-xl flex items-center justify-center transition ${
                    active
                      ? "bg-[var(--accent-soft)] text-[var(--accent)]"
                      : "text-[var(--muted)] hover:bg-black/5 dark:hover:bg-white/5 hover:text-[var(--text)]"
                  }`}
                >
                  {it.icon}
                </button>
              );
            })}

            <div className="w-6 h-px bg-[var(--line)] my-1" />

            {navGroups.flatMap((g) => g.items).map((it) => {
              const active = activeSection === it.id;
              return (
                <button
                  key={it.id}
                  type="button"
                  title={it.label}
                  onClick={() => setActiveSection(it.id)}
                  className={`relative w-9 h-9 rounded-xl flex items-center justify-center transition ${
                    active
                      ? "bg-[var(--accent-soft)] text-[var(--accent)]"
                      : "text-[var(--muted)] hover:bg-black/5 dark:hover:bg-white/5 hover:text-[var(--text)]"
                  }`}
                >
                  {it.icon}
                  {it.warn && (
                    <span className="absolute top-1.5 right-1.5 w-1.5 h-1.5 rounded-full bg-amber-500" />
                  )}
                </button>
              );
            })}
          </div>

          <div className="flex flex-col items-center gap-1 w-full px-1.5">
            <button
              type="button"
              onClick={() => setMcpModalOpen(true)}
              title="Skill · CLI (63 个智能体协同命令)"
              className="w-9 h-9 rounded-xl flex items-center justify-center text-[var(--muted)] hover:bg-black/5 dark:hover:bg-white/5 hover:text-[var(--accent)] transition"
            >
              <Terminal className="w-4 h-4" />
            </button>
            <button
              type="button"
              onClick={() => setForceFullSidebar(true)}
              title="展开完整侧边栏"
              className="w-9 h-9 rounded-xl flex items-center justify-center text-[var(--muted)] hover:bg-black/5 dark:hover:bg-white/5 hover:text-[var(--text)] transition"
            >
              <PanelLeft className="w-4 h-4" />
            </button>
          </div>
        </aside>
      )}

      {/* Unified Left Sidebar (Plane + Linear Style, 244px) */}
      {navigatorOpen && !useSlimRail && (
        <aside className="w-[244px] shrink-0 border-r border-[var(--line)] bg-[var(--sidebar-bg)] flex flex-col justify-between select-none">
          <div className="flex-1 min-h-0 flex flex-col">
            {/* Workspace Brand & Collaboration Header Row */}
            <div className="h-12 px-3 border-b border-[var(--line)] flex items-center justify-between gap-2 shrink-0">
              <button
                type="button"
                onClick={() => (ssoAuthenticated ? setTeamModalOpen(true) : setLocalDataModalOpen(true))}
                className="flex items-center gap-2.5 min-w-0 flex-1 py-1 px-1.5 -ml-1.5 rounded-lg hover:bg-black/5 transition text-left"
              >
                <div className="relative w-7 h-7 rounded-lg bg-[var(--accent)] text-white font-bold text-[11px] flex items-center justify-center shrink-0">
                  AS
                  <span
                    className={`absolute -bottom-0.5 -right-0.5 w-2.5 h-2.5 rounded-full border-2 border-[var(--sidebar-bg)] ${
                      sseConnected ? "bg-emerald-500" : "bg-amber-500"
                    }`}
                  />
                </div>
                <div className="min-w-0 flex-1">
                  <div className="text-[13px] font-semibold text-[var(--text)] truncate">
                    Astmora Studio
                  </div>
                  <div className="text-[11px] text-[var(--muted)] flex items-center gap-1 truncate">
                    {ssoAuthenticated ? (
                      <>
                        <Users className="w-3 h-3 text-[var(--accent)] shrink-0" />
                        <span>
                          {memberCount > 0 ? `多人协作 · ${memberCount} 人` : "Astmora 免登协作"}
                        </span>
                      </>
                    ) : (
                      <>
                        <Laptop className="w-3 h-3 text-[var(--accent)] shrink-0" />
                        <span>本地工作台</span>
                      </>
                    )}
                  </div>
                </div>
              </button>

              <div className="flex items-center gap-0.5 shrink-0">
                <button
                  type="button"
                  onClick={() => setCommandPaletteOpen(true)}
                  title="全局搜索 (⌘K)"
                  className="p-1.5 rounded-lg text-[var(--muted)] hover:bg-black/5 hover:text-[var(--text)]"
                >
                  <Search className="w-3.5 h-3.5" />
                </button>
                <button
                  type="button"
                  onClick={() => {
                    if (activeSection === "canvas" && forceFullSidebar) {
                      setForceFullSidebar(false);
                    } else {
                      toggleNavigator();
                    }
                  }}
                  title={activeSection === "canvas" ? "收起为极简图标栏" : "收起侧边栏"}
                  className="p-1.5 rounded-lg text-[var(--muted)] hover:bg-black/5 hover:text-[var(--text)]"
                >
                  <PanelLeftClose className="w-3.5 h-3.5" />
                </button>
              </div>
            </div>

            {/* Global Section */}
            <div className="px-2.5 pt-2.5 pb-2 space-y-0.5">
              {renderNavBtn({
                id: "hub",
                label: SECTION_LABELS.hub,
                icon: <FolderKanban className="w-4 h-4" />,
                badge: projects.length,
              })}
              {renderNavBtn({
                id: "my-work",
                label: SECTION_LABELS["my-work"],
                icon: <Bell className="w-4 h-4" />,
                badge: unreadCount > 0 ? unreadCount : undefined,
                warn: unreadCount > 0,
              })}
            </div>

            {/* Active Project & Compact Epic Switcher */}
            <div className="mx-2.5 my-1 p-2.5 rounded-xl border border-[var(--line)] bg-[var(--panel)] space-y-2">
              <div className="flex items-center justify-between gap-1">
                <span className="text-[11px] font-semibold text-[var(--muted)]">当前项目</span>
                <div className="flex items-center gap-1">
                  {activeProject && (
                    <button
                      type="button"
                      onClick={() => openProjectSettings("general")}
                      title="项目设置与模块开关"
                      className="p-1 rounded text-[var(--muted)] hover:bg-[var(--surface-subtle)] hover:text-[var(--text)]"
                    >
                      <Settings className="w-3 h-3" />
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={() => setNewProjectOpen(true)}
                    title="新建项目"
                    className="p-1 rounded text-[var(--accent)] hover:bg-[var(--accent-soft)]"
                  >
                    <Plus className="w-3.5 h-3.5" />
                  </button>
                </div>
              </div>

              <div className="flex items-center gap-2">
                <span
                  className="w-2.5 h-6 rounded-full shrink-0"
                  style={{ backgroundColor: activeProject?.brandColor || "#1f7a4c" }}
                />
                <select
                  value={activeProject?.id ?? ""}
                  onChange={(e) => setSelectedProjectId(e.target.value)}
                  className="studio-select flex-1 min-w-0 !h-8 !text-[12.5px] font-semibold"
                >
                  {projects.map((p) => (
                    <option key={p.id} value={p.id}>
                      {p.name}
                    </option>
                  ))}
                </select>
              </div>

              {/* Compact Epic Selector directly nested */}
              {activeProject && (
                <div className="pt-1 border-t border-[var(--line)] space-y-1.5">
                  <div className="flex items-center gap-1.5">
                    <select
                      value={activeEpic?.id ?? ""}
                      onChange={(e) => setSelectedEpicId(e.target.value)}
                      className="studio-select flex-1 min-w-0 !h-7 !text-[12px] !bg-[var(--surface-subtle)]"
                    >
                      {epics.map((ep) => (
                        <option key={ep.id} value={ep.id}>
                          {ep.name}
                        </option>
                      ))}
                    </select>
                    <button
                      type="button"
                      onClick={() => setAddingEpic((v) => !v)}
                      title="新增 Epic 模块"
                      className="h-7 px-1.5 rounded-md border border-[var(--line)] text-[var(--muted)] hover:text-[var(--accent)] hover:border-[var(--accent)]/40 text-[11px]"
                    >
                      <Plus className="w-3.5 h-3.5" />
                    </button>
                  </div>

                  {addingEpic && (
                    <form
                      onSubmit={async (e) => {
                        e.preventDefault();
                        if (!newEpicName.trim()) return;
                        const ws = await apiClient.createEpic(activeProject.id, {
                          name: newEpicName.trim(),
                        });
                        await qc.invalidateQueries({ queryKey: ["workspace", activeProject.id] });
                        setSelectedEpicId(ws.epics[ws.epics.length - 1]?.id ?? "");
                        setNewEpicName("");
                        setAddingEpic(false);
                      }}
                      className="flex gap-1"
                    >
                      <input
                        autoFocus
                        value={newEpicName}
                        onChange={(e) => setNewEpicName(e.target.value)}
                        placeholder="新 Epic 名称..."
                        className="studio-input flex-1 min-w-0 !h-7 !text-[12px]"
                      />
                      <button type="submit" className="studio-btn-primary !h-7 !px-2 !text-[11px]">
                        加
                      </button>
                    </form>
                  )}
                </div>
              )}
            </div>

            {/* Grouped Navigation */}
            <nav className="flex-1 overflow-y-auto px-2.5 py-2 space-y-4">
              {navGroups.map((group) => (
                <div key={group.title} className="space-y-0.5">
                  <div className="px-2.5 pb-1 text-[11px] font-semibold text-[var(--subtle)] tracking-wide">
                    {group.title}
                  </div>
                  {group.items.map(renderNavBtn)}
                </div>
              ))}
              {activeProject && (
                <div className="pt-1 border-t border-[var(--line)]">
                  <button
                    type="button"
                    onClick={() => openProjectSettings("features")}
                    className="w-full h-8 px-2.5 rounded-lg flex items-center gap-2 text-[12px] text-[var(--muted)] hover:bg-black/5 hover:text-[var(--text)] transition"
                  >
                    <SlidersHorizontal className="w-3.5 h-3.5" />
                    <span>配置项目模块...</span>
                  </button>
                </div>
              )}
            </nav>
          </div>

          {/* Sidebar Footer */}
          <div className="border-t border-[var(--line)] p-2.5 shrink-0">
            <div className="grid grid-cols-2 gap-1.5">
              <button
                type="button"
                onClick={() => setMcpModalOpen(true)}
                className="studio-btn-secondary !h-8 !px-2 !text-[12px]"
              >
                <Terminal className="w-3.5 h-3.5 text-[var(--accent)]" />
                Skill · CLI
              </button>
              {canAdmin ? (
                <button
                  type="button"
                  onClick={() => setLocalDataModalOpen(true)}
                  className="studio-btn-secondary !h-8 !px-2 !text-[12px]"
                >
                  <Database className="w-3.5 h-3.5 text-[var(--accent)]" />
                  数据备份
                </button>
              ) : (
                <button
                  type="button"
                  onClick={() => setTeamModalOpen(true)}
                  className="studio-btn-secondary !h-8 !px-2 !text-[12px]"
                >
                  <Users className="w-3.5 h-3.5 text-[var(--accent)]" />
                  协作成员
                </button>
              )}
            </div>
          </div>
        </aside>
      )}

      {/* Main Content Area (Full-Bleed Edge-to-Edge) */}
      <div className="flex-1 min-w-0 flex flex-col bg-[var(--canvas-bg)]">
        {/* Global Slim Breadcrumb + Utility Bar */}
        <header
          className={`${
            embedMode ? "h-10 px-3" : "h-12 px-5"
          } shrink-0 border-b border-[var(--line)] bg-[var(--canvas-bg)] flex items-center justify-between gap-2`}
        >
          <div className="flex items-center gap-1.5 min-w-0">
            {!navigatorOpen && (
              <button
                type="button"
                onClick={toggleNavigator}
                title="展开侧边栏"
                className="p-1.5 rounded-lg border border-[var(--line)] text-[var(--muted)] hover:bg-[var(--surface-subtle)] hover:text-[var(--text)] shrink-0"
              >
                <PanelLeft className="w-3.5 h-3.5" />
              </button>
            )}
            {embedMode || useSlimRail ? (
              <div className="flex items-center gap-1.5 min-w-0">
                <select
                  aria-label="切换项目"
                  value={activeProject?.id ?? ""}
                  onChange={(e) => {
                    if (e.target.value) setSelectedProjectId(e.target.value);
                  }}
                  className="h-7 max-w-[180px] rounded-md border border-[var(--line)] bg-[var(--panel)] px-2 text-[12px] font-semibold text-[var(--text)] outline-none hover:border-[var(--line-strong)] truncate"
                >
                  {projects.map((p) => (
                    <option key={p.id} value={p.id}>
                      {p.name}
                    </option>
                  ))}
                </select>
                {activeEpic && !embedMode && (
                  <>
                    <span className="text-[var(--subtle)] text-xs">/</span>
                    <select
                      aria-label="切换迭代"
                      value={activeEpic.id}
                      onChange={(e) => setSelectedEpicId(e.target.value)}
                      className="h-7 max-w-[170px] rounded-md border border-[var(--line)] bg-[var(--surface-subtle)] px-2 text-[12px] font-medium text-[var(--muted)] outline-none hover:border-[var(--line-strong)] truncate"
                    >
                      {epics.map((ep) => (
                        <option key={ep.id} value={ep.id}>
                          {ep.name}
                        </option>
                      ))}
                    </select>
                  </>
                )}
                {embedMode && (
                  <>
                    <span className="text-[var(--subtle)] text-xs">/</span>
                    <select
                      aria-label="切换模块"
                      value={activeSection}
                      onChange={(e) => setActiveSection(e.target.value as WorkbenchSection)}
                      className="h-7 max-w-[128px] rounded-md border border-[var(--line)] bg-[var(--panel)] px-2 text-[12px] font-medium text-[var(--accent)] outline-none hover:border-[var(--line-strong)] truncate"
                    >
                      {(Object.keys(SECTION_LABELS) as WorkbenchSection[]).map((sec) => (
                        <option key={sec} value={sec}>
                          {SECTION_LABELS[sec]}
                        </option>
                      ))}
                    </select>
                  </>
                )}
              </div>
            ) : (
              <div className="flex items-center gap-1.5 text-[13px] min-w-0 truncate">
                <span className="font-semibold text-[var(--text)] truncate">
                  {activeProject?.name ?? "工作台"}
                </span>
                {activeEpic && (
                  <>
                    <span className="text-[var(--subtle)]">/</span>
                    <span className="text-[var(--muted)] truncate">{activeEpic.name}</span>
                  </>
                )}
                <span className="text-[var(--subtle)]">/</span>
                <span className="text-[var(--accent)] font-medium truncate">
                  {SECTION_LABELS[activeSection]}
                </span>
              </div>
            )}
          </div>

          <div className="flex items-center gap-1.5 shrink-0">
            {/* Search Pill */}
            {embedMode ? (
              <button
                type="button"
                onClick={() => setCommandPaletteOpen(true)}
                title="全局搜索 (⌘K)"
                className="p-1.5 rounded-lg text-[var(--muted)] hover:bg-[var(--surface-subtle)] hover:text-[var(--text)] transition"
              >
                <Search className="w-3.5 h-3.5" />
              </button>
            ) : (
              <button
                type="button"
                onClick={() => setCommandPaletteOpen(true)}
                className="hidden sm:flex items-center justify-between gap-3 w-56 h-8 px-3 rounded-lg border border-[var(--line)] bg-[var(--surface-subtle)] text-[12px] text-[var(--muted)] hover:border-[var(--line-strong)] transition"
              >
                <span className="flex items-center gap-1.5 truncate">
                  <Search className="w-3.5 h-3.5" />
                  全局搜索...
                </span>
                <kbd className="text-[10px] font-mono px-1.5 py-0.5 rounded bg-[var(--panel)] border border-[var(--line)]">
                  ⌘K
                </kbd>
              </button>
            )}

            <div ref={notifRef} className="relative">
              <button
                type="button"
                onClick={() => setNotifPopoverOpen((v) => !v)}
                title="通知提醒"
                className={`relative studio-btn-ghost ${embedMode ? "!h-7 !px-1.5" : "!h-8 !px-2"} ${
                  notifPopoverOpen ? "!bg-[var(--accent-soft)] !text-[var(--accent)]" : ""
                }`}
              >
                <Bell className="w-3.5 h-3.5" />
                {unreadCount > 0 && (
                  <span className="min-w-[16px] h-4 px-1 rounded-full bg-rose-500 text-white text-[10px] font-bold flex items-center justify-center tabular-nums">
                    {unreadCount > 99 ? "99+" : unreadCount}
                  </span>
                )}
              </button>

              {notifPopoverOpen && (
                <div className="absolute right-0 mt-1.5 w-[340px] max-w-[90vw] rounded-xl border border-[var(--line)] bg-[var(--panel)] shadow-2xl z-50 overflow-hidden">
                  <div className="px-3.5 py-2.5 border-b border-[var(--line)] bg-[var(--sidebar-bg)] flex items-center justify-between text-[12px]">
                    <span className="font-semibold">
                      通知中心 {unreadCount > 0 ? `(${unreadCount} 未读)` : ""}
                    </span>
                    <div className="flex items-center gap-2">
                      {unreadCount > 0 && (
                        <button
                          type="button"
                          onClick={async () => {
                            await apiClient.markNotificationsRead();
                            await qc.invalidateQueries({ queryKey: ["notifications"] });
                            await qc.invalidateQueries({ queryKey: ["myWork"] });
                            notifyToast("已将全部通知标为已读", "success");
                          }}
                          className="inline-flex items-center gap-1 text-[11px] text-[var(--accent)] hover:underline"
                        >
                          <CheckCheck className="w-3 h-3" />
                          全部已读
                        </button>
                      )}
                      <button
                        type="button"
                        onClick={() => {
                          setNotifPopoverOpen(false);
                          setActiveSection("my-work");
                        }}
                        className="text-[11px] text-[var(--muted)] hover:text-[var(--text)]"
                      >
                        全部待办 →
                      </button>
                    </div>
                  </div>
                  <div className="max-h-80 overflow-y-auto divide-y divide-[var(--line)]">
                    {notifications.length === 0 ? (
                      <div className="py-8 text-center text-[12px] text-[var(--muted)]">
                        暂无通知消息
                      </div>
                    ) : (
                      notifications.slice(0, 10).map((n) => (
                        <button
                          key={n.id}
                          type="button"
                          onClick={() => handleNotificationJump(n)}
                          className={`w-full text-left px-3.5 py-2.5 hover:bg-[var(--surface-subtle)] transition ${
                            n.readAt ? "opacity-75" : "bg-[var(--accent-soft)]/45"
                          }`}
                        >
                          <div className="flex items-center justify-between gap-2 text-[12px]">
                            <span className="font-medium truncate flex items-center gap-1.5">
                              {!n.readAt && (
                                <span className="w-1.5 h-1.5 rounded-full bg-[var(--accent)] shrink-0" />
                              )}
                              {n.title}
                            </span>
                            <span className="text-[10.5px] text-[var(--muted)] shrink-0">
                              {formatShortTime(n.createdAt)}
                            </span>
                          </div>
                          {n.body && (
                            <div className="text-[11.5px] text-[var(--muted)] line-clamp-2 mt-0.5">
                              {n.body}
                            </div>
                          )}
                        </button>
                      ))
                    )}
                  </div>
                </div>
              )}
            </div>

            <button
              type="button"
              onClick={() => toggleWidgetsTab("pins")}
              title="批注与设计主题"
              className={`studio-btn-ghost ${embedMode ? "!h-7 !px-1.5" : "!h-8 !px-2.5"} ${
                widgetsTab === "pins" ? "!bg-[var(--accent-soft)] !text-[var(--accent)]" : ""
              }`}
            >
              <MapPin className="w-3.5 h-3.5" />
              {!embedMode && <span className="hidden lg:inline">批注/主题</span>}
            </button>

            <button
              type="button"
              onClick={() => toggleWidgetsTab("activity")}
              title="变更轨迹与撤销"
              className={`studio-btn-ghost ${embedMode ? "!h-7 !px-1.5" : "!h-8 !px-2.5"} ${
                widgetsTab === "activity" ? "!bg-[var(--accent-soft)] !text-[var(--accent)]" : ""
              }`}
            >
              <Activity className="w-3.5 h-3.5" />
              {!embedMode && <span className="hidden lg:inline">活动/撤销</span>}
            </button>

            {!embedMode && activeProject && activeSection !== "canvas" && (
              <a
                href={apiClient.downloadBundleUrl(activeProject.id)}
                title="导出本地归档包 (.gz)"
                className="studio-btn-secondary !h-8 !px-2.5"
              >
                <Download className="w-3.5 h-3.5" />
                <span className="hidden xl:inline">导出包</span>
              </a>
            )}

            {!canWrite && (
              <span className="px-2 py-0.5 rounded-full bg-amber-500/15 text-amber-700 dark:text-amber-300 text-[11px] font-medium">
                只读访客
              </span>
            )}

            <button
              type="button"
              onClick={() => setTeamModalOpen(true)}
              title="查看协作成员与 Astmora 免登身份"
              className={`inline-flex items-center gap-1.5 rounded-lg border border-[var(--line)] bg-[var(--panel)] hover:border-[var(--line-strong)] transition ${
                embedMode ? "h-7 px-2 text-[11.5px]" : "h-8 px-2.5 text-[12px]"
              }`}
            >
              <span className="w-5 h-5 rounded-full bg-[var(--accent)] text-white text-[10px] font-bold flex items-center justify-center shrink-0">
                {(currentActor?.actorName || "我").trim().slice(0, 1).toUpperCase()}
              </span>
              {!embedMode && (
                <span className="max-w-[110px] truncate font-medium text-[var(--text)]">
                  {currentActor?.actorName || "成员"}
                </span>
              )}
              {memberCount > 0 && (
                <span className="text-[10.5px] text-[var(--muted)] tabular-nums">
                  {memberCount}
                </span>
              )}
            </button>
          </div>
        </header>

        {!embedMode &&
          workspace?.project &&
          activeEpic &&
          activeSection !== "hub" &&
          activeSection !== "my-work" &&
          activeSection !== "canvas" &&
          activeSection !== "prd" && (
            <EngineeringStageBar
              project={workspace.project}
              epic={activeEpic}
              workItems={stageWorkItemsData?.workItems ?? []}
              activeSection={activeSection}
              onSelectSection={setActiveSection}
            />
          )}

        <div className="flex-1 min-h-0 flex overflow-hidden">
          <main className="flex-1 min-w-0 min-h-0 overflow-auto bg-[var(--canvas-bg)]">
            {children}
          </main>

          {/* Optional Right Slide-Over Panel for Pins/Tokens or Activity Undo */}
          {widgetsTab && (
            <aside className="w-[340px] shrink-0 border-l border-[var(--line)] bg-[var(--panel)] flex flex-col text-xs z-20">
              <div className="h-[52px] px-4 border-b border-[var(--line)] flex items-center justify-between font-semibold text-[13px]">
                <span>
                  {widgetsTab === "pins" ? "设计令牌 & 未解决批注" : "Agent 变更轨迹 & 一键撤销"}
                </span>
                <button
                  type="button"
                  onClick={() => toggleWidgetsTab(widgetsTab)}
                  className="p-1.5 rounded-lg hover:bg-[var(--surface-subtle)] text-[var(--muted)]"
                >
                  <X className="w-4 h-4" />
                </button>
              </div>

              <div className="flex-1 overflow-y-auto p-4 space-y-4">
                {widgetsTab === "pins" && workspace && (
                  <>
                    <div className="p-3.5 rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)] space-y-3">
                      <div className="font-semibold text-[12.5px]">实时设计令牌 (Design Tokens)</div>
                      <div className="grid grid-cols-2 gap-3">
                        <label className="space-y-1">
                          <span className="text-[11px] text-[var(--muted)]">品牌主色</span>
                          <input
                            type="color"
                            value={workspace.project.tokens.brandColor}
                            onChange={async (e) => {
                              await apiClient.saveProject(workspace.project.id, {
                                ...workspace.project,
                                tokens: {
                                  ...workspace.project.tokens,
                                  brandColor: e.target.value,
                                },
                              });
                              await qc.invalidateQueries({
                                queryKey: ["workspace", workspace.project.id],
                              });
                            }}
                            className="w-full h-8 rounded-lg border border-[var(--line)] bg-[var(--panel)]"
                          />
                        </label>
                        <label className="space-y-1">
                          <span className="text-[11px] text-[var(--muted)]">
                            全局圆角 ({workspace.project.tokens.radiusPx}px)
                          </span>
                          <input
                            type="range"
                            min={0}
                            max={24}
                            value={workspace.project.tokens.radiusPx}
                            onChange={async (e) => {
                              await apiClient.saveProject(workspace.project.id, {
                                ...workspace.project,
                                tokens: {
                                  ...workspace.project.tokens,
                                  radiusPx: Number(e.target.value),
                                },
                              });
                              await qc.invalidateQueries({
                                queryKey: ["workspace", workspace.project.id],
                              });
                            }}
                            className="w-full mt-2"
                          />
                        </label>
                      </div>
                    </div>

                    <div className="space-y-2">
                      <div className="font-semibold text-[12.5px]">
                        待解决画布批注 ({(activeEpic?.pins ?? []).filter((p) => !p.resolved).length})
                      </div>
                      {(activeEpic?.pins ?? [])
                        .filter((p) => !p.resolved)
                        .map((pin) => (
                          <div
                            key={pin.id}
                            className="p-3 rounded-xl border border-[var(--line)] space-y-1.5"
                          >
                            <div className="font-medium text-[var(--text)]">{pin.content}</div>
                            <div className="flex justify-between text-[11px] text-[var(--muted)]">
                              <span>
                                {pin.authorName} · {pin.screenId}
                              </span>
                              {activeEpic && (
                                <button
                                  type="button"
                                  onClick={async () => {
                                    await apiClient.resolvePin(
                                      workspace.project.id,
                                      activeEpic.id,
                                      pin.id,
                                      "已在侧栏确认解决"
                                    );
                                    await qc.invalidateQueries({
                                      queryKey: ["workspace", workspace.project.id],
                                    });
                                  }}
                                  className="inline-flex items-center gap-1 text-[var(--accent)] hover:underline"
                                >
                                  <CheckCircle2 className="w-3 h-3" />
                                  解决
                                </button>
                              )}
                            </div>
                          </div>
                        ))}
                    </div>
                  </>
                )}

                {widgetsTab === "activity" && (
                  <div className="space-y-2">
                    {(activityData?.events ?? []).map((ev) => (
                      <div
                        key={ev.id}
                        className="p-3 rounded-xl border border-[var(--line)] space-y-1.5"
                      >
                        <div className="flex items-start justify-between gap-2">
                          <span className="font-medium text-[var(--text)]">{ev.summary}</span>
                          <span className="text-[10px] text-[var(--muted)] shrink-0">
                            {formatShortTime(ev.createdAt)}
                          </span>
                        </div>
                        <div className="flex items-center justify-between text-[11px] text-[var(--muted)]">
                          <span>
                            {ev.actorName} · {ev.actorType}
                          </span>
                          {ev.agentRunId && ev.action !== "undo" && (
                            <button
                              type="button"
                              onClick={async () => {
                                if (!selectedProjectId) return;
                                try {
                                  const res = await apiClient.undoAgentRun(
                                    selectedProjectId,
                                    ev.agentRunId!
                                  );
                                  await qc.invalidateQueries({
                                    queryKey: ["workspace", selectedProjectId],
                                  });
                                  await qc.invalidateQueries({
                                    queryKey: ["workItems", selectedProjectId],
                                  });
                                  await qc.invalidateQueries({
                                    queryKey: ["activity", selectedProjectId],
                                  });
                                  notifyToast(`已回滚该批次 ${res.reverted} 项变更`, "success");
                                } catch (err) {
                                  notifyToast(
                                    err instanceof Error ? err.message : "撤销失败",
                                    "error"
                                  );
                                }
                              }}
                              className="inline-flex items-center gap-1 text-amber-600 dark:text-amber-400 hover:underline font-medium"
                            >
                              <Undo2 className="w-3 h-3" />
                              撤销 Run
                            </button>
                          )}
                        </div>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            </aside>
          )}

          <DetailDrawer />
        </div>
      </div>
    </div>
  );
}
