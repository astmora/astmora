import { buildFallbackLiveHtml, computeGateMetrics, newId, nowIso } from "./logic.mjs";
import { notifyAstmoraWorkflow } from "./workflow_bridge.mjs";

const httpErr = (status, msg) => Object.assign(new Error(msg), { status });

const PROJECT_ID_DESC_READ = "Studio 项目 ID 或绑定的 Astmora project_id（只读接口可省略：省略=最近更新项目，仅限只读）";
const PROJECT_ID_DESC_WRITE = "Studio 项目 ID 或绑定的 Astmora project_id（写接口必填；未传直接拒绝，禁止默认落到最近更新的项目）";
const PROJECT_ID_DESC = PROJECT_ID_DESC_READ;
const NON_PROJECT_SCOPED_WRITE_METHODS = new Set(["studio_create_project"]);

const READ_ONLY_STUDIO_METHODS = new Set([
  "rpc.methods",
  "health",
  "ping",
  "studio_list_projects",
  "studio_list_test_runs",
  "studio_get_test_run",
  "studio_get_project",
  "studio_list_epics",
  "studio_list_prd_blocks",
  "studio_audit_prd",
  "studio_list_screens",
  "studio_list_boards",
  "studio_list_canvas_blocks",
  "studio_list_stale_items",
  "studio_export_handoff_markdown",
  "studio_list_test_cases",
  "studio_list_bugs",
  "studio_list_work_items",
  "studio_list_intake",
  "studio_list_cycles",
  "studio_list_modules",
  "studio_list_test_suites",
  "studio_search",
  "studio_generate_changelog",
  "studio_get_engineering_metrics",
  "studio_get_traceability_matrix",
]);

export function isReadOnlyStudioMethod(methodName) {
  const norm = String(methodName || "").trim();
  if (READ_ONLY_STUDIO_METHODS.has(norm)) return true;
  if (READ_ONLY_STUDIO_METHODS.has(`studio_${norm}`)) return true;
  return false;
}

export function isProjectScopedWriteMethod(name) {
  return !isReadOnlyStudioMethod(name) && !NON_PROJECT_SCOPED_WRITE_METHODS.has(name);
}

function explicitProjectCandidate(args) {
  return String(args?.project_id || args?.projectId || args?.studio_project_id || "").trim();
}

function requireExplicitProjectId(repo, workspaceId, args) {
  const raw = explicitProjectCandidate(args);
  if (!raw) {
    throw httpErr(400, "必须显式传 project_id，禁止默认落到最近更新的项目");
  }
  return repo.resolveProjectId(workspaceId, raw);
}

function withResolvedProject(repo, projectId, payload) {
  const row = repo.db
    .prepare("SELECT id, name, astmora_project_id FROM projects WHERE id = ? AND deleted_at IS NULL")
    .get(projectId);
  return {
    ...payload,
    projectId,
    projectName: row?.name || "",
    astmoraProjectId: row?.astmora_project_id || "",
  };
}

const EPIC_ID_DESC = "迭代 Epic ID（省略则取该项目的默认活跃迭代）";

const RAW_CLI_METHODS = [
  // ---- Legacy 26 tools (100% compatible) ----
  { name: "studio_list_projects", description: "列出 Astmora Studio 全部项目空间的摘要（含绑定 Astmora ID、迭代数、PRD/屏数/图钉数）。", inputSchema: { type: "object", properties: {} } },
  {
    name: "studio_create_project",
    description: "按项目维度新建一个产研项目空间（可绑定 astmoraProjectId 与代码仓库路径），自动附带首个迭代与初始页面。",
    inputSchema: {
      type: "object",
      required: ["name"],
      properties: {
        id: { type: "string" },
        name: { type: "string" },
        tagline: { type: "string" },
        platform: {
          type: "string",
          enum: ["mobile-h5", "web-saas", "miniapp", "cli", "desktop", "api", "backend", "service", "worker", "library"],
        },
        astmoraProjectId: { type: "string" },
        repoPath: { type: "string" },
        brandColor: { type: "string" },
        initialEpicName: { type: "string" },
      },
    },
  },
  {
    name: "studio_get_project",
    description: "获取指定项目的元信息（Design Tokens、角色权限）及其下所有迭代 Epic 概览或指定 Epic 详情。",
    inputSchema: { type: "object", properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, epic_id: { type: "string", description: EPIC_ID_DESC } } },
  },
  { name: "studio_list_epics", description: "列出某个项目下的全部迭代（Epics）列表及其 PRD/画布/图钉统计。", inputSchema: { type: "object", properties: { project_id: { type: "string", description: PROJECT_ID_DESC } } } },
  {
    name: "studio_create_epic",
    description: "在指定项目下新建一个增量迭代（Epic），自动复用项目级 Design Tokens。",
    inputSchema: { type: "object", required: ["name"], properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, id: { type: "string" }, name: { type: "string" }, summary: { type: "string" } } },
  },
  {
    name: "studio_list_prd_blocks",
    description: "列出指定项目及迭代下的结构化 PRD 块（支持按 feature / rule / edge_case / acceptance / rfc 过滤）。",
    inputSchema: { type: "object", properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, epic_id: { type: "string", description: EPIC_ID_DESC }, kind: { type: "string", enum: ["feature", "rule", "edge_case", "acceptance", "rfc"] } } },
  },
  {
    name: "studio_upsert_prd_block",
    description: "在指定项目迭代下新增或更新 PRD 块；更新已有条目会自动将关联画布页面与 Story 标脏并 SSE 实时刷新前端。",
    inputSchema: {
      type: "object",
      required: ["project_id", "id", "kind", "title", "content"],
      properties: {
        project_id: { type: "string", description: PROJECT_ID_DESC_WRITE },
        epic_id: { type: "string", description: EPIC_ID_DESC },
        id: { type: "string" },
        kind: { type: "string", enum: ["feature", "rule", "edge_case", "acceptance", "rfc"] },
        title: { type: "string" },
        content: { type: "string" },
        priority: { type: "string", enum: ["P0", "P1", "P2"] },
        screenIds: { type: "array", items: { type: "string" } },
        status: { type: "string", enum: ["draft", "in_review", "approved", "stale", "superseded"] },
      },
    },
  },
  {
    name: "studio_delete_prd_block",
    description: "删除指定项目迭代下的某条 PRD 块。",
    inputSchema: { type: "object", required: ["id"], properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, epic_id: { type: "string", description: EPIC_ID_DESC }, id: { type: "string" } } },
  },
  {
    name: "studio_audit_prd",
    description: "对指定项目迭代执行确定性 PRD 规范体检并回写批注。",
    inputSchema: { type: "object", properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, epic_id: { type: "string", description: EPIC_ID_DESC } } },
  },
  {
    name: "studio_list_screens",
    description: "列出指定项目迭代画布中的全部屏幕节点、跳转连线与评审图钉。",
    inputSchema: { type: "object", properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, epic_id: { type: "string", description: EPIC_ID_DESC } } },
  },
  {
    name: "studio_upsert_screen",
    description: "在指定项目迭代画布（可选 board_id 指定画布文件）上新增或更新活原型屏幕（支持自包含 htmlCode），自动清除 stale 状态并实时刷新浏览器。",
    inputSchema: {
      type: "object",
      required: ["id", "title", "route"],
      properties: {
        project_id: { type: "string", description: PROJECT_ID_DESC },
        epic_id: { type: "string", description: EPIC_ID_DESC },
        board_id: { type: "string", description: "目标画布文件 ID（省略默认写入主画布 board-main）" },
        id: { type: "string" },
        title: { type: "string" },
        route: { type: "string" },
        viewport: { type: "string", enum: ["mobile", "desktop"] },
        summary: { type: "string" },
        htmlCode: { type: "string" },
        linkedBlockIds: { type: "array", items: { type: "string" } },
        x: { type: "number" },
        y: { type: "number" },
        revisionNote: { type: "string" },
      },
    },
  },
  {
    name: "studio_upsert_edge",
    description: "新增或更新指定项目迭代中任意两个画布节点（原型屏/文档卡/表格/代码/图表/便签）之间的箭头连线。",
    inputSchema: {
      type: "object",
      required: ["source", "target", "label"],
      properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, epic_id: { type: "string", description: EPIC_ID_DESC }, board_id: { type: "string", description: "目标画布文件 ID（省略默认 board-main）" }, id: { type: "string" }, source: { type: "string" }, target: { type: "string" }, label: { type: "string" }, condition: { type: "string" } },
    },
  },
  {
    name: "studio_list_boards",
    description: "列出指定项目迭代下的全部画布文件与文件夹目录树（支持多画布文件管理）。",
    inputSchema: {
      type: "object",
      properties: {
        project_id: { type: "string", description: PROJECT_ID_DESC },
        epic_id: { type: "string", description: EPIC_ID_DESC },
      },
    },
  },
  {
    name: "studio_upsert_board",
    description: "新建或更新多文件无限画布目录中的文件夹（folder）或画布文件（board），支持按 parent_id 归类到文件夹。",
    inputSchema: {
      type: "object",
      required: ["project_id", "name"],
      properties: {
        project_id: { type: "string", description: PROJECT_ID_DESC_WRITE },
        epic_id: { type: "string", description: EPIC_ID_DESC },
        id: { type: "string" },
        node_type: { type: "string", enum: ["board", "folder"], description: "board=画布文件（默认），folder=目录文件夹" },
        parent_id: { type: "string", description: "父文件夹 ID（根目录可省略或传 null）" },
        name: { type: "string" },
        icon: { type: "string", enum: ["canvas", "prd", "ui", "arch", "meeting", "folder"] },
        description: { type: "string" },
        sort_order: { type: "number" },
      },
    },
  },
  {
    name: "studio_delete_board",
    description: "软删除指定画布文件或文件夹（文件夹内画布将自动安全移回根目录，禁止删除最后一张画布）。",
    inputSchema: {
      type: "object",
      required: ["project_id", "id"],
      properties: {
        project_id: { type: "string", description: PROJECT_ID_DESC_WRITE },
        epic_id: { type: "string", description: EPIC_ID_DESC },
        id: { type: "string" },
      },
    },
  },
  {
    name: "studio_list_canvas_blocks",
    description: "列出指定项目迭代无限画布中的全部空间富内容卡片（支持按 board_id 和 block_type 过滤）。",
    inputSchema: {
      type: "object",
      properties: {
        project_id: { type: "string", description: PROJECT_ID_DESC },
        epic_id: { type: "string", description: EPIC_ID_DESC },
        board_id: { type: "string", description: "按画布文件 ID 过滤（省略则返回全部画布卡片）" },
        block_type: { type: "string", enum: ["doc", "table", "code", "image", "mermaid", "sticky", "frame"] },
      },
    },
  },
  {
    name: "studio_upsert_canvas_block",
    description: "在指定画布文件（board_id，省略=主画布）上新增或更新空间富内容卡片（doc/table/code/mermaid/image/sticky/frame），支持坐标与宽高持久化并 SSE 实时刷新画布。",
    inputSchema: {
      type: "object",
      required: ["project_id", "block_type"],
      properties: {
        project_id: { type: "string", description: PROJECT_ID_DESC_WRITE },
        epic_id: { type: "string", description: EPIC_ID_DESC },
        board_id: { type: "string", description: "目标画布文件 ID（省略默认 board-main）" },
        id: { type: "string" },
        block_type: { type: "string", enum: ["doc", "table", "code", "image", "mermaid", "sticky", "frame"] },
        title: { type: "string" },
        content: { type: "string", description: "doc/sticky 为 Markdown 文本，code 为源码，mermaid 为 Mermaid 语法，image/frame 为说明文案" },
        color: { type: "string", description: "可选主题色标（如 amber / emerald / sky / rose / violet）" },
        x: { type: "number" },
        y: { type: "number" },
        width: { type: "number" },
        height: { type: "number" },
        zIndex: { type: "number" },
        linkedBlockId: { type: "string", description: "可选关联的结构化 PRD 块 ID（如 FEAT-01）" },
        data: {
          type: "object",
          description: "结构化扩展载荷：table 用 {columns: string[], rows: string[][]}；code 用 {language: string}；image 用 {imageDataUrl?: string, imageUrl?: string, caption?: string}",
        },
      },
    },
  },
  {
    name: "studio_delete_canvas_block",
    description: "软删除无限画布中的某张空间卡片（移入回收站，必须显式传 project_id 与 id）。",
    inputSchema: {
      type: "object",
      required: ["project_id", "id"],
      properties: {
        project_id: { type: "string", description: PROJECT_ID_DESC_WRITE },
        epic_id: { type: "string", description: EPIC_ID_DESC },
        id: { type: "string" },
      },
    },
  },
  {
    name: "studio_update_tokens",
    description: "更新项目级共享 Design Tokens（对该项目下全部迭代画布实时生效换肤）。",
    inputSchema: {
      type: "object",
      properties: {
        project_id: { type: "string", description: PROJECT_ID_DESC },
        brandColor: { type: "string" },
        brandSecondary: { type: "string" },
        surfaceBg: { type: "string" },
        cardBg: { type: "string" },
        textPrimary: { type: "string" },
        textMuted: { type: "string" },
        radiusPx: { type: "number" },
        fontScale: { type: "number" },
        safeAreaBottom: { type: "boolean" },
      },
    },
  },
  {
    name: "studio_add_pin",
    description: "在指定项目迭代的某屏坐标上添加一条跨角色评审图钉。",
    inputSchema: {
      type: "object",
      required: ["screenId", "content"],
      properties: {
        project_id: { type: "string", description: PROJECT_ID_DESC },
        epic_id: { type: "string", description: EPIC_ID_DESC },
        screenId: { type: "string" },
        xPercent: { type: "number" },
        yPercent: { type: "number" },
        authorRole: { type: "string", enum: ["pm", "ui", "dev", "qa"] },
        authorName: { type: "string" },
        content: { type: "string" },
      },
    },
  },
  {
    name: "studio_resolve_pin",
    description: "关闭指定评审图钉并记录修订说明。",
    inputSchema: { type: "object", required: ["pinId", "appliedNote"], properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, epic_id: { type: "string", description: EPIC_ID_DESC }, pinId: { type: "string" }, appliedNote: { type: "string" } } },
  },
  {
    name: "studio_upsert_story",
    description: "新增或更新指定项目迭代的研发看板 Story 任务卡片（todo / in_progress / in_review / done）。",
    inputSchema: {
      type: "object",
      required: ["project_id", "id"],
      properties: {
        project_id: { type: "string", description: PROJECT_ID_DESC_WRITE },
        epic_id: { type: "string", description: EPIC_ID_DESC },
        id: { type: "string" },
        title: { type: "string" },
        role: { type: "string", enum: ["frontend", "backend", "fullstack", "qa"] },
        priority: { type: "string", enum: ["P0", "P1", "P2"] },
        assignee: { type: "string" },
        estimateHours: { type: "number" },
        branchName: { type: "string" },
        status: { type: "string", enum: ["todo", "in_progress", "in_review", "done"] },
        linkedBlockIds: { type: "array", items: { type: "string" } },
        linkedScreenIds: { type: "array", items: { type: "string" } },
        checklist: { type: "array", items: { type: "string" } },
      },
    },
  },
  {
    name: "studio_upsert_api_spec",
    description: "新增或更新指定项目迭代的后端接口契约。",
    inputSchema: {
      type: "object",
      required: ["method", "path", "summary"],
      properties: {
        project_id: { type: "string", description: PROJECT_ID_DESC },
        epic_id: { type: "string", description: EPIC_ID_DESC },
        method: { type: "string", enum: ["GET", "POST", "PUT", "DELETE"] },
        path: { type: "string" },
        summary: { type: "string" },
        idempotent: { type: "boolean" },
        authRequired: { type: "boolean" },
        requestExample: { type: "string" },
        responseExample: { type: "string" },
      },
    },
  },
  { name: "studio_list_stale_items", description: "列出指定项目迭代中被自动标脏（stale）的画布屏幕与研发 Story。", inputSchema: { type: "object", properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, epic_id: { type: "string", description: EPIC_ID_DESC } } } },
  { name: "studio_create_snapshot", description: "为指定项目迭代创建 PRD 与 Design Tokens 版本快照。", inputSchema: { type: "object", required: ["label"], properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, epic_id: { type: "string", description: EPIC_ID_DESC }, label: { type: "string" }, note: { type: "string" } } } },
  { name: "studio_export_handoff_markdown", description: "导出指定项目迭代的完整结构化研发交付 Spec（供 Coding Agent 直接消费）。", inputSchema: { type: "object", properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, epic_id: { type: "string", description: EPIC_ID_DESC } } } },
  { name: "studio_list_test_cases", description: "列出指定项目迭代的全部 QA 测试用例及执行通过率。", inputSchema: { type: "object", properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, epic_id: { type: "string", description: EPIC_ID_DESC } } } },
  {
    name: "studio_upsert_test_case",
    description: "新增或更新一条测试用例及其执行结果（untested / passed / failed / blocked）。",
    inputSchema: {
      type: "object",
      required: ["project_id", "id"],
      properties: {
        project_id: { type: "string", description: PROJECT_ID_DESC_WRITE },
        epic_id: { type: "string", description: EPIC_ID_DESC },
        id: { type: "string" },
        title: { type: "string" },
        priority: { type: "string", enum: ["P0", "P1", "P2"] },
        linkedBlockId: { type: "string" },
        linkedScreenId: { type: "string" },
        precondition: { type: "string" },
        steps: { type: "array", items: { type: "string" } },
        expected: { type: "string" },
        status: { type: "string", enum: ["untested", "passed", "failed", "blocked"] },
        lastRunner: { type: "string" },
      },
    },
  },
  {
    name: "studio_delete_test_case",
    description: "软删除指定项目下的一条 QA 测试用例（写入 deleted_at 进入回收站，非硬删；必须显式传 project_id）。",
    inputSchema: {
      type: "object",
      required: ["project_id", "id"],
      properties: {
        project_id: { type: "string", description: PROJECT_ID_DESC_WRITE },
        epic_id: { type: "string", description: EPIC_ID_DESC },
        id: { type: "string" },
      },
    },
  },
  { name: "studio_generate_test_cases_from_prd", description: "确定性从当前迭代 PRD 的验收标准（AC）与异常边界（Edge Cases）批量派生测试用例。", inputSchema: { type: "object", properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, epic_id: { type: "string", description: EPIC_ID_DESC } } } },
  { name: "studio_list_bugs", description: "列出指定项目迭代的全部 Bug 缺陷单及生命周期状态（active / confirmed / resolved / closed）。", inputSchema: { type: "object", properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, epic_id: { type: "string", description: EPIC_ID_DESC }, status: { type: "string", enum: ["active", "confirmed", "resolved", "closed"] } } } },
  {
    name: "studio_upsert_bug",
    description: "提交或推进一条 Bug 缺陷单（支持自动在画布页面上扎 Bug 钉；关单时自动关闭关联图钉）。",
    inputSchema: {
      type: "object",
      required: ["project_id", "id"],
      properties: {
        project_id: { type: "string", description: PROJECT_ID_DESC_WRITE },
        epic_id: { type: "string", description: EPIC_ID_DESC },
        id: { type: "string" },
        title: { type: "string" },
        severity: { type: "string", enum: ["blocker", "critical", "major", "minor"] },
        status: { type: "string", enum: ["active", "confirmed", "resolved", "closed"] },
        linkedBlockId: { type: "string" },
        linkedStoryId: { type: "string" },
        linkedScreenId: { type: "string" },
        linkedPinId: { type: "string" },
        reporter: { type: "string" },
        assignee: { type: "string" },
        reproSteps: { type: "string" },
        resolutionNote: { type: "string" },
        autoPinOnScreen: { type: "boolean" },
      },
    },
  },
  // ---- Agile, QA, Search, Pipelines, Batch RPCs & v5 Traceability/Ordering (57 total) ----
  { name: "studio_list_work_items", description: "列出项目级统一工作项（支持按 item_type / cycle_id / module_id 过滤）。", inputSchema: { type: "object", properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, epic_id: { type: "string" }, cycle_id: { type: "string" }, module_id: { type: "string" }, item_type: { type: "string", enum: ["story", "bug", "task", "sub_item"] } } } },
  { name: "studio_upsert_work_item", description: "新增或更新统一工作项（story / bug / task / sub_item），支持挂载到 Cycle、Module、Parent 与 PRD/画布。", inputSchema: { type: "object", required: ["project_id", "id"], properties: { project_id: { type: "string", description: PROJECT_ID_DESC_WRITE }, epic_id: { type: "string" }, cycle_id: { type: "string" }, module_id: { type: "string" }, parent_id: { type: "string" }, id: { type: "string" }, item_type: { type: "string", enum: ["story", "bug", "task", "sub_item"] }, title: { type: "string" }, description: { type: "string" }, status: { type: "string" }, priority: { type: "string" }, assignee: { type: "string" }, due_date: { type: "string" } } } },
  { name: "studio_link_work_items", description: "建立两个工作项之间的阻塞/关联/重复关系（blocks / blocked_by / relates_to / duplicate）。", inputSchema: { type: "object", required: ["source_id", "target_id", "relation_type"], properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, source_id: { type: "string" }, target_id: { type: "string" }, relation_type: { type: "string", enum: ["blocks", "blocked_by", "relates_to", "duplicate"] } } } },
  { name: "studio_list_intake", description: "列出项目分诊收件箱（Intake）中的所有待处理反馈与线索。", inputSchema: { type: "object", properties: { project_id: { type: "string", description: PROJECT_ID_DESC } } } },
  { name: "studio_create_intake", description: "向项目 Intake 收件箱投递一条新需求线索或缺陷反馈。", inputSchema: { type: "object", required: ["title"], properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, title: { type: "string" }, description: { type: "string" }, priority: { type: "string" }, linked_screen_id: { type: "string" } } } },
  { name: "studio_triage_intake", description: "对 Intake 条目进行分诊（accepted 可自动创建工作项 / declined / duplicate）。", inputSchema: { type: "object", required: ["intake_id", "decision"], properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, intake_id: { type: "string" }, decision: { type: "string", enum: ["accepted", "declined", "duplicate"] }, item_type: { type: "string", enum: ["story", "bug", "task"] }, cycle_id: { type: "string" }, module_id: { type: "string" } } } },
  { name: "studio_list_cycles", description: "列出项目的迭代冲刺（Cycles）及起止时间。", inputSchema: { type: "object", properties: { project_id: { type: "string", description: PROJECT_ID_DESC } } } },
  { name: "studio_upsert_cycle", description: "创建或更新一个 Cycle 冲刺周期。", inputSchema: { type: "object", required: ["name", "start_date", "end_date"], properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, id: { type: "string" }, name: { type: "string" }, description: { type: "string" }, start_date: { type: "string" }, end_date: { type: "string" }, status: { type: "string", enum: ["draft", "active", "completed"] } } } },
  { name: "studio_list_modules", description: "列出项目的长期功能模块（Modules）。", inputSchema: { type: "object", properties: { project_id: { type: "string", description: PROJECT_ID_DESC } } } },
  { name: "studio_upsert_module", description: "创建或更新项目的功能模块（Module）。", inputSchema: { type: "object", required: ["name"], properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, id: { type: "string" }, name: { type: "string" }, description: { type: "string" }, lead: { type: "string" }, status: { type: "string" } } } },
  { name: "studio_list_test_suites", description: "列出项目测试目录树（TestSuite）。", inputSchema: { type: "object", properties: { project_id: { type: "string", description: PROJECT_ID_DESC } } } },
  { name: "studio_create_test_run", description: "创建独立的测试回归执行批次（TestRun），保留每次回归历史。", inputSchema: { type: "object", required: ["project_id", "name"], properties: { project_id: { type: "string", description: PROJECT_ID_DESC_WRITE }, epic_id: { type: "string", description: EPIC_ID_DESC }, test_plan_id: { type: "string" }, name: { type: "string" }, environment: { type: "string" } } } },
  { name: "studio_list_test_runs", description: "列出项目的全部测试回归批次（TestRun）及通过率统计，供中枢与 QA 查阅历史实跑证据。", inputSchema: { type: "object", properties: { project_id: { type: "string", description: PROJECT_ID_DESC } } } },
  { name: "studio_get_test_run", description: "查询单个测试批次（TestRun）的完整逐条用例结果、实跑证据 notes 与关联 Bug。", inputSchema: { type: "object", required: ["test_run_id"], properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, test_run_id: { type: "string" } } } },
  { name: "studio_batch_upsert_prd_blocks", description: "批量新增或更新 PRD 需求块（一次 RPC 写入多条 feature/rule/edge_case/acceptance，大幅提升立项效率）。", inputSchema: { type: "object", required: ["project_id", "blocks"], properties: { project_id: { type: "string", description: PROJECT_ID_DESC_WRITE }, epic_id: { type: "string", description: EPIC_ID_DESC }, blocks: { type: "array", items: { type: "object" } } } } },
  { name: "studio_record_test_result", description: "记录某个测试批次（TestRun）中某条用例的执行结果。", inputSchema: { type: "object", required: ["project_id", "test_run_id", "test_case_id", "status"], properties: { project_id: { type: "string", description: PROJECT_ID_DESC_WRITE }, test_run_id: { type: "string" }, test_case_id: { type: "string" }, status: { type: "string", enum: ["untested", "passed", "failed", "blocked"] }, notes: { type: "string" }, linked_bug_id: { type: "string" } } } },
  { name: "studio_batch_upsert_test_cases", description: "批量新增或更新测试用例（一次 RPC 写入多条用例，大幅降低 QA 拆解用例轮次与耗时）。", inputSchema: { type: "object", required: ["project_id", "items"], properties: { project_id: { type: "string", description: PROJECT_ID_DESC_WRITE }, epic_id: { type: "string", description: EPIC_ID_DESC }, items: { type: "array", description: "测试用例数组，每项结构同 studio_upsert_test_case", items: { type: "object" } } } } },
  { name: "studio_batch_record_test_results", description: "批量记录某个测试批次（TestRun）中多条用例的实跑结果与证据（一次 RPC 写完几十条用例，避免逐条调用超时）。", inputSchema: { type: "object", required: ["project_id", "test_run_id", "results"], properties: { project_id: { type: "string", description: PROJECT_ID_DESC_WRITE }, test_run_id: { type: "string" }, results: { type: "array", items: { type: "object", required: ["test_case_id", "status"], properties: { test_case_id: { type: "string" }, status: { type: "string", enum: ["untested", "passed", "failed", "blocked"] }, notes: { type: "string" }, linked_bug_id: { type: "string" } } } } } } },
  { name: "studio_search", description: "使用全库 FTS5 索引跨模块检索 PRD、屏幕、工作项、测试用例与接口契约。", inputSchema: { type: "object", required: ["query"], properties: { project_id: { type: "string" }, query: { type: "string" }, limit: { type: "number" } } } },
  { name: "studio_undo_agent_run", description: "按 agent_run_id 一键回滚某次 Agent 批量操作产生的所有变更。", inputSchema: { type: "object", required: ["agent_run_id"], properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, agent_run_id: { type: "string" } } } },
  { name: "studio_ingest_ci_report", description: "上报 CI 自动化单测/E2E 报告（支持 JSON 或 junit_xml 原生解析）并写入 QA 发布门禁。", inputSchema: { type: "object", properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, epic_id: { type: "string" }, suite_name: { type: "string" }, branch: { type: "string" }, commit_sha: { type: "string" }, total_count: { type: "number" }, passed_count: { type: "number" }, failed_count: { type: "number" }, coverage_pct: { type: "number" }, junit_xml: { type: "string" } } } },
  { name: "studio_generate_changelog", description: "基于迭代已完成的 Story/Task、已修复 Bug、定稿 PRD、关联 PR 与最新 CI 报告自动生成 Markdown Changelog。", inputSchema: { type: "object", properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, epic_id: { type: "string", description: EPIC_ID_DESC }, version: { type: "string" } } } },
  { name: "studio_create_release", description: "校验四维发布门禁并签发提测/预发布/正式发布单（存在未关阻断缺陷时硬拦截，支持自动附带 Changelog 与部署钩子）。", inputSchema: { type: "object", required: ["version", "title"], properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, epic_id: { type: "string", description: EPIC_ID_DESC }, version: { type: "string" }, title: { type: "string" }, status: { type: "string", enum: ["testing", "staging", "released"] }, notes: { type: "string" }, auto_changelog: { type: "boolean" }, trigger_deploy: { type: "boolean" }, force_override: { type: "boolean" }, override_reason: { type: "string" } } } },
  { name: "studio_trigger_ops_alert", description: "上报线上监控/运维告警（按指纹自动去重，严重告警自动建 P0 阻断 Bug，普通告警进入 Intake 收件箱）。", inputSchema: { type: "object", required: ["title"], properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, title: { type: "string" }, severity: { type: "string" }, service: { type: "string" }, env: { type: "string" }, fingerprint: { type: "string" }, message: { type: "string" } } } },
  { name: "studio_upsert_cycle_retro", description: "记录或更新冲刺迭代复盘（做得好的 / 待改进 / 改进行动项）。", inputSchema: { type: "object", required: ["cycle_id"], properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, cycle_id: { type: "string" }, summary: { type: "string" }, went_well: { type: "array", items: { type: "string" } }, to_improve: { type: "array", items: { type: "string" } }, action_items: { type: "array", items: { type: "object" } } } } },
  { name: "studio_get_engineering_metrics", description: "获取项目工程效能指标（交付周期 Lead Time、周吞吐趋势、CI 健康度与覆盖率、发布频率、线上缺陷逃逸率）。", inputSchema: { type: "object", properties: { project_id: { type: "string", description: PROJECT_ID_DESC } } } },
  { name: "studio_get_traceability_matrix", description: "获取指定迭代的端到端需求追溯矩阵 (RTM)：每个 PRD 块对应的画布页面、研发工单、API 接口、测试用例与覆盖缺口。", inputSchema: { type: "object", properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, epic_id: { type: "string", description: EPIC_ID_DESC } } } },
  { name: "studio_reorder_work_items", description: "批量更新工作项在看板/列表中的人工排序（ordered_ids 数组）。", inputSchema: { type: "object", required: ["ordered_ids"], properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, ordered_ids: { type: "array", items: { type: "string" } } } } },
  { name: "studio_reorder_prd_blocks", description: "批量调整迭代中 PRD 规格块的目录顺序（ordered_ids 数组）。", inputSchema: { type: "object", required: ["ordered_ids"], properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, epic_id: { type: "string", description: EPIC_ID_DESC }, ordered_ids: { type: "array", items: { type: "string" } } } } },
  { name: "studio_rollback_screen", description: "将指定画布原型屏幕一键回滚到某个历史修订版本（target_version）。", inputSchema: { type: "object", required: ["screen_id", "target_version"], properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, epic_id: { type: "string", description: EPIC_ID_DESC }, screen_id: { type: "string" }, target_version: { type: "number" } } } },
  { name: "studio_trigger_workflow_event", description: "向 Astmora 产研流转总线发送阶段交接事件（如立项冻结、评审通过、提测、Bug 通知、QA 通过），自动路由给项目专属智能体组。", inputSchema: { type: "object", required: ["event_type"], properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, event_type: { type: "string", enum: ["project.initiated", "prd.snapshot_frozen", "prd.changed_stale", "review.approved", "dev.ready_for_qa", "bug.created", "bug.reopened", "qa.passed"] }, summary: { type: "string" }, ref_id: { type: "string" }, bounce_count: { type: "number" }, pm_agent_id: { type: "string" }, has_ui: { type: "boolean" } } } },
];

export const CLI_METHODS = RAW_CLI_METHODS.map((method) => {
  if (!isProjectScopedWriteMethod(method.name) || !method.inputSchema?.properties?.project_id) {
    return method;
  }
  const existingReq = Array.isArray(method.inputSchema.required) ? method.inputSchema.required : [];
  const required = existingReq.includes("project_id") ? existingReq : ["project_id", ...existingReq];
  return {
    ...method,
    inputSchema: {
      ...method.inputSchema,
      required,
      properties: {
        ...method.inputSchema.properties,
        project_id: {
          ...method.inputSchema.properties.project_id,
          description: PROJECT_ID_DESC_WRITE,
        },
      },
    },
  };
});

export async function dispatchStudioTool(repo, actor, name, args = {}) {
  const wsId = actor?.workspaceId || repo.defaultWorkspaceId();
  const pid = () =>
    isProjectScopedWriteMethod(name)
      ? requireExplicitProjectId(repo, wsId, args)
      : repo.resolveProjectId(wsId, explicitProjectCandidate(args) || undefined);
  const eid = (p) => repo.resolveEpicId(p, args.epic_id || args.epicId);

  switch (name) {
    case "studio_list_projects":
      return { projects: repo.listProjectSummaries(wsId) };
    case "studio_create_project":
      return repo.createProject(actor, args);
    case "studio_get_project": {
      const p = pid();
      const ws = repo.getWorkspace(p);
      if (args.epic_id || args.epicId) {
        const targetE = eid(p);
        return { project: ws.project, epic: ws.epics.find((e) => e.id === targetE) || null };
      }
      return ws;
    }
    case "studio_list_epics": {
      const ws = repo.getWorkspace(pid());
      return {
        projectId: ws.project.id,
        epics: ws.epics.map((e) => ({
          id: e.id,
          name: e.name,
          status: e.status,
          summary: e.summary,
          prdCount: e.prdBlocks.length,
          screenCount: e.screens.length,
          openPinCount: e.pins.filter((p) => !p.resolved).length,
          storyCount: e.stories.length,
          bugCount: e.bugs.length,
        })),
      };
    }
    case "studio_create_epic":
      return repo.createEpic(actor, pid(), args);
    case "studio_list_prd_blocks": {
      const p = pid();
      const e = eid(p);
      const ws = repo.getWorkspace(p);
      let blocks = ws.epics.find((x) => x.id === e)?.prdBlocks || [];
      if (args.kind) blocks = blocks.filter((b) => b.kind === args.kind);
      return { projectId: p, epicId: e, prdBlocks: blocks };
    }
    case "studio_upsert_prd_block": {
      const p = pid();
      const e = eid(p);
      return withResolvedProject(repo, p, { epicId: e, block: repo.upsertPrdBlock(actor, p, e, args) });
    }
    case "studio_batch_upsert_prd_blocks": {
      const p = pid();
      const e = eid(p);
      const rawBlocks = Array.isArray(args.blocks) ? args.blocks : Array.isArray(args.items) ? args.items : [];
      const blocks = rawBlocks.map((b) => repo.upsertPrdBlock(actor, p, b.epic_id || b.epicId || e, b));
      return withResolvedProject(repo, p, { ok: true, epicId: e, count: blocks.length, blocks });
    }
    case "studio_delete_prd_block": {
      const p = pid();
      const e = eid(p);
      repo.deletePrdBlock(actor, p, e, args.id);
      return { ok: true };
    }
    case "studio_audit_prd": {
      const p = pid();
      const e = eid(p);
      const res = repo.auditEpic(actor, p, e);
      return { issueCount: res.issueCount, summary: res.summary };
    }
    case "studio_list_screens": {
      const p = pid();
      const e = eid(p);
      const epic = repo.getWorkspace(p).epics.find((x) => x.id === e);
      const bid = args.board_id || args.boardId || null;
      const filterByBoard = (arr) =>
        bid ? (arr || []).filter((it) => (it.boardId || "board-main") === bid) : arr || [];
      return {
        projectId: p,
        epicId: e,
        screens: filterByBoard(epic?.screens),
        edges: filterByBoard(epic?.edges),
        pins: epic?.pins || [],
      };
    }
    case "studio_upsert_screen": {
      const p = pid();
      const e = eid(p);
      const htmlCode =
        args.htmlCode ||
        buildFallbackLiveHtml(args.title || args.id, args.route || `/${args.id}`, args.summary || "", args.viewport || "mobile", null, []);
      return {
        screen: repo.upsertScreen(
          actor,
          p,
          e,
          { ...args, boardId: args.board_id ?? args.boardId, htmlCode },
          args.revisionNote || "Agent 更新原型"
        ),
      };
    }
    case "studio_upsert_edge": {
      const p = pid();
      const e = eid(p);
      return { edge: repo.upsertEdge(actor, p, e, { ...args, boardId: args.board_id ?? args.boardId }) };
    }
    case "studio_update_tokens": {
      const p = pid();
      const ws = repo.getWorkspace(p);
      const nextTokens = { ...ws.project.tokens };
      for (const k of ["brandColor", "brandSecondary", "surfaceBg", "cardBg", "textPrimary", "textMuted", "radiusPx", "fontScale", "safeAreaBottom"]) {
        if (args[k] !== undefined) nextTokens[k] = args[k];
      }
      const updated = repo.saveProject(actor, p, { ...ws.project, tokens: nextTokens });
      return { tokens: updated.project.tokens };
    }
    case "studio_add_pin": {
      const p = pid();
      const e = eid(p);
      return { pin: repo.upsertPin(actor, p, e, args) };
    }
    case "studio_resolve_pin": {
      const p = pid();
      const e = eid(p);
      return { pin: repo.resolvePin(actor, p, e, args.pinId, args.appliedNote) };
    }
    case "studio_upsert_story": {
      const p = pid();
      const e = eid(p);
      return withResolvedProject(repo, p, {
        workItem: repo.upsertWorkItem(actor, p, {
          ...args,
          epicId: e,
          itemType: "story",
        }),
      });
    }
    case "studio_upsert_api_spec": {
      const p = pid();
      const e = eid(p);
      return { spec: repo.upsertApiSpec(actor, p, e, args) };
    }
    case "studio_list_stale_items": {
      const p = pid();
      const e = eid(p);
      const epic = repo.getWorkspace(p).epics.find((x) => x.id === e);
      return {
        staleScreens: (epic?.screens || []).filter((s) => s.stale),
        staleStories: (epic?.stories || []).filter((s) => s.stale),
      };
    }
    case "studio_create_snapshot": {
      const p = pid();
      const e = eid(p);
      return { snapshot: repo.createSnapshot(actor, p, e, args.label, args.note || "") };
    }
    case "studio_export_handoff_markdown": {
      const p = pid();
      const e = eid(p);
      return { markdown: repo.exportHandoffMarkdown(p, e) };
    }
    case "studio_list_test_cases": {
      const p = pid();
      const e = eid(p);
      const list = repo.listTestCases(p, e);
      const passed = list.filter((t) => t.status === "passed").length;
      return withResolvedProject(repo, p, { epicId: e, testCases: list, passRatio: list.length ? Math.round((passed / list.length) * 100) : 0 });
    }
    case "studio_upsert_test_case": {
      const p = pid();
      const e = eid(p);
      return withResolvedProject(repo, p, { epicId: e, testCase: repo.upsertTestCase(actor, p, { ...args, epicId: e }) });
    }
    case "studio_delete_test_case": {
      const p = pid();
      const id = String(args.id || args.test_case_id || "").trim();
      if (!id) throw httpErr(400, "id is required");
      repo.deleteTestCase(actor, p, id);
      return withResolvedProject(repo, p, { ok: true, id, deleted: true });
    }
    case "studio_generate_test_cases_from_prd": {
      const p = pid();
      const e = eid(p);
      const created = repo.generateTestCasesFromPrd(actor, p, e);
      return { createdCount: created.length, testCases: created };
    }
    case "studio_list_bugs": {
      const p = pid();
      const e = eid(p);
      let bugs = repo.listWorkItems(p, { epicId: e, itemType: "bug" });
      if (args.status) bugs = bugs.filter((b) => b.status === args.status);
      return { bugs };
    }
    case "studio_upsert_bug": {
      const p = pid();
      const e = eid(p);
      let linkedPinId = args.linkedPinId || null;
      if (args.autoPinOnScreen && args.linkedScreenId && !linkedPinId) {
        const pin = repo.upsertPin(actor, p, e, {
          screenId: args.linkedScreenId,
          authorRole: "qa",
          authorName: args.reporter || actor?.actorName || "QA Agent",
          content: `[Bug ${args.id}] ${args.title || ""}`,
          linkedBugId: args.id,
        });
        linkedPinId = pin.id;
      }
      return withResolvedProject(repo, p, {
        bug: repo.upsertWorkItem(actor, p, {
          ...args,
          epicId: e,
          itemType: "bug",
          linkedBlockIds: args.linkedBlockId ? [args.linkedBlockId] : undefined,
          linkedScreenIds: args.linkedScreenId ? [args.linkedScreenId] : undefined,
          linkedPinId,
        }),
      });
    }
    case "studio_list_work_items": {
      const p = pid();
      return withResolvedProject(repo, p, {
        workItems: repo.listWorkItems(p, {
          epicId: args.epic_id || args.epicId,
          cycleId: args.cycle_id || args.cycleId,
          moduleId: args.module_id || args.moduleId,
          itemType: args.item_type || args.itemType,
        }),
      });
    }
    case "studio_upsert_work_item": {
      const p = pid();
      return withResolvedProject(repo, p, {
        workItem: repo.upsertWorkItem(actor, p, {
          id: args.id,
          epicId: args.epic_id ?? args.epicId,
          cycleId: args.cycle_id ?? args.cycleId,
          moduleId: args.module_id ?? args.moduleId,
          parentId: args.parent_id ?? args.parentId,
          itemType: args.item_type ?? args.itemType,
          title: args.title,
          description: args.description,
          status: args.status,
          priority: args.priority,
          assignee: args.assignee,
          startDate: args.start_date ?? args.startDate,
          dueDate: args.due_date ?? args.dueDate,
        }),
      });
    }
    case "studio_link_work_items":
      return { relation: repo.addRelation(actor, pid(), args.source_id, args.target_id, args.relation_type) };
    case "studio_list_intake":
      return { intake: repo.listIntake(pid()) };
    case "studio_create_intake":
      return {
        intake: repo.upsertIntake(actor, pid(), {
          title: args.title,
          description: args.description || "",
          priority: args.priority || "P1",
          linkedScreenId: args.linked_screen_id || null,
          source: "agent",
        }),
      };
    case "studio_triage_intake":
      return repo.triageIntake(actor, pid(), args.intake_id, {
        decision: args.decision,
        itemType: args.item_type,
        cycleId: args.cycle_id,
        moduleId: args.module_id,
      });
    case "studio_list_cycles":
      return { cycles: repo.listCycles(pid()) };
    case "studio_upsert_cycle":
      return {
        cycle: repo.upsertCycle(actor, pid(), {
          id: args.id,
          name: args.name,
          description: args.description,
          startDate: args.start_date,
          endDate: args.end_date,
          status: args.status,
        }),
      };
    case "studio_list_modules":
      return { modules: repo.listModules(pid()) };
    case "studio_upsert_module":
      return { module: repo.upsertModule(actor, pid(), args) };
    case "studio_list_test_suites":
      return { suites: repo.listTestSuites(pid()) };
    case "studio_create_test_run": {
      const p = pid();
      return withResolvedProject(
        repo,
        p,
        repo.createTestRun(actor, p, {
          epicId: args.epic_id,
          testPlanId: args.test_plan_id,
          name: args.name,
          environment: args.environment || "staging",
        })
      );
    }
    case "studio_list_test_runs": {
      const p = pid();
      const runs = repo.listTestRuns(p).map((run) => {
        const results = repo.getTestRunResults(p, run.id);
        const passed = results.filter((r) => r.status === "passed").length;
        const failed = results.filter((r) => r.status === "failed").length;
        const blocked = results.filter((r) => r.status === "blocked").length;
        const untested = results.filter((r) => r.status === "untested").length;
        return {
          ...run,
          total: results.length,
          passed,
          failed,
          blocked,
          untested,
          passRatio: results.length ? Math.round((passed / results.length) * 100) : 0,
        };
      });
      return { projectId: p, runs };
    }
    case "studio_get_test_run": {
      const p = pid();
      const runId = args.test_run_id || args.testRunId || args.id;
      const run = repo.listTestRuns(p).find((r) => r.id === runId);
      if (!run) throw httpErr(404, `TestRun not found: ${runId}`);
      const results = repo.getTestRunResults(p, run.id);
      const passed = results.filter((r) => r.status === "passed").length;
      const failed = results.filter((r) => r.status === "failed").length;
      return { run, total: results.length, passed, failed, results };
    }
    case "studio_record_test_result": {
      const p = pid();
      return withResolvedProject(repo, p, {
        result: repo.recordTestRunResult(actor, p, args.test_run_id, {
          testCaseId: args.test_case_id,
          status: args.status,
          notes: args.notes || "",
          linkedBugId: args.linked_bug_id || null,
        }),
      });
    }
    case "studio_batch_upsert_test_cases": {
      const p = pid();
      const e = eid(p);
      const rawItems = Array.isArray(args.items) ? args.items : Array.isArray(args.test_cases) ? args.test_cases : [];
      const testCases = rawItems.map((item) => repo.upsertTestCase(actor, p, { ...item, epicId: item.epic_id || item.epicId || e }));
      return withResolvedProject(repo, p, { ok: true, count: testCases.length, testCases });
    }
    case "studio_batch_record_test_results": {
      const p = pid();
      const runId = args.test_run_id || args.testRunId;
      const rawResults = Array.isArray(args.results) ? args.results : Array.isArray(args.items) ? args.items : [];
      const recorded = rawResults.map((item) =>
        repo.recordTestRunResult(actor, p, runId, {
          testCaseId: item.test_case_id || item.testCaseId,
          status: item.status,
          notes: item.notes || "",
          linkedBugId: item.linked_bug_id || item.linkedBugId || null,
        })
      );
      return withResolvedProject(repo, p, { ok: true, test_run_id: runId, count: recorded.length, results: recorded });
    }
    case "studio_search":
      return {
        hits: repo.search(args.query, args.project_id ? pid() : null, args.limit || 30, actor?.workspaceId),
      };
    case "studio_undo_agent_run":
      return { ok: true, reverted: repo.undoAgentRun(actor, pid(), args.agent_run_id || args.runId) };
    case "studio_ingest_ci_report":
      return {
        report: repo.ingestCiReport(actor, pid(), {
          epicId: args.epic_id || args.epicId,
          suiteName: args.suite_name || args.suiteName,
          branch: args.branch,
          commitSha: args.commit_sha || args.commitSha,
          totalCount: args.total_count ?? args.totalCount,
          passedCount: args.passed_count ?? args.passedCount,
          failedCount: args.failed_count ?? args.failedCount,
          coveragePct: args.coverage_pct ?? args.coveragePct,
          junitXml: args.junit_xml || args.junitXml,
        }),
      };
    case "studio_generate_changelog": {
      const p = pid();
      return { markdown: repo.generateEpicChangelog(p, eid(p), args.version || "") };
    }
    case "studio_create_release": {
      const p = pid();
      return {
        release: await repo.createRelease(actor, p, eid(p), {
          version: args.version,
          title: args.title,
          status: args.status || "testing",
          notes: args.notes || "",
          autoChangelog: Boolean(args.auto_changelog ?? args.autoChangelog),
          triggerDeploy: Boolean(args.trigger_deploy ?? args.triggerDeploy),
          forceOverride: Boolean(args.force_override ?? args.forceOverride),
          overrideReason: args.override_reason || args.overrideReason || "",
        }),
      };
    }
    case "studio_trigger_ops_alert":
      return repo.ingestOpsAlert(actor, pid(), args);
    case "studio_upsert_cycle_retro":
      return {
        retro: repo.upsertCycleRetro(actor, pid(), args.cycle_id || args.cycleId, {
          summary: args.summary,
          wentWell: args.went_well || args.wentWell || [],
          toImprove: args.to_improve || args.toImprove || [],
          actionItems: args.action_items || args.actionItems || [],
        }),
      };
    case "studio_get_engineering_metrics":
      return repo.getEngineeringMetrics(pid());
    case "studio_get_traceability_matrix": {
      const p = pid();
      return repo.getEpicTraceability(p, eid(p));
    }
    case "studio_reorder_work_items":
      return repo.reorderWorkItems(actor, pid(), args.ordered_ids || args.orderedIds || []);
    case "studio_reorder_prd_blocks": {
      const p = pid();
      return {
        prdBlocks: repo.reorderPrdBlocks(actor, p, eid(p), args.ordered_ids || args.orderedIds || []),
      };
    }
    case "studio_rollback_screen": {
      const p = pid();
      return {
        screen: repo.rollbackScreen(
          actor,
          p,
          eid(p),
          args.screen_id || args.screenId,
          args.target_version ?? args.targetVersion
        ),
      };
    }
    case "studio_list_boards": {
      const p = pid();
      const e = eid(p);
      return withResolvedProject(repo, p, { epicId: e, canvasBoards: repo.listCanvasBoards(p, e) });
    }
    case "studio_upsert_board": {
      const p = pid();
      const e = eid(p);
      const board = repo.upsertCanvasBoard(actor, p, e, {
        id: args.id,
        nodeType: args.node_type ?? args.nodeType,
        parentId: args.parent_id ?? args.parentId,
        name: args.name,
        icon: args.icon,
        description: args.description,
        sortOrder: args.sort_order ?? args.sortOrder,
      });
      return withResolvedProject(repo, p, { epicId: e, board });
    }
    case "studio_delete_board": {
      const p = pid();
      const e = eid(p);
      const id = String(args.id || args.board_id || "").trim();
      if (!id) throw httpErr(400, "id is required");
      repo.deleteCanvasBoard(actor, p, e, id);
      return withResolvedProject(repo, p, { epicId: e, ok: true, id, deleted: true });
    }
    case "studio_list_canvas_blocks": {
      const p = pid();
      const e = eid(p);
      let list = repo.listCanvasBlocks(p, e, args.board_id || args.boardId || null);
      const bt = args.block_type || args.blockType;
      if (bt) list = list.filter((b) => b.blockType === bt);
      return withResolvedProject(repo, p, { epicId: e, canvasBlocks: list });
    }
    case "studio_upsert_canvas_block": {
      const p = pid();
      const e = eid(p);
      const block = repo.upsertCanvasBlock(actor, p, e, {
        id: args.id,
        boardId: args.board_id ?? args.boardId,
        blockType: args.block_type || args.blockType || args.type,
        title: args.title,
        content: args.content,
        color: args.color,
        x: args.x,
        y: args.y,
        width: args.width,
        height: args.height,
        zIndex: args.zIndex ?? args.z_index,
        linkedBlockId: args.linkedBlockId ?? args.linked_block_id,
        imageDataUrl: args.imageDataUrl ?? args.image_data_url,
        data: args.data,
      });
      return withResolvedProject(repo, p, { epicId: e, block });
    }
    case "studio_delete_canvas_block": {
      const p = pid();
      const e = eid(p);
      const id = String(args.id || args.block_id || "").trim();
      if (!id) throw httpErr(400, "id is required");
      repo.deleteCanvasBlock(actor, p, e, id);
      return withResolvedProject(repo, p, { epicId: e, ok: true, id, deleted: true });
    }
    case "studio_trigger_workflow_event": {
      const p = pid();
      const ws = repo.getWorkspace(p);
      const delivered = await notifyAstmoraWorkflow(repo, args.event_type, {
        studio_project_id: p,
        project_name: ws?.project?.name || "",
        astmora_project_id: ws?.project?.astmoraProjectId || "",
        project_slug: ws?.project?.astmoraProjectId || "",
        pm_agent_id: args.pm_agent_id || args.pmAgentId || "",
        has_ui: typeof args.has_ui === "boolean" ? args.has_ui : undefined,
        summary: args.summary || "",
        ref_id: args.ref_id || "",
        bounce_count: Number(args.bounce_count || 0),
        actor: actor?.actorName || "studio",
      });
      return { ok: true, event_type: args.event_type, studio_project_id: p, delivered };
    }
    default:
      throw Object.assign(new Error(`未知的 CLI 协同方法: ${name}`), { status: 400 });
  }
}
