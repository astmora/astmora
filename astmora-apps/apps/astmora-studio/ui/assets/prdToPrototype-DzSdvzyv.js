function a(r){return String(r||"").replace(/&/g,"&amp;").replace(/</g,"&lt;").replace(/>/g,"&gt;").replace(/"/g,"&quot;")}function y(r,f,p,c){const b=p==="desktop"?"20px":"12px",v=c.map((s,h)=>{const o=a(s.id||`sec-${h}`),l=a(s.title||"未命名区块"),n=a(s.subtitle||""),d=a(s.badge||""),e=(s.items??[]).filter(i=>i.trim());if(s.type==="hero")return`<header class="vb-hero" data-inspect="hero-${o}">
        <div class="vb-row">
          <div><h1 class="vb-h1">${l}</h1>${n?`<div class="vb-hero-sub">${n}</div>`:""}</div>
          ${d?`<span class="vb-hero-badge">${d}</span>`:""}
        </div>
      </header>`;if(s.type==="kpi"){const i=(e.length?e:["活跃指标: 98.5%","转化率: 42.1%","耗时: 120ms"]).map(t=>{const[u,$]=t.includes(":")||t.includes("：")?t.split(/[:：]/,2):[t,"—"];return`<div class="vb-kpi"><div class="vb-muted">${a(u.trim())}</div><div class="vb-kpi-val">${a(($||"—").trim())}</div></div>`}).join("");return`<section class="vb-kpi-grid" data-inspect="kpi-${o}">${i}</section>`}if(s.type==="search"){const i=(e.length?e:["全部","进行中","已完成"]).map((t,u)=>`<button type="button" class="vb-pill${u===0?" active":""}" onclick="vbSelectPill(this)">${a(t)}</button>`).join("");return`<section class="vb-card vb-search-bar" data-inspect="search-${o}">
        <input class="vb-input" placeholder="${n||"输入关键词实时筛选..."}" oninput="vbFilterCards(this.value)" />
        <div class="vb-pills">${i}</div>
      </section>`}if(s.type==="form"){const i=(e.length?e:["名称 *","类型","备注说明"]).map(t=>`<label class="vb-field"><span>${a(t)}</span><input class="vb-input" placeholder="请输入${a(t.replace(/\*/g,"").trim())}" /></label>`).join("");return`<section class="vb-card" data-inspect="form-${o}">
        <div class="vb-card-head"><strong>${l}</strong>${d?`<span class="vb-tag">${d}</span>`:""}</div>
        ${n?`<p class="vb-muted" style="margin:0 0 10px">${n}</p>`:""}
        <div class="vb-form-grid">${i}</div>
      </section>`}if(s.type==="list"){const i=(e.length?e:["业务记录示例 #1","业务记录示例 #2","业务记录示例 #3"]).map((t,u)=>`<div class="vb-list-row" data-vb-row="1"><div><strong>${a(t)}</strong><div class="vb-muted" style="font-size:11px">记录 #${u+1} · 可点击体验交互</div></div><button type="button" class="vb-mini-btn" data-toast="已选中：${a(t)}" onclick="vbToast(this.dataset.toast)">查看</button></div>`).join("");return`<section class="vb-card" data-inspect="list-${o}">
        <div class="vb-card-head"><strong>${l}</strong>${d?`<span class="vb-tag">${d}</span>`:""}</div>
        ${n?`<p class="vb-muted" style="margin:0 0 8px">${n}</p>`:""}
        <div class="vb-list">${i}</div>
      </section>`}if(s.type==="checklist"){const i=(e.length?e:["主流程正常校验通过","异常与边界兜底提示完整"]).map(t=>`<label class="vb-check"><input type="checkbox" onchange="vbToast('已更新勾选状态')" /><span>${a(t)}</span></label>`).join("");return`<section class="vb-card" data-inspect="checklist-${o}">
        <div class="vb-card-head"><strong>${l}</strong>${d?`<span class="vb-tag">${d}</span>`:""}</div>
        <div class="vb-checks">${i}</div>
      </section>`}if(s.type==="cta"){const i=e[0]||l||"确认提交",t=e[1]||"";return`<footer class="vb-cta" data-inspect="cta-${o}">
        ${t?`<button type="button" class="vb-btn-sec" data-toast="${a(t)}" onclick="vbToast(this.dataset.toast)">${a(t)}</button>`:""}
        <button type="button" class="vb-btn-pri" data-toast="✓ 已触发「${a(i)}」" onclick="vbToast(this.dataset.toast)">${a(i)}</button>
      </footer>`}const g=e.map(i=>`<li>${a(i)}</li>`).join("");return`<section class="vb-card" data-inspect="card-${o}">
      <div class="vb-card-head"><strong>${l}</strong>${d?`<span class="vb-tag">${d}</span>`:""}</div>
      ${n?`<p class="vb-muted" style="margin:4px 0 8px">${n}</p>`:""}
      ${g?`<ul class="vb-ul">${g}</ul>`:""}
    </section>`}),m=c.some(s=>s.type==="hero")?"":`<header class="vb-hero" data-inspect="page-header">
        <div class="vb-row">
          <div><h1 class="vb-h1">${a(r)}</h1><div class="vb-hero-sub">${a(f)}</div></div>
        </div>
      </header>`;return`<style>
  .vb-app { min-height: 100vh; display: flex; flex-direction: column; background: var(--studio-surface); color: var(--studio-text); }
  .vb-hero { background: linear-gradient(135deg, var(--studio-brand), var(--studio-brand-2)); color: #fff; padding: ${p==="desktop"?"18px 22px":"15px 14px"}; }
  .vb-row { display: flex; align-items: center; justify-content: space-between; gap: 10px; }
  .vb-h1 { margin: 0; font-size: ${p==="desktop"?"18px":"16px"}; font-weight: 800; }
  .vb-hero-sub { font-size: 11.5px; opacity: 0.88; margin-top: 3px; font-family: ui-monospace, monospace; }
  .vb-hero-badge { padding: 3px 9px; border-radius: 999px; background: rgba(255,255,255,0.2); font-size: 11px; font-weight: 600; white-space: nowrap; }
  .vb-main { flex: 1; padding: ${b}; display: flex; flex-direction: column; gap: 12px; }
  .vb-card { background: var(--studio-card); border-radius: var(--studio-radius); border: 1px solid rgba(0,0,0,0.07); padding: 14px; }
  .vb-card-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; font-size: 13px; margin-bottom: 8px; }
  .vb-tag { padding: 2px 8px; border-radius: 999px; background: rgba(32,116,74,0.12); color: var(--studio-brand); font-size: 10.5px; font-weight: 600; }
  .vb-muted { color: var(--studio-muted); font-size: 12px; line-height: 1.5; }
  .vb-kpi-grid { display: grid; grid-template-columns: repeat(${p==="desktop"?3:2}, minmax(0,1fr)); gap: 10px; }
  .vb-kpi { background: var(--studio-card); border-radius: var(--studio-radius); border: 1px solid rgba(0,0,0,0.07); padding: 12px; }
  .vb-kpi-val { font-size: 19px; font-weight: 800; margin-top: 4px; color: var(--studio-brand); font-family: ui-monospace, monospace; }
  .vb-search-bar { display: flex; flex-direction: column; gap: 8px; }
  .vb-input { width: 100%; border: 1px solid rgba(0,0,0,0.14); border-radius: 8px; padding: 8px 10px; font-size: 12px; outline: none; background: transparent; color: var(--studio-text); }
  .vb-pills { display: flex; flex-wrap: wrap; gap: 6px; }
  .vb-pill { border: 1px solid rgba(0,0,0,0.1); background: transparent; padding: 4px 10px; border-radius: 999px; font-size: 11px; cursor: pointer; color: var(--studio-muted); }
  .vb-pill.active { background: var(--studio-brand); color: #fff; border-color: var(--studio-brand); font-weight: 600; }
  .vb-form-grid { display: grid; grid-template-columns: ${p==="desktop"?"1fr 1fr":"1fr"}; gap: 10px; }
  .vb-field { display: flex; flex-direction: column; gap: 4px; font-size: 11.5px; font-weight: 600; }
  .vb-list { display: flex; flex-direction: column; }
  .vb-list-row { display: flex; align-items: center; justify-content: space-between; gap: 10px; padding: 9px 0; border-bottom: 1px solid rgba(0,0,0,0.06); font-size: 12.5px; }
  .vb-list-row:last-child { border-bottom: 0; }
  .vb-mini-btn { border: 1px solid rgba(0,0,0,0.12); background: transparent; color: var(--studio-brand); padding: 4px 10px; border-radius: 6px; font-size: 11px; font-weight: 600; cursor: pointer; }
  .vb-checks { display: flex; flex-direction: column; gap: 8px; }
  .vb-check { display: flex; align-items: center; gap: 8px; font-size: 12px; cursor: pointer; }
  .vb-ul { margin: 0; padding-left: 18px; font-size: 12px; line-height: 1.7; }
  .vb-cta { position: sticky; bottom: 0; background: var(--studio-card); border-top: 1px solid rgba(0,0,0,0.08); padding: 10px ${b} var(--studio-safe-bottom); display: flex; gap: 10px; }
  .vb-btn-pri { flex: 1; border: 0; border-radius: var(--studio-radius); background: var(--studio-brand); color: #fff; padding: 10px 16px; font-size: 13px; font-weight: 700; cursor: pointer; }
  .vb-btn-sec { border: 1px solid rgba(0,0,0,0.14); border-radius: var(--studio-radius); background: transparent; color: var(--studio-text); padding: 10px 14px; font-size: 12.5px; font-weight: 600; cursor: pointer; }
  #vb-toast { position: fixed; bottom: 68px; left: 50%; transform: translateX(-50%); background: #18181b; color: #fff; padding: 7px 14px; border-radius: 999px; font-size: 11.5px; display: none; z-index: 99; white-space: nowrap; }
</style>
<div class="vb-app">
  ${m}
  <main class="vb-main">
    ${v.filter(s=>!s.startsWith("<footer")).join(`
`)}
  </main>
  ${v.filter(s=>s.startsWith("<footer")).join(`
`)}
</div>
<div id="vb-toast"></div>
<script>
  function vbToast(m){ var t=document.getElementById('vb-toast'); if(!t)return; t.textContent=m; t.style.display='block'; clearTimeout(window.__vbt); window.__vbt=setTimeout(function(){t.style.display='none';},1800); }
  function vbSelectPill(el){ var p=el.parentElement; if(p) p.querySelectorAll('.vb-pill').forEach(function(x){x.classList.remove('active');}); el.classList.add('active'); vbToast('已切换筛选：'+el.textContent); }
  function vbFilterCards(q){ var k=(q||'').toLowerCase(); document.querySelectorAll('[data-vb-row]').forEach(function(r){ r.style.display = (!k || r.textContent.toLowerCase().includes(k)) ? '' : 'none'; }); }
<\/script>`}function k(r,f){var n;const p=(r.content||"").split(/\r?\n/),c=[],b=[],v=[],x=[];for(const d of p){const e=d.trim();if(!e||e.startsWith("#")||e.startsWith("```"))continue;const g=e.match(/^[-*]\s+\[(?: |x|X)\]\s+(.*)$/);if(g){b.push(g[1].replace(/\*\*/g,"").trim());continue}if(e.startsWith("|")&&e.endsWith("|")&&!/^\|[\s:|-]+\|$/.test(e)){const t=e.slice(1,-1).split("|").map(u=>u.trim()).filter(Boolean);t[0]&&!/^(字段|项目|条件|方案|名称|触发条件)/.test(t[0])&&c.push(t[1]?`${t[0]} (${t[1].slice(0,16)})`:t[0]);continue}const i=e.match(/^(?:[-*]|\d+\.)\s+(.*)$/);if(i){v.push(i[1].replace(/\*\*/g,"").trim());continue}x.push(e.replace(/\*\*/g,""))}const s=`/${r.id.toLowerCase().replace(/[^a-z0-9-]/g,"-")}`,h=((n=x[0])==null?void 0:n.slice(0,120))||`由需求规格 ${r.id} 自动生成的交互原型`,o=[{id:"hero",type:"hero",title:r.title,subtitle:`${r.id} · ${s}`,badge:r.priority}];c.length>0?o.push({id:"form",type:"form",title:"核心表单与字段规则",subtitle:"自动解析自 PRD 规格表格，支持交互输入预览",badge:`${c.length} 字段`,items:c.slice(0,6)}):o.push({id:"search",type:"search",title:"快捷检索与筛选",subtitle:`搜索 ${r.title} 相关条目...`,items:["全部","待处理","已完成"]}),v.length>0&&o.push({id:"rules",type:"list",title:"业务流程与规则清单",subtitle:"由 PRD 要点自动映射",badge:`${v.length} 条`,items:v.slice(0,6)}),b.length>0&&o.push({id:"ac",type:"checklist",title:"验收条件核对 (AC)",badge:`${b.length} 项`,items:b.slice(0,6)}),o.push({id:"cta",type:"cta",title:"底部操作栏",items:["提交并保存","暂存草稿"]});const l=y(r.title,s,f,o);return{title:r.title,route:s,summary:h,customSections:o,htmlCode:l,states:{normal:`按 ${r.id} 正常路径展示完整交互界面`,empty:"暂无匹配记录时展示空状态与引导操作",loading:"提交或查询期间展示骨架屏与防重禁用态",error:"校验失败或服务超时给出明确错误提示与重试入口"}}}export{k as b,y as c};
