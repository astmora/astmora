#!/usr/bin/env node

// src/index.mjs
import fs4 from "node:fs";
import http from "node:http";
import path5 from "node:path";
import { fileURLToPath } from "node:url";

// src/repo.mjs
import { EventEmitter } from "node:events";
import path2 from "node:path";
import { DatabaseSync } from "node:sqlite";

// src/blobs.mjs
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

class LocalFsBlobStore {
  constructor(dataDir) {
    this.root = path.join(dataDir, "blobs");
    fs.mkdirSync(this.root, { recursive: true });
  }
  backendName() {
    return "local-fs";
  }
  _pathFor(sha256) {
    const clean = String(sha256 || "").trim().toLowerCase();
    if (!/^[0-9a-f]{64}$/.test(clean)) {
      throw new Error(`Invalid blob sha256: ${sha256}`);
    }
    return path.join(this.root, clean.slice(0, 2), clean);
  }
  put(bytes, mimeType = "application/octet-stream") {
    const buf = Buffer.isBuffer(bytes) ? bytes : Buffer.from(bytes);
    const sha256 = crypto.createHash("sha256").update(buf).digest("hex");
    const target = this._pathFor(sha256);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    if (!fs.existsSync(target)) {
      fs.writeFileSync(target, buf, { mode: 384 });
    }
    const mimeFile = `${target}.mime`;
    if (!fs.existsSync(mimeFile)) {
      fs.writeFileSync(mimeFile, String(mimeType || "application/octet-stream"), "utf8");
    }
    return { sha256, sizeBytes: buf.length, mimeType: String(mimeType || "application/octet-stream") };
  }
  get(sha256) {
    const target = this._pathFor(sha256);
    if (!fs.existsSync(target))
      return null;
    const bytes = fs.readFileSync(target);
    const mimeFile = `${target}.mime`;
    let mimeType = "application/octet-stream";
    if (fs.existsSync(mimeFile)) {
      mimeType = fs.readFileSync(mimeFile, "utf8").trim() || mimeType;
    }
    return { bytes, mimeType };
  }
  getUtf8(sha256) {
    if (!sha256)
      return null;
    try {
      const item = this.get(sha256);
      return item ? item.bytes.toString("utf8") : null;
    } catch {
      return null;
    }
  }
}

// src/logic.mjs
import crypto2 from "node:crypto";
function nowIso() {
  return new Date().toISOString();
}
function newId(prefix = "") {
  const raw = crypto2.randomUUID().replace(/-/g, "").slice(0, 14);
  return prefix ? `${prefix}-${raw}` : crypto2.randomUUID();
}
function sanitizeId(raw) {
  const trimmed = String(raw || "").trim();
  if (!trimmed)
    throw Object.assign(new Error("identifier cannot be empty"), { status: 400 });
  const out = trimmed.replace(/[^A-Za-z0-9_-]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 64);
  if (!out || out === "." || out === "..") {
    throw Object.assign(new Error(`Invalid identifier: ${raw}`), { status: 400 });
  }
  return out;
}
function escapeHtml(s) {
  return String(s ?? "").replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;").replace(/'/g, "&#39;");
}
function truncateChars(s, maxChars) {
  const arr = Array.from(String(s ?? ""));
  return arr.length <= maxChars ? arr.join("") : `${arr.slice(0, maxChars).join("")}…`;
}
function parseDataUrl(dataUrl) {
  const s = String(dataUrl || "");
  if (!s.startsWith("data:"))
    return null;
  const idx = s.indexOf(";base64,");
  if (idx < 0)
    return null;
  const mime = s.slice(5, idx).trim() || "application/octet-stream";
  const buf = Buffer.from(s.slice(idx + 8).trim(), "base64");
  return { mime, buf };
}
function defaultTokens(platform = "web-saas", brandColor = "#20744a") {
  return {
    brandColor: brandColor || "#20744a",
    brandSecondary: "#239956",
    surfaceBg: "#F4F4F4",
    cardBg: "#FFFFFF",
    textPrimary: "#1A1A1E",
    textMuted: "#6C6D76",
    radiusPx: 12,
    fontScale: 1,
    safeAreaBottom: platform === "mobile-h5" || platform === "miniapp"
  };
}
function defaultUserRoles() {
  return [
    { name: "核心用户", permissions: ["访问主流程", "提交核心操作"] },
    { name: "管理员", permissions: ["审核配置", "查看操作日志"] }
  ];
}
function defaultScreenStates() {
  return {
    normal: "正常数据加载态",
    empty: "暂无数据空态引导",
    loading: "骨架屏加载中",
    error: "网络异常重试兜底"
  };
}
function lintPrdBlocks(blocks, screens = [], platform = "") {
  const vagueRe = /美观|好看|流畅|快速|体验好|高可用|稳定|简洁大方|合适|酌情|尽量|大约|可能|尽快/;
  const givenRe = /Given/i;
  const whenRe = /When/i;
  const thenRe = /Then/i;
  const ruleRe = /权限|校验|超时|回滚|锁|幂等|重试|快照/;
  const edgeRe = /提示|Toast|弹窗|回滚|重试|置灰/;
  const isHeadless = ["cli", "api", "backend", "service", "worker", "library"].includes(String(platform || "").trim().toLowerCase());
  const screenLinkedBlockIds = new Set();
  for (const sc of screens || []) {
    for (const bid of sc?.linkedBlockIds || []) {
      if (bid) screenLinkedBlockIds.add(String(bid));
    }
  }
  const updatedBlocks = blocks.map((block) => {
    let auditNote = null;
    const hasLinkedScreen = isHeadless || (Array.isArray(block.screenIds) && block.screenIds.length > 0) || screenLinkedBlockIds.has(String(block.id));
    const text = `${block.title || ""} ${block.content || ""}`;
    if (vagueRe.test(text)) {
      const matched = text.match(vagueRe)?.[0] || "模糊词";
      auditNote = {
        severity: "medium",
        message: `检测到不可量化描述「${matched}」，研发与测试无法直接验收。`,
        suggestion: "改为可量化指标或明确交互约束（如首屏 LCP < 1.5s、标题最多 2 行省略）。",
        resolved: false
      };
    } else if (!hasLinkedScreen) {
      auditNote = {
        severity: "high",
        message: "该 PRD 条目未绑定任何画布页面，存在 UI 漏画或开发漏实现风险。",
        suggestion: "绑定到对应画布屏幕，后续修改将自动触发 Stale 提醒。",
        resolved: false
      };
    } else if ((block.content || "").trim().length < 15) {
      auditNote = {
        severity: "low",
        message: "规格描述过短（< 15 字），缺少足够上下文。",
        suggestion: "补充触发条件、边界异常与可验证的预期结果。",
        resolved: false
      };
    } else if (block.kind === "acceptance" && !(givenRe.test(block.content || "") && whenRe.test(block.content || "") && thenRe.test(block.content || ""))) {
      auditNote = {
        severity: "medium",
        message: "验收标准未使用标准 Given / When / Then 句式，不利于自动生成测试脚本。",
        suggestion: "补齐前置条件（Given）、动作（When）与可观测结果（Then）。",
        resolved: false
      };
    } else if (block.kind === "rule" && !ruleRe.test(block.content || "")) {
      auditNote = {
        severity: "high",
        message: "业务规则缺少异常边界或服务端强校验描述。",
        suggestion: "补充并发锁、权限校验、幂等或超时兜底逻辑。",
        resolved: false
      };
    } else if (block.kind === "edge_case" && !edgeRe.test(block.content || "")) {
      auditNote = {
        severity: "low",
        message: "异常场景未明确给用户的界面反馈文案或降级动作。",
        suggestion: "写明具体 Toast/弹窗提示文案与重试引导。",
        resolved: false
      };
    } else if (block.status === "draft" && block.kind === "rule") {
      auditNote = {
        severity: "medium",
        message: "该核心规则仍处于草稿态，尚未定稿确认。",
        suggestion: "评审确认后将状态切为「已定稿」，再通知 Astmora 研发 Agent 推进。",
        resolved: false
      };
    }
    return { ...block, auditNote };
  });
  const issueCount = updatedBlocks.filter((b) => b.auditNote && !b.auditNote.resolved).length;
  const summary = issueCount > 0 ? `规则体检完成：发现 ${issueCount} 处待优化项，已挂载到对应 PRD 段落（可交由 Astmora Agent 修复）。` : "规则体检全部通过：无空洞描述、无孤立需求，所有条目符合交付规范！";
  return { updatedBlocks, issueCount, summary };
}
function buildFallbackLiveHtml(title, route, summary, viewport, customSections, linkedBlocks, extraInstruction) {
  const isDesktop = viewport === "desktop";
  const linked = linkedBlocks || [];
  const rulesHtml = linked.slice(0, 3).map((b, idx) => `
      <div class="rule-row" data-inspect="rule-item-${idx + 1}">
        <span class="rule-badge">${escapeHtml(b.id)}</span>
        <div class="rule-body">
          <div class="rule-title">${escapeHtml(b.title)}</div>
          <div class="rule-desc">${escapeHtml(truncateChars(b.content, 68))}</div>
        </div>
        <button class="mini-btn" onclick="window.__studioToast('已校验规则 ${escapeHtml(b.id)}')">验测</button>
      </div>`).join("");
  const sections = customSections || [];
  const sectionHtml = sections.map((sec, idx) => {
    const kind = sec.type || sec.kind || "";
    if (kind === "search") {
      return `<div class="search-box" data-inspect="search-bar-${idx}"><span style="opacity:.55">\uD83D\uDD0D</span><input placeholder="${escapeHtml(sec.title)}" oninput="window.__studioFilter(this.value)" /><button class="pill-btn" onclick="window.__studioToast('已执行搜索')">搜索</button></div>`;
    }
    if (kind === "stats") {
      const items = sec.items || ["待处理 6", "处理中 12", "已完成 38"];
      const cards = items.map((it, j) => {
        const [label, num] = String(it).split(/\s+/);
        return `<div class="stat-card" data-inspect="kpi-card-${j}"><div class="stat-val">${escapeHtml(num || String((j + 1) * 7))}</div><div class="stat-label">${escapeHtml(label || it)}</div></div>`;
      }).join("");
      return `<div class="stats-grid" data-inspect="kpi-grid-${idx}">${cards}</div>`;
    }
    if (kind === "banner") {
      return `<div class="hero-banner" data-inspect="hero-banner-${idx}"><div class="hero-title">${escapeHtml(sec.title)}</div>${sec.subtitle ? `<div class="hero-sub">${escapeHtml(sec.subtitle)}</div>` : ""}</div>`;
    }
    if (kind === "form") {
      const fields = sec.items || ["业务标题（必填）", "优先级 / 类型", "详细规则说明"];
      return `<div class="card" data-inspect="form-card-${idx}"><div class="card-title">${escapeHtml(sec.title)}</div>${fields.map((f, j) => `<label class="field-group" data-inspect="form-field-${j}"><span>${escapeHtml(f)}</span><input type="text" placeholder="请输入${escapeHtml(f)}..." /></label>`).join("")}</div>`;
    }
    if (kind === "list" || kind === "grid") {
      const items = sec.items || ["高优核心业务条目 #01", "边界异常复核条目 #02", "已完成归档条目 #03"];
      const cls = kind === "grid" ? "two-col" : "list-stack";
      return `<div class="card" data-inspect="list-card-${idx}"><div class="card-head"><span class="card-title">${escapeHtml(sec.title)}</span><span class="chip">${items.length} 项</span></div><div class="${cls}">${items.map((it, j) => `<div class="list-item" data-filter-item data-inspect="list-item-${j}" onclick="window.__studioToast('打开：${escapeHtml(it)}')"><div class="item-main">${escapeHtml(it)}</div><span class="item-arrow">›</span></div>`).join("")}</div></div>`;
    }
    if (kind === "cta") {
      return `<button class="primary-cta" data-inspect="primary-cta-${idx}" onclick="window.__studioToast('已触发：${escapeHtml(sec.title)}')">${escapeHtml(sec.title)}</button>`;
    }
    return "";
  }).join("");
  const noteBlock = extraInstruction ? `<div class="rev-banner" data-inspect="ai-revision-note">✨ 最新修订：${escapeHtml(extraInstruction)}</div>` : "";
  const mainBody = sectionHtml || `<div class="hero-banner" data-inspect="screen-summary"><div class="hero-title">${escapeHtml(title)}</div><div class="hero-sub">${escapeHtml(summary || "由结构化 PRD 驱动生成")}</div></div>`;
  const linkedCard = rulesHtml ? `<section class="card" data-inspect="linked-prd-card"><div class="card-head"><span class="card-title">本页承载的 PRD 规则</span><span class="chip">实时联动</span></div>${rulesHtml}</section>` : "";
  const vpLabel = isDesktop ? "Desktop 1440" : "Mobile 375";
  const topPad = isDesktop ? "16px 24px" : "14px 14px 12px";
  const topSize = isDesktop ? "17px" : "15px";
  const bodyPad = isDesktop ? "20px 24px" : "12px";
  const bodyMax = isDesktop ? "max-width: 960px; width: 100%; margin: 0 auto;" : "";
  return `<div class="studio-app ${isDesktop ? "is-desktop" : "is-mobile"}">
  <style>
    .studio-app { min-height: 100%; display: flex; flex-direction: column; background: var(--studio-surface, #f4f5f7); color: var(--studio-text, #1a1a1e); font-size: calc(13px * var(--studio-font-scale, 1)); }
    .top-bar { background: linear-gradient(135deg, var(--studio-brand, #20744a), var(--studio-brand-2, #239956)); color: #fff; padding: ${topPad}; display: flex; align-items: center; justify-content: space-between; gap: 10px; }
    .top-title { font-weight: 700; font-size: ${topSize}; }
    .top-route { font-size: 10px; opacity: .82; font-family: monospace; margin-top: 2px; }
    .top-pill { background: rgba(255,255,255,.22); padding: 3px 9px; border-radius: 999px; font-size: 10px; font-weight: 600; }
    .tab-strip { background: var(--studio-card, #fff); border-bottom: 1px solid rgba(0,0,0,.07); padding: 0 14px; display: flex; gap: 16px; }
    .tab-btn { border: 0; background: transparent; padding: 9px 2px; font-size: 11px; color: var(--studio-muted, #6c6d76); cursor: pointer; border-bottom: 2px solid transparent; font-weight: 500; }
    .tab-btn.active { color: var(--studio-brand, #20744a); border-bottom-color: var(--studio-brand, #20744a); font-weight: 700; }
    .body-wrap { flex: 1; padding: ${bodyPad}; display: flex; flex-direction: column; gap: 10px; ${bodyMax} }
    .search-box { background: var(--studio-card, #fff); border-radius: 999px; padding: 6px 8px 6px 12px; display: flex; align-items: center; gap: 8px; border: 1px solid rgba(0,0,0,.08); }
    .search-box input { flex: 1; border: 0; outline: none; background: transparent; font-size: 12px; color: inherit; }
    .pill-btn { border: 0; background: var(--studio-brand, #20744a); color: #fff; border-radius: 999px; padding: 4px 11px; font-size: 11px; font-weight: 600; cursor: pointer; }
    .stats-grid { display: grid; grid-template-columns: repeat(3, 1fr); gap: 8px; }
    .stat-card { background: var(--studio-card, #fff); border-radius: var(--studio-radius, 12px); padding: 10px; text-align: center; border: 1px solid rgba(0,0,0,.05); }
    .stat-val { font-size: 17px; font-weight: 800; color: var(--studio-brand, #20744a); }
    .stat-label { font-size: 10px; color: var(--studio-muted, #6c6d76); margin-top: 2px; }
    .hero-banner { background: linear-gradient(135deg, var(--studio-brand, #20744a), var(--studio-brand-2, #239956)); color: #fff; border-radius: var(--studio-radius, 12px); padding: 12px 14px; }
    .hero-title { font-weight: 700; font-size: 13px; }
    .hero-sub { font-size: 11px; opacity: .9; margin-top: 4px; }
    .rev-banner { background: #eaf5ef; color: #20744a; border: 1px solid rgba(32,116,74,.2); border-radius: var(--studio-radius, 12px); padding: 8px 12px; font-size: 11px; font-weight: 600; }
    .card { background: var(--studio-card, #fff); border-radius: var(--studio-radius, 12px); padding: 12px; border: 1px solid rgba(0,0,0,.06); display: flex; flex-direction: column; gap: 8px; }
    .card-head { display: flex; align-items: center; justify-content: space-between; }
    .card-title { font-weight: 700; font-size: 12px; }
    .chip { font-size: 10px; padding: 2px 7px; border-radius: 999px; background: rgba(0,0,0,.05); color: var(--studio-muted, #6c6d76); }
    .list-stack { display: flex; flex-direction: column; gap: 6px; }
    .two-col { display: grid; grid-template-columns: repeat(2, 1fr); gap: 8px; }
    .list-item { padding: 9px 10px; border-radius: calc(var(--studio-radius, 12px) * 0.7); background: rgba(0,0,0,.025); display: flex; align-items: center; justify-content: space-between; gap: 8px; cursor: pointer; font-size: 11.5px; }
    .field-group { display: flex; flex-direction: column; gap: 4px; font-size: 11px; color: var(--studio-muted, #6c6d76); }
    .field-group input { border: 1px solid rgba(0,0,0,.12); border-radius: 8px; padding: 7px 10px; font-size: 12px; outline: none; color: var(--studio-text, #1a1a1e); background: #fff; }
    .rule-row { display: flex; align-items: center; gap: 8px; padding: 8px; border-radius: 8px; background: rgba(0,0,0,.025); }
    .rule-badge { font-family: monospace; font-size: 10px; font-weight: 700; color: var(--studio-brand, #20744a); background: rgba(32,116,74,.1); padding: 2px 6px; border-radius: 5px; flex-shrink: 0; }
    .rule-body { flex: 1; min-width: 0; }
    .rule-title { font-size: 11px; font-weight: 600; }
    .rule-desc { font-size: 10px; color: var(--studio-muted, #6c6d76); margin-top: 2px; }
    .mini-btn { border: 1px solid rgba(0,0,0,.12); background: #fff; border-radius: 6px; padding: 3px 7px; font-size: 10px; cursor: pointer; }
    .primary-cta { border: 0; background: linear-gradient(90deg, var(--studio-brand-2, #239956), var(--studio-brand, #20744a)); color: #fff; border-radius: 999px; padding: 10px 16px; font-size: 12.5px; font-weight: 700; cursor: pointer; width: 100%; }
    .footer-bar { background: var(--studio-card, #fff); border-top: 1px solid rgba(0,0,0,.07); padding: 8px 14px var(--studio-safe-bottom, 16px); display: flex; align-items: center; justify-content: space-between; font-size: 11px; color: var(--studio-muted, #6c6d76); }
    #studio-toast { position: fixed; left: 50%; bottom: 26px; transform: translateX(-50%); background: rgba(24,24,27,.9); color: #fff; font-size: 11px; padding: 7px 14px; border-radius: 999px; display: none; z-index: 99; white-space: nowrap; }
  </style>
  <header class="top-bar" data-inspect="screen-header">
    <div><div class="top-title">${escapeHtml(title)}</div><div class="top-route">${escapeHtml(route)} · ${vpLabel}</div></div>
    <span class="top-pill">活原型</span>
  </header>
  <nav class="tab-strip" data-inspect="screen-tabs">
    <button class="tab-btn active" onclick="window.__studioTab(this, 'main')">主流程视图</button>
    <button class="tab-btn" onclick="window.__studioTab(this, 'rules')">关联规则 (${linked.length})</button>
    <button class="tab-btn" onclick="window.__studioTab(this, 'states')">异常兜底态</button>
  </nav>
  <main class="body-wrap">
    <div data-tab-panel="main" style="display:flex;flex-direction:column;gap:10px">${noteBlock}${mainBody}${linkedCard}</div>
    <div data-tab-panel="rules" style="display:none;flex-direction:column;gap:10px">
      ${linkedCard || '<section class="card"><div class="card-title">暂未绑定 PRD 规格块</div><div class="rule-desc">请在 PRD 工作台将该屏幕与需求块关联，修改时会自动同步标脏。</div></section>'}
    </div>
    <div data-tab-panel="states" style="display:none;flex-direction:column;gap:10px">
      <section class="card"><div class="card-head"><span class="card-title">空态 (Empty)</span><span class="chip">Empty</span></div><div class="rule-desc">暂无数据，提供主操作引导按钮与快速创建入口。</div></section>
      <section class="card"><div class="card-head"><span class="card-title">加载态 (Loading)</span><span class="chip">Skeleton</span></div><div class="rule-desc">骨架屏占位，首屏数据超时 &gt; 5s 展示重试操作。</div></section>
      <section class="card"><div class="card-head"><span class="card-title">异常态 (Error)</span><span class="chip">Fallback</span></div><div class="rule-desc">网络异常或权限受限时保留输入草稿并展示可恢复提示。</div></section>
    </div>
  </main>
  <footer class="footer-bar" data-inspect="screen-footer">
    <span>状态：已同步 PRD 基线</span>
    <button class="pill-btn" onclick="window.__studioToast('操作已提交（Idempotency-Key 校验通过）')">执行主操作</button>
  </footer>
  <div id="studio-toast"></div>
  <script>
    window.__studioToast = function(msg) { var el = document.getElementById('studio-toast'); if (!el) return; el.textContent = msg; el.style.display = 'block'; clearTimeout(window.__t); window.__t = setTimeout(function(){ el.style.display = 'none'; }, 1800); };
    window.__studioTab = function(btn, panel) { document.querySelectorAll('.tab-btn').forEach(function(b){ b.classList.remove('active'); }); btn.classList.add('active'); document.querySelectorAll('[data-tab-panel]').forEach(function(p){ p.style.display = p.getAttribute('data-tab-panel') === panel ? 'flex' : 'none'; }); };
    window.__studioFilter = function(q) { var kw = (q || '').toLowerCase(); document.querySelectorAll('[data-filter-item]').forEach(function(el){ el.style.display = !kw || el.textContent.toLowerCase().includes(kw) ? '' : 'none'; }); };
  </script>
</div>`;
}
function deriveTestCasesFromPrd(projectId, epicId, blocks, existingCases) {
  const existingLinked = new Set((existingCases || []).map((c) => c.linkedBlockId).filter(Boolean));
  let nextNum = (existingCases || []).length + 1;
  const givenRe = /Given\s*[:：]?\s*([^；;\n]+?)(?=(?:[；;\n]|When|$))/i;
  const whenRe = /When\s*[:：]?\s*([^；;\n]+?)(?=(?:[；;\n]|Then|$))/i;
  const thenRe = /Then\s*[:：]?\s*([^\n]+)/i;
  const out = [];
  for (const b of blocks || []) {
    if (!["acceptance", "edge_case", "rule"].includes(b.kind))
      continue;
    if (existingLinked.has(b.id))
      continue;
    const id = `TC-${String(nextNum).padStart(3, "0")}`;
    nextNum++;
    const content = b.content || "";
    const g = givenRe.exec(content);
    const w = whenRe.exec(content);
    const t = thenRe.exec(content);
    out.push({
      id,
      projectId,
      epicId,
      suiteId: null,
      title: `验证：${b.title}`,
      priority: b.priority || "P0",
      caseType: b.kind === "edge_case" ? "regression" : "functional",
      reviewStatus: "approved",
      linkedBlockId: b.id,
      linkedScreenId: b.screenIds && b.screenIds[0] || null,
      linkedApiRequestId: null,
      precondition: g ? g[1].trim() : "已进入对应业务页面并具备合法测试账号",
      steps: w ? [w[1].trim(), "检查界面展示、接口返回值与数据库状态"] : [`触发场景：${b.title}`, `核对规则：${truncateChars(content, 60)}`],
      expected: t ? t[1].trim() : content,
      status: "untested",
      lastRunner: null,
      lastRunAt: null,
      version: 1,
      deletedAt: null
    });
  }
  return out;
}
function computeGateMetrics(prdBlocks, workItems, testCases, latestCi = null) {
  const prds = prdBlocks || [];
  const prdApprovedRatio = prds.length ? Math.round(prds.filter((b) => b.status === "approved").length / prds.length * 100) : 100;
  const stories = (workItems || []).filter((w) => w.itemType === "story" || w.itemType === "task");
  const storyDoneRatio = stories.length ? Math.round(stories.filter((s) => s.status === "done").length / stories.length * 100) : 100;
  const tcs = testCases || [];
  const testPassRatio = tcs.length ? Math.round(tcs.filter((t) => t.status === "passed").length / tcs.length * 100) : 100;
  const openBugs = (workItems || []).filter((w) => w.itemType === "bug" && w.status !== "closed");
  const openBlockerBugs = openBugs.filter((b) => b.severity === "blocker" || b.severity === "critical").length;
  const latestCiPassRatio = latestCi && latestCi.totalCount > 0 ? Math.round(latestCi.passedCount / latestCi.totalCount * 100) : latestCi ? latestCi.status === "passed" ? 100 : 0 : null;
  return {
    prdApprovedRatio,
    storyDoneRatio,
    testPassRatio,
    openBlockerBugs,
    openTotalBugs: openBugs.length,
    latestCiStatus: latestCi?.status || null,
    latestCiPassRatio,
    latestCiCoveragePct: latestCi?.coveragePct ?? null
  };
}
function extractWorkItemRefs(text) {
  const src = String(text || "");
  const closingRefs = new Set;
  const mentionRefs = new Set;
  const closeRe = /(?:fix(?:es|ed)?|close[sd]?|resolve[sd]?|修复|解决|关闭)\s*(?:#|\[)?([A-Z]{2,6}-[A-Za-z0-9_-]+)\]?/gi;
  let m;
  while ((m = closeRe.exec(src)) !== null) {
    const id = m[1].toUpperCase();
    closingRefs.add(id);
    mentionRefs.add(id);
  }
  const refRe = /(?:#|\[)((?:WI|BUG|ST|SUB|TSK)-[A-Za-z0-9_-]+)\]?/gi;
  while ((m = refRe.exec(src)) !== null) {
    mentionRefs.add(m[1].toUpperCase());
  }
  return {
    mentionRefs: Array.from(mentionRefs),
    closingRefs: Array.from(closingRefs)
  };
}
function decodeXmlEntities(s) {
  return String(s || "").replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&quot;/g, '"').replace(/&apos;/g, "'").replace(/&amp;/g, "&");
}
function parseXmlAttrs(attrStr) {
  const attrs = {};
  const re = /([A-Za-z0-9_:-]+)\s*=\s*(?:"([^"]*)"|'([^']*)')/g;
  let m;
  while ((m = re.exec(attrStr || "")) !== null) {
    attrs[m[1]] = decodeXmlEntities(m[2] ?? m[3] ?? "");
  }
  return attrs;
}
function parseJunitXml(xmlText) {
  const xml = String(xmlText || "");
  const suiteMatch = xml.match(/<testsuite\b([^>]*)>/i);
  const rootAttrs = parseXmlAttrs(suiteMatch?.[1] || "");
  const suiteName = rootAttrs.name || "JUnit Suite";
  let totalCount = 0;
  let failedCount = 0;
  let skippedCount = 0;
  let durationSec = 0;
  const failedTests = [];
  const caseRe = /<testcase\b([^>]*?)(?:\/>|>([\s\S]*?)<\/testcase>)/gi;
  let cm;
  while ((cm = caseRe.exec(xml)) !== null) {
    totalCount += 1;
    const attrs = parseXmlAttrs(cm[1]);
    const inner = cm[2] || "";
    const tSec = Number(attrs.time);
    if (Number.isFinite(tSec) && tSec >= 0)
      durationSec += tSec;
    const fullName = attrs.classname ? `${attrs.classname} :: ${attrs.name || "case"}` : attrs.name || `case-${totalCount}`;
    const failMatch = inner.match(/<(?:failure|error)\b([^>]*)>([\s\S]*?)<\/(?:failure|error)>/i) || inner.match(/<(?:failure|error)\b([^>]*)\/>/i);
    if (failMatch) {
      failedCount += 1;
      const fAttrs = parseXmlAttrs(failMatch[1]);
      const msg = fAttrs.message || decodeXmlEntities((failMatch[2] || "").trim()).slice(0, 400) || "Assertion failed";
      failedTests.push({ name: fullName, message: msg });
    } else if (/<skipped\b/i.test(inner)) {
      skippedCount += 1;
    }
  }
  if (totalCount === 0 && rootAttrs.tests) {
    totalCount = Number(rootAttrs.tests) || 0;
    failedCount = (Number(rootAttrs.failures) || 0) + (Number(rootAttrs.errors) || 0);
    skippedCount = Number(rootAttrs.skipped) || 0;
    durationSec = Number(rootAttrs.time) || 0;
  }
  const passedCount = Math.max(0, totalCount - failedCount - skippedCount);
  return {
    suiteName,
    totalCount,
    passedCount,
    failedCount,
    skippedCount,
    durationMs: Math.round(durationSec * 1000),
    status: failedCount > 0 ? "failed" : "passed",
    failedTests
  };
}
function buildReleaseChangelogMarkdown({ project, epic, workItems, gitLinks, latestCi, version }) {
  const doneStories = (workItems || []).filter((w) => (w.itemType === "story" || w.itemType === "task") && w.status === "done");
  const fixedBugs = (workItems || []).filter((w) => w.itemType === "bug" && (w.status === "resolved" || w.status === "closed"));
  const approvedPrds = (epic?.prdBlocks || []).filter((b) => b.status === "approved");
  const mergedPrs = (gitLinks || []).filter((g) => g.linkType === "pr");
  const lines = [
    `## ${version || "vNext"} — ${epic?.name || project?.name || "迭代发布"} (${nowIso().slice(0, 10)})`,
    ""
  ];
  if (doneStories.length > 0) {
    lines.push("### ✨ 新增功能与任务交付");
    for (const st of doneStories) {
      lines.push(`- **${st.id}** ${st.title}${st.assignee ? ` (@${st.assignee})` : ""}`);
    }
    lines.push("");
  }
  if (fixedBugs.length > 0) {
    lines.push("### \uD83D\uDC1B 缺陷修复");
    for (const b of fixedBugs) {
      lines.push(`- **${b.id}** [${b.severity || "major"}] ${b.title}`);
    }
    lines.push("");
  }
  if (approvedPrds.length > 0) {
    lines.push("### \uD83D\uDCC4 已定稿规格与技术方案");
    for (const p of approvedPrds) {
      lines.push(`- **${p.id}** (${p.kind}) ${p.title}`);
    }
    lines.push("");
  }
  if (mergedPrs.length > 0) {
    lines.push("### \uD83D\uDD17 关联 PR / 代码变更");
    for (const pr of mergedPrs.slice(0, 20)) {
      lines.push(`- [${pr.refId}] ${pr.title || pr.branch} (${pr.status})${pr.url ? ` — ${pr.url}` : ""}`);
    }
    lines.push("");
  }
  if (latestCi) {
    const passPct = latestCi.totalCount > 0 ? Math.round(latestCi.passedCount / latestCi.totalCount * 100) : 100;
    const covPart = latestCi.coveragePct !== null && latestCi.coveragePct !== undefined ? ` · 覆盖率 ${latestCi.coveragePct}%` : "";
    lines.push("### \uD83E\uDDEA CI 质量摘要");
    lines.push(`- ${latestCi.suiteName}: **${latestCi.status.toUpperCase()}** (${latestCi.passedCount}/${latestCi.totalCount}, ${passPct}%${covPart})`);
    lines.push("");
  }
  if (lines.length <= 2) {
    lines.push("- 本次版本尚无标记为已完成的工作项或已修复缺陷。");
  }
  return lines.join(`
`).trim();
}
function matchParameterizedPath(patternPath, actualPath) {
  const pSegs = String(patternPath || "").split("?")[0].split("/").filter(Boolean);
  const aSegs = String(actualPath || "").split("?")[0].split("/").filter(Boolean);
  if (pSegs.length !== aSegs.length)
    return null;
  const params = {};
  let paramCount = 0;
  for (let i = 0;i < pSegs.length; i++) {
    const ps = pSegs[i];
    const as = aSegs[i];
    if (ps.startsWith(":") && ps.length > 1) {
      params[ps.slice(1)] = decodeURIComponent(as);
      paramCount++;
    } else if (ps.startsWith("{") && ps.endsWith("}") && ps.length > 2) {
      params[ps.slice(1, -1)] = decodeURIComponent(as);
      paramCount++;
    } else if (ps !== as) {
      return null;
    }
  }
  return { matched: true, params, exact: paramCount === 0 };
}
function exportEpicHandoffMarkdown(project, epic) {
  const lines = [];
  lines.push(`# ${project.name} — ${epic.name}`, "");
  let metaLine = `> 项目 ID：\`${project.id}\` | 迭代 ID：\`${epic.id}\``;
  if (project.astmoraProjectId)
    metaLine += ` | Astmora 项目：\`${project.astmoraProjectId}\``;
  if (project.repoPath)
    metaLine += ` | 代码仓：\`${project.repoPath}\``;
  lines.push(metaLine);
  lines.push(`> ${epic.summary || project.tagline}`, "");
  lines.push("## 1. 目标与非目标（Non-Goals）");
  for (const g of epic.goals || [])
    lines.push(`- ✅ ${g}`);
  for (const ng of epic.nonGoals || [])
    lines.push(`- ❌ ${ng}`);
  lines.push("");
  lines.push("## 2. 项目级 Design Tokens（全迭代共用）", "```json", JSON.stringify(project.tokens, null, 2), "```", "");
  lines.push("## 3. 核心状态机", "```mermaid", epic.stateMachineMermaid || "", "```", "");
  lines.push("## 4. 结构化 PRD 规范");
  for (const b of epic.prdBlocks || []) {
    const scr = (b.screenIds || []).length ? b.screenIds.join(", ") : "无";
    lines.push(`- **[${b.id}] (${b.priority} / ${b.kind} / ${b.status}) ${b.title}**
  - 说明：${b.content}
  - 关联页面：${scr}`);
  }
  lines.push("");
  lines.push("## 5. 页面清单与跳转流");
  for (const s of epic.screens || []) {
    const stale = s.stale ? " · ⚠️ 待同步" : "";
    lines.push(`- **${s.title}** (\`${s.route}\` · ${s.viewport}${stale})：${s.summary} | 关联规则：${(s.linkedBlockIds || []).join(", ")}`);
  }
  lines.push("", "### 页面跳转关系");
  for (const e of epic.edges || [])
    lines.push(`- \`${e.source}\` ──(${e.label})──▶ \`${e.target}\``);
  lines.push("");
  lines.push("## 6. 后端接口契约（OpenAPI 摘要）");
  for (const a of epic.apiSpecs || []) {
    lines.push(`### \`${a.method} ${a.path}\` — ${a.summary}
- 幂等：${a.idempotent ? "是" : "否"} | 鉴权：${a.authRequired ? "是" : "否"}
\`\`\`
${a.requestExample}
\`\`\`
\`\`\`json
${a.responseExample}
\`\`\``);
  }
  lines.push("");
  lines.push("## 7. 研发 Story 拆解");
  for (const st of epic.stories || []) {
    const stale = st.stale ? " / ⚠️ 上游已变" : "";
    lines.push(`### [${st.id}] (${st.role} / ${st.status} / ${st.assignee}${stale}) ${st.title}`);
    for (const c of st.checklist || [])
      lines.push(`- [ ] ${c}`);
  }
  lines.push("");
  lines.push("## 8. 测试用例与活跃 Bug");
  for (const tc of epic.testCases || [])
    lines.push(`- **[${tc.id}] (${tc.status}) ${tc.title}** — 预期：${tc.expected}`);
  for (const bug of (epic.bugs || []).filter((b) => b.status !== "closed")) {
    lines.push(`- \uD83D\uDC1E **[${bug.id}] (${bug.severity} / ${bug.status}) ${bug.title}** — 经办：${bug.assignee}`);
  }
  return lines.join(`
`);
}
function substituteVars(raw, vars) {
  if (!raw)
    return "";
  return String(raw).replace(/\{\{\s*([^}]+?)\s*\}\}/g, (_, key) => {
    const k = key.trim();
    if (k === "$timestamp")
      return String(Math.floor(Date.now() / 1000));
    if (k === "$isoTimestamp")
      return new Date().toISOString();
    if (k === "$uuid")
      return crypto2.randomUUID();
    if (k === "$randomInt")
      return String(Math.floor(Math.random() * 1e4));
    if (vars && Object.prototype.hasOwnProperty.call(vars, k))
      return String(vars[k] ?? "");
    return `{{${k}}}`;
  });
}
function evalJsonPath(obj, expr) {
  if (obj === null || obj === undefined)
    return { found: false, value: undefined };
  let clean = String(expr || "").trim();
  if (clean.startsWith("$."))
    clean = clean.slice(2);
  else if (clean === "$")
    return { found: true, value: obj };
  else if (clean.startsWith("$"))
    clean = clean.slice(1);
  if (!clean)
    return { found: true, value: obj };
  const tokens = [];
  const re = /([^.[\]]+)|\[(\d+|['"][^'"]+['"])\]/g;
  let m;
  while ((m = re.exec(clean)) !== null) {
    if (m[1] !== undefined)
      tokens.push(m[1]);
    else if (m[2] !== undefined) {
      const idx = m[2];
      tokens.push(/^['"]/.test(idx) ? idx.slice(1, -1) : Number(idx));
    }
  }
  let cur = obj;
  for (const tok of tokens) {
    if (cur === null || cur === undefined || typeof cur !== "object")
      return { found: false, value: undefined };
    if (!(tok in cur))
      return { found: false, value: undefined };
    cur = cur[tok];
  }
  return { found: true, value: cur };
}
function evaluateAssertions(assertions, { statusCode, durationMs, bodyText, bodyJson }) {
  const results = [];
  for (const a of assertions || []) {
    if (a.enabled === false)
      continue;
    const kind = String(a.kind || "");
    const target = String(a.target || "");
    const expected = String(a.expected ?? "");
    let passed = false;
    let actual = "";
    let message = "";
    if (kind === "status_equals") {
      actual = String(statusCode);
      passed = actual === expected.trim();
      message = passed ? `状态码等于 ${expected}` : `期望状态码 ${expected}，实际 ${actual}`;
    } else if (kind === "status_2xx") {
      actual = String(statusCode);
      passed = statusCode >= 200 && statusCode < 300;
      message = passed ? `状态码 ${statusCode} 为 2xx` : `状态码 ${statusCode} 非 2xx`;
    } else if (kind === "body_contains") {
      actual = truncateChars(bodyText, 80);
      passed = bodyText.includes(expected);
      message = passed ? `响应包含 "${expected}"` : `响应未包含 "${expected}"`;
    } else if (kind === "json_path_exists") {
      const jp = evalJsonPath(bodyJson, target);
      passed = jp.found;
      actual = jp.found ? typeof jp.value === "object" ? JSON.stringify(jp.value) : String(jp.value) : "<not found>";
      message = passed ? `JSONPath ${target} 存在` : `JSONPath ${target} 不存在`;
    } else if (kind === "json_path_equals") {
      const jp = evalJsonPath(bodyJson, target);
      actual = jp.found ? typeof jp.value === "object" ? JSON.stringify(jp.value) : String(jp.value) : "<not found>";
      passed = jp.found && actual === expected;
      message = passed ? `${target} == ${expected}` : `期望 ${target}=${expected}，实际 ${actual}`;
    } else if (kind === "response_time_lt") {
      const limit = Number(expected) || 0;
      actual = `${durationMs}ms`;
      passed = durationMs < limit;
      message = passed ? `耗时 ${durationMs}ms < ${limit}ms` : `耗时 ${durationMs}ms 超出阈值 ${limit}ms`;
    } else {
      passed = true;
      message = `已忽略未知断言类型 ${kind}`;
    }
    results.push({
      assertionId: a.id || newId("asrt"),
      kind,
      target,
      expected,
      actual,
      passed,
      message
    });
  }
  return results;
}

// src/schema.mjs
var DEFAULT_LOCAL_WS_ID = "ws-local-default";
var SCHEMA_SQL = `
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = OFF;
PRAGMA busy_timeout = 5000;

CREATE TABLE IF NOT EXISTS workspaces (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    slug TEXT NOT NULL UNIQUE,
    mode TEXT NOT NULL DEFAULT 'local',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS users (
    id TEXT PRIMARY KEY,
    email TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    password_hash TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS workspace_members (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    role TEXT NOT NULL DEFAULT 'member',
    created_at TEXT NOT NULL,
    UNIQUE(workspace_id, user_id)
);

CREATE TABLE IF NOT EXISTS studio_members (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    handle TEXT NOT NULL,
    display_name TEXT NOT NULL DEFAULT '',
    avatar_url TEXT NOT NULL DEFAULT '',
    role TEXT NOT NULL DEFAULT 'member',
    relation TEXT NOT NULL DEFAULT 'hubnet',
    last_device TEXT NOT NULL DEFAULT '',
    first_seen_at TEXT NOT NULL,
    last_seen_at TEXT NOT NULL,
    UNIQUE(workspace_id, id)
);
CREATE INDEX IF NOT EXISTS idx_studio_members_ws ON studio_members(workspace_id, last_seen_at DESC);

CREATE TABLE IF NOT EXISTS api_tokens (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    name TEXT NOT NULL,
    scope TEXT NOT NULL DEFAULT 'read_write',
    prefix TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    last_used_at TEXT,
    expires_at TEXT,
    created_at TEXT NOT NULL,
    revoked_at TEXT
);

CREATE TABLE IF NOT EXISTS projects (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    name TEXT NOT NULL,
    tagline TEXT NOT NULL DEFAULT '',
    platform TEXT NOT NULL DEFAULT 'mobile-h5',
    status TEXT NOT NULL DEFAULT 'active',
    visibility TEXT NOT NULL DEFAULT 'workspace',
    astmora_project_id TEXT NOT NULL DEFAULT '',
    repo_path TEXT NOT NULL DEFAULT '',
    tokens_json TEXT NOT NULL,
    user_roles_json TEXT NOT NULL DEFAULT '[]',
    feature_flags_json TEXT NOT NULL DEFAULT '{}',
    webhook_secret TEXT NOT NULL DEFAULT '',
    deploy_webhook_url TEXT NOT NULL DEFAULT '',
    active_epic_id TEXT NOT NULL DEFAULT '',
    version INTEGER NOT NULL DEFAULT 1,
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_projects_ws ON projects(workspace_id, deleted_at);
CREATE INDEX IF NOT EXISTS idx_projects_astmora ON projects(astmora_project_id);

CREATE TABLE IF NOT EXISTS project_members (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    role TEXT NOT NULL DEFAULT 'member',
    created_at TEXT NOT NULL,
    UNIQUE(project_id, user_id)
);

CREATE TABLE IF NOT EXISTS epics (
    id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    sort_order INTEGER NOT NULL DEFAULT 0,
    name TEXT NOT NULL,
    summary TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'in_progress',
    goals_json TEXT NOT NULL DEFAULT '[]',
    non_goals_json TEXT NOT NULL DEFAULT '[]',
    state_machine_mermaid TEXT NOT NULL DEFAULT '',
    snapshots_json TEXT NOT NULL DEFAULT '[]',
    version INTEGER NOT NULL DEFAULT 1,
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (project_id, id)
);

CREATE TABLE IF NOT EXISTS modules (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    lead TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'active',
    start_date TEXT,
    target_date TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_modules_proj ON modules(project_id, deleted_at);

CREATE TABLE IF NOT EXISTS cycles (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    epic_id TEXT,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'active',
    start_date TEXT NOT NULL,
    end_date TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_cycles_proj ON cycles(project_id, deleted_at);

CREATE TABLE IF NOT EXISTS cycle_snapshots (
    id TEXT PRIMARY KEY,
    cycle_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    snapshot_date TEXT NOT NULL,
    total_items INTEGER NOT NULL,
    remaining_items INTEGER NOT NULL,
    remaining_hours REAL NOT NULL,
    created_at TEXT NOT NULL,
    UNIQUE(cycle_id, snapshot_date)
);

CREATE TABLE IF NOT EXISTS prd_blocks (
    id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    epic_id TEXT NOT NULL,
    sort_order INTEGER NOT NULL DEFAULT 0,
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    content TEXT NOT NULL DEFAULT '',
    priority TEXT NOT NULL DEFAULT 'P0',
    screen_ids_json TEXT NOT NULL DEFAULT '[]',
    status TEXT NOT NULL DEFAULT 'draft',
    checked INTEGER NOT NULL DEFAULT 0,
    audit_note_json TEXT,
    review_note TEXT,
    approved_by TEXT,
    approved_at TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (project_id, epic_id, id)
);

CREATE TABLE IF NOT EXISTS prd_snapshots (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    epic_id TEXT NOT NULL,
    label TEXT NOT NULL,
    note TEXT NOT NULL DEFAULT '',
    prd_blocks_json TEXT NOT NULL,
    tokens_json TEXT NOT NULL,
    screen_count INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_prd_snapshots_epic ON prd_snapshots(project_id, epic_id);

CREATE TABLE IF NOT EXISTS screens (
    id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    epic_id TEXT NOT NULL,
    sort_order INTEGER NOT NULL DEFAULT 0,
    title TEXT NOT NULL,
    route TEXT NOT NULL DEFAULT '',
    viewport TEXT NOT NULL DEFAULT 'mobile',
    template TEXT NOT NULL DEFAULT 'live-html',
    summary TEXT NOT NULL DEFAULT '',
    x REAL NOT NULL DEFAULT 0,
    y REAL NOT NULL DEFAULT 0,
    linked_block_ids_json TEXT NOT NULL DEFAULT '[]',
    stale INTEGER NOT NULL DEFAULT 0,
    stale_reason TEXT,
    html_blob_sha256 TEXT,
    image_blob_sha256 TEXT,
    states_json TEXT NOT NULL DEFAULT '{}',
    custom_sections_json TEXT,
    revisions_json TEXT NOT NULL DEFAULT '[]',
    version INTEGER NOT NULL DEFAULT 1,
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (project_id, epic_id, id)
);

CREATE TABLE IF NOT EXISTS flow_edges (
    id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    epic_id TEXT NOT NULL,
    source TEXT NOT NULL,
    target TEXT NOT NULL,
    label TEXT NOT NULL DEFAULT '',
    condition TEXT,
    PRIMARY KEY (project_id, epic_id, id)
);

CREATE TABLE IF NOT EXISTS annotation_pins (
    id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    epic_id TEXT NOT NULL,
    screen_id TEXT NOT NULL,
    x_percent REAL NOT NULL DEFAULT 50,
    y_percent REAL NOT NULL DEFAULT 50,
    author_role TEXT NOT NULL DEFAULT 'pm',
    author_name TEXT NOT NULL DEFAULT '产品经理',
    selector TEXT,
    content TEXT NOT NULL,
    resolved INTEGER NOT NULL DEFAULT 0,
    linked_bug_id TEXT,
    ai_applied_note TEXT,
    created_at TEXT NOT NULL,
    PRIMARY KEY (project_id, epic_id, id)
);

CREATE TABLE IF NOT EXISTS work_items (
    id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    epic_id TEXT,
    cycle_id TEXT,
    module_id TEXT,
    parent_id TEXT,
    sort_order REAL NOT NULL DEFAULT 0,
    item_type TEXT NOT NULL DEFAULT 'story',
    title TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    role TEXT NOT NULL DEFAULT 'fullstack',
    priority TEXT NOT NULL DEFAULT 'P0',
    severity TEXT,
    status TEXT NOT NULL DEFAULT 'todo',
    assignee TEXT NOT NULL DEFAULT '待认领',
    reporter TEXT NOT NULL DEFAULT '',
    estimate_hours REAL NOT NULL DEFAULT 4,
    branch_name TEXT,
    pr_url TEXT,
    start_date TEXT,
    due_date TEXT,
    labels_json TEXT NOT NULL DEFAULT '[]',
    linked_block_ids_json TEXT NOT NULL DEFAULT '[]',
    linked_screen_ids_json TEXT NOT NULL DEFAULT '[]',
    linked_story_id TEXT,
    linked_pin_id TEXT,
    stale INTEGER NOT NULL DEFAULT 0,
    stale_reason TEXT,
    checklist_json TEXT NOT NULL DEFAULT '[]',
    repro_steps TEXT NOT NULL DEFAULT '',
    resolution_note TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (project_id, id)
);
CREATE INDEX IF NOT EXISTS idx_work_items_proj ON work_items(project_id, item_type, deleted_at);
CREATE INDEX IF NOT EXISTS idx_work_items_epic ON work_items(project_id, epic_id);
CREATE INDEX IF NOT EXISTS idx_work_items_cycle ON work_items(project_id, cycle_id);
CREATE INDEX IF NOT EXISTS idx_work_items_module ON work_items(project_id, module_id);

CREATE TABLE IF NOT EXISTS work_item_relations (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    source_id TEXT NOT NULL,
    target_id TEXT NOT NULL,
    relation_type TEXT NOT NULL,
    created_at TEXT NOT NULL,
    UNIQUE(project_id, source_id, target_id, relation_type)
);

CREATE TABLE IF NOT EXISTS intake_items (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    title TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    source TEXT NOT NULL DEFAULT 'human',
    status TEXT NOT NULL DEFAULT 'pending',
    priority TEXT NOT NULL DEFAULT 'P1',
    linked_work_item_id TEXT,
    linked_screen_id TEXT,
    reporter TEXT NOT NULL DEFAULT '',
    version INTEGER NOT NULL DEFAULT 1,
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_intake_proj ON intake_items(project_id, status, deleted_at);

CREATE TABLE IF NOT EXISTS saved_views (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    name TEXT NOT NULL,
    layout TEXT NOT NULL DEFAULT 'kanban',
    filters_json TEXT NOT NULL DEFAULT '{}',
    group_by TEXT NOT NULL DEFAULT 'status',
    created_by TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_saved_views_proj ON saved_views(project_id);

CREATE TABLE IF NOT EXISTS api_specs (
    id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    epic_id TEXT NOT NULL,
    method TEXT NOT NULL,
    path TEXT NOT NULL,
    summary TEXT NOT NULL DEFAULT '',
    idempotent INTEGER NOT NULL DEFAULT 0,
    auth_required INTEGER NOT NULL DEFAULT 1,
    request_example TEXT NOT NULL DEFAULT '',
    response_example TEXT NOT NULL DEFAULT '{}',
    deleted_at TEXT,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (project_id, epic_id, id)
);

CREATE TABLE IF NOT EXISTS test_suites (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    parent_id TEXT,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_test_suites_proj ON test_suites(project_id, deleted_at);

CREATE TABLE IF NOT EXISTS test_cases (
    id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    epic_id TEXT NOT NULL,
    suite_id TEXT,
    title TEXT NOT NULL,
    priority TEXT NOT NULL DEFAULT 'P0',
    case_type TEXT NOT NULL DEFAULT 'functional',
    review_status TEXT NOT NULL DEFAULT 'approved',
    linked_block_id TEXT,
    linked_screen_id TEXT,
    precondition TEXT NOT NULL DEFAULT '',
    steps_json TEXT NOT NULL DEFAULT '[]',
    expected TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'untested',
    last_runner TEXT,
    last_run_at TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (project_id, id)
);
CREATE INDEX IF NOT EXISTS idx_test_cases_epic ON test_cases(project_id, epic_id, deleted_at);

CREATE TABLE IF NOT EXISTS test_plans (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    test_case_ids_json TEXT NOT NULL DEFAULT '[]',
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_test_plans_proj ON test_plans(project_id, deleted_at);

CREATE TABLE IF NOT EXISTS test_runs (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    epic_id TEXT,
    test_plan_id TEXT,
    name TEXT NOT NULL,
    environment TEXT NOT NULL DEFAULT 'staging',
    status TEXT NOT NULL DEFAULT 'active',
    due_date TEXT,
    created_by TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_test_runs_proj ON test_runs(project_id);

CREATE TABLE IF NOT EXISTS test_run_results (
    id TEXT PRIMARY KEY,
    test_run_id TEXT NOT NULL,
    test_case_id TEXT NOT NULL,
    test_case_title TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'untested',
    notes TEXT NOT NULL DEFAULT '',
    runner TEXT NOT NULL DEFAULT '',
    linked_bug_id TEXT,
    updated_at TEXT NOT NULL,
    UNIQUE(test_run_id, test_case_id)
);

CREATE TABLE IF NOT EXISTS releases (
    id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    epic_id TEXT NOT NULL,
    version_tag TEXT NOT NULL,
    title TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'testing',
    notes TEXT NOT NULL DEFAULT '',
    gate_metrics_json TEXT NOT NULL,
    deploy_status TEXT NOT NULL DEFAULT '',
    deploy_response TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    PRIMARY KEY (project_id, id)
);

CREATE TABLE IF NOT EXISTS drive_nodes (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    parent_id TEXT,
    ancestor_path_json TEXT NOT NULL DEFAULT '[]',
    node_type TEXT NOT NULL,
    name TEXT NOT NULL,
    mount_local_path TEXT,
    current_version_id TEXT,
    current_blob_sha256 TEXT,
    version_count INTEGER NOT NULL DEFAULT 0,
    mime_type TEXT NOT NULL DEFAULT 'application/octet-stream',
    size_bytes INTEGER NOT NULL DEFAULT 0,
    created_by TEXT NOT NULL DEFAULT '',
    version INTEGER NOT NULL DEFAULT 1,
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_drive_nodes_proj ON drive_nodes(project_id, parent_id, deleted_at);

CREATE TABLE IF NOT EXISTS drive_file_versions (
    id TEXT PRIMARY KEY,
    node_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    version_no INTEGER NOT NULL,
    blob_sha256 TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    mime_type TEXT NOT NULL,
    note TEXT NOT NULL DEFAULT '',
    created_by TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_drive_versions_node ON drive_file_versions(node_id, version_no DESC);

CREATE TABLE IF NOT EXISTS drive_share_links (
    id TEXT PRIMARY KEY,
    node_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    token TEXT NOT NULL UNIQUE,
    passcode_hash TEXT,
    expires_at TEXT,
    created_by TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS entity_attachments (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    entity_type TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    drive_node_id TEXT NOT NULL,
    created_by TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    UNIQUE(project_id, entity_type, entity_id, drive_node_id)
);
CREATE INDEX IF NOT EXISTS idx_attachments_entity ON entity_attachments(project_id, entity_type, entity_id);
CREATE INDEX IF NOT EXISTS idx_attachments_node ON entity_attachments(drive_node_id);

CREATE TABLE IF NOT EXISTS meeting_rooms (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    name TEXT NOT NULL,
    room_type TEXT NOT NULL DEFAULT 'video',
    access TEXT NOT NULL DEFAULT 'open',
    provider TEXT NOT NULL DEFAULT 'mesh',
    auto_record INTEGER NOT NULL DEFAULT 0,
    auto_transcribe INTEGER NOT NULL DEFAULT 0,
    active_screen_id TEXT,
    created_by TEXT NOT NULL DEFAULT '',
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_meeting_rooms_proj ON meeting_rooms(project_id, deleted_at);

CREATE TABLE IF NOT EXISTS meeting_notes (
    id TEXT PRIMARY KEY,
    room_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    title TEXT NOT NULL,
    transcript TEXT NOT NULL DEFAULT '',
    summary TEXT NOT NULL DEFAULT '',
    action_items_json TEXT NOT NULL DEFAULT '[]',
    recording_node_id TEXT,
    created_by TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS activity_events (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    entity_type TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    action TEXT NOT NULL,
    summary TEXT NOT NULL,
    actor_type TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    actor_name TEXT NOT NULL,
    agent_run_id TEXT,
    diff_before_json TEXT,
    diff_after_json TEXT,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_activity_proj ON activity_events(project_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_activity_run ON activity_events(agent_run_id);

CREATE TABLE IF NOT EXISTS notifications (
    id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    project_id TEXT,
    recipient_id TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    entity_type TEXT,
    entity_id TEXT,
    read_at TEXT,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_notifications_rcpt ON notifications(workspace_id, recipient_id, created_at DESC);

CREATE VIRTUAL TABLE IF NOT EXISTS search_index USING fts5(
    entity_type UNINDEXED,
    entity_id UNINDEXED,
    project_id UNINDEXED,
    title,
    body,
    updated_at UNINDEXED
);

CREATE TABLE IF NOT EXISTS entity_comments (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    entity_type TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    author_id TEXT NOT NULL,
    author_name TEXT NOT NULL,
    author_type TEXT NOT NULL DEFAULT 'human',
    body TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_entity_comments_lookup
    ON entity_comments (project_id, entity_type, entity_id, created_at);

CREATE TABLE IF NOT EXISTS chat_channels (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    name TEXT NOT NULL,
    topic TEXT NOT NULL DEFAULT '',
    channel_type TEXT NOT NULL DEFAULT 'public',
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_chat_channels_proj
    ON chat_channels (project_id, created_at);

CREATE TABLE IF NOT EXISTS chat_messages (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    channel_id TEXT NOT NULL,
    author_id TEXT NOT NULL,
    author_name TEXT NOT NULL,
    author_type TEXT NOT NULL DEFAULT 'human',
    body TEXT NOT NULL,
    linked_entity_type TEXT,
    linked_entity_id TEXT,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_chat_messages_chan
    ON chat_messages (channel_id, created_at);

CREATE TABLE IF NOT EXISTS api_environments (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    name TEXT NOT NULL,
    base_url TEXT NOT NULL DEFAULT '',
    variables_json TEXT NOT NULL DEFAULT '{}',
    is_default INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_api_envs_proj ON api_environments(project_id);

CREATE TABLE IF NOT EXISTS api_collections (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    parent_id TEXT,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    sort_order INTEGER NOT NULL DEFAULT 0,
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_api_collections_proj ON api_collections(project_id, deleted_at);

CREATE TABLE IF NOT EXISTS api_requests (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    collection_id TEXT,
    name TEXT NOT NULL,
    method TEXT NOT NULL DEFAULT 'GET',
    url TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'developing',
    headers_json TEXT NOT NULL DEFAULT '[]',
    query_params_json TEXT NOT NULL DEFAULT '[]',
    body_type TEXT NOT NULL DEFAULT 'none',
    body_content TEXT NOT NULL DEFAULT '',
    assertions_json TEXT NOT NULL DEFAULT '[]',
    extractors_json TEXT NOT NULL DEFAULT '[]',
    mock_enabled INTEGER NOT NULL DEFAULT 0,
    mock_status INTEGER NOT NULL DEFAULT 200,
    mock_body TEXT NOT NULL DEFAULT '{}',
    description TEXT NOT NULL DEFAULT '',
    linked_block_id TEXT,
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_api_requests_proj ON api_requests(project_id, deleted_at);
CREATE INDEX IF NOT EXISTS idx_api_requests_coll ON api_requests(collection_id);

CREATE TABLE IF NOT EXISTS test_scenarios (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    environment_id TEXT,
    steps_json TEXT NOT NULL DEFAULT '[]',
    deleted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_test_scenarios_proj ON test_scenarios(project_id, deleted_at);

CREATE TABLE IF NOT EXISTS automation_runs (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    target_type TEXT NOT NULL,
    target_id TEXT NOT NULL,
    target_name TEXT NOT NULL,
    environment_id TEXT,
    environment_name TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'passed',
    total_count INTEGER NOT NULL DEFAULT 0,
    passed_count INTEGER NOT NULL DEFAULT 0,
    failed_count INTEGER NOT NULL DEFAULT 0,
    duration_ms INTEGER NOT NULL DEFAULT 0,
    results_json TEXT NOT NULL DEFAULT '[]',
    triggered_by TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_automation_runs_proj ON automation_runs(project_id, created_at);

CREATE TABLE IF NOT EXISTS test_case_api_links (
    project_id TEXT NOT NULL,
    test_case_id TEXT NOT NULL,
    api_request_id TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (project_id, test_case_id)
);

CREATE TABLE IF NOT EXISTS git_links (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    work_item_id TEXT NOT NULL,
    link_type TEXT NOT NULL DEFAULT 'commit',
    ref_id TEXT NOT NULL,
    title TEXT NOT NULL DEFAULT '',
    url TEXT NOT NULL DEFAULT '',
    author TEXT NOT NULL DEFAULT '',
    branch TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'pushed',
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_git_links_wi ON git_links(project_id, work_item_id, created_at);

CREATE TABLE IF NOT EXISTS ci_reports (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    epic_id TEXT,
    suite_name TEXT NOT NULL DEFAULT 'CI Pipeline',
    branch TEXT NOT NULL DEFAULT '',
    commit_sha TEXT NOT NULL DEFAULT '',
    pipeline_url TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'passed',
    total_count INTEGER NOT NULL DEFAULT 0,
    passed_count INTEGER NOT NULL DEFAULT 0,
    failed_count INTEGER NOT NULL DEFAULT 0,
    skipped_count INTEGER NOT NULL DEFAULT 0,
    coverage_pct REAL,
    duration_ms INTEGER NOT NULL DEFAULT 0,
    failed_tests_json TEXT NOT NULL DEFAULT '[]',
    triggered_by TEXT NOT NULL DEFAULT 'ci',
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_ci_reports_proj ON ci_reports(project_id, created_at);

CREATE TABLE IF NOT EXISTS cycle_retros (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    cycle_id TEXT NOT NULL,
    went_well_json TEXT NOT NULL DEFAULT '[]',
    to_improve_json TEXT NOT NULL DEFAULT '[]',
    action_items_json TEXT NOT NULL DEFAULT '[]',
    summary TEXT NOT NULL DEFAULT '',
    updated_by TEXT NOT NULL DEFAULT '',
    updated_at TEXT NOT NULL,
    UNIQUE(project_id, cycle_id)
);

CREATE TABLE IF NOT EXISTS api_request_history (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    api_request_id TEXT,
    name TEXT NOT NULL DEFAULT '',
    method TEXT NOT NULL DEFAULT 'GET',
    url TEXT NOT NULL DEFAULT '',
    status_code INTEGER NOT NULL DEFAULT 0,
    duration_ms INTEGER NOT NULL DEFAULT 0,
    passed INTEGER NOT NULL DEFAULT 0,
    request_json TEXT NOT NULL DEFAULT '{}',
    response_json TEXT NOT NULL DEFAULT '{}',
    executed_by TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_api_history_proj ON api_request_history(project_id, created_at DESC);
`;

// src/repo.mjs
function safeJsonParse(raw, fallback) {
  if (raw === null || raw === undefined || raw === "")
    return fallback;
  try {
    return JSON.parse(raw);
  } catch {
    return fallback;
  }
}
function httpErr(status, message) {
  return Object.assign(new Error(message), { status });
}

class StudioRepo {
  constructor(dataDir) {
    this.dataDir = dataDir;
    this.mode = "local";
    this.dbPath = path2.join(dataDir, "studio.db");
    this.blobs = new LocalFsBlobStore(dataDir);
    this.events = new EventEmitter;
    this.events.setMaxListeners(128);
    this.db = new DatabaseSync(this.dbPath);
    this.db.exec(SCHEMA_SQL);
    this._runMigrations();
    this._ensureDefaultWorkspace();
  }
  _runMigrations() {
    const wiCols = this.db.prepare("PRAGMA table_info(work_items)").all().map((c) => c.name);
    if (!wiCols.includes("start_date")) {
      this.db.exec("ALTER TABLE work_items ADD COLUMN start_date TEXT");
    }
    if (!wiCols.includes("sort_order")) {
      this.db.exec("ALTER TABLE work_items ADD COLUMN sort_order REAL NOT NULL DEFAULT 0");
    }
    const projCols = this.db.prepare("PRAGMA table_info(projects)").all().map((c) => c.name);
    if (!projCols.includes("feature_flags_json")) {
      this.db.exec("ALTER TABLE projects ADD COLUMN feature_flags_json TEXT NOT NULL DEFAULT '{}'");
    }
    if (!projCols.includes("webhook_secret")) {
      this.db.exec("ALTER TABLE projects ADD COLUMN webhook_secret TEXT NOT NULL DEFAULT ''");
    }
    if (!projCols.includes("deploy_webhook_url")) {
      this.db.exec("ALTER TABLE projects ADD COLUMN deploy_webhook_url TEXT NOT NULL DEFAULT ''");
    }
    const relCols = this.db.prepare("PRAGMA table_info(releases)").all().map((c) => c.name);
    if (!relCols.includes("deploy_status")) {
      this.db.exec("ALTER TABLE releases ADD COLUMN deploy_status TEXT NOT NULL DEFAULT ''");
    }
    if (!relCols.includes("deploy_response")) {
      this.db.exec("ALTER TABLE releases ADD COLUMN deploy_response TEXT NOT NULL DEFAULT ''");
    }
    const intakeCols = this.db.prepare("PRAGMA table_info(intake_items)").all().map((c) => c.name);
    if (!intakeCols.includes("fingerprint")) {
      this.db.exec("ALTER TABLE intake_items ADD COLUMN fingerprint TEXT NOT NULL DEFAULT ''");
    }
    if (!intakeCols.includes("occurrence_count")) {
      this.db.exec("ALTER TABLE intake_items ADD COLUMN occurrence_count INTEGER NOT NULL DEFAULT 1");
    }
  }
  _validateRepoPath(actor, nextRepoPath, currentRepoPath = "") {
    const next = String(nextRepoPath ?? "").trim();
    const cur = String(currentRepoPath ?? "").trim();
    if (next === cur)
      return next;
    if (!actor?.canAdmin) {
      throw httpErr(403, "仅空间管理员可配置或修改本地代码仓路径");
    }
    if (!next)
      return "";
    const resolved = path2.resolve(next);
    const forbiddenRoots = ["/etc", "/proc", "/sys", "/root", "/dev", "/boot", "/var/run", "/private/etc"];
    if (resolved === "/" || forbiddenRoots.some((root) => resolved === root || resolved.startsWith(`${root}${path2.sep}`))) {
      throw httpErr(400, "不允许绑定系统敏感目录作为项目代码仓");
    }
    return resolved;
  }
  createNotification({ workspaceId, projectId = null, recipientId = "all", title, body = "", entityType = null, entityId = null }) {
    if (!title)
      return null;
    const wsId = workspaceId || this.defaultWorkspaceId();
    const id = newId("ntf");
    const now = nowIso();
    try {
      this.db.prepare(`INSERT INTO notifications (id, workspace_id, project_id, recipient_id, title, body, entity_type, entity_id, read_at, created_at)
           VALUES (?,?,?,?,?,?,?,?,NULL,?)`).run(id, wsId, projectId, recipientId || "all", String(title), String(body || ""), entityType, entityId, now);
      this.events.emit("change", {
        type: "studio_change",
        source: "system",
        workspaceId: wsId,
        projectId: projectId || "",
        epicId: null,
        entityType: "notification",
        entityId: id,
        action: "create",
        summary: title,
        timestamp: now
      });
      return { id, workspaceId: wsId, projectId, recipientId: recipientId || "all", title, body, entityType, entityId, readAt: null, createdAt: now };
    } catch {
      return null;
    }
  }
  recordCycleSnapshot(projectId, cycleId, snapshotDate = null) {
    if (!projectId || !cycleId)
      return;
    const cycle = this.db.prepare("SELECT id, start_date, end_date FROM cycles WHERE project_id = ? AND id = ? AND deleted_at IS NULL").get(projectId, cycleId);
    if (!cycle)
      return;
    const items = this.listWorkItems(projectId, { cycleId });
    const remaining = items.filter((w) => w.status !== "done" && w.status !== "closed");
    const remainingHours = Number(remaining.reduce((s, w) => s + Number(w.estimateHours || 0), 0).toFixed(1));
    const date = (snapshotDate || nowIso().slice(0, 10)).slice(0, 10);
    const now = nowIso();
    this.db.prepare(`INSERT INTO cycle_snapshots (id, cycle_id, project_id, snapshot_date, total_items, remaining_items, remaining_hours, created_at)
         VALUES (?,?,?,?,?,?,?,?)
         ON CONFLICT(cycle_id, snapshot_date) DO UPDATE SET
           total_items=excluded.total_items,
           remaining_items=excluded.remaining_items,
           remaining_hours=excluded.remaining_hours,
           created_at=excluded.created_at`).run(newId("csnap"), cycleId, projectId, date, items.length, remaining.length, remainingHours, now);
  }
  verifyBlobInWorkspace(workspaceId, sha256) {
    const ws = workspaceId || this.defaultWorkspaceId();
    const clean = String(sha256 || "").trim().toLowerCase();
    if (!/^[0-9a-f]{64}$/.test(clean))
      return false;
    const inScreen = this.db.prepare(`SELECT 1 FROM screens s
         JOIN projects p ON p.id = s.project_id
         WHERE p.workspace_id = ? AND p.deleted_at IS NULL AND s.deleted_at IS NULL
           AND (s.html_blob_sha256 = ? OR s.image_blob_sha256 = ?)
         LIMIT 1`).get(ws, clean, clean);
    if (inScreen)
      return true;
    const inDrive = this.db.prepare(`SELECT 1 FROM drive_nodes d
         JOIN projects p ON p.id = d.project_id
         WHERE p.workspace_id = ? AND p.deleted_at IS NULL AND d.deleted_at IS NULL
           AND d.current_blob_sha256 = ?
         LIMIT 1`).get(ws, clean);
    return Boolean(inDrive);
  }
  defaultWorkspaceId() {
    return DEFAULT_LOCAL_WS_ID;
  }
  localActor(workspaceId) {
    return {
      actorType: "human",
      actorId: "local-dev",
      actorName: "本地开发者",
      handle: "local-dev",
      avatarUrl: "",
      workspaceId: workspaceId || this.defaultWorkspaceId(),
      role: "owner",
      relation: "owner",
      lastDevice: "local",
      ssoAuthenticated: false,
      canWrite: true,
      canAdmin: true,
      agentRunId: null
    };
  }
  _normalizeMemberRole(raw, fallback = "member") {
    const v = String(raw || "").trim().toLowerCase();
    if (v === "owner" || v === "admin" || v === "member" || v === "viewer")
      return v;
    if (v === "guest")
      return "viewer";
    return fallback;
  }
  _rowToStudioMember(row) {
    if (!row)
      return null;
    return {
      id: row.id,
      workspaceId: row.workspace_id,
      handle: row.handle,
      displayName: row.display_name || row.handle,
      avatarUrl: row.avatar_url || "",
      role: this._normalizeMemberRole(row.role, "member"),
      relation: row.relation || "hubnet",
      lastDevice: row.last_device || "",
      firstSeenAt: row.first_seen_at,
      lastSeenAt: row.last_seen_at
    };
  }
  upsertSsoMember(workspaceId, { id, handle, displayName, avatarUrl, relation, defaultRole, lastDevice }) {
    const wsId = workspaceId || this.defaultWorkspaceId();
    const now = nowIso();
    const isHostOwner = relation === "owner" || relation === "self";
    const normDefault = isHostOwner ? "owner" : this._normalizeMemberRole(defaultRole, "member");
    const existing = this.db.prepare("SELECT * FROM studio_members WHERE workspace_id = ? AND id = ?").get(wsId, id);
    if (existing) {
      const nextRole = isHostOwner ? "owner" : this._normalizeMemberRole(existing.role, normDefault);
      const nextName = displayName || existing.display_name || handle;
      const nextAvatar = avatarUrl || existing.avatar_url || "";
      const nextDev = lastDevice || existing.last_device || "";
      this.db.prepare(`UPDATE studio_members
           SET handle = ?, display_name = ?, avatar_url = ?, role = ?, relation = ?, last_device = ?, last_seen_at = ?
           WHERE workspace_id = ? AND id = ?`).run(handle, nextName, nextAvatar, nextRole, isHostOwner ? "owner" : relation || existing.relation, nextDev, now, wsId, id);
      return this._rowToStudioMember(this.db.prepare("SELECT * FROM studio_members WHERE workspace_id = ? AND id = ?").get(wsId, id));
    }
    this.db.prepare(`INSERT INTO studio_members
         (id, workspace_id, handle, display_name, avatar_url, role, relation, last_device, first_seen_at, last_seen_at)
         VALUES (?,?,?,?,?,?,?,?,?,?)`).run(id, wsId, handle, displayName || handle, avatarUrl || "", normDefault, isHostOwner ? "owner" : relation || "hubnet", lastDevice || "", now, now);
    const created = this._rowToStudioMember(this.db.prepare("SELECT * FROM studio_members WHERE workspace_id = ? AND id = ?").get(wsId, id));
    this.events.emit("change", {
      type: "studio_change",
      source: "human",
      workspaceId: wsId,
      projectId: "",
      epicId: null,
      entityType: "member",
      entityId: id,
      action: "joined",
      summary: `${created.displayName} 通过 Astmora 账号免登加入协作`,
      timestamp: now
    });
    return created;
  }
  listMembers(workspaceId) {
    const wsId = workspaceId || this.defaultWorkspaceId();
    const rows = this.db.prepare(`SELECT * FROM studio_members
         WHERE workspace_id = ?
         ORDER BY CASE role WHEN 'owner' THEN 0 WHEN 'admin' THEN 1 WHEN 'member' THEN 2 ELSE 3 END, last_seen_at DESC`).all(wsId);
    return rows.map((r) => this._rowToStudioMember(r));
  }
  updateMemberRole(actor, workspaceId, targetUserId, rawRole) {
    if (!actor?.canAdmin) {
      throw httpErr(403, "仅空间所有者或管理员可以修改成员角色");
    }
    const wsId = workspaceId || this.defaultWorkspaceId();
    const target = this.db.prepare("SELECT * FROM studio_members WHERE workspace_id = ? AND id = ?").get(wsId, targetUserId);
    if (!target) {
      throw httpErr(404, "未找到该协作成员");
    }
    if (target.role === "owner" || target.relation === "owner") {
      throw httpErr(403, "宿主机所有者不可降权或移除");
    }
    const nextRole = this._normalizeMemberRole(rawRole, "");
    if (!["admin", "member", "viewer"].includes(nextRole)) {
      throw httpErr(400, "无效的角色（仅支持 admin / member / viewer）");
    }
    if (target.id === actor.actorId && nextRole !== "admin") {
      throw httpErr(400, "不能将自己降级为非管理员");
    }
    this.db.prepare("UPDATE studio_members SET role = ? WHERE workspace_id = ? AND id = ?").run(nextRole, wsId, targetUserId);
    const updated = this._rowToStudioMember(this.db.prepare("SELECT * FROM studio_members WHERE workspace_id = ? AND id = ?").get(wsId, targetUserId));
    this.events.emit("change", {
      type: "studio_change",
      source: "human",
      workspaceId: wsId,
      projectId: "",
      epicId: null,
      entityType: "member",
      entityId: targetUserId,
      action: "role_updated",
      summary: `${actor.actorName} 将 ${updated.displayName} 的角色调整为 ${nextRole}`,
      timestamp: nowIso()
    });
    return updated;
  }
  _ensureDefaultWorkspace() {
    const now = nowIso();
    const wsId = this.defaultWorkspaceId();
    const existing = this.db.prepare("SELECT id FROM workspaces WHERE id = ?").get(wsId);
    if (!existing) {
      this.db.prepare("INSERT OR IGNORE INTO workspaces (id, name, slug, mode, created_at, updated_at) VALUES (?,?,?,?,?,?)").run(wsId, "本地产研空间", "local-default", "local", now, now);
    }
    const existingUser = this.db.prepare("SELECT id FROM users WHERE id = 'local-dev'").get();
    if (!existingUser) {
      this.db.prepare("INSERT OR IGNORE INTO users (id, email, name, password_hash, created_at) VALUES (?,?,?,?,?)").run("local-dev", "dev@local.astmora", "本地开发者", "", now);
      this.db.prepare("INSERT OR IGNORE INTO workspace_members (id, workspace_id, user_id, role, created_at) VALUES (?,?,?,?,?)").run("wm-local-default", wsId, "local-dev", "owner", now);
    }
  }
  emitChange(actor, projectId, epicId, entityType, entityId, action, summary, diffBefore = null, diffAfter = null) {
    const ts = nowIso();
    const ev = {
      type: "studio_change",
      source: actor?.actorType || "human",
      workspaceId: actor?.workspaceId || this.defaultWorkspaceId(),
      projectId: projectId || "",
      epicId: epicId || null,
      entityType,
      entityId,
      action,
      summary,
      timestamp: ts
    };
    if (projectId) {
      try {
        this.db.prepare(`INSERT INTO activity_events (
              id, workspace_id, project_id, entity_type, entity_id, action, summary,
              actor_type, actor_id, actor_name, agent_run_id, diff_before_json, diff_after_json, created_at
            ) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?)`).run(newId("act"), ev.workspaceId, projectId, entityType, entityId, action, summary, actor?.actorType || "human", actor?.actorId || "local-dev", actor?.actorName || "本地开发者", actor?.agentRunId || null, diffBefore ? JSON.stringify(diffBefore) : null, diffAfter ? JSON.stringify(diffAfter) : null, ts);
      } catch {}
    }
    this.events.emit("change", ev);
  }
  upsertSearchIndex(entityType, entityId, projectId, title, body) {
    try {
      this.db.prepare("DELETE FROM search_index WHERE entity_type = ? AND entity_id = ? AND project_id = ?").run(entityType, entityId, projectId);
      this.db.prepare("INSERT INTO search_index (entity_type, entity_id, project_id, title, body, updated_at) VALUES (?,?,?,?,?,?)").run(entityType, entityId, projectId, String(title || ""), String(body || ""), nowIso());
    } catch {}
  }
  deleteSearchIndex(entityType, entityId, projectId) {
    try {
      this.db.prepare("DELETE FROM search_index WHERE entity_type = ? AND entity_id = ? AND project_id = ?").run(entityType, entityId, projectId);
    } catch {}
  }
  resolveProjectId(workspaceId, candidate) {
    const ws = workspaceId || this.defaultWorkspaceId();
    const raw = String(candidate || "").trim();
    if (raw) {
      const byId = this.db.prepare("SELECT id FROM projects WHERE id = ? AND workspace_id = ? AND deleted_at IS NULL").get(raw, ws);
      if (byId)
        return byId.id;
      const byAstmora = this.db.prepare("SELECT id FROM projects WHERE astmora_project_id = ? AND workspace_id = ? AND deleted_at IS NULL").get(raw, ws);
      if (byAstmora)
        return byAstmora.id;
      throw httpErr(404, `Project not found in workspace: ${raw}`);
    }
    const first = this.db.prepare("SELECT id FROM projects WHERE workspace_id = ? AND deleted_at IS NULL ORDER BY updated_at DESC LIMIT 1").get(ws);
    if (!first)
      throw httpErr(404, "No active projects found");
    return first.id;
  }
  resolveEpicId(projectId, candidate) {
    const raw = String(candidate || "").trim();
    if (raw) {
      const row = this.db.prepare("SELECT id FROM epics WHERE project_id = ? AND id = ? AND deleted_at IS NULL").get(projectId, raw);
      if (row)
        return row.id;
    }
    const proj = this.db.prepare("SELECT active_epic_id FROM projects WHERE id = ?").get(projectId);
    if (proj?.active_epic_id) {
      const check = this.db.prepare("SELECT id FROM epics WHERE project_id = ? AND id = ? AND deleted_at IS NULL").get(projectId, proj.active_epic_id);
      if (check)
        return check.id;
    }
    const first = this.db.prepare("SELECT id FROM epics WHERE project_id = ? AND deleted_at IS NULL ORDER BY sort_order ASC, created_at ASC LIMIT 1").get(projectId);
    if (first)
      return first.id;
    throw httpErr(404, `No active epic in project ${projectId}`);
  }
  _rowToProject(r) {
    const epicRows = this.db.prepare("SELECT id FROM epics WHERE project_id = ? AND deleted_at IS NULL ORDER BY sort_order ASC, created_at ASC").all(r.id);
    return {
      id: r.id,
      workspaceId: r.workspace_id,
      name: r.name,
      tagline: r.tagline || "",
      platform: r.platform || "web-saas",
      status: r.status || "active",
      visibility: r.visibility || "workspace",
      astmoraProjectId: r.astmora_project_id || "",
      repoPath: r.repo_path || "",
      tokens: safeJsonParse(r.tokens_json, defaultTokens(r.platform)),
      userRoles: safeJsonParse(r.user_roles_json, defaultUserRoles()),
      featureFlags: safeJsonParse(r.feature_flags_json, {}),
      deployWebhookUrl: r.deploy_webhook_url || "",
      hasWebhookSecret: Boolean(r.webhook_secret),
      activeEpicId: r.active_epic_id || epicRows[0]?.id || "",
      epicIds: epicRows.map((e) => e.id),
      version: Number(r.version || 1),
      deletedAt: r.deleted_at || null,
      createdAt: r.created_at,
      updatedAt: r.updated_at
    };
  }
  _rowToPrdBlock(r) {
    return {
      id: r.id,
      projectId: r.project_id,
      epicId: r.epic_id,
      kind: r.kind,
      title: r.title,
      content: r.content || "",
      priority: r.priority || "P0",
      screenIds: safeJsonParse(r.screen_ids_json, []),
      status: r.status || "draft",
      checked: Boolean(r.checked),
      auditNote: safeJsonParse(r.audit_note_json, null),
      reviewNote: r.review_note || null,
      approvedBy: r.approved_by || null,
      approvedAt: r.approved_at || null,
      version: Number(r.version || 1),
      deletedAt: r.deleted_at || null
    };
  }
  _rowToScreen(r) {
    const htmlCode = r.html_blob_sha256 ? this.blobs.getUtf8(r.html_blob_sha256) : null;
    let imageDataUrl = null;
    if (r.image_blob_sha256) {
      try {
        const blob = this.blobs.get(r.image_blob_sha256);
        if (blob)
          imageDataUrl = `data:${blob.mimeType};base64,${blob.bytes.toString("base64")}`;
      } catch {}
    }
    return {
      id: r.id,
      projectId: r.project_id,
      epicId: r.epic_id,
      title: r.title,
      route: r.route || "",
      viewport: r.viewport || "mobile",
      template: r.template === "upload-image" ? "uploaded-image" : r.template || "live-html",
      summary: r.summary || "",
      x: Number(r.x || 0),
      y: Number(r.y || 0),
      linkedBlockIds: safeJsonParse(r.linked_block_ids_json, []),
      stale: Boolean(r.stale),
      staleReason: r.stale_reason || null,
      htmlCode,
      imageDataUrl,
      htmlBlobSha256: r.html_blob_sha256 || null,
      imageBlobSha256: r.image_blob_sha256 || null,
      states: safeJsonParse(r.states_json, defaultScreenStates()),
      customSections: safeJsonParse(r.custom_sections_json, null),
      revisions: safeJsonParse(r.revisions_json, []),
      version: Number(r.version || 1),
      deletedAt: r.deleted_at || null
    };
  }
  _rowToEdge(r) {
    return {
      id: r.id,
      projectId: r.project_id,
      epicId: r.epic_id,
      source: r.source,
      target: r.target,
      label: r.label || "",
      condition: r.condition || null
    };
  }
  _rowToPin(r) {
    return {
      id: r.id,
      projectId: r.project_id,
      epicId: r.epic_id,
      screenId: r.screen_id,
      xPercent: Number(r.x_percent ?? 50),
      yPercent: Number(r.y_percent ?? 50),
      authorRole: r.author_role || "pm",
      authorName: r.author_name || "产品经理",
      selector: r.selector || null,
      content: r.content || "",
      resolved: Boolean(r.resolved),
      linkedBugId: r.linked_bug_id || null,
      aiAppliedNote: r.ai_applied_note || null,
      createdAt: r.created_at
    };
  }
  _rowToWorkItem(r) {
    return {
      id: r.id,
      projectId: r.project_id,
      epicId: r.epic_id || null,
      cycleId: r.cycle_id || null,
      moduleId: r.module_id || null,
      parentId: r.parent_id || null,
      sortOrder: Number(r.sort_order ?? 0),
      itemType: r.item_type || "story",
      title: r.title,
      description: r.description || "",
      role: r.role || "fullstack",
      priority: r.priority || "P0",
      severity: r.severity || null,
      status: r.status || "todo",
      assignee: r.assignee || "待认领",
      reporter: r.reporter || "",
      estimateHours: Number(r.estimate_hours ?? 4),
      branchName: r.branch_name || null,
      prUrl: r.pr_url || null,
      startDate: r.start_date || null,
      dueDate: r.due_date || null,
      labels: safeJsonParse(r.labels_json, []),
      linkedBlockIds: safeJsonParse(r.linked_block_ids_json, []),
      linkedScreenIds: safeJsonParse(r.linked_screen_ids_json, []),
      linkedStoryId: r.linked_story_id || null,
      linkedPinId: r.linked_pin_id || null,
      stale: Boolean(r.stale),
      staleReason: r.stale_reason || null,
      checklist: safeJsonParse(r.checklist_json, []),
      reproSteps: r.repro_steps || "",
      resolutionNote: r.resolution_note || null,
      version: Number(r.version || 1),
      deletedAt: r.deleted_at || null,
      createdAt: r.created_at,
      updatedAt: r.updated_at
    };
  }
  _rowToTestCase(r, apiLinkMap) {
    return {
      id: r.id,
      projectId: r.project_id,
      epicId: r.epic_id,
      suiteId: r.suite_id || null,
      title: r.title,
      priority: r.priority || "P0",
      caseType: r.case_type || "functional",
      reviewStatus: r.review_status || "approved",
      linkedBlockId: r.linked_block_id || null,
      linkedScreenId: r.linked_screen_id || null,
      linkedApiRequestId: apiLinkMap ? apiLinkMap.get(r.id) || null : null,
      precondition: r.precondition || "",
      steps: safeJsonParse(r.steps_json, []),
      expected: r.expected || "",
      status: r.status || "untested",
      lastRunner: r.last_runner || null,
      lastRunAt: r.last_run_at || null,
      version: Number(r.version || 1),
      deletedAt: r.deleted_at || null
    };
  }
  _apiLinkMap(projectId) {
    const rows = this.db.prepare("SELECT test_case_id, api_request_id FROM test_case_api_links WHERE project_id = ?").all(projectId);
    const map = new Map;
    for (const r of rows)
      map.set(r.test_case_id, r.api_request_id);
    return map;
  }
  _assembleEpic(projectId, epicRow) {
    const eid = epicRow.id;
    const prdBlocks = this.db.prepare("SELECT * FROM prd_blocks WHERE project_id = ? AND epic_id = ? AND deleted_at IS NULL ORDER BY sort_order ASC, created_at ASC").all(projectId, eid).map((r) => this._rowToPrdBlock(r));
    const screens = this.db.prepare("SELECT * FROM screens WHERE project_id = ? AND epic_id = ? AND deleted_at IS NULL ORDER BY sort_order ASC, created_at ASC").all(projectId, eid).map((r) => this._rowToScreen(r));
    const edges = this.db.prepare("SELECT * FROM flow_edges WHERE project_id = ? AND epic_id = ?").all(projectId, eid).map((r) => this._rowToEdge(r));
    const pins = this.db.prepare("SELECT * FROM annotation_pins WHERE project_id = ? AND epic_id = ? ORDER BY created_at ASC").all(projectId, eid).map((r) => this._rowToPin(r));
    const workItems = this.db.prepare("SELECT * FROM work_items WHERE project_id = ? AND epic_id = ? AND deleted_at IS NULL ORDER BY created_at ASC").all(projectId, eid).map((r) => this._rowToWorkItem(r));
    const stories = workItems.filter((w) => w.itemType === "story" || w.itemType === "task").map((w) => ({
      id: w.id,
      title: w.title,
      role: w.role || "fullstack",
      priority: w.priority || "P0",
      assignee: w.assignee || "待认领",
      estimateHours: w.estimateHours ?? 4,
      branchName: w.branchName || null,
      linkedBlockIds: w.linkedBlockIds || [],
      linkedScreenIds: w.linkedScreenIds || [],
      status: w.status || "todo",
      stale: w.stale,
      staleReason: w.staleReason,
      checklist: w.checklist || []
    }));
    const bugs = workItems.filter((w) => w.itemType === "bug").map((w) => ({
      id: w.id,
      title: w.title,
      severity: w.severity || "major",
      status: w.status || "active",
      linkedBlockId: w.linkedBlockIds?.[0] || null,
      linkedStoryId: w.linkedStoryId || null,
      linkedScreenId: w.linkedScreenIds?.[0] || null,
      linkedPinId: w.linkedPinId || null,
      reporter: w.reporter || "",
      assignee: w.assignee || "待认领",
      reproSteps: w.reproSteps || "",
      resolutionNote: w.resolutionNote || null,
      createdAt: w.createdAt,
      updatedAt: w.updatedAt
    }));
    const apiSpecs = this.db.prepare("SELECT * FROM api_specs WHERE project_id = ? AND epic_id = ? AND deleted_at IS NULL ORDER BY updated_at ASC").all(projectId, eid).map((r) => ({
      id: r.id,
      method: r.method,
      path: r.path,
      summary: r.summary || "",
      idempotent: Boolean(r.idempotent),
      authRequired: Boolean(r.auth_required),
      requestExample: r.request_example || "",
      responseExample: r.response_example || "{}"
    }));
    const linkMap = this._apiLinkMap(projectId);
    const testCases = this.db.prepare("SELECT * FROM test_cases WHERE project_id = ? AND epic_id = ? AND deleted_at IS NULL ORDER BY created_at ASC").all(projectId, eid).map((r) => this._rowToTestCase(r, linkMap));
    const releases = this.db.prepare("SELECT * FROM releases WHERE project_id = ? AND epic_id = ? ORDER BY created_at DESC").all(projectId, eid).map((r) => ({
      id: r.id,
      version: r.version_tag,
      title: r.title,
      status: r.status,
      notes: r.notes || "",
      gateMetrics: safeJsonParse(r.gate_metrics_json, computeGateMetrics(prdBlocks, workItems, testCases)),
      deployStatus: r.deploy_status || "",
      deployResponse: r.deploy_response || "",
      createdAt: r.created_at
    }));
    const snapRows = this.db.prepare("SELECT * FROM prd_snapshots WHERE project_id = ? AND epic_id = ? ORDER BY created_at DESC").all(projectId, eid);
    const snapshots = snapRows.length ? snapRows.map((s) => ({
      id: s.id,
      label: s.label,
      note: s.note || "",
      createdAt: s.created_at,
      prdBlocks: safeJsonParse(s.prd_blocks_json, []),
      tokens: safeJsonParse(s.tokens_json, defaultTokens()),
      screenCount: Number(s.screen_count || 0)
    })) : safeJsonParse(epicRow.snapshots_json, []);
    return {
      id: epicRow.id,
      projectId,
      name: epicRow.name,
      summary: epicRow.summary || "",
      status: epicRow.status || "in_progress",
      goals: safeJsonParse(epicRow.goals_json, []),
      nonGoals: safeJsonParse(epicRow.non_goals_json, []),
      stateMachineMermaid: epicRow.state_machine_mermaid || "",
      prdBlocks,
      screens,
      edges,
      pins,
      stories,
      apiSpecs,
      testCases,
      bugs,
      releases,
      snapshots,
      createdAt: epicRow.created_at,
      updatedAt: epicRow.updated_at
    };
  }
  listProjectSummaries(workspaceId) {
    const ws = workspaceId || this.defaultWorkspaceId();
    const rows = this.db.prepare("SELECT * FROM projects WHERE workspace_id = ? AND deleted_at IS NULL ORDER BY updated_at DESC").all(ws);
    return rows.map((r) => {
      const tokens = safeJsonParse(r.tokens_json, defaultTokens(r.platform));
      const epics = this.db.prepare("SELECT id, name, status FROM epics WHERE project_id = ? AND deleted_at IS NULL ORDER BY sort_order ASC, created_at ASC").all(r.id);
      const prdCount = this.db.prepare("SELECT COUNT(*) c FROM prd_blocks WHERE project_id = ? AND deleted_at IS NULL").get(r.id).c;
      const approvedPrdCount = this.db.prepare("SELECT COUNT(*) c FROM prd_blocks WHERE project_id = ? AND status = 'approved' AND deleted_at IS NULL").get(r.id).c;
      const screenCount = this.db.prepare("SELECT COUNT(*) c FROM screens WHERE project_id = ? AND deleted_at IS NULL").get(r.id).c;
      const staleScreenCount = this.db.prepare("SELECT COUNT(*) c FROM screens WHERE project_id = ? AND stale = 1 AND deleted_at IS NULL").get(r.id).c;
      const openPinCount = this.db.prepare("SELECT COUNT(*) c FROM annotation_pins WHERE project_id = ? AND resolved = 0").get(r.id).c;
      const storyTotalCount = this.db.prepare("SELECT COUNT(*) c FROM work_items WHERE project_id = ? AND item_type IN ('story','task') AND deleted_at IS NULL").get(r.id).c;
      const storyDoneCount = this.db.prepare("SELECT COUNT(*) c FROM work_items WHERE project_id = ? AND item_type IN ('story','task') AND status = 'done' AND deleted_at IS NULL").get(r.id).c;
      const openBugCount = this.db.prepare("SELECT COUNT(*) c FROM work_items WHERE project_id = ? AND item_type = 'bug' AND status != 'closed' AND deleted_at IS NULL").get(r.id).c;
      const workItemCount = this.db.prepare("SELECT COUNT(*) c FROM work_items WHERE project_id = ? AND deleted_at IS NULL").get(r.id).c;
      const testCaseCount = this.db.prepare("SELECT COUNT(*) c FROM test_cases WHERE project_id = ? AND deleted_at IS NULL").get(r.id).c;
      const testPassedCount = this.db.prepare("SELECT COUNT(*) c FROM test_cases WHERE project_id = ? AND status = 'passed' AND deleted_at IS NULL").get(r.id).c;
      const driveFileCount = this.db.prepare("SELECT COUNT(*) c FROM drive_nodes WHERE project_id = ? AND node_type = 'file' AND deleted_at IS NULL").get(r.id).c;
      return {
        id: r.id,
        workspaceId: r.workspace_id,
        name: r.name,
        tagline: r.tagline || "",
        platform: r.platform || "web-saas",
        status: r.status || "active",
        astmoraProjectId: r.astmora_project_id || "",
        repoPath: r.repo_path || "",
        brandColor: tokens.brandColor || "#20744a",
        brandSecondary: tokens.brandSecondary || "#239956",
        epicCount: epics.length,
        epicNames: epics.map((e) => ({ id: e.id, name: e.name, status: e.status })),
        prdCount,
        approvedPrdCount,
        screenCount,
        staleScreenCount,
        openPinCount,
        storyDoneCount,
        storyTotalCount,
        testCaseCount,
        testPassedCount,
        openBugCount,
        workItemCount,
        driveFileCount,
        updatedAt: r.updated_at
      };
    });
  }
  getWorkspace(projectId) {
    const pRow = this.db.prepare("SELECT * FROM projects WHERE id = ? AND deleted_at IS NULL").get(projectId);
    if (!pRow)
      throw httpErr(404, `Project not found: ${projectId}`);
    const project = this._rowToProject(pRow);
    const epicRows = this.db.prepare("SELECT * FROM epics WHERE project_id = ? AND deleted_at IS NULL ORDER BY sort_order ASC, created_at ASC").all(projectId);
    const epics = epicRows.map((e) => this._assembleEpic(projectId, e));
    return { project, epics };
  }
  createProject(actor, input) {
    const now = nowIso();
    const id = input.id ? sanitizeId(input.id) : newId("proj");
    const name = String(input.name || "").trim();
    if (!name)
      throw httpErr(400, "Project name is required");
    const platform = input.platform || "web-saas";
    const tokens = defaultTokens(platform, input.brandColor || "#20744a");
    const epicId = "epic-01-mvp";
    const wsId = actor?.workspaceId || this.defaultWorkspaceId();
    const safeRepoPath = input.repoPath ? this._validateRepoPath(actor, input.repoPath, "") : "";
    this.db.prepare(`INSERT INTO projects (
          id, workspace_id, name, tagline, platform, status, visibility, astmora_project_id, repo_path,
          tokens_json, user_roles_json, active_epic_id, version, deleted_at, created_at, updated_at
        ) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,1,NULL,?,?)
        ON CONFLICT(id) DO UPDATE SET
          name=excluded.name, tagline=excluded.tagline, platform=excluded.platform,
          astmora_project_id=excluded.astmora_project_id, repo_path=excluded.repo_path,
          deleted_at=NULL, updated_at=excluded.updated_at`).run(id, wsId, name, input.tagline || "按项目维度沉淀 Design System，并按迭代 Epic 持续演进 PRD 与活原型", platform, "active", "workspace", input.astmoraProjectId || "", safeRepoPath, JSON.stringify(tokens), JSON.stringify(defaultUserRoles()), epicId, now, now);
    this.db.prepare(`INSERT OR IGNORE INTO epics (
          id, project_id, sort_order, name, summary, status, goals_json, non_goals_json,
          state_machine_mermaid, snapshots_json, version, deleted_at, created_at, updated_at
        ) VALUES (?,?,0,?,?,'in_progress',?,?,?,?,1,NULL,?,?)`).run(epicId, id, input.initialEpicName || "v1.0 核心主流程 (MVP)", `${name} 首个迭代`, JSON.stringify(["完成核心主流程 PRD 与活原型评审", "打通前后端接口契约与回归测试"]), JSON.stringify(["首期不做非核心边缘配置项"]), `stateDiagram-v2
  [*] --> Draft
  Draft --> InReview
  InReview --> Approved
  Approved --> Released`, "[]", now, now);
    const htmlCode = buildFallbackLiveHtml(`${name} 首页`, "/home", `${name} 核心业务入口`, platform === "web-saas" ? "desktop" : "mobile", [
      { id: "s1", type: "banner", title: name, subtitle: input.tagline || "统一产研工作空间" },
      { id: "s2", type: "stats", title: "核心指标", items: ["需求 4", "原型 1", "任务 2"] }
    ], []);
    const htmlBlob = this.blobs.put(Buffer.from(htmlCode, "utf8"), "text/html");
    this.db.prepare(`INSERT OR IGNORE INTO screens (
          id, project_id, epic_id, sort_order, title, route, viewport, template, summary, x, y,
          linked_block_ids_json, stale, stale_reason, html_blob_sha256, image_blob_sha256,
          states_json, custom_sections_json, revisions_json, version, deleted_at, created_at, updated_at
        ) VALUES ('scr-home',?,?,0,?,?,?,'live-html',?,80,80,'[]',0,NULL,?,NULL,?,NULL,?,1,NULL,?,?)`).run(id, epicId, `${name} 首页`, "/home", platform === "web-saas" ? "desktop" : "mobile", `${name} 核心业务入口`, htmlBlob.sha256, JSON.stringify(defaultScreenStates()), JSON.stringify([{ version: 1, note: "初始化首页原型", at: now }]), now, now);
    this.upsertSearchIndex("project", id, id, name, input.tagline || "");
    this.emitChange(actor, id, epicId, "project", id, "create", `创建项目「${name}」`);
    return this.getWorkspace(id);
  }
  saveProject(actor, projectId, project, expectedVersion) {
    const cur = this.db.prepare("SELECT * FROM projects WHERE id = ? AND deleted_at IS NULL").get(projectId);
    if (!cur)
      throw httpErr(404, `Project not found: ${projectId}`);
    if (expectedVersion !== undefined && expectedVersion !== null && Number(cur.version) !== Number(expectedVersion)) {
      throw httpErr(409, `Version conflict: expected ${expectedVersion}, current ${cur.version}`);
    }
    const safeRepoPath = project.repoPath !== undefined ? this._validateRepoPath(actor, project.repoPath, cur.repo_path || "") : cur.repo_path;
    let safeDeployUrl = cur.deploy_webhook_url || "";
    if (project.deployWebhookUrl !== undefined) {
      const nextUrl = String(project.deployWebhookUrl || "").trim();
      if (nextUrl !== safeDeployUrl) {
        if (!actor?.canAdmin)
          throw httpErr(403, "仅空间管理员可配置发布部署 Webhook 地址");
        if (nextUrl && !/^https?:\/\//i.test(nextUrl)) {
          throw httpErr(400, "部署 Webhook 必须为 http:// 或 https:// 地址");
        }
        safeDeployUrl = nextUrl;
      }
    }
    const now = nowIso();
    const nextVersion = Number(cur.version || 1) + 1;
    this.db.prepare(`UPDATE projects SET
          name = ?, tagline = ?, platform = ?, status = ?, visibility = ?,
          astmora_project_id = ?, repo_path = ?, tokens_json = ?, user_roles_json = ?,
          feature_flags_json = ?, deploy_webhook_url = ?, active_epic_id = ?, version = ?, updated_at = ?
        WHERE id = ?`).run(project.name ?? cur.name, project.tagline ?? cur.tagline, project.platform ?? cur.platform, project.status ?? cur.status, project.visibility ?? cur.visibility, project.astmoraProjectId ?? cur.astmora_project_id, safeRepoPath, JSON.stringify(project.tokens ?? safeJsonParse(cur.tokens_json, defaultTokens())), JSON.stringify(project.userRoles ?? safeJsonParse(cur.user_roles_json, defaultUserRoles())), JSON.stringify(project.featureFlags ?? safeJsonParse(cur.feature_flags_json, {})), safeDeployUrl, project.activeEpicId ?? cur.active_epic_id, nextVersion, now, projectId);
    this.upsertSearchIndex("project", projectId, projectId, project.name ?? cur.name, project.tagline ?? cur.tagline);
    this.emitChange(actor, projectId, null, "project", projectId, "update", `更新项目配置「${project.name ?? cur.name}」`);
    return this.getWorkspace(projectId);
  }
  deleteProject(actor, projectId) {
    const now = nowIso();
    this.db.prepare("UPDATE projects SET deleted_at = ?, updated_at = ? WHERE id = ?").run(now, now, projectId);
    this.deleteSearchIndex("project", projectId, projectId);
    this.emitChange(actor, projectId, null, "project", projectId, "delete", `删除项目 ${projectId}`);
  }
  seedDemoIfEmpty(actor) {
    const cnt = this.db.prepare("SELECT COUNT(*) c FROM projects WHERE deleted_at IS NULL").get().c;
    if (cnt > 0)
      return 0;
    const ws = this.createProject(actor, {
      id: "proj-astmora-demo",
      name: "Astmora 产研示范空间",
      tagline: "全流程 AI 协同产研工作台 · 需求 PRD / 交互活原型 / 多视图工作项 / API 联调 / QA 门禁",
      platform: "web-saas",
      brandColor: "#20744a",
      initialEpicName: "v1.0 核心主流程 (MVP)"
    });
    const pid = ws.project.id;
    const eid = ws.epics[0].id;
    const now = nowIso();
    this.upsertPrdBlock(actor, pid, eid, {
      id: "FEAT-01",
      kind: "feature",
      title: "统一产研协同工作台",
      content: `### 背景目标
打通从需求编写、交互原型评审、研发排期到自动化测试与发布门禁的全链路协同。

### 核心能力
- 项目级 Design Tokens 实时换肤与 4 态交互原型预览
- 需求追溯矩阵 (RTM) 自动识别 PRD、画布、工单、用例覆盖缺口
- [x] 支持 Astmora 账号免登多人实时协作`,
      priority: "P0",
      screenIds: ["scr-home"],
      status: "approved",
      checked: true
    });
    this.upsertPrdBlock(actor, pid, eid, {
      id: "AC-01",
      kind: "acceptance",
      title: "PRD 修改自动标脏下游原型与任务",
      content: `**Given** 需求块已关联画布页面与研发任务
**When** 更新 PRD 内容并保存
**Then** 对应屏幕与 Story 自动标记待同步 (stale) 并推送实时通知与刷新

- [x] 画布卡片显示待同步角标
- [ ] 精审弹窗内支持一键标为已同步`,
      priority: "P0",
      screenIds: ["scr-home"],
      status: "approved",
      checked: true
    });
    const mod = this.upsertModule(actor, pid, {
      id: "mod-core",
      name: "核心产研引擎",
      description: "PRD / Canvas / WorkItems / API / QA 一体化核心模块",
      lead: "本地开发者",
      status: "active"
    });
    const cyc = this.upsertCycle(actor, pid, {
      id: "cyc-sprint-1",
      epicId: eid,
      name: "Sprint 1 · 产研闭环落地",
      description: "完成需求、原型、研发与发布门禁全流程闭环",
      status: "active",
      startDate: now.slice(0, 10),
      endDate: new Date(Date.now() + 14 * 86400000).toISOString().slice(0, 10)
    });
    this.upsertWorkItem(actor, pid, {
      id: "WI-001",
      epicId: eid,
      cycleId: cyc.id,
      moduleId: mod.id,
      itemType: "story",
      title: "完成产研协同工作台与 Skill + CLI 集成",
      description: "支持从 Astmora 应用商店一键安装，自动托管运行并提供 **50 个** Skill + CLI 协同命令，打通 Git/CI/运维告警闭环。",
      role: "fullstack",
      priority: "P0",
      status: "in_progress",
      assignee: "本地开发者",
      estimateHours: 8,
      linkedBlockIds: ["FEAT-01"],
      linkedScreenIds: ["scr-home"],
      checklist: ["零依赖单文件 Node 后端", "Astmora 免登 SSO 与实时主题同步", "50 个 Skill + CLI 协同命令"]
    });
    this.upsertIntake(actor, pid, {
      id: "in-001",
      title: "支持将原型画布评审图钉一键转为缺陷工单",
      description: "在原型精审定位图钉上点击转 Bug，自动关联屏幕、坐标与责任人。",
      source: "human",
      status: "pending",
      priority: "P1",
      linkedScreenId: "scr-home",
      reporter: "产品经理"
    });
    return 1;
  }
  createEpic(actor, projectId, input) {
    const now = nowIso();
    const id = input.id ? sanitizeId(input.id) : newId("epic");
    const name = String(input.name || "").trim();
    if (!name)
      throw httpErr(400, "Epic name is required");
    const maxOrder = this.db.prepare("SELECT COALESCE(MAX(sort_order), -1) m FROM epics WHERE project_id = ?").get(projectId).m ?? -1;
    this.db.prepare(`INSERT INTO epics (
          id, project_id, sort_order, name, summary, status, goals_json, non_goals_json,
          state_machine_mermaid, snapshots_json, version, deleted_at, created_at, updated_at
        ) VALUES (?,?,?,?,?,'in_progress','[]','[]','','[]',1,NULL,?,?)
        ON CONFLICT(project_id, id) DO UPDATE SET name=excluded.name, summary=excluded.summary, deleted_at=NULL, updated_at=excluded.updated_at`).run(id, projectId, maxOrder + 1, name, input.summary || "", now, now);
    this.db.prepare("UPDATE projects SET active_epic_id = ?, updated_at = ? WHERE id = ?").run(id, now, projectId);
    this.emitChange(actor, projectId, id, "epic", id, "create", `新建迭代「${name}」`);
    return this.getWorkspace(projectId);
  }
  saveEpic(actor, projectId, epic) {
    const now = nowIso();
    const eid = sanitizeId(epic.id);
    const exists = this.db.prepare("SELECT 1 FROM epics WHERE project_id = ? AND id = ?").get(projectId, eid);
    if (!exists) {
      this.db.prepare(`INSERT INTO epics (id, project_id, sort_order, name, summary, status, goals_json, non_goals_json, state_machine_mermaid, snapshots_json, version, created_at, updated_at)
           VALUES (?,?,0,?,?,?,?,?,?,?,1,?,?)`).run(eid, projectId, epic.name || eid, epic.summary || "", epic.status || "in_progress", JSON.stringify(epic.goals || []), JSON.stringify(epic.nonGoals || []), epic.stateMachineMermaid || "", JSON.stringify(epic.snapshots || []), now, now);
    } else {
      this.db.prepare(`UPDATE epics SET name=?, summary=?, status=?, goals_json=?, non_goals_json=?, state_machine_mermaid=?, version=version+1, deleted_at=NULL, updated_at=? WHERE project_id=? AND id=?`).run(epic.name || eid, epic.summary || "", epic.status || "in_progress", JSON.stringify(epic.goals || []), JSON.stringify(epic.nonGoals || []), epic.stateMachineMermaid || "", now, projectId, eid);
    }
    if (Array.isArray(epic.prdBlocks)) {
      const keep = new Set;
      epic.prdBlocks.forEach((b, idx) => {
        if (!b?.id)
          return;
        keep.add(b.id);
        this.upsertPrdBlock(actor, projectId, eid, { ...b, sortOrder: idx }, { silent: true });
      });
      const existing = this.db.prepare("SELECT id FROM prd_blocks WHERE project_id = ? AND epic_id = ? AND deleted_at IS NULL").all(projectId, eid);
      for (const row of existing) {
        if (!keep.has(row.id)) {
          this.db.prepare("UPDATE prd_blocks SET deleted_at = ? WHERE project_id = ? AND epic_id = ? AND id = ?").run(now, projectId, eid, row.id);
        }
      }
    }
    if (Array.isArray(epic.screens)) {
      const keep = new Set;
      epic.screens.forEach((s, idx) => {
        if (!s?.id)
          return;
        keep.add(s.id);
        this.upsertScreen(actor, projectId, eid, { ...s, sortOrder: idx }, null, { silent: true });
      });
      const existing = this.db.prepare("SELECT id FROM screens WHERE project_id = ? AND epic_id = ? AND deleted_at IS NULL").all(projectId, eid);
      for (const row of existing) {
        if (!keep.has(row.id)) {
          this.db.prepare("UPDATE screens SET deleted_at = ? WHERE project_id = ? AND epic_id = ? AND id = ?").run(now, projectId, eid, row.id);
        }
      }
    }
    if (Array.isArray(epic.edges)) {
      this.db.prepare("DELETE FROM flow_edges WHERE project_id = ? AND epic_id = ?").run(projectId, eid);
      for (const e of epic.edges) {
        this.upsertEdge(actor, projectId, eid, e, { silent: true });
      }
    }
    if (Array.isArray(epic.pins)) {
      for (const pin of epic.pins) {
        this.upsertPin(actor, projectId, eid, pin, { silent: true });
      }
    }
    if (Array.isArray(epic.apiSpecs)) {
      for (const sp of epic.apiSpecs) {
        this.upsertApiSpec(actor, projectId, eid, sp, { silent: true });
      }
    }
    if (Array.isArray(epic.stories)) {
      for (const st of epic.stories) {
        this.upsertWorkItem(actor, projectId, {
          id: st.id,
          epicId: eid,
          itemType: "story",
          title: st.title,
          role: st.role,
          priority: st.priority,
          assignee: st.assignee,
          estimateHours: st.estimateHours,
          branchName: st.branchName,
          linkedBlockIds: st.linkedBlockIds,
          linkedScreenIds: st.linkedScreenIds,
          status: st.status,
          stale: st.stale,
          staleReason: st.staleReason,
          checklist: st.checklist
        }, { silent: true });
      }
    }
    if (Array.isArray(epic.bugs)) {
      for (const bg of epic.bugs) {
        this.upsertWorkItem(actor, projectId, {
          id: bg.id,
          epicId: eid,
          itemType: "bug",
          title: bg.title,
          severity: bg.severity,
          status: bg.status,
          linkedBlockIds: bg.linkedBlockId ? [bg.linkedBlockId] : [],
          linkedScreenIds: bg.linkedScreenId ? [bg.linkedScreenId] : [],
          linkedStoryId: bg.linkedStoryId,
          linkedPinId: bg.linkedPinId,
          reporter: bg.reporter,
          assignee: bg.assignee,
          reproSteps: bg.reproSteps,
          resolutionNote: bg.resolutionNote
        }, { silent: true });
      }
    }
    if (Array.isArray(epic.testCases)) {
      for (const tc of epic.testCases) {
        this.upsertTestCase(actor, projectId, { ...tc, epicId: eid }, { silent: true });
      }
    }
    if (Array.isArray(epic.releases)) {
      for (const rel of epic.releases) {
        this.db.prepare(`INSERT INTO releases (id, project_id, epic_id, version_tag, title, status, notes, gate_metrics_json, created_at)
             VALUES (?,?,?,?,?,?,?,?,?)
             ON CONFLICT(project_id, id) DO UPDATE SET
               version_tag=excluded.version_tag, title=excluded.title, status=excluded.status,
               notes=excluded.notes, gate_metrics_json=excluded.gate_metrics_json`).run(rel.id || newId("rel"), projectId, eid, rel.version || "v1.0.0", rel.title || "发布单", rel.status || "testing", rel.notes || "", JSON.stringify(rel.gateMetrics || computeGateMetrics(epic.prdBlocks, [], epic.testCases)), rel.createdAt || now);
      }
    }
    this.db.prepare("UPDATE projects SET updated_at = ? WHERE id = ?").run(now, projectId);
    this.emitChange(actor, projectId, eid, "epic", eid, "update", `保存迭代「${epic.name || eid}」`);
    return this.getWorkspace(projectId);
  }
  deleteEpic(actor, projectId, epicId) {
    const now = nowIso();
    this.db.prepare("UPDATE epics SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, epicId);
    const next = this.db.prepare("SELECT id FROM epics WHERE project_id = ? AND deleted_at IS NULL ORDER BY sort_order ASC LIMIT 1").get(projectId);
    if (next) {
      this.db.prepare("UPDATE projects SET active_epic_id = ?, updated_at = ? WHERE id = ?").run(next.id, now, projectId);
    }
    this.emitChange(actor, projectId, epicId, "epic", epicId, "delete", `删除迭代 ${epicId}`);
    return this.getWorkspace(projectId);
  }
  auditEpic(actor, projectId, epicId) {
    const ws = this.getWorkspace(projectId);
    const epic = ws.epics.find((e) => e.id === epicId);
    if (!epic)
      throw httpErr(404, `Epic not found: ${epicId}`);
    const lint = lintPrdBlocks(epic.prdBlocks, epic.screens, ws.project?.platform || "");
    const now = nowIso();
    for (const b of lint.updatedBlocks) {
      this.db.prepare("UPDATE prd_blocks SET audit_note_json = ?, updated_at = ? WHERE project_id = ? AND epic_id = ? AND id = ?").run(b.auditNote ? JSON.stringify(b.auditNote) : null, now, projectId, epicId, b.id);
    }
    this.emitChange(actor, projectId, epicId, "prd_block", epicId, "audit", lint.summary);
    return {
      issueCount: lint.issueCount,
      summary: lint.summary,
      workspace: this.getWorkspace(projectId)
    };
  }
  upsertPrdBlock(actor, projectId, epicId, block, opts = {}) {
    const now = nowIso();
    const id = block.id ? String(block.id).trim() : newId("PRD");
    const existing = this.db.prepare("SELECT * FROM prd_blocks WHERE project_id = ? AND epic_id = ? AND id = ?").get(projectId, epicId, id);
    const before = existing ? this._rowToPrdBlock(existing) : null;
    const version = existing ? Number(existing.version || 1) + 1 : 1;
    let sortOrder = block.sortOrder ?? existing?.sort_order;
    if (sortOrder === undefined || sortOrder === null) {
      const maxRow = this.db.prepare("SELECT COALESCE(MAX(sort_order), -1) m FROM prd_blocks WHERE project_id = ? AND epic_id = ? AND deleted_at IS NULL").get(projectId, epicId);
      sortOrder = Number(maxRow?.m ?? -1) + 1;
    }
    this.db.prepare(`INSERT INTO prd_blocks (
          id, project_id, epic_id, sort_order, kind, title, content, priority,
          screen_ids_json, status, checked, audit_note_json, review_note, approved_by, approved_at,
          version, deleted_at, created_at, updated_at
        ) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,NULL,?,?)
        ON CONFLICT(project_id, epic_id, id) DO UPDATE SET
          sort_order=excluded.sort_order, kind=excluded.kind, title=excluded.title,
          content=excluded.content, priority=excluded.priority, screen_ids_json=excluded.screen_ids_json,
          status=excluded.status, checked=excluded.checked, audit_note_json=excluded.audit_note_json,
          review_note=excluded.review_note, approved_by=excluded.approved_by, approved_at=excluded.approved_at,
          version=excluded.version, deleted_at=NULL, updated_at=excluded.updated_at`).run(id, projectId, epicId, sortOrder, block.kind || existing?.kind || "feature", block.title ?? existing?.title ?? id, block.content ?? existing?.content ?? "", block.priority || existing?.priority || "P0", JSON.stringify(block.screenIds ?? safeJsonParse(existing?.screen_ids_json, [])), block.status || existing?.status || "draft", block.checked ? 1 : 0, block.auditNote ? JSON.stringify(block.auditNote) : existing?.audit_note_json ?? null, block.reviewNote ?? existing?.review_note ?? null, block.approvedBy ?? existing?.approved_by ?? null, block.approvedAt ?? existing?.approved_at ?? null, version, existing?.created_at || now, now);
    if (existing && (block.content !== existing.content || block.title !== existing.title)) {
      const reason = `上游 PRD [${id}] 已变更`;
      let staleScreens = 0;
      let staleItems = 0;
      const screenIds = new Set(block.screenIds ?? safeJsonParse(existing.screen_ids_json, []));
      for (const sRow of this.db.prepare("SELECT id, linked_block_ids_json FROM screens WHERE project_id = ? AND epic_id = ? AND deleted_at IS NULL").all(projectId, epicId)) {
        const linked = safeJsonParse(sRow.linked_block_ids_json, []);
        if (screenIds.has(sRow.id) || linked.includes(id)) {
          this.db.prepare("UPDATE screens SET stale = 1, stale_reason = ?, updated_at = ? WHERE project_id = ? AND epic_id = ? AND id = ?").run(reason, now, projectId, epicId, sRow.id);
          staleScreens++;
        }
      }
      for (const wRow of this.db.prepare("SELECT id, assignee, linked_block_ids_json FROM work_items WHERE project_id = ? AND deleted_at IS NULL").all(projectId)) {
        const linked = safeJsonParse(wRow.linked_block_ids_json, []);
        if (linked.includes(id)) {
          this.db.prepare("UPDATE work_items SET stale = 1, stale_reason = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(reason, now, projectId, wRow.id);
          staleItems++;
        }
      }
      if (!opts.silent && (staleScreens > 0 || staleItems > 0)) {
        this.createNotification({
          workspaceId: actor?.workspaceId,
          projectId,
          recipientId: "all",
          title: `PRD [${id}] 变更触发下游待同步`,
          body: `${actor?.actorName || "成员"} 更新了「${block.title ?? existing.title}」，影响 ${staleScreens} 个画布屏与 ${staleItems} 项工作项`,
          entityType: "prd_block",
          entityId: id
        });
      }
    }
    const saved = this._rowToPrdBlock(this.db.prepare("SELECT * FROM prd_blocks WHERE project_id = ? AND epic_id = ? AND id = ?").get(projectId, epicId, id));
    this.upsertSearchIndex("prd_block", id, projectId, saved.title, saved.content);
    if (!opts.silent) {
      this.emitChange(actor, projectId, epicId, "prd_block", id, existing ? "update" : "create", `更新 PRD [${id}] ${saved.title}`, before, saved);
    }
    return saved;
  }
  transitionPrdStatus(actor, projectId, epicId, blockId, status, reviewNote) {
    const existing = this.db.prepare("SELECT * FROM prd_blocks WHERE project_id = ? AND epic_id = ? AND id = ? AND deleted_at IS NULL").get(projectId, epicId, blockId);
    if (!existing)
      throw httpErr(404, `PRD block not found: ${blockId}`);
    const before = this._rowToPrdBlock(existing);
    const now = nowIso();
    const approvedBy = status === "approved" ? actor?.actorName || "本地开发者" : existing.approved_by;
    const approvedAt = status === "approved" ? now : existing.approved_at;
    this.db.prepare("UPDATE prd_blocks SET status=?, review_note=?, approved_by=?, approved_at=?, version=version+1, updated_at=? WHERE project_id=? AND epic_id=? AND id=?").run(status, reviewNote ?? existing.review_note, approvedBy, approvedAt, now, projectId, epicId, blockId);
    const saved = this._rowToPrdBlock(this.db.prepare("SELECT * FROM prd_blocks WHERE project_id = ? AND epic_id = ? AND id = ?").get(projectId, epicId, blockId));
    if (status === "in_review" || status === "approved") {
      this.createNotification({
        workspaceId: actor?.workspaceId,
        projectId,
        recipientId: "all",
        title: status === "approved" ? `PRD [${blockId}] 已审批定稿` : `PRD [${blockId}] 提交评审`,
        body: `${actor?.actorName || "成员"} 将「${saved.title}」状态流转为 ${status}${reviewNote ? `：${reviewNote}` : ""}`,
        entityType: "prd_block",
        entityId: blockId
      });
    }
    this.emitChange(actor, projectId, epicId, "prd_block", blockId, "status", `PRD [${blockId}] 状态变更 -> ${status}`, before, saved);
    return saved;
  }
  deletePrdBlock(actor, projectId, epicId, blockId) {
    const now = nowIso();
    this.db.prepare("UPDATE prd_blocks SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND epic_id = ? AND id = ?").run(now, now, projectId, epicId, blockId);
    this.deleteSearchIndex("prd_block", blockId, projectId);
    this.emitChange(actor, projectId, epicId, "prd_block", blockId, "delete", `删除 PRD [${blockId}]`);
  }
  createSnapshot(actor, projectId, epicId, label, note) {
    const ws = this.getWorkspace(projectId);
    const epic = ws.epics.find((e) => e.id === epicId);
    if (!epic)
      throw httpErr(404, `Epic not found: ${epicId}`);
    const id = newId("snap");
    const now = nowIso();
    this.db.prepare("INSERT INTO prd_snapshots (id, project_id, epic_id, label, note, prd_blocks_json, tokens_json, screen_count, created_at) VALUES (?,?,?,?,?,?,?,?,?)").run(id, projectId, epicId, label || `基线 ${now.slice(0, 10)}`, note || "", JSON.stringify(epic.prdBlocks), JSON.stringify(ws.project.tokens), epic.screens.length, now);
    const snap = {
      id,
      label: label || `基线 ${now.slice(0, 10)}`,
      note: note || "",
      createdAt: now,
      prdBlocks: epic.prdBlocks,
      tokens: ws.project.tokens,
      screenCount: epic.screens.length
    };
    this.emitChange(actor, projectId, epicId, "snapshot", id, "create", `创建基线快照「${snap.label}」`);
    return snap;
  }
  upsertScreen(actor, projectId, epicId, screen, revisionNote = null, opts = {}) {
    const now = nowIso();
    const id = screen.id ? sanitizeId(screen.id) : newId("scr");
    const existing = this.db.prepare("SELECT * FROM screens WHERE project_id = ? AND epic_id = ? AND id = ?").get(projectId, epicId, id);
    const before = existing ? this._rowToScreen(existing) : null;
    let htmlSha = screen.htmlBlobSha256 ?? existing?.html_blob_sha256 ?? null;
    if (typeof screen.htmlCode === "string" && screen.htmlCode.length > 0) {
      htmlSha = this.blobs.put(Buffer.from(screen.htmlCode, "utf8"), "text/html").sha256;
    }
    let imgSha = screen.imageBlobSha256 ?? existing?.image_blob_sha256 ?? null;
    if (typeof screen.imageDataUrl === "string" && screen.imageDataUrl.startsWith("data:")) {
      const parsed = parseDataUrl(screen.imageDataUrl);
      if (parsed)
        imgSha = this.blobs.put(parsed.buf, parsed.mime).sha256;
    }
    const version = existing ? Number(existing.version || 1) + 1 : 1;
    const normalizedTemplate = screen.template === "upload-image" ? "uploaded-image" : screen.template || existing?.template || "live-html";
    const revisions = Array.isArray(screen.revisions) ? [...screen.revisions] : safeJsonParse(existing?.revisions_json, []);
    const htmlChanged = Boolean(htmlSha && htmlSha !== existing?.html_blob_sha256);
    if (revisionNote || htmlChanged) {
      revisions.push({
        version,
        note: revisionNote || (existing ? "更新原型代码" : "创建初始原型"),
        at: now,
        htmlBlobSha256: htmlSha || null
      });
      if (revisions.length > 30)
        revisions.splice(0, revisions.length - 30);
    }
    const stale = typeof screen.stale === "boolean" ? screen.stale ? 1 : 0 : 0;
    this.db.prepare(`INSERT INTO screens (
          id, project_id, epic_id, sort_order, title, route, viewport, template, summary, x, y,
          linked_block_ids_json, stale, stale_reason, html_blob_sha256, image_blob_sha256,
          states_json, custom_sections_json, revisions_json, version, deleted_at, created_at, updated_at
        ) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,NULL,?,?)
        ON CONFLICT(project_id, epic_id, id) DO UPDATE SET
          sort_order=excluded.sort_order, title=excluded.title, route=excluded.route,
          viewport=excluded.viewport, template=excluded.template, summary=excluded.summary,
          x=excluded.x, y=excluded.y, linked_block_ids_json=excluded.linked_block_ids_json,
          stale=excluded.stale, stale_reason=excluded.stale_reason,
          html_blob_sha256=excluded.html_blob_sha256, image_blob_sha256=excluded.image_blob_sha256,
          states_json=excluded.states_json, custom_sections_json=excluded.custom_sections_json,
          revisions_json=excluded.revisions_json, version=excluded.version, deleted_at=NULL, updated_at=excluded.updated_at`).run(id, projectId, epicId, screen.sortOrder ?? existing?.sort_order ?? 0, screen.title ?? existing?.title ?? id, screen.route ?? existing?.route ?? `/${id}`, screen.viewport || existing?.viewport || "mobile", normalizedTemplate, screen.summary ?? existing?.summary ?? "", Number(screen.x ?? existing?.x ?? 80), Number(screen.y ?? existing?.y ?? 80), JSON.stringify(screen.linkedBlockIds ?? safeJsonParse(existing?.linked_block_ids_json, [])), stale, stale ? screen.staleReason ?? existing?.stale_reason ?? null : null, htmlSha, imgSha, JSON.stringify(screen.states ?? safeJsonParse(existing?.states_json, defaultScreenStates())), screen.customSections !== undefined ? JSON.stringify(screen.customSections) : existing?.custom_sections_json ?? null, JSON.stringify(revisions), version, existing?.created_at || now, now);
    const saved = this._rowToScreen(this.db.prepare("SELECT * FROM screens WHERE project_id = ? AND epic_id = ? AND id = ?").get(projectId, epicId, id));
    this.upsertSearchIndex("screen", id, projectId, saved.title, `${saved.route} ${saved.summary}`);
    if (!opts.silent) {
      this.emitChange(actor, projectId, epicId, "screen", id, existing ? "update" : "create", `更新画布屏幕「${saved.title}」`, before, saved);
    }
    return saved;
  }
  rollbackScreen(actor, projectId, epicId, screenId, targetVersion) {
    const existing = this.db.prepare("SELECT * FROM screens WHERE project_id = ? AND epic_id = ? AND id = ? AND deleted_at IS NULL").get(projectId, epicId, screenId);
    if (!existing)
      throw httpErr(404, `Screen not found: ${screenId}`);
    const cur = this._rowToScreen(existing);
    const rev = (cur.revisions || []).find((r) => Number(r.version) === Number(targetVersion));
    if (!rev)
      throw httpErr(404, `Revision v${targetVersion} not found on screen ${screenId}`);
    if (!rev.htmlBlobSha256)
      throw httpErr(400, `Revision v${targetVersion} 没有可恢复的 HTML 快照`);
    const html = this.blobs.getUtf8(rev.htmlBlobSha256);
    if (!html)
      throw httpErr(404, `Revision v${targetVersion} 快照内容缺失`);
    return this.upsertScreen(actor, projectId, epicId, { ...cur, htmlCode: html, htmlBlobSha256: rev.htmlBlobSha256, stale: false, staleReason: null }, `回滚至 v${targetVersion}`);
  }
  reorderPrdBlocks(actor, projectId, epicId, orderedIds) {
    if (!Array.isArray(orderedIds))
      throw httpErr(400, "orderedIds must be an array");
    const now = nowIso();
    const stmt = this.db.prepare("UPDATE prd_blocks SET sort_order = ?, updated_at = ? WHERE project_id = ? AND epic_id = ? AND id = ?");
    orderedIds.forEach((rawId, idx) => {
      const id = typeof rawId === "string" ? rawId : rawId?.id;
      if (!id)
        return;
      stmt.run(idx, now, projectId, epicId, String(id));
    });
    this.emitChange(actor, projectId, epicId, "prd_block", epicId, "reorder", `调整 ${orderedIds.length} 个 PRD 规格块顺序`);
    return this.db.prepare("SELECT * FROM prd_blocks WHERE project_id = ? AND epic_id = ? AND deleted_at IS NULL ORDER BY sort_order ASC, created_at ASC").all(projectId, epicId).map((r) => this._rowToPrdBlock(r));
  }
  getEpicTraceability(projectId, epicId) {
    const ws = this.getWorkspace(projectId);
    const epic = ws.epics.find((e) => e.id === epicId);
    if (!epic)
      throw httpErr(404, `Epic not found: ${epicId}`);
    const workItems = this.listWorkItems(projectId).filter((w) => w.itemType !== "sub_item");
    const apiRequests = typeof this.listApiRequests === "function" ? this.listApiRequests(projectId) : [];
    const testCases = this.listTestCases(projectId, epicId);
    const openPinsByScreen = new Map;
    for (const p of epic.pins) {
      if (!p.resolved)
        openPinsByScreen.set(p.screenId, (openPinsByScreen.get(p.screenId) || 0) + 1);
    }
    const linkedScreenIdSet = new Set;
    const linkedWorkItemIdSet = new Set;
    const rows = epic.prdBlocks.map((b) => {
      const screens = epic.screens.filter((s) => (b.screenIds || []).includes(s.id) || (s.linkedBlockIds || []).includes(b.id)).map((s) => {
        linkedScreenIdSet.add(s.id);
        return {
          id: s.id,
          title: s.title,
          route: s.route,
          viewport: s.viewport,
          stale: Boolean(s.stale),
          openPins: openPinsByScreen.get(s.id) || 0
        };
      });
      const items = workItems.filter((w) => (w.linkedBlockIds || []).includes(b.id)).map((w) => {
        linkedWorkItemIdSet.add(w.id);
        return {
          id: w.id,
          itemType: w.itemType,
          title: w.title,
          status: w.status,
          priority: w.priority,
          assignee: w.assignee,
          stale: Boolean(w.stale)
        };
      });
      const apis = apiRequests.filter((r) => r.linkedBlockId === b.id).map((r) => ({ id: r.id, method: r.method, name: r.name, url: r.url, status: r.status }));
      const tests = testCases.filter((tc) => tc.linkedBlockId === b.id).map((tc) => ({ id: tc.id, title: tc.title, status: tc.status, priority: tc.priority }));
      const gaps = [];
      if (b.status !== "approved")
        gaps.push("unapproved_prd");
      if (screens.length === 0)
        gaps.push("no_screen");
      if (screens.some((s) => s.stale))
        gaps.push("stale_screen");
      if (items.length === 0)
        gaps.push("no_work_item");
      if (tests.length === 0)
        gaps.push("no_test_case");
      return {
        blockId: b.id,
        kind: b.kind,
        title: b.title,
        priority: b.priority,
        status: b.status,
        screens,
        workItems: items,
        apiRequests: apis,
        testCases: tests,
        gaps
      };
    });
    const total = rows.length;
    const summary = {
      totalBlocks: total,
      approvedBlocks: rows.filter((r) => r.status === "approved").length,
      withScreens: rows.filter((r) => r.screens.length > 0).length,
      withWorkItems: rows.filter((r) => r.workItems.length > 0).length,
      withApis: rows.filter((r) => r.apiRequests.length > 0).length,
      withTests: rows.filter((r) => r.testCases.length > 0).length,
      fullyCovered: rows.filter((r) => r.screens.length > 0 && r.workItems.length > 0 && r.testCases.length > 0).length,
      staleCount: rows.filter((r) => r.screens.some((s) => s.stale) || r.workItems.some((w) => w.stale)).length,
      orphanScreens: epic.screens.filter((s) => !linkedScreenIdSet.has(s.id)).map((s) => ({ id: s.id, title: s.title, route: s.route })),
      orphanWorkItems: workItems.filter((w) => w.epicId === epicId && !linkedWorkItemIdSet.has(w.id)).slice(0, 20).map((w) => ({ id: w.id, title: w.title, status: w.status, itemType: w.itemType }))
    };
    return { projectId, epicId, epicName: epic.name, summary, rows };
  }
  deleteScreen(actor, projectId, epicId, screenId) {
    const now = nowIso();
    this.db.prepare("UPDATE screens SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND epic_id = ? AND id = ?").run(now, now, projectId, epicId, screenId);
    this.deleteSearchIndex("screen", screenId, projectId);
    this.emitChange(actor, projectId, epicId, "screen", screenId, "delete", `删除屏幕 ${screenId}`);
  }
  upsertEdge(actor, projectId, epicId, edge, opts = {}) {
    const id = edge.id || `edge-${edge.source}-${edge.target}`;
    const existing = this.db.prepare("SELECT * FROM flow_edges WHERE project_id = ? AND epic_id = ? AND id = ?").get(projectId, epicId, id);
    const before = existing ? this._rowToEdge(existing) : null;
    this.db.prepare(`INSERT INTO flow_edges (id, project_id, epic_id, source, target, label, condition)
         VALUES (?,?,?,?,?,?,?)
         ON CONFLICT(project_id, epic_id, id) DO UPDATE SET
           source=excluded.source, target=excluded.target, label=excluded.label, condition=excluded.condition`).run(id, projectId, epicId, edge.source, edge.target, edge.label || "", edge.condition || null);
    const saved = { id, projectId, epicId, source: edge.source, target: edge.target, label: edge.label || "", condition: edge.condition || null };
    if (!opts.silent) {
      this.emitChange(actor, projectId, epicId, "edge", id, existing ? "update" : "create", `连线 ${edge.source} -> ${edge.target}`, before, saved);
    }
    return saved;
  }
  upsertPin(actor, projectId, epicId, pin, opts = {}) {
    const id = pin.id || newId("pin");
    const now = nowIso();
    const existing = this.db.prepare("SELECT * FROM annotation_pins WHERE project_id = ? AND epic_id = ? AND id = ?").get(projectId, epicId, id);
    const before = existing ? this._rowToPin(existing) : null;
    this.db.prepare(`INSERT INTO annotation_pins (
          id, project_id, epic_id, screen_id, x_percent, y_percent,
          author_role, author_name, selector, content, resolved, linked_bug_id, ai_applied_note, created_at
        ) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?)
        ON CONFLICT(project_id, epic_id, id) DO UPDATE SET
          screen_id=excluded.screen_id, x_percent=excluded.x_percent, y_percent=excluded.y_percent,
          selector=excluded.selector, content=excluded.content, resolved=excluded.resolved,
          linked_bug_id=excluded.linked_bug_id, ai_applied_note=excluded.ai_applied_note`).run(id, projectId, epicId, pin.screenId, Number(pin.xPercent ?? 50), Number(pin.yPercent ?? 50), pin.authorRole || "pm", pin.authorName || actor?.actorName || "产品经理", pin.selector || null, pin.content || "", pin.resolved ? 1 : 0, pin.linkedBugId || null, pin.aiAppliedNote || null, pin.createdAt || now);
    const saved = this._rowToPin(this.db.prepare("SELECT * FROM annotation_pins WHERE project_id = ? AND epic_id = ? AND id = ?").get(projectId, epicId, id));
    if (!opts.silent) {
      this.emitChange(actor, projectId, epicId, "pin", id, existing ? "update" : "create", `批注图钉：${saved.content.slice(0, 40)}`, before, saved);
    }
    return saved;
  }
  resolvePin(actor, projectId, epicId, pinId, appliedNote) {
    this.db.prepare("UPDATE annotation_pins SET resolved = 1, ai_applied_note = ? WHERE project_id = ? AND epic_id = ? AND id = ?").run(appliedNote || "已处理", projectId, epicId, pinId);
    const row = this.db.prepare("SELECT * FROM annotation_pins WHERE project_id = ? AND epic_id = ? AND id = ?").get(projectId, epicId, pinId);
    if (!row)
      throw httpErr(404, `Pin not found: ${pinId}`);
    const saved = this._rowToPin(row);
    this.emitChange(actor, projectId, epicId, "pin", pinId, "resolve", `关闭图钉 ${pinId}`);
    return saved;
  }
  upsertApiSpec(actor, projectId, epicId, spec, opts = {}) {
    const id = spec.id || newId("spec");
    const now = nowIso();
    this.db.prepare(`INSERT INTO api_specs (id, project_id, epic_id, method, path, summary, idempotent, auth_required, request_example, response_example, deleted_at, updated_at)
         VALUES (?,?,?,?,?,?,?,?,?,?,NULL,?)
         ON CONFLICT(project_id, epic_id, id) DO UPDATE SET
           method=excluded.method, path=excluded.path, summary=excluded.summary,
           idempotent=excluded.idempotent, auth_required=excluded.auth_required,
           request_example=excluded.request_example, response_example=excluded.response_example,
           deleted_at=NULL, updated_at=excluded.updated_at`).run(id, projectId, epicId, String(spec.method || "GET").toUpperCase(), spec.path || "/", spec.summary || "", spec.idempotent ? 1 : 0, spec.authRequired !== false ? 1 : 0, spec.requestExample || "", spec.responseExample || "{}", now);
    const saved = {
      id,
      method: String(spec.method || "GET").toUpperCase(),
      path: spec.path || "/",
      summary: spec.summary || "",
      idempotent: Boolean(spec.idempotent),
      authRequired: spec.authRequired !== false,
      requestExample: spec.requestExample || "",
      responseExample: spec.responseExample || "{}"
    };
    this.upsertSearchIndex("api_spec", id, projectId, `${saved.method} ${saved.path}`, saved.summary);
    if (!opts.silent) {
      this.emitChange(actor, projectId, epicId, "api_spec", id, "upsert", `接口契约 ${saved.method} ${saved.path}`);
    }
    return saved;
  }
  listWorkItems(projectId, filters = {}) {
    let sql = "SELECT * FROM work_items WHERE project_id = ? AND deleted_at IS NULL";
    const args = [projectId];
    if (filters.epicId) {
      sql += " AND epic_id = ?";
      args.push(filters.epicId);
    }
    if (filters.cycleId) {
      sql += " AND cycle_id = ?";
      args.push(filters.cycleId);
    }
    if (filters.moduleId) {
      sql += " AND module_id = ?";
      args.push(filters.moduleId);
    }
    if (filters.itemType) {
      sql += " AND item_type = ?";
      args.push(filters.itemType);
    }
    sql += " ORDER BY sort_order ASC, updated_at DESC";
    return this.db.prepare(sql).all(...args).map((r) => this._rowToWorkItem(r));
  }
  reorderWorkItems(actor, projectId, orderedItems) {
    if (!Array.isArray(orderedItems))
      throw httpErr(400, "orderedIds must be an array");
    const now = nowIso();
    const stmt = this.db.prepare("UPDATE work_items SET sort_order = ?, updated_at = ? WHERE project_id = ? AND id = ?");
    let updated = 0;
    orderedItems.forEach((entry, idx) => {
      const id = typeof entry === "string" ? entry : entry?.id;
      const order = typeof entry === "object" && entry && entry.sortOrder !== undefined ? Number(entry.sortOrder) : idx;
      if (!id)
        return;
      const res = stmt.run(order, now, projectId, String(id));
      if (res.changes > 0)
        updated += 1;
    });
    this.emitChange(actor, projectId, null, "work_item", projectId, "reorder", `重排 ${updated} 个工作项顺序`);
    return { updated };
  }
  getWorkItem(projectId, wid) {
    const r = this.db.prepare("SELECT * FROM work_items WHERE project_id = ? AND id = ? AND deleted_at IS NULL").get(projectId, wid);
    if (!r)
      throw httpErr(404, `WorkItem not found: ${wid}`);
    return this._rowToWorkItem(r);
  }
  upsertWorkItem(actor, projectId, item, opts = {}) {
    const now = nowIso();
    const id = item.id ? String(item.id).trim() : newId("WI");
    const existing = this.db.prepare("SELECT * FROM work_items WHERE project_id = ? AND id = ?").get(projectId, id);
    if (opts.expectedVersion !== undefined && opts.expectedVersion !== null && existing && Number(existing.version) !== Number(opts.expectedVersion)) {
      throw httpErr(409, `Version conflict: expected ${opts.expectedVersion}, current ${existing.version}`);
    }
    const before = existing ? this._rowToWorkItem(existing) : null;
    const version = existing ? Number(existing.version || 1) + 1 : 1;
    this.db.prepare(`INSERT INTO work_items (
          id, project_id, epic_id, cycle_id, module_id, parent_id, sort_order, item_type,
          title, description, role, priority, severity, status, assignee, reporter,
          estimate_hours, branch_name, pr_url, start_date, due_date, labels_json, linked_block_ids_json,
          linked_screen_ids_json, linked_story_id, linked_pin_id, stale, stale_reason,
          checklist_json, repro_steps, resolution_note, version, deleted_at, created_at, updated_at
        ) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,NULL,?,?)
        ON CONFLICT(project_id, id) DO UPDATE SET
          epic_id=excluded.epic_id, cycle_id=excluded.cycle_id, module_id=excluded.module_id,
          parent_id=excluded.parent_id, sort_order=excluded.sort_order, item_type=excluded.item_type, title=excluded.title,
          description=excluded.description, role=excluded.role, priority=excluded.priority,
          severity=excluded.severity, status=excluded.status, assignee=excluded.assignee,
          reporter=excluded.reporter, estimate_hours=excluded.estimate_hours, branch_name=excluded.branch_name,
          pr_url=excluded.pr_url, start_date=excluded.start_date, due_date=excluded.due_date, labels_json=excluded.labels_json,
          linked_block_ids_json=excluded.linked_block_ids_json, linked_screen_ids_json=excluded.linked_screen_ids_json,
          linked_story_id=excluded.linked_story_id, linked_pin_id=excluded.linked_pin_id,
          stale=excluded.stale, stale_reason=excluded.stale_reason, checklist_json=excluded.checklist_json,
          repro_steps=excluded.repro_steps, resolution_note=excluded.resolution_note,
          version=excluded.version, deleted_at=NULL, updated_at=excluded.updated_at`).run(id, projectId, item.epicId !== undefined ? item.epicId || null : existing?.epic_id ?? null, item.cycleId !== undefined ? item.cycleId || null : existing?.cycle_id ?? null, item.moduleId !== undefined ? item.moduleId || null : existing?.module_id ?? null, item.parentId !== undefined ? item.parentId || null : existing?.parent_id ?? null, Number(item.sortOrder ?? existing?.sort_order ?? 0), item.itemType || existing?.item_type || "story", item.title ?? existing?.title ?? id, item.description ?? existing?.description ?? "", item.role || existing?.role || "fullstack", item.priority || existing?.priority || "P0", item.severity !== undefined ? item.severity || null : existing?.severity ?? null, item.status || existing?.status || (item.itemType === "bug" ? "active" : "todo"), item.assignee ?? existing?.assignee ?? "待认领", item.reporter ?? existing?.reporter ?? actor?.actorName ?? "", Number(item.estimateHours ?? existing?.estimate_hours ?? 4), item.branchName !== undefined ? item.branchName || null : existing?.branch_name ?? null, item.prUrl !== undefined ? item.prUrl || null : existing?.pr_url ?? null, item.startDate !== undefined ? item.startDate || null : existing?.start_date ?? null, item.dueDate !== undefined ? item.dueDate || null : existing?.due_date ?? null, JSON.stringify(item.labels ?? safeJsonParse(existing?.labels_json, [])), JSON.stringify(item.linkedBlockIds ?? safeJsonParse(existing?.linked_block_ids_json, [])), JSON.stringify(item.linkedScreenIds ?? safeJsonParse(existing?.linked_screen_ids_json, [])), item.linkedStoryId !== undefined ? item.linkedStoryId || null : existing?.linked_story_id ?? null, item.linkedPinId !== undefined ? item.linkedPinId || null : existing?.linked_pin_id ?? null, item.stale !== undefined ? item.stale ? 1 : 0 : existing?.stale ?? 0, item.staleReason !== undefined ? item.staleReason || null : existing?.stale_reason ?? null, JSON.stringify(item.checklist ?? safeJsonParse(existing?.checklist_json, [])), item.reproSteps ?? existing?.repro_steps ?? "", item.resolutionNote !== undefined ? item.resolutionNote || null : existing?.resolution_note ?? null, version, existing?.created_at || now, now);
    if ((item.itemType === "bug" || existing?.item_type === "bug") && item.status === "closed") {
      const pinId = item.linkedPinId || existing?.linked_pin_id;
      if (pinId) {
        this.db.prepare("UPDATE annotation_pins SET resolved = 1, ai_applied_note = COALESCE(ai_applied_note, ?) WHERE project_id = ? AND id = ?").run(item.resolutionNote || `关联 Bug [${id}] 已关闭`, projectId, pinId);
      }
    }
    const saved = this.getWorkItem(projectId, id);
    this.upsertSearchIndex("work_item", id, projectId, saved.title, `${saved.description} ${saved.reproSteps}`);
    if (existing?.cycle_id && existing.cycle_id !== saved.cycleId) {
      this.recordCycleSnapshot(projectId, existing.cycle_id);
    }
    if (saved.cycleId) {
      this.recordCycleSnapshot(projectId, saved.cycleId);
    }
    if (!opts.silent) {
      const assigneeChanged = saved.assignee && saved.assignee !== "待认领" && saved.assignee !== existing?.assignee && saved.assignee !== actor?.actorName && saved.assignee !== actor?.handle;
      if (assigneeChanged) {
        this.createNotification({
          workspaceId: actor?.workspaceId,
          projectId,
          recipientId: saved.assignee,
          title: `新指派工作项 [${id}]`,
          body: `${actor?.actorName || "成员"} 将「${saved.title}」指派给了你`,
          entityType: "work_item",
          entityId: id
        });
      }
      if (!existing && saved.itemType === "bug" && (saved.severity === "blocker" || saved.severity === "critical")) {
        this.createNotification({
          workspaceId: actor?.workspaceId,
          projectId,
          recipientId: "all",
          title: `新增阻断级缺陷 [${id}]`,
          body: `[${saved.severity}] ${saved.title}`,
          entityType: "work_item",
          entityId: id
        });
      }
      this.emitChange(actor, projectId, saved.epicId, "work_item", id, existing ? "update" : "create", `工作项 [${id}] ${saved.title}`, before, saved);
    }
    return saved;
  }
  deleteWorkItem(actor, projectId, wid) {
    const existing = this.db.prepare("SELECT * FROM work_items WHERE project_id = ? AND id = ?").get(projectId, wid);
    const before = existing ? this._rowToWorkItem(existing) : null;
    const now = nowIso();
    this.db.prepare("UPDATE work_items SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, wid);
    this.deleteSearchIndex("work_item", wid, projectId);
    if (existing?.cycle_id) {
      this.recordCycleSnapshot(projectId, existing.cycle_id);
    }
    this.emitChange(actor, projectId, existing?.epic_id || null, "work_item", wid, "delete", `删除工作项 ${wid}`, before, null);
  }
  listRelations(projectId, wid) {
    return this.db.prepare("SELECT * FROM work_item_relations WHERE project_id = ? AND (source_id = ? OR target_id = ?) ORDER BY created_at DESC").all(projectId, wid, wid).map((r) => ({
      id: r.id,
      projectId: r.project_id,
      sourceId: r.source_id,
      targetId: r.target_id,
      relationType: r.relation_type,
      createdAt: r.created_at
    }));
  }
  addRelation(actor, projectId, sourceId, targetId, relationType) {
    if (!sourceId || !targetId || sourceId === targetId) {
      throw httpErr(400, "无效的关联目标");
    }
    const id = newId("rel");
    const now = nowIso();
    this.db.prepare(`INSERT OR IGNORE INTO work_item_relations (id, project_id, source_id, target_id, relation_type, created_at)
         VALUES (?,?,?,?,?,?)`).run(id, projectId, sourceId, targetId, relationType || "relates_to", now);
    const saved = this.db.prepare("SELECT * FROM work_item_relations WHERE project_id = ? AND source_id = ? AND target_id = ? AND relation_type = ?").get(projectId, sourceId, targetId, relationType || "relates_to");
    this.emitChange(actor, projectId, null, "work_item", sourceId, "link", `${sourceId} ${relationType || "relates_to"} ${targetId}`);
    return saved ? {
      id: saved.id,
      projectId: saved.project_id,
      sourceId: saved.source_id,
      targetId: saved.target_id,
      relationType: saved.relation_type,
      createdAt: saved.created_at
    } : { id, projectId, sourceId, targetId, relationType: relationType || "relates_to", createdAt: now };
  }
  deleteRelation(actor, projectId, relationId) {
    const existing = this.db.prepare("SELECT * FROM work_item_relations WHERE project_id = ? AND id = ?").get(projectId, relationId);
    if (!existing)
      throw httpErr(404, `Relation not found: ${relationId}`);
    this.db.prepare("DELETE FROM work_item_relations WHERE project_id = ? AND id = ?").run(projectId, relationId);
    this.emitChange(actor, projectId, null, "work_item", existing.source_id, "unlink", `解除关联 ${existing.source_id} -> ${existing.target_id}`);
  }
  listModules(projectId) {
    return this.db.prepare("SELECT * FROM modules WHERE project_id = ? AND deleted_at IS NULL ORDER BY created_at ASC").all(projectId).map((r) => ({
      id: r.id,
      projectId: r.project_id,
      name: r.name,
      description: r.description || "",
      lead: r.lead || "",
      status: r.status || "active",
      startDate: r.start_date || null,
      targetDate: r.target_date || null,
      version: Number(r.version || 1),
      deletedAt: r.deleted_at || null,
      createdAt: r.created_at,
      updatedAt: r.updated_at
    }));
  }
  upsertModule(actor, projectId, mod, opts = {}) {
    const now = nowIso();
    const id = mod.id ? String(mod.id).trim() : newId("mod");
    const existing = this.db.prepare("SELECT * FROM modules WHERE project_id = ? AND id = ?").get(projectId, id);
    const before = existing ? {
      id: existing.id,
      projectId: existing.project_id,
      name: existing.name,
      description: existing.description || "",
      lead: existing.lead || "",
      status: existing.status || "active",
      startDate: existing.start_date || null,
      targetDate: existing.target_date || null
    } : null;
    this.db.prepare(`INSERT INTO modules (id, project_id, name, description, lead, status, start_date, target_date, version, deleted_at, created_at, updated_at)
         VALUES (?,?,?,?,?,?,?,?,1,NULL,?,?)
         ON CONFLICT(id) DO UPDATE SET
           name=excluded.name, description=excluded.description, lead=excluded.lead, status=excluded.status,
           start_date=excluded.start_date, target_date=excluded.target_date, version=version+1, deleted_at=NULL, updated_at=excluded.updated_at`).run(id, projectId, mod.name || id, mod.description || "", mod.lead || "", mod.status || "active", mod.startDate || null, mod.targetDate || null, existing?.created_at || now, now);
    const saved = this.listModules(projectId).find((m) => m.id === id);
    if (!opts.silent) {
      this.emitChange(actor, projectId, null, "module", id, existing ? "update" : "create", `模块「${saved.name}」`, before, saved);
    }
    return saved;
  }
  deleteModule(actor, projectId, mid) {
    const now = nowIso();
    this.db.prepare("UPDATE modules SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, mid);
    this.emitChange(actor, projectId, null, "module", mid, "delete", `删除模块 ${mid}`);
  }
  listCycles(projectId) {
    return this.db.prepare("SELECT * FROM cycles WHERE project_id = ? AND deleted_at IS NULL ORDER BY start_date DESC, created_at DESC").all(projectId).map((r) => ({
      id: r.id,
      projectId: r.project_id,
      epicId: r.epic_id || null,
      name: r.name,
      description: r.description || "",
      status: r.status || "active",
      startDate: r.start_date,
      endDate: r.end_date,
      version: Number(r.version || 1),
      deletedAt: r.deleted_at || null,
      createdAt: r.created_at,
      updatedAt: r.updated_at
    }));
  }
  upsertCycle(actor, projectId, cycle, opts = {}) {
    const now = nowIso();
    const id = cycle.id ? String(cycle.id).trim() : newId("cyc");
    const existing = this.db.prepare("SELECT * FROM cycles WHERE project_id = ? AND id = ?").get(projectId, id);
    const before = existing ? {
      id: existing.id,
      projectId: existing.project_id,
      epicId: existing.epic_id || null,
      name: existing.name,
      description: existing.description || "",
      status: existing.status || "active",
      startDate: existing.start_date,
      endDate: existing.end_date
    } : null;
    const today = now.slice(0, 10);
    const twoWeeks = new Date(Date.now() + 14 * 86400000).toISOString().slice(0, 10);
    this.db.prepare(`INSERT INTO cycles (id, project_id, epic_id, name, description, status, start_date, end_date, version, deleted_at, created_at, updated_at)
         VALUES (?,?,?,?,?,?,?,?,1,NULL,?,?)
         ON CONFLICT(id) DO UPDATE SET
           epic_id=excluded.epic_id, name=excluded.name, description=excluded.description, status=excluded.status,
           start_date=excluded.start_date, end_date=excluded.end_date, version=version+1, deleted_at=NULL, updated_at=excluded.updated_at`).run(id, projectId, cycle.epicId || null, cycle.name || id, cycle.description || "", cycle.status || "active", cycle.startDate || today, cycle.endDate || twoWeeks, existing?.created_at || now, now);
    const saved = this.listCycles(projectId).find((c) => c.id === id);
    this.recordCycleSnapshot(projectId, id);
    if (!opts.silent) {
      this.emitChange(actor, projectId, saved.epicId, "cycle", id, existing ? "update" : "create", `迭代周期「${saved.name}」`, before, saved);
    }
    return saved;
  }
  deleteCycle(actor, projectId, cid) {
    const now = nowIso();
    this.db.prepare("UPDATE cycles SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, cid);
    this.emitChange(actor, projectId, null, "cycle", cid, "delete", `删除迭代周期 ${cid}`);
  }
  cycleBurndown(projectId, cid) {
    const cycle = this.db.prepare("SELECT * FROM cycles WHERE project_id = ? AND id = ? AND deleted_at IS NULL").get(projectId, cid);
    if (!cycle)
      throw httpErr(404, `Cycle not found: ${cid}`);
    const items = this.listWorkItems(projectId, { cycleId: cid });
    const totalHours = Number(items.reduce((s, w) => s + Number(w.estimateHours || 0), 0).toFixed(1));
    const remainingItems = items.filter((w) => w.status !== "done" && w.status !== "closed");
    const remainingHours = Number(remainingItems.reduce((s, w) => s + Number(w.estimateHours || 0), 0).toFixed(1));
    const startStr = (cycle.start_date || nowIso()).slice(0, 10);
    const endStr = (cycle.end_date || nowIso()).slice(0, 10);
    const todayStr = nowIso().slice(0, 10);
    if (todayStr >= startStr && todayStr <= endStr) {
      this.recordCycleSnapshot(projectId, cid, todayStr);
    }
    const start = new Date(`${startStr}T00:00:00Z`);
    const end = new Date(`${endStr}T00:00:00Z`);
    const days = Math.max(1, Math.min(60, Math.round((end - start) / 86400000)));
    const snapMap = new Map;
    for (const s of this.db.prepare("SELECT * FROM cycle_snapshots WHERE cycle_id = ? ORDER BY snapshot_date ASC").all(cid)) {
      snapMap.set(String(s.snapshot_date).slice(0, 10), s);
    }
    const points = [];
    let lastKnownItems = items.length;
    let lastKnownHours = totalHours;
    for (let i = 0;i <= days; i++) {
      const d = new Date(start.getTime() + i * 86400000).toISOString().slice(0, 10);
      const idealHours = Number(Math.max(0, totalHours * (1 - i / days)).toFixed(1));
      const snap = snapMap.get(d);
      if (snap) {
        lastKnownItems = Number(snap.remaining_items);
        lastKnownHours = Number(snap.remaining_hours);
      }
      if (d > todayStr) {
        points.push({
          date: d,
          totalItems: items.length,
          remainingItems: null,
          remainingHours: null,
          idealHours
        });
      } else if (d === todayStr) {
        points.push({
          date: d,
          totalItems: items.length,
          remainingItems: remainingItems.length,
          remainingHours,
          idealHours
        });
      } else {
        points.push({
          date: d,
          totalItems: snap ? Number(snap.total_items) : items.length,
          remainingItems: lastKnownItems,
          remainingHours: lastKnownHours,
          idealHours
        });
      }
    }
    return points;
  }
  rolloverCycle(actor, projectId, cid, targetCycleId) {
    const now = nowIso();
    const res = this.db.prepare("UPDATE work_items SET cycle_id = ?, updated_at = ? WHERE project_id = ? AND cycle_id = ? AND status NOT IN ('done','closed') AND deleted_at IS NULL").run(targetCycleId, now, projectId, cid);
    this.recordCycleSnapshot(projectId, cid);
    this.recordCycleSnapshot(projectId, targetCycleId);
    this.emitChange(actor, projectId, null, "cycle", cid, "rollover", `结转未完成工作项 -> ${targetCycleId}`);
    return Number(res.changes || 0);
  }
  listIntake(projectId) {
    return this.db.prepare("SELECT * FROM intake_items WHERE project_id = ? AND deleted_at IS NULL ORDER BY created_at DESC").all(projectId).map((r) => ({
      id: r.id,
      projectId: r.project_id,
      title: r.title,
      description: r.description || "",
      source: r.source || "human",
      status: r.status || "pending",
      priority: r.priority || "P1",
      linkedWorkItemId: r.linked_work_item_id || null,
      linkedScreenId: r.linked_screen_id || null,
      reporter: r.reporter || "",
      fingerprint: r.fingerprint || "",
      occurrenceCount: Number(r.occurrence_count || 1),
      version: Number(r.version || 1),
      deletedAt: r.deleted_at || null,
      createdAt: r.created_at,
      updatedAt: r.updated_at
    }));
  }
  upsertIntake(actor, projectId, item, opts = {}) {
    const now = nowIso();
    const id = item.id ? String(item.id).trim() : newId("in");
    const existing = this.db.prepare("SELECT * FROM intake_items WHERE project_id = ? AND id = ?").get(projectId, id);
    const before = existing ? {
      id: existing.id,
      projectId: existing.project_id,
      title: existing.title,
      description: existing.description || "",
      source: existing.source || "human",
      status: existing.status || "pending",
      priority: existing.priority || "P1",
      linkedWorkItemId: existing.linked_work_item_id || null,
      linkedScreenId: existing.linked_screen_id || null,
      reporter: existing.reporter || ""
    } : null;
    this.db.prepare(`INSERT INTO intake_items (id, project_id, title, description, source, status, priority, linked_work_item_id, linked_screen_id, reporter, version, deleted_at, created_at, updated_at)
         VALUES (?,?,?,?,?,?,?,?,?,?,1,NULL,?,?)
         ON CONFLICT(id) DO UPDATE SET
           title=excluded.title, description=excluded.description, source=excluded.source, status=excluded.status,
           priority=excluded.priority, linked_work_item_id=excluded.linked_work_item_id,
           linked_screen_id=excluded.linked_screen_id, reporter=excluded.reporter, version=version+1, deleted_at=NULL, updated_at=excluded.updated_at`).run(id, projectId, item.title || id, item.description || "", item.source || "human", item.status || "pending", item.priority || "P1", item.linkedWorkItemId || null, item.linkedScreenId || null, item.reporter || actor?.actorName || "", existing?.created_at || now, now);
    const saved = this.listIntake(projectId).find((x) => x.id === id);
    if (!opts.silent) {
      if (!existing) {
        this.createNotification({
          workspaceId: actor?.workspaceId,
          projectId,
          recipientId: "all",
          title: `新需求进入收件箱：${saved.title}`,
          body: `由 ${saved.reporter || actor?.actorName || "成员"} 提交（${saved.priority}）`,
          entityType: "intake",
          entityId: id
        });
      }
      this.emitChange(actor, projectId, null, "intake", id, existing ? "update" : "create", `Intake「${saved.title}」`, before, saved);
    }
    return saved;
  }
  triageIntake(actor, projectId, iid, payload) {
    const row = this.db.prepare("SELECT * FROM intake_items WHERE project_id = ? AND id = ? AND deleted_at IS NULL").get(projectId, iid);
    if (!row)
      throw httpErr(404, `Intake item not found: ${iid}`);
    const dec = String(payload.decision || "").toLowerCase();
    const status = dec === "accept" || dec === "accepted" ? "accepted" : dec === "decline" || dec === "declined" ? "declined" : "duplicate";
    let workItem;
    let linkedWorkItemId = row.linked_work_item_id || null;
    if (status === "accepted") {
      workItem = this.upsertWorkItem(actor, projectId, {
        epicId: payload.epicId || null,
        cycleId: payload.cycleId || null,
        moduleId: payload.moduleId || null,
        itemType: payload.itemType || "story",
        title: row.title,
        description: row.description,
        priority: row.priority || "P1",
        linkedScreenIds: row.linked_screen_id ? [row.linked_screen_id] : [],
        reporter: row.reporter || actor?.actorName || ""
      });
      linkedWorkItemId = workItem.id;
    }
    const now = nowIso();
    this.db.prepare("UPDATE intake_items SET status = ?, linked_work_item_id = ?, version = version + 1, updated_at = ? WHERE id = ?").run(status, linkedWorkItemId, now, iid);
    const intake = this.listIntake(projectId).find((x) => x.id === iid);
    this.emitChange(actor, projectId, null, "intake", iid, "triage", `分诊 Intake「${row.title}」-> ${status}`);
    return { intake, workItem };
  }
  listSavedViews(projectId) {
    return this.db.prepare("SELECT * FROM saved_views WHERE project_id = ? ORDER BY created_at ASC").all(projectId).map((r) => ({
      id: r.id,
      projectId: r.project_id,
      name: r.name,
      layout: r.layout || "kanban",
      filtersJson: r.filters_json || "{}",
      groupBy: r.group_by || "status",
      createdBy: r.created_by || "",
      createdAt: r.created_at,
      updatedAt: r.updated_at
    }));
  }
  upsertSavedView(actor, projectId, view) {
    const now = nowIso();
    const id = view.id ? String(view.id).trim() : newId("view");
    const existing = this.db.prepare("SELECT created_at FROM saved_views WHERE id = ?").get(id);
    this.db.prepare(`INSERT INTO saved_views (id, project_id, name, layout, filters_json, group_by, created_by, created_at, updated_at)
         VALUES (?,?,?,?,?,?,?,?,?)
         ON CONFLICT(id) DO UPDATE SET name=excluded.name, layout=excluded.layout, filters_json=excluded.filters_json, group_by=excluded.group_by, updated_at=excluded.updated_at`).run(id, projectId, view.name || "自定义视图", view.layout || "kanban", typeof view.filtersJson === "string" ? view.filtersJson : JSON.stringify(view.filtersJson || {}), view.groupBy || "status", view.createdBy || actor?.actorName || "", existing?.created_at || now, now);
    return this.listSavedViews(projectId).find((v) => v.id === id);
  }
  deleteSavedView(projectId, vid) {
    this.db.prepare("DELETE FROM saved_views WHERE project_id = ? AND id = ?").run(projectId, vid);
  }
  listTestSuites(projectId) {
    return this.db.prepare("SELECT * FROM test_suites WHERE project_id = ? AND deleted_at IS NULL ORDER BY created_at ASC").all(projectId).map((r) => ({
      id: r.id,
      projectId: r.project_id,
      parentId: r.parent_id || null,
      name: r.name,
      description: r.description || "",
      deletedAt: r.deleted_at || null,
      createdAt: r.created_at,
      updatedAt: r.updated_at
    }));
  }
  upsertTestSuite(actor, projectId, suite) {
    const now = nowIso();
    const id = suite.id ? String(suite.id).trim() : newId("suite");
    const existing = this.db.prepare("SELECT created_at FROM test_suites WHERE id = ?").get(id);
    this.db.prepare(`INSERT INTO test_suites (id, project_id, parent_id, name, description, deleted_at, created_at, updated_at)
         VALUES (?,?,?,?,?,NULL,?,?)
         ON CONFLICT(id) DO UPDATE SET parent_id=excluded.parent_id, name=excluded.name, description=excluded.description, deleted_at=NULL, updated_at=excluded.updated_at`).run(id, projectId, suite.parentId || null, suite.name || id, suite.description || "", existing?.created_at || now, now);
    const saved = this.listTestSuites(projectId).find((s) => s.id === id);
    this.emitChange(actor, projectId, null, "test_suite", id, "upsert", `测试目录「${saved.name}」`);
    return saved;
  }
  deleteTestSuite(actor, projectId, sid) {
    const now = nowIso();
    this.db.prepare("UPDATE test_suites SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, sid);
    this.emitChange(actor, projectId, null, "test_suite", sid, "delete", `删除测试目录 ${sid}`);
  }
  listTestCases(projectId, epicId) {
    const linkMap = this._apiLinkMap(projectId);
    const rows = epicId ? this.db.prepare("SELECT * FROM test_cases WHERE project_id = ? AND epic_id = ? AND deleted_at IS NULL ORDER BY created_at ASC").all(projectId, epicId) : this.db.prepare("SELECT * FROM test_cases WHERE project_id = ? AND deleted_at IS NULL ORDER BY created_at ASC").all(projectId);
    return rows.map((r) => this._rowToTestCase(r, linkMap));
  }
  upsertTestCase(actor, projectId, tc, opts = {}) {
    const now = nowIso();
    const id = tc.id ? String(tc.id).trim() : newId("TC");
    const existing = this.db.prepare("SELECT * FROM test_cases WHERE project_id = ? AND id = ?").get(projectId, id);
    const epicId = tc.epicId || existing?.epic_id || this.resolveEpicId(projectId);
    this.db.prepare(`INSERT INTO test_cases (
          id, project_id, epic_id, suite_id, title, priority, case_type, review_status,
          linked_block_id, linked_screen_id, precondition, steps_json, expected, status,
          last_runner, last_run_at, version, deleted_at, created_at, updated_at
        ) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,1,NULL,?,?)
        ON CONFLICT(project_id, id) DO UPDATE SET
          epic_id=excluded.epic_id, suite_id=excluded.suite_id, title=excluded.title,
          priority=excluded.priority, case_type=excluded.case_type, review_status=excluded.review_status,
          linked_block_id=excluded.linked_block_id, linked_screen_id=excluded.linked_screen_id,
          precondition=excluded.precondition, steps_json=excluded.steps_json, expected=excluded.expected,
          status=excluded.status, last_runner=excluded.last_runner, last_run_at=excluded.last_run_at,
          version=version+1, deleted_at=NULL, updated_at=excluded.updated_at`).run(id, projectId, epicId, tc.suiteId !== undefined ? tc.suiteId || null : existing?.suite_id ?? null, tc.title ?? existing?.title ?? id, tc.priority || existing?.priority || "P0", tc.caseType || existing?.case_type || "functional", tc.reviewStatus || existing?.review_status || "approved", tc.linkedBlockId !== undefined ? tc.linkedBlockId || null : existing?.linked_block_id ?? null, tc.linkedScreenId !== undefined ? tc.linkedScreenId || null : existing?.linked_screen_id ?? null, tc.precondition ?? existing?.precondition ?? "", JSON.stringify(tc.steps ?? safeJsonParse(existing?.steps_json, [])), tc.expected ?? existing?.expected ?? "", tc.status || existing?.status || "untested", tc.lastRunner !== undefined ? tc.lastRunner || null : existing?.last_runner ?? null, tc.lastRunAt !== undefined ? tc.lastRunAt || null : existing?.last_run_at ?? null, existing?.created_at || now, now);
    if (tc.linkedApiRequestId !== undefined) {
      if (tc.linkedApiRequestId) {
        this.db.prepare("INSERT INTO test_case_api_links (project_id, test_case_id, api_request_id, updated_at) VALUES (?,?,?,?) ON CONFLICT(project_id, test_case_id) DO UPDATE SET api_request_id=excluded.api_request_id, updated_at=excluded.updated_at").run(projectId, id, tc.linkedApiRequestId, now);
      } else {
        this.db.prepare("DELETE FROM test_case_api_links WHERE project_id = ? AND test_case_id = ?").run(projectId, id);
      }
    }
    const linkMap = this._apiLinkMap(projectId);
    const before = existing ? this._rowToTestCase(existing, linkMap) : null;
    const saved = this._rowToTestCase(this.db.prepare("SELECT * FROM test_cases WHERE project_id = ? AND id = ?").get(projectId, id), linkMap);
    this.upsertSearchIndex("test_case", id, projectId, saved.title, `${saved.precondition} ${saved.expected}`);
    if (!opts.silent) {
      this.emitChange(actor, projectId, epicId, "test_case", id, existing ? "update" : "create", `测试用例 [${id}] ${saved.title}`, before, saved);
    }
    return saved;
  }
  deleteTestCase(actor, projectId, tid) {
    const now = nowIso();
    this.db.prepare("UPDATE test_cases SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, tid);
    this.deleteSearchIndex("test_case", tid, projectId);
    this.emitChange(actor, projectId, null, "test_case", tid, "delete", `删除测试用例 ${tid}`);
  }
  listTestPlans(projectId) {
    return this.db.prepare("SELECT * FROM test_plans WHERE project_id = ? AND deleted_at IS NULL ORDER BY created_at DESC").all(projectId).map((r) => ({
      id: r.id,
      projectId: r.project_id,
      name: r.name,
      description: r.description || "",
      testCaseIds: safeJsonParse(r.test_case_ids_json, []),
      deletedAt: r.deleted_at || null,
      createdAt: r.created_at,
      updatedAt: r.updated_at
    }));
  }
  upsertTestPlan(actor, projectId, plan) {
    const now = nowIso();
    const id = plan.id ? String(plan.id).trim() : newId("plan");
    const existing = this.db.prepare("SELECT created_at FROM test_plans WHERE id = ?").get(id);
    this.db.prepare(`INSERT INTO test_plans (id, project_id, name, description, test_case_ids_json, deleted_at, created_at, updated_at)
         VALUES (?,?,?,?,?,NULL,?,?)
         ON CONFLICT(id) DO UPDATE SET name=excluded.name, description=excluded.description, test_case_ids_json=excluded.test_case_ids_json, deleted_at=NULL, updated_at=excluded.updated_at`).run(id, projectId, plan.name || id, plan.description || "", JSON.stringify(plan.testCaseIds || []), existing?.created_at || now, now);
    const saved = this.listTestPlans(projectId).find((p) => p.id === id);
    this.emitChange(actor, projectId, null, "test_plan", id, "upsert", `测试计划「${saved.name}」`);
    return saved;
  }
  deleteTestPlan(actor, projectId, tpid) {
    const now = nowIso();
    this.db.prepare("UPDATE test_plans SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, tpid);
    this.emitChange(actor, projectId, null, "test_plan", tpid, "delete", `删除测试计划 ${tpid}`);
  }
  listTestRuns(projectId) {
    return this.db.prepare("SELECT * FROM test_runs WHERE project_id = ? ORDER BY created_at DESC").all(projectId).map((r) => ({
      id: r.id,
      projectId: r.project_id,
      epicId: r.epic_id || null,
      testPlanId: r.test_plan_id || null,
      name: r.name,
      environment: r.environment || "staging",
      status: r.status || "active",
      dueDate: r.due_date || null,
      createdBy: r.created_by || "",
      createdAt: r.created_at,
      updatedAt: r.updated_at
    }));
  }
  createTestRun(actor, projectId, payload) {
    const now = nowIso();
    const id = newId("run");
    this.db.prepare(`INSERT INTO test_runs (id, project_id, epic_id, test_plan_id, name, environment, status, due_date, created_by, created_at, updated_at)
         VALUES (?,?,?,?,?,?,'active',?,?,?,?)`).run(id, projectId, payload.epicId || null, payload.testPlanId || null, payload.name || `回归批次 ${now.slice(0, 10)}`, payload.environment || "staging", payload.dueDate || null, actor?.actorName || "本地开发者", now, now);
    let cases = this.listTestCases(projectId, payload.epicId);
    if (payload.testPlanId) {
      const plan = this.listTestPlans(projectId).find((p) => p.id === payload.testPlanId);
      if (plan && plan.testCaseIds.length) {
        const set = new Set(plan.testCaseIds);
        cases = cases.filter((c) => set.has(c.id));
      }
    }
    const results = [];
    for (const tc of cases) {
      const rid = newId("res");
      this.db.prepare(`INSERT INTO test_run_results (id, test_run_id, test_case_id, test_case_title, status, notes, runner, linked_bug_id, updated_at)
           VALUES (?,?,?,?,'untested','',?,NULL,?)`).run(rid, id, tc.id, tc.title, "", now);
      results.push({
        id: rid,
        testRunId: id,
        testCaseId: tc.id,
        testCaseTitle: tc.title,
        status: "untested",
        notes: "",
        runner: "",
        linkedBugId: null,
        updatedAt: now
      });
    }
    const run = this.listTestRuns(projectId).find((r) => r.id === id);
    this.emitChange(actor, projectId, payload.epicId || null, "test_run", id, "create", `创建测试批次「${run.name}」`);
    return { run, results };
  }
  getTestRunResults(runId) {
    return this.db.prepare("SELECT * FROM test_run_results WHERE test_run_id = ? ORDER BY test_case_id ASC").all(runId).map((r) => ({
      id: r.id,
      testRunId: r.test_run_id,
      testCaseId: r.test_case_id,
      testCaseTitle: r.test_case_title,
      status: r.status || "untested",
      notes: r.notes || "",
      runner: r.runner || "",
      linkedBugId: r.linked_bug_id || null,
      updatedAt: r.updated_at
    }));
  }
  recordTestRunResult(actor, projectId, runId, payload) {
    const now = nowIso();
    const tc = this.db.prepare("SELECT title FROM test_cases WHERE project_id = ? AND id = ?").get(projectId, payload.testCaseId);
    const runner = actor?.actorName || "本地开发者";
    const existing = this.db.prepare("SELECT id FROM test_run_results WHERE test_run_id = ? AND test_case_id = ?").get(runId, payload.testCaseId);
    const rid = existing?.id || newId("res");
    this.db.prepare(`INSERT INTO test_run_results (id, test_run_id, test_case_id, test_case_title, status, notes, runner, linked_bug_id, updated_at)
         VALUES (?,?,?,?,?,?,?,?,?)
         ON CONFLICT(test_run_id, test_case_id) DO UPDATE SET
           status=excluded.status, notes=excluded.notes, runner=excluded.runner, linked_bug_id=excluded.linked_bug_id, updated_at=excluded.updated_at`).run(rid, runId, payload.testCaseId, tc?.title || payload.testCaseId, payload.status || "passed", payload.notes || "", runner, payload.linkedBugId || null, now);
    this.db.prepare("UPDATE test_cases SET status = ?, last_runner = ?, last_run_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(payload.status || "passed", runner, now, now, projectId, payload.testCaseId);
    const saved = this.getTestRunResults(runId).find((r) => r.testCaseId === payload.testCaseId);
    this.emitChange(actor, projectId, null, "test_run", runId, "record", `用例 ${payload.testCaseId} -> ${payload.status}`);
    return saved;
  }
  async createRelease(actor, projectId, epicId, payload) {
    const ws = this.getWorkspace(projectId);
    const epic = ws.epics.find((e) => e.id === epicId);
    if (!epic)
      throw httpErr(404, `Epic not found: ${epicId}`);
    const workItems = this.listWorkItems(projectId, { epicId });
    const latestCi = typeof this.getLatestCiReport === "function" ? this.getLatestCiReport(projectId, epicId) : null;
    const metrics = computeGateMetrics(epic.prdBlocks, workItems, epic.testCases, latestCi);
    const status = String(payload.status || "testing");
    const forceOverride = Boolean(payload.forceOverride);
    const overrideReason = String(payload.overrideReason || "").trim();
    if (status === "released" && metrics.openBlockerBugs > 0) {
      if (!forceOverride || !overrideReason) {
        throw httpErr(422, `发布门禁拦截：当前存在 ${metrics.openBlockerBugs} 个未关闭阻断级（blocker/critical）缺陷，无法直接放行；如需特批发布请勾选强制放行并填写特批原因`);
      }
      if (!actor?.canAdmin) {
        throw httpErr(403, "仅空间管理员可强制越过发布门禁放行版本");
      }
    }
    const id = newId("rel");
    const now = nowIso();
    const versionTag = payload.version || "v1.0.0";
    const notesParts = [String(payload.notes || "").trim()].filter(Boolean);
    if (payload.autoChangelog && typeof this.generateEpicChangelog === "function") {
      notesParts.push(this.generateEpicChangelog(projectId, epicId, versionTag));
    }
    if (forceOverride && overrideReason) {
      notesParts.push(`[门禁特批放行 · ${actor?.actorName || "管理员"}] ${overrideReason}`);
    }
    const finalNotes = notesParts.join(`

`);
    let deployStatus = "";
    let deployResponse = "";
    if (status === "released" && payload.triggerDeploy && ws.project.deployWebhookUrl && typeof this.dispatchDeployWebhook === "function") {
      const deployRes = await this.dispatchDeployWebhook(actor, projectId, {
        releaseId: id,
        epicId,
        version: versionTag,
        title: payload.title || "发布单",
        notes: finalNotes,
        gateMetrics: metrics
      });
      deployStatus = deployRes.status;
      deployResponse = deployRes.detail;
    }
    this.db.prepare("INSERT INTO releases (id, project_id, epic_id, version_tag, title, status, notes, gate_metrics_json, deploy_status, deploy_response, created_at) VALUES (?,?,?,?,?,?,?,?,?,?,?)").run(id, projectId, epicId, versionTag, payload.title || "提测单", status, finalNotes, JSON.stringify(metrics), deployStatus, deployResponse, now);
    const rel = {
      id,
      version: versionTag,
      title: payload.title || "提测单",
      status,
      notes: finalNotes,
      gateMetrics: metrics,
      deployStatus,
      deployResponse,
      createdAt: now
    };
    this.createNotification({
      workspaceId: actor?.workspaceId,
      projectId,
      recipientId: "all",
      title: `版本发布单 ${rel.version} (${rel.status})`,
      body: `${rel.title}${forceOverride ? ` · 特批放行：${overrideReason}` : ""}${deployStatus ? ` · 部署钩子: ${deployStatus}` : ""}`,
      entityType: "release",
      entityId: id
    });
    this.emitChange(actor, projectId, epicId, "release", id, "create", `创建版本发布单 ${rel.version}`);
    return rel;
  }
  listComments(projectId, entityType, entityId) {
    let sql = "SELECT * FROM entity_comments WHERE project_id = ?";
    const args = [projectId];
    if (entityType) {
      sql += " AND entity_type = ?";
      args.push(entityType);
    }
    if (entityId) {
      sql += " AND entity_id = ?";
      args.push(entityId);
    }
    sql += " ORDER BY created_at ASC";
    return this.db.prepare(sql).all(...args).map((r) => ({
      id: r.id,
      projectId: r.project_id,
      entityType: r.entity_type,
      entityId: r.entity_id,
      authorId: r.author_id,
      authorName: r.author_name,
      authorType: r.author_type,
      body: r.body,
      createdAt: r.created_at,
      updatedAt: r.updated_at
    }));
  }
  createComment(actor, projectId, { entityType, entityId, body }) {
    const id = newId("cmt");
    const now = nowIso();
    const cleanBody = String(body || "").trim();
    this.db.prepare("INSERT INTO entity_comments (id, project_id, entity_type, entity_id, author_id, author_name, author_type, body, created_at, updated_at) VALUES (?,?,?,?,?,?,?,?,?,?)").run(id, projectId, entityType, entityId, actor?.actorId || "local-dev", actor?.actorName || "本地开发者", actor?.actorType || "human", cleanBody, now, now);
    const saved = {
      id,
      projectId,
      entityType,
      entityId,
      authorId: actor?.actorId || "local-dev",
      authorName: actor?.actorName || "本地开发者",
      authorType: actor?.actorType || "human",
      body: cleanBody,
      createdAt: now,
      updatedAt: now
    };
    const recipients = new Set;
    for (const m of cleanBody.matchAll(/@([A-Za-z0-9_.-]{2,48})/g)) {
      if (m[1] && m[1] !== actor?.handle && m[1] !== actor?.actorId) {
        recipients.add(m[1]);
      }
    }
    if (entityType === "work_item") {
      const wi = this.db.prepare("SELECT assignee, title FROM work_items WHERE project_id = ? AND id = ?").get(projectId, entityId);
      if (wi?.assignee && wi.assignee !== "待认领" && wi.assignee !== actor?.actorName && wi.assignee !== actor?.handle) {
        recipients.add(wi.assignee);
      }
    }
    if (recipients.size === 0) {
      recipients.add("all");
    }
    for (const rcpt of recipients) {
      this.createNotification({
        workspaceId: actor?.workspaceId,
        projectId,
        recipientId: rcpt,
        title: `${saved.authorName} 评论了 ${entityType}:${entityId}`,
        body: cleanBody.slice(0, 140),
        entityType,
        entityId
      });
    }
    this.emitChange(actor, projectId, null, "comment", id, "create", `发表评论`);
    return saved;
  }
  listActivity(projectId, limit = 50, actorType) {
    let sql = "SELECT * FROM activity_events WHERE project_id = ?";
    const args = [projectId];
    if (actorType) {
      sql += " AND actor_type = ?";
      args.push(actorType);
    }
    sql += " ORDER BY created_at DESC LIMIT ?";
    args.push(Math.min(200, Math.max(1, Number(limit) || 50)));
    return this.db.prepare(sql).all(...args).map((r) => ({
      id: r.id,
      workspaceId: r.workspace_id,
      projectId: r.project_id,
      entityType: r.entity_type,
      entityId: r.entity_id,
      action: r.action,
      summary: r.summary,
      actorType: r.actor_type,
      actorId: r.actor_id,
      actorName: r.actor_name,
      agentRunId: r.agent_run_id || null,
      diffBeforeJson: r.diff_before_json || null,
      diffAfterJson: r.diff_after_json || null,
      createdAt: r.created_at
    }));
  }
  undoAgentRun(actor, projectId, runId) {
    const events = this.db.prepare("SELECT * FROM activity_events WHERE project_id = ? AND agent_run_id = ? ORDER BY created_at DESC, rowid DESC").all(projectId, runId);
    let reverted = 0;
    const now = nowIso();
    for (const ev of events) {
      const before = safeJsonParse(ev.diff_before_json, null);
      const after = safeJsonParse(ev.diff_after_json, null);
      const et = ev.entity_type;
      if (et === "work_item") {
        if (before) {
          this.upsertWorkItem(actor, projectId, before, { silent: true });
        } else {
          this.db.prepare("UPDATE work_items SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, ev.entity_id);
          this.deleteSearchIndex("work_item", ev.entity_id, projectId);
          if (after?.cycleId)
            this.recordCycleSnapshot(projectId, after.cycleId);
        }
        reverted++;
      } else if (et === "prd_block") {
        const eid = before?.epicId || after?.epicId;
        if (before && eid) {
          this.upsertPrdBlock(actor, projectId, eid, before, { silent: true });
          reverted++;
        } else if (!before) {
          this.db.prepare("UPDATE prd_blocks SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, ev.entity_id);
          this.deleteSearchIndex("prd_block", ev.entity_id, projectId);
          reverted++;
        }
      } else if (et === "screen") {
        const eid = before?.epicId || after?.epicId;
        if (before && eid) {
          this.upsertScreen(actor, projectId, eid, before, "撤销 Agent 变更", { silent: true });
          reverted++;
        } else if (!before) {
          this.db.prepare("UPDATE screens SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, ev.entity_id);
          this.deleteSearchIndex("screen", ev.entity_id, projectId);
          reverted++;
        }
      } else if (et === "cycle") {
        if (before)
          this.upsertCycle(actor, projectId, before, { silent: true });
        else
          this.db.prepare("UPDATE cycles SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, ev.entity_id);
        reverted++;
      } else if (et === "module") {
        if (before)
          this.upsertModule(actor, projectId, before, { silent: true });
        else
          this.db.prepare("UPDATE modules SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, ev.entity_id);
        reverted++;
      } else if (et === "intake") {
        if (before)
          this.upsertIntake(actor, projectId, before, { silent: true });
        else
          this.db.prepare("UPDATE intake_items SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, ev.entity_id);
        reverted++;
      } else if (et === "test_case") {
        if (before)
          this.upsertTestCase(actor, projectId, before, { silent: true });
        else {
          this.db.prepare("UPDATE test_cases SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, ev.entity_id);
          this.deleteSearchIndex("test_case", ev.entity_id, projectId);
        }
        reverted++;
      } else if (et === "api_request") {
        if (before && typeof this.upsertApiRequest === "function") {
          this.upsertApiRequest(actor, projectId, before, { silent: true });
        } else {
          this.db.prepare("UPDATE api_requests SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, ev.entity_id);
        }
        reverted++;
      } else if (et === "pin") {
        const eid = before?.epicId || after?.epicId;
        if (before && eid)
          this.upsertPin(actor, projectId, eid, before, { silent: true });
        else
          this.db.prepare("DELETE FROM annotation_pins WHERE project_id = ? AND id = ?").run(projectId, ev.entity_id);
        reverted++;
      } else if (et === "edge") {
        const eid = before?.epicId || after?.epicId;
        if (before && eid)
          this.upsertEdge(actor, projectId, eid, before, { silent: true });
        else
          this.db.prepare("DELETE FROM flow_edges WHERE project_id = ? AND id = ?").run(projectId, ev.entity_id);
        reverted++;
      }
    }
    this.emitChange(actor, projectId, null, "project", projectId, "undo", `撤销 Agent Run ${runId}（回滚 ${reverted} 项）`);
    return reverted;
  }
  listTrash(projectId) {
    const items = [];
    const tables = [
      ["work_item", "SELECT id, title, deleted_at FROM work_items WHERE project_id = ? AND deleted_at IS NOT NULL"],
      ["prd_block", "SELECT id, title, deleted_at FROM prd_blocks WHERE project_id = ? AND deleted_at IS NOT NULL"],
      ["screen", "SELECT id, title, deleted_at FROM screens WHERE project_id = ? AND deleted_at IS NOT NULL"],
      ["test_case", "SELECT id, title, deleted_at FROM test_cases WHERE project_id = ? AND deleted_at IS NOT NULL"],
      ["module", "SELECT id, name AS title, deleted_at FROM modules WHERE project_id = ? AND deleted_at IS NOT NULL"],
      ["cycle", "SELECT id, name AS title, deleted_at FROM cycles WHERE project_id = ? AND deleted_at IS NOT NULL"],
      ["api_request", "SELECT id, name AS title, deleted_at FROM api_requests WHERE project_id = ? AND deleted_at IS NOT NULL"],
      ["test_scenario", "SELECT id, name AS title, deleted_at FROM test_scenarios WHERE project_id = ? AND deleted_at IS NOT NULL"]
    ];
    for (const [entityType, sql] of tables) {
      for (const r of this.db.prepare(sql).all(projectId)) {
        items.push({ entityType, entityId: r.id, projectId, title: r.title, deletedAt: r.deleted_at });
      }
    }
    return items.sort((a, b) => String(b.deletedAt).localeCompare(String(a.deletedAt)));
  }
  restoreTrash(actor, projectId, entityType, entityId) {
    const map = {
      work_item: "work_items",
      prd_block: "prd_blocks",
      screen: "screens",
      test_case: "test_cases",
      module: "modules",
      cycle: "cycles",
      api_request: "api_requests",
      api_collection: "api_collections",
      test_suite: "test_suites",
      test_plan: "test_plans",
      test_scenario: "test_scenarios"
    };
    const tbl = map[entityType];
    if (!tbl)
      throw httpErr(400, `Unsupported trash entityType: ${entityType}`);
    this.db.prepare(`UPDATE ${tbl} SET deleted_at = NULL, updated_at = ? WHERE project_id = ? AND id = ?`).run(nowIso(), projectId, entityId);
    if (entityType === "work_item") {
      const r = this.db.prepare("SELECT * FROM work_items WHERE project_id = ? AND id = ?").get(projectId, entityId);
      if (r) {
        this.upsertSearchIndex("work_item", entityId, projectId, r.title, `${r.description || ""} ${r.repro_steps || ""}`);
        if (r.cycle_id)
          this.recordCycleSnapshot(projectId, r.cycle_id);
      }
    } else if (entityType === "prd_block") {
      const r = this.db.prepare("SELECT * FROM prd_blocks WHERE project_id = ? AND id = ?").get(projectId, entityId);
      if (r)
        this.upsertSearchIndex("prd_block", entityId, projectId, r.title, r.content || "");
    } else if (entityType === "screen") {
      const r = this.db.prepare("SELECT * FROM screens WHERE project_id = ? AND id = ?").get(projectId, entityId);
      if (r)
        this.upsertSearchIndex("screen", entityId, projectId, r.title, `${r.route || ""} ${r.summary || ""}`);
    } else if (entityType === "test_case") {
      const r = this.db.prepare("SELECT * FROM test_cases WHERE project_id = ? AND id = ?").get(projectId, entityId);
      if (r)
        this.upsertSearchIndex("test_case", entityId, projectId, r.title, `${r.precondition || ""} ${r.expected || ""}`);
    }
    this.emitChange(actor, projectId, null, entityType, entityId, "restore", `从回收站恢复 ${entityType}:${entityId}`);
  }
  search(q, projectId, limit = 30, workspaceId = null) {
    const clean = String(q || "").trim();
    if (!clean)
      return [];
    const cap = Math.min(100, Math.max(1, Number(limit) || 30));
    const ws = workspaceId || this.defaultWorkspaceId();
    const hits = [];
    const seen = new Set;
    const pushRows = (rows) => {
      for (const r of rows) {
        const key = `${r.project_id}:${r.entity_type}:${r.entity_id}`;
        if (seen.has(key))
          continue;
        seen.add(key);
        hits.push({
          entityType: r.entity_type,
          entityId: r.entity_id,
          projectId: r.project_id,
          title: r.title,
          snippet: r.snippet || "",
          updatedAt: r.updated_at
        });
        if (hits.length >= cap)
          break;
      }
    };
    const hasCjk = /[\u4e00-\u9fff]/.test(clean);
    if (!hasCjk) {
      try {
        const ftsQ = clean.replace(/["'*()]/g, " ").trim();
        if (ftsQ) {
          const sql = projectId ? `SELECT s.entity_type, s.entity_id, s.project_id, s.title, substr(s.body,1,160) AS snippet, s.updated_at
               FROM search_index s
               JOIN projects p ON p.id = s.project_id
               WHERE p.workspace_id = ? AND p.deleted_at IS NULL AND s.project_id = ? AND search_index MATCH ?
               LIMIT ?` : `SELECT s.entity_type, s.entity_id, s.project_id, s.title, substr(s.body,1,160) AS snippet, s.updated_at
               FROM search_index s
               JOIN projects p ON p.id = s.project_id
               WHERE p.workspace_id = ? AND p.deleted_at IS NULL AND search_index MATCH ?
               LIMIT ?`;
          const rows = projectId ? this.db.prepare(sql).all(ws, projectId, `"${ftsQ}"`, cap) : this.db.prepare(sql).all(ws, `"${ftsQ}"`, cap);
          pushRows(rows);
        }
      } catch {}
    }
    if (hits.length < cap) {
      const like = `%${clean}%`;
      const sql = projectId ? `SELECT s.entity_type, s.entity_id, s.project_id, s.title, substr(s.body,1,160) AS snippet, s.updated_at
           FROM search_index s
           JOIN projects p ON p.id = s.project_id
           WHERE p.workspace_id = ? AND p.deleted_at IS NULL AND s.project_id = ? AND (s.title LIKE ? OR s.body LIKE ?)
           LIMIT ?` : `SELECT s.entity_type, s.entity_id, s.project_id, s.title, substr(s.body,1,160) AS snippet, s.updated_at
           FROM search_index s
           JOIN projects p ON p.id = s.project_id
           WHERE p.workspace_id = ? AND p.deleted_at IS NULL AND (s.title LIKE ? OR s.body LIKE ?)
           LIMIT ?`;
      const rows = projectId ? this.db.prepare(sql).all(ws, projectId, like, like, cap) : this.db.prepare(sql).all(ws, like, like, cap);
      pushRows(rows);
    }
    return hits;
  }
  myWork(actor, { scope = "auto" } = {}) {
    const ws = actor?.workspaceId || this.defaultWorkspaceId();
    const allOpen = this.db.prepare(`SELECT w.* FROM work_items w
         JOIN projects p ON p.id = w.project_id
         WHERE p.workspace_id = ? AND p.deleted_at IS NULL AND w.deleted_at IS NULL
           AND w.status NOT IN ('done','closed')
         ORDER BY w.updated_at DESC LIMIT 80`).all(ws).map((r) => this._rowToWorkItem(r));
    const actorAliases = new Set([actor?.actorId, actor?.handle, actor?.actorName].filter(Boolean).map((s) => String(s).trim().toLowerCase()));
    const assignedWorkItems = allOpen.filter((w) => actorAliases.has(String(w.assignee || "").trim().toLowerCase()));
    const effectiveScope = scope === "mine" || scope === "all" ? scope : actor?.ssoAuthenticated ? "mine" : "all";
    const openWorkItems = effectiveScope === "mine" ? assignedWorkItems : allOpen.slice(0, 40);
    const pendingPrds = this.db.prepare(`SELECT b.* FROM prd_blocks b
         JOIN projects p ON p.id = b.project_id
         WHERE p.workspace_id = ? AND p.deleted_at IS NULL AND b.deleted_at IS NULL
           AND b.status IN ('draft','in_review','stale')
         ORDER BY b.updated_at DESC LIMIT 30`).all(ws).map((r) => this._rowToPrdBlock(r));
    const recentAgentActivity = this.db.prepare(`SELECT * FROM activity_events
         WHERE workspace_id = ?
         ORDER BY created_at DESC LIMIT 25`).all(ws).map((r) => ({
      id: r.id,
      workspaceId: r.workspace_id,
      projectId: r.project_id,
      entityType: r.entity_type,
      entityId: r.entity_id,
      action: r.action,
      summary: r.summary,
      actorType: r.actor_type,
      actorId: r.actor_id,
      actorName: r.actor_name,
      agentRunId: r.agent_run_id || null,
      createdAt: r.created_at
    }));
    const notifications = this.listNotifications(actor);
    return {
      scope: effectiveScope,
      assignedCount: assignedWorkItems.length,
      totalOpenCount: allOpen.length,
      assignedWorkItems,
      openWorkItems,
      pendingPrds,
      recentAgentActivity,
      notifications
    };
  }
  _notificationRecipientKeys(actor) {
    const set = new Set(["all"]);
    for (const v of [actor?.actorId, actor?.handle, actor?.actorName]) {
      if (v && String(v).trim())
        set.add(String(v).trim());
    }
    return Array.from(set);
  }
  listNotifications(actor) {
    const ws = actor?.workspaceId || this.defaultWorkspaceId();
    const keys = this._notificationRecipientKeys(actor);
    const placeholders = keys.map(() => "?").join(",");
    return this.db.prepare(`SELECT * FROM notifications
         WHERE workspace_id = ? AND recipient_id IN (${placeholders})
         ORDER BY created_at DESC LIMIT 50`).all(ws, ...keys).map((r) => ({
      id: r.id,
      workspaceId: r.workspace_id,
      projectId: r.project_id || null,
      recipientId: r.recipient_id,
      title: r.title,
      body: r.body,
      entityType: r.entity_type || null,
      entityId: r.entity_id || null,
      readAt: r.read_at || null,
      createdAt: r.created_at
    }));
  }
  markNotificationsRead(actor, id) {
    const ws = actor?.workspaceId || this.defaultWorkspaceId();
    const keys = this._notificationRecipientKeys(actor);
    const placeholders = keys.map(() => "?").join(",");
    const now = nowIso();
    if (id) {
      this.db.prepare(`UPDATE notifications SET read_at = ? WHERE id = ? AND workspace_id = ? AND recipient_id IN (${placeholders})`).run(now, id, ws, ...keys);
    } else {
      this.db.prepare(`UPDATE notifications SET read_at = ? WHERE workspace_id = ? AND recipient_id IN (${placeholders}) AND read_at IS NULL`).run(now, ws, ...keys);
    }
  }
  generateTestCasesFromPrd(actor, projectId, epicId) {
    const ws = this.getWorkspace(projectId);
    const epic = ws.epics.find((e) => e.id === epicId);
    if (!epic)
      throw httpErr(404, `Epic not found: ${epicId}`);
    const derived = deriveTestCasesFromPrd(projectId, epicId, epic.prdBlocks, epic.testCases);
    const saved = derived.map((tc) => this.upsertTestCase(actor, projectId, tc, { silent: true }));
    if (saved.length > 0) {
      this.emitChange(actor, projectId, epicId, "test_case", epicId, "generate", `从 PRD 派生 ${saved.length} 条测试用例`);
    }
    return saved;
  }
  exportHandoffMarkdown(projectId, epicId) {
    const ws = this.getWorkspace(projectId);
    const eid = this.resolveEpicId(projectId, epicId);
    const epic = ws.epics.find((e) => e.id === eid);
    if (!epic)
      throw httpErr(404, `Epic not found: ${eid}`);
    return exportEpicHandoffMarkdown(ws.project, epic);
  }
}

// src/repo_ext.mjs
import { execFileSync } from "node:child_process";
import crypto3 from "node:crypto";
import dns from "node:dns/promises";
import fs2 from "node:fs";
import net from "node:net";
import path3 from "node:path";
import zlib from "node:zlib";
function parseIpv4(ip) {
  const parts = ip.split(".").map((n) => Number(n));
  if (parts.length !== 4 || parts.some((n) => !Number.isInteger(n) || n < 0 || n > 255))
    return null;
  return parts;
}
function classifyIp(rawIp) {
  let ip = String(rawIp || "").trim().toLowerCase();
  if (ip.startsWith("::ffff:")) {
    ip = ip.slice("::ffff:".length);
  }
  const v4 = parseIpv4(ip);
  if (v4) {
    const [a, b] = v4;
    if (a === 169 && b === 254)
      return "metadata";
    if (a === 100 && b === 100 && v4[2] === 100 && v4[3] === 200)
      return "metadata";
    if (a === 0 || a === 127)
      return "loopback";
    if (a === 10 || a === 172 && b >= 16 && b <= 31 || a === 192 && b === 168 || a === 100 && b >= 64 && b <= 127) {
      return "private";
    }
    return "public";
  }
  if (ip === "::1" || ip === "::")
    return "loopback";
  if (ip.startsWith("fe80:") || ip.startsWith("fe9") || ip.startsWith("fea") || ip.startsWith("feb"))
    return "metadata";
  if (ip.startsWith("fc") || ip.startsWith("fd"))
    return "private";
  return "public";
}
async function assertSafeOutboundUrl(urlObj, { allowPrivate = false } = {}) {
  if (urlObj.protocol !== "http:" && urlObj.protocol !== "https:") {
    throw httpErr(400, `不支持的请求协议: ${urlObj.protocol}`);
  }
  const host = urlObj.hostname.toLowerCase().replace(/^\[|\]$/g, "");
  if (!host)
    throw httpErr(400, "缺少目标主机名");
  if (host === "metadata.google.internal" || host === "metadata") {
    throw httpErr(403, "安全策略禁止访问云元数据地址");
  }
  if (!allowPrivate && (host === "localhost" || host.endsWith(".localhost") || host.endsWith(".local"))) {
    throw httpErr(403, "协作模式下禁止代理访问宿主机回环或内网地址（可改用内置 Mock 网关）");
  }
  let addresses = [];
  if (net.isIP(host)) {
    addresses = [host];
  } else {
    try {
      const resolved = await dns.lookup(host, { all: true });
      addresses = resolved.map((r) => r.address);
    } catch {
      throw httpErr(400, `无法解析目标主机: ${host}`);
    }
  }
  for (const addr of addresses) {
    const cls = classifyIp(addr);
    if (cls === "metadata") {
      throw httpErr(403, `安全策略禁止访问链路本地/云元数据地址 (${addr})`);
    }
    if (!allowPrivate && (cls === "loopback" || cls === "private")) {
      throw httpErr(403, `协作模式下禁止代理访问宿主机回环或私网地址 (${addr})`);
    }
  }
}
function attachRepoExtensions(repo, getLocalPort) {
  const db = repo.db;
  repo.listWorkspaces = () => db.prepare("SELECT * FROM workspaces ORDER BY created_at ASC").all().map((r) => ({
    id: r.id,
    name: r.name,
    slug: r.slug,
    mode: "local",
    createdAt: r.created_at,
    updatedAt: r.updated_at
  }));
  repo.createBackup = () => {
    const backupsRoot = path3.join(repo.dataDir, "backups");
    fs2.mkdirSync(backupsRoot, { recursive: true });
    const stamp = nowIso().replace(/[:.]/g, "-");
    const bundleDir = path3.join(backupsRoot, `studio-${stamp}`);
    fs2.mkdirSync(bundleDir, { recursive: true });
    const destDb = path3.join(bundleDir, "studio.db");
    const escapedPath = destDb.replace(/'/g, "''");
    db.exec(`VACUUM INTO '${escapedPath}'`);
    const blobsSrc = repo.blobs.root;
    const blobsDest = path3.join(bundleDir, "blobs");
    let blobCount = 0;
    if (fs2.existsSync(blobsSrc)) {
      fs2.cpSync(blobsSrc, blobsDest, { recursive: true });
      const countFiles = (dir) => {
        for (const entry of fs2.readdirSync(dir, { withFileTypes: true })) {
          const full = path3.join(dir, entry.name);
          if (entry.isDirectory())
            countFiles(full);
          else if (!entry.name.endsWith(".mime"))
            blobCount++;
        }
      };
      countFiles(blobsDest);
    }
    fs2.writeFileSync(path3.join(bundleDir, "manifest.json"), JSON.stringify({
      format: "astmora-studio-backup-v2",
      createdAt: nowIso(),
      dbFile: "studio.db",
      blobDir: "blobs",
      blobCount
    }, null, 2), "utf8");
    return bundleDir;
  };
  repo.listApiEnvironments = (projectId) => db.prepare("SELECT * FROM api_environments WHERE project_id = ? ORDER BY is_default DESC, created_at ASC").all(projectId).map((r) => ({
    id: r.id,
    projectId: r.project_id,
    name: r.name,
    baseUrl: r.base_url || "",
    variables: safeJsonParse(r.variables_json, {}),
    isDefault: Boolean(r.is_default),
    createdAt: r.created_at,
    updatedAt: r.updated_at
  }));
  repo.upsertApiEnvironment = (actor, projectId, env) => {
    const now = nowIso();
    const id = env.id ? String(env.id).trim() : newId("env");
    const existing = db.prepare("SELECT created_at FROM api_environments WHERE id = ?").get(id);
    if (env.isDefault) {
      db.prepare("UPDATE api_environments SET is_default = 0 WHERE project_id = ?").run(projectId);
    }
    db.prepare(`INSERT INTO api_environments (id, project_id, name, base_url, variables_json, is_default, created_at, updated_at)
       VALUES (?,?,?,?,?,?,?,?)
       ON CONFLICT(id) DO UPDATE SET name=excluded.name, base_url=excluded.base_url, variables_json=excluded.variables_json, is_default=excluded.is_default, updated_at=excluded.updated_at`).run(id, projectId, env.name || "默认环境", env.baseUrl || "", JSON.stringify(env.variables || {}), env.isDefault ? 1 : 0, existing?.created_at || now, now);
    const saved = repo.listApiEnvironments(projectId).find((e) => e.id === id);
    repo.emitChange(actor, projectId, null, "api_environment", id, "upsert", `保存环境「${saved.name}」`);
    return saved;
  };
  repo.deleteApiEnvironment = (actor, projectId, eid) => {
    db.prepare("DELETE FROM api_environments WHERE project_id = ? AND id = ?").run(projectId, eid);
    repo.emitChange(actor, projectId, null, "api_environment", eid, "delete", `删除环境 ${eid}`);
  };
  repo.listApiCollections = (projectId) => db.prepare("SELECT * FROM api_collections WHERE project_id = ? AND deleted_at IS NULL ORDER BY sort_order ASC, created_at ASC").all(projectId).map((r) => ({
    id: r.id,
    projectId: r.project_id,
    parentId: r.parent_id || null,
    name: r.name,
    description: r.description || "",
    sortOrder: Number(r.sort_order || 0),
    deletedAt: r.deleted_at || null,
    createdAt: r.created_at,
    updatedAt: r.updated_at
  }));
  repo.upsertApiCollection = (actor, projectId, coll) => {
    const now = nowIso();
    const id = coll.id ? String(coll.id).trim() : newId("coll");
    const existing = db.prepare("SELECT created_at FROM api_collections WHERE id = ?").get(id);
    db.prepare(`INSERT INTO api_collections (id, project_id, parent_id, name, description, sort_order, deleted_at, created_at, updated_at)
       VALUES (?,?,?,?,?,?,NULL,?,?)
       ON CONFLICT(id) DO UPDATE SET parent_id=excluded.parent_id, name=excluded.name, description=excluded.description, sort_order=excluded.sort_order, deleted_at=NULL, updated_at=excluded.updated_at`).run(id, projectId, coll.parentId || null, coll.name || "未命名目录", coll.description || "", Number(coll.sortOrder || 0), existing?.created_at || now, now);
    const saved = repo.listApiCollections(projectId).find((c) => c.id === id);
    repo.emitChange(actor, projectId, null, "api_collection", id, "upsert", `接口目录「${saved.name}」`);
    return saved;
  };
  repo.deleteApiCollection = (actor, projectId, cid) => {
    const now = nowIso();
    db.prepare("UPDATE api_collections SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, cid);
    repo.emitChange(actor, projectId, null, "api_collection", cid, "delete", `删除接口目录 ${cid}`);
  };
  const rowToApiReq = (r) => ({
    id: r.id,
    projectId: r.project_id,
    collectionId: r.collection_id || null,
    name: r.name,
    method: r.method || "GET",
    url: r.url || "",
    status: r.status || "developing",
    headers: safeJsonParse(r.headers_json, []),
    queryParams: safeJsonParse(r.query_params_json, []),
    bodyType: r.body_type || "none",
    bodyContent: r.body_content || "",
    assertions: safeJsonParse(r.assertions_json, []),
    extractors: safeJsonParse(r.extractors_json, []),
    mockEnabled: Boolean(r.mock_enabled),
    mockStatus: Number(r.mock_status || 200),
    mockBody: r.mock_body || "{}",
    description: r.description || "",
    linkedBlockId: r.linked_block_id || null,
    deletedAt: r.deleted_at || null,
    createdAt: r.created_at,
    updatedAt: r.updated_at
  });
  repo.listApiRequests = (projectId) => db.prepare("SELECT * FROM api_requests WHERE project_id = ? AND deleted_at IS NULL ORDER BY created_at ASC").all(projectId).map(rowToApiReq);
  repo.upsertApiRequest = (actor, projectId, req, opts = {}) => {
    const now = nowIso();
    const id = req.id ? String(req.id).trim() : newId("api");
    const existing = db.prepare("SELECT * FROM api_requests WHERE project_id = ? AND id = ?").get(projectId, id);
    const before = existing ? rowToApiReq(existing) : null;
    const method = String(req.method || "GET").trim().toUpperCase() || "GET";
    db.prepare(`INSERT INTO api_requests (
         id, project_id, collection_id, name, method, url, status,
         headers_json, query_params_json, body_type, body_content,
         assertions_json, extractors_json, mock_enabled, mock_status, mock_body,
         description, linked_block_id, deleted_at, created_at, updated_at
       ) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,NULL,?,?)
       ON CONFLICT(id) DO UPDATE SET
         collection_id=excluded.collection_id, name=excluded.name, method=excluded.method,
         url=excluded.url, status=excluded.status, headers_json=excluded.headers_json,
         query_params_json=excluded.query_params_json, body_type=excluded.body_type,
         body_content=excluded.body_content, assertions_json=excluded.assertions_json,
         extractors_json=excluded.extractors_json, mock_enabled=excluded.mock_enabled,
         mock_status=excluded.mock_status, mock_body=excluded.mock_body,
         description=excluded.description, linked_block_id=excluded.linked_block_id,
         deleted_at=NULL, updated_at=excluded.updated_at`).run(id, projectId, req.collectionId || null, req.name || `${method} ${req.url || "/"}`, method, req.url || "", req.status || "developing", JSON.stringify(req.headers || []), JSON.stringify(req.queryParams || []), req.bodyType || "none", req.bodyContent || "", JSON.stringify(req.assertions || []), JSON.stringify(req.extractors || []), req.mockEnabled ? 1 : 0, Number(req.mockStatus || 200), req.mockBody || "{}", req.description || "", req.linkedBlockId || null, existing?.created_at || now, now);
    const saved = rowToApiReq(db.prepare("SELECT * FROM api_requests WHERE id = ?").get(id));
    if (!opts.silent) {
      repo.emitChange(actor, projectId, null, "api_request", id, existing ? "update" : "create", `${saved.method} ${saved.url}`, before, saved);
    }
    return saved;
  };
  repo.deleteApiRequest = (actor, projectId, rid) => {
    const now = nowIso();
    db.prepare("UPDATE api_requests SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, rid);
    db.prepare("DELETE FROM test_case_api_links WHERE project_id = ? AND api_request_id = ?").run(projectId, rid);
    repo.emitChange(actor, projectId, null, "api_request", rid, "delete", `删除接口 ${rid}`);
  };
  repo.matchMockRequest = (projectId, method, reqPath) => {
    const clean = `/${String(reqPath || "").replace(/^\/+/, "").split("?")[0]}`;
    const m = String(method || "GET").toUpperCase();
    const reqs = repo.listApiRequests(projectId).filter((r) => r.mockEnabled);
    let bestMatch = null;
    for (const r of reqs) {
      if (r.method.toUpperCase() !== m && r.method.toUpperCase() !== "ANY")
        continue;
      let p = String(r.url || "").replace(/^\{\{baseUrl\}\}/, "").replace(/^https?:\/\/[^/]+/, "").replace(new RegExp(`^/?api/mock/${projectId}`), "");
      p = `/${p.replace(/^\/+/, "").split("?")[0]}`;
      const matched = matchParameterizedPath(p, clean);
      if (!matched)
        continue;
      if (!bestMatch || matched.exact && !bestMatch.exact) {
        bestMatch = { req: r, params: matched.params, exact: matched.exact };
        if (matched.exact)
          break;
      }
    }
    if (!bestMatch)
      return null;
    const templateVars = {};
    for (const [k, v] of Object.entries(bestMatch.params)) {
      templateVars[k] = v;
      templateVars[`params.${k}`] = v;
    }
    const body = substituteVars(bestMatch.req.mockBody || "{}", templateVars);
    return {
      status: bestMatch.req.mockStatus || 200,
      body,
      params: bestMatch.params
    };
  };
  repo.listApiHistory = (projectId, limit = 30) => {
    const cap = Math.max(1, Math.min(100, Number(limit) || 30));
    return db.prepare("SELECT * FROM api_request_history WHERE project_id = ? ORDER BY created_at DESC LIMIT ?").all(projectId, cap).map((r) => ({
      id: r.id,
      projectId: r.project_id,
      apiRequestId: r.api_request_id || null,
      name: r.name || "",
      method: r.method || "GET",
      url: r.url || "",
      statusCode: Number(r.status_code || 0),
      durationMs: Number(r.duration_ms || 0),
      passed: Boolean(r.passed),
      request: safeJsonParse(r.request_json, {}),
      response: safeJsonParse(r.response_json, {}),
      executedBy: r.executed_by || "",
      createdAt: r.created_at
    }));
  };
  repo.clearApiHistory = (actor, projectId) => {
    db.prepare("DELETE FROM api_request_history WHERE project_id = ?").run(projectId);
    repo.emitChange(actor, projectId, null, "api_request", projectId, "clear_history", "清空接口调试历史");
  };
  const recordApiHistory = (actor, projectId, apiReq, result, extraMeta) => {
    if (extraMeta?.fromAutomation || extraMeta?.skipHistory)
      return;
    try {
      const id = newId("ahist");
      const now = nowIso();
      db.prepare(`INSERT INTO api_request_history
         (id, project_id, api_request_id, name, method, url, status_code, duration_ms, passed, request_json, response_json, executed_by, created_at)
         VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?)`).run(id, projectId, apiReq.id || null, result.stepName || apiReq.name || "", result.method || "GET", result.resolvedUrl || apiReq.url || "", Number(result.statusCode || 0), Number(result.durationMs || 0), result.passed ? 1 : 0, JSON.stringify({
        id: apiReq.id || null,
        name: apiReq.name || "",
        method: apiReq.method || "GET",
        url: apiReq.url || "",
        headers: apiReq.headers || [],
        queryParams: apiReq.queryParams || [],
        bodyType: apiReq.bodyType || "none",
        bodyContent: String(apiReq.bodyContent || "").slice(0, 8192)
      }), JSON.stringify({
        ...result,
        responseBody: String(result.responseBody || "").slice(0, 16384)
      }), actor?.actorName || "本地开发者", now);
      db.prepare(`DELETE FROM api_request_history
         WHERE project_id = ? AND id NOT IN (
           SELECT id FROM api_request_history WHERE project_id = ? ORDER BY created_at DESC LIMIT 50
         )`).run(projectId, projectId);
    } catch {}
  };
  repo.executeApiRequest = async (actor, projectId, apiReq, environmentId, runtimeVars = {}, extraMeta = {}) => {
    const envs = repo.listApiEnvironments(projectId);
    const env = envs.find((e) => e.id === environmentId) || envs.find((e) => e.isDefault) || null;
    const localPort = getLocalPort();
    const localBase = `http://127.0.0.1:${localPort}`;
    const vars = {
      projectId,
      baseUrl: env?.baseUrl || localBase,
      ...env?.variables || {},
      ...runtimeVars
    };
    let rawUrl = substituteVars(apiReq.url || "", vars).trim();
    if (!rawUrl)
      rawUrl = "/api/health";
    if (rawUrl.startsWith("/")) {
      const prefix = (vars.baseUrl || localBase).replace(/\/+$/, "");
      rawUrl = `${prefix}${rawUrl}`;
    } else if (!/^https?:\/\//i.test(rawUrl)) {
      const prefix = (vars.baseUrl || localBase).replace(/\/+$/, "");
      rawUrl = `${prefix}/${rawUrl}`;
    }
    let u;
    try {
      u = new URL(rawUrl);
    } catch {
      throw httpErr(400, `无效的目标 URL: ${rawUrl}`);
    }
    for (const qp of apiReq.queryParams || []) {
      if (qp.enabled === false || !qp.key)
        continue;
      u.searchParams.set(substituteVars(qp.key, vars), substituteVars(qp.value || "", vars));
    }
    const method = String(apiReq.method || "GET").toUpperCase();
    const started = Date.now();
    const mockPrefix = `/api/mock/${projectId}/`;
    const isLocalStudioHost = (u.hostname === "127.0.0.1" || u.hostname === "localhost") && Number(u.port || (u.protocol === "https:" ? 443 : 80)) === Number(localPort);
    if (isLocalStudioHost && u.pathname.startsWith(mockPrefix)) {
      const rest = u.pathname.slice(mockPrefix.length);
      const matched = repo.matchMockRequest(projectId, method, rest);
      const durationMs = Date.now() - started;
      if (!matched) {
        return {
          stepName: extraMeta.stepName || apiReq.name || `${method} ${u.pathname}`,
          apiRequestId: apiReq.id || null,
          testCaseId: extraMeta.testCaseId || null,
          method,
          resolvedUrl: u.toString(),
          statusCode: 404,
          durationMs,
          responseSize: 0,
          responseHeaders: { "x-studio-mock": "miss" },
          responseBody: JSON.stringify({ error: `Mock 未命中或未开启: ${method} /${rest}` }),
          assertions: evaluateAssertions(apiReq.assertions, { statusCode: 404, durationMs, bodyText: "", bodyJson: null }),
          extractedVars: {},
          passed: false,
          error: null
        };
      }
      let bodyJson = null;
      try {
        bodyJson = JSON.parse(matched.body);
      } catch {
        bodyJson = null;
      }
      const responseHeaders = {
        "content-type": bodyJson !== null ? "application/json; charset=utf-8" : "text/plain; charset=utf-8",
        "x-studio-mock": "hit"
      };
      const extractedVars = {};
      for (const ext of apiReq.extractors || []) {
        if (ext.enabled === false || !ext.varName)
          continue;
        if (ext.source === "header") {
          const val = responseHeaders[String(ext.expression || "").toLowerCase()];
          if (val !== undefined)
            extractedVars[ext.varName] = String(val);
        } else {
          const jp = evalJsonPath(bodyJson, ext.expression);
          if (jp.found && jp.value !== undefined) {
            extractedVars[ext.varName] = typeof jp.value === "object" ? JSON.stringify(jp.value) : String(jp.value);
          }
        }
      }
      const assertions = evaluateAssertions(apiReq.assertions, {
        statusCode: matched.status,
        durationMs,
        bodyText: matched.body,
        bodyJson
      });
      const passed = assertions.length > 0 ? assertions.every((a) => a.passed) : matched.status >= 200 && matched.status < 400;
      const mockResult = {
        stepName: extraMeta.stepName || apiReq.name || `${method} ${u.pathname}`,
        apiRequestId: apiReq.id || null,
        testCaseId: extraMeta.testCaseId || null,
        method,
        resolvedUrl: u.toString(),
        statusCode: matched.status,
        durationMs,
        responseSize: Buffer.byteLength(matched.body, "utf8"),
        responseHeaders,
        responseBody: matched.body.slice(0, 64 * 1024),
        assertions,
        extractedVars,
        passed,
        error: null
      };
      recordApiHistory(actor, projectId, apiReq, mockResult, extraMeta);
      return mockResult;
    }
    const allowPrivate = process.env.ASTMORA_STUDIO_ALLOW_LOCAL_FETCH === "1" || !actor?.ssoAuthenticated && process.env.ASTMORA_STUDIO_BLOCK_LOCAL_FETCH !== "1";
    await assertSafeOutboundUrl(u, { allowPrivate });
    const headers = {};
    for (const h of apiReq.headers || []) {
      if (h.enabled === false || !h.key)
        continue;
      headers[substituteVars(h.key, vars)] = substituteVars(h.value || "", vars);
    }
    let body;
    if (!["GET", "HEAD"].includes(method) && apiReq.bodyType && apiReq.bodyType !== "none") {
      body = substituteVars(apiReq.bodyContent || "", vars);
      if (apiReq.bodyType === "json" && !Object.keys(headers).some((k) => k.toLowerCase() === "content-type")) {
        headers["Content-Type"] = "application/json";
      } else if (apiReq.bodyType === "form-urlencoded" && !Object.keys(headers).some((k) => k.toLowerCase() === "content-type")) {
        headers["Content-Type"] = "application/x-www-form-urlencoded";
      }
    }
    try {
      const resp = await fetch(u.toString(), {
        method,
        headers,
        body,
        redirect: "manual",
        signal: AbortSignal.timeout(20000)
      });
      const bodyText = await resp.text();
      const durationMs = Date.now() - started;
      const responseHeaders = {};
      resp.headers.forEach((v, k) => {
        responseHeaders[k] = v;
      });
      let bodyJson = null;
      try {
        bodyJson = JSON.parse(bodyText);
      } catch {
        bodyJson = null;
      }
      const extractedVars = {};
      for (const ext of apiReq.extractors || []) {
        if (ext.enabled === false || !ext.varName)
          continue;
        if (ext.source === "header") {
          const val = responseHeaders[String(ext.expression || "").toLowerCase()];
          if (val !== undefined)
            extractedVars[ext.varName] = String(val);
        } else {
          const jp = evalJsonPath(bodyJson, ext.expression);
          if (jp.found && jp.value !== undefined) {
            extractedVars[ext.varName] = typeof jp.value === "object" ? JSON.stringify(jp.value) : String(jp.value);
          }
        }
      }
      const assertions = evaluateAssertions(apiReq.assertions, {
        statusCode: resp.status,
        durationMs,
        bodyText,
        bodyJson
      });
      const passed = assertions.length > 0 ? assertions.every((a) => a.passed) : resp.status >= 200 && resp.status < 400;
      const okResult = {
        stepName: extraMeta.stepName || apiReq.name || `${method} ${u.pathname}`,
        apiRequestId: apiReq.id || null,
        testCaseId: extraMeta.testCaseId || null,
        method,
        resolvedUrl: u.toString(),
        statusCode: resp.status,
        durationMs,
        responseSize: Buffer.byteLength(bodyText, "utf8"),
        responseHeaders,
        responseBody: bodyText.slice(0, 64 * 1024),
        assertions,
        extractedVars,
        passed,
        error: null
      };
      recordApiHistory(actor, projectId, apiReq, okResult, extraMeta);
      return okResult;
    } catch (e) {
      const errResult = {
        stepName: extraMeta.stepName || apiReq.name || `${method} ${u.pathname}`,
        apiRequestId: apiReq.id || null,
        testCaseId: extraMeta.testCaseId || null,
        method,
        resolvedUrl: u.toString(),
        statusCode: 0,
        durationMs: Date.now() - started,
        responseSize: 0,
        responseHeaders: {},
        responseBody: "",
        assertions: [],
        extractedVars: {},
        passed: false,
        error: String(e?.message || e)
      };
      recordApiHistory(actor, projectId, apiReq, errResult, extraMeta);
      return errResult;
    }
  };
  repo.listTestScenarios = (projectId) => db.prepare("SELECT * FROM test_scenarios WHERE project_id = ? AND deleted_at IS NULL ORDER BY created_at DESC").all(projectId).map((r) => ({
    id: r.id,
    projectId: r.project_id,
    name: r.name,
    description: r.description || "",
    environmentId: r.environment_id || null,
    steps: safeJsonParse(r.steps_json, []),
    deletedAt: r.deleted_at || null,
    createdAt: r.created_at,
    updatedAt: r.updated_at
  }));
  repo.upsertTestScenario = (actor, projectId, sc) => {
    const now = nowIso();
    const id = sc.id ? String(sc.id).trim() : newId("scen");
    const existing = db.prepare("SELECT created_at FROM test_scenarios WHERE id = ?").get(id);
    db.prepare(`INSERT INTO test_scenarios (id, project_id, name, description, environment_id, steps_json, deleted_at, created_at, updated_at)
       VALUES (?,?,?,?,?,?,NULL,?,?)
       ON CONFLICT(id) DO UPDATE SET name=excluded.name, description=excluded.description, environment_id=excluded.environment_id, steps_json=excluded.steps_json, deleted_at=NULL, updated_at=excluded.updated_at`).run(id, projectId, sc.name || "自动化场景", sc.description || "", sc.environmentId || null, JSON.stringify(sc.steps || []), existing?.created_at || now, now);
    const saved = repo.listTestScenarios(projectId).find((s) => s.id === id);
    repo.emitChange(actor, projectId, null, "test_scenario", id, "upsert", `自动化场景「${saved.name}」`);
    return saved;
  };
  repo.deleteTestScenario = (actor, projectId, sid) => {
    const now = nowIso();
    db.prepare("UPDATE test_scenarios SET deleted_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(now, now, projectId, sid);
    repo.emitChange(actor, projectId, null, "test_scenario", sid, "delete", `删除自动化场景 ${sid}`);
  };
  repo.listAutomationRuns = (projectId) => db.prepare("SELECT * FROM automation_runs WHERE project_id = ? ORDER BY created_at DESC LIMIT 50").all(projectId).map((r) => ({
    id: r.id,
    projectId: r.project_id,
    targetType: r.target_type,
    targetId: r.target_id,
    targetName: r.target_name,
    environmentId: r.environment_id || null,
    environmentName: r.environment_name || "",
    status: r.status,
    totalCount: Number(r.total_count || 0),
    passedCount: Number(r.passed_count || 0),
    failedCount: Number(r.failed_count || 0),
    durationMs: Number(r.duration_ms || 0),
    results: safeJsonParse(r.results_json, []),
    triggeredBy: r.triggered_by || "",
    createdAt: r.created_at
  }));
  repo.runAutomation = async (actor, projectId, { targetType, targetId, environmentId }) => {
    const allReqs = repo.listApiRequests(projectId);
    const reqMap = new Map(allReqs.map((r) => [r.id, r]));
    const envs = repo.listApiEnvironments(projectId);
    const env = envs.find((e) => e.id === environmentId) || envs.find((e) => e.isDefault) || null;
    let targetName = targetId;
    const queue = [];
    if (targetType === "test_scenario") {
      const sc = repo.listTestScenarios(projectId).find((s) => s.id === targetId);
      if (!sc)
        throw httpErr(404, `Scenario not found: ${targetId}`);
      targetName = sc.name;
      for (const st of sc.steps || []) {
        if (st.enabled === false)
          continue;
        const r = reqMap.get(st.apiRequestId);
        if (r)
          queue.push({ apiReq: r, stepName: st.name || r.name });
      }
    } else if (targetType === "api_collection") {
      const coll = repo.listApiCollections(projectId).find((c) => c.id === targetId);
      targetName = coll?.name || targetId;
      for (const r of allReqs.filter((x) => x.collectionId === targetId)) {
        queue.push({ apiReq: r, stepName: r.name });
      }
    } else if (targetType === "test_case") {
      const tc = repo.listTestCases(projectId).find((c) => c.id === targetId);
      if (!tc)
        throw httpErr(404, `TestCase not found: ${targetId}`);
      targetName = tc.title;
      const r = tc.linkedApiRequestId ? reqMap.get(tc.linkedApiRequestId) : null;
      if (r)
        queue.push({ apiReq: r, stepName: tc.title, testCaseId: tc.id });
    } else if (targetType === "test_suite" || targetType === "test_plan") {
      let tcs = repo.listTestCases(projectId);
      if (targetType === "test_suite") {
        const suite = repo.listTestSuites(projectId).find((s) => s.id === targetId);
        targetName = suite?.name || targetId;
        tcs = tcs.filter((c) => c.suiteId === targetId);
      } else {
        const plan = repo.listTestPlans(projectId).find((p) => p.id === targetId);
        targetName = plan?.name || targetId;
        const set = new Set(plan?.testCaseIds || []);
        tcs = tcs.filter((c) => set.has(c.id));
      }
      for (const tc of tcs) {
        const r = tc.linkedApiRequestId ? reqMap.get(tc.linkedApiRequestId) : null;
        if (r)
          queue.push({ apiReq: r, stepName: tc.title, testCaseId: tc.id });
      }
    }
    const started = Date.now();
    const vars = {};
    const results = [];
    for (const item of queue) {
      const res = await repo.executeApiRequest(actor, projectId, item.apiReq, env?.id, vars, {
        stepName: item.stepName,
        testCaseId: item.testCaseId,
        fromAutomation: true
      });
      Object.assign(vars, res.extractedVars || {});
      results.push(res);
      if (item.testCaseId) {
        db.prepare("UPDATE test_cases SET status = ?, last_runner = ?, last_run_at = ?, updated_at = ? WHERE project_id = ? AND id = ?").run(res.passed ? "passed" : "failed", "Automation Runner", nowIso(), nowIso(), projectId, item.testCaseId);
      }
    }
    const passedCount = results.filter((r) => r.passed).length;
    const failedCount = results.length - passedCount;
    const id = newId("arun");
    const now = nowIso();
    const durationMs = Date.now() - started;
    const status = failedCount === 0 ? "passed" : "failed";
    db.prepare(`INSERT INTO automation_runs (
        id, project_id, target_type, target_id, target_name, environment_id, environment_name,
        status, total_count, passed_count, failed_count, duration_ms, results_json, triggered_by, created_at
      ) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`).run(id, projectId, targetType, targetId, targetName, env?.id || null, env?.name || "默认环境", status, results.length, passedCount, failedCount, durationMs, JSON.stringify(results), actor?.actorName || "本地开发者", now);
    const run = {
      id,
      projectId,
      targetType,
      targetId,
      targetName,
      environmentId: env?.id || null,
      environmentName: env?.name || "默认环境",
      status,
      totalCount: results.length,
      passedCount,
      failedCount,
      durationMs,
      results,
      triggeredBy: actor?.actorName || "本地开发者",
      createdAt: now
    };
    repo.emitChange(actor, projectId, null, "automation_run", id, "run", `自动化执行 ${targetName}: ${passedCount}/${results.length}`);
    return run;
  };
  const rowToDriveNode = (r) => ({
    id: r.id,
    projectId: r.project_id,
    parentId: r.parent_id || null,
    ancestorPath: safeJsonParse(r.ancestor_path_json, []),
    nodeType: r.node_type,
    name: r.name,
    currentVersionId: r.current_version_id || null,
    currentBlobSha256: r.current_blob_sha256 || null,
    versionCount: Number(r.version_count || 0),
    mimeType: r.mime_type || "application/octet-stream",
    sizeBytes: Number(r.size_bytes || 0),
    createdBy: r.created_by || "",
    version: Number(r.version || 1),
    deletedAt: r.deleted_at || null,
    createdAt: r.created_at,
    updatedAt: r.updated_at
  });
  repo.uploadDriveFile = (actor, projectId, { filename, bytes, mimeType, parentId = null, note = "" }) => {
    const cleanName = path3.basename(String(filename || "untitled.bin").trim()) || "untitled.bin";
    const blob = repo.blobs.put(bytes, mimeType || "application/octet-stream");
    const now = nowIso();
    const existing = parentId ? db.prepare("SELECT * FROM drive_nodes WHERE project_id = ? AND parent_id = ? AND name = ? AND node_type = 'file' AND deleted_at IS NULL").get(projectId, parentId, cleanName) : db.prepare("SELECT * FROM drive_nodes WHERE project_id = ? AND parent_id IS NULL AND name = ? AND node_type = 'file' AND deleted_at IS NULL").get(projectId, cleanName);
    const nodeId = existing?.id || newId("drv");
    const versionNo = existing ? Number(existing.version_count || 0) + 1 : 1;
    const versionId = newId("ver");
    db.prepare(`INSERT INTO drive_file_versions (id, node_id, project_id, version_no, blob_sha256, size_bytes, mime_type, note, created_by, created_at)
       VALUES (?,?,?,?,?,?,?,?,?,?)`).run(versionId, nodeId, projectId, versionNo, blob.sha256, blob.sizeBytes, blob.mimeType, note || `v${versionNo}`, actor?.actorName || "本地开发者", now);
    if (existing) {
      db.prepare(`UPDATE drive_nodes SET current_version_id=?, current_blob_sha256=?, version_count=?, mime_type=?, size_bytes=?, version=version+1, updated_at=? WHERE id=?`).run(versionId, blob.sha256, versionNo, blob.mimeType, blob.sizeBytes, now, nodeId);
    } else {
      db.prepare(`INSERT INTO drive_nodes (id, project_id, parent_id, ancestor_path_json, node_type, name, current_version_id, current_blob_sha256, version_count, mime_type, size_bytes, created_by, version, created_at, updated_at)
         VALUES (?,?,?,'[]','file',?,?,?,?,?,?,?,1,?,?)`).run(nodeId, projectId, parentId || null, cleanName, versionId, blob.sha256, versionNo, blob.mimeType, blob.sizeBytes, actor?.actorName || "本地开发者", now, now);
    }
    const node = rowToDriveNode(db.prepare("SELECT * FROM drive_nodes WHERE id = ?").get(nodeId));
    const version = {
      id: versionId,
      nodeId,
      projectId,
      versionNo,
      blobSha256: blob.sha256,
      sizeBytes: blob.sizeBytes,
      mimeType: blob.mimeType,
      note: note || `v${versionNo}`,
      createdBy: actor?.actorName || "本地开发者",
      createdAt: now
    };
    repo.emitChange(actor, projectId, null, "attachment", nodeId, "upload", `上传附件「${cleanName}」(v${versionNo})`);
    return { node, version };
  };
  repo.listAttachments = (projectId, entityType, entityId) => db.prepare(`SELECT a.*, d.name AS drive_node_name, d.mime_type, d.current_blob_sha256
         FROM entity_attachments a LEFT JOIN drive_nodes d ON d.id = a.drive_node_id
         WHERE a.project_id = ? AND a.entity_type = ? AND a.entity_id = ? ORDER BY a.created_at DESC`).all(projectId, entityType, entityId).map((r) => ({
    id: r.id,
    projectId: r.project_id,
    entityType: r.entity_type,
    entityId: r.entity_id,
    driveNodeId: r.drive_node_id,
    driveNodeName: r.drive_node_name || r.drive_node_id,
    mimeType: r.mime_type || "application/octet-stream",
    blobSha256: r.current_blob_sha256 || null,
    createdBy: r.created_by || "",
    createdAt: r.created_at
  }));
  repo.addAttachment = (actor, projectId, entityType, entityId, driveNodeId) => {
    const id = newId("att");
    const now = nowIso();
    db.prepare("INSERT OR IGNORE INTO entity_attachments (id, project_id, entity_type, entity_id, drive_node_id, created_by, created_at) VALUES (?,?,?,?,?,?,?)").run(id, projectId, entityType, entityId, driveNodeId, actor?.actorName || "本地开发者", now);
    return repo.listAttachments(projectId, entityType, entityId).find((a) => a.driveNodeId === driveNodeId);
  };
  repo.gitStatus = (projectId) => {
    const ws = repo.getWorkspace(projectId);
    const repoPath = String(ws.project.repoPath || "").trim();
    if (!repoPath || !fs2.existsSync(repoPath)) {
      return { available: false, repoPath, branch: null, dirtyFiles: [], recentCommits: [], error: repoPath ? "目录不存在" : "尚未绑定本地代码仓路径" };
    }
    try {
      const branch = execFileSync("git", ["-C", repoPath, "rev-parse", "--abbrev-ref", "HEAD"], { encoding: "utf8", timeout: 4000 }).trim();
      const porcelain = execFileSync("git", ["-C", repoPath, "status", "--porcelain"], { encoding: "utf8", timeout: 4000 });
      const dirtyFiles = porcelain.split(/\r?\n/).filter(Boolean).slice(0, 60);
      const logRaw = execFileSync("git", ["-C", repoPath, "log", "-n", "12", "--pretty=format:%h%x09%s%x09%cI%x09%an"], { encoding: "utf8", timeout: 4000 });
      const recentCommits = logRaw.split(/\r?\n/).filter(Boolean).map((line) => {
        const [hash, subject, at, author] = line.split("\t");
        return { hash: hash || "", subject: subject || "", at: at || "", author: author || "" };
      });
      return { available: true, repoPath, branch, dirtyFiles, recentCommits, error: null };
    } catch (e) {
      return { available: false, repoPath, branch: null, dirtyFiles: [], recentCommits: [], error: String(e?.message || e) };
    }
  };
  repo.exportProjectBundle = (projectId) => {
    const ws = repo.getWorkspace(projectId);
    const workItems = repo.listWorkItems(projectId);
    const relations = db.prepare("SELECT * FROM work_item_relations WHERE project_id = ? ORDER BY created_at ASC").all(projectId).map((r) => ({
      id: r.id,
      sourceId: r.source_id,
      targetId: r.target_id,
      relationType: r.relation_type,
      createdAt: r.created_at
    }));
    const comments = repo.listComments(projectId);
    const savedViews = repo.listSavedViews(projectId);
    const blobHashes = new Set;
    for (const epic of ws.epics || []) {
      for (const scr of epic.screens || []) {
        if (scr.htmlBlobSha256)
          blobHashes.add(scr.htmlBlobSha256);
        if (scr.imageBlobSha256)
          blobHashes.add(scr.imageBlobSha256);
      }
    }
    for (const d of db.prepare("SELECT current_blob_sha256 FROM drive_nodes WHERE project_id = ? AND deleted_at IS NULL AND current_blob_sha256 IS NOT NULL").all(projectId)) {
      blobHashes.add(d.current_blob_sha256);
    }
    const blobs = {};
    for (const sha of blobHashes) {
      const b = repo.blobs.get(sha);
      if (b) {
        blobs[sha] = { mimeType: b.mimeType, base64: b.bytes.toString("base64") };
      }
    }
    const payload = {
      format: "astmora-studio-bundle-v3",
      exportedAt: nowIso(),
      workspace: ws,
      workItems,
      relations,
      comments,
      savedViews,
      cycles: repo.listCycles(projectId),
      modules: repo.listModules(projectId),
      intake: repo.listIntake(projectId),
      apiEnvironments: repo.listApiEnvironments(projectId),
      apiCollections: repo.listApiCollections(projectId),
      apiRequests: repo.listApiRequests(projectId),
      testSuites: repo.listTestSuites(projectId),
      testPlans: repo.listTestPlans(projectId),
      testScenarios: repo.listTestScenarios(projectId),
      blobs
    };
    return zlib.gzipSync(Buffer.from(JSON.stringify(payload, null, 2), "utf8"));
  };
  repo.importProjectBundle = (actor, rawBuf) => {
    let text;
    try {
      text = zlib.gunzipSync(rawBuf).toString("utf8");
    } catch {
      text = rawBuf.toString("utf8");
    }
    const parsed = JSON.parse(text);
    const ws = parsed.workspace || parsed;
    if (!ws?.project?.name)
      throw httpErr(400, "Invalid bundle payload");
    if (parsed.blobs && typeof parsed.blobs === "object") {
      for (const item of Object.values(parsed.blobs)) {
        if (item && typeof item.base64 === "string") {
          repo.blobs.put(Buffer.from(item.base64, "base64"), item.mimeType || "application/octet-stream");
        }
      }
    }
    const created = repo.createProject(actor, {
      id: ws.project.id,
      name: ws.project.name,
      tagline: ws.project.tagline,
      platform: ws.project.platform,
      repoPath: "",
      astmoraProjectId: ws.project.astmoraProjectId,
      brandColor: ws.project.tokens?.brandColor
    });
    const pid = created.project.id;
    if (ws.project.tokens || ws.project.userRoles) {
      repo.saveProject(actor, pid, {
        tokens: ws.project.tokens,
        userRoles: ws.project.userRoles,
        activeEpicId: ws.project.activeEpicId
      });
    }
    for (const epic of ws.epics || [])
      repo.saveEpic(actor, pid, epic);
    for (const m of parsed.modules || [])
      repo.upsertModule(actor, pid, m, { silent: true });
    for (const c of parsed.cycles || [])
      repo.upsertCycle(actor, pid, c, { silent: true });
    for (const w of parsed.workItems || [])
      repo.upsertWorkItem(actor, pid, w, { silent: true });
    for (const rel of parsed.relations || []) {
      if (rel.sourceId && rel.targetId && rel.sourceId !== rel.targetId) {
        repo.addRelation(actor, pid, rel.sourceId, rel.targetId, rel.relationType || "relates_to");
      }
    }
    for (const item of parsed.intake || [])
      repo.upsertIntake(actor, pid, item, { silent: true });
    for (const sv of parsed.savedViews || [])
      repo.upsertSavedView(actor, pid, sv);
    for (const cmt of parsed.comments || []) {
      if (cmt.entityType && cmt.entityId && cmt.body) {
        repo.createComment(actor, pid, { entityType: cmt.entityType, entityId: cmt.entityId, body: cmt.body });
      }
    }
    for (const env of parsed.apiEnvironments || [])
      repo.upsertApiEnvironment(actor, pid, env);
    for (const col of parsed.apiCollections || [])
      repo.upsertApiCollection(actor, pid, col);
    for (const reqItem of parsed.apiRequests || [])
      repo.upsertApiRequest(actor, pid, reqItem, { silent: true });
    for (const suite of parsed.testSuites || [])
      repo.upsertTestSuite(actor, pid, suite);
    for (const plan of parsed.testPlans || [])
      repo.upsertTestPlan(actor, pid, plan);
    for (const sc of parsed.testScenarios || [])
      repo.upsertTestScenario(actor, pid, sc);
    return repo.getWorkspace(pid).project;
  };
  repo.getPipelineConfig = (actor, projectId) => {
    const row = db.prepare("SELECT id, webhook_secret, deploy_webhook_url FROM projects WHERE id = ? AND deleted_at IS NULL").get(projectId);
    if (!row)
      throw httpErr(404, `Project not found: ${projectId}`);
    return {
      projectId: row.id,
      hasWebhookSecret: Boolean(row.webhook_secret),
      webhookSecret: actor?.canAdmin ? row.webhook_secret || "" : "",
      deployWebhookUrl: row.deploy_webhook_url || ""
    };
  };
  repo.rotateWebhookSecret = (actor, projectId) => {
    if (!actor?.canAdmin)
      throw httpErr(403, "仅空间管理员可生成或轮换 Webhook 密钥");
    const row = db.prepare("SELECT id FROM projects WHERE id = ? AND deleted_at IS NULL").get(projectId);
    if (!row)
      throw httpErr(404, `Project not found: ${projectId}`);
    const secret = `whsec_${crypto3.randomBytes(24).toString("hex")}`;
    db.prepare("UPDATE projects SET webhook_secret = ?, updated_at = ? WHERE id = ?").run(secret, nowIso(), projectId);
    repo.emitChange(actor, projectId, null, "project", projectId, "rotate_webhook_secret", "轮换工程管道 Webhook 密钥");
    return { projectId, webhookSecret: secret, hasWebhookSecret: true };
  };
  repo.verifyWebhookSecret = (projectId, reqHeaders, rawBodyBuf) => {
    const row = db.prepare("SELECT id, workspace_id, webhook_secret FROM projects WHERE id = ? AND deleted_at IS NULL").get(projectId);
    if (!row)
      throw httpErr(404, `Project not found: ${projectId}`);
    const secret = String(row.webhook_secret || "").trim();
    if (!secret)
      return { matched: false, hasSecret: false, workspaceId: row.workspace_id };
    const safeEq = (a, b) => {
      const ba = Buffer.from(String(a || ""), "utf8");
      const bb = Buffer.from(String(b || ""), "utf8");
      return ba.length > 0 && ba.length === bb.length && crypto3.timingSafeEqual(ba, bb);
    };
    const directToken = String(reqHeaders["x-studio-webhook-secret"] || reqHeaders["x-gitlab-token"] || "").trim();
    if (directToken && safeEq(directToken, secret)) {
      return { matched: true, hasSecret: true, workspaceId: row.workspace_id };
    }
    const hubSig = String(reqHeaders["x-hub-signature-256"] || "").trim();
    if (hubSig.startsWith("sha256=")) {
      const expected = "sha256=" + crypto3.createHmac("sha256", secret).update(rawBodyBuf || Buffer.alloc(0)).digest("hex");
      if (safeEq(hubSig, expected)) {
        return { matched: true, hasSecret: true, workspaceId: row.workspace_id };
      }
    }
    return { matched: false, hasSecret: true, workspaceId: row.workspace_id };
  };
  repo.listGitLinks = (projectId, workItemId = null) => {
    const rows = workItemId ? db.prepare("SELECT * FROM git_links WHERE project_id = ? AND work_item_id = ? ORDER BY created_at DESC LIMIT 50").all(projectId, workItemId) : db.prepare("SELECT * FROM git_links WHERE project_id = ? ORDER BY created_at DESC LIMIT 100").all(projectId);
    return rows.map((r) => ({
      id: r.id,
      projectId: r.project_id,
      workItemId: r.work_item_id,
      linkType: r.link_type,
      refId: r.ref_id,
      title: r.title,
      url: r.url,
      author: r.author,
      branch: r.branch,
      status: r.status,
      createdAt: r.created_at
    }));
  };
  repo.processGitWebhook = (actor, projectId, payload = {}) => {
    const now = nowIso();
    const branch = String(payload.branch || payload.pull_request?.head?.ref || payload.object_attributes?.source_branch || (payload.ref ? String(payload.ref).replace(/^refs\/heads\//, "") : "")).trim();
    const items = repo.listWorkItems(projectId);
    const byUpperId = new Map(items.map((w) => [w.id.toUpperCase(), w]));
    const linkedSet = new Set;
    const transitions = [];
    let processedEvents = 0;
    const recordLinkAndTransition = ({
      wi,
      linkType,
      refId,
      title,
      url,
      author,
      linkStatus,
      isClosing
    }) => {
      const linkId = newId("git");
      db.prepare(`INSERT INTO git_links (id, project_id, work_item_id, link_type, ref_id, title, url, author, branch, status, created_at)
         VALUES (?,?,?,?,?,?,?,?,?,?,?)`).run(linkId, projectId, wi.id, linkType, String(refId || "").slice(0, 64), String(title || "").slice(0, 240), String(url || "").slice(0, 500), String(author || "git").slice(0, 80), branch, linkStatus, now);
      linkedSet.add(wi.id);
      let nextStatus = wi.status;
      const isBug = wi.itemType === "bug";
      if (linkStatus === "merged" || isClosing) {
        if (isBug) {
          if (wi.status !== "closed")
            nextStatus = "resolved";
        } else {
          nextStatus = "done";
        }
      } else if (linkType === "pr" && (linkStatus === "opened" || linkStatus === "reopened")) {
        if (isBug) {
          if (wi.status === "active")
            nextStatus = "confirmed";
        } else if (wi.status === "todo" || wi.status === "in_progress") {
          nextStatus = "in_review";
        }
      } else if (linkType === "commit") {
        if (isBug && wi.status === "active")
          nextStatus = "confirmed";
        else if (!isBug && wi.status === "todo")
          nextStatus = "in_progress";
      }
      const nextBranch = branch || wi.branchName;
      const nextPrUrl = linkType === "pr" && url ? url : wi.prUrl;
      const changed = nextStatus !== wi.status || nextBranch !== wi.branchName || nextPrUrl !== wi.prUrl;
      if (changed) {
        const updated = repo.upsertWorkItem(actor, projectId, { ...wi, status: nextStatus, branchName: nextBranch || null, prUrl: nextPrUrl || null }, { expectedVersion: wi.version });
        byUpperId.set(wi.id.toUpperCase(), updated);
        if (nextStatus !== wi.status) {
          transitions.push({ workItemId: wi.id, from: wi.status, to: nextStatus, reason: `${linkType}:${linkStatus}` });
        }
      }
      const badge = linkType === "pr" ? `PR ${refId} (${linkStatus})` : `Commit ${String(refId).slice(0, 7)}`;
      repo.createComment(actor, projectId, {
        entityType: "work_item",
        entityId: wi.id,
        body: `[Git 联动] ${badge} — ${title}${url ? ` (${url})` : ""}${nextStatus !== wi.status ? `
自动流转状态：\`${wi.status}\` → \`${nextStatus}\`` : ""}`
      });
    };
    const pr = payload.pull_request || (payload.object_kind === "merge_request" ? payload.object_attributes : null);
    if (pr) {
      processedEvents += 1;
      const rawAction = String(payload.action || pr.action || pr.state || "opened").toLowerCase();
      const merged = Boolean(pr.merged) || rawAction === "merge" || rawAction === "merged" || pr.state === "merged";
      const linkStatus = merged ? "merged" : rawAction === "closed" || rawAction === "close" ? "closed" : "opened";
      const text = `${pr.title || ""} ${pr.body || pr.description || ""} ${branch}`;
      const { mentionRefs, closingRefs } = extractWorkItemRefs(text);
      const closingSet = new Set(closingRefs);
      const prNum = pr.number || pr.iid || pr.id || "PR";
      const prUrl = pr.html_url || pr.url || "";
      const author = pr.user?.login || payload.user?.name || payload.sender?.login || "git";
      for (const ref of mentionRefs) {
        const wi = byUpperId.get(ref);
        if (!wi)
          continue;
        recordLinkAndTransition({
          wi,
          linkType: "pr",
          refId: `#${prNum}`,
          title: pr.title || `PR #${prNum}`,
          url: prUrl,
          author,
          linkStatus,
          isClosing: merged && (closingSet.has(ref) || mentionRefs.includes(ref))
        });
      }
    }
    const commits = Array.isArray(payload.commits) ? payload.commits : [];
    for (const c of commits) {
      processedEvents += 1;
      const msg = String(c.message || "");
      const { mentionRefs, closingRefs } = extractWorkItemRefs(`${msg} ${branch}`);
      const closingSet = new Set(closingRefs);
      const sha = String(c.id || c.sha || newId("sha")).slice(0, 12);
      const author = c.author?.name || c.author?.username || payload.pusher?.name || "developer";
      const url = c.url || "";
      for (const ref of mentionRefs) {
        const wi = byUpperId.get(ref);
        if (!wi)
          continue;
        recordLinkAndTransition({
          wi,
          linkType: "commit",
          refId: sha,
          title: msg.split(/\r?\n/)[0] || msg,
          url,
          author,
          linkStatus: "pushed",
          isClosing: closingSet.has(ref)
        });
      }
    }
    const linkedWorkItems = Array.from(linkedSet);
    repo.emitChange(actor, projectId, null, "git_link", linkedWorkItems[0] || projectId, "git_webhook", `Git Webhook 联动完成：处理 ${processedEvents} 条事件，关联 ${linkedWorkItems.length} 个工单，状态流转 ${transitions.length} 项`);
    return {
      ok: true,
      branch,
      processedEvents,
      linkedWorkItems,
      transitions
    };
  };
  repo._rowToCiReport = (r) => ({
    id: r.id,
    projectId: r.project_id,
    epicId: r.epic_id || null,
    suiteName: r.suite_name,
    branch: r.branch || "",
    commitSha: r.commit_sha || "",
    pipelineUrl: r.pipeline_url || "",
    status: r.status,
    totalCount: Number(r.total_count || 0),
    passedCount: Number(r.passed_count || 0),
    failedCount: Number(r.failed_count || 0),
    skippedCount: Number(r.skipped_count || 0),
    coveragePct: r.coverage_pct === null || r.coverage_pct === undefined ? null : Number(r.coverage_pct),
    durationMs: Number(r.duration_ms || 0),
    failedTests: safeJsonParse(r.failed_tests_json, []),
    triggeredBy: r.triggered_by || "ci",
    createdAt: r.created_at
  });
  repo.listCiReports = (projectId, limit = 25) => db.prepare("SELECT * FROM ci_reports WHERE project_id = ? ORDER BY created_at DESC LIMIT ?").all(projectId, Math.max(1, Math.min(100, Number(limit) || 25))).map((r) => repo._rowToCiReport(r));
  repo.getLatestCiReport = (projectId, epicId = null) => {
    const row = epicId ? db.prepare("SELECT * FROM ci_reports WHERE project_id = ? AND (epic_id = ? OR epic_id IS NULL OR epic_id = '') ORDER BY created_at DESC LIMIT 1").get(projectId, epicId) : db.prepare("SELECT * FROM ci_reports WHERE project_id = ? ORDER BY created_at DESC LIMIT 1").get(projectId);
    return row ? repo._rowToCiReport(row) : null;
  };
  repo.ingestCiReport = (actor, projectId, payload = {}) => {
    const parsed = payload.junitXml ? parseJunitXml(payload.junitXml) : null;
    const totalCount = parsed ? parsed.totalCount : Number(payload.totalCount ?? payload.total ?? 0);
    const failedCount = parsed ? parsed.failedCount : Number(payload.failedCount ?? payload.failed ?? 0);
    const skippedCount = parsed ? parsed.skippedCount : Number(payload.skippedCount ?? payload.skipped ?? 0);
    const passedCount = parsed ? parsed.passedCount : payload.passedCount !== undefined ? Number(payload.passedCount) : Math.max(0, totalCount - failedCount - skippedCount);
    const failedTests = parsed ? parsed.failedTests : Array.isArray(payload.failedTests) ? payload.failedTests : [];
    const status = payload.status || (failedCount > 0 ? "failed" : "passed");
    const coveragePct = payload.coveragePct !== undefined && payload.coveragePct !== null && payload.coveragePct !== "" ? Number(payload.coveragePct) : null;
    const suiteName = String(payload.suiteName || parsed?.suiteName || "CI Pipeline").trim();
    const id = newId("ci");
    const now = nowIso();
    db.prepare(`INSERT INTO ci_reports
       (id, project_id, epic_id, suite_name, branch, commit_sha, pipeline_url, status, total_count, passed_count, failed_count, skipped_count, coverage_pct, duration_ms, failed_tests_json, triggered_by, created_at)
       VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`).run(id, projectId, payload.epicId || null, suiteName, String(payload.branch || ""), String(payload.commitSha || ""), String(payload.pipelineUrl || ""), status, totalCount, passedCount, failedCount, skippedCount, Number.isFinite(coveragePct) ? coveragePct : null, parsed ? parsed.durationMs : Number(payload.durationMs || 0), JSON.stringify(failedTests.slice(0, 100)), actor?.actorName || "CI Pipeline", now);
    const saved = repo._rowToCiReport(db.prepare("SELECT * FROM ci_reports WHERE id = ?").get(id));
    if (saved.failedCount > 0 || saved.status === "failed") {
      repo.createNotification({
        workspaceId: actor?.workspaceId,
        projectId,
        recipientId: "all",
        title: `CI 构建失败：${saved.suiteName} (${saved.failedCount}/${saved.totalCount} 失败)`,
        body: `${saved.branch ? `分支 ${saved.branch} · ` : ""}${failedTests[0]?.name || "请前往测试与质量查看详情"}`,
        entityType: "ci_report",
        entityId: id
      });
    }
    repo.emitChange(actor, projectId, saved.epicId, "ci_report", id, "ingest", `上报 CI 测试报告「${saved.suiteName}」(${saved.passedCount}/${saved.totalCount})`);
    return saved;
  };
  repo.generateEpicChangelog = (projectId, epicId, version = "") => {
    const ws = repo.getWorkspace(projectId);
    const epic = ws.epics.find((e) => e.id === epicId) || ws.epics[0];
    if (!epic)
      throw httpErr(404, `Epic not found: ${epicId}`);
    const workItems = repo.listWorkItems(projectId, { epicId: epic.id });
    const gitLinks = repo.listGitLinks(projectId);
    const latestCi = repo.getLatestCiReport(projectId, epic.id);
    return buildReleaseChangelogMarkdown({
      project: ws.project,
      epic,
      workItems,
      gitLinks,
      latestCi,
      version: version || `v${epic.releases.length + 1}.0.0`
    });
  };
  repo.dispatchDeployWebhook = async (actor, projectId, bodyObj) => {
    const row = db.prepare("SELECT deploy_webhook_url, webhook_secret FROM projects WHERE id = ? AND deleted_at IS NULL").get(projectId);
    const rawUrl = String(row?.deploy_webhook_url || "").trim();
    if (!rawUrl)
      return { status: "skipped", detail: "未配置部署 Webhook" };
    let urlObj;
    try {
      urlObj = new URL(rawUrl);
    } catch {
      return { status: "failed", detail: "无效的部署 Webhook URL" };
    }
    const allowPrivate = !actor?.ssoAuthenticated || process.env.ASTMORA_STUDIO_ALLOW_LOCAL_FETCH === "1";
    await assertSafeOutboundUrl(urlObj, { allowPrivate });
    const payloadText = JSON.stringify({ event: "studio.release.deployed", projectId, ...bodyObj });
    const headers = {
      "Content-Type": "application/json",
      "User-Agent": "Astmora-Studio/5.0.0"
    };
    if (row?.webhook_secret) {
      headers["X-Studio-Signature-256"] = "sha256=" + crypto3.createHmac("sha256", row.webhook_secret).update(payloadText).digest("hex");
    }
    const controller = new AbortController;
    const timer = setTimeout(() => controller.abort(), 8000);
    try {
      const resp = await fetch(urlObj.toString(), {
        method: "POST",
        headers,
        body: payloadText,
        redirect: "manual",
        signal: controller.signal
      });
      const text = (await resp.text()).slice(0, 300);
      return {
        status: resp.ok ? "triggered" : `http_${resp.status}`,
        detail: text || `HTTP ${resp.status}`
      };
    } catch (err) {
      return { status: "failed", detail: err instanceof Error ? err.message : String(err) };
    } finally {
      clearTimeout(timer);
    }
  };
  repo.ingestOpsAlert = (actor, projectId, payload = {}) => {
    const now = nowIso();
    const firstAlert = Array.isArray(payload.alerts) ? payload.alerts[0] : null;
    const title = String(payload.title || firstAlert?.annotations?.summary || firstAlert?.labels?.alertname || payload.event?.title || "线上运维告警").trim();
    const severity = String(payload.severity || firstAlert?.labels?.severity || payload.level || "major").toLowerCase();
    const service = String(payload.service || firstAlert?.labels?.service || payload.project || "").trim();
    const message = String(payload.message || firstAlert?.annotations?.description || payload.description || "").trim();
    const alertUrl = String(payload.url || firstAlert?.generatorURL || "").trim();
    const envName = String(payload.env || payload.environment || firstAlert?.labels?.env || "production").trim();
    const fingerprint = String(payload.fingerprint || firstAlert?.fingerprint || crypto3.createHash("sha256").update(`${service}|${title}`).digest("hex").slice(0, 16)).trim();
    const existingIntake = db.prepare("SELECT * FROM intake_items WHERE project_id = ? AND fingerprint = ? AND deleted_at IS NULL AND status IN ('pending', 'accepted') ORDER BY created_at DESC LIMIT 1").get(projectId, fingerprint);
    if (existingIntake) {
      const nextCount = Number(existingIntake.occurrence_count || 1) + 1;
      db.prepare("UPDATE intake_items SET occurrence_count = ?, updated_at = ? WHERE id = ?").run(nextCount, now, existingIntake.id);
      if (existingIntake.linked_work_item_id) {
        repo.createComment(actor, projectId, {
          entityType: "work_item",
          entityId: existingIntake.linked_work_item_id,
          body: `[线上告警复现 #${nextCount}] ${title} (${envName}${service ? ` · ${service}` : ""})${message ? `
${message}` : ""}`
        });
      }
      repo.emitChange(actor, projectId, null, "intake", existingIntake.id, "ops_dedup", `线上告警去重合并「${title}」(累计 ${nextCount} 次)`);
      return {
        deduplicated: true,
        occurrenceCount: nextCount,
        intake: repo.listIntake(projectId).find((x) => x.id === existingIntake.id),
        workItem: existingIntake.linked_work_item_id ? repo.listWorkItems(projectId).find((w) => w.id === existingIntake.linked_work_item_id) || null : null
      };
    }
    const isCritical = ["critical", "fatal", "blocker", "p0", "sev1"].includes(severity);
    const descLines = [
      `**环境**: \`${envName}\`${service ? ` · **服务**: \`${service}\`` : ""} · **级别**: \`${severity}\``,
      `**指纹**: \`${fingerprint}\``,
      alertUrl ? `**告警链接**: ${alertUrl}` : "",
      message ? `
${message}` : ""
    ].filter(Boolean);
    const fullDesc = descLines.join(`
`);
    let createdBug = null;
    if (isCritical) {
      const ws = repo.getWorkspace(projectId);
      const epicId = payload.epicId || ws.project.activeEpicId || ws.epics[0]?.id || null;
      createdBug = repo.upsertWorkItem(actor, projectId, {
        id: `BUG-OPS-${Date.now().toString(36).toUpperCase().slice(-5)}`,
        epicId,
        itemType: "bug",
        title: `[线上告警] ${title}`,
        description: fullDesc,
        role: "backend",
        priority: "P0",
        severity: severity === "blocker" ? "blocker" : "critical",
        status: "active",
        assignee: "待认领",
        reporter: "运维告警回流",
        estimateHours: 4,
        labels: ["ops-alert", envName],
        reproSteps: fullDesc
      });
    }
    const intakeId = `INT-${Date.now().toString(36).toUpperCase()}`;
    db.prepare(`INSERT INTO intake_items
       (id, project_id, title, description, source, status, priority, linked_work_item_id, linked_screen_id, reporter, fingerprint, occurrence_count, version, deleted_at, created_at, updated_at)
       VALUES (?,?,?,?,?,?,?,?,?,?,?,?,1,NULL,?,?)`).run(intakeId, projectId, title, fullDesc, "ops_alert", createdBug ? "accepted" : "pending", isCritical ? "P0" : "P1", createdBug?.id || null, null, service || "监控告警", fingerprint, 1, now, now);
    repo.createNotification({
      workspaceId: actor?.workspaceId,
      projectId,
      recipientId: "all",
      title: isCritical ? `\uD83D\uDEA8 线上严重告警已自动建 Bug：${title}` : `线上告警进入收件箱：${title}`,
      body: `${envName}${service ? ` · ${service}` : ""}${createdBug ? ` → ${createdBug.id}` : ""}`,
      entityType: createdBug ? "work_item" : "intake",
      entityId: createdBug ? createdBug.id : intakeId
    });
    repo.emitChange(actor, projectId, null, "intake", intakeId, "ops_alert", `接收线上告警「${title}」`);
    return {
      deduplicated: false,
      occurrenceCount: 1,
      intake: repo.listIntake(projectId).find((x) => x.id === intakeId),
      workItem: createdBug
    };
  };
  repo.getCycleRetro = (projectId, cycleId) => {
    const r = db.prepare("SELECT * FROM cycle_retros WHERE project_id = ? AND cycle_id = ?").get(projectId, cycleId);
    if (!r) {
      return {
        id: "",
        projectId,
        cycleId,
        wentWell: [],
        toImprove: [],
        actionItems: [],
        summary: "",
        updatedBy: "",
        updatedAt: ""
      };
    }
    return {
      id: r.id,
      projectId: r.project_id,
      cycleId: r.cycle_id,
      wentWell: safeJsonParse(r.went_well_json, []),
      toImprove: safeJsonParse(r.to_improve_json, []),
      actionItems: safeJsonParse(r.action_items_json, []),
      summary: r.summary || "",
      updatedBy: r.updated_by || "",
      updatedAt: r.updated_at || ""
    };
  };
  repo.upsertCycleRetro = (actor, projectId, cycleId, payload = {}) => {
    const existing = db.prepare("SELECT id FROM cycle_retros WHERE project_id = ? AND cycle_id = ?").get(projectId, cycleId);
    const id = existing?.id || newId("retro");
    const now = nowIso();
    const wentWell = Array.isArray(payload.wentWell) ? payload.wentWell : [];
    const toImprove = Array.isArray(payload.toImprove) ? payload.toImprove : [];
    const actionItems = Array.isArray(payload.actionItems) ? payload.actionItems : [];
    const summary = String(payload.summary || "");
    db.prepare(`INSERT INTO cycle_retros (id, project_id, cycle_id, went_well_json, to_improve_json, action_items_json, summary, updated_by, updated_at)
       VALUES (?,?,?,?,?,?,?,?,?)
       ON CONFLICT(project_id, cycle_id) DO UPDATE SET
         went_well_json = excluded.went_well_json,
         to_improve_json = excluded.to_improve_json,
         action_items_json = excluded.action_items_json,
         summary = excluded.summary,
         updated_by = excluded.updated_by,
         updated_at = excluded.updated_at`).run(id, projectId, cycleId, JSON.stringify(wentWell), JSON.stringify(toImprove), JSON.stringify(actionItems), summary, actor?.actorName || "成员", now);
    repo.emitChange(actor, projectId, null, "cycle", cycleId, "retro", `更新周期复盘记录`);
    return repo.getCycleRetro(projectId, cycleId);
  };
  repo.getEngineeringMetrics = (projectId) => {
    const items = repo.listWorkItems(projectId).filter((w) => w.itemType !== "sub_item");
    const doneItems = items.filter((w) => w.status === "done" || w.status === "closed");
    const bugs = items.filter((w) => w.itemType === "bug");
    const opsBugs = bugs.filter((b) => Array.isArray(b.labels) && b.labels.includes("ops-alert"));
    const releases = db.prepare("SELECT * FROM releases WHERE project_id = ? ORDER BY created_at DESC").all(projectId);
    const releasedCount = releases.filter((r) => r.status === "released").length;
    const ciReports = repo.listCiReports(projectId, 30);
    const gitLinks = repo.listGitLinks(projectId);
    let leadHoursSum = 0;
    let leadSamples = 0;
    for (const w of doneItems) {
      const t0 = Date.parse(w.createdAt);
      const t1 = Date.parse(w.updatedAt);
      if (Number.isFinite(t0) && Number.isFinite(t1) && t1 >= t0) {
        leadHoursSum += (t1 - t0) / 3600000;
        leadSamples += 1;
      }
    }
    const avgLeadTimeHours = leadSamples > 0 ? Math.round(leadHoursSum / leadSamples * 10) / 10 : 0;
    const ciPassed = ciReports.filter((r) => r.status === "passed").length;
    const ciPassRate = ciReports.length > 0 ? Math.round(ciPassed / ciReports.length * 100) : null;
    const covSamples = ciReports.filter((r) => r.coveragePct !== null);
    const avgCoveragePct = covSamples.length > 0 ? Math.round(covSamples.reduce((s, r) => s + r.coveragePct, 0) / covSamples.length * 10) / 10 : null;
    const defectEscapeRate = bugs.length > 0 ? Math.round(opsBugs.length / bugs.length * 100) : 0;
    const nowMs = Date.now();
    const weeklyTrend = [];
    for (let w = 5;w >= 0; w -= 1) {
      const endMs = nowMs - w * 7 * 86400000;
      const startMs = endMs - 7 * 86400000;
      const label = new Date(endMs).toISOString().slice(5, 10);
      const completed = doneItems.filter((it) => {
        const t = Date.parse(it.updatedAt);
        return t >= startMs && t < endMs;
      }).length;
      const created = items.filter((it) => {
        const t = Date.parse(it.createdAt);
        return t >= startMs && t < endMs;
      }).length;
      const weekReleases = releases.filter((r) => {
        const t = Date.parse(r.created_at);
        return r.status === "released" && t >= startMs && t < endMs;
      }).length;
      weeklyTrend.push({ week: label, created, completed, releases: weekReleases });
    }
    return {
      projectId,
      totalWorkItems: items.length,
      completedWorkItems: doneItems.length,
      completionRate: items.length > 0 ? Math.round(doneItems.length / items.length * 100) : 0,
      avgLeadTimeHours,
      totalReleases: releases.length,
      releasedCount,
      gitLinkCount: gitLinks.length,
      ciReportCount: ciReports.length,
      ciPassRate,
      avgCoveragePct,
      totalBugs: bugs.length,
      opsAlertBugs: opsBugs.length,
      defectEscapeRate,
      weeklyTrend
    };
  };
}

// src/routes.mjs
import fs3 from "node:fs";
import path4 from "node:path";

// src/mcp.mjs
var PROJECT_ID_DESC_READ = "Studio 项目 ID 或绑定的 Astmora project_id（只读接口可省略：省略=最近更新项目，仅限只读）";
var PROJECT_ID_DESC_WRITE = "Studio 项目 ID 或绑定的 Astmora project_id（写接口必填；未传直接拒绝，禁止默认落到最近更新的项目）";
var PROJECT_ID_DESC = PROJECT_ID_DESC_READ;
var PROJECT_SCOPED_WRITE_METHODS = new Set([
  "studio_batch_upsert_test_cases",
  "studio_upsert_test_case",
  "studio_batch_record_test_results",
  "studio_record_test_result",
  "studio_upsert_bug",
  "studio_upsert_prd_block",
  "studio_batch_upsert_prd_blocks",
  "studio_upsert_work_item",
  "studio_upsert_story",
  "studio_create_test_run"
]);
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
  const row = repo.db.prepare("SELECT id, name, astmora_project_id FROM projects WHERE id = ? AND deleted_at IS NULL").get(projectId);
  return {
    ...payload,
    projectId,
    projectName: row?.name || "",
    astmoraProjectId: row?.astmora_project_id || ""
  };
}
var EPIC_ID_DESC = "迭代 Epic ID（省略则取该项目的默认活跃迭代）";
var CLI_METHODS = [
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
        platform: { type: "string", enum: ["mobile-h5", "web-saas", "miniapp"] },
        astmoraProjectId: { type: "string" },
        repoPath: { type: "string" },
        brandColor: { type: "string" },
        initialEpicName: { type: "string" }
      }
    }
  },
  {
    name: "studio_get_project",
    description: "获取指定项目的元信息（Design Tokens、角色权限）及其下所有迭代 Epic 概览或指定 Epic 详情。",
    inputSchema: { type: "object", properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, epic_id: { type: "string", description: EPIC_ID_DESC } } }
  },
  { name: "studio_list_epics", description: "列出某个项目下的全部迭代（Epics）列表及其 PRD/画布/图钉统计。", inputSchema: { type: "object", properties: { project_id: { type: "string", description: PROJECT_ID_DESC } } } },
  {
    name: "studio_create_epic",
    description: "在指定项目下新建一个增量迭代（Epic），自动复用项目级 Design Tokens。",
    inputSchema: { type: "object", required: ["name"], properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, id: { type: "string" }, name: { type: "string" }, summary: { type: "string" } } }
  },
  {
    name: "studio_list_prd_blocks",
    description: "列出指定项目及迭代下的结构化 PRD 块（支持按 feature / rule / edge_case / acceptance / rfc 过滤）。",
    inputSchema: { type: "object", properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, epic_id: { type: "string", description: EPIC_ID_DESC }, kind: { type: "string", enum: ["feature", "rule", "edge_case", "acceptance", "rfc"] } } }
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
        status: { type: "string", enum: ["draft", "in_review", "approved", "stale", "superseded"] }
      }
    }
  },
  {
    name: "studio_delete_prd_block",
    description: "删除指定项目迭代下的某条 PRD 块。",
    inputSchema: { type: "object", required: ["id"], properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, epic_id: { type: "string", description: EPIC_ID_DESC }, id: { type: "string" } } }
  },
  {
    name: "studio_audit_prd",
    description: "对指定项目迭代执行确定性 PRD 规范体检并回写批注。",
    inputSchema: { type: "object", properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, epic_id: { type: "string", description: EPIC_ID_DESC } } }
  },
  {
    name: "studio_list_screens",
    description: "列出指定项目迭代画布中的全部屏幕节点、跳转连线与评审图钉。",
    inputSchema: { type: "object", properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, epic_id: { type: "string", description: EPIC_ID_DESC } } }
  },
  {
    name: "studio_upsert_screen",
    description: "在指定项目迭代画布上新增或更新活原型屏幕（支持自包含 htmlCode），自动清除 stale 状态并实时刷新浏览器。",
    inputSchema: {
      type: "object",
      required: ["id", "title", "route"],
      properties: {
        project_id: { type: "string", description: PROJECT_ID_DESC },
        epic_id: { type: "string", description: EPIC_ID_DESC },
        id: { type: "string" },
        title: { type: "string" },
        route: { type: "string" },
        viewport: { type: "string", enum: ["mobile", "desktop"] },
        summary: { type: "string" },
        htmlCode: { type: "string" },
        linkedBlockIds: { type: "array", items: { type: "string" } },
        x: { type: "number" },
        y: { type: "number" },
        revisionNote: { type: "string" }
      }
    }
  },
  {
    name: "studio_upsert_edge",
    description: "新增或更新指定项目迭代中两块画布屏幕之间的跳转箭头连线。",
    inputSchema: {
      type: "object",
      required: ["source", "target", "label"],
      properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, epic_id: { type: "string", description: EPIC_ID_DESC }, id: { type: "string" }, source: { type: "string" }, target: { type: "string" }, label: { type: "string" } }
    }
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
        safeAreaBottom: { type: "boolean" }
      }
    }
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
        content: { type: "string" }
      }
    }
  },
  {
    name: "studio_resolve_pin",
    description: "关闭指定评审图钉并记录修订说明。",
    inputSchema: { type: "object", required: ["pinId", "appliedNote"], properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, epic_id: { type: "string", description: EPIC_ID_DESC }, pinId: { type: "string" }, appliedNote: { type: "string" } } }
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
        checklist: { type: "array", items: { type: "string" } }
      }
    }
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
        responseExample: { type: "string" }
      }
    }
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
        lastRunner: { type: "string" }
      }
    }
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
        autoPinOnScreen: { type: "boolean" }
      }
    }
  },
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
  { name: "studio_trigger_workflow_event", description: "向 Astmora 产研流转总线发送阶段交接事件（如立项冻结、评审通过、提测、Bug 通知、QA 通过），自动路由给项目专属智能体组。", inputSchema: { type: "object", required: ["event_type"], properties: { project_id: { type: "string", description: PROJECT_ID_DESC }, event_type: { type: "string", enum: ["project.initiated", "prd.snapshot_frozen", "prd.changed_stale", "review.approved", "dev.ready_for_qa", "bug.created", "bug.reopened", "qa.passed"] }, summary: { type: "string" }, ref_id: { type: "string" }, bounce_count: { type: "number" }, pm_agent_id: { type: "string" }, has_ui: { type: "boolean" } } } }
];
async function dispatchStudioTool(repo, actor, name, args = {}) {
  const wsId = actor?.workspaceId || repo.defaultWorkspaceId();
  const pid = () => PROJECT_SCOPED_WRITE_METHODS.has(name)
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
          bugCount: e.bugs.length
        }))
      };
    }
    case "studio_create_epic":
      return repo.createEpic(actor, pid(), args);
    case "studio_list_prd_blocks": {
      const p = pid();
      const e = eid(p);
      const ws = repo.getWorkspace(p);
      let blocks = ws.epics.find((x) => x.id === e)?.prdBlocks || [];
      if (args.kind)
        blocks = blocks.filter((b) => b.kind === args.kind);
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
      return { projectId: p, epicId: e, screens: epic?.screens || [], edges: epic?.edges || [], pins: epic?.pins || [] };
    }
    case "studio_upsert_screen": {
      const p = pid();
      const e = eid(p);
      const htmlCode = args.htmlCode || buildFallbackLiveHtml(args.title || args.id, args.route || `/${args.id}`, args.summary || "", args.viewport || "mobile", null, []);
      return { screen: repo.upsertScreen(actor, p, e, { ...args, htmlCode }, args.revisionNote || "Agent 更新原型") };
    }
    case "studio_upsert_edge": {
      const p = pid();
      const e = eid(p);
      return { edge: repo.upsertEdge(actor, p, e, args) };
    }
    case "studio_update_tokens": {
      const p = pid();
      const ws = repo.getWorkspace(p);
      const nextTokens = { ...ws.project.tokens };
      for (const k of ["brandColor", "brandSecondary", "surfaceBg", "cardBg", "textPrimary", "textMuted", "radiusPx", "fontScale", "safeAreaBottom"]) {
        if (args[k] !== undefined)
          nextTokens[k] = args[k];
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
          itemType: "story"
        })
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
        staleStories: (epic?.stories || []).filter((s) => s.stale)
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
      return withResolvedProject(repo, p, { epicId: e, testCases: list, passRatio: list.length ? Math.round(passed / list.length * 100) : 0 });
    }
    case "studio_upsert_test_case": {
      const p = pid();
      const e = eid(p);
      return withResolvedProject(repo, p, { epicId: e, testCase: repo.upsertTestCase(actor, p, { ...args, epicId: e }) });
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
      if (args.status)
        bugs = bugs.filter((b) => b.status === args.status);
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
          linkedBugId: args.id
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
          linkedPinId
        })
      });
    }
    case "studio_list_work_items": {
      const p = pid();
      return withResolvedProject(repo, p, {
        workItems: repo.listWorkItems(p, {
          epicId: args.epic_id || args.epicId,
          cycleId: args.cycle_id || args.cycleId,
          moduleId: args.module_id || args.moduleId,
          itemType: args.item_type || args.itemType
        })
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
          dueDate: args.due_date ?? args.dueDate
        })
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
          source: "agent"
        })
      };
    case "studio_triage_intake":
      return repo.triageIntake(actor, pid(), args.intake_id, {
        decision: args.decision,
        itemType: args.item_type,
        cycleId: args.cycle_id,
        moduleId: args.module_id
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
          status: args.status
        })
      };
    case "studio_list_modules":
      return { modules: repo.listModules(pid()) };
    case "studio_upsert_module":
      return { module: repo.upsertModule(actor, pid(), args) };
    case "studio_list_test_suites":
      return { suites: repo.listTestSuites(pid()) };
    case "studio_create_test_run": {
      const p = pid();
      return withResolvedProject(repo, p, repo.createTestRun(actor, p, {
        epicId: args.epic_id,
        testPlanId: args.test_plan_id,
        name: args.name,
        environment: args.environment || "staging"
      }));
    }
    case "studio_list_test_runs": {
      const p = pid();
      const runs = repo.listTestRuns(p).map((run) => {
        const results = repo.getTestRunResults(run.id);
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
          passRatio: results.length ? Math.round(passed / results.length * 100) : 0
        };
      });
      return { projectId: p, runs };
    }
    case "studio_get_test_run": {
      const p = pid();
      const runId = args.test_run_id || args.testRunId || args.id;
      const run = repo.listTestRuns(p).find((r) => r.id === runId);
      if (!run) throw Object.assign(new Error(`TestRun not found: ${runId}`), { status: 404 });
      const results = repo.getTestRunResults(run.id);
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
          linkedBugId: args.linked_bug_id || null
        })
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
      const recorded = rawResults.map((item) => repo.recordTestRunResult(actor, p, runId, {
        testCaseId: item.test_case_id || item.testCaseId,
        status: item.status,
        notes: item.notes || "",
        linkedBugId: item.linked_bug_id || item.linkedBugId || null
      }));
      return withResolvedProject(repo, p, { ok: true, test_run_id: runId, count: recorded.length, results: recorded });
    }
    case "studio_search":
      return {
        hits: repo.search(args.query, args.project_id ? pid() : null, args.limit || 30, actor?.workspaceId)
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
          junitXml: args.junit_xml || args.junitXml
        })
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
          overrideReason: args.override_reason || args.overrideReason || ""
        })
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
          actionItems: args.action_items || args.actionItems || []
        })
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
        prdBlocks: repo.reorderPrdBlocks(actor, p, eid(p), args.ordered_ids || args.orderedIds || [])
      };
    }
    case "studio_rollback_screen": {
      const p = pid();
      return {
        screen: repo.rollbackScreen(actor, p, eid(p), args.screen_id || args.screenId, args.target_version ?? args.targetVersion)
      };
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
        actor: actor?.actorName || "studio"
      });
      return { ok: true, event_type: args.event_type, studio_project_id: p, delivered };
    }
    default:
      throw Object.assign(new Error(`未知的 CLI 协同方法: ${name}`), { status: 400 });
  }
}
var READ_ONLY_STUDIO_METHODS = new Set([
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
  "studio_get_traceability_matrix"
]);
function isReadOnlyStudioMethod(methodName) {
  const norm = String(methodName || "").trim();
  if (READ_ONLY_STUDIO_METHODS.has(norm))
    return true;
  if (READ_ONLY_STUDIO_METHODS.has(`studio_${norm}`))
    return true;
  return false;
}

// src/sso.mjs
import crypto4 from "node:crypto";
var SSO_MAX_SKEW_SECS = 300;
function decodeHeaderValue(raw) {
  const s = String(raw || "").trim();
  if (!s)
    return "";
  try {
    return decodeURIComponent(s);
  } catch {
    return s;
  }
}
function getHeader(req, name) {
  const v = req.headers[name.toLowerCase()];
  if (Array.isArray(v))
    return String(v[0] || "").trim();
  return String(v || "").trim();
}
function computeSsoSignature(secret, pluginId, ts, userId, handle, role, relation) {
  const payload = `${ts}
${pluginId}
${userId}
${handle}
${role}
${relation}`;
  return crypto4.createHmac("sha256", secret).update(payload, "utf8").digest("hex");
}
function timingSafeHexEqual(a, b) {
  const sa = String(a || "").trim().toLowerCase();
  const sb = String(b || "").trim().toLowerCase();
  if (!sa || sa.length !== sb.length)
    return false;
  try {
    return crypto4.timingSafeEqual(Buffer.from(sa, "utf8"), Buffer.from(sb, "utf8"));
  } catch {
    return false;
  }
}
function resolveRequestActor(req, repo, workspaceId) {
  const wsId = workspaceId || repo.defaultWorkspaceId();
  const ssoSecret = String(process.env.ASTMORA_APP_SSO_SECRET || "").trim();
  const pluginId = String(process.env.ASTMORA_PLUGIN_ID || "astmora-studio").trim() || "astmora-studio";
  const userId = getHeader(req, "x-astmora-user-id");
  const handle = getHeader(req, "x-astmora-user-handle");
  const displayName = decodeHeaderValue(getHeader(req, "x-astmora-user-name"));
  const avatarUrl = getHeader(req, "x-astmora-user-avatar");
  const nodeId = getHeader(req, "x-astmora-node-id");
  const deviceName = decodeHeaderValue(getHeader(req, "x-astmora-device-name"));
  const relation = (getHeader(req, "x-astmora-user-relation") || "member").toLowerCase();
  const headerRole = (getHeader(req, "x-astmora-user-role") || "member").toLowerCase();
  const tsRaw = getHeader(req, "x-astmora-auth-ts");
  const sig = getHeader(req, "x-astmora-auth-sig");
  const hasAnySsoHeader = Boolean(userId || handle || displayName || avatarUrl || tsRaw || sig || getHeader(req, "x-astmora-user-role") || getHeader(req, "x-astmora-user-relation"));
  if (!hasAnySsoHeader) {
    return repo.localActor(wsId);
  }
  if (!userId) {
    throw httpErr(401, "无效的 Astmora 免登请求（缺少用户标识）");
  }
  if (!ssoSecret) {
    throw httpErr(401, "服务端未配置 ASTMORA_APP_SSO_SECRET，拒绝未签名的免登请求头");
  }
  const ts = Number.parseInt(tsRaw, 10);
  if (!Number.isFinite(ts)) {
    throw httpErr(401, "无效的 Astmora 免登时间戳");
  }
  const nowSec = Math.floor(Date.now() / 1000);
  if (Math.abs(nowSec - ts) > SSO_MAX_SKEW_SECS) {
    throw httpErr(401, "Astmora 免登签名已过期，请刷新页面重试");
  }
  const expectedSig = computeSsoSignature(ssoSecret, pluginId, String(ts), userId, handle, headerRole, relation);
  if (!timingSafeHexEqual(sig, expectedSig)) {
    throw httpErr(401, "Astmora 免登签名校验失败");
  }
  const member = repo.upsertSsoMember(wsId, {
    id: userId,
    handle: handle || userId,
    displayName: displayName || handle || userId,
    avatarUrl,
    relation,
    defaultRole: headerRole,
    lastDevice: deviceName || nodeId.slice(0, 12) || "astmora"
  });
  const role = member.role;
  return {
    actorType: "human",
    actorId: member.id,
    actorName: member.displayName || member.handle,
    handle: member.handle,
    avatarUrl: member.avatarUrl || "",
    workspaceId: wsId,
    role,
    relation: member.relation,
    lastDevice: member.lastDevice,
    ssoAuthenticated: true,
    canWrite: role !== "viewer" && role !== "guest",
    canAdmin: role === "owner" || role === "admin",
    agentRunId: null
  };
}

// src/routes.mjs
var MIME_BY_EXT = {
  ".html": "text/html; charset=utf-8",
  ".htm": "text/html; charset=utf-8",
  ".js": "application/javascript; charset=utf-8",
  ".mjs": "application/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".jpeg": "image/jpeg",
  ".webp": "image/webp",
  ".gif": "image/gif",
  ".ico": "image/x-icon",
  ".woff": "font/woff",
  ".woff2": "font/woff2",
  ".txt": "text/plain; charset=utf-8",
  ".md": "text/markdown; charset=utf-8",
  ".pdf": "application/pdf",
  ".webm": "video/webm",
  ".mp4": "video/mp4",
  ".mp3": "audio/mpeg"
};
function guessMime(filePath) {
  const ext = path4.extname(String(filePath || "")).toLowerCase();
  return MIME_BY_EXT[ext] || "application/octet-stream";
}
function resolveAllowedOrigin(req) {
  const origin = String(req.headers.origin || "").trim();
  if (!origin)
    return "";
  try {
    const u = new URL(origin);
    const reqHost = String(req.headers.host || "").trim().toLowerCase();
    if (reqHost && u.host.toLowerCase() === reqHost)
      return origin;
    if (u.protocol === "tauri:" || u.hostname === "127.0.0.1" || u.hostname === "localhost" || u.hostname === "::1" || u.hostname.endsWith(".mora")) {
      return origin;
    }
  } catch {
    return "";
  }
  return "";
}
function corsHeadersFor(req) {
  const allowed = resolveAllowedOrigin(req);
  if (!allowed)
    return {};
  return {
    "Access-Control-Allow-Origin": allowed,
    "Access-Control-Allow-Credentials": "true",
    "Access-Control-Allow-Headers": "Content-Type, Authorization, X-Studio-Workspace",
    "Access-Control-Allow-Methods": "GET,POST,PUT,PATCH,DELETE,OPTIONS",
    Vary: "Origin"
  };
}
function sendJson(req, res, status, data) {
  const body = JSON.stringify(data);
  res.writeHead(status, {
    "Content-Type": "application/json; charset=utf-8",
    "Cache-Control": "no-store",
    ...corsHeadersFor(req)
  });
  res.end(body);
}
function readRawBody(req, maxBytes = 64 * 1024 * 1024) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    let total = 0;
    req.on("data", (c) => {
      total += c.length;
      if (total > maxBytes) {
        reject(httpErr(413, "Request body too large"));
        req.destroy();
        return;
      }
      chunks.push(c);
    });
    req.on("end", () => resolve(Buffer.concat(chunks)));
    req.on("error", reject);
  });
}
async function readJsonBody(req) {
  const buf = await readRawBody(req, 16 * 1024 * 1024);
  if (!buf.length)
    return {};
  try {
    return JSON.parse(buf.toString("utf8"));
  } catch (e) {
    throw httpErr(400, `Invalid JSON body: ${e.message}`);
  }
}
function parseMultipart(buf, contentType) {
  const m = /boundary=(?:"([^"]+)"|([^;\s]+))/i.exec(String(contentType || ""));
  if (!m)
    throw httpErr(400, "Missing multipart boundary");
  const boundary = `--${m[1] || m[2]}`;
  const bBuf = Buffer.from(boundary);
  const fields = {};
  const files = [];
  let pos = buf.indexOf(bBuf);
  while (pos >= 0) {
    const partStart = pos + bBuf.length;
    if (buf.slice(partStart, partStart + 2).toString() === "--")
      break;
    let headerStart = partStart;
    if (buf[headerStart] === 13 && buf[headerStart + 1] === 10)
      headerStart += 2;
    const headerEnd = buf.indexOf(Buffer.from(`\r
\r
`), headerStart);
    if (headerEnd < 0)
      break;
    const nextPos = buf.indexOf(bBuf, headerEnd + 4);
    if (nextPos < 0)
      break;
    let bodyEnd = nextPos;
    if (buf[bodyEnd - 2] === 13 && buf[bodyEnd - 1] === 10)
      bodyEnd -= 2;
    const headerText = buf.slice(headerStart, headerEnd).toString("utf8");
    const partBody = buf.slice(headerEnd + 4, bodyEnd);
    const disp = /content-disposition:\s*[^\r\n]+/i.exec(headerText)?.[0] || "";
    const name = /name="([^"]+)"/i.exec(disp)?.[1] || "";
    const filename = /filename="([^"]*)"/i.exec(disp)?.[1];
    const partMime = /content-type:\s*([^\r\n;]+)/i.exec(headerText)?.[1]?.trim() || "application/octet-stream";
    if (filename !== undefined) {
      files.push({ fieldName: name, filename, mimeType: partMime, bytes: partBody });
    } else if (name) {
      fields[name] = partBody.toString("utf8");
    }
    pos = nextPos;
  }
  return { fields, files };
}
function matchPath(pattern, pathname) {
  const pParts = pattern.split("/").filter(Boolean);
  const uParts = pathname.split("/").filter(Boolean);
  const params = {};
  for (let i = 0;i < pParts.length; i++) {
    const pp = pParts[i];
    if (pp.startsWith("*")) {
      params[pp.slice(1)] = uParts.slice(i).map(decodeURIComponent).join("/");
      return params;
    }
    if (i >= uParts.length)
      return null;
    if (pp.startsWith(":")) {
      params[pp.slice(1)] = decodeURIComponent(uParts[i]);
    } else if (pp !== uParts[i]) {
      return null;
    }
  }
  return uParts.length === pParts.length ? params : null;
}
function createRequestHandler({ repo, staticDir, pluginDir }) {
  const staticRoot = staticDir && fs3.existsSync(staticDir) ? fs3.realpathSync(staticDir) : null;
  const skillFileCandidates = [
    pluginDir ? path4.join(pluginDir, "SKILL.md") : null,
    staticRoot ? path4.join(path4.dirname(staticRoot), "SKILL.md") : null
  ].filter(Boolean);
  const readSkillMarkdown = () => {
    for (const p of skillFileCandidates) {
      try {
        if (fs3.existsSync(p) && fs3.statSync(p).isFile()) {
          return fs3.readFileSync(p, "utf8");
        }
      } catch {}
    }
    return [
      "# 项目管理 Studio (astmora-studio · Skill + CLI)",
      "",
      `提供 ${CLI_METHODS.length} 个产研项目管理 CLI 协同命令：`,
      "- 查看全部命令：`astmora app methods astmora-studio` 或 `GET /api/cli/methods`",
      "- 本机调用：`astmora app call astmora-studio <method> [--json '{...}']`",
      '- 在线调用：`POST /api/rpc` `{ "method": "<method>", "params": {...} }`'
    ].join(`
`);
  };
  const serveStatic = (req, res, pathname) => {
    if (!staticRoot) {
      res.writeHead(404, { "Content-Type": "text/plain; charset=utf-8" });
      res.end("Astmora Studio static UI not found.");
      return;
    }
    let rel = pathname.replace(/^\/+/, "");
    if (!rel)
      rel = "index.html";
    if (rel.includes("..")) {
      res.writeHead(400);
      res.end("Bad path");
      return;
    }
    const candidate = path4.resolve(staticRoot, rel);
    const tryFile = (filePath, cache2) => {
      if (filePath !== staticRoot && !filePath.startsWith(`${staticRoot}${path4.sep}`))
        return false;
      if (!fs3.existsSync(filePath) || !fs3.statSync(filePath).isFile())
        return false;
      const real = fs3.realpathSync(filePath);
      if (real !== staticRoot && !real.startsWith(`${staticRoot}${path4.sep}`))
        return false;
      const bytes = fs3.readFileSync(real);
      res.writeHead(200, {
        "Content-Type": guessMime(real),
        "Cache-Control": cache2
      });
      res.end(bytes);
      return true;
    };
    const cache = rel === "index.html" ? "no-cache" : rel.startsWith("assets/") ? "public, max-age=31536000, immutable" : "public, max-age=300";
    if (tryFile(candidate, cache))
      return;
    if (!rel.startsWith("assets/") && tryFile(path4.join(staticRoot, "index.html"), "no-cache"))
      return;
    res.writeHead(404, { "Content-Type": "text/plain; charset=utf-8" });
    res.end("Not found");
  };
  return async function handleRequest(req, res) {
    const rawOrigin = String(req.headers.origin || "").trim();
    const allowedOrigin = resolveAllowedOrigin(req);
    if (req.method === "OPTIONS") {
      if (rawOrigin && !allowedOrigin) {
        res.writeHead(403, { "Content-Type": "text/plain; charset=utf-8" });
        res.end("Origin not allowed");
        return;
      }
      res.writeHead(204, corsHeadersFor(req));
      res.end();
      return;
    }
    const url = new URL(req.url || "/", `http://${req.headers.host || "127.0.0.1"}`);
    const pathname = url.pathname;
    const method = (req.method || "GET").toUpperCase();
    const wsHeader = req.headers["x-studio-workspace"] || req.headers["x-astmora-workspace-id"];
    const wsId = typeof wsHeader === "string" && wsHeader.trim() ? wsHeader.trim() : undefined;
    try {
      const isMutating = method === "POST" || method === "PUT" || method === "PATCH" || method === "DELETE";
      if (isMutating && rawOrigin && !allowedOrigin && !pathname.startsWith("/api/mock/")) {
        throw httpErr(403, `拒绝来自未授权来源的跨域写请求: ${rawOrigin}`);
      }
      const isExternalWebhook = method === "POST" && (pathname.endsWith("/git-webhook") || pathname.endsWith("/ci-reports") || pathname.endsWith("/ops-webhook")) && Boolean(req.headers["x-studio-webhook-secret"] || req.headers["x-hub-signature-256"] || req.headers["x-gitlab-token"]);
      const actor = isExternalWebhook ? repo.localActor(wsId) : resolveRequestActor(req, repo, wsId);
      const runIdHeader = req.headers["x-astmora-agent-run-id"] || req.headers["x-studio-agent-run-id"];
      if (typeof runIdHeader === "string" && runIdHeader.trim()) {
        actor.agentRunId = runIdHeader.trim().slice(0, 128);
        actor.actorType = "agent";
      }
      const resolvePid = (raw) => repo.resolveProjectId(actor.workspaceId, raw);
      const isRpcPath = pathname === "/api/rpc" || pathname === "/rpc";
      if (isMutating && !actor.canWrite && pathname !== "/api/v2/notifications/read" && !isRpcPath) {
        throw httpErr(403, "当前账号为只读访客（viewer），请联系空间管理员升级为协作成员");
      }
      let m;
      if (method === "GET" && pathname === "/.well-known/astmora-plugin.json") {
        const base = `http://${req.headers.host || "127.0.0.1"}`;
        return sendJson(req, res, 200, {
          schema_version: 1,
          id: "astmora-studio",
          name: "项目管理 Studio",
          version: "5.0.0",
          category: "product",
          description: `AI 时代多人协作产研项目管理工作台（Astmora 免登 SSO · Skill + CLI · ${CLI_METHODS.length} 个命令）`,
          icon: "folder-kanban",
          health_url: "/api/health",
          skill_url: "/api/skill",
          cli_methods_url: "/api/cli/methods",
          rpc_url: "/api/rpc",
          ui_url: `${base}/?embed=1`,
          auth_type: "astmora-sso",
          capabilities: ["ui", "skill", "cli"]
        });
      }
      if (method === "GET" && (pathname === "/api/health" || pathname === "/health")) {
        const projects = repo.listProjectSummaries(actor.workspaceId);
        const totalEpics = projects.reduce((s, p) => s + p.epicCount, 0);
        const members = repo.listMembers(actor.workspaceId);
        return sendJson(req, res, 200, {
          ok: true,
          status: "online",
          service: "astmora-studio",
          version: "5.0.0",
          mode: actor.ssoAuthenticated ? "collab" : "local",
          dbBackend: "sqlite-node",
          blobBackend: repo.blobs.backendName(),
          architecture: "plugin-managed-collab-v2",
          protocol: "skill+cli",
          summary: `项目管理 Studio v5.0.0（${projects.length} 个项目 · ${totalEpics} 个迭代 · ${members.length} 位协作者 · ${CLI_METHODS.length} 个 CLI 命令）`,
          project_count: projects.length,
          epic_count: totalEpics,
          member_count: members.length,
          cli_method_count: CLI_METHODS.length,
          timestamp: nowIso()
        });
      }
      if (method === "GET" && (pathname === "/api/skill" || pathname === "/SKILL.md")) {
        const md = readSkillMarkdown();
        res.writeHead(200, {
          "Content-Type": "text/markdown; charset=utf-8",
          "Cache-Control": "no-cache",
          ...corsHeadersFor(req)
        });
        res.end(md);
        return;
      }
      if (method === "GET" && (pathname === "/api/cli/methods" || pathname === "/api/rpc" || pathname === "/rpc")) {
        return sendJson(req, res, 200, {
          ok: true,
          protocol: "skill-cli-rpc",
          app_id: "astmora-studio",
          version: "5.0.0",
          skill_url: "/api/skill",
          rpc_url: "/api/rpc",
          cli_command: "astmora app call astmora-studio <method> [--json '{...}']",
          method_count: CLI_METHODS.length,
          methods: CLI_METHODS.map((t) => ({
            name: t.name,
            description: t.description,
            inputSchema: t.inputSchema,
            readOnly: isReadOnlyStudioMethod(t.name)
          }))
        });
      }
      if (method === "GET" && pathname === "/api/events") {
        res.writeHead(200, {
          "Content-Type": "text/event-stream; charset=utf-8",
          "Cache-Control": "no-cache, no-transform",
          Connection: "keep-alive",
          ...corsHeadersFor(req)
        });
        res.write(`event: connected
data: ${JSON.stringify({ ok: true, timestamp: nowIso() })}

`);
        const onChange = (ev) => {
          if (ev?.workspaceId && ev.workspaceId !== actor.workspaceId)
            return;
          try {
            res.write(`event: studio_change
data: ${JSON.stringify(ev)}

`);
          } catch {}
        };
        repo.events.on("change", onChange);
        const timer = setInterval(() => {
          try {
            res.write(`: keepalive

`);
          } catch {}
        }, 20000);
        req.on("close", () => {
          clearInterval(timer);
          repo.events.off("change", onChange);
        });
        return;
      }
      if (method === "POST" && isRpcPath) {
        const body = await readJsonBody(req);
        const rpcMethod = String(body.method || "").trim();
        const params = body.params || {};
        if (rpcMethod === "health" || rpcMethod === "ping") {
          return sendJson(req, res, 200, {
            ok: true,
            result: { status: "online", protocol: "skill+cli", methods: CLI_METHODS.length }
          });
        }
        if (rpcMethod === "rpc.methods" || rpcMethod === "methods" || rpcMethod === "list_methods") {
          return sendJson(req, res, 200, {
            ok: true,
            result: {
              methods: CLI_METHODS.map((t) => ({
                name: t.name,
                description: t.description,
                inputSchema: t.inputSchema
              }))
            }
          });
        }
        const toolName = rpcMethod.startsWith("studio_") ? rpcMethod : `studio_${rpcMethod}`;
        if (!isReadOnlyStudioMethod(toolName) && !actor.canWrite) {
          throw httpErr(403, `当前账号为只读访客，无法执行写操作命令 \`${toolName}\``);
        }
        if (toolName === "studio_undo_agent_run" && !actor.canAdmin) {
          throw httpErr(403, "仅空间管理员可调用 studio_undo_agent_run");
        }
        const rpcActor = !isReadOnlyStudioMethod(toolName) ? {
          ...actor,
          actorType: "agent",
          agentRunId: actor.agentRunId || body.agentRunId || params.agentRunId || newId("run")
        } : actor;
        const result = await dispatchStudioTool(repo, rpcActor, toolName, params);
        return sendJson(req, res, 200, { ok: true, result });
      }
      if (m = matchPath("/api/mock/:pid/*rest", pathname)) {
        const pid = resolvePid(m.pid);
        const matched = repo.matchMockRequest(pid, method, m.rest);
        if (!matched)
          throw httpErr(404, `Mock 未命中或未开启: ${method} /${m.rest}`);
        const trimmed = String(matched.body || "").trimStart();
        const ct = trimmed.startsWith("{") || trimmed.startsWith("[") ? "application/json; charset=utf-8" : "text/plain; charset=utf-8";
        res.writeHead(matched.status, { "Content-Type": ct, ...corsHeadersFor(req) });
        res.end(matched.body);
        return;
      }
      if (method === "GET" && pathname === "/api/v2/runtime") {
        return sendJson(req, res, 200, {
          mode: actor.ssoAuthenticated ? "collab" : "local",
          dbBackend: "sqlite-node",
          blobBackend: repo.blobs.backendName(),
          defaultWorkspaceId: repo.defaultWorkspaceId(),
          version: "5.0.0",
          collabEnabled: true
        });
      }
      if (method === "GET" && (pathname === "/api/v2/auth/me" || pathname === "/api/me")) {
        return sendJson(req, res, 200, {
          actor,
          ssoAuthenticated: Boolean(actor.ssoAuthenticated),
          canWrite: Boolean(actor.canWrite),
          canAdmin: Boolean(actor.canAdmin),
          mode: actor.ssoAuthenticated ? "collab" : "local"
        });
      }
      if (method === "GET" && pathname === "/api/v2/members") {
        return sendJson(req, res, 200, { members: repo.listMembers(actor.workspaceId) });
      }
      if (method === "PATCH" && (m = matchPath("/api/v2/members/:uid/role", pathname))) {
        const body = await readJsonBody(req);
        const member = repo.updateMemberRole(actor, actor.workspaceId, m.uid, body.role);
        return sendJson(req, res, 200, { ok: true, member });
      }
      if (method === "GET" && pathname === "/api/v2/workspaces")
        return sendJson(req, res, 200, { workspaces: repo.listWorkspaces() });
      if (method === "POST" && pathname === "/api/v2/system/backup") {
        if (!actor.canAdmin)
          throw httpErr(403, "仅空间管理员可执行数据库备份");
        return sendJson(req, res, 200, { ok: true, path: repo.createBackup() });
      }
      if (method === "GET" && pathname === "/api/v2/my-work") {
        return sendJson(req, res, 200, repo.myWork(actor, { scope: url.searchParams.get("scope") || "auto" }));
      }
      if (method === "GET" && pathname === "/api/v2/notifications")
        return sendJson(req, res, 200, { notifications: repo.listNotifications(actor) });
      if (method === "POST" && pathname === "/api/v2/notifications/read") {
        const body = await readJsonBody(req);
        repo.markNotificationsRead(actor, body.id);
        return sendJson(req, res, 200, { ok: true });
      }
      if (method === "GET" && pathname === "/api/v2/search") {
        const rawPid = url.searchParams.get("projectId");
        const scopedPid = rawPid ? resolvePid(rawPid) : null;
        return sendJson(req, res, 200, {
          hits: repo.search(url.searchParams.get("q") || "", scopedPid, url.searchParams.get("limit") || 30, actor.workspaceId)
        });
      }
      if (pathname === "/api/projects") {
        if (method === "GET")
          return sendJson(req, res, 200, { projects: repo.listProjectSummaries(actor.workspaceId) });
        if (method === "POST") {
          const body = await readJsonBody(req);
          const workspace = repo.createProject(actor, body);
          return sendJson(req, res, 200, { workspace, projects: repo.listProjectSummaries(actor.workspaceId) });
        }
        if (method === "PUT") {
          const body = await readJsonBody(req);
          if (body.action === "reset")
            repo.seedDemoIfEmpty(actor);
          return sendJson(req, res, 200, { projects: repo.listProjectSummaries(actor.workspaceId) });
        }
      }
      if (m = matchPath("/api/projects/:pid", pathname)) {
        const pid = resolvePid(m.pid);
        if (method === "GET")
          return sendJson(req, res, 200, repo.getWorkspace(pid));
        if (method === "PUT") {
          const body = await readJsonBody(req);
          return sendJson(req, res, 200, repo.saveProject(actor, pid, body.project || body));
        }
        if (method === "DELETE") {
          if (!actor.canAdmin)
            throw httpErr(403, "仅空间管理员可删除项目");
          repo.deleteProject(actor, pid);
          return sendJson(req, res, 200, { projects: repo.listProjectSummaries(actor.workspaceId) });
        }
      }
      if (m = matchPath("/api/projects/:pid/epics", pathname)) {
        const pid = resolvePid(m.pid);
        if (method === "POST")
          return sendJson(req, res, 200, repo.createEpic(actor, pid, await readJsonBody(req)));
        if (method === "PUT") {
          const body = await readJsonBody(req);
          return sendJson(req, res, 200, repo.saveEpic(actor, pid, body.epic || body));
        }
        if (method === "DELETE") {
          const eid = url.searchParams.get("epicId") || "";
          return sendJson(req, res, 200, repo.deleteEpic(actor, pid, eid));
        }
      }
      if (method === "POST" && (m = matchPath("/api/projects/:pid/epics/:eid/audit", pathname))) {
        return sendJson(req, res, 200, repo.auditEpic(actor, resolvePid(m.pid), m.eid));
      }
      if (method === "POST" && pathname === "/api/v2/projects/import-bundle") {
        if (!actor.canAdmin)
          throw httpErr(403, "仅空间管理员可导入项目归档包");
        const raw = await readRawBody(req);
        const project = repo.importProjectBundle(actor, raw);
        return sendJson(req, res, 200, { ok: true, project });
      }
      if (method === "PATCH" && (m = matchPath("/api/v2/projects/:pid", pathname))) {
        const body = await readJsonBody(req);
        const ws = repo.saveProject(actor, resolvePid(m.pid), body.project || body, body.expectedVersion);
        return sendJson(req, res, 200, { project: ws.project });
      }
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/bundle", pathname))) {
        const pid = resolvePid(m.pid);
        const gz = repo.exportProjectBundle(pid);
        res.writeHead(200, {
          "Content-Type": "application/gzip",
          "Content-Disposition": `attachment; filename="${pid}.studio.json.gz"`,
          ...corsHeadersFor(req)
        });
        res.end(gz);
        return;
      }
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/readable-export", pathname))) {
        const pid = resolvePid(m.pid);
        const md = repo.exportHandoffMarkdown(pid, url.searchParams.get("epicId"));
        res.writeHead(200, {
          "Content-Type": "text/markdown; charset=utf-8",
          "Content-Disposition": `attachment; filename="${pid}-handoff.md"`,
          ...corsHeadersFor(req)
        });
        res.end(md);
        return;
      }
      const tryResolveWebhookActor = async (rawPid, sourceLabel) => {
        const rawBuf = await readRawBody(req, 8 * 1024 * 1024);
        const hasWebhookSigHeader = Boolean(req.headers["x-studio-webhook-secret"] || req.headers["x-hub-signature-256"] || req.headers["x-gitlab-token"]);
        if (hasWebhookSigHeader) {
          const v = repo.verifyWebhookSecret(rawPid, req.headers, rawBuf);
          if (!v.matched) {
            throw httpErr(401, "Webhook 签名或密钥校验失败");
          }
          return {
            pid: rawPid,
            rawBuf,
            actor: {
              actorType: "agent",
              actorId: `webhook:${sourceLabel}`,
              actorName: sourceLabel,
              handle: sourceLabel,
              workspaceId: v.workspaceId,
              role: "member",
              ssoAuthenticated: false,
              canWrite: true,
              canAdmin: false,
              agentRunId: null
            }
          };
        }
        if (!actor.canWrite)
          throw httpErr(403, "当前账号为只读访客，无法触发工程管道 Webhook");
        return { pid: resolvePid(rawPid), rawBuf, actor };
      };
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/pipeline-config", pathname))) {
        return sendJson(req, res, 200, repo.getPipelineConfig(actor, resolvePid(m.pid)));
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/pipeline-config/rotate-secret", pathname))) {
        return sendJson(req, res, 200, repo.rotateWebhookSecret(actor, resolvePid(m.pid)));
      }
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/git-links", pathname))) {
        return sendJson(req, res, 200, {
          links: repo.listGitLinks(resolvePid(m.pid), url.searchParams.get("workItemId") || null)
        });
      }
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/git-status", pathname))) {
        return sendJson(req, res, 200, repo.gitStatus(resolvePid(m.pid)));
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/git-webhook", pathname))) {
        const ctx = await tryResolveWebhookActor(m.pid, "Git Webhook");
        let payload = {};
        try {
          payload = ctx.rawBuf.length ? JSON.parse(ctx.rawBuf.toString("utf8")) : {};
        } catch {
          throw httpErr(400, "Invalid Git Webhook JSON payload");
        }
        return sendJson(req, res, 200, repo.processGitWebhook(ctx.actor, ctx.pid, payload));
      }
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/ci-reports", pathname))) {
        return sendJson(req, res, 200, {
          reports: repo.listCiReports(resolvePid(m.pid), url.searchParams.get("limit"))
        });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/ci-reports", pathname))) {
        const ctx = await tryResolveWebhookActor(m.pid, "CI Pipeline");
        const ct = String(req.headers["content-type"] || "").toLowerCase();
        let payload;
        if (ct.includes("xml")) {
          payload = {
            junitXml: ctx.rawBuf.toString("utf8"),
            suiteName: url.searchParams.get("suiteName") || undefined,
            branch: url.searchParams.get("branch") || undefined,
            commitSha: url.searchParams.get("commitSha") || undefined,
            epicId: url.searchParams.get("epicId") || undefined,
            coveragePct: url.searchParams.get("coveragePct") || undefined
          };
        } else {
          try {
            payload = ctx.rawBuf.length ? JSON.parse(ctx.rawBuf.toString("utf8")) : {};
          } catch {
            throw httpErr(400, "Invalid CI Report JSON payload");
          }
        }
        return sendJson(req, res, 200, { report: repo.ingestCiReport(ctx.actor, ctx.pid, payload) });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/ops-webhook", pathname))) {
        const ctx = await tryResolveWebhookActor(m.pid, "Ops Alert");
        let payload = {};
        try {
          payload = ctx.rawBuf.length ? JSON.parse(ctx.rawBuf.toString("utf8")) : {};
        } catch {
          throw httpErr(400, "Invalid Ops Alert JSON payload");
        }
        return sendJson(req, res, 200, repo.ingestOpsAlert(ctx.actor, ctx.pid, payload));
      }
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/metrics", pathname))) {
        return sendJson(req, res, 200, repo.getEngineeringMetrics(resolvePid(m.pid)));
      }
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/activity", pathname))) {
        return sendJson(req, res, 200, {
          events: repo.listActivity(resolvePid(m.pid), url.searchParams.get("limit"), url.searchParams.get("actorType"))
        });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/agent-runs/:runId/undo", pathname))) {
        if (!actor.canAdmin)
          throw httpErr(403, "仅空间管理员可撤销 AI Agent 运行记录");
        return sendJson(req, res, 200, { ok: true, reverted: repo.undoAgentRun(actor, resolvePid(m.pid), m.runId) });
      }
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/trash", pathname))) {
        return sendJson(req, res, 200, { items: repo.listTrash(resolvePid(m.pid)) });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/trash/restore", pathname))) {
        const body = await readJsonBody(req);
        repo.restoreTrash(actor, resolvePid(m.pid), body.entityType, body.entityId);
        return sendJson(req, res, 200, { ok: true });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/prd-blocks/reorder", pathname))) {
        const body = await readJsonBody(req);
        return sendJson(req, res, 200, {
          prdBlocks: repo.reorderPrdBlocks(actor, resolvePid(m.pid), m.eid, body.orderedIds || [])
        });
      }
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/traceability", pathname))) {
        return sendJson(req, res, 200, repo.getEpicTraceability(resolvePid(m.pid), m.eid));
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/prd-blocks", pathname))) {
        return sendJson(req, res, 200, { block: repo.upsertPrdBlock(actor, resolvePid(m.pid), m.eid, await readJsonBody(req)) });
      }
      if (method === "PATCH" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/prd-blocks/:bid/status", pathname))) {
        const body = await readJsonBody(req);
        return sendJson(req, res, 200, { block: repo.transitionPrdStatus(actor, resolvePid(m.pid), m.eid, m.bid, body.status, body.reviewNote) });
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/prd-blocks/:bid", pathname))) {
        repo.deletePrdBlock(actor, resolvePid(m.pid), m.eid, m.bid);
        return sendJson(req, res, 200, { ok: true });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/snapshots", pathname))) {
        const body = await readJsonBody(req);
        return sendJson(req, res, 200, { snapshot: repo.createSnapshot(actor, resolvePid(m.pid), m.eid, body.label, body.note) });
      }
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/changelog", pathname))) {
        const pid = resolvePid(m.pid);
        return sendJson(req, res, 200, {
          markdown: repo.generateEpicChangelog(pid, m.eid, url.searchParams.get("version") || "")
        });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/releases", pathname))) {
        return sendJson(req, res, 200, {
          release: await repo.createRelease(actor, resolvePid(m.pid), m.eid, await readJsonBody(req))
        });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/screens", pathname))) {
        const body = await readJsonBody(req);
        return sendJson(req, res, 200, { screen: repo.upsertScreen(actor, resolvePid(m.pid), m.eid, body.screen || body, body.revisionNote) });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/screens/:sid/rollback", pathname))) {
        const body = await readJsonBody(req);
        return sendJson(req, res, 200, {
          screen: repo.rollbackScreen(actor, resolvePid(m.pid), m.eid, m.sid, body.targetVersion)
        });
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/screens/:sid", pathname))) {
        repo.deleteScreen(actor, resolvePid(m.pid), m.eid, m.sid);
        return sendJson(req, res, 200, { ok: true });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/edges", pathname))) {
        return sendJson(req, res, 200, { edge: repo.upsertEdge(actor, resolvePid(m.pid), m.eid, await readJsonBody(req)) });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/pins", pathname))) {
        return sendJson(req, res, 200, { pin: repo.upsertPin(actor, resolvePid(m.pid), m.eid, await readJsonBody(req)) });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/pins/:pinId/resolve", pathname))) {
        const body = await readJsonBody(req);
        return sendJson(req, res, 200, { pin: repo.resolvePin(actor, resolvePid(m.pid), m.eid, m.pinId, body.appliedNote) });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/epics/:eid/api-specs", pathname))) {
        return sendJson(req, res, 200, { spec: repo.upsertApiSpec(actor, resolvePid(m.pid), m.eid, await readJsonBody(req)) });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/work-items/reorder", pathname))) {
        const body = await readJsonBody(req);
        return sendJson(req, res, 200, repo.reorderWorkItems(actor, resolvePid(m.pid), body.orderedIds || body.items || []));
      }
      if (m = matchPath("/api/v2/projects/:pid/work-items", pathname)) {
        const pid = resolvePid(m.pid);
        if (method === "GET") {
          return sendJson(req, res, 200, {
            workItems: repo.listWorkItems(pid, {
              epicId: url.searchParams.get("epicId"),
              cycleId: url.searchParams.get("cycleId"),
              moduleId: url.searchParams.get("moduleId"),
              itemType: url.searchParams.get("itemType")
            })
          });
        }
        if (method === "POST")
          return sendJson(req, res, 200, { workItem: repo.upsertWorkItem(actor, pid, await readJsonBody(req)) });
      }
      if (m = matchPath("/api/v2/projects/:pid/work-items/:wid", pathname)) {
        const pid = resolvePid(m.pid);
        if (method === "PATCH") {
          const body = await readJsonBody(req);
          return sendJson(req, res, 200, {
            workItem: repo.upsertWorkItem(actor, pid, { ...body.workItem || body, id: m.wid }, { expectedVersion: body.expectedVersion })
          });
        }
        if (method === "DELETE") {
          repo.deleteWorkItem(actor, pid, m.wid);
          return sendJson(req, res, 200, { ok: true });
        }
      }
      if (m = matchPath("/api/v2/projects/:pid/work-items/:wid/relations", pathname)) {
        const pid = resolvePid(m.pid);
        if (method === "GET")
          return sendJson(req, res, 200, { relations: repo.listRelations(pid, m.wid) });
        if (method === "POST") {
          const body = await readJsonBody(req);
          return sendJson(req, res, 200, { relation: repo.addRelation(actor, pid, m.wid, body.targetId, body.relationType) });
        }
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/work-items/:wid/relations/:relId", pathname))) {
        repo.deleteRelation(actor, resolvePid(m.pid), m.relId);
        return sendJson(req, res, 200, { ok: true });
      }
      if (m = matchPath("/api/v2/projects/:pid/modules", pathname)) {
        const pid = resolvePid(m.pid);
        if (method === "GET")
          return sendJson(req, res, 200, { modules: repo.listModules(pid) });
        if (method === "POST")
          return sendJson(req, res, 200, { module: repo.upsertModule(actor, pid, await readJsonBody(req)) });
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/modules/:mid", pathname))) {
        repo.deleteModule(actor, resolvePid(m.pid), m.mid);
        return sendJson(req, res, 200, { ok: true });
      }
      if (m = matchPath("/api/v2/projects/:pid/cycles", pathname)) {
        const pid = resolvePid(m.pid);
        if (method === "GET")
          return sendJson(req, res, 200, { cycles: repo.listCycles(pid) });
        if (method === "POST")
          return sendJson(req, res, 200, { cycle: repo.upsertCycle(actor, pid, await readJsonBody(req)) });
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/cycles/:cid", pathname))) {
        repo.deleteCycle(actor, resolvePid(m.pid), m.cid);
        return sendJson(req, res, 200, { ok: true });
      }
      if (m = matchPath("/api/v2/projects/:pid/cycles/:cid/retro", pathname)) {
        const pid = resolvePid(m.pid);
        if (method === "GET")
          return sendJson(req, res, 200, { retro: repo.getCycleRetro(pid, m.cid) });
        if (method === "POST") {
          return sendJson(req, res, 200, {
            retro: repo.upsertCycleRetro(actor, pid, m.cid, await readJsonBody(req))
          });
        }
      }
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/cycles/:cid/burndown", pathname))) {
        return sendJson(req, res, 200, { burndown: repo.cycleBurndown(resolvePid(m.pid), m.cid) });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/cycles/:cid/rollover", pathname))) {
        const body = await readJsonBody(req);
        return sendJson(req, res, 200, { ok: true, moved: repo.rolloverCycle(actor, resolvePid(m.pid), m.cid, body.targetCycleId) });
      }
      if (m = matchPath("/api/v2/projects/:pid/comments", pathname)) {
        const pid = resolvePid(m.pid);
        if (method === "GET")
          return sendJson(req, res, 200, { comments: repo.listComments(pid, url.searchParams.get("entityType"), url.searchParams.get("entityId")) });
        if (method === "POST")
          return sendJson(req, res, 200, { comment: repo.createComment(actor, pid, await readJsonBody(req)) });
      }
      if (m = matchPath("/api/v2/projects/:pid/intake", pathname)) {
        const pid = resolvePid(m.pid);
        if (method === "GET")
          return sendJson(req, res, 200, { intake: repo.listIntake(pid) });
        if (method === "POST")
          return sendJson(req, res, 200, { intake: repo.upsertIntake(actor, pid, await readJsonBody(req)) });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/intake/:iid/triage", pathname))) {
        return sendJson(req, res, 200, repo.triageIntake(actor, resolvePid(m.pid), m.iid, await readJsonBody(req)));
      }
      if (m = matchPath("/api/v2/projects/:pid/saved-views", pathname)) {
        const pid = resolvePid(m.pid);
        if (method === "GET")
          return sendJson(req, res, 200, { views: repo.listSavedViews(pid) });
        if (method === "POST")
          return sendJson(req, res, 200, { view: repo.upsertSavedView(actor, pid, await readJsonBody(req)) });
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/saved-views/:vid", pathname))) {
        repo.deleteSavedView(resolvePid(m.pid), m.vid);
        return sendJson(req, res, 200, { ok: true });
      }
      if (m = matchPath("/api/v2/projects/:pid/test-suites", pathname)) {
        const pid = resolvePid(m.pid);
        if (method === "GET")
          return sendJson(req, res, 200, { suites: repo.listTestSuites(pid) });
        if (method === "POST")
          return sendJson(req, res, 200, { suite: repo.upsertTestSuite(actor, pid, await readJsonBody(req)) });
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/test-suites/:sid", pathname))) {
        repo.deleteTestSuite(actor, resolvePid(m.pid), m.sid);
        return sendJson(req, res, 200, { ok: true });
      }
      if (m = matchPath("/api/v2/projects/:pid/test-cases", pathname)) {
        const pid = resolvePid(m.pid);
        if (method === "GET")
          return sendJson(req, res, 200, { testCases: repo.listTestCases(pid) });
        if (method === "POST")
          return sendJson(req, res, 200, { testCase: repo.upsertTestCase(actor, pid, await readJsonBody(req)) });
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/test-cases/:tid", pathname))) {
        repo.deleteTestCase(actor, resolvePid(m.pid), m.tid);
        return sendJson(req, res, 200, { ok: true });
      }
      if (m = matchPath("/api/v2/projects/:pid/test-plans", pathname)) {
        const pid = resolvePid(m.pid);
        if (method === "GET")
          return sendJson(req, res, 200, { plans: repo.listTestPlans(pid) });
        if (method === "POST")
          return sendJson(req, res, 200, { plan: repo.upsertTestPlan(actor, pid, await readJsonBody(req)) });
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/test-plans/:tpid", pathname))) {
        repo.deleteTestPlan(actor, resolvePid(m.pid), m.tpid);
        return sendJson(req, res, 200, { ok: true });
      }
      if (m = matchPath("/api/v2/projects/:pid/test-runs", pathname)) {
        const pid = resolvePid(m.pid);
        if (method === "GET")
          return sendJson(req, res, 200, { runs: repo.listTestRuns(pid) });
        if (method === "POST")
          return sendJson(req, res, 200, repo.createTestRun(actor, pid, await readJsonBody(req)));
      }
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/test-runs/:rid", pathname))) {
        return sendJson(req, res, 200, { results: repo.getTestRunResults(m.rid) });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/test-runs/:rid/results", pathname))) {
        return sendJson(req, res, 200, { result: repo.recordTestRunResult(actor, resolvePid(m.pid), m.rid, await readJsonBody(req)) });
      }
      if (m = matchPath("/api/v2/projects/:pid/api-environments", pathname)) {
        const pid = resolvePid(m.pid);
        if (method === "GET")
          return sendJson(req, res, 200, { environments: repo.listApiEnvironments(pid) });
        if (method === "POST")
          return sendJson(req, res, 200, { environment: repo.upsertApiEnvironment(actor, pid, await readJsonBody(req)) });
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/api-environments/:eid", pathname))) {
        repo.deleteApiEnvironment(actor, resolvePid(m.pid), m.eid);
        return sendJson(req, res, 200, { ok: true });
      }
      if (m = matchPath("/api/v2/projects/:pid/api-collections", pathname)) {
        const pid = resolvePid(m.pid);
        if (method === "GET")
          return sendJson(req, res, 200, { collections: repo.listApiCollections(pid) });
        if (method === "POST")
          return sendJson(req, res, 200, { collection: repo.upsertApiCollection(actor, pid, await readJsonBody(req)) });
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/api-collections/:cid", pathname))) {
        repo.deleteApiCollection(actor, resolvePid(m.pid), m.cid);
        return sendJson(req, res, 200, { ok: true });
      }
      if (m = matchPath("/api/v2/projects/:pid/api-requests", pathname)) {
        const pid = resolvePid(m.pid);
        if (method === "GET")
          return sendJson(req, res, 200, { requests: repo.listApiRequests(pid) });
        if (method === "POST")
          return sendJson(req, res, 200, { request: repo.upsertApiRequest(actor, pid, await readJsonBody(req)) });
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/api-requests/:rid", pathname))) {
        repo.deleteApiRequest(actor, resolvePid(m.pid), m.rid);
        return sendJson(req, res, 200, { ok: true });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/api-execute", pathname))) {
        const body = await readJsonBody(req);
        const result = await repo.executeApiRequest(actor, resolvePid(m.pid), body.request || body, body.environmentId);
        return sendJson(req, res, 200, { result });
      }
      if (m = matchPath("/api/v2/projects/:pid/api-history", pathname)) {
        const pid = resolvePid(m.pid);
        if (method === "GET") {
          return sendJson(req, res, 200, {
            history: repo.listApiHistory(pid, url.searchParams.get("limit"))
          });
        }
        if (method === "DELETE") {
          repo.clearApiHistory(actor, pid);
          return sendJson(req, res, 200, { ok: true });
        }
      }
      if (m = matchPath("/api/v2/projects/:pid/test-scenarios", pathname)) {
        const pid = resolvePid(m.pid);
        if (method === "GET")
          return sendJson(req, res, 200, { scenarios: repo.listTestScenarios(pid) });
        if (method === "POST")
          return sendJson(req, res, 200, { scenario: repo.upsertTestScenario(actor, pid, await readJsonBody(req)) });
      }
      if (method === "DELETE" && (m = matchPath("/api/v2/projects/:pid/test-scenarios/:sid", pathname))) {
        repo.deleteTestScenario(actor, resolvePid(m.pid), m.sid);
        return sendJson(req, res, 200, { ok: true });
      }
      if (method === "GET" && (m = matchPath("/api/v2/projects/:pid/automation/runs", pathname))) {
        return sendJson(req, res, 200, { runs: repo.listAutomationRuns(resolvePid(m.pid)) });
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/automation/run", pathname))) {
        const run = await repo.runAutomation(actor, resolvePid(m.pid), await readJsonBody(req));
        return sendJson(req, res, 200, { run });
      }
      if (method === "GET" && (m = matchPath("/api/v2/blobs/:sha", pathname))) {
        if (!repo.verifyBlobInWorkspace(actor.workspaceId, m.sha)) {
          throw httpErr(404, "Blob not found");
        }
        const blob = repo.blobs.get(m.sha);
        if (!blob)
          throw httpErr(404, "Blob not found");
        const dl = url.searchParams.get("download");
        const hdrs = {
          "Content-Type": blob.mimeType,
          "Cache-Control": "public, max-age=31536000, immutable",
          ...corsHeadersFor(req)
        };
        if (dl)
          hdrs["Content-Disposition"] = `attachment; filename="${encodeURIComponent(dl)}"`;
        res.writeHead(200, hdrs);
        res.end(blob.bytes);
        return;
      }
      if (method === "POST" && (m = matchPath("/api/v2/projects/:pid/drive/upload", pathname))) {
        const raw = await readRawBody(req, 64 * 1024 * 1024);
        const { fields, files } = parseMultipart(raw, req.headers["content-type"]);
        const file = files[0];
        if (!file)
          throw httpErr(400, "Missing uploaded file");
        const fname = fields.filename || file.filename || "upload.bin";
        const mime = file.mimeType && file.mimeType !== "application/octet-stream" ? file.mimeType : guessMime(fname);
        return sendJson(req, res, 200, repo.uploadDriveFile(actor, resolvePid(m.pid), {
          filename: fname,
          bytes: file.bytes,
          mimeType: mime,
          parentId: fields.parentId || null,
          note: fields.note || ""
        }));
      }
      if (m = matchPath("/api/v2/projects/:pid/attachments", pathname)) {
        const pid = resolvePid(m.pid);
        if (method === "GET") {
          return sendJson(req, res, 200, {
            attachments: repo.listAttachments(pid, url.searchParams.get("entityType") || "", url.searchParams.get("entityId") || "")
          });
        }
        if (method === "POST") {
          const body = await readJsonBody(req);
          return sendJson(req, res, 200, { attachment: repo.addAttachment(actor, pid, body.entityType, body.entityId, body.driveNodeId) });
        }
      }
      if (pathname.startsWith("/api/")) {
        return sendJson(req, res, 404, { error: `API route not found: ${method} ${pathname}` });
      }
      return serveStatic(req, res, pathname);
    } catch (err) {
      const status = Number(err?.status) || 500;
      sendJson(req, res, status, { ok: false, error: String(err?.message || err) });
    }
  };
}

// src/index.mjs
function parseArgs(argv) {
  const out = {};
  for (let i = 0;i < argv.length; i++) {
    const a = argv[i];
    if (a.startsWith("--")) {
      const eq = a.indexOf("=");
      if (eq > 0) {
        out[a.slice(2, eq)] = a.slice(eq + 1);
      } else {
        const next = argv[i + 1];
        if (next !== undefined && !next.startsWith("--")) {
          out[a.slice(2)] = next;
          i++;
        } else {
          out[a.slice(2)] = "true";
        }
      }
    }
  }
  return out;
}
var args = parseArgs(process.argv.slice(2));
var host = args.host || process.env.HOST || "127.0.0.1";
var port = Number(args.port || process.env.ASTMORA_PLUGIN_PORT || process.env.PORT || 3740);
var pluginDir = process.env.ASTMORA_PLUGIN_DIR || path5.resolve(path5.dirname(fileURLToPath(import.meta.url)), "..");
var dataDir = path5.resolve(args["data-dir"] || process.env.ASTMORA_PLUGIN_DATA_DIR || process.env.ASTMORA_STUDIO_DATA_DIR || path5.join(pluginDir, ".studio-data"));
var staticDir = args["static-dir"] || process.env.ASTMORA_STUDIO_STATIC_DIR || [path5.join(pluginDir, "ui"), path5.join(pluginDir, "web/dist")].find((d) => fs4.existsSync(path5.join(d, "index.html"))) || null;
var seedDemoEnv = args["seed-demo"] ?? process.env.ASTMORA_PLUGIN_CFG_SEED_DEMO ?? "false";
var shouldSeedDemo = String(seedDemoEnv).toLowerCase() === "true" || String(seedDemoEnv) === "1";
fs4.mkdirSync(dataDir, { recursive: true });
async function notifyAstmoraWorkflow(repo2, eventType, extraPayload = {}) {
  const baseUrl = (process.env.ASTMORA_SERVER_URL || "").trim().replace(/\/+$/, "");
  if (!baseUrl) return { sent: false, reason: "no_astmora_server_url" };
  try {
    const bodyObj = {
      event_type: eventType,
      dispatch_mode: "tactical",
      plugin_id: "astmora-studio",
      timestamp: nowIso(),
      ...extraPayload
    };
    const raw = JSON.stringify(bodyObj);
    const headers = { "Content-Type": "application/json" };
    const secret = (process.env.ASTMORA_PLUGIN_SECRET_ASTMORA_STUDIO || "").trim();
    if (secret) {
      const sig = crypto.createHmac("sha256", secret).update(raw).digest("hex");
      headers["X-Astmora-Signature-256"] = `sha256=${sig}`;
    }
    const ctrl = new AbortController();
    const t = setTimeout(() => ctrl.abort(), 4000);
    const resp = await fetch(`${baseUrl}/api/plugins/external/astmora-studio/events`, {
      method: "POST",
      headers,
      body: raw,
      signal: ctrl.signal
    });
    clearTimeout(t);
    const text = await resp.text().catch(() => "");
    return { sent: resp.ok, status: resp.status, body: text.slice(0, 240) };
  } catch (err) {
    return { sent: false, error: String(err?.message || err) };
  }
}

function attachAstmoraWorkflowBridge(repo2) {
  const recentBridgeEvents = new Map();
  const shouldEmitBridge = (eventType, projId, windowMs = 20000) => {
    const key = `${eventType}:${projId}`;
    const now = Date.now();
    const prev = recentBridgeEvents.get(key) || 0;
    if (now - prev < windowMs) return false;
    recentBridgeEvents.set(key, now);
    return true;
  };
  repo2.events.on("change", (ev) => {
    if (!ev || !ev.projectId) return;
    let proj;
    try {
      proj = repo2.db.prepare("SELECT id, name, astmora_project_id, repo_path FROM projects WHERE id = ?").get(ev.projectId);
    } catch {
      return;
    }
    if (!proj || !proj.astmora_project_id) return;
    const base = {
      studio_project_id: proj.id,
      project_name: proj.name,
      astmora_project_id: proj.astmora_project_id,
      project_slug: proj.astmora_project_id,
      repo_path: proj.repo_path || "",
      entity_type: ev.entityType,
      entity_id: ev.entityId,
      summary: ev.summary || ""
    };
    if (ev.entityType === "snapshot" && ev.action === "create") {
      if (shouldEmitBridge("prd.snapshot_frozen", proj.id, 15000)) {
        void notifyAstmoraWorkflow(repo2, "prd.snapshot_frozen", base);
      }
    } else if (ev.entityType === "prd_block" && ev.action === "update") {
      try {
        const staleScreens = repo2.db.prepare("SELECT id, title FROM screens WHERE project_id = ? AND stale = 1 AND deleted_at IS NULL").all(proj.id);
        const staleItems = repo2.db.prepare("SELECT id, title, item_type FROM work_items WHERE project_id = ? AND stale = 1 AND deleted_at IS NULL").all(proj.id);
        if ((staleScreens.length > 0 || staleItems.length > 0) && shouldEmitBridge("prd.changed_stale", proj.id, 20000)) {
          void notifyAstmoraWorkflow(repo2, "prd.changed_stale", {
            ...base,
            stale_screens: staleScreens,
            stale_work_items: staleItems
          });
        }
      } catch {}
    } else if (ev.entityType === "work_item" && (ev.action === "create" || ev.action === "update")) {
      try {
        const wi = repo2.db.prepare("SELECT id, item_type, title, status, priority FROM work_items WHERE project_id = ? AND id = ?").get(proj.id, ev.entityId);
        if (wi && wi.item_type === "bug" && (wi.status === "active" || wi.status === "confirmed" || wi.status === "todo" || wi.status === "open")) {
          const evName = ev.action === "create" ? "bug.created" : "bug.reopened";
          if (shouldEmitBridge(`${evName}:${wi.id}`, proj.id, 15000)) {
            void notifyAstmoraWorkflow(repo2, evName, {
              ...base,
              bug_id: wi.id,
              bug_title: wi.title,
              bug_status: wi.status,
              priority: wi.priority
            });
          }
        }
      } catch {}
    }
  });
}

var repo = new StudioRepo(dataDir);
var boundPort = port;
attachRepoExtensions(repo, () => boundPort);
attachAstmoraWorkflowBridge(repo);
if (shouldSeedDemo) {
  const seeded = repo.seedDemoIfEmpty(repo.localActor());
  if (seeded > 0) {
    console.log(`[astmora-studio] seeded ${seeded} demo project(s) into ${repo.dbPath}`);
  }
}
var handler = createRequestHandler({ repo, staticDir, pluginDir });
var server = http.createServer(handler);
server.listen(port, host, () => {
  const addr = server.address();
  boundPort = typeof addr === "object" && addr ? addr.port : port;
  console.log(`[astmora-studio] v5.0.0 (multi-user SSO · Skill+CLI, zero-dep) listening on http://${host}:${boundPort} | db=${repo.dbPath} | ui=${staticDir || "none"}`);
});
function shutdown() {
  server.close(() => {
    try {
      repo.db.close();
    } catch {}
    process.exit(0);
  });
  setTimeout(() => process.exit(0), 2000).unref();
}
process.on("SIGTERM", shutdown);
process.on("SIGINT", shutdown);
