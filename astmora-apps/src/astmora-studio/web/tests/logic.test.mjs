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

  test("5. McpModal documents exact 57 CLI methods matching server/src/mcp.mjs", async () => {
    const mcpModalSrc = fs.readFileSync(path.join(SRC_ROOT, "app/McpModal.tsx"), "utf8");
    const groupsBlock = mcpModalSrc.slice(
      mcpModalSrc.indexOf("const CLI_METHOD_GROUPS"),
      mcpModalSrc.indexOf("const TOTAL_METHODS")
    );
    const modalMethods = Array.from(groupsBlock.matchAll(/"(studio_[a-z0-9_]+)"/g)).map((m) => m[1]);
    assert.equal(modalMethods.length, 57, `Expected 57 methods in McpModal, got ${modalMethods.length}`);
    assert.equal(new Set(modalMethods).size, 57, "Duplicate method names found in McpModal");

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

    for (const rel of ["features/prd/PrdView.tsx", "app/DetailDrawer.tsx", "components/CommentsPanel.tsx"]) {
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
});
