import type { CustomSection, PrdBlock, ScreenStates } from "@/types";

function esc(raw: string): string {
  return String(raw || "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

/**
 * Compile visual builder sections (CustomSection[]) into an interactive,
 * Design-Token-driven, data-inspect-annotated HTML prototype.
 * Enables non-technical PMs & designers to visually construct prototypes without writing raw HTML.
 */
export function compileVisualSectionsToHtml(
  title: string,
  route: string,
  viewport: "mobile" | "desktop",
  sections: CustomSection[]
): string {
  const pad = viewport === "desktop" ? "20px" : "12px";
  const bodyChunks = sections.map((sec, idx) => {
    const key = esc(sec.id || `sec-${idx}`);
    const secTitle = esc(sec.title || "未命名区块");
    const sub = esc(sec.subtitle || "");
    const badge = esc(sec.badge || "");
    const items = (sec.items ?? []).filter((x) => x.trim());

    if (sec.type === "hero") {
      return `<header class="vb-hero" data-inspect="hero-${key}">
        <div class="vb-row">
          <div><h1 class="vb-h1">${secTitle}</h1>${sub ? `<div class="vb-hero-sub">${sub}</div>` : ""}</div>
          ${badge ? `<span class="vb-hero-badge">${badge}</span>` : ""}
        </div>
      </header>`;
    }
    if (sec.type === "kpi") {
      const kpiCards = (items.length ? items : ["活跃指标: 98.5%", "转化率: 42.1%", "耗时: 120ms"])
        .map((it) => {
          const [lbl, val] = it.includes(":") || it.includes("：")
            ? it.split(/[:：]/, 2)
            : [it, "—"];
          return `<div class="vb-kpi"><div class="vb-muted">${esc(lbl.trim())}</div><div class="vb-kpi-val">${esc((val || "—").trim())}</div></div>`;
        })
        .join("");
      return `<section class="vb-kpi-grid" data-inspect="kpi-${key}">${kpiCards}</section>`;
    }
    if (sec.type === "search") {
      const tags = (items.length ? items : ["全部", "进行中", "已完成"])
        .map(
          (t, i) =>
            `<button type="button" class="vb-pill${i === 0 ? " active" : ""}" onclick="vbSelectPill(this)">${esc(t)}</button>`
        )
        .join("");
      return `<section class="vb-card vb-search-bar" data-inspect="search-${key}">
        <input class="vb-input" placeholder="${sub || "输入关键词实时筛选..."}" oninput="vbFilterCards(this.value)" />
        <div class="vb-pills">${tags}</div>
      </section>`;
    }
    if (sec.type === "form") {
      const fields = (items.length ? items : ["名称 *", "类型", "备注说明"])
        .map(
          (f) =>
            `<label class="vb-field"><span>${esc(f)}</span><input class="vb-input" placeholder="请输入${esc(f.replace(/\*/g, "").trim())}" /></label>`
        )
        .join("");
      return `<section class="vb-card" data-inspect="form-${key}">
        <div class="vb-card-head"><strong>${secTitle}</strong>${badge ? `<span class="vb-tag">${badge}</span>` : ""}</div>
        ${sub ? `<p class="vb-muted" style="margin:0 0 10px">${sub}</p>` : ""}
        <div class="vb-form-grid">${fields}</div>
      </section>`;
    }
    if (sec.type === "list") {
      const rows = (items.length ? items : ["业务记录示例 #1", "业务记录示例 #2", "业务记录示例 #3"])
        .map(
          (it, i) =>
            `<div class="vb-list-row" data-vb-row="1"><div><strong>${esc(it)}</strong><div class="vb-muted" style="font-size:11px">记录 #${i + 1} · 可点击体验交互</div></div><button type="button" class="vb-mini-btn" data-toast="已选中：${esc(it)}" onclick="vbToast(this.dataset.toast)">查看</button></div>`
        )
        .join("");
      return `<section class="vb-card" data-inspect="list-${key}">
        <div class="vb-card-head"><strong>${secTitle}</strong>${badge ? `<span class="vb-tag">${badge}</span>` : ""}</div>
        ${sub ? `<p class="vb-muted" style="margin:0 0 8px">${sub}</p>` : ""}
        <div class="vb-list">${rows}</div>
      </section>`;
    }
    if (sec.type === "checklist") {
      const checks = (items.length ? items : ["主流程正常校验通过", "异常与边界兜底提示完整"])
        .map(
          (it) =>
            `<label class="vb-check"><input type="checkbox" onchange="vbToast('已更新勾选状态')" /><span>${esc(it)}</span></label>`
        )
        .join("");
      return `<section class="vb-card" data-inspect="checklist-${key}">
        <div class="vb-card-head"><strong>${secTitle}</strong>${badge ? `<span class="vb-tag">${badge}</span>` : ""}</div>
        <div class="vb-checks">${checks}</div>
      </section>`;
    }
    if (sec.type === "cta") {
      const primaryText = items[0] || secTitle || "确认提交";
      const secText = items[1] || "";
      return `<footer class="vb-cta" data-inspect="cta-${key}">
        ${secText ? `<button type="button" class="vb-btn-sec" data-toast="${esc(secText)}" onclick="vbToast(this.dataset.toast)">${esc(secText)}</button>` : ""}
        <button type="button" class="vb-btn-pri" data-toast="✓ 已触发「${esc(primaryText)}」" onclick="vbToast(this.dataset.toast)">${esc(primaryText)}</button>
      </footer>`;
    }
    // default: info / rule card
    const bullets = items.map((it) => `<li>${esc(it)}</li>`).join("");
    return `<section class="vb-card" data-inspect="card-${key}">
      <div class="vb-card-head"><strong>${secTitle}</strong>${badge ? `<span class="vb-tag">${badge}</span>` : ""}</div>
      ${sub ? `<p class="vb-muted" style="margin:4px 0 8px">${sub}</p>` : ""}
      ${bullets ? `<ul class="vb-ul">${bullets}</ul>` : ""}
    </section>`;
  });

  const hasHero = sections.some((s) => s.type === "hero");
  const defaultHeader = hasHero
    ? ""
    : `<header class="vb-hero" data-inspect="page-header">
        <div class="vb-row">
          <div><h1 class="vb-h1">${esc(title)}</h1><div class="vb-hero-sub">${esc(route)}</div></div>
        </div>
      </header>`;

  return `<style>
  .vb-app { min-height: 100vh; display: flex; flex-direction: column; background: var(--studio-surface); color: var(--studio-text); }
  .vb-hero { background: linear-gradient(135deg, var(--studio-brand), var(--studio-brand-2)); color: #fff; padding: ${viewport === "desktop" ? "18px 22px" : "15px 14px"}; }
  .vb-row { display: flex; align-items: center; justify-content: space-between; gap: 10px; }
  .vb-h1 { margin: 0; font-size: ${viewport === "desktop" ? "18px" : "16px"}; font-weight: 800; }
  .vb-hero-sub { font-size: 11.5px; opacity: 0.88; margin-top: 3px; font-family: ui-monospace, monospace; }
  .vb-hero-badge { padding: 3px 9px; border-radius: 999px; background: rgba(255,255,255,0.2); font-size: 11px; font-weight: 600; white-space: nowrap; }
  .vb-main { flex: 1; padding: ${pad}; display: flex; flex-direction: column; gap: 12px; }
  .vb-card { background: var(--studio-card); border-radius: var(--studio-radius); border: 1px solid rgba(0,0,0,0.07); padding: 14px; }
  .vb-card-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; font-size: 13px; margin-bottom: 8px; }
  .vb-tag { padding: 2px 8px; border-radius: 999px; background: rgba(32,116,74,0.12); color: var(--studio-brand); font-size: 10.5px; font-weight: 600; }
  .vb-muted { color: var(--studio-muted); font-size: 12px; line-height: 1.5; }
  .vb-kpi-grid { display: grid; grid-template-columns: repeat(${viewport === "desktop" ? 3 : 2}, minmax(0,1fr)); gap: 10px; }
  .vb-kpi { background: var(--studio-card); border-radius: var(--studio-radius); border: 1px solid rgba(0,0,0,0.07); padding: 12px; }
  .vb-kpi-val { font-size: 19px; font-weight: 800; margin-top: 4px; color: var(--studio-brand); font-family: ui-monospace, monospace; }
  .vb-search-bar { display: flex; flex-direction: column; gap: 8px; }
  .vb-input { width: 100%; border: 1px solid rgba(0,0,0,0.14); border-radius: 8px; padding: 8px 10px; font-size: 12px; outline: none; background: transparent; color: var(--studio-text); }
  .vb-pills { display: flex; flex-wrap: wrap; gap: 6px; }
  .vb-pill { border: 1px solid rgba(0,0,0,0.1); background: transparent; padding: 4px 10px; border-radius: 999px; font-size: 11px; cursor: pointer; color: var(--studio-muted); }
  .vb-pill.active { background: var(--studio-brand); color: #fff; border-color: var(--studio-brand); font-weight: 600; }
  .vb-form-grid { display: grid; grid-template-columns: ${viewport === "desktop" ? "1fr 1fr" : "1fr"}; gap: 10px; }
  .vb-field { display: flex; flex-direction: column; gap: 4px; font-size: 11.5px; font-weight: 600; }
  .vb-list { display: flex; flex-direction: column; }
  .vb-list-row { display: flex; align-items: center; justify-content: space-between; gap: 10px; padding: 9px 0; border-bottom: 1px solid rgba(0,0,0,0.06); font-size: 12.5px; }
  .vb-list-row:last-child { border-bottom: 0; }
  .vb-mini-btn { border: 1px solid rgba(0,0,0,0.12); background: transparent; color: var(--studio-brand); padding: 4px 10px; border-radius: 6px; font-size: 11px; font-weight: 600; cursor: pointer; }
  .vb-checks { display: flex; flex-direction: column; gap: 8px; }
  .vb-check { display: flex; align-items: center; gap: 8px; font-size: 12px; cursor: pointer; }
  .vb-ul { margin: 0; padding-left: 18px; font-size: 12px; line-height: 1.7; }
  .vb-cta { position: sticky; bottom: 0; background: var(--studio-card); border-top: 1px solid rgba(0,0,0,0.08); padding: 10px ${pad} var(--studio-safe-bottom); display: flex; gap: 10px; }
  .vb-btn-pri { flex: 1; border: 0; border-radius: var(--studio-radius); background: var(--studio-brand); color: #fff; padding: 10px 16px; font-size: 13px; font-weight: 700; cursor: pointer; }
  .vb-btn-sec { border: 1px solid rgba(0,0,0,0.14); border-radius: var(--studio-radius); background: transparent; color: var(--studio-text); padding: 10px 14px; font-size: 12.5px; font-weight: 600; cursor: pointer; }
  #vb-toast { position: fixed; bottom: 68px; left: 50%; transform: translateX(-50%); background: #18181b; color: #fff; padding: 7px 14px; border-radius: 999px; font-size: 11.5px; display: none; z-index: 99; white-space: nowrap; }
</style>
<div class="vb-app">
  ${defaultHeader}
  <main class="vb-main">
    ${bodyChunks.filter((c) => !c.startsWith("<footer")).join("\n")}
  </main>
  ${bodyChunks.filter((c) => c.startsWith("<footer")).join("\n")}
</div>
<div id="vb-toast"></div>
<script>
  function vbToast(m){ var t=document.getElementById('vb-toast'); if(!t)return; t.textContent=m; t.style.display='block'; clearTimeout(window.__vbt); window.__vbt=setTimeout(function(){t.style.display='none';},1800); }
  function vbSelectPill(el){ var p=el.parentElement; if(p) p.querySelectorAll('.vb-pill').forEach(function(x){x.classList.remove('active');}); el.classList.add('active'); vbToast('已切换筛选：'+el.textContent); }
  function vbFilterCards(q){ var k=(q||'').toLowerCase(); document.querySelectorAll('[data-vb-row]').forEach(function(r){ r.style.display = (!k || r.textContent.toLowerCase().includes(k)) ? '' : 'none'; }); }
</script>`;
}

/**
 * Deterministically parse a structured PRD block (headings, tables, bullets, checkboxes)
 * into CustomSection[] + compiled interactive HTML prototype + 4-state specs!
 */
export function buildPrototypeFromPrdBlock(
  block: PrdBlock,
  viewport: "mobile" | "desktop"
): {
  title: string;
  route: string;
  summary: string;
  customSections: CustomSection[];
  htmlCode: string;
  states: ScreenStates;
} {
  const lines = (block.content || "").split(/\r?\n/);
  const fields: string[] = [];
  const checklist: string[] = [];
  const bullets: string[] = [];
  const summaryLines: string[] = [];

  for (const raw of lines) {
    const t = raw.trim();
    if (!t || t.startsWith("#") || t.startsWith("```")) continue;
    const ck = t.match(/^[-*]\s+\[(?: |x|X)\]\s+(.*)$/);
    if (ck) {
      checklist.push(ck[1].replace(/\*\*/g, "").trim());
      continue;
    }
    if (t.startsWith("|") && t.endsWith("|") && !/^\|[\s:|-]+\|$/.test(t)) {
      const cells = t
        .slice(1, -1)
        .split("|")
        .map((c) => c.trim())
        .filter(Boolean);
      if (cells[0] && !/^(字段|项目|条件|方案|名称|触发条件)/.test(cells[0])) {
        fields.push(cells[1] ? `${cells[0]} (${cells[1].slice(0, 16)})` : cells[0]);
      }
      continue;
    }
    const bl = t.match(/^(?:[-*]|\d+\.)\s+(.*)$/);
    if (bl) {
      bullets.push(bl[1].replace(/\*\*/g, "").trim());
      continue;
    }
    summaryLines.push(t.replace(/\*\*/g, ""));
  }

  const routeSlug = block.id.toLowerCase().replace(/[^a-z0-9-]/g, "-");
  const route = `/${routeSlug}`;
  const summary = summaryLines[0]?.slice(0, 120) || `由需求规格 ${block.id} 自动生成的交互原型`;

  const customSections: CustomSection[] = [
    {
      id: "hero",
      type: "hero",
      title: block.title,
      subtitle: `${block.id} · ${route}`,
      badge: block.priority,
    },
  ];

  if (fields.length > 0) {
    customSections.push({
      id: "form",
      type: "form",
      title: "核心表单与字段规则",
      subtitle: "自动解析自 PRD 规格表格，支持交互输入预览",
      badge: `${fields.length} 字段`,
      items: fields.slice(0, 6),
    });
  } else {
    customSections.push({
      id: "search",
      type: "search",
      title: "快捷检索与筛选",
      subtitle: `搜索 ${block.title} 相关条目...`,
      items: ["全部", "待处理", "已完成"],
    });
  }

  if (bullets.length > 0) {
    customSections.push({
      id: "rules",
      type: "list",
      title: "业务流程与规则清单",
      subtitle: "由 PRD 要点自动映射",
      badge: `${bullets.length} 条`,
      items: bullets.slice(0, 6),
    });
  }

  if (checklist.length > 0) {
    customSections.push({
      id: "ac",
      type: "checklist",
      title: "验收条件核对 (AC)",
      badge: `${checklist.length} 项`,
      items: checklist.slice(0, 6),
    });
  }

  customSections.push({
    id: "cta",
    type: "cta",
    title: "底部操作栏",
    items: ["提交并保存", "暂存草稿"],
  });

  const htmlCode = compileVisualSectionsToHtml(block.title, route, viewport, customSections);

  return {
    title: block.title,
    route,
    summary,
    customSections,
    htmlCode,
    states: {
      normal: `按 ${block.id} 正常路径展示完整交互界面`,
      empty: "暂无匹配记录时展示空状态与引导操作",
      loading: "提交或查询期间展示骨架屏与防重禁用态",
      error: "校验失败或服务超时给出明确错误提示与重试入口",
    },
  };
}
