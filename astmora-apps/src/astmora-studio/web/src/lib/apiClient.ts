import type {
  ActivityEvent,
  AnnotationPin,
  ApiCollection,
  ApiEndpointSpec,
  ApiEnvironment,
  ApiExecutionStepResult,
  ApiRequest,
  ApiRequestHistoryItem,
  AuthMeResponse,
  AutomationRun,
  CanvasBlock,
  CanvasBoard,
  CiReport,
  Cycle,
  CycleBurndownPoint,
  CycleRetro,
  DriveFileVersion,
  DriveNode,
  EngineeringMetrics,
  EntityAttachment,
  EntityComment,
  EpicTraceabilityReport,
  FlowEdgeData,
  GitLink,
  GitStatusReport,
  IntakeItem,
  Module,
  MyWorkSnapshot,
  Notification,
  PipelineConfig,
  PrdBlock,
  PrdBlockStatus,
  ProjectMeta,
  ProjectSummary,
  ProjectWorkspaceData,
  ReleaseRecord,
  RuntimeInfo,
  SavedView,
  ScreenNodeData,
  SearchHit,
  StudioEpic,
  StudioMember,
  TestCase,
  TestPlan,
  TestRun,
  TestRunResult,
  TestScenario,
  TestSuite,
  TrashItem,
  WorkItem,
  WorkItemRelation,
  Workspace,
} from "@/types";

export class HttpError extends Error {
  status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

export function detectAppBasePath(): string {
  if (typeof window === "undefined") return "";
  const pathname = window.location.pathname || "/";
  const m = pathname.match(/^(\/api\/(?:plugins|apps\/workbench)\/[^/]+\/app)(?:\/|$)/);
  if (m) return m[1];
  return "";
}

export function resolveApiUrl(path: string): string {
  const normPath = path.startsWith("/") ? path : `/${path}`;
  const appBase = detectAppBasePath();
  return appBase ? `${appBase}${normPath}` : normPath;
}

export function resolveBlobUrl(sha256: string, downloadName?: string): string {
  const q = downloadName ? `?download=${encodeURIComponent(downloadName)}` : "";
  return resolveApiUrl(`/api/v2/blobs/${encodeURIComponent(sha256)}${q}`);
}

async function request<T>(path: string, init: RequestInit = {}): Promise<T> {
  const headers = new Headers(init.headers);
  if (
    init.body &&
    typeof init.body === "string" &&
    !headers.has("Content-Type")
  ) {
    headers.set("Content-Type", "application/json");
  }

  const resp = await fetch(resolveApiUrl(path), {
    ...init,
    headers,
  });

  if (!resp.ok) {
    let msg = `HTTP ${resp.status}`;
    try {
      const data = await resp.json();
      if (data?.error) msg = String(data.error);
    } catch {
      msg = (await resp.text()) || msg;
    }
    throw new HttpError(resp.status, msg);
  }

  const ct = resp.headers.get("content-type") || "";
  if (ct.includes("application/json")) {
    return (await resp.json()) as T;
  }
  return (await resp.text()) as unknown as T;
}

export const apiClient = {
  // Local Runtime & Workspace
  runtime: () => request<RuntimeInfo>("/api/v2/runtime"),

  health: () => request<{ ok: boolean; mode: string; version: string }>("/api/health"),

  me: () => request<AuthMeResponse>("/api/v2/auth/me"),

  listMembers: () => request<{ members: StudioMember[] }>("/api/v2/members"),

  updateMemberRole: (userId: string, role: "admin" | "member" | "viewer") =>
    request<{ ok: boolean; member: StudioMember }>(
      `/api/v2/members/${encodeURIComponent(userId)}/role`,
      {
        method: "PATCH",
        body: JSON.stringify({ role }),
      }
    ),

  listWorkspaces: () => request<{ workspaces: Workspace[] }>("/api/v2/workspaces"),

  systemBackup: () =>
    request<{ ok: boolean; path: string }>("/api/v2/system/backup", { method: "POST" }),

  // My Work, Notifications, Search
  myWork: (scope?: "mine" | "all" | "auto") =>
    request<MyWorkSnapshot>(
      scope ? `/api/v2/my-work?scope=${encodeURIComponent(scope)}` : "/api/v2/my-work"
    ),

  listNotifications: () => request<{ notifications: Notification[] }>("/api/v2/notifications"),

  markNotificationsRead: (id?: string) =>
    request<{ ok: boolean }>("/api/v2/notifications/read", {
      method: "POST",
      body: JSON.stringify({ id }),
    }),

  search: (q: string, projectId?: string, limit = 30) => {
    const params = new URLSearchParams({ q, limit: String(limit) });
    if (projectId) params.set("projectId", projectId);
    return request<{ hits: SearchHit[] }>(`/api/v2/search?${params.toString()}`);
  },

  // Projects & Epics
  listProjects: () => request<{ projects: ProjectSummary[] }>("/api/projects"),

  createProject: (payload: {
    id?: string;
    name: string;
    tagline?: string;
    platform?: string;
    repoPath?: string;
    astmoraProjectId?: string;
  }) =>
    request<{ workspace: ProjectWorkspaceData; projects: ProjectSummary[] }>("/api/projects", {
      method: "POST",
      body: JSON.stringify(payload),
    }),

  resetProjects: () =>
    request<{ projects: ProjectSummary[] }>("/api/projects", {
      method: "PUT",
      body: JSON.stringify({ action: "reset" }),
    }),

  getWorkspace: (pid: string) => request<ProjectWorkspaceData>(`/api/projects/${pid}`),

  saveProject: (pid: string, project: ProjectMeta) =>
    request<ProjectWorkspaceData>(`/api/projects/${pid}`, {
      method: "PUT",
      body: JSON.stringify({ project }),
    }),

  patchProject: (pid: string, project: ProjectMeta, expectedVersion?: number) =>
    request<{ project: ProjectMeta }>(`/api/v2/projects/${pid}`, {
      method: "PATCH",
      body: JSON.stringify({ project, expectedVersion }),
    }),

  deleteProject: (pid: string) =>
    request<{ projects: ProjectSummary[] }>(`/api/projects/${pid}`, { method: "DELETE" }),

  createEpic: (pid: string, payload: { id?: string; name: string; summary?: string }) =>
    request<ProjectWorkspaceData>(`/api/projects/${pid}/epics`, {
      method: "POST",
      body: JSON.stringify(payload),
    }),

  saveEpic: (pid: string, epic: StudioEpic) =>
    request<ProjectWorkspaceData>(`/api/projects/${pid}/epics`, {
      method: "PUT",
      body: JSON.stringify({ epic }),
    }),

  deleteEpic: (pid: string, epicId: string) =>
    request<ProjectWorkspaceData>(`/api/projects/${pid}/epics?epicId=${encodeURIComponent(epicId)}`, {
      method: "DELETE",
    }),

  auditEpic: (pid: string, eid: string) =>
    request<{ issueCount: number; summary: string; workspace: ProjectWorkspaceData }>(
      `/api/projects/${pid}/epics/${eid}/audit`,
      { method: "POST" }
    ),

  // Bundle, Readable Export, Push / Pull, Git, Activity, Undo, Trash
  downloadBundleUrl: (pid: string) => resolveApiUrl(`/api/v2/projects/${pid}/bundle`),
  downloadReadableExportUrl: (pid: string) =>
    resolveApiUrl(`/api/v2/projects/${pid}/readable-export`),

  importBundle: async (file: File) => {
    const buf = await file.arrayBuffer();
    const resp = await fetch(resolveApiUrl("/api/v2/projects/import-bundle"), {
      method: "POST",
      headers: { "Content-Type": "application/gzip" },
      body: buf,
    });
    if (!resp.ok) throw new HttpError(resp.status, await resp.text());
    return (await resp.json()) as { ok: boolean; project: ProjectMeta };
  },

  gitStatus: (pid: string) => request<GitStatusReport>(`/api/v2/projects/${pid}/git-status`),

  getPipelineConfig: (pid: string) =>
    request<PipelineConfig>(`/api/v2/projects/${pid}/pipeline-config`),

  rotateWebhookSecret: (pid: string) =>
    request<{ projectId: string; webhookSecret: string; hasWebhookSecret: boolean }>(
      `/api/v2/projects/${pid}/pipeline-config/rotate-secret`,
      { method: "POST" }
    ),

  listGitLinks: (pid: string, workItemId?: string) => {
    const qs = workItemId ? `?workItemId=${encodeURIComponent(workItemId)}` : "";
    return request<{ links: GitLink[] }>(`/api/v2/projects/${pid}/git-links${qs}`);
  },

  triggerGitWebhook: (pid: string, payload: Record<string, unknown>) =>
    request<{
      ok: boolean;
      branch: string;
      processedEvents: number;
      linkedWorkItems: string[];
      transitions: { workItemId: string; from: string; to: string; reason: string }[];
    }>(`/api/v2/projects/${pid}/git-webhook`, {
      method: "POST",
      body: JSON.stringify(payload),
    }),

  listCiReports: (pid: string, limit = 25) =>
    request<{ reports: CiReport[] }>(`/api/v2/projects/${pid}/ci-reports?limit=${limit}`),

  ingestCiReport: (
    pid: string,
    payload: {
      epicId?: string;
      suiteName?: string;
      branch?: string;
      commitSha?: string;
      pipelineUrl?: string;
      totalCount?: number;
      passedCount?: number;
      failedCount?: number;
      skippedCount?: number;
      coveragePct?: number | null;
      durationMs?: number;
      junitXml?: string;
      failedTests?: { name: string; message: string }[];
    }
  ) =>
    request<{ report: CiReport }>(`/api/v2/projects/${pid}/ci-reports`, {
      method: "POST",
      body: JSON.stringify(payload),
    }),

  generateChangelog: (pid: string, eid: string, version?: string) => {
    const qs = version ? `?version=${encodeURIComponent(version)}` : "";
    return request<{ markdown: string }>(
      `/api/v2/projects/${pid}/epics/${eid}/changelog${qs}`
    );
  },

  triggerOpsAlert: (pid: string, payload: Record<string, unknown>) =>
    request<{
      deduplicated: boolean;
      occurrenceCount: number;
      intake?: IntakeItem;
      workItem?: WorkItem | null;
    }>(`/api/v2/projects/${pid}/ops-webhook`, {
      method: "POST",
      body: JSON.stringify(payload),
    }),

  getCycleRetro: (pid: string, cid: string) =>
    request<{ retro: CycleRetro }>(`/api/v2/projects/${pid}/cycles/${cid}/retro`),

  upsertCycleRetro: (pid: string, cid: string, payload: Partial<CycleRetro>) =>
    request<{ retro: CycleRetro }>(`/api/v2/projects/${pid}/cycles/${cid}/retro`, {
      method: "POST",
      body: JSON.stringify(payload),
    }),

  getEngineeringMetrics: (pid: string) =>
    request<EngineeringMetrics>(`/api/v2/projects/${pid}/metrics`),

  listActivity: (pid: string, limit = 50, actorType?: string) => {
    const params = new URLSearchParams({ limit: String(limit) });
    if (actorType) params.set("actorType", actorType);
    return request<{ events: ActivityEvent[] }>(
      `/api/v2/projects/${pid}/activity?${params.toString()}`
    );
  },

  undoAgentRun: (pid: string, runId: string) =>
    request<{ ok: boolean; reverted: number }>(
      `/api/v2/projects/${pid}/agent-runs/${encodeURIComponent(runId)}/undo`,
      { method: "POST" }
    ),

  listTrash: (pid: string) => request<{ items: TrashItem[] }>(`/api/v2/projects/${pid}/trash`),

  restoreTrash: (pid: string, entityType: string, entityId: string) =>
    request<{ ok: boolean }>(`/api/v2/projects/${pid}/trash/restore`, {
      method: "POST",
      body: JSON.stringify({ entityType, entityId }),
    }),

  // PRD, Snapshots, Canvas Screens, Edges, Pins, API Specs
  upsertPrdBlock: (pid: string, eid: string, block: PrdBlock) =>
    request<{ block: PrdBlock }>(`/api/v2/projects/${pid}/epics/${eid}/prd-blocks`, {
      method: "POST",
      body: JSON.stringify(block),
    }),

  transitionPrdStatus: (
    pid: string,
    eid: string,
    bid: string,
    status: PrdBlockStatus,
    reviewNote?: string
  ) =>
    request<{ block: PrdBlock }>(
      `/api/v2/projects/${pid}/epics/${eid}/prd-blocks/${bid}/status`,
      { method: "PATCH", body: JSON.stringify({ status, reviewNote }) }
    ),

  deletePrdBlock: (pid: string, eid: string, bid: string) =>
    request<{ ok: boolean }>(`/api/v2/projects/${pid}/epics/${eid}/prd-blocks/${bid}`, {
      method: "DELETE",
    }),

  reorderPrdBlocks: (pid: string, eid: string, orderedIds: string[]) =>
    request<{ prdBlocks: PrdBlock[] }>(
      `/api/v2/projects/${pid}/epics/${eid}/prd-blocks/reorder`,
      { method: "POST", body: JSON.stringify({ orderedIds }) }
    ),

  getTraceability: (pid: string, eid: string) =>
    request<EpicTraceabilityReport>(`/api/v2/projects/${pid}/epics/${eid}/traceability`),

  createSnapshot: (pid: string, eid: string, label: string, note: string) =>
    request<{ snapshot: unknown }>(`/api/v2/projects/${pid}/epics/${eid}/snapshots`, {
      method: "POST",
      body: JSON.stringify({ label, note }),
    }),

  createRelease: (
    pid: string,
    eid: string,
    payload: {
      version: string;
      title: string;
      status?: string;
      notes?: string;
      autoChangelog?: boolean;
      triggerDeploy?: boolean;
      forceOverride?: boolean;
      overrideReason?: string;
    }
  ) =>
    request<{ release: ReleaseRecord }>(`/api/v2/projects/${pid}/epics/${eid}/releases`, {
      method: "POST",
      body: JSON.stringify(payload),
    }),

  upsertScreen: (pid: string, eid: string, screen: ScreenNodeData, revisionNote?: string) =>
    request<{ screen: ScreenNodeData }>(`/api/v2/projects/${pid}/epics/${eid}/screens`, {
      method: "POST",
      body: JSON.stringify({ screen, revisionNote }),
    }),

  updateScreenPositions: (
    pid: string,
    eid: string,
    positions: { id: string; x: number; y: number }[]
  ) =>
    request<{ updated: number }>(`/api/v2/projects/${pid}/epics/${eid}/screens/positions`, {
      method: "POST",
      body: JSON.stringify({ positions }),
    }),

  deleteScreen: (pid: string, eid: string, sid: string) =>
    request<{ ok: boolean }>(`/api/v2/projects/${pid}/epics/${eid}/screens/${sid}`, {
      method: "DELETE",
    }),

  rollbackScreen: (pid: string, eid: string, sid: string, targetVersion: number) =>
    request<{ screen: ScreenNodeData }>(
      `/api/v2/projects/${pid}/epics/${eid}/screens/${sid}/rollback`,
      { method: "POST", body: JSON.stringify({ targetVersion }) }
    ),

  upsertEdge: (pid: string, eid: string, edge: FlowEdgeData) =>
    request<{ edge: FlowEdgeData }>(`/api/v2/projects/${pid}/epics/${eid}/edges`, {
      method: "POST",
      body: JSON.stringify(edge),
    }),

  deleteEdge: (pid: string, eid: string, edgeId: string) =>
    request<{ ok: boolean; id: string }>(
      `/api/v2/projects/${pid}/epics/${eid}/edges/${encodeURIComponent(edgeId)}`,
      { method: "DELETE" }
    ),

  listCanvasBoards: (pid: string, eid: string) =>
    request<{ canvasBoards: CanvasBoard[] }>(
      `/api/v2/projects/${pid}/epics/${eid}/boards`
    ),

  upsertCanvasBoard: (pid: string, eid: string, board: Partial<CanvasBoard>) =>
    request<{ board: CanvasBoard }>(`/api/v2/projects/${pid}/epics/${eid}/boards`, {
      method: "POST",
      body: JSON.stringify({ board }),
    }),

  deleteCanvasBoard: (pid: string, eid: string, boardId: string) =>
    request<{ ok: boolean; id: string }>(
      `/api/v2/projects/${pid}/epics/${eid}/boards/${encodeURIComponent(boardId)}`,
      { method: "DELETE" }
    ),

  listCanvasBlocks: (pid: string, eid: string, boardId?: string) => {
    const qs = boardId ? `?boardId=${encodeURIComponent(boardId)}` : "";
    return request<{ canvasBlocks: CanvasBlock[] }>(
      `/api/v2/projects/${pid}/epics/${eid}/canvas-blocks${qs}`
    );
  },

  upsertCanvasBlock: (pid: string, eid: string, block: Partial<CanvasBlock> & { imageDataUrl?: string }) =>
    request<{ block: CanvasBlock }>(`/api/v2/projects/${pid}/epics/${eid}/canvas-blocks`, {
      method: "POST",
      body: JSON.stringify({ block }),
    }),

  updateCanvasBlockLayout: (
    pid: string,
    eid: string,
    items: { id: string; x?: number; y?: number; width?: number; height?: number; zIndex?: number }[]
  ) =>
    request<{ updated: number }>(
      `/api/v2/projects/${pid}/epics/${eid}/canvas-blocks/layout`,
      { method: "POST", body: JSON.stringify({ items }) }
    ),

  deleteCanvasBlock: (pid: string, eid: string, blockId: string) =>
    request<{ ok: boolean; id: string }>(
      `/api/v2/projects/${pid}/epics/${eid}/canvas-blocks/${encodeURIComponent(blockId)}`,
      { method: "DELETE" }
    ),

  upsertPin: (pid: string, eid: string, pin: AnnotationPin) =>
    request<{ pin: AnnotationPin }>(`/api/v2/projects/${pid}/epics/${eid}/pins`, {
      method: "POST",
      body: JSON.stringify(pin),
    }),

  resolvePin: (pid: string, eid: string, pinId: string, appliedNote: string) =>
    request<{ pin: AnnotationPin }>(
      `/api/v2/projects/${pid}/epics/${eid}/pins/${pinId}/resolve`,
      { method: "POST", body: JSON.stringify({ appliedNote }) }
    ),

  upsertApiSpec: (pid: string, eid: string, spec: ApiEndpointSpec) =>
    request<{ spec: ApiEndpointSpec }>(`/api/v2/projects/${pid}/epics/${eid}/api-specs`, {
      method: "POST",
      body: JSON.stringify(spec),
    }),

  // Work Items, Relations, Modules, Cycles, Intake, Saved Views
  listWorkItems: (
    pid: string,
    filters?: { epicId?: string; cycleId?: string; moduleId?: string; itemType?: string }
  ) => {
    const params = new URLSearchParams();
    if (filters?.epicId) params.set("epicId", filters.epicId);
    if (filters?.cycleId) params.set("cycleId", filters.cycleId);
    if (filters?.moduleId) params.set("moduleId", filters.moduleId);
    if (filters?.itemType) params.set("itemType", filters.itemType);
    const qs = params.toString();
    return request<{ workItems: WorkItem[] }>(
      `/api/v2/projects/${pid}/work-items${qs ? `?${qs}` : ""}`
    );
  },

  upsertWorkItem: (pid: string, item: WorkItem) =>
    request<{ workItem: WorkItem }>(`/api/v2/projects/${pid}/work-items`, {
      method: "POST",
      body: JSON.stringify(item),
    }),

  patchWorkItem: (pid: string, wid: string, workItem: WorkItem, expectedVersion?: number) =>
    request<{ workItem: WorkItem }>(`/api/v2/projects/${pid}/work-items/${wid}`, {
      method: "PATCH",
      body: JSON.stringify({ workItem, expectedVersion }),
    }),

  deleteWorkItem: (pid: string, wid: string) =>
    request<{ ok: boolean }>(`/api/v2/projects/${pid}/work-items/${wid}`, { method: "DELETE" }),

  reorderWorkItems: (pid: string, orderedIds: { id: string; sortOrder: number }[] | string[]) =>
    request<{ updated: number }>(`/api/v2/projects/${pid}/work-items/reorder`, {
      method: "POST",
      body: JSON.stringify({ orderedIds }),
    }),

  listRelations: (pid: string, wid: string) =>
    request<{ relations: WorkItemRelation[] }>(
      `/api/v2/projects/${pid}/work-items/${wid}/relations`
    ),

  addRelation: (
    pid: string,
    wid: string,
    targetId: string,
    relationType: WorkItemRelation["relationType"]
  ) =>
    request<{ relation: WorkItemRelation }>(
      `/api/v2/projects/${pid}/work-items/${wid}/relations`,
      { method: "POST", body: JSON.stringify({ targetId, relationType }) }
    ),

  deleteRelation: (pid: string, wid: string, relId: string) =>
    request<{ ok: boolean }>(
      `/api/v2/projects/${pid}/work-items/${wid}/relations/${encodeURIComponent(relId)}`,
      { method: "DELETE" }
    ),

  listModules: (pid: string) => request<{ modules: Module[] }>(`/api/v2/projects/${pid}/modules`),
  upsertModule: (pid: string, mod: Module) =>
    request<{ module: Module }>(`/api/v2/projects/${pid}/modules`, {
      method: "POST",
      body: JSON.stringify(mod),
    }),
  deleteModule: (pid: string, mid: string) =>
    request<{ ok: boolean }>(`/api/v2/projects/${pid}/modules/${mid}`, {
      method: "DELETE",
    }),

  listCycles: (pid: string) => request<{ cycles: Cycle[] }>(`/api/v2/projects/${pid}/cycles`),
  upsertCycle: (pid: string, cycle: Cycle) =>
    request<{ cycle: Cycle }>(`/api/v2/projects/${pid}/cycles`, {
      method: "POST",
      body: JSON.stringify(cycle),
    }),
  deleteCycle: (pid: string, cid: string) =>
    request<{ ok: boolean }>(`/api/v2/projects/${pid}/cycles/${cid}`, {
      method: "DELETE",
    }),
  cycleBurndown: (pid: string, cid: string) =>
    request<{ burndown: CycleBurndownPoint[] }>(
      `/api/v2/projects/${pid}/cycles/${cid}/burndown`
    ),
  rolloverCycle: (pid: string, cid: string, targetCycleId: string) =>
    request<{ ok: boolean; moved: number }>(
      `/api/v2/projects/${pid}/cycles/${cid}/rollover`,
      { method: "POST", body: JSON.stringify({ targetCycleId }) }
    ),

  // Comments
  listComments: (pid: string, entityType?: string, entityId?: string) => {
    const params = new URLSearchParams();
    if (entityType) params.set("entityType", entityType);
    if (entityId) params.set("entityId", entityId);
    const qs = params.toString();
    return request<{ comments: EntityComment[] }>(
      `/api/v2/projects/${pid}/comments${qs ? `?${qs}` : ""}`
    );
  },
  createComment: (
    pid: string,
    payload: { entityType: string; entityId: string; body: string }
  ) =>
    request<{ comment: EntityComment }>(`/api/v2/projects/${pid}/comments`, {
      method: "POST",
      body: JSON.stringify(payload),
    }),

  listIntake: (pid: string) => request<{ intake: IntakeItem[] }>(`/api/v2/projects/${pid}/intake`),
  upsertIntake: (pid: string, item: IntakeItem) =>
    request<{ intake: IntakeItem }>(`/api/v2/projects/${pid}/intake`, {
      method: "POST",
      body: JSON.stringify(item),
    }),
  triageIntake: (
    pid: string,
    iid: string,
    payload: {
      decision: "accept" | "decline" | "duplicate";
      itemType?: string;
      epicId?: string;
      cycleId?: string;
      moduleId?: string;
    }
  ) =>
    request<{ intake: IntakeItem; workItem?: WorkItem }>(
      `/api/v2/projects/${pid}/intake/${iid}/triage`,
      { method: "POST", body: JSON.stringify(payload) }
    ),

  listSavedViews: (pid: string) =>
    request<{ views: SavedView[] }>(`/api/v2/projects/${pid}/saved-views`),
  upsertSavedView: (pid: string, view: SavedView) =>
    request<{ view: SavedView }>(`/api/v2/projects/${pid}/saved-views`, {
      method: "POST",
      body: JSON.stringify(view),
    }),
  deleteSavedView: (pid: string, vid: string) =>
    request<{ ok: boolean }>(`/api/v2/projects/${pid}/saved-views/${vid}`, { method: "DELETE" }),

  // 4-Layer QA
  listTestSuites: (pid: string) =>
    request<{ suites: TestSuite[] }>(`/api/v2/projects/${pid}/test-suites`),
  upsertTestSuite: (pid: string, suite: TestSuite) =>
    request<{ suite: TestSuite }>(`/api/v2/projects/${pid}/test-suites`, {
      method: "POST",
      body: JSON.stringify(suite),
    }),
  deleteTestSuite: (pid: string, sid: string) =>
    request<{ ok: boolean }>(`/api/v2/projects/${pid}/test-suites/${sid}`, {
      method: "DELETE",
    }),

  listTestCases: (pid: string) =>
    request<{ testCases: TestCase[] }>(`/api/v2/projects/${pid}/test-cases`),
  upsertTestCase: (pid: string, tc: TestCase) =>
    request<{ testCase: TestCase }>(`/api/v2/projects/${pid}/test-cases`, {
      method: "POST",
      body: JSON.stringify(tc),
    }),
  deleteTestCase: (pid: string, tid: string) =>
    request<{ ok: boolean }>(`/api/v2/projects/${pid}/test-cases/${tid}`, {
      method: "DELETE",
    }),

  listTestPlans: (pid: string) =>
    request<{ plans: TestPlan[] }>(`/api/v2/projects/${pid}/test-plans`),
  upsertTestPlan: (pid: string, plan: TestPlan) =>
    request<{ plan: TestPlan }>(`/api/v2/projects/${pid}/test-plans`, {
      method: "POST",
      body: JSON.stringify(plan),
    }),
  deleteTestPlan: (pid: string, tpid: string) =>
    request<{ ok: boolean }>(`/api/v2/projects/${pid}/test-plans/${tpid}`, {
      method: "DELETE",
    }),

  // Apifox API Collections, Environments, Scenarios & Automation Runner
  listApiEnvironments: (pid: string) =>
    request<{ environments: ApiEnvironment[] }>(`/api/v2/projects/${pid}/api-environments`),
  upsertApiEnvironment: (pid: string, environment: ApiEnvironment) =>
    request<{ environment: ApiEnvironment }>(`/api/v2/projects/${pid}/api-environments`, {
      method: "POST",
      body: JSON.stringify(environment),
    }),
  deleteApiEnvironment: (pid: string, eid: string) =>
    request<{ ok: boolean }>(`/api/v2/projects/${pid}/api-environments/${eid}`, {
      method: "DELETE",
    }),

  listApiCollections: (pid: string) =>
    request<{ collections: ApiCollection[] }>(`/api/v2/projects/${pid}/api-collections`),
  upsertApiCollection: (pid: string, collection: ApiCollection) =>
    request<{ collection: ApiCollection }>(`/api/v2/projects/${pid}/api-collections`, {
      method: "POST",
      body: JSON.stringify(collection),
    }),
  deleteApiCollection: (pid: string, cid: string) =>
    request<{ ok: boolean }>(`/api/v2/projects/${pid}/api-collections/${cid}`, {
      method: "DELETE",
    }),

  listApiRequests: (pid: string) =>
    request<{ requests: ApiRequest[] }>(`/api/v2/projects/${pid}/api-requests`),
  upsertApiRequest: (pid: string, reqBody: ApiRequest) =>
    request<{ request: ApiRequest }>(`/api/v2/projects/${pid}/api-requests`, {
      method: "POST",
      body: JSON.stringify(reqBody),
    }),
  deleteApiRequest: (pid: string, rid: string) =>
    request<{ ok: boolean }>(`/api/v2/projects/${pid}/api-requests/${rid}`, {
      method: "DELETE",
    }),
  executeApiRequest: (pid: string, reqBody: ApiRequest, environmentId?: string | null) =>
    request<{ result: ApiExecutionStepResult }>(`/api/v2/projects/${pid}/api-execute`, {
      method: "POST",
      body: JSON.stringify({ request: reqBody, environmentId: environmentId || undefined }),
    }),

  listApiHistory: (pid: string, limit = 30) =>
    request<{ history: ApiRequestHistoryItem[] }>(
      `/api/v2/projects/${pid}/api-history?limit=${limit}`
    ),

  clearApiHistory: (pid: string) =>
    request<{ ok: boolean }>(`/api/v2/projects/${pid}/api-history`, { method: "DELETE" }),

  listTestScenarios: (pid: string) =>
    request<{ scenarios: TestScenario[] }>(`/api/v2/projects/${pid}/test-scenarios`),
  upsertTestScenario: (pid: string, scenario: TestScenario) =>
    request<{ scenario: TestScenario }>(`/api/v2/projects/${pid}/test-scenarios`, {
      method: "POST",
      body: JSON.stringify(scenario),
    }),
  deleteTestScenario: (pid: string, sid: string) =>
    request<{ ok: boolean }>(`/api/v2/projects/${pid}/test-scenarios/${sid}`, {
      method: "DELETE",
    }),

  listAutomationRuns: (pid: string) =>
    request<{ runs: AutomationRun[] }>(`/api/v2/projects/${pid}/automation/runs`),
  runAutomation: (
    pid: string,
    payload: {
      targetType: "api_collection" | "test_scenario" | "test_suite" | "test_plan" | "test_case";
      targetId: string;
      environmentId?: string | null;
    }
  ) =>
    request<{ run: AutomationRun }>(`/api/v2/projects/${pid}/automation/run`, {
      method: "POST",
      body: JSON.stringify(payload),
    }),

  listTestRuns: (pid: string) => request<{ runs: TestRun[] }>(`/api/v2/projects/${pid}/test-runs`),
  createTestRun: (
    pid: string,
    payload: { epicId?: string; testPlanId?: string; name: string; environment: string; dueDate?: string }
  ) =>
    request<{ run: TestRun; results: TestRunResult[] }>(`/api/v2/projects/${pid}/test-runs`, {
      method: "POST",
      body: JSON.stringify(payload),
    }),
  getTestRunResults: (pid: string, rid: string) =>
    request<{ results: TestRunResult[] }>(`/api/v2/projects/${pid}/test-runs/${rid}`),
  recordTestRunResult: (
    pid: string,
    rid: string,
    payload: { testCaseId: string; status: string; notes: string; linkedBugId?: string }
  ) =>
    request<{ result: TestRunResult }>(`/api/v2/projects/${pid}/test-runs/${rid}/results`, {
      method: "POST",
      body: JSON.stringify(payload),
    }),

  // Entity Attachments (upload + link)
  uploadDriveFile: async (
    pid: string,
    file: File | Blob,
    filename: string,
    parentId?: string | null,
    note?: string
  ) => {
    const form = new FormData();
    if (parentId) form.append("parentId", parentId);
    if (note) form.append("note", note);
    form.append("filename", filename);
    form.append("file", file, filename);

    const resp = await fetch(resolveApiUrl(`/api/v2/projects/${pid}/drive/upload`), {
      method: "POST",
      body: form,
    });
    if (!resp.ok) throw new HttpError(resp.status, await resp.text());
    return (await resp.json()) as { node: DriveNode; version: DriveFileVersion };
  },

  listAttachments: (pid: string, entityType: string, entityId: string) =>
    request<{ attachments: EntityAttachment[] }>(
      `/api/v2/projects/${pid}/attachments?entityType=${encodeURIComponent(
        entityType
      )}&entityId=${encodeURIComponent(entityId)}`
    ),

  addAttachment: (pid: string, entityType: string, entityId: string, driveNodeId: string) =>
    request<{ attachment: EntityAttachment }>(`/api/v2/projects/${pid}/attachments`, {
      method: "POST",
      body: JSON.stringify({ entityType, entityId, driveNodeId }),
    }),
};
