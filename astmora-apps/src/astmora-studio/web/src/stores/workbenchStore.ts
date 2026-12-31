import { create } from "zustand";
import { persist } from "zustand/middleware";
import type { SavedView, WorkbenchSection } from "@/types";
import type { InspectorMode } from "@/features/canvas/ScreenInspectorModal";

export type WidgetsTab = "pins" | "activity" | null;
export type ProjectSettingsTab = "general" | "features" | "pipelines";

export interface DrawerTarget {
  type: "work_item" | "prd_block" | "test_case" | "screen";
  id: string;
}

const VALID_SECTIONS: ReadonlySet<string> = new Set([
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

function normalizeSection(sec: string | WorkbenchSection | undefined): WorkbenchSection {
  return sec && VALID_SECTIONS.has(sec) ? (sec as WorkbenchSection) : "hub";
}

interface WorkbenchState {
  theme: "light" | "dark";
  embedMode: boolean;
  canWrite: boolean;
  canAdmin: boolean;
  navigatorOpen: boolean;
  widgetsTab: WidgetsTab;
  commandPaletteOpen: boolean;
  localDataModalOpen: boolean;
  teamModalOpen: boolean;
  mcpModalOpen: boolean;
  newProjectOpen: boolean;
  projectSettingsOpen: boolean;
  projectSettingsTab: ProjectSettingsTab;
  projectFeatures: Record<string, Partial<Record<WorkbenchSection, boolean>>>;
  pendingSavedView: SavedView | null;

  activeSection: WorkbenchSection;
  selectedProjectId: string;
  selectedEpicId: string;
  highlightedScreenIds: string[];
  inspectorState: { screenId: string; mode: InspectorMode } | null;
  drawer: DrawerTarget | null;

  setTheme: (theme: "light" | "dark") => void;
  toggleTheme: () => void;
  setEmbedMode: (embed: boolean) => void;
  setPermissions: (canWrite: boolean, canAdmin: boolean) => void;
  setNavigatorOpen: (open: boolean) => void;
  toggleNavigator: () => void;
  setWidgetsTab: (tab: WidgetsTab) => void;
  toggleWidgetsTab: (tab: Exclude<WidgetsTab, null>) => void;
  setCommandPaletteOpen: (open: boolean) => void;
  setLocalDataModalOpen: (open: boolean) => void;
  setTeamModalOpen: (open: boolean) => void;
  setMcpModalOpen: (open: boolean) => void;
  setNewProjectOpen: (open: boolean) => void;
  setProjectSettingsOpen: (open: boolean) => void;
  openProjectSettings: (tab?: ProjectSettingsTab) => void;
  syncProjectFeatures: (
    projectId: string,
    flags: Partial<Record<WorkbenchSection, boolean>>
  ) => void;
  setProjectFeature: (projectId: string, section: WorkbenchSection, enabled: boolean) => void;
  isProjectFeatureEnabled: (projectId: string, section: WorkbenchSection) => boolean;
  applySavedViewToWorkItems: (view: SavedView) => void;
  clearPendingSavedView: () => void;

  setActiveSection: (section: WorkbenchSection) => void;
  setSelectedProjectId: (projectId: string) => void;
  setSelectedEpicId: (epicId: string) => void;
  setHighlightedScreenIds: (ids: string[]) => void;
  openInspector: (screenId: string, mode?: InspectorMode) => void;
  closeInspector: () => void;
  openDrawer: (target: DrawerTarget | null) => void;
}

export const useWorkbenchStore = create<WorkbenchState>()(
  persist(
    (set, get) => ({
      theme: "light",
      embedMode: false,
      canWrite: true,
      canAdmin: true,
      navigatorOpen: true,
      widgetsTab: null,
      commandPaletteOpen: false,
      localDataModalOpen: false,
      teamModalOpen: false,
      mcpModalOpen: false,
      newProjectOpen: false,
      projectSettingsOpen: false,
      projectSettingsTab: "general",
      projectFeatures: {},
      pendingSavedView: null,

      activeSection: "hub",
      selectedProjectId: "",
      selectedEpicId: "",
      highlightedScreenIds: [],
      inspectorState: null,
      drawer: null,

      setTheme: (theme) => {
        if (typeof document !== "undefined") {
          document.documentElement.dataset.theme = theme;
        }
        set({ theme });
      },
      toggleTheme: () => {
        const next = get().theme === "dark" ? "light" : "dark";
        if (typeof document !== "undefined") {
          document.documentElement.dataset.theme = next;
        }
        set({ theme: next });
      },
      setEmbedMode: (embedMode) =>
        set({ embedMode, navigatorOpen: embedMode ? false : get().navigatorOpen }),
      setPermissions: (canWrite, canAdmin) => set({ canWrite, canAdmin }),
      setNavigatorOpen: (navigatorOpen) => set({ navigatorOpen }),
      toggleNavigator: () => set((s) => ({ navigatorOpen: !s.navigatorOpen })),
      setWidgetsTab: (widgetsTab) => set({ widgetsTab }),
      toggleWidgetsTab: (tab) =>
        set((s) => ({ widgetsTab: s.widgetsTab === tab ? null : tab })),
      setCommandPaletteOpen: (commandPaletteOpen) => set({ commandPaletteOpen }),
      setLocalDataModalOpen: (localDataModalOpen) => set({ localDataModalOpen }),
      setTeamModalOpen: (teamModalOpen) => set({ teamModalOpen }),
      setMcpModalOpen: (mcpModalOpen) => set({ mcpModalOpen }),
      setNewProjectOpen: (newProjectOpen) => set({ newProjectOpen }),
      setProjectSettingsOpen: (projectSettingsOpen) => set({ projectSettingsOpen }),
      openProjectSettings: (tab = "general") =>
        set({ projectSettingsOpen: true, projectSettingsTab: tab }),
      syncProjectFeatures: (projectId, flags) =>
        set((s) => ({
          projectFeatures: {
            ...s.projectFeatures,
            [projectId]: { ...(flags || {}) },
          },
        })),
      setProjectFeature: (projectId, section, enabled) =>
        set((s) => {
          const prevProj = s.projectFeatures[projectId] ?? {};
          const nextFeatures = {
            ...s.projectFeatures,
            [projectId]: {
              ...prevProj,
              [section]: enabled,
            },
          };
          const shouldSwitchSection =
            !enabled && s.selectedProjectId === projectId && s.activeSection === section;
          return {
            projectFeatures: nextFeatures,
            ...(shouldSwitchSection ? { activeSection: "work-items" as WorkbenchSection } : {}),
          };
        }),
      isProjectFeatureEnabled: (projectId, section) => {
        const map = get().projectFeatures[projectId];
        return map ? map[section] !== false : true;
      },
      applySavedViewToWorkItems: (view) =>
        set({ pendingSavedView: view, activeSection: "work-items" }),
      clearPendingSavedView: () => set({ pendingSavedView: null }),

      setActiveSection: (section) => set({ activeSection: normalizeSection(section) }),
      setSelectedProjectId: (selectedProjectId) =>
        set({ selectedProjectId, selectedEpicId: "", highlightedScreenIds: [], drawer: null }),
      setSelectedEpicId: (selectedEpicId) => set({ selectedEpicId }),
      setHighlightedScreenIds: (highlightedScreenIds) => set({ highlightedScreenIds }),
      openInspector: (screenId, mode = "interact") =>
        set({ inspectorState: { screenId, mode } }),
      closeInspector: () => set({ inspectorState: null }),
      openDrawer: (drawer) => {
        if (typeof window !== "undefined") {
          const url = new URL(window.location.href);
          if (drawer) {
            url.searchParams.set("drawer", `${drawer.type}:${drawer.id}`);
          } else {
            url.searchParams.delete("drawer");
          }
          window.history.replaceState({}, "", url.toString());
        }
        set({ drawer });
      },
    }),
    {
      name: "astmora-studio-v2-workbench",
      partialize: (s) => ({
        theme: s.theme,
        selectedProjectId: s.selectedProjectId,
        selectedEpicId: s.selectedEpicId,
        activeSection: s.activeSection,
      }),
    }
  )
);
