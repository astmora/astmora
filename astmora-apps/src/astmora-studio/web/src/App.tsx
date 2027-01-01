import { lazy, Suspense, useEffect, useRef } from "react";
import { useQuery } from "@tanstack/react-query";
import type { WorkbenchSection } from "@/types";
import { AppShell } from "@/app/AppShell";
import { CommandPalette } from "@/app/CommandPalette";
import { LocalDataModal } from "@/app/LocalDataModal";
import { McpModal } from "@/app/McpModal";
import { NewProjectModal } from "@/app/NewProjectModal";
import { ProjectSettingsModal } from "@/app/ProjectSettingsModal";
import { TeamMembersModal } from "@/app/TeamMembersModal";
import { ErrorBoundary } from "@/components/ErrorBoundary";
import { GlobalFeedbackHost } from "@/components/GlobalFeedbackHost";
import { apiClient } from "@/lib/apiClient";
import { initAstmoraThemeSync } from "@/lib/astmoraTheme";
import { useSseSync } from "@/lib/sseSync";
import { useWorkbenchStore } from "@/stores/workbenchStore";

const HubView = lazy(() =>
  import("@/features/hub/HubView").then((m) => ({ default: m.HubView }))
);
const MyWorkView = lazy(() =>
  import("@/features/my-work/MyWorkView").then((m) => ({ default: m.MyWorkView }))
);
const IntakeView = lazy(() =>
  import("@/features/intake/IntakeView").then((m) => ({ default: m.IntakeView }))
);
const PrdView = lazy(() =>
  import("@/features/prd/PrdView").then((m) => ({ default: m.PrdView }))
);
const CanvasView = lazy(() =>
  import("@/features/canvas/CanvasView").then((m) => ({ default: m.CanvasView }))
);
const WorkItemsView = lazy(() =>
  import("@/features/work-items/WorkItemsView").then((m) => ({ default: m.WorkItemsView }))
);
const CyclesView = lazy(() =>
  import("@/features/cycles/CyclesView").then((m) => ({ default: m.CyclesView }))
);
const ModulesView = lazy(() =>
  import("@/features/modules/ModulesView").then((m) => ({ default: m.ModulesView }))
);
const ApiSpecsView = lazy(() =>
  import("@/features/api-specs/ApiSpecsView").then((m) => ({ default: m.ApiSpecsView }))
);
const QaView = lazy(() =>
  import("@/features/qa/QaView").then((m) => ({ default: m.QaView }))
);

const VALID_SECTIONS: ReadonlySet<string> = new Set<WorkbenchSection>([
  "hub",
  "my-work",
  "work-items",
  "cycles",
  "modules",
  "intake",
  "prd",
  "canvas",
  "api-specs",
  "qa",
]);

function normalizeSectionParam(v: string | null | undefined): WorkbenchSection | null {
  return v && VALID_SECTIONS.has(v) ? (v as WorkbenchSection) : null;
}

function ViewLoadingFallback() {
  return (
    <div className="h-full w-full flex items-center justify-center p-8 text-[13px] text-[var(--muted)]">
      正在加载工作区模块...
    </div>
  );
}

export function App() {
  const {
    theme,
    setTheme,
    activeSection,
    setActiveSection,
    selectedProjectId,
    setSelectedProjectId,
    setEmbedMode,
    openDrawer,
    setCommandPaletteOpen,
  } = useWorkbenchStore();

  const pendingHostProjectRef = useRef<string | null>(null);
  const { connected: sseConnected } = useSseSync();

  const { data: projectsData } = useQuery({
    queryKey: ["projects"],
    queryFn: () => apiClient.listProjects(),
    retry: 1,
  });

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    document.documentElement.style.colorScheme = theme;
    document.documentElement.classList.toggle("dark", theme === "dark");
  }, [theme]);

  useEffect(() => {
    return initAstmoraThemeSync((mode) => {
      setTheme(mode);
    });
  }, [setTheme]);

  useEffect(() => {
    const params = new URLSearchParams(window.location.search);
    const isEmbed = params.get("embed") === "1";
    if (isEmbed) {
      setEmbedMode(true);
    }
    const themeParam = params.get("theme");
    if (themeParam === "light" || themeParam === "dark") {
      setTheme(themeParam);
    }
    const sectionParam = normalizeSectionParam(params.get("section"));
    if (sectionParam) {
      setActiveSection(sectionParam);
    }
    const projectParam = params.get("astmoraProject") || params.get("project");
    if (projectParam && projectParam.trim()) {
      pendingHostProjectRef.current = projectParam.trim();
    }
    const drawerParam = params.get("drawer");
    if (drawerParam && drawerParam.includes(":")) {
      const [type, id] = drawerParam.split(":");
      if (
        id &&
        (type === "work_item" || type === "prd_block" || type === "test_case" || type === "screen")
      ) {
        openDrawer({ type, id });
      }
    }
    if (isEmbed && window.parent && window.parent !== window) {
      window.parent.postMessage({ type: "astmora-studio:ready", version: "5.0.1" }, "*");
    }
  }, [setEmbedMode, setTheme, setActiveSection, openDrawer]);

  useEffect(() => {
    const projects = projectsData?.projects;
    if (!projects) return;
    if (projects.length === 0) {
      if (selectedProjectId) setSelectedProjectId("");
      if (activeSection !== "hub" && activeSection !== "my-work") setActiveSection("hub");
      return;
    }
    const requested = pendingHostProjectRef.current;
    if (requested) {
      const matched = projects.find(
        (p) => p.astmoraProjectId === requested || p.id === requested
      );
      if (matched) {
        setSelectedProjectId(matched.id);
      }
      pendingHostProjectRef.current = null;
      return;
    }
    if (!selectedProjectId || !projects.some((p) => p.id === selectedProjectId)) {
      setSelectedProjectId(projects[0].id);
    }
  }, [selectedProjectId, projectsData?.projects, activeSection, setSelectedProjectId, setActiveSection]);

  useEffect(() => {
    const onMessage = (event: MessageEvent) => {
      const isEmbedded = Boolean(window.parent && window.parent !== window);
      if (isEmbedded) {
        if (event.source !== window.parent) return;
      } else if (event.origin !== window.location.origin) {
        return;
      }
      const data = event.data;
      if (!data || typeof data !== "object" || data.type !== "astmora:context") {
        return;
      }
      if (data.theme === "light" || data.theme === "dark") {
        setTheme(data.theme);
      }
      const msgSection = normalizeSectionParam(data.section);
      if (msgSection) {
        setActiveSection(msgSection);
      }
      const targetProj =
        typeof data.astmoraProjectId === "string" && data.astmoraProjectId.trim()
          ? data.astmoraProjectId.trim()
          : typeof data.projectId === "string" && data.projectId.trim()
            ? data.projectId.trim()
            : null;
      if (targetProj) {
        const projects = projectsData?.projects ?? [];
        const matched = projects.find(
          (p) => p.astmoraProjectId === targetProj || p.id === targetProj
        );
        if (matched) {
          setSelectedProjectId(matched.id);
        } else {
          pendingHostProjectRef.current = targetProj;
        }
      }
      if (typeof data.drawer === "string" && data.drawer.includes(":")) {
        const [type, id] = data.drawer.split(":");
        if (
          id &&
          (type === "work_item" ||
            type === "prd_block" ||
            type === "test_case" ||
            type === "screen")
        ) {
          openDrawer({ type, id });
        }
      }
    };
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  }, [projectsData?.projects, setTheme, setActiveSection, setSelectedProjectId, openDrawer]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setCommandPaletteOpen(true);
        return;
      }
      const tag = (e.target as HTMLElement | null)?.tagName;
      const isEditable =
        tag === "INPUT" ||
        tag === "TEXTAREA" ||
        tag === "SELECT" ||
        Boolean((e.target as HTMLElement | null)?.isContentEditable);
      if (!isEditable && !e.metaKey && !e.ctrlKey && !e.altKey && e.key.toLowerCase() === "c") {
        e.preventDefault();
        setActiveSection("work-items");
        setTimeout(() => window.dispatchEvent(new CustomEvent("studio:create-work-item")), 50);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [setCommandPaletteOpen, setActiveSection]);

  return (
    <AppShell sseConnected={sseConnected}>
      <ErrorBoundary resetKey={`${activeSection}:${selectedProjectId}`}>
        <Suspense fallback={<ViewLoadingFallback />}>
          {activeSection === "hub" && <HubView />}
          {activeSection === "my-work" && <MyWorkView />}
          {activeSection === "intake" && <IntakeView />}
          {activeSection === "prd" && <PrdView />}
          {activeSection === "canvas" && <CanvasView />}
          {activeSection === "work-items" && <WorkItemsView />}
          {activeSection === "cycles" && <CyclesView />}
          {activeSection === "modules" && <ModulesView />}
          {activeSection === "api-specs" && <ApiSpecsView />}
          {activeSection === "qa" && <QaView />}
        </Suspense>
      </ErrorBoundary>

      <CommandPalette />
      <LocalDataModal />
      <McpModal />
      <NewProjectModal />
      <ProjectSettingsModal />
      <TeamMembersModal />
      <GlobalFeedbackHost />
    </AppShell>
  );
}

export default App;
