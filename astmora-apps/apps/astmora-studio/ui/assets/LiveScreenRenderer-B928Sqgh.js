import{R as M,r as S,j as c}from"./vendor-react-CuDim3D0.js";import{c as R,L as B,I as L,T as O}from"./vendor-icons-CVRR3BXb.js";function $(r){return String(r||"").replace(/&/g,"&amp;").replace(/</g,"&lt;").replace(/>/g,"&gt;").replace(/"/g,"&quot;")}function A(r,a,t,i){const d=t==="desktop"?"20px":"12px",l=i.map((o,p)=>{const s=$(o.id||`sec-${p}`),n=$(o.title||"未命名区块"),u=$(o.subtitle||""),g=$(o.badge||""),x=(o.items??[]).filter(b=>b.trim());if(o.type==="hero")return`<header class="vb-hero" data-inspect="hero-${s}">
        <div class="vb-row">
          <div class="vb-hero-left">
            <span class="vb-brand-dot"></span>
            <div><h1 class="vb-h1">${n}</h1>${u?`<div class="vb-hero-sub">${u}</div>`:""}</div>
          </div>
          ${g?`<span class="vb-hero-badge">${g}</span>`:""}
        </div>
      </header>`;if(o.type==="kpi"){const b=(x.length?x:["活跃指标: 98.5%","转化率: 42.1%","P95 延迟: 118ms"]).map((e,m)=>{const[w,v]=e.includes(":")||e.includes("：")?e.split(/[:：]/,2):[e,"—"],T=m===0?"+12.4%":m===1?"+4.8%":"-18ms";return`<div class="vb-kpi"><div class="vb-kpi-top"><span class="vb-muted">${$(w.trim())}</span><span class="vb-delta">${T}</span></div><div class="vb-kpi-val">${$((v||"—").trim())}</div></div>`}).join("");return`<section class="vb-kpi-grid" data-inspect="kpi-${s}">${b}</section>`}if(o.type==="search"){const b=(x.length?x:["全部","进行中","已完成"]).map((e,m)=>`<button type="button" class="vb-pill${m===0?" active":""}" onclick="vbSelectPill(this)">${$(e)}</button>`).join("");return`<section class="vb-card vb-search-bar" data-inspect="search-${s}">
        <div class="vb-search-wrap">
          <svg class="vb-ico" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/></svg>
          <input class="vb-search-input" placeholder="${u||"输入关键词实时筛选..."}" oninput="vbFilterCards(this.value)" />
        </div>
        <div class="vb-pills">${b}</div>
      </section>`}if(o.type==="form"){const b=(x.length?x:["名称 *","类型","备注说明"]).map(e=>`<label class="vb-field"><span>${$(e)}</span><input class="vb-input" placeholder="请输入${$(e.replace(/\*/g,"").trim())}" /></label>`).join("");return`<section class="vb-card" data-inspect="form-${s}">
        <div class="vb-card-head"><strong>${n}</strong>${g?`<span class="vb-tag">${g}</span>`:""}</div>
        ${u?`<p class="vb-muted" style="margin:0 0 12px">${u}</p>`:""}
        <div class="vb-form-grid">${b}</div>
      </section>`}if(o.type==="list"){const b=(x.length?x:["业务记录示例 #1","业务记录示例 #2","业务记录示例 #3"]).map((e,m)=>`<div class="vb-list-row" data-vb-row="1"><div class="vb-list-main"><span class="vb-row-idx">${String(m+1).padStart(2,"0")}</span><div><div class="vb-row-title">${$(e)}</div><div class="vb-muted" style="font-size:11px">点击右侧按钮预览业务操作反馈</div></div></div><button type="button" class="vb-mini-btn" data-toast="已选中：${$(e)}" onclick="vbToast(this.dataset.toast)">查看详情</button></div>`).join("");return`<section class="vb-card" data-inspect="list-${s}">
        <div class="vb-card-head"><strong>${n}</strong>${g?`<span class="vb-tag">${g}</span>`:""}</div>
        ${u?`<p class="vb-muted" style="margin:0 0 8px">${u}</p>`:""}
        <div class="vb-list">${b}</div>
      </section>`}if(o.type==="checklist"){const b=(x.length?x:["主流程正常校验通过","异常与边界兜底提示完整"]).map(e=>`<label class="vb-check"><input type="checkbox" onchange="vbToast('已更新勾选状态')" /><span>${$(e)}</span></label>`).join("");return`<section class="vb-card" data-inspect="checklist-${s}">
        <div class="vb-card-head"><strong>${n}</strong>${g?`<span class="vb-tag">${g}</span>`:""}</div>
        <div class="vb-checks">${b}</div>
      </section>`}if(o.type==="cta"){const b=x[0]||n||"确认提交",e=x[1]||"";return`<footer class="vb-cta" data-inspect="cta-${s}">
        ${e?`<button type="button" class="vb-btn-sec" data-toast="${$(e)}" onclick="vbToast(this.dataset.toast)">${$(e)}</button>`:""}
        <button type="button" class="vb-btn-pri" data-toast="✓ 已触发「${$(b)}」" onclick="vbToast(this.dataset.toast)">${$(b)}</button>
      </footer>`}const y=x.map(b=>`<li>${$(b)}</li>`).join("");return`<section class="vb-card" data-inspect="card-${s}">
      <div class="vb-card-head"><strong>${n}</strong>${g?`<span class="vb-tag">${g}</span>`:""}</div>
      ${u?`<p class="vb-muted" style="margin:4px 0 8px">${u}</p>`:""}
      ${y?`<ul class="vb-ul">${y}</ul>`:""}
    </section>`}),f=i.some(o=>o.type==="hero")?"":`<header class="vb-hero" data-inspect="page-header">
        <div class="vb-row">
          <div class="vb-hero-left"><span class="vb-brand-dot"></span><div><h1 class="vb-h1">${$(r)}</h1><div class="vb-hero-sub">${$(a)}</div></div></div>
        </div>
      </header>`;return`<style>
  .vb-app { min-height: 100vh; display: flex; flex-direction: column; background: var(--studio-surface); color: var(--studio-text); font-size: calc(13px * var(--studio-font-scale, 1)); }
  .vb-hero { position: sticky; top: 0; z-index: 10; background: var(--studio-card); border-bottom: 1px solid rgba(148,163,184,0.22); padding: ${t==="desktop"?"16px 24px":"14px 16px"}; backdrop-filter: blur(10px); }
  .vb-row { display: flex; align-items: center; justify-content: space-between; gap: 12px; max-width: 920px; margin: 0 auto; width: 100%; }
  .vb-hero-left { display: flex; align-items: center; gap: 10px; min-width: 0; }
  .vb-brand-dot { width: 10px; height: 28px; border-radius: 999px; background: linear-gradient(180deg, var(--studio-brand), var(--studio-brand-2)); flex-shrink: 0; }
  .vb-h1 { margin: 0; font-size: ${t==="desktop"?"17px":"15.5px"}; font-weight: 700; letter-spacing: -0.015em; }
  .vb-hero-sub { font-size: 11px; color: var(--studio-muted); margin-top: 2px; font-family: ui-monospace, SFMono-Regular, Menlo, monospace; }
  .vb-hero-badge { padding: 3px 10px; border-radius: 999px; background: color-mix(in srgb, var(--studio-brand) 12%, transparent); color: var(--studio-brand); border: 1px solid color-mix(in srgb, var(--studio-brand) 22%, transparent); font-size: 11px; font-weight: 600; white-space: nowrap; }
  .vb-main { flex: 1; padding: ${d}; display: flex; flex-direction: column; gap: 14px; max-width: 920px; width: 100%; margin: 0 auto; }
  .vb-card { background: var(--studio-card); border-radius: var(--studio-radius); border: 1px solid rgba(148,163,184,0.2); box-shadow: 0 1px 2px rgba(15,23,42,0.04), 0 6px 20px -12px rgba(15,23,42,0.08); padding: 16px; }
  .vb-card-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; font-size: 13.5px; font-weight: 650; letter-spacing: -0.01em; margin-bottom: 10px; }
  .vb-tag { padding: 2px 8px; border-radius: 999px; background: color-mix(in srgb, var(--studio-brand) 12%, transparent); color: var(--studio-brand); font-size: 10.5px; font-weight: 600; }
  .vb-muted { color: var(--studio-muted); font-size: 12px; line-height: 1.55; }
  .vb-kpi-grid { display: grid; grid-template-columns: repeat(${t==="desktop"?3:2}, minmax(0,1fr)); gap: 12px; }
  .vb-kpi { background: var(--studio-card); border-radius: var(--studio-radius); border: 1px solid rgba(148,163,184,0.2); box-shadow: 0 1px 2px rgba(15,23,42,0.04); padding: 14px; }
  .vb-kpi-top { display: flex; align-items: center; justify-content: space-between; gap: 6px; }
  .vb-delta { font-size: 10px; font-weight: 600; padding: 1px 6px; border-radius: 999px; background: rgba(16,185,129,0.12); color: #059669; font-family: ui-monospace, monospace; }
  .vb-kpi-val { font-size: 22px; font-weight: 750; margin-top: 6px; letter-spacing: -0.02em; color: var(--studio-text); font-variant-numeric: tabular-nums; }
  .vb-search-bar { display: flex; flex-direction: column; gap: 10px; padding: 12px 14px; }
  .vb-search-wrap { display: flex; align-items: center; gap: 8px; border: 1px solid rgba(148,163,184,0.26); border-radius: 10px; padding: 0 10px; background: var(--studio-surface); }
  .vb-ico { width: 14px; height: 14px; color: var(--studio-muted); flex-shrink: 0; }
  .vb-search-input { width: 100%; border: 0; padding: 8px 0; font-size: 12.5px; outline: none; background: transparent; color: var(--studio-text); }
  .vb-input { width: 100%; border: 1px solid rgba(148,163,184,0.28); border-radius: 9px; padding: 8px 11px; font-size: 12.5px; outline: none; background: var(--studio-surface); color: var(--studio-text); transition: border-color .15s, box-shadow .15s; }
  .vb-input:focus { border-color: var(--studio-brand); box-shadow: 0 0 0 3px color-mix(in srgb, var(--studio-brand) 16%, transparent); }
  .vb-pills { display: flex; flex-wrap: wrap; gap: 6px; }
  .vb-pill { border: 1px solid rgba(148,163,184,0.24); background: transparent; padding: 4px 11px; border-radius: 999px; font-size: 11.5px; font-weight: 500; cursor: pointer; color: var(--studio-muted); transition: all .15s; }
  .vb-pill.active { background: var(--studio-brand); color: #fff; border-color: var(--studio-brand); font-weight: 600; }
  .vb-form-grid { display: grid; grid-template-columns: ${t==="desktop"?"1fr 1fr":"1fr"}; gap: 12px; }
  .vb-field { display: flex; flex-direction: column; gap: 5px; font-size: 11.5px; font-weight: 600; color: var(--studio-text); }
  .vb-list { display: flex; flex-direction: column; }
  .vb-list-row { display: flex; align-items: center; justify-content: space-between; gap: 12px; padding: 11px 0; border-bottom: 1px solid rgba(148,163,184,0.16); font-size: 12.5px; }
  .vb-list-row:last-child { border-bottom: 0; padding-bottom: 2px; }
  .vb-list-main { display: flex; align-items: center; gap: 10px; min-width: 0; }
  .vb-row-idx { font-family: ui-monospace, monospace; font-size: 10.5px; font-weight: 700; width: 24px; height: 24px; border-radius: 7px; background: color-mix(in srgb, var(--studio-brand) 10%, transparent); color: var(--studio-brand); display: inline-flex; align-items: center; justify-content: center; flex-shrink: 0; }
  .vb-row-title { font-weight: 600; color: var(--studio-text); }
  .vb-mini-btn { border: 1px solid rgba(148,163,184,0.28); background: var(--studio-surface); color: var(--studio-text); padding: 5px 11px; border-radius: 8px; font-size: 11px; font-weight: 600; cursor: pointer; flex-shrink: 0; transition: border-color .15s; }
  .vb-mini-btn:hover { border-color: var(--studio-brand); color: var(--studio-brand); }
  .vb-checks { display: flex; flex-direction: column; gap: 9px; }
  .vb-check { display: flex; align-items: center; gap: 9px; font-size: 12.5px; cursor: pointer; padding: 6px 8px; border-radius: 8px; background: var(--studio-surface); }
  .vb-check input { accent-color: var(--studio-brand); width: 15px; height: 15px; }
  .vb-ul { margin: 0; padding-left: 18px; font-size: 12.5px; line-height: 1.75; }
  .vb-cta { position: sticky; bottom: 0; background: var(--studio-card); border-top: 1px solid rgba(148,163,184,0.22); padding: 12px ${d} var(--studio-safe-bottom); display: flex; justify-content: flex-end; gap: 10px; }
  .vb-btn-pri { ${t==="desktop"?"min-width: 150px;":"flex: 1;"} border: 0; border-radius: var(--studio-radius); background: var(--studio-brand); color: #fff; padding: 10px 18px; font-size: 13px; font-weight: 600; cursor: pointer; box-shadow: 0 4px 12px -4px color-mix(in srgb, var(--studio-brand) 55%, transparent); }
  .vb-btn-sec { border: 1px solid rgba(148,163,184,0.3); border-radius: var(--studio-radius); background: transparent; color: var(--studio-text); padding: 10px 15px; font-size: 12.5px; font-weight: 600; cursor: pointer; }
  #vb-toast { position: fixed; bottom: 68px; left: 50%; transform: translateX(-50%); background: #0f172a; color: #f8fafc; padding: 8px 16px; border-radius: 999px; font-size: 12px; font-weight: 500; box-shadow: 0 10px 28px rgba(0,0,0,0.3); display: none; z-index: 99; white-space: nowrap; }
</style>
<div class="vb-app">
  ${f}
  <main class="vb-main">
    ${l.filter(o=>!o.startsWith("<footer")).join(`
`)}
  </main>
  ${l.filter(o=>o.startsWith("<footer")).join(`
`)}
</div>
<div id="vb-toast"></div>
<script>
  function vbToast(m){ var t=document.getElementById('vb-toast'); if(!t)return; t.textContent=m; t.style.display='block'; clearTimeout(window.__vbt); window.__vbt=setTimeout(function(){t.style.display='none';},1800); }
  function vbSelectPill(el){ var p=el.parentElement; if(p) p.querySelectorAll('.vb-pill').forEach(function(x){x.classList.remove('active');}); el.classList.add('active'); vbToast('已切换筛选：'+el.textContent); }
  function vbFilterCards(q){ var k=(q||'').toLowerCase(); document.querySelectorAll('[data-vb-row]').forEach(function(r){ r.style.display = (!k || r.textContent.toLowerCase().includes(k)) ? '' : 'none'; }); }
<\/script>`}function F(r,a){var u;const t=(r.content||"").split(/\r?\n/),i=[],d=[],l=[],h=[];for(const g of t){const x=g.trim();if(!x||x.startsWith("#")||x.startsWith("```"))continue;const y=x.match(/^[-*]\s+\[(?: |x|X)\]\s+(.*)$/);if(y){d.push(y[1].replace(/\*\*/g,"").trim());continue}if(x.startsWith("|")&&x.endsWith("|")&&!/^\|[\s:|-]+\|$/.test(x)){const e=x.slice(1,-1).split("|").map(m=>m.trim()).filter(Boolean);e[0]&&!/^(字段|项目|条件|方案|名称|触发条件)/.test(e[0])&&i.push(e[1]?`${e[0]} (${e[1].slice(0,16)})`:e[0]);continue}const b=x.match(/^(?:[-*]|\d+\.)\s+(.*)$/);if(b){l.push(b[1].replace(/\*\*/g,"").trim());continue}h.push(x.replace(/\*\*/g,""))}const o=`/${r.id.toLowerCase().replace(/[^a-z0-9-]/g,"-")}`,p=((u=h[0])==null?void 0:u.slice(0,120))||`由需求规格 ${r.id} 自动生成的交互原型`,s=[{id:"hero",type:"hero",title:r.title,subtitle:`${r.id} · ${o}`,badge:r.priority}];i.length>0?s.push({id:"form",type:"form",title:"核心表单与字段规则",subtitle:"自动解析自 PRD 规格表格，支持交互输入预览",badge:`${i.length} 字段`,items:i.slice(0,6)}):s.push({id:"search",type:"search",title:"快捷检索与筛选",subtitle:`搜索 ${r.title} 相关条目...`,items:["全部","待处理","已完成"]}),l.length>0&&s.push({id:"rules",type:"list",title:"业务流程与规则清单",subtitle:"由 PRD 要点自动映射",badge:`${l.length} 条`,items:l.slice(0,6)}),d.length>0&&s.push({id:"ac",type:"checklist",title:"验收条件核对 (AC)",badge:`${d.length} 项`,items:d.slice(0,6)}),s.push({id:"cta",type:"cta",title:"底部操作栏",items:["提交并保存","暂存草稿"]});const n=A(r.title,o,a,s);return{title:r.title,route:o,summary:p,customSections:s,htmlCode:n,states:{normal:`按 ${r.id} 正常路径展示完整交互界面`,empty:"暂无匹配记录时展示空状态与引导操作",loading:"提交或查询期间展示骨架屏与防重禁用态",error:"校验失败或服务超时给出明确错误提示与重试入口"}}}const C={doc:{label:"Markdown 文档卡",shortLabel:"文档",defaultWidth:390,defaultHeight:310},table:{label:"可视化表格卡",shortLabel:"表格",defaultWidth:520,defaultHeight:300},code:{label:"代码块卡",shortLabel:"代码",defaultWidth:460,defaultHeight:300},image:{label:"图片 / 灵感图",shortLabel:"图片",defaultWidth:420,defaultHeight:300},mermaid:{label:"Mermaid 图表卡",shortLabel:"图表",defaultWidth:480,defaultHeight:330},sticky:{label:"灵感便签",shortLabel:"便签",defaultWidth:250,defaultHeight:210},frame:{label:"分区容器 Frame",shortLabel:"分区",defaultWidth:880,defaultHeight:580}},z=[{id:"flowchart",label:"业务流程图",code:`flowchart LR
  A[用户进入] --> B{是否已登录}
  B -- 是 --> C[展示核心工作台]
  B -- 否 --> D[一键登录认证]
  D --> C`},{id:"sequence",label:"接口时序图",code:`sequenceDiagram
  participant U as 用户前端
  participant API as 业务服务
  participant DB as 数据库
  U->>API: POST /api/orders
  API->>DB: 写入订单（幂等校验）
  DB-->>API: 订单 ID
  API-->>U: 200 OK`},{id:"er",label:"数据 ER 图",code:`erDiagram
  USER ||--o{ ORDER : places
  ORDER ||--|{ ORDER_ITEM : contains
  USER {
    string id PK
    string name
  }
  ORDER {
    string id PK
    string status
    number total_cents
  }`},{id:"state",label:"状态机",code:`stateDiagram-v2
  [*] --> Draft
  Draft --> Reviewing : 提交评审
  Reviewing --> Approved : 通过
  Reviewing --> Draft : 驳回修改
  Approved --> Released : 发布上线`}];function G(r,a,t,i,d){const l=C[t],f={id:(d==null?void 0:d.id)||`BLK-${t.slice(0,3).toUpperCase()}-${Date.now().toString(36).toUpperCase()}`,projectId:r,epicId:a,blockType:t,x:Math.round(i.x),y:Math.round(i.y),width:l.defaultWidth,height:l.defaultHeight,zIndex:t==="frame"?-10:0,color:t==="sticky"?"amber":t==="frame"?"slate":""};return t==="doc"?{...f,title:"需求 / 文档卡片",content:`### 核心目标
- 明确用户场景与核心价值

### 关键验收条件
- [ ] 正常主路径可用
- [ ] 异常边界有清晰提示`,data:{},...d}:t==="table"?{...f,title:"数据字典 / 字段表",content:"",data:{columns:["字段 / 项","类型","必填","说明与规则"],rows:[["id","string","是","全局唯一主键"],["status","enum","是","draft / active / done"],["updatedAt","datetime","是","最近更新时间戳"]]},...d}:t==="code"?{...f,title:"接口协议 / 代码片段",content:`interface CreateOrderRequest {
  itemId: string;
  quantity: number;
  idempotencyKey: string;
}`,data:{language:"typescript"},...d}:t==="mermaid"?{...f,title:"业务流程图",content:z[0].code,data:{},...d}:t==="sticky"?{...f,title:"灵感便签",content:"记录评审结论、待确认问题或产品想法…",data:{},...d}:t==="frame"?{...f,title:"01 · 需求与流程分区",content:"把相关的文档、表格、图表和原型拖拽到此区域内，按分区导出为完整文档",data:{},...d}:{...f,title:"参考图片 / 截图",content:"",data:{},...d}}function D(r,a){const t=r.length>0?r:["列 1","列 2"],i=f=>String(f??"").replace(/\|/g,"\\|").replace(/\r?\n/g," "),d=`| ${t.map(i).join(" | ")} |`,l=`| ${t.map(()=>"---").join(" | ")} |`,h=a.map(f=>`| ${t.map((o,p)=>i(f[p]??"")).join(" | ")} |`);return[d,l,...h].join(`
`)}const E=/^(?:flowchart|graph|sequenceDiagram|classDiagram|stateDiagram(?:-v2)?|erDiagram|gantt|journey|pie|mindmap|timeline|gitGraph)\b/i;function q(r){var f,o;const a=String(r||"").replace(/\r\n/g,`
`).trim();if(!a)return{blockType:"doc",title:"粘贴文档",content:"",data:{}};const t=a.match(/^```([a-zA-Z0-9_-]*)\n([\s\S]*?)\n```$/);if(t){const p=(t[1]||"text").toLowerCase(),s=t[2].trim();return p==="mermaid"||E.test(s)?{blockType:"mermaid",title:"流程图 / 架构图",content:s,data:{}}:{blockType:"code",title:`代码片段 (${p||"text"})`,content:s,data:{language:p||"typescript"}}}if(E.test(a))return{blockType:"mermaid",title:"Mermaid 图表",content:a,data:{}};const i=a.split(`
`).map(p=>p.trimEnd());if(i.length>=2&&i[0].includes("|")&&/^\|?[\s:-]+\|[\s|:-]+$/.test(i[1].trim())){const p=n=>n.trim().replace(/^\|/,"").replace(/\|$/,"").split("|").map(g=>g.trim()),s=p(i[0]);if(s.length>=2){const n=i.slice(2).filter(u=>u.trim().includes("|")).map(u=>{const g=p(u);return s.map((x,y)=>g[y]??"")});return{blockType:"table",title:"粘贴的表格",content:"",data:{columns:s,rows:n.length>0?n:[s.map(()=>"")]}}}}if(i.length>=2&&i[0].includes("	")){const p=i.filter(n=>n.trim().length>0).map(n=>n.split("	").map(u=>u.trim()));if((((f=p[0])==null?void 0:f.length)??0)>=2&&p.every(n=>n.length>=2)){const n=p[0],u=p.slice(1).map(g=>n.map((x,y)=>g[y]??""));return{blockType:"table",title:"导入的数据表",content:"",data:{columns:n,rows:u.length>0?u:[n.map(()=>"")]}}}}if(a.startsWith("{")&&a.endsWith("}")||a.startsWith("[")&&a.endsWith("]"))try{const p=JSON.parse(a);return{blockType:"code",title:"JSON 数据结构",content:JSON.stringify(p,null,2),data:{language:"json"}}}catch{}if(/^(?:CREATE\s+TABLE|ALTER\s+TABLE|SELECT\s+.+\s+FROM|INSERT\s+INTO)\b/i.test(a))return{blockType:"code",title:"SQL 结构 / 查询",content:a,data:{language:"sql"}};const d=(o=i[0])==null?void 0:o.match(/^#{1,4}\s+(.+)$/),l=d?d[1].trim().slice(0,48):i[0].replace(/[*_`[\]]/g,"").trim().slice(0,32)||"文档卡片",h=d?i.slice(1).join(`
`).trim():a;return{blockType:"doc",title:l,content:h||a,data:{}}}function k(r,a){var i,d,l,h,f;const t=((i=r.title)==null?void 0:i.trim())||r.id;if(r.blockType==="doc"){const o=r.linkedBlockId?a.get(r.linkedBlockId):null,p=o?o.content:r.content,s=o?` \`${o.id} · ${o.priority} · ${o.status}\``:"";return`### ${o?o.title:t}${s}

${p||"_暂无内容_"}`}if(r.blockType==="table"){const o=Array.isArray((d=r.data)==null?void 0:d.columns)?r.data.columns:[],p=Array.isArray((l=r.data)==null?void 0:l.rows)?r.data.rows:[];return`### ${t}

${D(o,p)}`}if(r.blockType==="code"){const o=String(((h=r.data)==null?void 0:h.language)||"text");return`### ${t}

\`\`\`${o}
${r.content||""}
\`\`\``}if(r.blockType==="mermaid")return`### ${t}

\`\`\`mermaid
${r.content||""}
\`\`\``;if(r.blockType==="image"){const o=r.imageUrl||((f=r.data)==null?void 0:f.imageUrl)||"",p=r.content?`

> ${r.content}`:"";return`### ${t}

${o?`![${t}](${o})`:"_图片资源_"}${p}`}if(r.blockType==="sticky"){const o=(r.content||"").split(`
`).map(p=>`> ${p}`).join(`
`);return`> **[便签 · ${t}]**
${o}`}return""}function j(r,a){const t=r.x+(r.width??280)/2,i=r.y+(r.height??180)/2;return t>=a.x&&t<=a.x+a.width&&i>=a.y&&i<=a.y+a.height}function K(r,a){var n,u,g,x,y,b;const t=[];t.push(`# ${r.name} · ${a.name}`),t.push(""),(n=a.summary)!=null&&n.trim()&&(t.push(`> ${a.summary.trim()}`),t.push("")),(u=a.goals)!=null&&u.length&&(t.push("## 核心目标 (Goals)"),a.goals.forEach(e=>t.push(`- ${e}`)),t.push("")),(g=a.nonGoals)!=null&&g.length&&(t.push("## 非目标 / 边界 (Non-Goals)"),a.nonGoals.forEach(e=>t.push(`- ${e}`)),t.push(""));const i=new Map((a.prdBlocks||[]).map(e=>[e.id,e])),d=new Set,l=a.canvasBlocks||[],h=l.filter(e=>e.blockType==="frame").sort((e,m)=>Math.abs(e.y-m.y)>160?e.y-m.y:e.x-m.x),f=l.filter(e=>e.blockType!=="frame").sort((e,m)=>Math.abs(e.y-m.y)>120?e.y-m.y:e.x-m.x),o=new Set;for(const e of h){const m=f.filter(v=>!o.has(v.id)&&j(v,e)),w=(a.screens||[]).filter(v=>j({x:v.x,y:v.y,width:v.viewport==="desktop"?440:272,height:340},e));t.push(`## ${e.title||"画布分区"}`),(x=e.content)!=null&&x.trim()&&t.push(`_${e.content.trim()}_`),t.push("");for(const v of m){o.add(v.id),v.linkedBlockId&&d.add(v.linkedBlockId);const T=k(v,i);T&&t.push(T,"")}if(w.length>0){t.push("### 区域关联原型屏");for(const v of w)t.push(`- **${v.title}** (\`${v.id}\` · \`${v.route}\` · ${v.viewport})：${v.summary||"交互原型"}`);t.push("")}}const p=f.filter(e=>!o.has(e.id));if(p.length>0){t.push("## 画布文档与素材"),t.push("");for(const e of p){e.linkedBlockId&&d.add(e.linkedBlockId);const m=k(e,i);m&&t.push(m,"")}}const s=(a.prdBlocks||[]).filter(e=>!d.has(e.id));if(s.length>0){t.push("## 结构化需求规格 (PRD)"),t.push("");for(const e of s)t.push(`### [${e.id}] ${e.title} (${e.priority} · ${e.kind} · ${e.status})`),(y=e.screenIds)!=null&&y.length&&t.push(`关联画布屏幕：${e.screenIds.map(m=>`\`${m}\``).join(", ")}`),t.push(""),t.push(e.content||"_暂无描述_"),t.push("")}if((b=a.stateMachineMermaid)!=null&&b.trim()&&(t.push("## 迭代主流程 / 状态机"),t.push(""),t.push("```mermaid"),t.push(a.stateMachineMermaid.trim()),t.push("```"),t.push("")),(a.screens||[]).length>0){t.push("## 交互原型屏清单"),t.push(""),t.push("| 屏幕 ID | 名称 | 路由 | 端型 | 关联 PRD | 摘要 |"),t.push("| --- | --- | --- | --- | --- | --- |");for(const e of a.screens)t.push(`| ${e.id} | ${e.title} | \`${e.route}\` | ${e.viewport} | ${(e.linkedBlockIds||[]).join(", ")||"-"} | ${(e.summary||"").replace(/\|/g,"\\|")} |`);t.push("")}if((a.edges||[]).length>0){t.push("## 节点流转关系"),t.push("");for(const e of a.edges)t.push(`- \`${e.source}\` → \`${e.target}\`${e.label?`：${e.label}`:""}`);t.push("")}return t.join(`
`)}function V(r,a,t){var h,f,o,p;const i=[];let d=80,l=1/0;for(const s of r){const n=s.viewport==="desktop"?440:272;d=Math.max(d,s.x+n),l=Math.min(l,s.y),i.push(`- [原型屏 ${s.id}] ${s.title} (路由: ${s.route}, 视口: ${s.viewport}, 关联PRD: ${s.linkedBlockIds.join(",")||"无"})
  摘要: ${s.summary||"无"}`)}for(const s of a)if(d=Math.max(d,s.x+s.width),l=Math.min(l,s.y),s.blockType==="table"){const n=Array.isArray((h=s.data)==null?void 0:h.columns)?s.data.columns:[],u=Array.isArray((f=s.data)==null?void 0:f.rows)?s.data.rows:[];i.push(`- [表格卡 ${s.id}] ${s.title}
${D(n,u)}`)}else if(s.blockType==="code")i.push(`- [代码卡 ${s.id}] ${s.title} (${((o=s.data)==null?void 0:o.language)||"text"})
\`\`\`${((p=s.data)==null?void 0:p.language)||""}
${s.content.slice(0,800)}
\`\`\``);else if(s.blockType==="mermaid")i.push(`- [图表卡 ${s.id}] ${s.title}
\`\`\`mermaid
${s.content.slice(0,800)}
\`\`\``);else if(s.blockType==="image")i.push(`- [图片卡 ${s.id}] ${s.title} (${s.imageUrl||"已上传图片"}) 说明: ${s.content||"无"}`);else{const n=s.linkedBlockId?t.get(s.linkedBlockId):null,u=n?n.content:s.content;i.push(`- [${C[s.blockType].shortLabel}卡 ${s.id}${n?` / 关联PRD ${n.id}`:""}] ${(n==null?void 0:n.title)||s.title}
  ${u.slice(0,600)}`)}return{summaryText:i.join(`
`),anchorX:Math.round(d+80),anchorY:Math.round(Number.isFinite(l)?l:80)}}function _(r,a){const t=String(r??"").trim();return!t||/[;{}<>\\]|url\s*\(|expression\s*\(|@import/i.test(t)||/[\r\n\0]/.test(t)?a:t.slice(0,64)}function I(r,a,t,i){const d=Number(r);return Number.isFinite(d)?Math.min(t,Math.max(a,d)):i}function P(r,a,t,i,d){const l=t.safeAreaBottom?"18px":"8px",h=_(t.brandColor,"#20744a"),f=_(t.brandSecondary,"#239956"),o=_(t.surfaceBg,"#F4F4F4"),p=_(t.cardBg,"#FFFFFF"),s=_(t.textPrimary,"#1A1A1E"),n=_(t.textMuted,"#6C6D76"),u=I(t.radiusPx,0,64,12),g=I(t.fontScale,.7,2,1);return`<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<style>
  :root {
    --studio-brand: ${h};
    --studio-brand-2: ${f};
    --studio-surface: ${o};
    --studio-card: ${p};
    --studio-text: ${s};
    --studio-muted: ${n};
    --studio-radius: ${u}px;
    --studio-font-scale: ${g};
    --studio-safe-bottom: ${l};
  }
  * { box-sizing: border-box; }
  html, body {
    margin: 0;
    padding: 0;
    width: 100%;
    height: 100%;
    overflow-x: hidden;
    ${i||d?"overflow-y: auto;":"overflow: hidden;"}
    font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, "PingFang SC", "Microsoft YaHei", sans-serif;
    background: var(--studio-surface);
    color: var(--studio-text);
  }
  #__studio_state_overlay {
    position: fixed;
    inset: 0;
    z-index: 99999;
    background: var(--studio-surface);
    color: var(--studio-text);
    display: none;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    padding: 24px;
    text-align: center;
  }
  @keyframes __studio_pulse {
    0%, 100% { opacity: 0.45; }
    50% { opacity: 0.95; }
  }
  .__studio_skel {
    background: rgba(148, 163, 184, 0.28);
    border-radius: var(--studio-radius);
    animation: __studio_pulse 1.3s ease-in-out infinite;
  }
</style>
</head>
<body>
${a}
<div id="__studio_state_overlay"></div>
<script>
(function() {
  var SCREEN_ID = ${JSON.stringify(r)};
  var redlineOn = false;
  document.addEventListener('contextmenu', function(e) {
    if (!e.target || !(e.target.closest && e.target.closest('input, textarea, [contenteditable="true"]'))) {
      e.preventDefault();
    }
  });

  function escHtml(s) {
    return String(s || '').replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;');
  }

  function renderStateOverlay(state, desc) {
    var box = document.getElementById('__studio_state_overlay');
    if (!box) return;
    if (!state || state === 'normal') {
      box.style.display = 'none';
      box.innerHTML = '';
      return;
    }
    box.style.display = 'flex';
    if (state === 'loading') {
      box.innerHTML =
        '<div style="width:100%;max-width:340px;display:flex;flex-direction:column;gap:12px">' +
        '<div class="__studio_skel" style="height:28px;width:55%"></div>' +
        '<div class="__studio_skel" style="height:84px;width:100%"></div>' +
        '<div class="__studio_skel" style="height:64px;width:100%"></div>' +
        '<div class="__studio_skel" style="height:64px;width:85%"></div>' +
        '<div style="font-size:11.5px;color:var(--studio-muted);margin-top:6px">加载态预览 · ' + escHtml(desc || '正在拉取业务数据...') + '</div>' +
        '</div>';
    } else if (state === 'empty') {
      box.innerHTML =
        '<div style="max-width:290px;background:var(--studio-card);border:1px dashed rgba(148,163,184,0.5);border-radius:var(--studio-radius);padding:24px 18px;display:flex;flex-direction:column;align-items:center;gap:10px">' +
        '<div style="width:44px;height:44px;border-radius:999px;background:rgba(148,163,184,0.16);display:flex;align-items:center;justify-content:center;font-size:20px">📭</div>' +
        '<div style="font-weight:700;font-size:14px">暂无数据（空态）</div>' +
        '<div style="font-size:12px;color:var(--studio-muted);line-height:1.6">' + escHtml(desc || '当前页面还没有可展示的业务记录') + '</div>' +
        '<button type="button" onclick="window.parent.postMessage({type:\\'STUDIO_RESET_STATE\\',screenId:SCREEN_ID},\\'*\\')" style="margin-top:4px;border:0;background:var(--studio-brand);color:#fff;padding:8px 16px;border-radius:var(--studio-radius);font-size:12px;font-weight:600;cursor:pointer">返回正常态</button>' +
        '</div>';
    } else if (state === 'error') {
      box.innerHTML =
        '<div style="max-width:300px;background:var(--studio-card);border:1px solid rgba(239,68,68,0.35);border-radius:var(--studio-radius);padding:24px 18px;display:flex;flex-direction:column;align-items:center;gap:10px">' +
        '<div style="width:44px;height:44px;border-radius:999px;background:rgba(239,68,68,0.12);color:#dc2626;display:flex;align-items:center;justify-content:center;font-size:20px;font-weight:800">!</div>' +
        '<div style="font-weight:700;font-size:14px;color:#dc2626">加载异常（异常态）</div>' +
        '<div style="font-size:12px;color:var(--studio-muted);line-height:1.6">' + escHtml(desc || '接口响应超时或服务异常，请稍后重试') + '</div>' +
        '<button type="button" onclick="window.parent.postMessage({type:\\'STUDIO_RESET_STATE\\',screenId:SCREEN_ID},\\'*\\')" style="margin-top:4px;border:0;background:#dc2626;color:#fff;padding:8px 16px;border-radius:var(--studio-radius);font-size:12px;font-weight:600;cursor:pointer">重新加载</button>' +
        '</div>';
    }
  }

  function rgbToHex(rgb) {
    var m = /^rgba?\\((\\d+),\\s*(\\d+),\\s*(\\d+)/.exec(rgb || '');
    if (!m) return rgb || 'transparent';
    var h = function(n){ return Number(n).toString(16).padStart(2, '0'); };
    return ('#' + h(m[1]) + h(m[2]) + h(m[3])).toUpperCase();
  }

  function measure(el) {
    if (!el || el === document.body || el === document.documentElement) return null;
    var node = el.closest ? (el.closest('[data-inspect]') || el) : el;
    if (!node || node === document.body || node === document.documentElement || node.id === '__studio_state_overlay') return null;
    var r = node.getBoundingClientRect();
    var cs = window.getComputedStyle(node);
    var left = Math.max(0, Math.round(r.left));
    var top = Math.max(0, Math.round(r.top));
    var width = Math.round(r.width);
    var height = Math.round(r.height);
    var rightGap = Math.max(0, Math.round(window.innerWidth - r.right));
    var bottomGap = Math.max(0, Math.round(window.innerHeight - r.bottom));
    var color = rgbToHex(cs.color);
    var bg = cs.backgroundColor === 'rgba(0, 0, 0, 0)' ? 'transparent' : rgbToHex(cs.backgroundColor);
    return {
      tag: node.tagName.toLowerCase(),
      inspectKey: node.getAttribute('data-inspect') || node.tagName.toLowerCase(),
      left: left,
      top: top,
      width: width,
      height: height,
      rightGap: rightGap,
      bottomGap: bottomGap,
      fontSize: cs.fontSize,
      fontWeight: cs.fontWeight,
      color: color,
      backgroundColor: bg,
      borderRadius: cs.borderRadius,
      padding: cs.padding,
      cssSnippet: [
        'width: ' + width + 'px;',
        'height: ' + height + 'px;',
        'font-size: ' + cs.fontSize + ';',
        'font-weight: ' + cs.fontWeight + ';',
        'color: ' + color + ';',
        'background: ' + bg + ';',
        'border-radius: ' + cs.borderRadius + ';',
        'padding: ' + cs.padding + ';'
      ].join('\\n'),
      tailwindHint: 'w-[' + width + 'px] h-[' + height + 'px] text-[' + cs.fontSize + '] rounded-[' + cs.borderRadius + '] text-[' + color + ']',
      outerHtmlSnippet: String(node.outerHTML || '').replace(/\\s+/g, ' ').slice(0, 360)
    };
  }

  window.addEventListener('message', function(ev) {
    if (ev.source !== window.parent) return;
    var d = ev.data || {};
    if (d.screenId !== SCREEN_ID) return;
    if (d.type === 'STUDIO_SET_REDLINE') {
      redlineOn = !!d.enabled;
      document.body.style.cursor = redlineOn ? 'pointer' : '';
    } else if (d.type === 'STUDIO_SET_STATE') {
      renderStateOverlay(d.state, d.desc);
    } else if (d.type === 'STUDIO_SET_TOKENS' && d.tokens) {
      var t = d.tokens;
      var root = document.documentElement.style;
      root.setProperty('--studio-brand', t.brandColor);
      root.setProperty('--studio-brand-2', t.brandSecondary);
      root.setProperty('--studio-surface', t.surfaceBg);
      root.setProperty('--studio-card', t.cardBg);
      root.setProperty('--studio-text', t.textPrimary);
      root.setProperty('--studio-muted', t.textMuted);
      root.setProperty('--studio-radius', t.radiusPx + 'px');
      root.setProperty('--studio-font-scale', String(t.fontScale));
      root.setProperty('--studio-safe-bottom', t.safeAreaBottom ? '18px' : '8px');
    }
  });

  document.addEventListener('mousemove', function(e) {
    if (!redlineOn) return;
    var m = measure(e.target);
    if (m) window.parent.postMessage({ type: 'STUDIO_REDLINE_HOVER', screenId: SCREEN_ID, measure: m }, '*');
  }, true);

  document.addEventListener('mouseleave', function() {
    if (!redlineOn) return;
    window.parent.postMessage({ type: 'STUDIO_REDLINE_HOVER', screenId: SCREEN_ID, measure: null }, '*');
  });

  document.addEventListener('click', function(e) {
    if (redlineOn) {
      e.preventDefault();
      e.stopPropagation();
      var m = measure(e.target);
      if (m) window.parent.postMessage({ type: 'STUDIO_REDLINE_LOCK', screenId: SCREEN_ID, measure: m }, '*');
      return;
    }
    var navNode = e.target && e.target.closest ? e.target.closest('[data-studio-nav]') : null;
    if (navNode) {
      var targetId = navNode.getAttribute('data-studio-nav');
      if (targetId) {
        e.preventDefault();
        window.parent.postMessage({ type: 'STUDIO_NAVIGATE', screenId: SCREEN_ID, targetScreenId: targetId }, '*');
      }
    }
  }, true);
})();
<\/script>
</body>
</html>`}const U=M.memo(function({screenId:a,htmlCode:t,tokens:i,interactive:d,redlineEnabled:l=!1,previewState:h="normal",stateDescriptions:f,onRedlineHover:o,onRedlineLock:p,onNavigate:s,onResetState:n}){const u=S.useRef(null),g=S.useRef(i),x=S.useMemo(()=>P(a,t,g.current,d,l),[a,t,d,l]),y=(f==null?void 0:f[h])||"";S.useEffect(()=>{var m;const e=(m=u.current)==null?void 0:m.contentWindow;e&&e.postMessage({type:"STUDIO_SET_TOKENS",screenId:a,tokens:i},"*")},[a,i]),S.useEffect(()=>{var m;const e=(m=u.current)==null?void 0:m.contentWindow;e&&e.postMessage({type:"STUDIO_SET_REDLINE",screenId:a,enabled:l},"*")},[a,l]),S.useEffect(()=>{var m;const e=(m=u.current)==null?void 0:m.contentWindow;e&&e.postMessage({type:"STUDIO_SET_STATE",screenId:a,state:h,desc:y},"*")},[a,h,y]),S.useEffect(()=>{const e=m=>{var v;if(m.source!==((v=u.current)==null?void 0:v.contentWindow))return;const w=m.data;!w||w.screenId!==a||(l&&w.type==="STUDIO_REDLINE_HOVER"?o==null||o(w.measure??null):l&&w.type==="STUDIO_REDLINE_LOCK"&&w.measure?p==null||p(w.measure):w.type==="STUDIO_NAVIGATE"&&w.targetScreenId?s==null||s(w.targetScreenId):w.type==="STUDIO_RESET_STATE"&&(n==null||n()))};return window.addEventListener("message",e),()=>window.removeEventListener("message",e)},[a,l,o,p,s,n]);const b=()=>{var m;const e=(m=u.current)==null?void 0:m.contentWindow;e&&(e.postMessage({type:"STUDIO_SET_TOKENS",screenId:a,tokens:i},"*"),e.postMessage({type:"STUDIO_SET_REDLINE",screenId:a,enabled:l},"*"),e.postMessage({type:"STUDIO_SET_STATE",screenId:a,state:h,desc:y},"*"))};return c.jsx("iframe",{ref:u,title:`live-sandbox-${a}`,srcDoc:x,sandbox:"allow-scripts",onLoad:b,className:`w-full h-full border-0 block ${d||l?"pointer-events-auto":"pointer-events-none"}`,style:{backgroundColor:i.surfaceBg}})}),J=M.memo(function({screen:a,tokens:t,interactive:i=!1,redlineEnabled:d=!1,previewState:l="normal",onResetPreviewState:h,onSandboxRedlineHover:f,onSandboxRedlineLock:o,onNavigate:p}){var x,y;const s={backgroundColor:t.surfaceBg,color:t.textPrimary,fontSize:`${Math.round(13*t.fontScale)}px`},n={backgroundColor:t.cardBg,borderRadius:`${t.radiusPx}px`},u={background:`linear-gradient(90deg, ${t.brandSecondary}, ${t.brandColor})`,borderRadius:`${Math.min(t.radiusPx+8,999)}px`,color:"#ffffff"};if((a.template==="uploaded-image"||a.imageDataUrl)&&a.imageDataUrl)return c.jsxs("div",{style:s,className:"w-full h-full flex flex-col overflow-auto bg-[#f4f5f7] items-center relative",children:[c.jsx("img",{src:a.imageDataUrl,alt:a.title,"data-inspect":"uploaded-design-image",className:"w-full h-auto block select-none"}),l!=="normal"&&c.jsx(N,{state:l,desc:((x=a.states)==null?void 0:x[l])||"",tokens:t,onReset:h})]});if(a.htmlCode&&a.htmlCode.trim().length>0)return c.jsx(U,{screenId:a.id,htmlCode:a.htmlCode,tokens:t,interactive:i,redlineEnabled:d,previewState:l,stateDescriptions:a.states,onRedlineHover:f,onRedlineLock:o,onNavigate:p,onResetState:h});const g=a.customSections??[];return c.jsxs("div",{style:s,className:"w-full h-full flex flex-col overflow-hidden relative select-none",children:[c.jsxs("div",{"data-inspect":"screen-header",className:"px-4 py-3 shrink-0 text-white",style:{background:`linear-gradient(135deg, ${t.brandColor}, ${t.brandSecondary})`},children:[c.jsx("div",{className:"font-bold text-[15px] truncate",children:a.title}),c.jsx("div",{className:"text-[11px] font-mono opacity-85 truncate mt-0.5",children:a.route||`/${a.id}`})]}),c.jsxs("div",{className:"flex-1 overflow-y-auto p-3.5 space-y-3",children:[a.summary&&c.jsxs("div",{"data-inspect":"screen-summary-card",style:n,className:"p-3 border border-black/8 text-[12px] leading-relaxed",children:[c.jsxs("div",{className:"text-[11px] font-semibold mb-1 flex items-center gap-1",style:{color:t.brandColor},children:[c.jsx(R,{className:"w-3 h-3"}),"页面目标说明"]}),c.jsx("div",{style:{color:t.textMuted},children:a.summary})]}),g.length>0?g.map(b=>c.jsxs("div",{"data-inspect":`section-${b.id}`,style:n,className:"p-3 border border-black/8 space-y-1.5",children:[c.jsxs("div",{className:"flex items-center justify-between gap-2",children:[c.jsx("span",{className:"font-semibold text-[13px]",children:b.title}),b.badge&&c.jsx("span",{className:"px-2 py-0.5 rounded-full text-[10px] font-semibold text-white",style:{backgroundColor:t.brandColor},children:b.badge})]}),b.subtitle&&c.jsx("div",{className:"text-[11.5px]",style:{color:t.textMuted},children:b.subtitle}),b.items&&b.items.length>0&&c.jsx("ul",{className:"space-y-1 pt-1 text-[11.5px]",style:{color:t.textPrimary},children:b.items.map((e,m)=>c.jsxs("li",{className:"flex items-center gap-1.5",children:[c.jsx("span",{className:"w-1.5 h-1.5 rounded-full shrink-0",style:{backgroundColor:t.brandColor}}),c.jsx("span",{children:e})]},m))})]},b.id)):c.jsxs("div",{"data-inspect":"empty-wireframe-hint",style:n,className:"p-5 border border-dashed border-black/15 text-center space-y-2",children:[c.jsx(B,{className:"w-6 h-6 mx-auto opacity-45"}),c.jsx("div",{className:"font-semibold text-[12.5px]",children:"空白交互画板"}),c.jsx("div",{className:"text-[11px]",style:{color:t.textMuted},children:"双击打开精审，可一键套用交互原型模板或实时编辑 HTML 活代码"})]})]}),c.jsx("div",{"data-inspect":"screen-footer-cta",className:`px-3.5 pt-2 border-t border-black/8 bg-white/95 shrink-0 ${t.safeAreaBottom?"pb-4":"pb-2.5"}`,children:c.jsx("button",{type:"button",disabled:!i,style:u,className:"w-full py-2 font-semibold text-[12.5px]",children:"主操作按钮"})}),l!=="normal"&&c.jsx(N,{state:l,desc:((y=a.states)==null?void 0:y[l])||"",tokens:t,onReset:h})]})});function N({state:r,desc:a,tokens:t,onReset:i}){return c.jsx("div",{className:"absolute inset-0 z-20 flex flex-col items-center justify-center p-6 text-center backdrop-blur-[1px]",style:{backgroundColor:t.surfaceBg,color:t.textPrimary},children:r==="loading"?c.jsxs("div",{className:"w-full max-w-[280px] space-y-3",children:[c.jsx("div",{className:"h-6 w-1/2 rounded bg-slate-300/60 animate-pulse"}),c.jsx("div",{className:"h-20 w-full rounded-xl bg-slate-300/60 animate-pulse"}),c.jsx("div",{className:"h-14 w-full rounded-xl bg-slate-300/60 animate-pulse"}),c.jsxs("div",{className:"text-[11px]",style:{color:t.textMuted},children:["加载态 · ",a||"数据加载中..."]})]}):r==="empty"?c.jsxs("div",{className:"max-w-[260px] p-5 border border-dashed border-black/20 space-y-2.5",style:{backgroundColor:t.cardBg,borderRadius:`${t.radiusPx}px`},children:[c.jsx(L,{className:"w-7 h-7 mx-auto opacity-50"}),c.jsx("div",{className:"font-bold text-[13.5px]",children:"暂无数据（空态）"}),c.jsx("div",{className:"text-[11.5px]",style:{color:t.textMuted},children:a||"当前暂无可展示内容"}),i&&c.jsx("button",{type:"button",onClick:i,className:"px-3.5 py-1.5 rounded-lg text-white text-[11.5px] font-semibold",style:{backgroundColor:t.brandColor},children:"返回正常态"})]}):c.jsxs("div",{className:"max-w-[260px] p-5 border border-red-400/50 space-y-2.5",style:{backgroundColor:t.cardBg,borderRadius:`${t.radiusPx}px`},children:[c.jsx(O,{className:"w-7 h-7 mx-auto text-red-500"}),c.jsx("div",{className:"font-bold text-[13.5px] text-red-600",children:"异常态预览"}),c.jsx("div",{className:"text-[11.5px]",style:{color:t.textMuted},children:a||"请求失败，请检查网络后重试"}),i&&c.jsx("button",{type:"button",onClick:i,className:"px-3.5 py-1.5 rounded-lg bg-red-600 text-white text-[11.5px] font-semibold",children:"重试并恢复"})]})})}export{C,J as L,z as M,G as a,F as b,A as c,K as e,q as p,V as s,D as t};
