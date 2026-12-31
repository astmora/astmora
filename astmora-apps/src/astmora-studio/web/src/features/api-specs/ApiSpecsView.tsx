import { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Check,
  ChevronDown,
  ChevronRight,
  Code2,
  Copy,
  Download,
  FileText,
  FlaskConical,
  Folder,
  FolderPlus,
  GitBranch,
  Globe,
  History,
  KeyRound,
  Pencil,
  Play,
  Plus,
  RefreshCw,
  Search,
  Send,
  Sparkles,
  Trash2,
  Upload,
  Webhook,
} from "lucide-react";
import {
  AutomationReportCard,
  AutomationStepDetails,
  formatPrettyJson,
  METHOD_BADGE_COLORS,
} from "@/components/AutomationReportCard";
import { CommentsPanel } from "@/components/CommentsPanel";
import { MarkdownView } from "@/components/MarkdownView";
import { EmptyState, ModalShell, PageHeader } from "@/components/ui";
import { apiClient, resolveApiUrl } from "@/lib/apiClient";
import { formatShortTime, exportEpicHandoffMarkdown } from "@/lib/studioHelpers";
import { confirmDialog, notifyToast } from "@/stores/feedbackStore";
import { useWorkbenchStore } from "@/stores/workbenchStore";
import type {
  ApiAssertion,
  ApiCollection,
  ApiEnvironment,
  ApiExecutionStepResult,
  ApiExtractor,
  ApiKeyValue,
  ApiRequest,
  AutomationRun,
} from "@/types";

const STATUS_DOT: Record<string, string> = {
  designing: "bg-slate-400",
  developing: "bg-sky-500",
  testing: "bg-amber-500",
  released: "bg-emerald-500",
  deprecated: "bg-rose-400",
};

const EMPTY_REQUEST = (projectId: string, collectionId?: string | null): ApiRequest => {
  const now = new Date().toISOString();
  return {
    id: `API-${Date.now().toString(36).toUpperCase()}`,
    projectId,
    collectionId: collectionId ?? null,
    name: "新建 HTTP 接口",
    method: "GET",
    url: "/api/health",
    status: "developing",
    headers: [],
    queryParams: [],
    bodyType: "none",
    bodyContent: "",
    assertions: [
      {
        id: `asrt-${Date.now().toString(36)}`,
        kind: "status_2xx",
        target: "",
        expected: "2xx",
        enabled: true,
      },
    ],
    extractors: [],
    mockEnabled: false,
    mockStatus: 200,
    mockBody: '{\n  "ok": true,\n  "traceId": "{{$uuid}}"\n}',
    description: "",
    linkedBlockId: null,
    createdAt: now,
    updatedAt: now,
  };
};

function buildCurlCommand(req: ApiRequest, baseUrl?: string): string {
  const resolved = req.url.startsWith("http")
    ? req.url
    : `${(baseUrl || "http://127.0.0.1:3740").replace(/\/$/, "")}${
        req.url.startsWith("/") ? "" : "/"
      }${req.url}`;
  const qs = req.queryParams
    .filter((p) => p.enabled && p.key.trim())
    .map((p) => `${encodeURIComponent(p.key)}=${encodeURIComponent(p.value)}`)
    .join("&");
  const fullUrl = qs ? `${resolved}${resolved.includes("?") ? "&" : "?"}${qs}` : resolved;
  const parts = [`curl -X ${req.method} '${fullUrl}'`];
  for (const h of req.headers.filter((x) => x.enabled && x.key.trim())) {
    parts.push(`  -H '${h.key}: ${h.value}'`);
  }
  if (req.bodyType !== "none" && req.bodyContent.trim()) {
    parts.push(`  -d '${req.bodyContent.replace(/'/g, "'\\''")}'`);
  }
  return parts.join(" \\\n");
}

function tokenizeShellArgs(input: string): string[] {
  const cleaned = input.replace(/\\\r?\n/g, " ");
  const tokens: string[] = [];
  let cur = "";
  let quote: "'" | '"' | null = null;
  let escaping = false;

  for (let i = 0; i < cleaned.length; i += 1) {
    const ch = cleaned[i];
    if (escaping) {
      cur += ch;
      escaping = false;
      continue;
    }
    if (quote === "'") {
      if (ch === "'") quote = null;
      else cur += ch;
      continue;
    }
    if (quote === '"') {
      if (ch === "\\") {
        escaping = true;
      } else if (ch === '"') {
        quote = null;
      } else {
        cur += ch;
      }
      continue;
    }
    if (ch === "\\") {
      escaping = true;
      continue;
    }
    if (ch === "'" || ch === '"') {
      quote = ch;
      continue;
    }
    if (/\s/.test(ch)) {
      if (cur.length > 0) {
        tokens.push(cur);
        cur = "";
      }
      continue;
    }
    cur += ch;
  }
  if (cur.length > 0) tokens.push(cur);
  return tokens;
}

function parseCurlCommand(raw: string): {
  method: string;
  url: string;
  headers: ApiKeyValue[];
  queryParams: ApiKeyValue[];
  bodyType: ApiRequest["bodyType"];
  bodyContent: string;
} {
  const tokens = tokenizeShellArgs(raw.trim());
  let method = "";
  let forceGet = false;
  let rawUrl = "";
  const headers: ApiKeyValue[] = [];
  const dataParts: string[] = [];
  let formEncoded = false;

  for (let i = 0; i < tokens.length; i += 1) {
    const tok = tokens[i];
    if (i === 0 && tok.toLowerCase() === "curl") continue;
    if (tok === "-X" || tok === "--request") {
      method = (tokens[++i] || "GET").toUpperCase();
    } else if (tok.startsWith("-X") && tok.length > 2) {
      method = tok.slice(2).toUpperCase();
    } else if (tok === "-G" || tok === "--get") {
      forceGet = true;
    } else if (tok === "-H" || tok === "--header") {
      const h = tokens[++i] || "";
      const sep = h.indexOf(":");
      if (sep > 0) {
        headers.push({
          key: h.slice(0, sep).trim(),
          value: h.slice(sep + 1).trim(),
          enabled: true,
          description: "",
        });
      }
    } else if (
      tok === "-d" ||
      tok === "--data" ||
      tok === "--data-raw" ||
      tok === "--data-binary" ||
      tok === "--data-ascii"
    ) {
      dataParts.push(tokens[++i] ?? "");
    } else if (tok === "--data-urlencode") {
      formEncoded = true;
      dataParts.push(tokens[++i] ?? "");
    } else if (tok === "--url") {
      rawUrl = tokens[++i] ?? rawUrl;
    } else if (tok === "-u" || tok === "--user") {
      const creds = tokens[++i] ?? "";
      headers.push({
        key: "Authorization",
        value: `Basic ${btoa(creds)}`,
        enabled: true,
        description: "from -u",
      });
    } else if (!tok.startsWith("-") && !rawUrl && (/^https?:\/\//i.test(tok) || tok.startsWith("/"))) {
      rawUrl = tok;
    }
  }

  const queryParams: ApiKeyValue[] = [];
  let cleanUrl = rawUrl || "/api/health";
  const qIdx = cleanUrl.indexOf("?");
  if (qIdx >= 0) {
    const qs = cleanUrl.slice(qIdx + 1);
    cleanUrl = cleanUrl.slice(0, qIdx);
    const sp = new URLSearchParams(qs);
    sp.forEach((value, key) => {
      queryParams.push({ key, value, enabled: true, description: "" });
    });
  }

  const joinedData = dataParts.join("&");
  let finalMethod = forceGet ? "GET" : method || (joinedData ? "POST" : "GET");
  let bodyType: ApiRequest["bodyType"] = "none";
  let bodyContent = "";

  if (forceGet && joinedData) {
    const sp = new URLSearchParams(joinedData);
    sp.forEach((value, key) => queryParams.push({ key, value, enabled: true, description: "" }));
  } else if (joinedData) {
    const ct = headers.find((h) => h.key.toLowerCase() === "content-type")?.value.toLowerCase() || "";
    if (formEncoded || ct.includes("x-www-form-urlencoded")) {
      bodyType = "form-urlencoded";
    } else if (ct.includes("json") || /^\s*[{[]/.test(joinedData)) {
      bodyType = "json";
    } else {
      bodyType = "raw";
    }
    bodyContent = joinedData;
  }

  return { method: finalMethod, url: cleanUrl, headers, queryParams, bodyType, bodyContent };
}

function synthesizeExampleFromSchema(
  schema: Record<string, unknown> | undefined,
  schemas: Record<string, Record<string, unknown>>,
  depth = 0
): unknown {
  if (!schema || depth > 5) return {};
  if (typeof schema.$ref === "string") {
    const refName = schema.$ref.split("/").pop() || "";
    return synthesizeExampleFromSchema(schemas[refName], schemas, depth + 1);
  }
  if (schema.example !== undefined) return schema.example;
  if (schema.default !== undefined) return schema.default;
  const typ = schema.type;
  if (typ === "object" || schema.properties) {
    const props = (schema.properties as Record<string, Record<string, unknown>>) || {};
    const out: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(props)) {
      out[k] = synthesizeExampleFromSchema(v, schemas, depth + 1);
    }
    return out;
  }
  if (typ === "array") {
    return [
      synthesizeExampleFromSchema(
        schema.items as Record<string, unknown> | undefined,
        schemas,
        depth + 1
      ),
    ];
  }
  if (typ === "integer" || typ === "number") return 0;
  if (typ === "boolean") return true;
  if (Array.isArray(schema.enum) && schema.enum.length > 0) return schema.enum[0];
  return "";
}

function buildMockUrl(projectId: string, reqUrl: string): string {
  const clean = reqUrl
    .trim()
    .replace(/^\{\{baseUrl\}\}/, "")
    .replace(/^https?:\/\/[^/]+/, "")
    .replace(new RegExp(`^/?api/mock/${projectId}/?`), "")
    .replace(/^\/+/, "");
  return `${window.location.origin}${resolveApiUrl(`/api/mock/${projectId}/${clean || "mock-endpoint"}`)}`;
}

export function ApiSpecsView() {
  const qc = useQueryClient();
  const projectId = useWorkbenchStore((s) => s.selectedProjectId);
  const epicId = useWorkbenchStore((s) => s.selectedEpicId);
  const canWrite = useWorkbenchStore((s) => s.canWrite);
  const openDrawer = useWorkbenchStore((s) => s.openDrawer);

  const [mainTab, setMainTab] = useState<"apifox" | "git">("apifox");
  const [reqMode, setReqMode] = useState<"run" | "doc" | "mock">("run");
  const [reqSubTab, setReqSubTab] = useState<
    "params" | "auth" | "headers" | "body" | "assertions" | "extractors"
  >("params");
  const [historyOpen, setHistoryOpen] = useState(false);

  const [selectedEnvId, setSelectedEnvId] = useState<string>("");
  const [selectedRequestId, setSelectedRequestId] = useState<string>("");
  const [draft, setDraft] = useState<ApiRequest | null>(null);
  const [expandedColls, setExpandedColls] = useState<Record<string, boolean>>({});
  const [treeSearch, setTreeSearch] = useState("");
  const [methodFilter, setMethodFilter] = useState("ALL");

  const [executing, setExecuting] = useState(false);
  const [liveResult, setLiveResult] = useState<ApiExecutionStepResult | null>(null);
  const [batchRunReport, setBatchRunReport] = useState<AutomationRun | null>(null);

  // Modals
  const [collModalOpen, setCollModalOpen] = useState(false);
  const [editingColl, setEditingColl] = useState<ApiCollection | null>(null);
  const [collParentId, setCollParentId] = useState<string | null>(null);
  const [collName, setCollName] = useState("");

  const [envModalOpen, setEnvModalOpen] = useState(false);
  const [editingEnv, setEditingEnv] = useState<ApiEnvironment | null>(null);
  const [envName, setEnvName] = useState("");
  const [envBaseUrl, setEnvBaseUrl] = useState("http://127.0.0.1:3740");
  const [envVarsText, setEnvVarsText] = useState("{}");

  const [importModalOpen, setImportModalOpen] = useState(false);
  const [importKind, setImportKind] = useState<"curl" | "openapi">("curl");
  const [importRaw, setImportRaw] = useState("");

  // Handoff & Git tab state
  const [copied, setCopied] = useState(false);
  const [webhookMode, setWebhookMode] = useState<"push" | "pr_open" | "pr_merge">("push");
  const [webhookMsg, setWebhookMsg] = useState("feat: sync order api [WI-1]");
  const [webhookRes, setWebhookRes] = useState<string | null>(null);

  const { data: workspace } = useQuery({
    queryKey: ["workspace", projectId],
    queryFn: () => apiClient.getWorkspace(projectId),
    enabled: Boolean(projectId),
  });

  const { data: envData } = useQuery({
    queryKey: ["apifox", projectId, "envs"],
    queryFn: () => apiClient.listApiEnvironments(projectId),
    enabled: Boolean(projectId),
  });

  const { data: collData } = useQuery({
    queryKey: ["apifox", projectId, "colls"],
    queryFn: () => apiClient.listApiCollections(projectId),
    enabled: Boolean(projectId),
  });

  const { data: reqData } = useQuery({
    queryKey: ["apifox", projectId, "reqs"],
    queryFn: () => apiClient.listApiRequests(projectId),
    enabled: Boolean(projectId),
  });

  const { data: historyData } = useQuery({
    queryKey: ["apiHistory", projectId],
    queryFn: () => apiClient.listApiHistory(projectId, 30),
    enabled: Boolean(projectId && mainTab === "apifox"),
  });
  const apiHistory = historyData?.history ?? [];

  const { data: gitStatus, refetch: refetchGit } = useQuery({
    queryKey: ["gitStatus", projectId],
    queryFn: () => apiClient.gitStatus(projectId),
    enabled: Boolean(projectId && mainTab === "git"),
  });

  const { data: gitLinksData } = useQuery({
    queryKey: ["gitLinks", projectId],
    queryFn: () => apiClient.listGitLinks(projectId),
    enabled: Boolean(projectId && mainTab === "git"),
  });
  const gitLinks = gitLinksData?.links ?? [];

  const envs = envData?.environments ?? [];
  const collections = collData?.collections ?? [];
  const requests = reqData?.requests ?? [];

  const activeEnv =
    envs.find((e) => e.id === selectedEnvId) ?? envs.find((e) => e.isDefault) ?? envs[0] ?? null;

  // Keep selected request hydrated into editable draft
  useEffect(() => {
    if (!requests.length) {
      setDraft(null);
      return;
    }
    const target =
      (selectedRequestId && requests.find((r) => r.id === selectedRequestId)) || requests[0];
    if (target) {
      setSelectedRequestId(target.id);
      setDraft(target);
      setLiveResult(null);
    }
  }, [projectId, requests.length, selectedRequestId]);

  const activeEpic =
    workspace?.epics.find((e) => e.id === (epicId || workspace.project.activeEpicId)) ??
    workspace?.epics[0];

  const filteredRequests = useMemo(() => {
    const q = treeSearch.trim().toLowerCase();
    return requests.filter((r) => {
      if (methodFilter !== "ALL" && r.method !== methodFilter) return false;
      if (
        q &&
        !r.name.toLowerCase().includes(q) &&
        !r.url.toLowerCase().includes(q) &&
        !r.method.toLowerCase().includes(q)
      ) {
        return false;
      }
      return true;
    });
  }, [requests, treeSearch, methodFilter]);

  const selectedSaved = useMemo(
    () => (draft ? requests.find((r) => r.id === draft.id) ?? null : null),
    [draft, requests]
  );

  const isDraftDirty = useMemo(() => {
    if (!draft || !selectedSaved) return false;
    return JSON.stringify(draft) !== JSON.stringify(selectedSaved);
  }, [draft, selectedSaved]);

  const selectRequestSafely = async (target: ApiRequest) => {
    if (draft?.id === target.id) return;
    if (isDraftDirty) {
      const ok = await confirmDialog({
        title: "当前接口有未保存修改",
        description: `切换到「${target.name}」将丢失当前接口的未保存配置，是否继续？`,
        confirmLabel: "放弃修改并切换",
        danger: true,
      });
      if (!ok) return;
    }
    setSelectedRequestId(target.id);
    setDraft(target);
    setLiveResult(null);
  };

  useEffect(() => {
    if (mainTab !== "apifox" || !draft) return;
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "s") {
        e.preventDefault();
        if (canWrite) void handleSaveDraft();
      } else if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
        e.preventDefault();
        void handleExecuteDraft();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  if (!workspace || !activeEpic) {
    return (
      <EmptyState
        icon={<Code2 className="w-5 h-5" />}
        title="未选择项目或迭代"
        description="请选择项目进入接口调试、Mock 网关与自动化测试台。"
      />
    );
  }

  const refreshApifox = async () => {
    await qc.invalidateQueries({ queryKey: ["apifox", projectId] });
  };

  const notify = (msg: string, tone: "info" | "success" | "error" = "success") => {
    notifyToast(msg, tone);
  };

  const handleSaveDraft = async (override?: ApiRequest): Promise<ApiRequest | null> => {
    const payload = override ?? draft;
    if (!payload) return null;
    try {
      const res = await apiClient.upsertApiRequest(projectId, payload);
      setDraft(res.request);
      setSelectedRequestId(res.request.id);
      await refreshApifox();
      notify(`接口 ${res.request.method} ${res.request.url} 已保存`, "success");
      return res.request;
    } catch (err) {
      notify(err instanceof Error ? err.message : "保存接口失败", "error");
      return null;
    }
  };

  const handleExecuteDraft = async (customUrl?: string) => {
    if (!draft) return;
    setExecuting(true);
    try {
      const targetReq = customUrl ? { ...draft, url: customUrl } : draft;
      const res = await apiClient.executeApiRequest(projectId, targetReq, activeEnv?.id);
      setLiveResult(res.result);
      await qc.invalidateQueries({ queryKey: ["apiHistory", projectId] });
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err));
    } finally {
      setExecuting(false);
    }
  };

  const handleRunCollection = async (col: ApiCollection) => {
    try {
      const res = await apiClient.runAutomation(projectId, {
        targetType: "api_collection",
        targetId: col.id,
        environmentId: activeEnv?.id,
      });
      setBatchRunReport(res.run);
      await qc.invalidateQueries({ queryKey: ["automation", projectId] });
    } catch (err) {
      notify(err instanceof Error ? err.message : String(err));
    }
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
      epicId: activeEpic.id,
      itemType: "bug",
      title: `[API 断言失败] ${step.method} ${step.stepName}`,
      description: `请求 URL：${step.resolvedUrl}\nHTTP 状态：${step.statusCode} · 耗时 ${step.durationMs}ms\n\n失败断言：\n${failedMsgs || step.error || "接口返回异常"}`,
      role: "backend",
      priority: "P0",
      severity: "major",
      status: "active",
      assignee: "后端研发",
      reporter: "接口调试",
      estimateHours: 2,
      labels: ["api-failure"],
      linkedBlockIds: [],
      linkedScreenIds: [],
      stale: false,
      checklist: [`修复 ${step.method} ${step.resolvedUrl} 并复跑断言`],
      reproSteps: `POST /api-execute ${step.resolvedUrl}`,
      version: 1,
      createdAt: now,
      updatedAt: now,
    });
    await qc.invalidateQueries({ queryKey: ["workItems", projectId] });
    openDrawer({ type: "work_item", id: res.workItem.id });
    notify(`已转成缺陷工单 ${res.workItem.id}`);
  };

  const handleExportOpenApi = () => {
    const paths: Record<string, Record<string, unknown>> = {};
    for (const r of requests) {
      const p = r.url.replace(/^\{\{baseUrl\}\}/, "").split("?")[0] || "/";
      const m = r.method.toLowerCase();
      paths[p] = paths[p] || {};
      const parameters = [
        ...r.queryParams
          .filter((q) => q.enabled && q.key.trim())
          .map((q) => ({
            name: q.key.trim(),
            in: "query",
            required: false,
            description: q.description || "",
            schema: { type: "string", example: q.value },
          })),
        ...r.headers
          .filter((h) => h.enabled && h.key.trim() && h.key.toLowerCase() !== "content-type")
          .map((h) => ({
            name: h.key.trim(),
            in: "header",
            required: false,
            description: h.description || "",
            schema: { type: "string", example: h.value },
          })),
      ];

      let parsedBody: unknown = r.bodyContent;
      if (r.bodyType === "json" && r.bodyContent.trim()) {
        try {
          parsedBody = JSON.parse(r.bodyContent);
        } catch {
          parsedBody = r.bodyContent;
        }
      }
      let parsedMock: unknown = undefined;
      if (r.mockBody?.trim()) {
        try {
          parsedMock = JSON.parse(r.mockBody);
        } catch {
          parsedMock = r.mockBody;
        }
      }

      const op: Record<string, unknown> = {
        summary: r.name,
        description: r.description || undefined,
        ...(parameters.length ? { parameters } : {}),
        ...(r.bodyType !== "none" && r.bodyContent.trim()
          ? {
              requestBody: {
                required: true,
                content: {
                  [r.bodyType === "form-urlencoded"
                    ? "application/x-www-form-urlencoded"
                    : r.bodyType === "raw"
                    ? "text/plain"
                    : "application/json"]: {
                    example: parsedBody,
                  },
                },
              },
            }
          : {}),
        responses: {
          [String(r.mockStatus || 200)]: {
            description: "Success",
            ...(parsedMock !== undefined
              ? {
                  content: {
                    "application/json": {
                      example: parsedMock,
                    },
                  },
                }
              : {}),
          },
        },
      };
      paths[p][m] = op;
    }
    const spec = {
      openapi: "3.0.3",
      info: { title: `${workspace.project.name} API`, version: "2.3.0" },
      servers: activeEnv?.baseUrl ? [{ url: activeEnv.baseUrl, description: activeEnv.name }] : [],
      paths,
    };
    const blob = new Blob([JSON.stringify(spec, null, 2)], { type: "application/json" });
    const a = document.createElement("a");
    a.href = URL.createObjectURL(blob);
    a.download = `${workspace.project.id}-openapi.json`;
    a.click();
    notify("已导出完整 OpenAPI 3.0 JSON（含 servers / parameters / requestBody / examples）");
  };

  const handleImportSubmit = async () => {
    const raw = importRaw.trim();
    if (!raw) return;
    const now = new Date().toISOString();

    if (importKind === "curl") {
      const parsed = parseCurlCommand(raw);
      const newReq: ApiRequest = {
        ...EMPTY_REQUEST(projectId, collections[0]?.id ?? null),
        name: `${parsed.method} ${parsed.url.slice(0, 36)}`,
        method: parsed.method,
        url: parsed.url,
        headers: parsed.headers,
        queryParams: parsed.queryParams,
        bodyType: parsed.bodyType,
        bodyContent: parsed.bodyContent,
        createdAt: now,
        updatedAt: now,
      };
      const saved = await apiClient.upsertApiRequest(projectId, newReq);
      setSelectedRequestId(saved.request.id);
      setDraft(saved.request);
      setImportRaw("");
      setImportModalOpen(false);
      await refreshApifox();
      notify(`已从 cURL 导入接口：${parsed.method} ${parsed.url}`);
      return;
    }

    try {
      const doc = JSON.parse(raw) as {
        info?: { title?: string };
        servers?: { url?: string; description?: string }[];
        components?: { schemas?: Record<string, Record<string, unknown>> };
        paths?: Record<
          string,
          Record<
            string,
            {
              summary?: string;
              description?: string;
              parameters?: {
                name?: string;
                in?: string;
                description?: string;
                example?: unknown;
                schema?: Record<string, unknown>;
              }[];
              requestBody?: {
                content?: Record<
                  string,
                  {
                    example?: unknown;
                    examples?: Record<string, { value?: unknown }>;
                    schema?: Record<string, unknown>;
                  }
                >;
              };
              responses?: Record<
                string,
                {
                  content?: Record<
                    string,
                    {
                      example?: unknown;
                      examples?: Record<string, { value?: unknown }>;
                      schema?: Record<string, unknown>;
                    }
                  >;
                }
              >;
            }
          >
        >;
      };
      if (!doc.paths) {
        notify("JSON 中缺少 paths 字段");
        return;
      }
      const schemas = doc.components?.schemas ?? {};
      const serverUrl = doc.servers?.[0]?.url?.trim();
      if (serverUrl && !envs.some((e) => e.baseUrl === serverUrl)) {
        await apiClient.upsertApiEnvironment(projectId, {
          id: `ENV-${Date.now().toString(36).toUpperCase()}`,
          projectId,
          name: doc.servers?.[0]?.description || `${doc.info?.title || "OpenAPI"} Server`,
          baseUrl: serverUrl,
          variables: {},
          isDefault: envs.length === 0,
          createdAt: now,
          updatedAt: now,
        });
      }
      const col = await apiClient.upsertApiCollection(projectId, {
        id: `COL-${Date.now().toString(36).toUpperCase()}`,
        projectId,
        parentId: null,
        name: doc.info?.title || "OpenAPI 导入集合",
        description: "从 OpenAPI 3.0 JSON 导入",
        sortOrder: collections.length + 1,
        createdAt: now,
        updatedAt: now,
      });
      let imported = 0;
      for (const [p, methods] of Object.entries(doc.paths)) {
        const pathParams = Array.isArray((methods as { parameters?: unknown[] }).parameters)
          ? ((methods as { parameters: NonNullable<typeof methods[string]["parameters"]> }).parameters)
          : [];
        for (const [m, op] of Object.entries(methods)) {
          const upper = m.toUpperCase();
          if (!["GET", "POST", "PUT", "PATCH", "DELETE"].includes(upper) || !op) continue;
          const allParams = [...pathParams, ...(op.parameters ?? [])];
          const queryParams: ApiKeyValue[] = allParams
            .filter((prm) => prm?.in === "query" && prm.name)
            .map((prm) => ({
              key: prm.name!,
              value: String(
                prm.example ??
                  prm.schema?.example ??
                  prm.schema?.default ??
                  ""
              ),
              enabled: true,
              description: prm.description || "",
            }));
          const headers: ApiKeyValue[] = allParams
            .filter((prm) => prm?.in === "header" && prm.name)
            .map((prm) => ({
              key: prm.name!,
              value: String(prm.example ?? prm.schema?.example ?? ""),
              enabled: true,
              description: prm.description || "",
            }));

          let bodyType: ApiRequest["bodyType"] = "none";
          let bodyContent = "";
          const reqContent = op.requestBody?.content;
          if (reqContent) {
            const jsonMedia =
              reqContent["application/json"] ||
              Object.entries(reqContent).find(([k]) => k.includes("json"))?.[1];
            const formMedia = reqContent["application/x-www-form-urlencoded"];
            if (jsonMedia) {
              bodyType = "json";
              const ex =
                jsonMedia.example ??
                Object.values(jsonMedia.examples ?? {})[0]?.value ??
                synthesizeExampleFromSchema(jsonMedia.schema, schemas);
              bodyContent = JSON.stringify(ex, null, 2);
            } else if (formMedia) {
              bodyType = "form-urlencoded";
              const ex =
                formMedia.example ?? synthesizeExampleFromSchema(formMedia.schema, schemas);
              if (ex && typeof ex === "object") {
                bodyContent = new URLSearchParams(
                  Object.entries(ex as Record<string, unknown>).map(([k, v]) => [k, String(v ?? "")])
                ).toString();
              }
            }
          }

          let mockStatus = 200;
          let mockBody = '{\n  "ok": true\n}';
          const respEntry =
            op.responses?.["200"]
              ? ["200", op.responses["200"]]
              : op.responses?.["201"]
              ? ["201", op.responses["201"]]
              : Object.entries(op.responses ?? {}).find(([code]) => /^2\d\d$/.test(code));
          if (respEntry) {
            mockStatus = Number(respEntry[0]) || 200;
            const respObj = respEntry[1] as NonNullable<typeof op.responses>[string];
            const respMedia =
              respObj?.content?.["application/json"] ||
              Object.values(respObj?.content ?? {})[0];
            if (respMedia) {
              const ex =
                respMedia.example ??
                Object.values(respMedia.examples ?? {})[0]?.value ??
                synthesizeExampleFromSchema(respMedia.schema, schemas);
              mockBody = JSON.stringify(ex, null, 2);
            }
          }

          await apiClient.upsertApiRequest(projectId, {
            ...EMPTY_REQUEST(projectId, col.collection.id),
            id: `API-${Date.now().toString(36).toUpperCase()}-${imported}`,
            name: op.summary || `${upper} ${p}`,
            method: upper,
            url: p,
            headers,
            queryParams,
            bodyType,
            bodyContent,
            mockStatus,
            mockBody,
            description: op.description || "",
          });
          imported += 1;
        }
      }
      setImportRaw("");
      setImportModalOpen(false);
      await refreshApifox();
      notify(`已导入 OpenAPI 集合共 ${imported} 个接口（含参数、请求体与响应示例）`);
    } catch {
      notify("OpenAPI JSON 解析失败，请检查格式");
    }
  };

  const renderCollectionTree = (parentId: string | null, depth = 0) => {
    const subColls = collections.filter((c) => (c.parentId ?? null) === parentId);
    return subColls.map((col) => {
      const isExpanded = expandedColls[col.id] ?? true;
      const directReqs = filteredRequests.filter((r) => r.collectionId === col.id);
      return (
        <div key={col.id} className="space-y-0.5">
          <div
            style={{ paddingLeft: `${8 + depth * 12}px` }}
            className="group flex items-center justify-between gap-1 pr-1.5 py-1.5 rounded-lg hover:bg-black/[0.04] text-[12.5px]"
          >
            <button
              type="button"
              onClick={() =>
                setExpandedColls((p) => ({ ...p, [col.id]: !(p[col.id] ?? true) }))
              }
              className="flex items-center gap-1.5 min-w-0 flex-1 text-left font-medium"
            >
              {isExpanded ? (
                <ChevronDown className="w-3.5 h-3.5 text-[var(--muted)] shrink-0" />
              ) : (
                <ChevronRight className="w-3.5 h-3.5 text-[var(--muted)] shrink-0" />
              )}
              <Folder className="w-3.5 h-3.5 text-amber-500 shrink-0" />
              <span className="truncate">{col.name}</span>
            </button>
            <div className="opacity-0 group-hover:opacity-100 flex items-center gap-0.5 shrink-0">
              <button
                type="button"
                title="运行整组 API 集合"
                onClick={() => handleRunCollection(col)}
                className="p-1 rounded hover:bg-[var(--accent-soft)] text-[var(--accent)]"
              >
                <Play className="w-3 h-3" />
              </button>
              <button
                type="button"
                title="在该目录下新建接口"
                onClick={async () => {
                  const created = await handleSaveDraft(EMPTY_REQUEST(projectId, col.id));
                  if (created) setExpandedColls((p) => ({ ...p, [col.id]: true }));
                }}
                className="p-1 rounded hover:bg-black/5 text-[var(--muted)]"
              >
                <Plus className="w-3 h-3" />
              </button>
              <button
                type="button"
                title="新建子目录"
                onClick={() => {
                  setEditingColl(null);
                  setCollParentId(col.id);
                  setCollName("");
                  setCollModalOpen(true);
                }}
                className="p-1 rounded hover:bg-black/5 text-[var(--muted)]"
              >
                <FolderPlus className="w-3 h-3" />
              </button>
              <button
                type="button"
                title="编辑目录"
                onClick={() => {
                  setEditingColl(col);
                  setCollParentId(col.parentId ?? null);
                  setCollName(col.name);
                  setCollModalOpen(true);
                }}
                className="p-1 rounded hover:bg-black/5 text-[var(--muted)]"
              >
                <Pencil className="w-3 h-3" />
              </button>
              <button
                type="button"
                title="删除目录"
                onClick={async () => {
                  const ok = await confirmDialog({
                    title: `删除接口目录「${col.name}」`,
                    description: "目录将被移入回收站，其下的接口将保留在未分组列表中。",
                    confirmLabel: "确认删除",
                    danger: true,
                  });
                  if (!ok) return;
                  await apiClient.deleteApiCollection(projectId, col.id);
                  await refreshApifox();
                  notify(`已删除目录「${col.name}」`, "success");
                }}
                className="p-1 rounded hover:bg-rose-500/10 text-rose-600 dark:text-rose-400"
              >
                <Trash2 className="w-3 h-3" />
              </button>
            </div>
          </div>

          {isExpanded && (
            <div className="space-y-0.5">
              {renderCollectionTree(col.id, depth + 1)}
              {directReqs.map((r) => {
                const active = draft?.id === r.id;
                return (
                  <div
                    key={r.id}
                    style={{ paddingLeft: `${26 + depth * 12}px` }}
                    onClick={() => void selectRequestSafely(r)}
                    className={`group cursor-pointer pr-2 py-1.5 rounded-lg flex items-center justify-between gap-1.5 text-[12px] transition ${
                      active
                        ? "bg-[var(--accent-soft)] text-[var(--accent)] font-semibold"
                        : "hover:bg-black/[0.04]"
                    }`}
                  >
                    <div className="flex items-center gap-1.5 min-w-0">
                      <span
                        className={`px-1 py-0.2 rounded font-mono text-[9.5px] font-bold border shrink-0 ${
                          METHOD_BADGE_COLORS[r.method] ?? "bg-[var(--surface-subtle)]"
                        }`}
                      >
                        {r.method.slice(0, 3)}
                      </span>
                      <span className="truncate">{r.name}</span>
                    </div>
                    <span
                      className={`w-1.5 h-1.5 rounded-full shrink-0 ${
                        STATUS_DOT[r.status] ?? "bg-slate-400"
                      }`}
                    />
                  </div>
                );
              })}
            </div>
          )}
        </div>
      );
    });
  };

  const ungroupedReqs = filteredRequests.filter(
    (r) => !r.collectionId || !collections.some((c) => c.id === r.collectionId)
  );
  const handoffMd = exportEpicHandoffMarkdown(workspace, activeEpic, requests);

  return (
    <div className="h-full flex flex-col">
      <PageHeader
        icon={<Code2 className="w-4 h-4" />}
        title="接口管理与调试"
        count={requests.length}
        subtitle="接口目录树 · 环境变量与断言调试 · 本地 Mock 网关 · OpenAPI 与 Git 联动"
        tabs={
          <div className="inline-flex rounded-lg border border-[var(--line)] bg-[var(--surface-subtle)] p-0.5 text-[12px]">
            {[
              { id: "apifox" as const, label: `接口集合与调试 (${requests.length})` },
              { id: "git" as const, label: "研发交付单 & Git" },
            ].map((t) => (
              <button
                key={t.id}
                type="button"
                onClick={() => setMainTab(t.id)}
                className={`px-3 py-1 rounded-md transition ${
                  mainTab === t.id
                    ? "bg-[var(--panel)] text-[var(--text)] font-medium shadow-xs"
                    : "text-[var(--muted)] hover:text-[var(--text)]"
                }`}
              >
                {t.label}
              </button>
            ))}
          </div>
        }
        actions={
          mainTab === "apifox" ? (
            <div className="flex items-center gap-2 flex-wrap">
              <div className="flex items-center gap-1 rounded-lg border border-[var(--line)] bg-[var(--panel)] px-2 h-8">
                <Globe className="w-3.5 h-3.5 text-[var(--accent)]" />
                <select
                  value={activeEnv?.id ?? ""}
                  onChange={(e) => setSelectedEnvId(e.target.value)}
                  className="bg-transparent text-[12px] font-medium outline-none max-w-[160px]"
                >
                  {envs.length === 0 ? (
                    <option value="">默认环境</option>
                  ) : (
                    envs.map((ev) => (
                      <option key={ev.id} value={ev.id}>
                        {ev.name}
                      </option>
                    ))
                  )}
                </select>
                {canWrite && (
                  <button
                    type="button"
                    onClick={() => {
                      setEditingEnv(activeEnv);
                      setEnvName(activeEnv?.name ?? "本地开发环境");
                      setEnvBaseUrl(activeEnv?.baseUrl ?? "http://127.0.0.1:3740");
                      setEnvVarsText(JSON.stringify(activeEnv?.variables ?? {}, null, 2));
                      setEnvModalOpen(true);
                    }}
                    title="管理环境与变量"
                    className="p-0.5 text-[var(--muted)] hover:text-[var(--text)]"
                  >
                    <Pencil className="w-3 h-3" />
                  </button>
                )}
              </div>
              {canWrite && (
                <button
                  type="button"
                  onClick={() => setImportModalOpen(true)}
                  className="studio-btn-secondary"
                >
                  <Upload className="w-3.5 h-3.5" />
                  导入 cURL / OpenAPI
                </button>
              )}
              <button
                type="button"
                onClick={() => setHistoryOpen((v) => !v)}
                className={`studio-btn-secondary ${
                  historyOpen
                    ? "!border-[var(--accent)] !text-[var(--accent)] !bg-[var(--accent-soft)]"
                    : ""
                }`}
              >
                <History className="w-3.5 h-3.5" />
                调试历史 ({apiHistory.length})
              </button>
              <button
                type="button"
                onClick={handleExportOpenApi}
                className="studio-btn-secondary"
              >
                <Download className="w-3.5 h-3.5" />
                导出 OpenAPI
              </button>
            </div>
          ) : (
            <button
              type="button"
              onClick={async () => {
                await navigator.clipboard.writeText(handoffMd);
                setCopied(true);
                notify("已复制研发交付单 Markdown", "success");
                setTimeout(() => setCopied(false), 2000);
              }}
              className="studio-btn-primary"
            >
              {copied ? <Check className="w-3.5 h-3.5" /> : <Copy className="w-3.5 h-3.5" />}
              {copied ? "已复制交付单" : "复制研发交付单 Markdown"}
            </button>
          )
        }
      />

      {mainTab === "apifox" && (
        <div className="flex-1 min-h-0 flex">
          {/* Left Recursive Collection & Request Tree */}
          <aside className="w-[276px] shrink-0 border-r border-[var(--line)] bg-[var(--sidebar-bg)] flex flex-col">
            <div className="p-2.5 border-b border-[var(--line)] space-y-2">
              <div className="flex items-center gap-1.5">
                <div className="relative flex-1">
                  <Search className="w-3.5 h-3.5 text-[var(--muted)] absolute left-2 top-1/2 -translate-y-1/2" />
                  <input
                    value={treeSearch}
                    onChange={(e) => setTreeSearch(e.target.value)}
                    placeholder="过滤接口名称或 URL..."
                    className="studio-input !h-7 !pl-7 w-full !text-[11.5px]"
                  />
                </div>
                <select
                  value={methodFilter}
                  onChange={(e) => setMethodFilter(e.target.value)}
                  className="studio-select !h-7 !text-[11px] !px-2"
                >
                  <option value="ALL">ALL</option>
                  <option value="GET">GET</option>
                  <option value="POST">POST</option>
                  <option value="PUT">PUT</option>
                  <option value="DELETE">DEL</option>
                </select>
              </div>
              <div className="grid grid-cols-2 gap-1.5">
                <button
                  type="button"
                  onClick={() => {
                    setEditingColl(null);
                    setCollParentId(null);
                    setCollName("");
                    setCollModalOpen(true);
                  }}
                  className="studio-btn-secondary !h-7 !text-[11.5px]"
                >
                  <FolderPlus className="w-3.5 h-3.5 text-amber-500" />
                  + 目录
                </button>
                <button
                  type="button"
                  onClick={() => handleSaveDraft(EMPTY_REQUEST(projectId, collections[0]?.id ?? null))}
                  className="studio-btn-primary !h-7 !text-[11.5px]"
                >
                  <Plus className="w-3.5 h-3.5" />
                  + 新建接口
                </button>
              </div>
            </div>

            <div className="flex-1 overflow-y-auto p-2 space-y-1">
              {renderCollectionTree(null, 0)}

              {ungroupedReqs.length > 0 && (
                <div className="pt-2 space-y-0.5">
                  <div className="px-2 text-[10.5px] font-semibold text-[var(--muted)]">
                    未分组接口
                  </div>
                  {ungroupedReqs.map((r) => (
                    <button
                      key={r.id}
                      type="button"
                      onClick={() => void selectRequestSafely(r)}
                      className={`w-full px-2.5 py-1.5 rounded-lg flex items-center gap-1.5 text-[12px] text-left ${
                        draft?.id === r.id
                          ? "bg-[var(--accent-soft)] text-[var(--accent)] font-semibold"
                          : "hover:bg-black/[0.04]"
                      }`}
                    >
                      <span
                        className={`px-1 rounded font-mono text-[9.5px] font-bold border ${
                          METHOD_BADGE_COLORS[r.method] ?? "bg-[var(--surface-subtle)]"
                        }`}
                      >
                        {r.method.slice(0, 3)}
                      </span>
                      <span className="truncate">{r.name}</span>
                    </button>
                  ))}
                </div>
              )}
            </div>
          </aside>

          {/* Right Apifox Workspace */}
          <div className="flex-1 min-w-0 overflow-y-auto p-5 space-y-4">
            {historyOpen && (
              <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] overflow-hidden">
                <div className="px-4 py-2.5 border-b border-[var(--line)] bg-[var(--surface-subtle)] flex items-center justify-between text-[12px]">
                  <span className="font-semibold flex items-center gap-1.5">
                    <History className="w-3.5 h-3.5 text-[var(--accent)]" />
                    最近单接口调试历史（保留最近 50 条 · 点击即可回放响应）
                  </span>
                  <div className="flex items-center gap-2">
                    {canWrite && apiHistory.length > 0 && (
                      <button
                        type="button"
                        onClick={async () => {
                          await apiClient.clearApiHistory(projectId);
                          await qc.invalidateQueries({ queryKey: ["apiHistory", projectId] });
                          notify("已清空调试历史", "success");
                        }}
                        className="text-[11.5px] text-rose-600 dark:text-rose-400 hover:underline"
                      >
                        清空历史
                      </button>
                    )}
                    <button
                      type="button"
                      onClick={() => setHistoryOpen(false)}
                      className="studio-btn-ghost !h-6 !px-2 !text-[11px]"
                    >
                      收起
                    </button>
                  </div>
                </div>
                {apiHistory.length === 0 ? (
                  <div className="py-6 text-center text-[12px] text-[var(--muted)]">
                    暂无调试记录，发送任意接口请求后将自动保存历史以便对比与回放。
                  </div>
                ) : (
                  <div className="divide-y divide-[var(--line)] max-h-60 overflow-y-auto text-[12px]">
                    {apiHistory.map((h) => (
                      <div
                        key={h.id}
                        className="px-4 py-2 flex items-center justify-between gap-3 hover:bg-[var(--surface-subtle)]/60"
                      >
                        <div className="flex items-center gap-2 min-w-0 flex-1">
                          <span
                            className={`px-1.5 py-0.5 rounded border font-mono text-[10px] font-bold shrink-0 ${
                              METHOD_BADGE_COLORS[h.method] ?? "bg-[var(--surface-subtle)]"
                            }`}
                          >
                            {h.method}
                          </span>
                          <span
                            className={`font-mono text-[11px] font-semibold shrink-0 ${
                              h.passed ? "text-emerald-600 dark:text-emerald-400" : "text-rose-600 dark:text-rose-400"
                            }`}
                          >
                            {h.statusCode || "ERR"}
                          </span>
                          <span className="truncate font-medium">{h.name || h.url}</span>
                          <span className="font-mono text-[11px] text-[var(--muted)] truncate hidden lg:inline">
                            {h.url}
                          </span>
                        </div>
                        <div className="flex items-center gap-2.5 shrink-0 text-[11px] text-[var(--muted)]">
                          <span className="font-mono">{h.durationMs}ms</span>
                          <span>{formatShortTime(h.createdAt)}</span>
                          <button
                            type="button"
                            onClick={() => {
                              setLiveResult(h.response);
                              if (h.apiRequestId) {
                                const found = requests.find((r) => r.id === h.apiRequestId);
                                if (found) {
                                  setSelectedRequestId(found.id);
                                  setDraft(found);
                                }
                              }
                              setReqMode("run");
                              notify("已载入该历史请求的响应快照", "info");
                            }}
                            className="studio-btn-secondary !h-6 !px-2 !text-[11px]"
                          >
                            查看响应
                          </button>
                        </div>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            )}
            {!draft ? (
              <EmptyState
                icon={<Code2 className="w-5 h-5" />}
                title="暂无 API 接口定义"
                description="点击左侧「+ 新建接口」或顶部「导入 cURL / OpenAPI」开始联调与 Mock。"
              />
            ) : (
              <>
                {/* Top Request Title & Mode Bar */}
                <div className="flex flex-wrap items-center justify-between gap-3 pb-3 border-b border-[var(--line)]">
                  <div className="flex items-center gap-2 flex-1 min-w-[260px]">
                    <input
                      value={draft.name}
                      onChange={(e) => setDraft({ ...draft, name: e.target.value })}
                      className="studio-input font-semibold flex-1 !h-8"
                    />
                    <select
                      value={draft.collectionId ?? ""}
                      onChange={(e) =>
                        setDraft({ ...draft, collectionId: e.target.value || null })
                      }
                      className="studio-select !h-8 !text-[12px] max-w-[160px]"
                    >
                      <option value="">未分组</option>
                      {collections.map((c) => (
                        <option key={c.id} value={c.id}>
                          {c.name}
                        </option>
                      ))}
                    </select>
                    <select
                      value={draft.status}
                      onChange={(e) => setDraft({ ...draft, status: e.target.value })}
                      className="studio-select !h-8 !text-[12px]"
                    >
                      <option value="designing">设计中</option>
                      <option value="developing">开发中</option>
                      <option value="testing">测试中</option>
                      <option value="released">已发布</option>
                      <option value="deprecated">已废弃</option>
                    </select>
                  </div>

                  <div className="flex items-center gap-2">
                    <div className="flex items-center rounded-lg border border-[var(--line)] bg-[var(--surface-subtle)] p-0.5 text-[11.5px]">
                      {[
                        { id: "run" as const, label: "在线调试 Run" },
                        { id: "doc" as const, label: "文档 Doc" },
                        { id: "mock" as const, label: `Mock ${draft.mockEnabled ? "ON" : ""}` },
                      ].map((m) => (
                        <button
                          key={m.id}
                          type="button"
                          onClick={() => setReqMode(m.id)}
                          className={`px-2.5 py-1 rounded-md transition ${
                            reqMode === m.id
                              ? "bg-[var(--panel)] text-[var(--accent)] font-semibold shadow-2xs"
                              : "text-[var(--muted)]"
                          }`}
                        >
                          {m.label}
                        </button>
                      ))}
                    </div>

                    {canWrite && (
                      <button
                        type="button"
                        onClick={async () => {
                          const ok = await confirmDialog({
                            title: `删除接口「${draft.name}」`,
                            description: "接口将被移入回收站，可在回收站中随时恢复。",
                            confirmLabel: "移入回收站",
                            danger: true,
                          });
                          if (!ok) return;
                          await apiClient.deleteApiRequest(projectId, draft.id);
                          setSelectedRequestId("");
                          await refreshApifox();
                          notify("接口已移入回收站", "success");
                        }}
                        title="移入回收站"
                        className="studio-btn-ghost !h-8 text-rose-600 dark:text-rose-400"
                      >
                        <Trash2 className="w-3.5 h-3.5" />
                      </button>
                    )}
                  </div>
                </div>

                {/* Method + URL + Run / Save / Case Actions */}
                <div className="flex flex-wrap items-center gap-2">
                  <select
                    value={draft.method}
                    onChange={(e) => setDraft({ ...draft, method: e.target.value })}
                    className={`studio-select font-mono font-bold w-28 ${
                      METHOD_BADGE_COLORS[draft.method] ?? ""
                    }`}
                  >
                    <option value="GET">GET</option>
                    <option value="POST">POST</option>
                    <option value="PUT">PUT</option>
                    <option value="PATCH">PATCH</option>
                    <option value="DELETE">DELETE</option>
                  </select>
                  <input
                    value={draft.url}
                    onChange={(e) => setDraft({ ...draft, url: e.target.value })}
                    placeholder="/api/v2/projects/{{projectId}}/modules 或 https://..."
                    className="studio-input flex-1 min-w-[240px] font-mono text-[12.5px]"
                  />
                  <button
                    type="button"
                    disabled={executing}
                    title="快捷键 ⌘Enter"
                    onClick={() => handleExecuteDraft()}
                    className="studio-btn-primary"
                  >
                    <Send className="w-3.5 h-3.5" />
                    {executing ? "发送中..." : "发送并断言"}
                  </button>
                  {canWrite && (
                    <button
                      type="button"
                      title="快捷键 ⌘S"
                      onClick={() => void handleSaveDraft()}
                      className={`studio-btn-secondary ${
                        isDraftDirty ? "!border-amber-500/60 !text-amber-700 dark:!text-amber-300" : ""
                      }`}
                    >
                      {isDraftDirty ? "保存 *" : "保存"}
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={async () => {
                      const saved = await handleSaveDraft();
                      if (!saved) return;
                      await apiClient.upsertTestCase(projectId, {
                        id: `TC-${Date.now().toString(36).toUpperCase()}`,
                        projectId,
                        epicId: activeEpic.id,
                        title: `[API] ${saved.method} ${saved.name}`,
                        priority: "P0",
                        caseType: "api",
                        reviewStatus: "approved",
                        linkedApiRequestId: saved.id,
                        precondition: `环境 ${activeEnv?.name || "默认"} 就绪`,
                        steps: [`发送 ${saved.method} ${saved.url}`, `校验 ${saved.assertions.length} 条自动化断言`],
                        expected: "HTTP 请求成功且全部断言通过",
                        status: "untested",
                        version: 1,
                      });
                      await qc.invalidateQueries({ queryKey: ["qa", projectId] });
                      notify("已生成关联自动化测试用例并同步至 QA 用例库");
                    }}
                    className="studio-btn-secondary"
                  >
                    <FlaskConical className="w-3.5 h-3.5 text-sky-600" />
                    生成用例
                  </button>
                  <button
                    type="button"
                    onClick={async () => {
                      await navigator.clipboard.writeText(buildCurlCommand(draft, activeEnv?.baseUrl));
                      notify("已复制 cURL 命令");
                    }}
                    className="studio-btn-ghost"
                  >
                    <Copy className="w-3.5 h-3.5" />
                    cURL
                  </button>
                </div>

                {reqMode === "run" && (
                  <div className="space-y-4">
                    {/* Sub-tabs: Params / Headers / Body / Assertions / Extractors */}
                    <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] overflow-hidden">
                      <div className="px-3 pt-2 border-b border-[var(--line)] bg-[var(--sidebar-bg)] flex flex-wrap gap-1 text-[12px]">
                        {[
                          { id: "params" as const, label: `Params (${draft.queryParams.length})` },
                          { id: "auth" as const, label: "Auth 鉴权" },
                          { id: "headers" as const, label: `Headers (${draft.headers.length})` },
                          { id: "body" as const, label: `Body (${draft.bodyType})` },
                          { id: "assertions" as const, label: `断言 Assertions (${draft.assertions.length})` },
                          { id: "extractors" as const, label: `提取变量 Extractors (${draft.extractors.length})` },
                        ].map((st) => (
                          <button
                            key={st.id}
                            type="button"
                            onClick={() => setReqSubTab(st.id)}
                            className={`px-3 py-1.5 border-b-2 font-medium transition ${
                              reqSubTab === st.id
                                ? "border-[var(--accent)] text-[var(--accent)]"
                                : "border-transparent text-[var(--muted)] hover:text-[var(--text)]"
                            }`}
                          >
                            {st.label}
                          </button>
                        ))}
                      </div>

                      <div className="p-4">
                        {reqSubTab === "auth" && (
                          <ApiAuthHelperPanel
                            headers={draft.headers}
                            onApplyHeader={(key, value) => {
                              const others = draft.headers.filter(
                                (h) => h.key.toLowerCase() !== key.toLowerCase()
                              );
                              setDraft({
                                ...draft,
                                headers: value
                                  ? [
                                      ...others,
                                      { key, value, enabled: true, description: "Auth 鉴权助手注入" },
                                    ]
                                  : others,
                              });
                              notify(value ? `已将 ${key} 写入 Headers` : `已移除 ${key}`, "success");
                            }}
                          />
                        )}

                        {(reqSubTab === "params" || reqSubTab === "headers") && (
                          <KvEditorTable
                            rows={reqSubTab === "params" ? draft.queryParams : draft.headers}
                            onChange={(rows) =>
                              setDraft(
                                reqSubTab === "params"
                                  ? { ...draft, queryParams: rows }
                                  : { ...draft, headers: rows }
                              )
                            }
                            presetAction={
                              reqSubTab === "headers"
                                ? {
                                    label: "+ JSON Content-Type",
                                    onAdd: () =>
                                      setDraft({
                                        ...draft,
                                        headers: [
                                          ...draft.headers,
                                          {
                                            key: "Content-Type",
                                            value: "application/json",
                                            enabled: true,
                                            description: "JSON Body",
                                          },
                                        ],
                                      }),
                                  }
                                : undefined
                            }
                          />
                        )}

                        {reqSubTab === "body" && (
                          <div className="space-y-3">
                            <div className="flex items-center justify-between gap-2">
                              <div className="flex items-center gap-3 text-[12px]">
                                {(["none", "json", "raw", "form-urlencoded"] as const).map((bt) => (
                                  <label key={bt} className="inline-flex items-center gap-1.5 cursor-pointer">
                                    <input
                                      type="radio"
                                      name="bodyType"
                                      checked={draft.bodyType === bt}
                                      onChange={() => setDraft({ ...draft, bodyType: bt })}
                                      className="accent-[var(--accent)]"
                                    />
                                    <span className="font-mono">{bt}</span>
                                  </label>
                                ))}
                              </div>
                              {draft.bodyType === "json" && (
                                <button
                                  type="button"
                                  onClick={() =>
                                    setDraft({
                                      ...draft,
                                      bodyContent: formatPrettyJson(draft.bodyContent),
                                    })
                                  }
                                  className="studio-btn-secondary !h-7 !text-[11.5px]"
                                >
                                  格式化 JSON
                                </button>
                              )}
                            </div>
                            {draft.bodyType !== "none" && (
                              <textarea
                                rows={7}
                                value={draft.bodyContent}
                                onChange={(e) => setDraft({ ...draft, bodyContent: e.target.value })}
                                placeholder='{"name": "example", "projectId": "{{projectId}}"}'
                                className="studio-textarea font-mono text-[12px]"
                              />
                            )}
                          </div>
                        )}

                        {reqSubTab === "assertions" && (
                          <AssertionsEditor
                            assertions={draft.assertions}
                            onChange={(assertions) => setDraft({ ...draft, assertions })}
                          />
                        )}

                        {reqSubTab === "extractors" && (
                          <ExtractorsEditor
                            extractors={draft.extractors}
                            onChange={(extractors) => setDraft({ ...draft, extractors })}
                          />
                        )}
                      </div>
                    </div>

                    {/* Live Response Inspector */}
                    {liveResult && (
                      <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] overflow-hidden">
                        <div className="px-4 py-2.5 border-b border-[var(--line)] bg-[var(--surface-subtle)] flex flex-wrap items-center justify-between gap-2 text-[12px]">
                          <div className="flex items-center gap-3">
                            <span className="font-semibold">实时响应与断言结果</span>
                            <span
                              className={`px-2 py-0.5 rounded font-mono font-bold ${
                                liveResult.passed
                                  ? "bg-emerald-500/15 text-emerald-700"
                                  : "bg-rose-500/15 text-rose-700"
                              }`}
                            >
                              HTTP {liveResult.statusCode || "ERR"} ·{" "}
                              {liveResult.passed ? "通过" : "失败"}
                            </span>
                          </div>
                          <span className="font-mono text-[var(--muted)]">
                            {liveResult.durationMs}ms · {liveResult.responseSize} B ·{" "}
                            {liveResult.resolvedUrl}
                          </span>
                        </div>
                        <AutomationStepDetails
                          step={liveResult}
                          onCreateBug={handleCreateBugFromStep}
                        />
                      </div>
                    )}
                  </div>
                )}

                {reqMode === "doc" && (
                  <div className="space-y-4">
                    <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] p-5 space-y-4">
                      <div>
                        <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">
                          接口文档说明与前置契约备注
                        </label>
                        <textarea
                          rows={3}
                          value={draft.description}
                          onChange={(e) => setDraft({ ...draft, description: e.target.value })}
                          placeholder="描述业务语义、鉴权头要求、幂等行为与错误码说明..."
                          className="studio-textarea"
                        />
                      </div>

                      <div className="space-y-2">
                        <div className="text-[12px] font-semibold">代码调用片段</div>
                        <pre className="p-3 rounded-xl border border-[var(--line)] bg-[var(--surface-subtle)] font-mono text-[11.5px] overflow-x-auto">
                          {buildCurlCommand(draft, activeEnv?.baseUrl)}
                        </pre>
                      </div>
                    </div>

                    <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] p-5">
                      <CommentsPanel
                        projectId={projectId}
                        entityType="api_request"
                        entityId={draft.id}
                      />
                    </div>
                  </div>
                )}

                {reqMode === "mock" && (
                  <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] p-5 space-y-4">
                    <div className="flex flex-wrap items-center justify-between gap-3 pb-3 border-b border-[var(--line)]">
                      <label className="inline-flex items-center gap-2 font-semibold text-[13.5px] cursor-pointer">
                        <input
                          type="checkbox"
                          checked={draft.mockEnabled}
                          onChange={(e) => setDraft({ ...draft, mockEnabled: e.target.checked })}
                          className="h-4 w-4 accent-[var(--accent)]"
                        />
                        启用本地 Mock 网关拦截响应
                      </label>

                      <div className="flex items-center gap-2">
                        <span className="text-[12px] text-[var(--muted)]">返回状态码</span>
                        <input
                          type="number"
                          value={draft.mockStatus}
                          onChange={(e) =>
                            setDraft({ ...draft, mockStatus: Number(e.target.value) || 200 })
                          }
                          className="studio-input w-24 font-mono"
                        />
                        <button
                          type="button"
                          onClick={async () => {
                            const saved = await handleSaveDraft({ ...draft, mockEnabled: true });
                            if (saved) {
                              await handleExecuteDraft(buildMockUrl(projectId, saved.url));
                            }
                          }}
                          className="studio-btn-primary"
                        >
                          <Sparkles className="w-3.5 h-3.5" />
                          保存并测试 Mock
                        </button>
                      </div>
                    </div>

                    <div className="p-3 rounded-lg bg-[var(--surface-subtle)] border border-[var(--line)] flex items-center justify-between gap-2 text-[12px]">
                      <div className="min-w-0">
                        <span className="text-[var(--muted)] mr-2">实时 Mock URL:</span>
                        <code className="font-mono text-[var(--accent)] break-all">
                          {buildMockUrl(projectId, draft.url)}
                        </code>
                      </div>
                      <button
                        type="button"
                        onClick={async () => {
                          await navigator.clipboard.writeText(buildMockUrl(projectId, draft.url));
                          notify("已复制 Mock 地址");
                        }}
                        className="studio-btn-secondary !h-7 !px-2.5 shrink-0"
                      >
                        <Copy className="w-3 h-3" />
                        复制地址
                      </button>
                    </div>

                    <div className="space-y-2">
                      <div className="flex flex-wrap items-center justify-between gap-2 text-[12px]">
                        <span className="font-medium text-[var(--muted)]">
                          Mock 响应模板（支持动态占位符）
                        </span>
                        <div className="flex gap-1.5 flex-wrap">
                          {["{{$randomInt}}", "{{$uuid}}", "{{$timestamp}}", "{{$isoNow}}"].map(
                            (tag) => (
                              <button
                                key={tag}
                                type="button"
                                onClick={() =>
                                  setDraft({ ...draft, mockBody: `${draft.mockBody}${tag}` })
                                }
                                className="px-2 py-0.5 rounded bg-[var(--accent-soft)] text-[var(--accent)] font-mono text-[11px]"
                              >
                                + {tag}
                              </button>
                            )
                          )}
                        </div>
                      </div>
                      <textarea
                        rows={9}
                        value={draft.mockBody}
                        onChange={(e) => setDraft({ ...draft, mockBody: e.target.value })}
                        className="studio-textarea font-mono text-[12px]"
                      />
                    </div>

                    {liveResult && (
                      <div className="rounded-xl border border-[var(--line)] overflow-hidden">
                        <AutomationStepDetails step={liveResult} />
                      </div>
                    )}
                  </div>
                )}
              </>
            )}
          </div>
        </div>
      )}

      {mainTab === "git" && (
        <div className="flex-1 overflow-y-auto p-6 space-y-5">
          <div className="grid grid-cols-1 lg:grid-cols-2 gap-5">
            <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] p-5 space-y-3">
              <div className="flex items-center justify-between">
                <span className="font-semibold text-[13.5px] flex items-center gap-2">
                  <GitBranch className="w-4 h-4 text-[var(--accent)]" />
                  本地 Git 仓库体检
                </span>
                <button
                  type="button"
                  onClick={() => refetchGit()}
                  className="studio-btn-secondary !h-7 !px-2.5"
                >
                  <RefreshCw className="w-3 h-3" />
                  刷新状态
                </button>
              </div>

              {gitStatus?.available ? (
                <div className="space-y-2.5 text-[12.5px]">
                  <div className="text-[var(--muted)]">
                    仓库路径：<code className="font-mono text-[var(--text)]">{gitStatus.repoPath}</code>
                  </div>
                  <div>
                    当前分支：
                    <span className="ml-1 px-2 py-0.5 rounded-md bg-emerald-500/12 text-emerald-700 dark:text-emerald-300 font-mono font-semibold">
                      {gitStatus.branch}
                    </span>
                  </div>
                  <div>
                    未提交改动 ({gitStatus.dirtyFiles.length})
                    {gitStatus.dirtyFiles.length > 0 && (
                      <ul className="mt-1.5 p-2.5 rounded-lg bg-[var(--surface-subtle)] border border-[var(--line)] max-h-28 overflow-y-auto font-mono text-[11.5px] text-[var(--muted)]">
                        {gitStatus.dirtyFiles.map((f, i) => (
                          <li key={i}>{f}</li>
                        ))}
                      </ul>
                    )}
                  </div>
                  <div className="space-y-1 pt-1">
                    <div className="font-semibold text-[12.5px]">最近提交记录</div>
                    {gitStatus.recentCommits.map((c) => (
                      <div
                        key={c.hash}
                        className="flex justify-between gap-2 text-[12px] py-1.5 border-b border-[var(--line)] last:border-0"
                      >
                        <span className="truncate">
                          <code className="text-[var(--accent)] mr-1.5">{c.hash.slice(0, 7)}</code>
                          {c.subject}
                        </span>
                        <span className="text-[var(--muted)] shrink-0">{c.author}</span>
                      </div>
                    ))}
                  </div>
                </div>
              ) : (
                <div className="p-4 rounded-xl bg-[var(--surface-subtle)] border border-[var(--line)] text-[12.5px] text-[var(--muted)]">
                  {gitStatus?.error ||
                    "请在「项目设置」中填写本地 Git 仓库路径查看分支与最近提交。"}
                </div>
              )}
            </div>

            <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] p-5 space-y-3">
              <div className="flex items-center justify-between gap-2">
                <span className="font-semibold text-[13.5px] flex items-center gap-2">
                  <Webhook className="w-4 h-4 text-[var(--accent)]" />
                  Git / PR Webhook 真实联动测试
                </span>
                <select
                  value={webhookMode}
                  onChange={(e) => setWebhookMode(e.target.value as typeof webhookMode)}
                  className="studio-select !h-7 !text-[11.5px]"
                >
                  <option value="push">Push Commit</option>
                  <option value="pr_open">PR Opened (→ 评审中)</option>
                  <option value="pr_merge">PR Merged (→ 完成/待回归)</option>
                </select>
              </div>
              <div className="flex gap-2">
                <input
                  value={webhookMsg}
                  onChange={(e) => setWebhookMsg(e.target.value)}
                  placeholder="标题/Commit 含 #WI-xxx 或 Fixes #BUG-xxx"
                  className="studio-input flex-1 font-mono"
                />
                <button
                  type="button"
                  disabled={!canWrite}
                  onClick={async () => {
                    try {
                      const payload =
                        webhookMode === "push"
                          ? {
                              ref: "refs/heads/feat/studio-sync",
                              commits: [
                                {
                                  id: Date.now().toString(16),
                                  message: webhookMsg,
                                  author: { name: "developer" },
                                },
                              ],
                            }
                          : {
                              action: webhookMode === "pr_merge" ? "closed" : "opened",
                              pull_request: {
                                number: Math.floor(Math.random() * 900) + 100,
                                title: webhookMsg,
                                merged: webhookMode === "pr_merge",
                                head: { ref: "feat/studio-sync" },
                                user: { login: "developer" },
                              },
                            };
                      const res = await apiClient.triggerGitWebhook(workspace.project.id, payload);
                      await qc.invalidateQueries({ queryKey: ["gitLinks", workspace.project.id] });
                      await qc.invalidateQueries({ queryKey: ["workItems", workspace.project.id] });
                      await qc.invalidateQueries({ queryKey: ["activity", workspace.project.id] });
                      setWebhookRes(
                        `已关联 ${res.linkedWorkItems.length} 个工单（${res.linkedWorkItems.join(", ") || "无匹配编号"}），自动流转 ${res.transitions.length} 项`
                      );
                      notify("Git Webhook 联动执行完成", "success");
                    } catch (err) {
                      notify(err instanceof Error ? err.message : "触发失败", "error");
                    }
                  }}
                  className="studio-btn-primary"
                >
                  触发联动
                </button>
              </div>
              {webhookRes && (
                <div className="text-[12px] text-[var(--accent)] font-mono">{webhookRes}</div>
              )}
              {gitLinks.length > 0 && (
                <div className="pt-2 border-t border-[var(--line)] space-y-1.5 max-h-44 overflow-y-auto">
                  <div className="text-[11.5px] font-semibold text-[var(--muted)]">
                    近期代码联动记录 ({gitLinks.length})
                  </div>
                  {gitLinks.slice(0, 8).map((gl) => (
                    <button
                      key={gl.id}
                      type="button"
                      onClick={() => openDrawer({ type: "work_item", id: gl.workItemId })}
                      className="w-full text-left px-2.5 py-1.5 rounded-lg hover:bg-[var(--surface-subtle)] flex items-center justify-between gap-2 text-[11.5px]"
                    >
                      <span className="truncate">
                        <span className="font-mono text-[var(--accent)] mr-1.5">
                          {gl.workItemId}
                        </span>
                        [{gl.linkType === "pr" ? gl.refId : gl.refId.slice(0, 7)}] {gl.title}
                      </span>
                      <span className="text-[var(--muted)] shrink-0">{gl.status}</span>
                    </button>
                  ))}
                </div>
              )}
            </div>
          </div>

          <div className="rounded-xl border border-[var(--line)] bg-[var(--panel)] overflow-hidden">
            <div className="px-4 py-3 border-b border-[var(--line)] bg-[var(--surface-subtle)] flex items-center justify-between">
              <span className="font-semibold text-[13px] flex items-center gap-2">
                <FileText className="w-4 h-4 text-[var(--accent)]" />
                当前迭代研发交付单预览（自动聚合 PRD · 画布 · 接口集合 · 任务与用例）
              </span>
              <span className="text-[11.5px] text-[var(--muted)]">{activeEpic.name}</span>
            </div>
            <div className="p-5 max-h-[420px] overflow-y-auto">
              <MarkdownView content={handoffMd} />
            </div>
          </div>
        </div>
      )}

      {/* Modals */}
      <ModalShell
        open={Boolean(batchRunReport)}
        onClose={() => setBatchRunReport(null)}
        title="API 集合批量自动化执行报告"
        maxWidth="max-w-4xl"
      >
        {batchRunReport && (
          <AutomationReportCard run={batchRunReport} onCreateBug={handleCreateBugFromStep} />
        )}
      </ModalShell>

      <ModalShell
        open={collModalOpen}
        onClose={() => setCollModalOpen(false)}
        title={editingColl ? "重命名 API 目录" : collParentId ? "新建子目录" : "新建 API 目录"}
        maxWidth="max-w-sm"
      >
        <form
          onSubmit={async (e) => {
            e.preventDefault();
            if (!collName.trim()) return;
            const now = new Date().toISOString();
            await apiClient.upsertApiCollection(projectId, {
              id: editingColl?.id || `COL-${Date.now().toString(36).toUpperCase()}`,
              projectId,
              parentId: collParentId,
              name: collName.trim(),
              description: editingColl?.description || "",
              sortOrder: editingColl?.sortOrder ?? collections.length + 1,
              createdAt: editingColl?.createdAt ?? now,
              updatedAt: now,
            });
            setCollModalOpen(false);
            await refreshApifox();
          }}
          className="space-y-3"
        >
          <input
            autoFocus
            required
            value={collName}
            onChange={(e) => setCollName(e.target.value)}
            placeholder="目录名称 (如 订单交易接口)..."
            className="studio-input w-full"
          />
          <div className="flex justify-end gap-2">
            <button
              type="button"
              onClick={() => setCollModalOpen(false)}
              className="studio-btn-secondary"
            >
              取消
            </button>
            <button type="submit" className="studio-btn-primary">
              保存目录
            </button>
          </div>
        </form>
      </ModalShell>

      <ModalShell
        open={envModalOpen}
        onClose={() => setEnvModalOpen(false)}
        title="环境与全局变量管理"
        maxWidth="max-w-xl"
      >
        <div className="space-y-4">
          {envs.length > 0 && (
            <div className="flex flex-wrap gap-1.5">
              {envs.map((ev) => (
                <button
                  key={ev.id}
                  type="button"
                  onClick={() => {
                    setEditingEnv(ev);
                    setEnvName(ev.name);
                    setEnvBaseUrl(ev.baseUrl);
                    setEnvVarsText(JSON.stringify(ev.variables ?? {}, null, 2));
                  }}
                  className={`px-2.5 py-1 rounded-lg border text-[12px] ${
                    editingEnv?.id === ev.id
                      ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--accent)] font-semibold"
                      : "border-[var(--line)]"
                  }`}
                >
                  {ev.name} {ev.isDefault ? "(默认)" : ""}
                </button>
              ))}
              <button
                type="button"
                onClick={() => {
                  setEditingEnv(null);
                  setEnvName("新测试环境");
                  setEnvBaseUrl("http://127.0.0.1:3740");
                  setEnvVarsText(JSON.stringify({ projectId }, null, 2));
                }}
                className="studio-btn-secondary !h-7"
              >
                + 新环境
              </button>
            </div>
          )}
          <form
            onSubmit={async (e) => {
              e.preventDefault();
              let parsedVars: Record<string, string> = {};
              try {
                parsedVars = JSON.parse(envVarsText || "{}");
              } catch {
                notify("环境变量必须为合法 JSON 对象");
                return;
              }
              const now = new Date().toISOString();
              const res = await apiClient.upsertApiEnvironment(projectId, {
                id: editingEnv?.id || `ENV-${Date.now().toString(36).toUpperCase()}`,
                projectId,
                name: envName.trim(),
                baseUrl: envBaseUrl.trim(),
                variables: parsedVars,
                isDefault: true,
                createdAt: editingEnv?.createdAt ?? now,
                updatedAt: now,
              });
              setSelectedEnvId(res.environment.id);
              setEnvModalOpen(false);
              await refreshApifox();
              notify(`环境「${res.environment.name}」已保存并设为当前默认`);
            }}
            className="space-y-3"
          >
            <div>
              <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">
                环境名称 *
              </label>
              <input
                required
                value={envName}
                onChange={(e) => setEnvName(e.target.value)}
                className="studio-input w-full"
              />
            </div>
            <div>
              <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">
                前置 Base URL
              </label>
              <input
                value={envBaseUrl}
                onChange={(e) => setEnvBaseUrl(e.target.value)}
                placeholder="http://127.0.0.1:3740"
                className="studio-input w-full font-mono"
              />
            </div>
            <div>
              <label className="block text-[12px] font-medium text-[var(--muted)] mb-1">
                全局变量 JSON（可在 URL / Header / Body 中使用 {"{{key}}"} 引用）
              </label>
              <textarea
                rows={4}
                value={envVarsText}
                onChange={(e) => setEnvVarsText(e.target.value)}
                className="studio-textarea font-mono text-[12px]"
              />
            </div>
            <div className="flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setEnvModalOpen(false)}
                className="studio-btn-secondary"
              >
                取消
              </button>
              <button type="submit" className="studio-btn-primary">
                保存并启用
              </button>
            </div>
          </form>
        </div>
      </ModalShell>

      <ModalShell
        open={importModalOpen}
        onClose={() => setImportModalOpen(false)}
        title="导入 cURL 命令或 OpenAPI 3.0 JSON"
      >
        <div className="space-y-3.5">
          <div className="flex gap-2 text-[12px]">
            <button
              type="button"
              onClick={() => setImportKind("curl")}
              className={`px-3 py-1 rounded-lg border ${
                importKind === "curl"
                  ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--accent)] font-semibold"
                  : "border-[var(--line)]"
              }`}
            >
              粘贴 cURL 命令
            </button>
            <button
              type="button"
              onClick={() => setImportKind("openapi")}
              className={`px-3 py-1 rounded-lg border ${
                importKind === "openapi"
                  ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--accent)] font-semibold"
                  : "border-[var(--line)]"
              }`}
            >
              粘贴 OpenAPI / Swagger JSON
            </button>
          </div>
          <textarea
            rows={8}
            value={importRaw}
            onChange={(e) => setImportRaw(e.target.value)}
            placeholder={
              importKind === "curl"
                ? "curl -X POST 'http://127.0.0.1:3740/api/v2/...' -H 'Content-Type: application/json' -d '{\"ok\":true}'"
                : '{\n  "openapi": "3.0.0",\n  "info": { "title": "Service API" },\n  "paths": { "/api/health": { "get": { "summary": "Health" } } }\n}'
            }
            className="studio-textarea font-mono text-[12px]"
          />
          <div className="flex justify-end gap-2">
            <button
              type="button"
              onClick={() => setImportModalOpen(false)}
              className="studio-btn-secondary"
            >
              取消
            </button>
            <button type="button" onClick={handleImportSubmit} className="studio-btn-primary">
              解析并导入
            </button>
          </div>
        </div>
      </ModalShell>
    </div>
  );
}

function KvEditorTable({
  rows,
  onChange,
  presetAction,
}: {
  rows: ApiKeyValue[];
  onChange: (rows: ApiKeyValue[]) => void;
  presetAction?: { label: string; onAdd: () => void };
}) {
  return (
    <div className="space-y-2">
      {rows.map((row, idx) => (
        <div key={idx} className="grid grid-cols-12 gap-2 items-center">
          <input
            type="checkbox"
            checked={row.enabled}
            onChange={(e) =>
              onChange(rows.map((r, i) => (i === idx ? { ...r, enabled: e.target.checked } : r)))
            }
            className="col-span-1 h-4 w-4 accent-[var(--accent)]"
          />
          <input
            value={row.key}
            onChange={(e) =>
              onChange(rows.map((r, i) => (i === idx ? { ...r, key: e.target.value } : r)))
            }
            placeholder="Key"
            className="col-span-4 studio-input !h-8 font-mono !text-[12px]"
          />
          <input
            value={row.value}
            onChange={(e) =>
              onChange(rows.map((r, i) => (i === idx ? { ...r, value: e.target.value } : r)))
            }
            placeholder="Value (支持 {{var}})"
            className="col-span-6 studio-input !h-8 font-mono !text-[12px]"
          />
          <button
            type="button"
            onClick={() => onChange(rows.filter((_, i) => i !== idx))}
            className="col-span-1 p-1.5 text-rose-600 hover:bg-rose-500/10 rounded"
          >
            <Trash2 className="w-3.5 h-3.5" />
          </button>
        </div>
      ))}
      <div className="flex items-center gap-2 pt-1">
        <button
          type="button"
          onClick={() => onChange([...rows, { key: "", value: "", enabled: true, description: "" }])}
          className="studio-btn-secondary !h-7 !text-[11.5px]"
        >
          <Plus className="w-3 h-3" />
          添加参数行
        </button>
        {presetAction && (
          <button
            type="button"
            onClick={presetAction.onAdd}
            className="studio-btn-ghost !h-7 !text-[11.5px]"
          >
            {presetAction.label}
          </button>
        )}
      </div>
    </div>
  );
}

function AssertionsEditor({
  assertions,
  onChange,
}: {
  assertions: ApiAssertion[];
  onChange: (next: ApiAssertion[]) => void;
}) {
  return (
    <div className="space-y-2">
      {assertions.map((a, idx) => (
        <div key={a.id} className="grid grid-cols-12 gap-2 items-center">
          <input
            type="checkbox"
            checked={a.enabled}
            onChange={(e) =>
              onChange(
                assertions.map((x, i) => (i === idx ? { ...x, enabled: e.target.checked } : x))
              )
            }
            className="col-span-1 h-4 w-4 accent-[var(--accent)]"
          />
          <select
            value={a.kind}
            onChange={(e) =>
              onChange(assertions.map((x, i) => (i === idx ? { ...x, kind: e.target.value } : x)))
            }
            className="col-span-4 studio-select !h-8 !text-[12px]"
          >
            <option value="status_2xx">状态码 2xx 成功</option>
            <option value="status_equals">状态码等于</option>
            <option value="json_path_exists">JSONPath 存在且非空</option>
            <option value="json_path_equals">JSONPath 等于预期值</option>
            <option value="body_contains">响应正文包含文本</option>
            <option value="response_time_lt">响应耗时小于 (ms)</option>
          </select>
          <input
            value={a.target}
            disabled={a.kind !== "json_path_exists" && a.kind !== "json_path_equals"}
            onChange={(e) =>
              onChange(assertions.map((x, i) => (i === idx ? { ...x, target: e.target.value } : x)))
            }
            placeholder="$.data.id"
            className="col-span-3 studio-input !h-8 font-mono !text-[12px] disabled:opacity-40"
          />
          <input
            value={a.expected}
            disabled={a.kind === "status_2xx" || a.kind === "json_path_exists"}
            onChange={(e) =>
              onChange(
                assertions.map((x, i) => (i === idx ? { ...x, expected: e.target.value } : x))
              )
            }
            placeholder="期望值"
            className="col-span-3 studio-input !h-8 font-mono !text-[12px] disabled:opacity-40"
          />
          <button
            type="button"
            onClick={() => onChange(assertions.filter((_, i) => i !== idx))}
            className="col-span-1 p-1.5 text-rose-600 hover:bg-rose-500/10 rounded"
          >
            <Trash2 className="w-3.5 h-3.5" />
          </button>
        </div>
      ))}
      <button
        type="button"
        onClick={() =>
          onChange([
            ...assertions,
            {
              id: `asrt-${Date.now().toString(36)}`,
              kind: "json_path_equals",
              target: "$.ok",
              expected: "true",
              enabled: true,
            },
          ])
        }
        className="studio-btn-secondary !h-7 !text-[11.5px]"
      >
        <Plus className="w-3 h-3" />
        添加断言规则
      </button>
    </div>
  );
}

function ExtractorsEditor({
  extractors,
  onChange,
}: {
  extractors: ApiExtractor[];
  onChange: (next: ApiExtractor[]) => void;
}) {
  return (
    <div className="space-y-2">
      {extractors.map((ex, idx) => (
        <div key={ex.id} className="grid grid-cols-12 gap-2 items-center">
          <input
            type="checkbox"
            checked={ex.enabled}
            onChange={(e) =>
              onChange(
                extractors.map((x, i) => (i === idx ? { ...x, enabled: e.target.checked } : x))
              )
            }
            className="col-span-1 h-4 w-4 accent-[var(--accent)]"
          />
          <input
            value={ex.varName}
            onChange={(e) =>
              onChange(extractors.map((x, i) => (i === idx ? { ...x, varName: e.target.value } : x)))
            }
            placeholder="变量名 (如 token)"
            className="col-span-3 studio-input !h-8 font-mono !text-[12px]"
          />
          <select
            value={ex.source}
            onChange={(e) =>
              onChange(extractors.map((x, i) => (i === idx ? { ...x, source: e.target.value } : x)))
            }
            className="col-span-3 studio-select !h-8 !text-[12px]"
          >
            <option value="json_path">JSON Body (JSONPath)</option>
            <option value="header">Response Header</option>
          </select>
          <input
            value={ex.expression}
            onChange={(e) =>
              onChange(
                extractors.map((x, i) => (i === idx ? { ...x, expression: e.target.value } : x))
              )
            }
            placeholder={ex.source === "header" ? "x-request-id" : "$.data.token"}
            className="col-span-4 studio-input !h-8 font-mono !text-[12px]"
          />
          <button
            type="button"
            onClick={() => onChange(extractors.filter((_, i) => i !== idx))}
            className="col-span-1 p-1.5 text-rose-600 hover:bg-rose-500/10 rounded"
          >
            <Trash2 className="w-3.5 h-3.5" />
          </button>
        </div>
      ))}
      <button
        type="button"
        onClick={() =>
          onChange([
            ...extractors,
            {
              id: `ext-${Date.now().toString(36)}`,
              varName: "extractedId",
              source: "json_path",
              expression: "$.id",
              enabled: true,
            },
          ])
        }
        className="studio-btn-secondary !h-7 !text-[11.5px]"
      >
        <Plus className="w-3 h-3" />
        添加变量提取器
      </button>
    </div>
  );
}

function ApiAuthHelperPanel({
  headers,
  onApplyHeader,
}: {
  headers: ApiKeyValue[];
  onApplyHeader: (key: string, value: string | null) => void;
}) {
  const existingAuth = headers.find((h) => h.key.toLowerCase() === "authorization")?.value || "";
  const [authType, setAuthType] = useState<"bearer" | "basic" | "apikey">(() =>
    existingAuth.startsWith("Basic ") ? "basic" : "bearer"
  );
  const [bearerToken, setBearerToken] = useState(() =>
    existingAuth.startsWith("Bearer ") ? existingAuth.slice(7) : "{{token}}"
  );
  const [basicUser, setBasicUser] = useState("");
  const [basicPass, setBasicPass] = useState("");
  const [apiKeyName, setApiKeyName] = useState("X-API-Key");
  const [apiKeyVal, setApiKeyVal] = useState("{{apiKey}}");

  return (
    <div className="space-y-3 text-[12px]">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          <KeyRound className="w-4 h-4 text-[var(--accent)]" />
          <span className="font-semibold">鉴权头快捷生成（自动同步至 Headers，支持 &#123;&#123;环境变量&#125;&#125;）</span>
        </div>
        <div className="inline-flex rounded-lg border border-[var(--line)] bg-[var(--surface-subtle)] p-0.5 text-[11.5px]">
          {[
            { id: "bearer" as const, label: "Bearer Token" },
            { id: "basic" as const, label: "Basic Auth" },
            { id: "apikey" as const, label: "API Key Header" },
          ].map((m) => (
            <button
              key={m.id}
              type="button"
              onClick={() => setAuthType(m.id)}
              className={`px-2.5 py-0.5 rounded-md transition ${
                authType === m.id
                  ? "bg-[var(--panel)] text-[var(--accent)] font-semibold shadow-2xs"
                  : "text-[var(--muted)]"
              }`}
            >
              {m.label}
            </button>
          ))}
        </div>
      </div>

      {authType === "bearer" && (
        <div className="flex flex-wrap items-center gap-2">
          <input
            value={bearerToken}
            onChange={(e) => setBearerToken(e.target.value)}
            placeholder="输入 Token 或 {{accessToken}}"
            className="studio-input flex-1 min-w-[240px] font-mono"
          />
          <button
            type="button"
            onClick={() => onApplyHeader("Authorization", `Bearer ${bearerToken.trim()}`)}
            className="studio-btn-primary !h-8"
          >
            注入 Bearer Header
          </button>
          {existingAuth && (
            <button
              type="button"
              onClick={() => onApplyHeader("Authorization", null)}
              className="studio-btn-ghost !h-8 text-rose-600 dark:text-rose-400"
            >
              清除鉴权头
            </button>
          )}
        </div>
      )}

      {authType === "basic" && (
        <div className="flex flex-wrap items-center gap-2">
          <input
            value={basicUser}
            onChange={(e) => setBasicUser(e.target.value)}
            placeholder="用户名"
            className="studio-input flex-1 min-w-[140px]"
          />
          <input
            type="password"
            value={basicPass}
            onChange={(e) => setBasicPass(e.target.value)}
            placeholder="密码"
            className="studio-input flex-1 min-w-[140px]"
          />
          <button
            type="button"
            onClick={() => {
              const encoded = btoa(`${basicUser}:${basicPass}`);
              onApplyHeader("Authorization", `Basic ${encoded}`);
            }}
            className="studio-btn-primary !h-8"
          >
            生成 Basic Header
          </button>
        </div>
      )}

      {authType === "apikey" && (
        <div className="flex flex-wrap items-center gap-2">
          <input
            value={apiKeyName}
            onChange={(e) => setApiKeyName(e.target.value)}
            placeholder="Header 名称 (如 X-API-Key)"
            className="studio-input w-48 font-mono"
          />
          <input
            value={apiKeyVal}
            onChange={(e) => setApiKeyVal(e.target.value)}
            placeholder="Key 值或 {{apiKey}}"
            className="studio-input flex-1 min-w-[200px] font-mono"
          />
          <button
            type="button"
            onClick={() => {
              if (apiKeyName.trim()) onApplyHeader(apiKeyName.trim(), apiKeyVal.trim());
            }}
            className="studio-btn-primary !h-8"
          >
            写入 Header
          </button>
        </div>
      )}
    </div>
  );
}
