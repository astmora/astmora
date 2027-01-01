import crypto from "node:crypto";

export function nowIso() {
  return new Date().toISOString();
}

export function newId(prefix = "") {
  const raw = crypto.randomUUID().replace(/-/g, "").slice(0, 14);
  return prefix ? `${prefix}-${raw}` : crypto.randomUUID();
}

export function sanitizeId(raw) {
  const trimmed = String(raw || "").trim();
  if (!trimmed) throw Object.assign(new Error("identifier cannot be empty"), { status: 400 });
  const out = trimmed
    .replace(/[^A-Za-z0-9_-]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 64);
  if (!out || out === "." || out === "..") {
    throw Object.assign(new Error(`Invalid identifier: ${raw}`), { status: 400 });
  }
  return out;
}

export function escapeHtml(s) {
  return String(s ?? "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

export function truncateChars(s, maxChars) {
  const arr = Array.from(String(s ?? ""));
  return arr.length <= maxChars ? arr.join("") : `${arr.slice(0, maxChars).join("")}…`;
}

export function parseDataUrl(dataUrl) {
  const s = String(dataUrl || "");
  if (!s.startsWith("data:")) return null;
  const idx = s.indexOf(";base64,");
  if (idx < 0) return null;
  const mime = s.slice(5, idx).trim() || "application/octet-stream";
  const buf = Buffer.from(s.slice(idx + 8).trim(), "base64");
  return { mime, buf };
}

export function defaultTokens(platform = "web-saas", brandColor = "#20744a") {
  return {
    brandColor: brandColor || "#20744a",
    brandSecondary: "#239956",
    surfaceBg: "#F4F4F4",
    cardBg: "#FFFFFF",
    textPrimary: "#1A1A1E",
    textMuted: "#6C6D76",
    radiusPx: 12.0,
    fontScale: 1.0,
    safeAreaBottom: platform === "mobile-h5" || platform === "miniapp",
  };
}

export function defaultUserRoles() {
  return [
    { name: "核心用户", permissions: ["访问主流程", "提交核心操作"] },
    { name: "管理员", permissions: ["审核配置", "查看操作日志"] },
  ];
}

export function defaultScreenStates() {
  return {
    normal: "正常数据加载态",
    empty: "暂无数据空态引导",
    loading: "骨架屏加载中",
    error: "网络异常重试兜底",
  };
}

export const HEADLESS_PLATFORMS = new Set(["cli", "api", "backend", "service", "worker", "library"]);

export function isHeadlessPlatform(platform) {
  return HEADLESS_PLATFORMS.has(String(platform || "").trim().toLowerCase());
}

export function lintPrdBlocks(blocks, screens = [], platform = "") {
  const vagueRe = /美观|好看|流畅|快速|体验好|高可用|稳定|简洁大方|合适|酌情|尽量|大约|可能|尽快/;
  const givenRe = /Given/i;
  const whenRe = /When/i;
  const thenRe = /Then/i;
  const ruleRe = /权限|校验|超时|回滚|锁|幂等|重试|快照/;
  const edgeRe = /提示|Toast|弹窗|回滚|重试|置灰/;
  const isHeadless = isHeadlessPlatform(platform);
  const screenLinkedBlockIds = new Set();
  for (const sc of screens || []) {
    for (const bid of sc?.linkedBlockIds || []) {
      if (bid) screenLinkedBlockIds.add(String(bid));
    }
  }

  const updatedBlocks = blocks.map((block) => {
    let auditNote = null;
    const hasLinkedScreen =
      isHeadless ||
      (Array.isArray(block.screenIds) && block.screenIds.length > 0) ||
      screenLinkedBlockIds.has(String(block.id));
    const text = `${block.title || ""} ${block.content || ""}`;
    if (vagueRe.test(text)) {
      const matched = text.match(vagueRe)?.[0] || "模糊词";
      auditNote = {
        severity: "medium",
        message: `检测到不可量化描述「${matched}」，研发与测试无法直接验收。`,
        suggestion: "改为可量化指标或明确交互约束（如首屏 LCP < 1.5s、标题最多 2 行省略）。",
        resolved: false,
      };
    } else if (!hasLinkedScreen) {
      auditNote = {
        severity: "high",
        message: "该 PRD 条目未绑定任何画布页面，存在 UI 漏画或开发漏实现风险。",
        suggestion: "需在 PRD 块补 screenIds，或在画布屏 linkedBlockIds 中包含本块 id，后续修改将自动触发 Stale 提醒。",
        resolved: false,
      };
    } else if ((block.content || "").trim().length < 15) {
      auditNote = {
        severity: "low",
        message: "规格描述过短（< 15 字），缺少足够上下文。",
        suggestion: "补充触发条件、边界异常与可验证的预期结果。",
        resolved: false,
      };
    } else if (
      block.kind === "acceptance" &&
      !(givenRe.test(block.content || "") && whenRe.test(block.content || "") && thenRe.test(block.content || ""))
    ) {
      auditNote = {
        severity: "medium",
        message: "验收标准未使用标准 Given / When / Then 句式，不利于自动生成测试脚本。",
        suggestion: "补齐前置条件（Given）、动作（When）与可观测结果（Then）。",
        resolved: false,
      };
    } else if (block.kind === "rule" && !ruleRe.test(block.content || "")) {
      auditNote = {
        severity: "high",
        message: "业务规则缺少异常边界或服务端强校验描述。",
        suggestion: "补充并发锁、权限校验、幂等或超时兜底逻辑。",
        resolved: false,
      };
    } else if (block.kind === "edge_case" && !edgeRe.test(block.content || "")) {
      auditNote = {
        severity: "low",
        message: "异常场景未明确给用户的界面反馈文案或降级动作。",
        suggestion: "写明具体 Toast/弹窗提示文案与重试引导。",
        resolved: false,
      };
    } else if (block.status === "draft" && block.kind === "rule") {
      auditNote = {
        severity: "medium",
        message: "该核心规则仍处于草稿态，尚未定稿确认。",
        suggestion: "评审确认后将状态切为「已定稿」，再通知 Astmora 研发 Agent 推进。",
        resolved: false,
      };
    }
    return { ...block, auditNote };
  });

  const issueCount = updatedBlocks.filter((b) => b.auditNote && !b.auditNote.resolved).length;
  const summary =
    issueCount > 0
      ? `规则体检完成：发现 ${issueCount} 处待优化项，已挂载到对应 PRD 段落（可交由 Astmora Agent 修复）。`
      : "规则体检全部通过：无空洞描述、无孤立需求，所有条目符合交付规范！";
  return { updatedBlocks, issueCount, summary };
}

export function buildFallbackLiveHtml(title, route, summary, viewport, customSections, linkedBlocks, extraInstruction) {
  const isDesktop = viewport === "desktop";
  const linked = linkedBlocks || [];
  const rulesHtml = linked
    .slice(0, 3)
    .map(
      (b, idx) => `
      <div class="rule-row" data-inspect="rule-item-${idx + 1}">
        <span class="rule-badge">${escapeHtml(b.id)}</span>
        <div class="rule-body">
          <div class="rule-title">${escapeHtml(b.title)}</div>
          <div class="rule-desc">${escapeHtml(truncateChars(b.content, 68))}</div>
        </div>
        <button class="mini-btn" onclick="window.__studioToast('已校验规则 ${escapeHtml(b.id)}')">验测</button>
      </div>`
    )
    .join("");

  const sections = customSections || [];
  const sectionHtml = sections
    .map((sec, idx) => {
      const kind = sec.type || sec.kind || "";
      if (kind === "search") {
        return `<div class="search-box" data-inspect="search-bar-${idx}"><span style="opacity:.55">🔍</span><input placeholder="${escapeHtml(sec.title)}" oninput="window.__studioFilter(this.value)" /><button class="pill-btn" onclick="window.__studioToast('已执行搜索')">搜索</button></div>`;
      }
      if (kind === "stats") {
        const items = sec.items || ["待处理 6", "处理中 12", "已完成 38"];
        const cards = items
          .map((it, j) => {
            const [label, num] = String(it).split(/\s+/);
            return `<div class="stat-card" data-inspect="kpi-card-${j}"><div class="stat-val">${escapeHtml(num || String((j + 1) * 7))}</div><div class="stat-label">${escapeHtml(label || it)}</div></div>`;
          })
          .join("");
        return `<div class="stats-grid" data-inspect="kpi-grid-${idx}">${cards}</div>`;
      }
      if (kind === "banner") {
        return `<div class="hero-banner" data-inspect="hero-banner-${idx}"><div class="hero-title">${escapeHtml(sec.title)}</div>${sec.subtitle ? `<div class="hero-sub">${escapeHtml(sec.subtitle)}</div>` : ""}</div>`;
      }
      if (kind === "form") {
        const fields = sec.items || ["业务标题（必填）", "优先级 / 类型", "详细规则说明"];
        return `<div class="card" data-inspect="form-card-${idx}"><div class="card-title">${escapeHtml(sec.title)}</div>${fields
          .map(
            (f, j) =>
              `<label class="field-group" data-inspect="form-field-${j}"><span>${escapeHtml(f)}</span><input type="text" placeholder="请输入${escapeHtml(f)}..." /></label>`
          )
          .join("")}</div>`;
      }
      if (kind === "list" || kind === "grid") {
        const items = sec.items || ["高优核心业务条目 #01", "边界异常复核条目 #02", "已完成归档条目 #03"];
        const cls = kind === "grid" ? "two-col" : "list-stack";
        return `<div class="card" data-inspect="list-card-${idx}"><div class="card-head"><span class="card-title">${escapeHtml(sec.title)}</span><span class="chip">${items.length} 项</span></div><div class="${cls}">${items
          .map(
            (it, j) =>
              `<div class="list-item" data-filter-item data-inspect="list-item-${j}" onclick="window.__studioToast('打开：${escapeHtml(it)}')"><div class="item-main">${escapeHtml(it)}</div><span class="item-arrow">›</span></div>`
          )
          .join("")}</div></div>`;
      }
      if (kind === "cta") {
        return `<button class="primary-cta" data-inspect="primary-cta-${idx}" onclick="window.__studioToast('已触发：${escapeHtml(sec.title)}')">${escapeHtml(sec.title)}</button>`;
      }
      return "";
    })
    .join("");

  const noteBlock = extraInstruction
    ? `<div class="rev-banner" data-inspect="ai-revision-note">✨ 最新修订：${escapeHtml(extraInstruction)}</div>`
    : "";
  const mainBody =
    sectionHtml ||
    `<div class="hero-banner" data-inspect="screen-summary"><div class="hero-title">${escapeHtml(title)}</div><div class="hero-sub">${escapeHtml(summary || "由结构化 PRD 驱动生成")}</div></div>`;
  const linkedCard = rulesHtml
    ? `<section class="card" data-inspect="linked-prd-card"><div class="card-head"><span class="card-title">本页承载的 PRD 规则</span><span class="chip">实时联动</span></div>${rulesHtml}</section>`
    : "";

  const vpLabel = isDesktop ? "Desktop 1440" : "Mobile 375";
  const topPad = isDesktop ? "16px 24px" : "14px 14px 12px";
  const topSize = isDesktop ? "17px" : "15px";
  const bodyPad = isDesktop ? "20px 24px" : "12px";
  const bodyMax = isDesktop ? "max-width: 960px; width: 100%; margin: 0 auto;" : "";

  return `<div class="studio-app ${isDesktop ? "is-desktop" : "is-mobile"}">
  <style>
    .studio-app { min-height: 100%; display: flex; flex-direction: column; background: var(--studio-surface, #f7f8fa); color: var(--studio-text, #111827); font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif; font-size: calc(13px * var(--studio-font-scale, 1)); }
    .top-bar { background: var(--studio-card, #ffffff); color: var(--studio-text, #111827); border-bottom: 1px solid rgba(15,23,42,.08); padding: ${topPad}; display: flex; align-items: center; justify-content: space-between; gap: 12px; }
    .top-title-row { display: flex; align-items: center; gap: 8px; }
    .brand-dot { width: 8px; height: 8px; border-radius: 999px; background: var(--studio-brand, #20744a); box-shadow: 0 0 0 3px rgba(32,116,74,.14); flex-shrink: 0; }
    .top-title { font-weight: 700; font-size: ${topSize}; letter-spacing: -0.01em; }
    .top-route { font-size: 11px; color: var(--studio-muted, #6b7280); font-family: ui-monospace, SFMono-Regular, monospace; margin-top: 2px; }
    .top-pill { background: rgba(32,116,74,.1); color: var(--studio-brand, #20744a); border: 1px solid rgba(32,116,74,.2); padding: 3px 10px; border-radius: 999px; font-size: 10.5px; font-weight: 600; }
    .tab-strip { background: var(--studio-card, #ffffff); border-bottom: 1px solid rgba(15,23,42,.07); padding: 6px 14px; display: flex; gap: 6px; }
    .tab-btn { border: 0; background: transparent; padding: 5px 11px; border-radius: 8px; font-size: 11.5px; color: var(--studio-muted, #6b7280); cursor: pointer; font-weight: 500; transition: background .15s, color .15s; }
    .tab-btn.active { background: rgba(32,116,74,.1); color: var(--studio-brand, #20744a); font-weight: 600; }
    .body-wrap { flex: 1; padding: ${bodyPad}; display: flex; flex-direction: column; gap: 12px; ${bodyMax} }
    .search-box { background: var(--studio-card, #fff); border-radius: 10px; padding: 6px 8px 6px 12px; display: flex; align-items: center; gap: 8px; border: 1px solid rgba(15,23,42,.1); }
    .search-box input { flex: 1; border: 0; outline: none; background: transparent; font-size: 12.5px; color: inherit; }
    .pill-btn { border: 0; background: var(--studio-brand, #20744a); color: #fff; border-radius: 9px; padding: 6px 13px; font-size: 11.5px; font-weight: 600; cursor: pointer; box-shadow: 0 2px 6px rgba(32,116,74,.22); }
    .stats-grid { display: grid; grid-template-columns: repeat(3, 1fr); gap: 10px; }
    .stat-card { background: var(--studio-card, #fff); border-radius: var(--studio-radius, 12px); padding: 12px; text-align: left; border: 1px solid rgba(15,23,42,.07); box-shadow: 0 1px 2px rgba(15,23,42,.04); }
    .stat-val { font-size: 19px; font-weight: 800; color: var(--studio-text, #111827); letter-spacing: -0.02em; }
    .stat-label { font-size: 11px; color: var(--studio-muted, #6b7280); margin-top: 3px; }
    .hero-banner { background: linear-gradient(135deg, rgba(32,116,74,.08), rgba(16,185,129,.04)); color: var(--studio-text, #111827); border: 1px solid rgba(32,116,74,.18); border-radius: var(--studio-radius, 12px); padding: 14px 16px; }
    .hero-title { font-weight: 700; font-size: 14px; color: var(--studio-text, #111827); }
    .hero-sub { font-size: 12px; color: var(--studio-muted, #4b5563); margin-top: 4px; line-height: 1.5; }
    .rev-banner { background: #ecfdf5; color: #047857; border: 1px solid rgba(16,185,129,.25); border-radius: var(--studio-radius, 12px); padding: 8px 12px; font-size: 11.5px; font-weight: 600; }
    .card { background: var(--studio-card, #fff); border-radius: var(--studio-radius, 12px); padding: 14px; border: 1px solid rgba(15,23,42,.07); box-shadow: 0 1px 3px rgba(15,23,42,.04); display: flex; flex-direction: column; gap: 10px; }
    .card-head { display: flex; align-items: center; justify-content: space-between; }
    .card-title { font-weight: 700; font-size: 12.5px; color: var(--studio-text, #111827); }
    .chip { font-size: 10.5px; padding: 2px 8px; border-radius: 999px; background: rgba(15,23,42,.05); color: var(--studio-muted, #6b7280); font-weight: 500; }
    .list-stack { display: flex; flex-direction: column; gap: 7px; }
    .two-col { display: grid; grid-template-columns: repeat(2, 1fr); gap: 8px; }
    .list-item { padding: 10px 12px; border-radius: 9px; background: var(--studio-surface, #f8fafc); border: 1px solid rgba(15,23,42,.06); display: flex; align-items: center; justify-content: space-between; gap: 8px; cursor: pointer; font-size: 12px; font-weight: 500; }
    .item-arrow { color: var(--studio-muted, #9ca3af); font-size: 14px; }
    .field-group { display: flex; flex-direction: column; gap: 4px; font-size: 11.5px; color: var(--studio-muted, #6b7280); }
    .field-group input { border: 1px solid rgba(15,23,42,.12); border-radius: 9px; padding: 8px 10px; font-size: 12.5px; outline: none; color: var(--studio-text, #111827); background: #fff; }
    .rule-row { display: flex; align-items: center; gap: 8px; padding: 9px; border-radius: 9px; background: var(--studio-surface, #f8fafc); border: 1px solid rgba(15,23,42,.05); }
    .rule-badge { font-family: ui-monospace, monospace; font-size: 10px; font-weight: 700; color: var(--studio-brand, #20744a); background: rgba(32,116,74,.1); padding: 2px 6px; border-radius: 6px; flex-shrink: 0; }
    .rule-body { flex: 1; min-width: 0; }
    .rule-title { font-size: 11.5px; font-weight: 600; }
    .rule-desc { font-size: 10.5px; color: var(--studio-muted, #6b7280); margin-top: 2px; }
    .mini-btn { border: 1px solid rgba(15,23,42,.12); background: #fff; border-radius: 7px; padding: 4px 8px; font-size: 10.5px; cursor: pointer; }
    .primary-cta { border: 0; background: var(--studio-brand, #20744a); color: #fff; border-radius: 10px; padding: 10px 16px; font-size: 12.5px; font-weight: 600; cursor: pointer; width: 100%; box-shadow: 0 4px 12px rgba(32,116,74,.22); }
    .footer-bar { background: var(--studio-card, #fff); border-top: 1px solid rgba(15,23,42,.07); padding: 10px 16px var(--studio-safe-bottom, 14px); display: flex; align-items: center; justify-content: space-between; font-size: 11.5px; color: var(--studio-muted, #6b7280); }
    #studio-toast { position: fixed; left: 50%; bottom: 26px; transform: translateX(-50%); background: rgba(17,24,39,.92); color: #fff; font-size: 11.5px; padding: 7px 14px; border-radius: 999px; display: none; z-index: 99; white-space: nowrap; }
  </style>
  <header class="top-bar" data-inspect="screen-header">
    <div><div class="top-title-row"><span class="brand-dot"></span><div class="top-title">${escapeHtml(title)}</div></div><div class="top-route">${escapeHtml(route)} · ${vpLabel}</div></div>
    <span class="top-pill">交互原型</span>
  </header>
  <nav class="tab-strip" data-inspect="screen-tabs">
    <button class="tab-btn active" onclick="window.__studioTab(this, 'main')">主视图</button>
    <button class="tab-btn" onclick="window.__studioTab(this, 'rules')">规则 (${linked.length})</button>
    <button class="tab-btn" onclick="window.__studioTab(this, 'states')">多状态</button>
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

export function deriveTestCasesFromPrd(projectId, epicId, blocks, existingCases) {
  const existingLinked = new Set((existingCases || []).map((c) => c.linkedBlockId).filter(Boolean));
  let nextNum = (existingCases || []).length + 1;
  const givenRe = /Given\s*[:：]?\s*([^；;\n]+?)(?=(?:[；;\n]|When|$))/i;
  const whenRe = /When\s*[:：]?\s*([^；;\n]+?)(?=(?:[；;\n]|Then|$))/i;
  const thenRe = /Then\s*[:：]?\s*([^\n]+)/i;

  const out = [];
  for (const b of blocks || []) {
    if (!["acceptance", "edge_case", "rule"].includes(b.kind)) continue;
    if (existingLinked.has(b.id)) continue;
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
      linkedScreenId: (b.screenIds && b.screenIds[0]) || null,
      linkedApiRequestId: null,
      precondition: g ? g[1].trim() : "已进入对应业务页面并具备合法测试账号",
      steps: w
        ? [w[1].trim(), "检查界面展示、接口返回值与数据库状态"]
        : [`触发场景：${b.title}`, `核对规则：${truncateChars(content, 60)}`],
      expected: t ? t[1].trim() : content,
      status: "untested",
      lastRunner: null,
      lastRunAt: null,
      version: 1,
      deletedAt: null,
    });
  }
  return out;
}

export function computeGateMetrics(prdBlocks, workItems, testCases, latestCi = null) {
  const prds = prdBlocks || [];
  const prdApprovedRatio = prds.length
    ? Math.round((prds.filter((b) => b.status === "approved").length / prds.length) * 100)
    : 100;
  const stories = (workItems || []).filter((w) => w.itemType === "story" || w.itemType === "task");
  const storyDoneRatio = stories.length
    ? Math.round((stories.filter((s) => s.status === "done").length / stories.length) * 100)
    : 100;
  const tcs = testCases || [];
  const testPassRatio = tcs.length
    ? Math.round((tcs.filter((t) => t.status === "passed").length / tcs.length) * 100)
    : 100;
  const openBugs = (workItems || []).filter((w) => w.itemType === "bug" && w.status !== "closed");
  const openBlockerBugs = openBugs.filter((b) => b.severity === "blocker" || b.severity === "critical").length;
  const latestCiPassRatio =
    latestCi && latestCi.totalCount > 0
      ? Math.round((latestCi.passedCount / latestCi.totalCount) * 100)
      : latestCi
      ? latestCi.status === "passed"
        ? 100
        : 0
      : null;
  return {
    prdApprovedRatio,
    storyDoneRatio,
    testPassRatio,
    openBlockerBugs,
    openTotalBugs: openBugs.length,
    latestCiStatus: latestCi?.status || null,
    latestCiPassRatio,
    latestCiCoveragePct: latestCi?.coveragePct ?? null,
  };
}

export function extractWorkItemRefs(text) {
  const src = String(text || "");
  const closingRefs = new Set();
  const mentionRefs = new Set();
  const closeRe =
    /(?:fix(?:es|ed)?|close[sd]?|resolve[sd]?|修复|解决|关闭)\s*(?:#|\[)?([A-Z]{2,6}-[A-Za-z0-9_-]+)\]?/gi;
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
    closingRefs: Array.from(closingRefs),
  };
}

function decodeXmlEntities(s) {
  return String(s || "")
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&quot;/g, '"')
    .replace(/&apos;/g, "'")
    .replace(/&amp;/g, "&");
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

export function parseJunitXml(xmlText) {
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
    if (Number.isFinite(tSec) && tSec >= 0) durationSec += tSec;
    const fullName = attrs.classname ? `${attrs.classname} :: ${attrs.name || "case"}` : attrs.name || `case-${totalCount}`;

    const failMatch = inner.match(/<(?:failure|error)\b([^>]*)>([\s\S]*?)<\/(?:failure|error)>/i) ||
      inner.match(/<(?:failure|error)\b([^>]*)\/>/i);
    if (failMatch) {
      failedCount += 1;
      const fAttrs = parseXmlAttrs(failMatch[1]);
      const msg = fAttrs.message || decodeXmlEntities((failMatch[2] || "").trim()).slice(0, 400) || "Assertion failed";
      failedTests.push({ name: fullName, message: msg });
    } else if (/<skipped\b/i.test(inner)) {
      skippedCount += 1;
    }
  }

  // Fallback to testsuite summary attributes if no individual <testcase> tags were emitted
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
    failedTests,
  };
}

export function buildReleaseChangelogMarkdown({ project, epic, workItems, gitLinks, latestCi, version }) {
  const doneStories = (workItems || []).filter(
    (w) => (w.itemType === "story" || w.itemType === "task") && w.status === "done"
  );
  const fixedBugs = (workItems || []).filter(
    (w) => w.itemType === "bug" && (w.status === "resolved" || w.status === "closed")
  );
  const approvedPrds = (epic?.prdBlocks || []).filter((b) => b.status === "approved");
  const mergedPrs = (gitLinks || []).filter((g) => g.linkType === "pr");

  const lines = [
    `## ${version || "vNext"} — ${epic?.name || project?.name || "迭代发布"} (${nowIso().slice(0, 10)})`,
    "",
  ];
  if (doneStories.length > 0) {
    lines.push("### ✨ 新增功能与任务交付");
    for (const st of doneStories) {
      lines.push(`- **${st.id}** ${st.title}${st.assignee ? ` (@${st.assignee})` : ""}`);
    }
    lines.push("");
  }
  if (fixedBugs.length > 0) {
    lines.push("### 🐛 缺陷修复");
    for (const b of fixedBugs) {
      lines.push(`- **${b.id}** [${b.severity || "major"}] ${b.title}`);
    }
    lines.push("");
  }
  if (approvedPrds.length > 0) {
    lines.push("### 📄 已定稿规格与技术方案");
    for (const p of approvedPrds) {
      lines.push(`- **${p.id}** (${p.kind}) ${p.title}`);
    }
    lines.push("");
  }
  if (mergedPrs.length > 0) {
    lines.push("### 🔗 关联 PR / 代码变更");
    for (const pr of mergedPrs.slice(0, 20)) {
      lines.push(`- [${pr.refId}] ${pr.title || pr.branch} (${pr.status})${pr.url ? ` — ${pr.url}` : ""}`);
    }
    lines.push("");
  }
  if (latestCi) {
    const passPct = latestCi.totalCount > 0 ? Math.round((latestCi.passedCount / latestCi.totalCount) * 100) : 100;
    const covPart = latestCi.coveragePct !== null && latestCi.coveragePct !== undefined ? ` · 覆盖率 ${latestCi.coveragePct}%` : "";
    lines.push("### 🧪 CI 质量摘要");
    lines.push(
      `- ${latestCi.suiteName}: **${latestCi.status.toUpperCase()}** (${latestCi.passedCount}/${latestCi.totalCount}, ${passPct}%${covPart})`
    );
    lines.push("");
  }
  if (lines.length <= 2) {
    lines.push("- 本次版本尚无标记为已完成的工作项或已修复缺陷。");
  }
  return lines.join("\n").trim();
}

export function matchParameterizedPath(patternPath, actualPath) {
  const pSegs = String(patternPath || "").split("?")[0].split("/").filter(Boolean);
  const aSegs = String(actualPath || "").split("?")[0].split("/").filter(Boolean);
  if (pSegs.length !== aSegs.length) return null;
  const params = {};
  let paramCount = 0;
  for (let i = 0; i < pSegs.length; i++) {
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

export function exportEpicHandoffMarkdown(project, epic) {
  const lines = [];
  lines.push(`# ${project.name} — ${epic.name}`, "");
  let metaLine = `> 项目 ID：\`${project.id}\` | 迭代 ID：\`${epic.id}\``;
  if (project.astmoraProjectId) metaLine += ` | Astmora 项目：\`${project.astmoraProjectId}\``;
  if (project.repoPath) metaLine += ` | 代码仓：\`${project.repoPath}\``;
  lines.push(metaLine);
  lines.push(`> ${epic.summary || project.tagline}`, "");

  lines.push("## 1. 目标与非目标（Non-Goals）");
  for (const g of epic.goals || []) lines.push(`- ✅ ${g}`);
  for (const ng of epic.nonGoals || []) lines.push(`- ❌ ${ng}`);
  lines.push("");

  lines.push("## 2. 项目级 Design Tokens（全迭代共用）", "```json", JSON.stringify(project.tokens, null, 2), "```", "");
  lines.push("## 3. 核心状态机", "```mermaid", epic.stateMachineMermaid || "", "```", "");

  lines.push("## 4. 结构化 PRD 规范");
  for (const b of epic.prdBlocks || []) {
    const scr = (b.screenIds || []).length ? b.screenIds.join(", ") : "无";
    lines.push(`- **[${b.id}] (${b.priority} / ${b.kind} / ${b.status}) ${b.title}**\n  - 说明：${b.content}\n  - 关联页面：${scr}`);
  }
  lines.push("");

  lines.push("## 5. 页面清单与跳转流");
  for (const s of epic.screens || []) {
    const stale = s.stale ? " · ⚠️ 待同步" : "";
    lines.push(`- **${s.title}** (\`${s.route}\` · ${s.viewport}${stale})：${s.summary} | 关联规则：${(s.linkedBlockIds || []).join(", ")}`);
  }
  lines.push("", "### 页面跳转关系");
  for (const e of epic.edges || []) lines.push(`- \`${e.source}\` ──(${e.label})──▶ \`${e.target}\``);
  lines.push("");

  lines.push("## 6. 后端接口契约（OpenAPI 摘要）");
  for (const a of epic.apiSpecs || []) {
    lines.push(
      `### \`${a.method} ${a.path}\` — ${a.summary}\n- 幂等：${a.idempotent ? "是" : "否"} | 鉴权：${a.authRequired ? "是" : "否"}\n\`\`\`\n${a.requestExample}\n\`\`\`\n\`\`\`json\n${a.responseExample}\n\`\`\``
    );
  }
  lines.push("");

  lines.push("## 7. 研发 Story 拆解");
  for (const st of epic.stories || []) {
    const stale = st.stale ? " / ⚠️ 上游已变" : "";
    lines.push(`### [${st.id}] (${st.role} / ${st.status} / ${st.assignee}${stale}) ${st.title}`);
    for (const c of st.checklist || []) lines.push(`- [ ] ${c}`);
  }
  lines.push("");

  lines.push("## 8. 测试用例与活跃 Bug");
  for (const tc of epic.testCases || []) lines.push(`- **[${tc.id}] (${tc.status}) ${tc.title}** — 预期：${tc.expected}`);
  for (const bug of (epic.bugs || []).filter((b) => b.status !== "closed")) {
    lines.push(`- 🐞 **[${bug.id}] (${bug.severity} / ${bug.status}) ${bug.title}** — 经办：${bug.assignee}`);
  }
  return lines.join("\n");
}

export function substituteVars(raw, vars) {
  if (!raw) return "";
  return String(raw).replace(/\{\{\s*([^}]+?)\s*\}\}/g, (_, key) => {
    const k = key.trim();
    if (k === "$timestamp") return String(Math.floor(Date.now() / 1000));
    if (k === "$isoTimestamp") return new Date().toISOString();
    if (k === "$uuid") return crypto.randomUUID();
    if (k === "$randomInt") return String(Math.floor(Math.random() * 10000));
    if (vars && Object.prototype.hasOwnProperty.call(vars, k)) return String(vars[k] ?? "");
    return `{{${k}}}`;
  });
}

export function evalJsonPath(obj, expr) {
  if (obj === null || obj === undefined) return { found: false, value: undefined };
  let clean = String(expr || "").trim();
  if (clean.startsWith("$.")) clean = clean.slice(2);
  else if (clean === "$") return { found: true, value: obj };
  else if (clean.startsWith("$")) clean = clean.slice(1);
  if (!clean) return { found: true, value: obj };

  const tokens = [];
  const re = /([^.[\]]+)|\[(\d+|['"][^'"]+['"])\]/g;
  let m;
  while ((m = re.exec(clean)) !== null) {
    if (m[1] !== undefined) tokens.push(m[1]);
    else if (m[2] !== undefined) {
      const idx = m[2];
      tokens.push(/^['"]/.test(idx) ? idx.slice(1, -1) : Number(idx));
    }
  }
  let cur = obj;
  for (const tok of tokens) {
    if (cur === null || cur === undefined || typeof cur !== "object") return { found: false, value: undefined };
    if (!(tok in cur)) return { found: false, value: undefined };
    cur = cur[tok];
  }
  return { found: true, value: cur };
}

export function evaluateAssertions(assertions, { statusCode, durationMs, bodyText, bodyJson }) {
  const results = [];
  for (const a of assertions || []) {
    if (a.enabled === false) continue;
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
      actual = jp.found ? (typeof jp.value === "object" ? JSON.stringify(jp.value) : String(jp.value)) : "<not found>";
      message = passed ? `JSONPath ${target} 存在` : `JSONPath ${target} 不存在`;
    } else if (kind === "json_path_equals") {
      const jp = evalJsonPath(bodyJson, target);
      actual = jp.found ? (typeof jp.value === "object" ? JSON.stringify(jp.value) : String(jp.value)) : "<not found>";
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
      message,
    });
  }
  return results;
}
