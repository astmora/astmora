export type ActorType = "human" | "agent" | "pat";
export type RoleLevel = "owner" | "admin" | "member" | "viewer" | "guest";

export interface ActorContext {
  actorType: ActorType;
  actorId: string;
  actorName: string;
  handle?: string;
  avatarUrl?: string;
  workspaceId: string;
  role: RoleLevel;
  relation?: string;
  lastDevice?: string;
  ssoAuthenticated?: boolean;
  canWrite?: boolean;
  canAdmin?: boolean;
  agentRunId?: string | null;
}

export interface AuthMeResponse {
  actor: ActorContext;
  ssoAuthenticated?: boolean;
  canWrite?: boolean;
  canAdmin?: boolean;
  mode?: "collab" | "local";
}

export interface StudioMember {
  id: string;
  workspaceId: string;
  handle: string;
  displayName: string;
  avatarUrl?: string;
  role: "owner" | "admin" | "member" | "viewer";
  relation: string;
  lastDevice?: string;
  firstSeenAt: string;
  lastSeenAt: string;
}

export interface Workspace {
  id: string;
  name: string;
  slug: string;
  mode: "local" | "collab";
  createdAt: string;
  updatedAt: string;
}

export interface RuntimeInfo {
  mode: "local" | "collab";
  dbBackend: string;
  blobBackend: string;
  defaultWorkspaceId: string;
  version: string;
  collabEnabled?: boolean;
}

export interface DesignTokens {
  brandColor: string;
  brandSecondary: string;
  surfaceBg: string;
  cardBg: string;
  textPrimary: string;
  textMuted: string;
  radiusPx: number;
  fontScale: number;
  safeAreaBottom: boolean;
}

export interface UserRoleSpec {
  name: string;
  permissions: string[];
}

export interface ProjectMeta {
  id: string;
  workspaceId: string;
  name: string;
  tagline: string;
  platform: "mobile-h5" | "web-saas" | "miniapp" | "desktop" | "cli" | "backend" | "api" | string;
  status: string;
  visibility: string;
  astmoraProjectId: string;
  repoPath: string;
  tokens: DesignTokens;
  userRoles: UserRoleSpec[];
  featureFlags?: Partial<Record<WorkbenchSection, boolean>>;
  deployWebhookUrl?: string;
  hasWebhookSecret?: boolean;
  activeEpicId: string;
  epicIds: string[];
  version: number;
  deletedAt?: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface EpicSummaryItem {
  id: string;
  name: string;
  status: string;
}

export interface ProjectSummary {
  id: string;
  workspaceId: string;
  name: string;
  tagline: string;
  platform: string;
  status: string;
  astmoraProjectId: string;
  repoPath: string;
  brandColor: string;
  brandSecondary: string;
  epicCount: number;
  epicNames: EpicSummaryItem[];
  prdCount: number;
  approvedPrdCount: number;
  screenCount: number;
  staleScreenCount: number;
  openPinCount: number;
  storyDoneCount: number;
  storyTotalCount: number;
  testCaseCount: number;
  testPassedCount: number;
  openBugCount: number;
  workItemCount: number;
  driveFileCount: number;
  updatedAt: string;
}

export interface AuditNote {
  severity: "high" | "medium" | "low";
  message: string;
  suggestion: string;
  resolved: boolean;
}

export type PrdBlockStatus = "draft" | "in_review" | "approved" | "stale" | "superseded";
export type PrdBlockKind = "feature" | "rule" | "edge_case" | "acceptance" | "rfc";

export interface PrdBlock {
  id: string;
  projectId: string;
  epicId: string;
  kind: PrdBlockKind;
  title: string;
  content: string;
  priority: string;
  screenIds: string[];
  status: PrdBlockStatus;
  checked: boolean;
  auditNote?: AuditNote | null;
  reviewNote?: string | null;
  approvedBy?: string | null;
  approvedAt?: string | null;
  version: number;
  deletedAt?: string | null;
}

export interface CustomSection {
  id: string;
  type: string;
  title: string;
  subtitle?: string;
  badge?: string;
  items?: string[];
}

export interface ScreenStates {
  normal: string;
  empty: string;
  loading: string;
  error: string;
}

export interface ScreenRevision {
  version: number;
  note: string;
  at: string;
  htmlBlobSha256?: string | null;
}

export interface ScreenNodeData {
  id: string;
  projectId: string;
  epicId: string;
  boardId?: string;
  title: string;
  route: string;
  viewport: "mobile" | "desktop";
  template: string;
  summary: string;
  x: number;
  y: number;
  linkedBlockIds: string[];
  stale: boolean;
  staleReason?: string | null;
  htmlCode?: string | null;
  imageDataUrl?: string | null;
  htmlBlobSha256?: string | null;
  imageBlobSha256?: string | null;
  states: ScreenStates;
  customSections?: CustomSection[] | null;
  revisions: ScreenRevision[];
  version: number;
  deletedAt?: string | null;
}

export interface FlowEdgeData {
  id: string;
  projectId: string;
  epicId: string;
  boardId?: string;
  source: string;
  target: string;
  label: string;
  condition?: string | null;
}

export type CanvasBoardNodeType = "board" | "folder";
export type CanvasBoardIcon = "canvas" | "prd" | "ui" | "arch" | "meeting" | "folder" | string;

export interface CanvasBoard {
  id: string;
  projectId: string;
  epicId: string;
  parentId?: string | null;
  nodeType: CanvasBoardNodeType;
  name: string;
  icon: CanvasBoardIcon;
  description: string;
  sortOrder: number;
  version: number;
  deletedAt?: string | null;
  createdAt?: string;
  updatedAt?: string;
}

export type CanvasBlockType =
  | "doc"
  | "table"
  | "code"
  | "image"
  | "mermaid"
  | "sticky"
  | "frame";

export interface CanvasBlockDataPayload {
  language?: string;
  columns?: string[];
  rows?: string[][];
  imageUrl?: string;
  imageDataUrl?: string;
  caption?: string;
  naturalWidth?: number;
  naturalHeight?: number;
  [key: string]: unknown;
}

export interface CanvasBlock {
  id: string;
  projectId: string;
  epicId: string;
  boardId?: string;
  blockType: CanvasBlockType;
  title: string;
  x: number;
  y: number;
  width: number;
  height: number;
  zIndex: number;
  color: string;
  content: string;
  data: CanvasBlockDataPayload;
  blobSha256?: string | null;
  imageUrl?: string | null;
  linkedBlockId?: string | null;
  sortOrder?: number;
  version: number;
  deletedAt?: string | null;
  createdAt?: string;
  updatedAt?: string;
}

export interface AnnotationPin {
  id: string;
  projectId: string;
  epicId: string;
  screenId: string;
  xPercent: number;
  yPercent: number;
  authorRole: "pm" | "ui" | "dev" | "qa";
  authorName: string;
  selector?: string | null;
  content: string;
  resolved: boolean;
  linkedBugId?: string | null;
  aiAppliedNote?: string | null;
  createdAt: string;
}

export interface DevStory {
  id: string;
  title: string;
  role: "frontend" | "backend" | "fullstack" | "qa";
  priority: string;
  assignee: string;
  estimateHours: number;
  branchName?: string | null;
  linkedBlockIds: string[];
  linkedScreenIds: string[];
  status: string;
  stale: boolean;
  staleReason?: string | null;
  checklist: string[];
}

export interface BugTicket {
  id: string;
  title: string;
  severity: "blocker" | "critical" | "major" | "minor";
  status: "active" | "confirmed" | "resolved" | "closed";
  linkedBlockId?: string | null;
  linkedStoryId?: string | null;
  linkedScreenId?: string | null;
  linkedPinId?: string | null;
  reporter: string;
  assignee: string;
  reproSteps: string;
  resolutionNote?: string | null;
  createdAt: string;
  updatedAt: string;
}

export type WorkItemType = "story" | "bug" | "task" | "sub_item";

export interface WorkItem {
  id: string;
  projectId: string;
  epicId?: string | null;
  cycleId?: string | null;
  moduleId?: string | null;
  parentId?: string | null;
  sortOrder?: number;
  itemType: WorkItemType;
  title: string;
  description: string;
  role: string;
  priority: string;
  severity?: string | null;
  status: string;
  assignee: string;
  reporter: string;
  estimateHours: number;
  branchName?: string | null;
  prUrl?: string | null;
  startDate?: string | null;
  dueDate?: string | null;
  labels: string[];
  linkedBlockIds: string[];
  linkedScreenIds: string[];
  linkedStoryId?: string | null;
  linkedPinId?: string | null;
  stale: boolean;
  staleReason?: string | null;
  checklist: string[];
  reproSteps: string;
  resolutionNote?: string | null;
  version: number;
  deletedAt?: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface WorkItemRelation {
  id: string;
  projectId: string;
  sourceId: string;
  targetId: string;
  relationType: "blocks" | "blocked_by" | "relates_to" | "duplicate";
  createdAt: string;
}

export interface Module {
  id: string;
  projectId: string;
  name: string;
  description: string;
  lead: string;
  status: "backlog" | "planned" | "active" | "completed" | "paused";
  startDate?: string | null;
  targetDate?: string | null;
  version: number;
  deletedAt?: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface Cycle {
  id: string;
  projectId: string;
  epicId?: string | null;
  name: string;
  description: string;
  status: "draft" | "active" | "completed";
  startDate: string;
  endDate: string;
  version: number;
  deletedAt?: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface CycleBurndownPoint {
  date: string;
  totalItems: number;
  remainingItems: number | null;
  remainingHours: number | null;
  idealHours: number;
}

export interface IntakeItem {
  id: string;
  projectId: string;
  title: string;
  description: string;
  source: "human" | "agent" | "webhook" | "meeting" | "ops_alert";
  status: "pending" | "accepted" | "declined" | "duplicate";
  priority: string;
  linkedWorkItemId?: string | null;
  linkedScreenId?: string | null;
  reporter: string;
  fingerprint?: string;
  occurrenceCount?: number;
  version: number;
  deletedAt?: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface SavedView {
  id: string;
  projectId: string;
  name: string;
  layout: "list" | "kanban" | "table" | "calendar" | "gantt";
  filtersJson: string;
  groupBy: string;
  createdBy: string;
  createdAt: string;
  updatedAt: string;
}

export interface ApiEndpointSpec {
  id?: string;
  method: "GET" | "POST" | "PUT" | "DELETE" | string;
  path: string;
  summary: string;
  idempotent: boolean;
  authRequired: boolean;
  requestExample: string;
  responseExample: string;
}

export interface TestSuite {
  id: string;
  projectId: string;
  parentId?: string | null;
  name: string;
  description: string;
  deletedAt?: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface TestCase {
  id: string;
  projectId: string;
  epicId: string;
  suiteId?: string | null;
  title: string;
  priority: string;
  caseType: string;
  reviewStatus: string;
  linkedBlockId?: string | null;
  linkedScreenId?: string | null;
  linkedApiRequestId?: string | null;
  precondition: string;
  steps: string[];
  expected: string;
  status: "untested" | "passed" | "failed" | "blocked";
  lastRunner?: string | null;
  lastRunAt?: string | null;
  version: number;
  deletedAt?: string | null;
}

export interface TestPlan {
  id: string;
  projectId: string;
  name: string;
  description: string;
  testCaseIds: string[];
  deletedAt?: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface TestRun {
  id: string;
  projectId: string;
  epicId?: string | null;
  testPlanId?: string | null;
  name: string;
  environment: string;
  status: "active" | "completed";
  dueDate?: string | null;
  createdBy: string;
  createdAt: string;
  updatedAt: string;
}

export interface TestRunResult {
  id: string;
  testRunId: string;
  testCaseId: string;
  testCaseTitle: string;
  status: "untested" | "passed" | "failed" | "blocked";
  notes: string;
  runner: string;
  linkedBugId?: string | null;
  updatedAt: string;
}

export interface GateMetrics {
  prdApprovedRatio: number;
  storyDoneRatio: number;
  testPassRatio: number;
  openBlockerBugs: number;
  openTotalBugs: number;
  latestCiStatus?: string | null;
  latestCiPassRatio?: number | null;
  latestCiCoveragePct?: number | null;
}

export interface ReleaseRecord {
  id: string;
  version: string;
  title: string;
  status: string;
  notes: string;
  gateMetrics: GateMetrics;
  deployStatus?: string;
  deployResponse?: string;
  createdAt: string;
}

export interface PipelineConfig {
  projectId: string;
  hasWebhookSecret: boolean;
  webhookSecret: string;
  deployWebhookUrl: string;
}

export interface GitLink {
  id: string;
  projectId: string;
  workItemId: string;
  linkType: "commit" | "pr" | string;
  refId: string;
  title: string;
  url: string;
  author: string;
  branch: string;
  status: string;
  createdAt: string;
}

export interface CiFailedTest {
  name: string;
  message: string;
}

export interface CiReport {
  id: string;
  projectId: string;
  epicId?: string | null;
  suiteName: string;
  branch: string;
  commitSha: string;
  pipelineUrl: string;
  status: "passed" | "failed" | string;
  totalCount: number;
  passedCount: number;
  failedCount: number;
  skippedCount: number;
  coveragePct?: number | null;
  durationMs: number;
  failedTests: CiFailedTest[];
  triggeredBy: string;
  createdAt: string;
}

export interface CycleRetroAction {
  id: string;
  text: string;
  done?: boolean;
  linkedWorkItemId?: string | null;
}

export interface CycleRetro {
  id: string;
  projectId: string;
  cycleId: string;
  wentWell: string[];
  toImprove: string[];
  actionItems: CycleRetroAction[];
  summary: string;
  updatedBy: string;
  updatedAt: string;
}

export interface EngineeringMetrics {
  projectId: string;
  totalWorkItems: number;
  completedWorkItems: number;
  completionRate: number;
  avgLeadTimeHours: number;
  totalReleases: number;
  releasedCount: number;
  gitLinkCount: number;
  ciReportCount: number;
  ciPassRate: number | null;
  avgCoveragePct: number | null;
  totalBugs: number;
  opsAlertBugs: number;
  defectEscapeRate: number;
  weeklyTrend: { week: string; created: number; completed: number; releases: number }[];
}

export interface EpicSnapshot {
  id: string;
  label: string;
  note: string;
  createdAt: string;
  prdBlocks: PrdBlock[];
  tokens: DesignTokens;
  screenCount: number;
}

export interface StudioEpic {
  id: string;
  projectId: string;
  name: string;
  summary: string;
  status: string;
  goals: string[];
  nonGoals: string[];
  stateMachineMermaid: string;
  prdBlocks: PrdBlock[];
  screens: ScreenNodeData[];
  canvasBoards?: CanvasBoard[];
  canvasBlocks?: CanvasBlock[];
  edges: FlowEdgeData[];
  pins: AnnotationPin[];
  stories: DevStory[];
  apiSpecs: ApiEndpointSpec[];
  testCases: TestCase[];
  bugs: BugTicket[];
  releases: ReleaseRecord[];
  snapshots: EpicSnapshot[];
  createdAt: string;
  updatedAt: string;
}

export interface ProjectWorkspaceData {
  project: ProjectMeta;
  epics: StudioEpic[];
}

export interface DriveNode {
  id: string;
  projectId: string;
  parentId?: string | null;
  ancestorPath: string[];
  nodeType: "folder" | "file" | "mount";
  name: string;
  mountLocalPath?: string | null;
  currentVersionId?: string | null;
  currentBlobSha256?: string | null;
  versionCount: number;
  mimeType: string;
  sizeBytes: number;
  createdBy: string;
  version: number;
  deletedAt?: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface DriveFileVersion {
  id: string;
  nodeId: string;
  projectId: string;
  versionNo: number;
  blobSha256: string;
  sizeBytes: number;
  mimeType: string;
  note: string;
  createdBy: string;
  createdAt: string;
}

export interface EntityAttachment {
  id: string;
  projectId: string;
  entityType: "work_item" | "prd_block" | "screen" | "test_case" | "test_run";
  entityId: string;
  driveNodeId: string;
  driveNodeName: string;
  mimeType: string;
  blobSha256?: string | null;
  createdBy: string;
  createdAt: string;
}

export interface ActivityEvent {
  id: string;
  workspaceId: string;
  projectId: string;
  entityType: string;
  entityId: string;
  action: string;
  summary: string;
  actorType: string;
  actorId: string;
  actorName: string;
  agentRunId?: string | null;
  diffBeforeJson?: string | null;
  diffAfterJson?: string | null;
  createdAt: string;
}

export interface Notification {
  id: string;
  workspaceId: string;
  projectId?: string | null;
  recipientId: string;
  title: string;
  body: string;
  entityType?: string | null;
  entityId?: string | null;
  readAt?: string | null;
  createdAt: string;
}

export interface SearchHit {
  entityType: string;
  entityId: string;
  projectId: string;
  title: string;
  snippet: string;
  updatedAt: string;
}

export interface TrashItem {
  entityType: string;
  entityId: string;
  projectId: string;
  title: string;
  deletedAt: string;
}

export interface StudioChangeEvent {
  type: string;
  source: string;
  workspaceId: string;
  projectId: string;
  epicId?: string | null;
  entityType: string;
  entityId: string;
  action: string;
  summary: string;
  timestamp: string;
}

export interface GitStatusReport {
  available: boolean;
  repoPath: string;
  branch?: string | null;
  dirtyFiles: string[];
  recentCommits: { hash: string; subject: string; at: string; author: string }[];
  error?: string | null;
}

export interface MyWorkSnapshot {
  scope?: "mine" | "all";
  assignedCount?: number;
  totalOpenCount?: number;
  assignedWorkItems?: WorkItem[];
  openWorkItems: WorkItem[];
  pendingPrds: PrdBlock[];
  recentAgentActivity: ActivityEvent[];
  notifications: Notification[];
}

export interface EntityComment {
  id: string;
  projectId: string;
  entityType: string;
  entityId: string;
  authorId: string;
  authorName: string;
  authorType: string;
  body: string;
  createdAt: string;
  updatedAt: string;
}

export type WorkbenchSection =
  | "hub"
  | "my-work"
  | "work-items"
  | "cycles"
  | "modules"
  | "intake"
  | "prd"
  | "canvas"
  | "api-specs"
  | "qa";

// Apifox API Management, Mock Server & Automated Testing
export interface ApiKeyValue {
  key: string;
  value: string;
  enabled: boolean;
  description: string;
}

export type ApiAssertionKind =
  | "status_equals"
  | "status_2xx"
  | "body_contains"
  | "json_path_exists"
  | "json_path_equals"
  | "response_time_lt";

export interface ApiAssertion {
  id: string;
  kind: ApiAssertionKind | string;
  target: string;
  expected: string;
  enabled: boolean;
}

export interface ApiExtractor {
  id: string;
  varName: string;
  source: "json_path" | "header" | string;
  expression: string;
  enabled: boolean;
}

export interface ApiEnvironment {
  id: string;
  projectId: string;
  name: string;
  baseUrl: string;
  variables: Record<string, string>;
  isDefault: boolean;
  createdAt: string;
  updatedAt: string;
}

export interface ApiCollection {
  id: string;
  projectId: string;
  parentId?: string | null;
  name: string;
  description: string;
  sortOrder: number;
  deletedAt?: string | null;
  createdAt: string;
  updatedAt: string;
}

export type ApiRequestStatus = "designing" | "developing" | "testing" | "released" | "deprecated";
export type ApiBodyType = "none" | "json" | "raw" | "form-urlencoded";

export interface ApiRequest {
  id: string;
  projectId: string;
  collectionId?: string | null;
  name: string;
  method: string;
  url: string;
  status: ApiRequestStatus | string;
  headers: ApiKeyValue[];
  queryParams: ApiKeyValue[];
  bodyType: ApiBodyType | string;
  bodyContent: string;
  assertions: ApiAssertion[];
  extractors: ApiExtractor[];
  mockEnabled: boolean;
  mockStatus: number;
  mockBody: string;
  description: string;
  linkedBlockId?: string | null;
  deletedAt?: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface TestScenarioStep {
  id: string;
  apiRequestId: string;
  name: string;
  enabled: boolean;
}

export interface TestScenario {
  id: string;
  projectId: string;
  name: string;
  description: string;
  environmentId?: string | null;
  steps: TestScenarioStep[];
  deletedAt?: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface AssertionOutcome {
  assertionId: string;
  kind: string;
  target: string;
  expected: string;
  actual: string;
  passed: boolean;
  message: string;
}

export interface ApiExecutionStepResult {
  stepName: string;
  apiRequestId?: string | null;
  testCaseId?: string | null;
  method: string;
  resolvedUrl: string;
  statusCode: number;
  durationMs: number;
  responseSize: number;
  responseHeaders: Record<string, string>;
  responseBody: string;
  assertions: AssertionOutcome[];
  extractedVars: Record<string, string>;
  passed: boolean;
  error?: string | null;
}

export interface AutomationRun {
  id: string;
  projectId: string;
  targetType: string;
  targetId: string;
  targetName: string;
  environmentId?: string | null;
  environmentName: string;
  status: "passed" | "failed" | string;
  totalCount: number;
  passedCount: number;
  failedCount: number;
  durationMs: number;
  results: ApiExecutionStepResult[];
  triggeredBy: string;
  createdAt: string;
}

export interface ApiRequestHistoryItem {
  id: string;
  projectId: string;
  apiRequestId?: string | null;
  name: string;
  method: string;
  url: string;
  statusCode: number;
  durationMs: number;
  passed: boolean;
  request: Partial<ApiRequest>;
  response: ApiExecutionStepResult;
  executedBy: string;
  createdAt: string;
}

export interface TraceabilityRow {
  blockId: string;
  kind: PrdBlockKind;
  title: string;
  priority: string;
  status: PrdBlockStatus;
  screens: {
    id: string;
    title: string;
    route: string;
    viewport: string;
    stale: boolean;
    openPins: number;
  }[];
  workItems: {
    id: string;
    itemType: string;
    title: string;
    status: string;
    priority: string;
    assignee: string;
    stale: boolean;
  }[];
  apiRequests: {
    id: string;
    method: string;
    name: string;
    url: string;
    status: string;
  }[];
  testCases: {
    id: string;
    title: string;
    status: string;
    priority: string;
  }[];
  gaps: string[];
}

export interface EpicTraceabilityReport {
  projectId: string;
  epicId: string;
  epicName: string;
  summary: {
    totalBlocks: number;
    approvedBlocks: number;
    withScreens: number;
    withWorkItems: number;
    withApis: number;
    withTests: number;
    fullyCovered: number;
    staleCount: number;
    orphanScreens: { id: string; title: string; route: string }[];
    orphanWorkItems: { id: string; title: string; status: string; itemType: string }[];
  };
  rows: TraceabilityRow[];
}
