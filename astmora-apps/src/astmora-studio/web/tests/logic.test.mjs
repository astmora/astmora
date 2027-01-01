import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { describe, test } from "node:test";
import { fileURLToPath } from "node:url";

const WEB_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SRC_ROOT = path.join(WEB_ROOT, "src");

function walkTsFiles(dir, out = []) {
  for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, ent.name);
    if (ent.isDirectory()) walkTsFiles(full, out);
    else if (/\.(ts|tsx)$/.test(ent.name)) out.push(full);
  }
  return out;
}

describe("Astmora Studio v5.0 Frontend Quality & Regression Guards", () => {
  test("1. No broken upload-image mismatch, dead taobao templates, or window.confirm calls", () => {
    const files = walkTsFiles(SRC_ROOT);
    assert.ok(files.length >= 25);
    for (const f of files) {
      const content = fs.readFileSync(f, "utf8");
      const rel = path.relative(SRC_ROOT, f);
      assert.doesNotMatch(content, /template:\s*["']upload-image["']/, `${rel} uses broken upload-image template`);
      assert.doesNotMatch(content, /taobao-home|taobao-detail|taobao-cart/, `${rel} contains dead taobao demo code`);
      assert.doesNotMatch(content, /\bwindow\.confirm\s*\(/, `${rel} uses native window.confirm instead of confirmDialog`);
      assert.doesNotMatch(content, /蓝湖红线/, `${rel} leaks competitor jargon 蓝湖红线`);
    }
  });

  test("2. Prototype template catalog covers both desktop & mobile with Design Tokens + data-inspect", () => {
    const tplPath = path.join(SRC_ROOT, "features/canvas/screenTemplates.ts");
    const content = fs.readFileSync(tplPath, "utf8");
    const desktopMatches = content.match(/viewport:\s*"desktop"/g) || [];
    const mobileMatches = content.match(/viewport:\s*"mobile"/g) || [];
    assert.ok(desktopMatches.length >= 4, "Expected at least 4 desktop prototype templates");
    assert.ok(mobileMatches.length >= 4, "Expected at least 4 mobile prototype templates");
    assert.match(content, /--studio-brand/);
    assert.match(content, /--studio-radius/);
    assert.match(content, /data-inspect=/);
  });

  test("3. Structured requirement templates cover feature, story, rule, RFC & bug report", () => {
    const docTplPath = path.join(SRC_ROOT, "lib/docTemplates.ts");
    const content = fs.readFileSync(docTplPath, "utf8");
    for (const id of ["feature_spec", "user_story", "business_rule", "rfc_adr", "bug_report", "gfm_table"]) {
      assert.ok(content.includes(`id: "${id}"`), `Missing doc template: ${id}`);
    }
  });

  test("4. Dark mode safety: MermaidPreview & ScreenInspectorModal use CSS vars instead of hardcoded white panels", () => {
    const mermaidSrc = fs.readFileSync(path.join(SRC_ROOT, "features/prd/MermaidPreview.tsx"), "utf8");
    assert.match(mermaidSrc, /isDark\s*\?\s*"dark"\s*:\s*"neutral"/);
    assert.doesNotMatch(mermaidSrc, /bg-white/);

    const inspectorSrc = fs.readFileSync(path.join(SRC_ROOT, "features/canvas/ScreenInspectorModal.tsx"), "utf8");
    assert.doesNotMatch(inspectorSrc, /bg-\[#f7f7f8\]/);
    assert.doesNotMatch(inspectorSrc, /border-\[#e8e9ed\]/);
    assert.match(inspectorSrc, /Escape/);
  });

  test("5. McpModal documents exact 63 CLI methods matching server/src/mcp.mjs", async () => {
    const mcpModalSrc = fs.readFileSync(path.join(SRC_ROOT, "app/McpModal.tsx"), "utf8");
    const groupsBlock = mcpModalSrc.slice(
      mcpModalSrc.indexOf("const CLI_METHOD_GROUPS"),
      mcpModalSrc.indexOf("const TOTAL_METHODS")
    );
    const modalMethods = Array.from(groupsBlock.matchAll(/"(studio_[a-z0-9_]+)"/g)).map((m) => m[1]);
    assert.equal(modalMethods.length, 63, `Expected 63 methods in McpModal, got ${modalMethods.length}`);
    assert.equal(new Set(modalMethods).size, 63, "Duplicate method names found in McpModal");

    const { CLI_METHODS } = await import(path.join(WEB_ROOT, "../server/src/mcp.mjs"));
    const serverMethods = CLI_METHODS.map((m) => m.name).sort();
    assert.deepEqual([...modalMethods].sort(), serverMethods, "McpModal methods drifted from server mcp.mjs");
  });

  test("6. v5.0 Rich Markdown: native Mermaid fenced rendering, Image Lightbox & universal Ctrl+V screenshot paste", () => {
    const mdView = fs.readFileSync(path.join(SRC_ROOT, "components/MarkdownView.tsx"), "utf8");
    assert.match(mdView, /MermaidPreview/, "MarkdownView must lazy-render ```mermaid blocks");
    assert.match(mdView, /lightbox/, "MarkdownView must include click-to-zoom image lightbox");

    const mediaLib = fs.readFileSync(path.join(SRC_ROOT, "lib/markdownMedia.ts"), "utf8");
    assert.match(mediaLib, /extractPastedImageFile/);
    assert.match(mediaLib, /uploadImageAsMarkdown/);

    for (const rel of ["features/prd/PrdBlockEditorCard.tsx", "app/DetailDrawer.tsx", "components/CommentsPanel.tsx"]) {
      const src = fs.readFileSync(path.join(SRC_ROOT, rel), "utf8");
      assert.match(src, /extractPastedImageFile/, `${rel} missing Ctrl+V image paste handler`);
      assert.match(src, /uploadImageAsMarkdown/, `${rel} missing uploadImageAsMarkdown helper`);
    }
  });

  test("7. v5.0 UI Prototype Engine: PRD->Prototype generator, Live Token Studio, Visual Block Builder, Hotspots & Present Mode", () => {
    const genSrc = fs.readFileSync(path.join(SRC_ROOT, "features/canvas/prdToPrototype.ts"), "utf8");
    assert.match(genSrc, /export function compileVisualSectionsToHtml/);
    assert.match(genSrc, /export function buildPrototypeFromPrdBlock/);
    assert.match(genSrc, /--studio-brand/);
    assert.match(genSrc, /data-inspect=/);
    assert.match(genSrc, /data-toast=/, "Generated HTML should use quote-safe data-toast attributes");

    const prdSrc = fs.readFileSync(path.join(SRC_ROOT, "features/prd/PrdView.tsx"), "utf8");
    assert.match(prdSrc, /buildPrototypeFromPrdBlock/);
    assert.match(prdSrc, /nonGoals/);
    assert.match(prdSrc, /reviewModal/);

    const canvasSrc = fs.readFileSync(path.join(SRC_ROOT, "features/canvas/CanvasView.tsx"), "utf8");
    assert.match(canvasSrc, /LiveTokenDrawer/);
    assert.match(canvasSrc, /effectiveTokens/);
    assert.match(canvasSrc, /presentOnOpen/);

    const inspectorSrc = fs.readFileSync(path.join(SRC_ROOT, "features/canvas/ScreenInspectorModal.tsx"), "utf8");
    assert.match(inspectorSrc, /VisualBlockBuilderPanel/);
    assert.match(inspectorSrc, /"hotspot"/);
    assert.match(inspectorSrc, /presentMode/);
    assert.match(inspectorSrc, /parseEdgeHotspot/);
  });

  test("8. v5.0 RBAC & UX Consistency across QA, Cycles, Modules, Intake, MyWork & Hub views", () => {
    const qaSrc = fs.readFileSync(path.join(SRC_ROOT, "features/qa/QaView.tsx"), "utf8");
    assert.match(qaSrc, /canWrite/);
    assert.match(qaSrc, /confirmDialog/);
    assert.match(qaSrc, /快速提 Bug/);

    const cyclesSrc = fs.readFileSync(path.join(SRC_ROOT, "features/cycles/CyclesView.tsx"), "utf8");
    assert.match(cyclesSrc, /canWrite/);

    const modulesSrc = fs.readFileSync(path.join(SRC_ROOT, "features/modules/ModulesView.tsx"), "utf8");
    assert.match(modulesSrc, /canWrite/);

    const intakeSrc = fs.readFileSync(path.join(SRC_ROOT, "features/intake/IntakeView.tsx"), "utf8");
    assert.match(intakeSrc, /沉淀为 PRD/);
    assert.match(intakeSrc, /notifyToast/);

    const myWorkSrc = fs.readFileSync(path.join(SRC_ROOT, "features/my-work/MyWorkView.tsx"), "utf8");
    assert.match(myWorkSrc, /canAdmin/);
    assert.match(myWorkSrc, /confirmDialog/);
    assert.match(myWorkSrc, /onlyUnread/);

    const hubSrc = fs.readFileSync(path.join(SRC_ROOT, "features/hub/HubView.tsx"), "utf8");
    assert.match(hubSrc, /staleScreenCount/);
    assert.match(hubSrc, /openPinCount/);
  });

  test("9. Security & Hygiene: postMessage source validation, CSS token sanitization & zero unused deps", () => {
    const sandboxSrc = fs.readFileSync(path.join(SRC_ROOT, "features/canvas/LiveHtmlSandbox.tsx"), "utf8");
    assert.match(sandboxSrc, /ev\.source !== iframeRef\.current\?\.contentWindow/);
    assert.match(sandboxSrc, /ev\.source !== window\.parent/);
    assert.match(sandboxSrc, /sanitizeCssToken/);

    const appSrc = fs.readFileSync(path.join(SRC_ROOT, "App.tsx"), "utf8");
    assert.match(appSrc, /event\.source !== window\.parent/);
    assert.match(appSrc, /event\.origin !== window\.location\.origin/);

    const themeSrc = fs.readFileSync(path.join(SRC_ROOT, "lib/astmoraTheme.ts"), "utf8");
    assert.match(themeSrc, /ev\.source !== window\.parent/);
    assert.match(themeSrc, /isSafeCssVarValue/);

    const pkg = JSON.parse(fs.readFileSync(path.join(WEB_ROOT, "package.json"), "utf8"));
    assert.equal(pkg.dependencies["react-router-dom"], undefined, "Unused react-router-dom should stay removed");
    assert.equal(pkg.dependencies["zod"], undefined, "Unused zod should stay removed");
  });

  test("10. Runtime unit test: PRD LCS line diff handles same, add, del & large-block fallback", async () => {
    const { computeLineDiff } = await import(path.join(SRC_ROOT, "features/prd/prdDiff.ts"));
    const diff = computeLineDiff("line1\nline2\nline3", "line1\nline2-mod\nline3\nline4");
    assert.deepEqual(diff, [
      { type: "same", text: "line1" },
      { type: "del", text: "line2" },
      { type: "add", text: "line2-mod" },
      { type: "same", text: "line3" },
      { type: "add", text: "line4" },
    ]);

    const hugeA = Array.from({ length: 250 }, (_, i) => `a${i}`).join("\n");
    const hugeB = Array.from({ length: 250 }, (_, i) => `b${i}`).join("\n");
    const fallback = computeLineDiff(hugeA, hugeB);
    assert.equal(fallback.length, 500);
    assert.equal(fallback[0].type, "del");
    assert.equal(fallback[499].type, "add");
  });

  test("11. Runtime unit test: ScreenInspector hotspot serialization, relative guides & color helpers", async () => {
    const {
      parseEdgeHotspot,
      serializeEdgeHotspot,
      computeRelativeGuides,
      rgbToHex,
      generateReactCodeExport,
    } = await import(path.join(SRC_ROOT, "features/canvas/screenInspectorUtils.ts"));

    const rect = { x: 10, y: 20, w: 30, h: 12 };
    assert.deepEqual(parseEdgeHotspot(serializeEdgeHotspot(rect)), rect);
    assert.equal(parseEdgeHotspot("not-json"), null);
    assert.equal(parseEdgeHotspot(null), null);

    assert.equal(rgbToHex("rgb(32, 116, 74)"), "#20744A");
    assert.equal(rgbToHex("transparent"), "transparent");

    const outer = {
      tag: "div", inspectKey: "card", left: 0, top: 0, width: 200, height: 100,
      rightGap: 0, bottomGap: 0, fontSize: "14px", fontWeight: "400",
      color: "#000", backgroundColor: "#fff", borderRadius: "8px", padding: "0",
      cssSnippet: "", tailwindHint: "",
    };
    const inner = { ...outer, inspectKey: "btn", left: 20, top: 15, width: 100, height: 40 };
    const guides = computeRelativeGuides(outer, inner);
    assert.equal(guides.length, 4);
    assert.deepEqual(
      guides.map((g) => g.label),
      ["15", "45", "20", "80"]
    );

    const code = generateReactCodeExport(
      {
        id: "SCR-01",
        title: "登录页",
        route: "/login",
        viewport: "mobile",
        template: "live-html",
        summary: "登录流程",
        x: 0,
        y: 0,
        linkedBlockIds: ["FEAT-01"],
        stale: false,
        states: { normal: "", empty: "", loading: "", error: "" },
        revisions: [],
        version: 1,
      },
      {
        brandColor: "#20744a",
        brandSecondary: "#239956",
        surfaceBg: "#F4F4F4",
        cardBg: "#FFFFFF",
        textPrimary: "#1A1A1E",
        textMuted: "#6C6D76",
        radiusPx: 12,
        fontScale: 1,
        safeAreaBottom: true,
      }
    );
    assert.match(code, /export function SCR01Page\(\)/);
    assert.match(code, /FEAT-01/);
  });

  test("12. Runtime unit test: topological canvas DAG layout (cycles + orphans) & real React JSX export", async () => {
    const { computeTopologicalLayout } = await import(
      path.join(SRC_ROOT, "features/canvas/canvasLayout.ts")
    );
    const { generateReactCodeExport } = await import(
      path.join(SRC_ROOT, "features/canvas/screenInspectorUtils.ts")
    );

    const mkScreen = (id, viewport = "mobile") => ({
      id,
      title: id,
      route: `/${id}`,
      viewport,
      template: "live-html",
      summary: "",
      x: 0,
      y: 0,
      linkedBlockIds: [],
      stale: false,
      states: { normal: "", empty: "", loading: "", error: "" },
      revisions: [],
      version: 1,
    });
    const metrics = (vp) =>
      vp === "desktop"
        ? { cardWidth: 440, estimatedHeight: 368 }
        : { cardWidth: 272, estimatedHeight: 498 };

    // DAG: S1 -> S2 -> S3, S1 -> S4, plus disconnected orphan S_ORPHAN
    const dagPositions = computeTopologicalLayout(
      [mkScreen("S1"), mkScreen("S2"), mkScreen("S3"), mkScreen("S4"), mkScreen("S_ORPHAN")],
      [
        { id: "e1", source: "S1", target: "S2", label: "" },
        { id: "e2", source: "S2", target: "S3", label: "" },
        { id: "e3", source: "S1", target: "S4", label: "" },
      ],
      metrics
    );
    const byId = new Map(dagPositions.map((p) => [p.id, p]));
    assert.equal(byId.size, 5);
    assert.ok(byId.get("S1").x < byId.get("S2").x, "Root column must be left of depth-1");
    assert.ok(byId.get("S2").x < byId.get("S3").x, "Depth-1 must be left of depth-2");
    assert.equal(byId.get("S2").x, byId.get("S4").x, "Siblings share same column X");
    assert.notEqual(byId.get("S2").y, byId.get("S4").y, "Siblings stack vertically");
    assert.ok(
      byId.get("S_ORPHAN").y > Math.max(byId.get("S1").y, byId.get("S2").y, byId.get("S4").y),
      "Orphan screens are laid out below connected flow"
    );

    // Pure cycle C1 <-> C2 must terminate safely with finite distinct positions
    const cyclePositions = computeTopologicalLayout(
      [mkScreen("C1", "desktop"), mkScreen("C2", "desktop")],
      [
        { id: "ec1", source: "C1", target: "C2", label: "" },
        { id: "ec2", source: "C2", target: "C1", label: "" },
      ],
      metrics
    );
    assert.equal(cyclePositions.length, 2);
    for (const p of cyclePositions) {
      assert.ok(Number.isFinite(p.x) && Number.isFinite(p.y));
    }
    assert.notEqual(cyclePositions[0].x, cyclePositions[1].x);

    // Real React + Tailwind JSX generated from customSections
    const jsx = generateReactCodeExport(
      {
        ...mkScreen("SCR-PAY", "desktop"),
        title: "收银台结算",
        customSections: [
          { id: "h1", type: "hero", title: "订单确认", subtitle: "核对商品与发票", badge: "安全支付" },
          { id: "k1", type: "kpi", title: "金额", items: ["实付总额: ¥299", "优惠抵扣: ¥30"] },
          { id: "f1", type: "form", title: "开票信息", items: ["公司抬头 *", "纳税人识别号"] },
          { id: "l1", type: "list", title: "商品清单", items: ["Astmora Pro 年付订阅"] },
          { id: "c1", type: "cta", title: "支付操作", items: ["立即支付", "返回修改"] },
        ],
      },
      {
        brandColor: "#20744a",
        brandSecondary: "#239956",
        surfaceBg: "#F7F8FA",
        cardBg: "#FFFFFF",
        textPrimary: "#111827",
        textMuted: "#6B7280",
        radiusPx: 12,
        fontScale: 1,
        safeAreaBottom: true,
      }
    );
    assert.match(jsx, /export function SCRPAYPage\(\)/);
    assert.match(jsx, /<header/);
    assert.match(jsx, /订单确认/);
    assert.match(jsx, /¥299/);
    assert.match(jsx, /<input/);
    assert.match(jsx, /Astmora Pro 年付订阅/);
    assert.match(jsx, /立即支付/);
    assert.match(jsx, /返回修改/);
  });

  test("13. Wave 2 Human-AI Bridge, Engineering Pipeline, Live PRD Workspace & Canvas Upgrades", () => {
    const bridgeSrc = fs.readFileSync(path.join(SRC_ROOT, "lib/astmoraHostBridge.ts"), "utf8");
    assert.match(bridgeSrc, /export function publishStudioContext/);
    assert.match(bridgeSrc, /export async function dispatchAgentPrompt/);
    assert.match(bridgeSrc, /astmora:studio:context/);
    assert.match(bridgeSrc, /astmora:agent:dispatch/);
    assert.match(bridgeSrc, /ev\.source !== window\.parent/);

    const shellSrc = fs.readFileSync(path.join(SRC_ROOT, "app/AppShell.tsx"), "utf8");
    assert.match(shellSrc, /<EngineeringStageBar/);
    assert.match(shellSrc, /publishStudioContext/);

    const prdViewSrc = fs.readFileSync(path.join(SRC_ROOT, "features/prd/PrdView.tsx"), "utf8");
    assert.match(prdViewSrc, /useState<"doc" \| "blocks" \| "matrix">\("doc"\)/);
    assert.match(prdViewSrc, /<PrdLiveDocWorkspace/);

    const liveDocSrc = fs.readFileSync(path.join(SRC_ROOT, "features/prd/PrdLiveDocWorkspace.tsx"), "utf8");
    assert.match(liveDocSrc, /LiveScreenRenderer/);
    assert.match(liveDocSrc, /dispatchAgentPrompt/);
    assert.match(liveDocSrc, /publishStudioContext/);

    const canvasSrc = fs.readFileSync(path.join(SRC_ROOT, "features/canvas/LanhuFlowCanvas.tsx"), "utf8");
    assert.match(canvasSrc, /onlyRenderVisibleElements/);
    assert.match(canvasSrc, /naturalWidth/);
    assert.match(canvasSrc, /focusedNodeId/);

    const inspectorSrc = fs.readFileSync(path.join(SRC_ROOT, "features/canvas/ScreenInspectorModal.tsx"), "utf8");
    assert.match(inspectorSrc, /handleHotspotPointerDown/);
    assert.match(inspectorSrc, /dispatchElementPrompt/);
    assert.match(inspectorSrc, /publishStudioContext/);
  });

  test("14. Runtime unit test: All-in-Canvas smart paste parser, table->MD, workspace .md compiler & AI selection summary", async () => {
    const {
      parseClipboardIntoBlockDraft,
      tableToMarkdown,
      exportSpatialWorkspaceMarkdown,
      summarizeSelectionForAi,
    } = await import(path.join(SRC_ROOT, "features/canvas/canvasBlocksUtils.ts"));

    // 1. GFM Markdown table -> visual editable table
    const gfm = parseClipboardIntoBlockDraft("| 字段 | 类型 |\n| --- | --- |\n| id | string |\n| price | number |");
    assert.equal(gfm.blockType, "table");
    assert.deepEqual(gfm.data.columns, ["字段", "类型"]);
    assert.deepEqual(gfm.data.rows, [
      ["id", "string"],
      ["price", "number"],
    ]);

    // 2. Excel/Sheets TSV -> visual editable table
    const tsv = parseClipboardIntoBlockDraft("角色\t权限\t备注\n管理员\t全部\t最高权限\n成员\t读写\t标准");
    assert.equal(tsv.blockType, "table");
    assert.deepEqual(tsv.data.columns, ["角色", "权限", "备注"]);
    assert.equal(tsv.data.rows.length, 2);

    // 3. Mermaid flowchart & fenced mermaid -> mermaid block
    const mmd = parseClipboardIntoBlockDraft("flowchart LR\n  A --> B");
    assert.equal(mmd.blockType, "mermaid");
    const fencedMmd = parseClipboardIntoBlockDraft("```mermaid\nsequenceDiagram\n  A->>B: ping\n```");
    assert.equal(fencedMmd.blockType, "mermaid");

    // 4. JSON / SQL / fenced code -> code block with detected language
    const jsonBlk = parseClipboardIntoBlockDraft('{"orderId":"O1","paid":true}');
    assert.equal(jsonBlk.blockType, "code");
    assert.equal(jsonBlk.data.language, "json");
    const sqlBlk = parseClipboardIntoBlockDraft("CREATE TABLE users (id TEXT PRIMARY KEY);");
    assert.equal(sqlBlk.blockType, "code");
    assert.equal(sqlBlk.data.language, "sql");
    const tsBlk = parseClipboardIntoBlockDraft("```ts\nexport const x = 1;\n```");
    assert.equal(tsBlk.blockType, "code");
    assert.equal(tsBlk.data.language, "ts");

    // 5. Heading markdown -> doc block
    const docBlk = parseClipboardIntoBlockDraft("# 登录重构方案\n支持 Passkey 与 SSO");
    assert.equal(docBlk.blockType, "doc");
    assert.equal(docBlk.title, "登录重构方案");

    // 6. tableToMarkdown escapes pipes
    const mdTbl = tableToMarkdown(["A", "B"], [["x|y", "z"]]);
    assert.match(mdTbl, /x\\\|y/);

    // 7. exportSpatialWorkspaceMarkdown compiles Frame + Table + Code + Mermaid + PRD + Screens
    const fullMd = exportSpatialWorkspaceMarkdown(
      { id: "p1", name: "结算平台" },
      {
        id: "ep1",
        name: "MVP",
        summary: "重构支付体验",
        goals: ["提升下单转化率"],
        nonGoals: ["暂不做跨境币种"],
        prdBlocks: [
          { id: "FEAT-01", kind: "feature", title: "快捷收银台", priority: "P0", status: "approved", content: "支持一键支付", screenIds: ["SCR-01"] },
        ],
        screens: [
          { id: "SCR-01", title: "收银台", route: "/pay", viewport: "mobile", summary: "支付页", x: 900, y: 100, linkedBlockIds: ["FEAT-01"] },
        ],
        canvasBlocks: [
          { id: "FRM-1", blockType: "frame", title: "01 · 核心设计", x: 0, y: 0, width: 800, height: 600, zIndex: -10, color: "slate", content: "", data: {}, version: 1 },
          { id: "BLK-T1", blockType: "table", title: "支付状态表", x: 40, y: 40, width: 400, height: 220, zIndex: 1, color: "", content: "", data: { columns: ["状态", "含义"], rows: [["PAID", "已支付"]] }, version: 1 },
          { id: "BLK-C1", blockType: "code", title: "回调协议", x: 40, y: 300, width: 400, height: 200, zIndex: 1, color: "", content: '{"ok":true}', data: { language: "json" }, version: 1 },
        ],
        edges: [{ id: "e1", source: "BLK-T1", target: "SCR-01", label: "驱动 UI" }],
      }
    );
    assert.match(fullMd, /## 01 · 核心设计/);
    assert.match(fullMd, /\| PAID \| 已支付 \|/);
    assert.match(fullMd, /```json/);
    assert.match(fullMd, /FEAT-01/);
    assert.match(fullMd, /`BLK-T1` → `SCR-01`/);

    // 8. summarizeSelectionForAi computes right-side anchor beyond selection bounds
    const sel = summarizeSelectionForAi(
      [{ id: "SCR-01", title: "收银台", route: "/pay", viewport: "mobile", summary: "支付页", x: 400, y: 100, linkedBlockIds: [] }],
      [{ id: "BLK-T1", blockType: "table", title: "字段表", x: 50, y: 120, width: 300, height: 200, zIndex: 1, color: "", content: "", data: { columns: ["k"], rows: [["v"]] }, version: 1 }],
      new Map()
    );
    assert.equal(sel.anchorX, 400 + 272 + 80);
    assert.equal(sel.anchorY, 100);
    assert.match(sel.summaryText, /BLK-T1/);
    assert.match(sel.summaryText, /SCR-01/);
  });

  test("15. All-in-Canvas UI Architecture: 7 Spatial Node Renderers, Smart Paste, Multi-Select AI Bar & Unified Mode Switch", () => {
    const nodesSrc = fs.readFileSync(path.join(SRC_ROOT, "features/canvas/SpatialBlockNodes.tsx"), "utf8");
    for (const sym of [
      "DocCanvasNode",
      "TableCanvasNode",
      "CodeCanvasNode",
      "ImageCanvasNode",
      "MermaidCanvasNode",
      "StickyCanvasNode",
      "FrameCanvasNode",
      "NodeResizer",
    ]) {
      assert.ok(nodesSrc.includes(sym), `SpatialBlockNodes.tsx missing ${sym}`);
    }

    const flowSrc = fs.readFileSync(path.join(SRC_ROOT, "features/canvas/LanhuFlowCanvas.tsx"), "utf8");
    assert.match(flowSrc, /block_doc/);
    assert.match(flowSrc, /block_table/);
    assert.match(flowSrc, /block_code/);
    assert.match(flowSrc, /block_image/);
    assert.match(flowSrc, /block_mermaid/);
    assert.match(flowSrc, /block_sticky/);
    assert.match(flowSrc, /block_frame/);
    assert.match(flowSrc, /parseClipboardIntoBlockDraft/);
    assert.match(flowSrc, /onDispatchSelectionAi/);
    assert.match(flowSrc, /SelectionMode/);

    const canvasViewSrc = fs.readFileSync(path.join(SRC_ROOT, "features/canvas/CanvasView.tsx"), "utf8");
    assert.match(canvasViewSrc, /exportSpatialWorkspaceMarkdown/);
    assert.match(canvasViewSrc, /文档阅读流/);

    const prdViewSrc = fs.readFileSync(path.join(SRC_ROOT, "features/prd/PrdView.tsx"), "utf8");
    assert.match(prdViewSrc, /exportSpatialWorkspaceMarkdown/);
    assert.match(prdViewSrc, /无限画布/);
  });

  test("16. Runtime unit test: JSON Canvas 1.0 (.canvas) lossless round-trip, Obsidian external import & BoardMix UX guards", async () => {
    const { exportBoardToJsonCanvas, parseJsonCanvasFile } = await import(
      path.join(SRC_ROOT, "features/canvas/jsonCanvas.ts")
    );

    // 1. Astmora -> JSON Canvas 1.0 -> lossless import round-trip
    const exported = exportBoardToJsonCanvas(
      { id: "BRD-1", name: "订单主流程" },
      [
        {
          id: "SCR-1",
          projectId: "p1",
          epicId: "e1",
          boardId: "BRD-1",
          title: "收银台",
          route: "/pay",
          viewport: "mobile",
          template: "live-html",
          summary: "结算支付",
          x: 500,
          y: 100,
          linkedBlockIds: ["FEAT-01"],
          stale: false,
          htmlCode: "<div>Pay UI</div>",
          states: { normal: "n", empty: "e", loading: "l", error: "err" },
          revisions: [],
          version: 1,
        },
      ],
      [
        {
          id: "FRM-1",
          projectId: "p1",
          epicId: "e1",
          boardId: "BRD-1",
          blockType: "frame",
          title: "核心分区",
          x: 20,
          y: 20,
          width: 440,
          height: 360,
          zIndex: -10,
          color: "emerald",
          content: "",
          data: {},
          version: 1,
        },
        {
          id: "BLK-T1",
          projectId: "p1",
          epicId: "e1",
          boardId: "BRD-1",
          blockType: "table",
          title: "字段表",
          x: 40,
          y: 60,
          width: 380,
          height: 240,
          zIndex: 1,
          color: "",
          content: "",
          data: { columns: ["字段", "类型"], rows: [["id", "string"]] },
          version: 1,
        },
      ],
      [
        {
          id: "E-1",
          projectId: "p1",
          epicId: "e1",
          boardId: "BRD-1",
          source: "BLK-T1",
          target: "SCR-1",
          label: "驱动画面",
        },
      ],
      new Map()
    );

    assert.equal(exported.nodes.length, 3);
    assert.equal(exported.edges.length, 1);
    assert.equal(exported.nodes.find((n) => n.id === "FRM-1")?.type, "group");
    assert.equal(exported.astmoraMeta?.spec, "jsoncanvas-1.0");

    const reimported = parseJsonCanvasFile(JSON.stringify(exported), "p1", "e1", "BRD-NEW");
    assert.equal(reimported.screens.length, 1);
    assert.equal(reimported.screens[0].htmlCode, "<div>Pay UI</div>");
    assert.equal(reimported.blocks.length, 2);
    assert.equal(reimported.blocks.find((b) => b.blockType === "table")?.data?.rows?.[0]?.[0], "id");
    assert.equal(reimported.edges.length, 1);
    assert.equal(reimported.edges[0].label, "驱动画面");

    // 2. Pure external Obsidian JSON Canvas 1.0 import (zero astmora metadata)
    const obsidianCanvas = JSON.stringify({
      nodes: [
        { id: "g1", type: "group", x: 0, y: 0, width: 600, height: 400, label: "Obsidian 分区" },
        { id: "t1", type: "text", x: 40, y: 40, width: 320, height: 200, text: "| Key | Val |\n|---|---|\n| a | 1 |" },
        { id: "m1", type: "text", x: 400, y: 40, width: 320, height: 200, text: "flowchart LR\n  X --> Y" },
      ],
      edges: [{ id: "oe1", fromNode: "t1", toNode: "m1", label: "关联" }],
    });
    const ext = parseJsonCanvasFile(obsidianCanvas, "p1", "e1", "BRD-OBS");
    assert.equal(ext.blocks.length, 3);
    assert.ok(ext.blocks.some((b) => b.blockType === "frame" && b.title === "Obsidian 分区"));
    assert.ok(ext.blocks.some((b) => b.blockType === "table"));
    assert.ok(ext.blocks.some((b) => b.blockType === "mermaid"));
    assert.equal(ext.edges.length, 1);

    // 3. BoardMix UX & Multi-File Directory architecture guards
    const flowSrc = fs.readFileSync(path.join(SRC_ROOT, "features/canvas/LanhuFlowCanvas.tsx"), "utf8");
    assert.match(flowSrc, /frameCarryRef/, "Frame dragging must carry enclosed child nodes");
    assert.match(flowSrc, /react-flow__(?:pane|renderer)/, "Double-clicking empty pane must spawn a doc card");
    const nodesSrc = fs.readFileSync(path.join(SRC_ROOT, "features/canvas/SpatialBlockNodes.tsx"), "utf8");
    assert.match(nodesSrc, /QuickBranchButtons/, "Cards must expose BoardMix edge (+) branch buttons");
    assert.match(nodesSrc, /FloatingCardContextBar/, "Cards must show floating contextual toolbar when selected");
    const treeSrc = fs.readFileSync(path.join(SRC_ROOT, "features/canvas/BoardTreeSidebar.tsx"), "utf8");
    assert.match(treeSrc, /BOARD_TEMPLATES/);
  });

  test("17. Runtime unit test: CanvasHistoryStack Undo/Redo, Magnetic Snap Guides, Clipboard Clone & Ergonomics", async () => {
    const {
      CanvasHistoryStack,
      computeSnapGuides,
      cloneBlocksForPaste,
      parseCsvToTableData,
    } = await import(path.join(SRC_ROOT, "features/canvas/canvasHistory.ts"));

    // 1. CanvasHistoryStack push / undo / redo / branch reset
    const stack = new CanvasHistoryStack(3);
    assert.equal(stack.canUndo, false);
    assert.equal(stack.canRedo, false);
    stack.push("step-1", { kind: "delete_edge", edge: { id: "e1", source: "a", target: "b", label: "" } });
    stack.push("step-2", { kind: "delete_edge", edge: { id: "e2", source: "a", target: "c", label: "" } });
    stack.push("step-3", { kind: "delete_edge", edge: { id: "e3", source: "b", target: "c", label: "" } });
    stack.push("step-4", { kind: "delete_edge", edge: { id: "e4", source: "c", target: "d", label: "" } });
    assert.equal(stack.depth.past, 3, "Stack must respect maxSize cap");
    assert.equal(stack.undoLabel, "step-4");

    const u1 = stack.popUndo();
    assert.equal(u1?.label, "step-4");
    assert.equal(stack.canRedo, true);
    assert.equal(stack.redoLabel, "step-4");

    const r1 = stack.popRedo();
    assert.equal(r1?.label, "step-4");
    assert.equal(stack.canRedo, false);

    stack.popUndo();
    stack.push("branch-new", { kind: "delete_edge", edge: { id: "e5", source: "x", target: "y", label: "" } });
    assert.equal(stack.canRedo, false, "Pushing a new action must clear redo branch");

    // 2. Magnetic alignment snapping within threshold
    const snapped = computeSnapGuides(
      { id: "B", x: 104, y: 305, width: 300, height: 200 },
      [{ id: "A", x: 100, y: 80, width: 300, height: 200 }],
      7
    );
    assert.equal(snapped.snappedX, 100, "Must snap left edge X=104 to sibling X=100");
    assert.equal(snapped.snappedY, 305, "Y outside threshold must not snap");
    assert.equal(snapped.guides.length, 1);
    assert.equal(snapped.guides[0].orientation, "v");

    // 3. Clipboard clone remaps IDs, preserves internal edges, strips linkedBlockId
    const cloned = cloneBlocksForPaste(
      [
        { id: "B1", projectId: "p", epicId: "e", boardId: "b1", blockType: "doc", title: "A", x: 10, y: 20, width: 300, height: 200, zIndex: 1, color: "", content: "hi", data: {}, linkedBlockId: "FEAT-01", version: 2 },
        { id: "B2", projectId: "p", epicId: "e", boardId: "b1", blockType: "sticky", title: "B", x: 400, y: 20, width: 200, height: 180, zIndex: 1, color: "amber", content: "note", data: {}, linkedBlockId: null, version: 1 },
      ],
      [
        { id: "E1", projectId: "p", epicId: "e", boardId: "b1", source: "B1", target: "B2", label: "关联" },
        { id: "E2", projectId: "p", epicId: "e", boardId: "b1", source: "B1", target: "OUTSIDE", label: "外部" },
      ],
      "b2",
      { dx: 40, dy: 40 }
    );
    assert.equal(cloned.blocks.length, 2);
    assert.notEqual(cloned.blocks[0].id, "B1");
    assert.equal(cloned.blocks[0].boardId, "b2");
    assert.equal(cloned.blocks[0].linkedBlockId, null);
    assert.equal(cloned.blocks[0].x, 50);
    assert.equal(cloned.edges.length, 1, "Only internal edges between cloned blocks should be copied");
    assert.equal(cloned.edges[0].source, cloned.blocks[0].id);
    assert.equal(cloned.edges[0].target, cloned.blocks[1].id);

    // 4. CSV file drop parser
    const csv = parseCsvToTableData('名称,说明\n"订单,主表",核心流水\n用户表,账号信息');
    assert.ok(csv);
    assert.deepEqual(csv.columns, ["名称", "说明"]);
    assert.equal(csv.rows[0][0], "订单,主表");

    // 5. Ergonomics source invariants
    const flowSrc = fs.readFileSync(path.join(SRC_ROOT, "features/canvas/LanhuFlowCanvas.tsx"), "utf8");
    assert.match(flowSrc, /useState<"hand" \| "select">\("select"\)/, "Default tool must be Pointer/Select");
    assert.match(flowSrc, /e\.code === "Space"/, "Hold Space must activate temporary Hand Pan");
    assert.match(flowSrc, /SnapGuidesLayer/, "Magnetic alignment guides must render in canvas");
    assert.match(flowSrc, /onDrop=\{/, "OS file drag-and-drop must be supported");
    const treeSrc = fs.readFileSync(path.join(SRC_ROOT, "features/canvas/BoardTreeSidebar.tsx"), "utf8");
    assert.match(treeSrc, /text\/x-astmora-board/, "Boards must support drag-and-drop into folders");
  });

  test("18. Runtime unit test: Multi-Select Alignment, Distribution, Frame Grouping, Non-Overlapping Spawn & Widescreen Layout", async () => {
    const {
      alignBoxes,
      distributeBoxes,
      computeGroupFrameBounds,
      findNonOverlappingSpawnPos,
    } = await import(path.join(SRC_ROOT, "features/canvas/canvasHistory.ts"));
    const { computeUnifiedCanvasLayout } = await import(
      path.join(SRC_ROOT, "features/canvas/canvasLayout.ts")
    );

    const sample = [
      { id: "A", x: 100, y: 50, width: 200, height: 100 },
      { id: "B", x: 260, y: 180, width: 240, height: 120 },
      { id: "C", x: 700, y: 90, width: 200, height: 100 },
    ];

    // 1. Align left / right / top / centerX
    const leftAligned = alignBoxes(sample, "left");
    assert.deepEqual(leftAligned.map((p) => p.x), [100, 100, 100]);
    const rightAligned = alignBoxes(sample, "right");
    assert.deepEqual(rightAligned.map((p) => p.x), [700, 660, 700]);
    const topAligned = alignBoxes(sample, "top");
    assert.deepEqual(topAligned.map((p) => p.y), [50, 50, 50]);

    // 2. Horizontal distribution produces equal gaps between A, B, C
    const dist = distributeBoxes(sample, "horizontal", 24);
    const gapAB = dist[1].x - (dist[0].x + 200);
    const gapBC = dist[2].x - (dist[1].x + 240);
    assert.ok(Math.abs(gapAB - gapBC) <= 1, `Expected equal gaps, got ${gapAB} vs ${gapBC}`);

    // 3. One-click Group Frame wraps all selected boxes with generous top padding
    const grp = computeGroupFrameBounds(sample, 36, 56, 36);
    assert.ok(grp);
    assert.equal(grp.x, 100 - 36);
    assert.equal(grp.y, 50 - 56);
    assert.equal(grp.width, 900 - 100 + 72);
    assert.equal(grp.height, 300 - 50 + 56 + 36);

    // 4. Non-overlapping spawn cascades away from colliding existing card
    const pos = findNonOverlappingSpawnPos(
      { x: 100, y: 50 },
      { width: 300, height: 200 },
      [{ id: "A", x: 100, y: 50, width: 300, height: 200 }]
    );
    assert.ok(pos.x > 100 || pos.y > 50, "Spawn must cascade away from colliding card");

    // 5. Widescreen layout places small screen set beside a 10-card 4-col grid
    const blocks = [
      { id: "F1", blockType: "frame", x: 0, y: 0, width: 500, height: 400 },
      ...Array.from({ length: 10 }, (_, i) => ({
        id: `B${i}`,
        blockType: "doc",
        x: 0,
        y: 0,
        width: 360,
        height: 220,
      })),
    ];
    const layout = computeUnifiedCanvasLayout(
      [{ id: "S1", viewport: "desktop", x: 0, y: 0 }],
      blocks,
      [],
      () => ({ cardWidth: 480, estimatedHeight: 410 })
    );
    const frameLayout = layout.blockLayouts.find((b) => b.id === "F1");
    const screenPos = layout.screenPositions.find((s) => s.id === "S1");
    assert.ok(frameLayout && screenPos);
    assert.ok(screenPos.x > frameLayout.x + frameLayout.width, "1-3 screens should sit beside blocks for widescreen readability");

    // 6. UI polish guards
    const flowSrc = fs.readFileSync(path.join(SRC_ROOT, "features/canvas/LanhuFlowCanvas.tsx"), "utf8");
    assert.match(flowSrc, /CanvasZoomHud/, "Live zoom % HUD and shortcut guide must be rendered");
    assert.match(flowSrc, /handleGroupSelectedIntoFrame/, "Multi-select bar must support 1-click Frame grouping");
    const nodesSrc = fs.readFileSync(path.join(SRC_ROOT, "features/canvas/SpatialBlockNodes.tsx"), "utf8");
    assert.match(nodesSrc, /isBorderless/, "Doc cards must support borderless pure-text canvas mode");
    const treeSrc = fs.readFileSync(path.join(SRC_ROOT, "features/canvas/BoardTreeSidebar.tsx"), "utf8");
    assert.match(treeSrc, /onDuplicateBoard/, "File tree must support 1-click board duplication");
  });
});
