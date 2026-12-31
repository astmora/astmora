import type { ScreenStates } from "@/types";

export interface ScreenTemplatePreset {
  id: string;
  name: string;
  viewport: "mobile" | "desktop";
  category: string;
  description: string;
  defaultRoute: string;
  defaultSummary: string;
  states: ScreenStates;
  buildHtml: (title: string, route: string) => string;
}

function esc(raw: string): string {
  return String(raw || "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

export const SCREEN_TEMPLATE_PRESETS: ScreenTemplatePreset[] = [
  {
    id: "desktop-table",
    name: "SaaS 列表管理页",
    viewport: "desktop",
    category: "后台管理",
    description: "带搜索过滤、状态筛选、数据表格与新建弹层的标准管理页",
    defaultRoute: "/admin/list",
    defaultSummary: "支持关键词实时检索、状态标签筛选、批量操作与分页浏览",
    states: {
      normal: "展示完整筛选栏与分页数据列表",
      empty: "当前筛选条件下暂无记录，引导点击「+ 新建记录」",
      loading: "表格 5 行骨架屏与指标占位动画",
      error: "列表接口超时或权限不足，提供重试按钮",
    },
    buildHtml: (title, route) => `<style>
  .wrap { min-height: 100vh; background: var(--studio-surface); color: var(--studio-text); padding: 20px; display: flex; flex-direction: column; gap: 14px; }
  .top { display: flex; align-items: center; justify-content: space-between; gap: 12px; }
  .title { font-size: 18px; font-weight: 700; margin: 0; }
  .sub { font-size: 12px; color: var(--studio-muted); margin-top: 2px; font-family: monospace; }
  .btn-primary { background: var(--studio-brand); color: #fff; border: 0; padding: 8px 14px; border-radius: var(--studio-radius); font-size: 12px; font-weight: 600; cursor: pointer; }
  .btn-sec { background: var(--studio-card); color: var(--studio-text); border: 1px solid rgba(0,0,0,0.12); padding: 7px 12px; border-radius: var(--studio-radius); font-size: 12px; cursor: pointer; }
  .bar { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 10px; background: var(--studio-card); padding: 12px 14px; border-radius: var(--studio-radius); border: 1px solid rgba(0,0,0,0.07); }
  .search { border: 1px solid rgba(0,0,0,0.14); border-radius: 8px; padding: 7px 10px; font-size: 12px; width: 220px; outline: none; }
  .pills { display: flex; gap: 6px; }
  .pill { border: 1px solid rgba(0,0,0,0.1); background: transparent; padding: 5px 10px; border-radius: 999px; font-size: 11px; cursor: pointer; color: var(--studio-muted); }
  .pill.active { background: var(--studio-brand); color: #fff; border-color: var(--studio-brand); font-weight: 600; }
  .card { background: var(--studio-card); border-radius: var(--studio-radius); border: 1px solid rgba(0,0,0,0.07); overflow: hidden; }
  table { width: 100%; border-collapse: collapse; font-size: 12px; }
  th { text-align: left; padding: 10px 14px; font-size: 11px; color: var(--studio-muted); background: rgba(0,0,0,0.025); border-bottom: 1px solid rgba(0,0,0,0.06); }
  td { padding: 11px 14px; border-bottom: 1px solid rgba(0,0,0,0.05); }
  .tag { display: inline-block; padding: 2px 8px; border-radius: 999px; font-size: 10.5px; font-weight: 600; }
  .tag-ok { background: #ecfdf5; color: #047857; }
  .tag-warn { background: #fffbeb; color: #b45309; }
  .tag-muted { background: #f1f5f9; color: #475569; }
  .toast { position: fixed; bottom: 16px; right: 16px; background: #18181b; color: #fff; padding: 8px 14px; border-radius: 10px; font-size: 12px; display: none; }
</style>
<div class="wrap">
  <header class="top" data-inspect="page-header">
    <div>
      <h1 class="title">${esc(title)}</h1>
      <div class="sub">${esc(route)} · 实时筛选与列表管理</div>
    </div>
    <div style="display:flex;gap:8px">
      <button class="btn-sec" data-inspect="export-btn" onclick="showTip('已导出当前视图 CSV')">导出报表</button>
      <button class="btn-primary" data-inspect="primary-create-btn" onclick="addRow()">+ 新建记录</button>
    </div>
  </header>
  <section class="bar" data-inspect="filter-toolbar">
    <input id="q" class="search" placeholder="搜索编号、名称或负责人..." oninput="render()" />
    <div class="pills">
      <button class="pill active" onclick="setStatus('all', this)">全部</button>
      <button class="pill" onclick="setStatus('active', this)">进行中</button>
      <button class="pill" onclick="setStatus('review', this)">待审核</button>
      <button class="pill" onclick="setStatus('done', this)">已完成</button>
    </div>
  </section>
  <section class="card" data-inspect="data-table">
    <table>
      <thead><tr><th>编号</th><th>业务条目</th><th>负责人</th><th>状态</th><th>更新时间</th></tr></thead>
      <tbody id="tbody"></tbody>
    </table>
  </section>
</div>
<div id="toast" class="toast"></div>
<script>
  var statusFilter = 'all';
  var rows = [
    { id: 'REC-101', name: '核心下单风控规则升级', owner: '林产品', st: 'active', label: '进行中', cls: 'tag-warn', at: '10 分钟前' },
    { id: 'REC-102', name: '多端 Design Token 换肤引擎', owner: '陈研发', st: 'done', label: '已完成', cls: 'tag-ok', at: '2 小时前' },
    { id: 'REC-103', name: '第三方支付回调幂等校验', owner: '周架构', st: 'review', label: '待审核', cls: 'tag-muted', at: '昨天 18:40' },
    { id: 'REC-104', name: '大促压测熔断阈值配置', owner: '吴测试', st: 'active', label: '进行中', cls: 'tag-warn', at: '昨天 14:15' }
  ];
  function showTip(m){ var t=document.getElementById('toast'); t.textContent=m; t.style.display='block'; setTimeout(function(){t.style.display='none';},1800); }
  function setStatus(st, el){ statusFilter=st; document.querySelectorAll('.pill').forEach(function(p){p.classList.remove('active');}); el.classList.add('active'); render(); }
  function addRow(){ var n=rows.length+101; rows.unshift({id:'REC-'+n,name:'新建业务配置条目 #'+n,owner:'当前成员',st:'active',label:'进行中',cls:'tag-warn',at:'刚刚'}); render(); showTip('已添加 REC-'+n); }
  function render(){
    var q=(document.getElementById('q').value||'').toLowerCase();
    var list=rows.filter(function(r){ return (statusFilter==='all'||r.st===statusFilter) && (!q || r.id.toLowerCase().includes(q) || r.name.toLowerCase().includes(q) || r.owner.toLowerCase().includes(q)); });
    document.getElementById('tbody').innerHTML = list.length ? list.map(function(r){
      return '<tr><td style="font-family:monospace;color:var(--studio-muted)">'+r.id+'</td><td style="font-weight:600">'+r.name+'</td><td>'+r.owner+'</td><td><span class="tag '+r.cls+'">'+r.label+'</span></td><td style="color:var(--studio-muted)">'+r.at+'</td></tr>';
    }).join('') : '<tr><td colspan="5" style="text-align:center;padding:28px;color:var(--studio-muted)">未找到匹配记录</td></tr>';
  }
  render();
</script>`,
  },
  {
    id: "desktop-dashboard",
    name: "数据仪表盘与 KPI 总览",
    viewport: "desktop",
    category: "数据分析",
    description: "4 维指标卡、周期切换与可视化趋势柱图",
    defaultRoute: "/dashboard",
    defaultSummary: "聚合核心业务转化率、吞吐趋势与待办告警",
    states: {
      normal: "展示完整 KPI 卡片、趋势图表与异常列表",
      empty: "尚未接入指标数据源，提示前往配置采集埋点",
      loading: "指标数值与图表区域脉动骨架加载态",
      error: "报表查询服务异常，展示降级缓存时间与重试入口",
    },
    buildHtml: (title, route) => `<style>
  .wrap { min-height: 100vh; background: var(--studio-surface); color: var(--studio-text); padding: 20px; display: flex; flex-direction: column; gap: 14px; }
  .head { display: flex; justify-content: space-between; align-items: center; }
  .tabs { display: inline-flex; background: var(--studio-card); border: 1px solid rgba(0,0,0,0.08); border-radius: 10px; padding: 3px; gap: 2px; }
  .tab { border: 0; background: transparent; padding: 5px 12px; border-radius: 7px; font-size: 11.5px; cursor: pointer; color: var(--studio-muted); }
  .tab.active { background: var(--studio-brand); color: #fff; font-weight: 600; }
  .kpis { display: grid; grid-template-columns: repeat(4, 1fr); gap: 12px; }
  .kpi { background: var(--studio-card); border: 1px solid rgba(0,0,0,0.07); border-radius: var(--studio-radius); padding: 14px; }
  .kpi-label { font-size: 11px; color: var(--studio-muted); }
  .kpi-val { font-size: 22px; font-weight: 800; margin-top: 6px; font-family: ui-monospace, monospace; }
  .kpi-delta { font-size: 11px; margin-top: 4px; color: var(--studio-brand); font-weight: 600; }
  .grid { display: grid; grid-template-columns: 2fr 1fr; gap: 12px; flex: 1; }
  .panel { background: var(--studio-card); border: 1px solid rgba(0,0,0,0.07); border-radius: var(--studio-radius); padding: 16px; display: flex; flex-direction: column; gap: 12px; }
  .bars { display: flex; align-items: flex-end; gap: 12px; height: 170px; padding-top: 12px; }
  .bar-col { flex: 1; display: flex; flex-direction: column; align-items: center; gap: 6px; height: 100%; justify-content: flex-end; }
  .bar-fill { width: 100%; border-radius: 6px 6px 0 0; background: linear-gradient(180deg, var(--studio-brand), var(--studio-brand-2)); transition: height .25s ease; }
  .bar-lbl { font-size: 10.5px; color: var(--studio-muted); }
</style>
<div class="wrap">
  <div class="head" data-inspect="dashboard-header">
    <div>
      <div style="font-size:18px;font-weight:700">${esc(title)}</div>
      <div style="font-size:11.5px;color:var(--studio-muted);font-family:monospace">${esc(route)}</div>
    </div>
    <div class="tabs" data-inspect="range-tabs">
      <button class="tab active" onclick="pick('7d',this)">近 7 天</button>
      <button class="tab" onclick="pick('30d',this)">近 30 天</button>
      <button class="tab" onclick="pick('q',this)">本季度</button>
    </div>
  </div>
  <div class="kpis" data-inspect="kpi-grid">
    <div class="kpi"><div class="kpi-label">活跃请求量</div><div id="k1" class="kpi-val">128.4k</div><div class="kpi-delta">+14.2%</div></div>
    <div class="kpi"><div class="kpi-label">核心转化率</div><div id="k2" class="kpi-val">36.8%</div><div class="kpi-delta">+3.1%</div></div>
    <div class="kpi"><div class="kpi-label">P95 响应耗时</div><div id="k3" class="kpi-val">142ms</div><div class="kpi-delta">-18ms</div></div>
    <div class="kpi"><div class="kpi-label">线上零故障率</div><div id="k4" class="kpi-val">99.96%</div><div class="kpi-delta">SLA 达标</div></div>
  </div>
  <div class="grid">
    <div class="panel" data-inspect="trend-chart">
      <div style="font-size:13px;font-weight:700">吞吐趋势分布</div>
      <div id="bars" class="bars"></div>
    </div>
    <div class="panel" data-inspect="alert-feed">
      <div style="font-size:13px;font-weight:700">实时动态与告警</div>
      <div style="font-size:12px;display:flex;flex-direction:column;gap:10px">
        <div style="padding:10px;border-radius:8px;background:rgba(0,0,0,0.03)"><strong>v4.0 发布门禁通过</strong><div style="color:var(--studio-muted);font-size:11px;margin-top:2px">覆盖率 94.2% · 0 阻断缺陷</div></div>
        <div style="padding:10px;border-radius:8px;background:rgba(0,0,0,0.03)"><strong>支付网关延迟回落</strong><div style="color:var(--studio-muted);font-size:11px;margin-top:2px">已自动恢复至 95ms 基线</div></div>
      </div>
    </div>
  </div>
</div>
<script>
  var datasets = {
    '7d': { k: ['128.4k','36.8%','142ms','99.96%'], b: [['周一',48],['周二',62],['周三',54],['周四',78],['周五',91],['周六',68],['周日',84]] },
    '30d': { k: ['512.0k','38.4%','136ms','99.98%'], b: [['第1周',60],['第2周',72],['第3周',88],['第4周',95]] },
    'q': { k: ['1.64M','41.2%','129ms','99.99%'], b: [['1月',65],['2月',79],['3月',96]] }
  };
  function pick(key, el){
    document.querySelectorAll('.tab').forEach(function(t){t.classList.remove('active');});
    if(el) el.classList.add('active');
    var d = datasets[key];
    document.getElementById('k1').textContent=d.k[0];
    document.getElementById('k2').textContent=d.k[1];
    document.getElementById('k3').textContent=d.k[2];
    document.getElementById('k4').textContent=d.k[3];
    document.getElementById('bars').innerHTML=d.b.map(function(x){
      return '<div class="bar-col"><div class="bar-fill" style="height:'+x[1]+'%"></div><div class="bar-lbl">'+x[0]+'</div></div>';
    }).join('');
  }
  pick('7d', document.querySelector('.tab'));
</script>`,
  },
  {
    id: "desktop-form",
    name: "分步配置表单向导",
    viewport: "desktop",
    category: "流程配置",
    description: "三步式向导、表单字段校验与即时提交反馈",
    defaultRoute: "/wizard/create",
    defaultSummary: "引导用户完成基础信息、规则策略与确认发布三个步骤",
    states: {
      normal: "分步表单可交互填写并切换下一步",
      empty: "首次进入展示默认引导与推荐配置模板",
      loading: "提交校验与异步落库中（按钮禁用防重）",
      error: "表单字段校验未通过或后端幂等冲突提示",
    },
    buildHtml: (title, route) => `<style>
  .wrap { min-height: 100vh; background: var(--studio-surface); color: var(--studio-text); padding: 24px; display: flex; justify-content: center; }
  .shell { width: 100%; max-width: 680px; background: var(--studio-card); border-radius: var(--studio-radius); border: 1px solid rgba(0,0,0,0.08); padding: 22px; display: flex; flex-direction: column; gap: 18px; }
  .steps { display: flex; gap: 12px; border-bottom: 1px solid rgba(0,0,0,0.07); padding-bottom: 14px; }
  .step { flex: 1; display: flex; align-items: center; gap: 8px; font-size: 12px; color: var(--studio-muted); }
  .step.active { color: var(--studio-text); font-weight: 700; }
  .num { width: 22px; height: 22px; border-radius: 999px; display: flex; align-items: center; justify-content: center; font-size: 11px; border: 1px solid rgba(0,0,0,0.15); }
  .step.active .num { background: var(--studio-brand); color: #fff; border-color: var(--studio-brand); }
  .field { display: flex; flex-direction: column; gap: 6px; margin-bottom: 12px; }
  label { font-size: 12px; font-weight: 600; }
  input, select, textarea { border: 1px solid rgba(0,0,0,0.14); border-radius: 8px; padding: 9px 11px; font-size: 12.5px; outline: none; }
  .foot { display: flex; justify-content: space-between; padding-top: 12px; border-top: 1px solid rgba(0,0,0,0.07); }
  .btn { padding: 8px 16px; border-radius: var(--studio-radius); font-size: 12px; font-weight: 600; cursor: pointer; border: 1px solid rgba(0,0,0,0.14); background: var(--studio-card); }
  .btn-p { background: var(--studio-brand); color: #fff; border-color: var(--studio-brand); }
</style>
<div class="wrap">
  <div class="shell" data-inspect="wizard-card">
    <div>
      <div style="font-size:17px;font-weight:700">${esc(title)}</div>
      <div style="font-size:11.5px;color:var(--studio-muted);font-family:monospace">${esc(route)}</div>
    </div>
    <div class="steps" data-inspect="stepper">
      <div id="s1" class="step active"><span class="num">1</span>基础信息</div>
      <div id="s2" class="step"><span class="num">2</span>规则策略</div>
      <div id="s3" class="step"><span class="num">3</span>预览确认</div>
    </div>
    <div id="body" data-inspect="form-body"></div>
    <div class="foot" data-inspect="wizard-footer">
      <button class="btn" onclick="go(-1)">上一步</button>
      <button id="nextBtn" class="btn btn-p" onclick="go(1)">下一步</button>
    </div>
  </div>
</div>
<script>
  var step=1, form={ name:'核心渠道自动审批流', mode:'严格校验', note:'超额自动升级二级审批' };
  function render(){
    [1,2,3].forEach(function(i){ document.getElementById('s'+i).className='step'+(i===step?' active':''); });
    var b=document.getElementById('body');
    if(step===1){
      b.innerHTML='<div class="field"><label>方案名称 *</label><input value="'+form.name+'" oninput="form.name=this.value"/></div><div class="field"><label>执行策略</label><select onchange="form.mode=this.value"><option'+(form.mode==='严格校验'?' selected':'')+'>严格校验</option><option'+(form.mode==='灰度放行'?' selected':'')+'>灰度放行</option></select></div>';
    } else if(step===2){
      b.innerHTML='<div class="field"><label>兜底与降级说明</label><textarea rows="4" oninput="form.note=this.value">'+form.note+'</textarea></div>';
    } else {
      b.innerHTML='<div style="padding:14px;border-radius:10px;background:rgba(0,0,0,0.03);font-size:12.5px;line-height:1.8"><div><strong>方案名称：</strong>'+form.name+'</div><div><strong>策略模式：</strong>'+form.mode+'</div><div><strong>降级说明：</strong>'+form.note+'</div></div>';
    }
    document.getElementById('nextBtn').textContent = step===3 ? '确认提交' : '下一步';
  }
  function go(d){ if(step===3 && d>0){ document.getElementById('body').innerHTML='<div style="text-align:center;padding:30px;color:var(--studio-brand);font-weight:700">✓ 配置已提交并生效</div>'; return; } step=Math.max(1,Math.min(3,step+d)); render(); }
  render();
</script>`,
  },
  {
    id: "desktop-auth",
    name: "登录 / 鉴权入口页",
    viewport: "desktop",
    category: "账号安全",
    description: "账号密码 / 验证码双切、SSO 免登入口与错误校验",
    defaultRoute: "/login",
    defaultSummary: "支持账号密码、手机验证码与企业 SSO 登录",
    states: {
      normal: "展示完整登录卡片与切换方式",
      empty: "首次进入未填充历史账号",
      loading: "登录鉴权请求中，展示加载旋转态",
      error: "密码错误或验证码失效，提示剩余重试次数",
    },
    buildHtml: (title, route) => `<style>
  .wrap { min-height: 100vh; background: var(--studio-surface); display: flex; align-items: center; justify-content: center; padding: 20px; }
  .card { width: 380px; background: var(--studio-card); border-radius: var(--studio-radius); border: 1px solid rgba(0,0,0,0.08); padding: 26px; box-shadow: 0 18px 40px -18px rgba(0,0,0,0.16); display: flex; flex-direction: column; gap: 14px; }
  .tabs { display: grid; grid-template-columns: 1fr 1fr; background: rgba(0,0,0,0.04); padding: 3px; border-radius: 10px; }
  .tab { border: 0; background: transparent; padding: 7px; border-radius: 8px; font-size: 12px; cursor: pointer; color: var(--studio-muted); }
  .tab.active { background: var(--studio-card); color: var(--studio-text); font-weight: 700; box-shadow: 0 1px 3px rgba(0,0,0,0.08); }
  input { width: 100%; border: 1px solid rgba(0,0,0,0.14); border-radius: 8px; padding: 10px 12px; font-size: 12.5px; outline: none; }
  .btn-p { width: 100%; border: 0; padding: 10px; border-radius: var(--studio-radius); background: var(--studio-brand); color: #fff; font-weight: 700; font-size: 13px; cursor: pointer; }
  .btn-s { width: 100%; border: 1px solid rgba(0,0,0,0.14); padding: 9px; border-radius: var(--studio-radius); background: transparent; color: var(--studio-text); font-size: 12px; cursor: pointer; }
</style>
<div class="wrap">
  <div class="card" data-inspect="auth-card">
    <div>
      <div style="font-size:19px;font-weight:800">${esc(title)}</div>
      <div style="font-size:11.5px;color:var(--studio-muted);margin-top:3px">${esc(route)} · 统一身份认证</div>
    </div>
    <div class="tabs" data-inspect="auth-tabs">
      <button id="t1" class="tab active" onclick="sw('pwd')">密码登录</button>
      <button id="t2" class="tab" onclick="sw('otp')">验证码登录</button>
    </div>
    <input id="acc" placeholder="邮箱 / 手机号 / 账号名" value="demo@example.com" />
    <input id="sec" type="password" placeholder="请输入登录密码" value="••••••••" />
    <div id="msg" style="font-size:11.5px;color:var(--studio-brand);min-height:16px"></div>
    <button class="btn-p" data-inspect="login-submit" onclick="document.getElementById('msg').textContent='✓ 校验通过，正在进入工作台...'">立即登录</button>
    <button class="btn-s" data-inspect="sso-btn" onclick="document.getElementById('msg').textContent='✓ 已通过企业 SSO 自动免登'">使用 Astmora SSO 免登</button>
  </div>
</div>
<script>
  function sw(m){
    document.getElementById('t1').className='tab'+(m==='pwd'?' active':'');
    document.getElementById('t2').className='tab'+(m==='otp'?' active':'');
    var s=document.getElementById('sec');
    s.type=m==='pwd'?'password':'text';
    s.value=m==='pwd'?'••••••••':'';
    s.placeholder=m==='pwd'?'请输入登录密码':'请输入 6 位动态验证码';
  }
</script>`,
  },
  {
    id: "mobile-feed",
    name: "移动端首页 / 信息流",
    viewport: "mobile",
    category: "移动端核心",
    description: "品牌顶栏、分类筛选胶囊、双列卡片流与安全区底部导航",
    defaultRoute: "/m/home",
    defaultSummary: "承载搜索入口、分类频道切换与推荐内容双列瀑布流",
    states: {
      normal: "展示完整搜索栏、推荐频道与内容流",
      empty: "当前频道暂无内容，提供切换推荐频道按钮",
      loading: "首屏 Banner 与卡片骨架屏加载",
      error: "弱网加载失败，提供下拉刷新与一键重试",
    },
    buildHtml: (title, route) => `<style>
  .app { min-height: 100vh; display: flex; flex-direction: column; background: var(--studio-surface); color: var(--studio-text); }
  .hero { background: linear-gradient(135deg, var(--studio-brand), var(--studio-brand-2)); color: #fff; padding: 14px 14px 12px; }
  .sbox { margin-top: 10px; background: rgba(255,255,255,0.96); border-radius: 999px; padding: 7px 12px; display: flex; align-items: center; gap: 6px; }
  .sbox input { border: 0; outline: none; background: transparent; width: 100%; font-size: 12px; color: #111; }
  .cats { display: flex; gap: 6px; padding: 10px 12px 4px; overflow-x: auto; }
  .cat { border: 0; background: var(--studio-card); color: var(--studio-muted); padding: 5px 12px; border-radius: 999px; font-size: 11px; cursor: pointer; white-space: nowrap; }
  .cat.active { background: var(--studio-brand); color: #fff; font-weight: 600; }
  .grid { padding: 10px 12px; display: grid; grid-template-columns: 1fr 1fr; gap: 10px; flex: 1; align-content: start; }
  .item { background: var(--studio-card); border-radius: var(--studio-radius); overflow: hidden; border: 1px solid rgba(0,0,0,0.06); }
  .thumb { height: 92px; display: flex; align-items: center; justify-content: center; font-size: 28px; color: #fff; }
  .nav { background: var(--studio-card); border-top: 1px solid rgba(0,0,0,0.08); display: flex; justify-content: space-around; padding: 8px 6px var(--studio-safe-bottom); font-size: 10.5px; }
</style>
<div class="app">
  <div class="hero" data-inspect="mobile-header">
    <div style="display:flex;justify-content:space-between;align-items:center">
      <strong style="font-size:15px">${esc(title)}</strong>
      <span style="font-size:10px;opacity:0.85;font-family:monospace">${esc(route)}</span>
    </div>
    <div class="sbox"><input id="mq" placeholder="搜索精选服务与内容..." oninput="render()" /></div>
  </div>
  <div class="cats" data-inspect="category-pills">
    <button class="cat active" onclick="pick('all',this)">推荐</button>
    <button class="cat" onclick="pick('hot',this)">热门精选</button>
    <button class="cat" onclick="pick('new',this)">最新上架</button>
  </div>
  <div id="list" class="grid" data-inspect="feed-grid"></div>
  <nav class="nav" data-inspect="bottom-tab-bar">
    <span style="color:var(--studio-brand);font-weight:700">首页</span>
    <span style="color:var(--studio-muted)">发现</span>
    <span style="color:var(--studio-muted)">消息</span>
    <span style="color:var(--studio-muted)">我的</span>
  </nav>
</div>
<script>
  var cat='all', items=[
    {c:'hot',t:'极速智能协同方案',p:'¥199',bg:'linear-gradient(135deg,#0f766e,#14b8a6)',ico:'⚡'},
    {c:'new',t:'团队研发效率套件',p:'¥299',bg:'linear-gradient(135deg,#1d4ed8,#3b82f6)',ico:'🚀'},
    {c:'hot',t:'企业级质量门禁包',p:'¥499',bg:'linear-gradient(135deg,#7c2d12,#ea580c)',ico:'🛡️'},
    {c:'new',t:'交互原型资产库',p:'¥129',bg:'linear-gradient(135deg,#4c1d95,#8b5cf6)',ico:'🎨'}
  ];
  function pick(c,el){ cat=c; document.querySelectorAll('.cat').forEach(function(x){x.classList.remove('active');}); el.classList.add('active'); render(); }
  function render(){
    var q=(document.getElementById('mq').value||'').toLowerCase();
    var arr=items.filter(function(i){ return (cat==='all'||i.c===cat) && (!q||i.t.toLowerCase().includes(q)); });
    document.getElementById('list').innerHTML=arr.map(function(i){
      return '<div class="item"><div class="thumb" style="background:'+i.bg+'">'+i.ico+'</div><div style="padding:8px"><div style="font-size:12px;font-weight:600">'+i.t+'</div><div style="margin-top:4px;font-weight:700;color:var(--studio-brand);font-size:13px">'+i.p+'</div></div></div>';
    }).join('');
  }
  render();
</script>`,
  },
  {
    id: "mobile-detail",
    name: "移动端详情与规格选择",
    viewport: "mobile",
    category: "移动端核心",
    description: "头图展示、交互式规格切换、数量加减与底部吸底操作栏",
    defaultRoute: "/m/detail",
    defaultSummary: "展示核心详情、实时规格价格联动与主操作提交入口",
    states: {
      normal: "展示完整详情、可选规格与吸底主操作按钮",
      empty: "对象已下架或不存在，引导返回首页",
      loading: "头图与正文骨架屏加载态",
      error: "库存校验失败或请求超时，底部提示重试",
    },
    buildHtml: (title, route) => `<style>
  .app { min-height: 100vh; display: flex; flex-direction: column; background: var(--studio-surface); color: var(--studio-text); }
  .banner { height: 185px; background: linear-gradient(135deg, var(--studio-brand), var(--studio-brand-2)); color: #fff; padding: 14px; display: flex; flex-direction: column; justify-content: space-between; }
  .main { flex: 1; padding: 12px; display: flex; flex-direction: column; gap: 10px; }
  .card { background: var(--studio-card); border-radius: var(--studio-radius); padding: 12px; border: 1px solid rgba(0,0,0,0.06); }
  .chips { display: flex; gap: 8px; flex-wrap: wrap; margin-top: 8px; }
  .chip { border: 1px solid rgba(0,0,0,0.14); background: transparent; padding: 6px 12px; border-radius: 8px; font-size: 11.5px; cursor: pointer; }
  .chip.active { border-color: var(--studio-brand); background: rgba(32,116,74,0.1); color: var(--studio-brand); font-weight: 700; }
  .cta { background: var(--studio-card); border-top: 1px solid rgba(0,0,0,0.08); padding: 10px 12px var(--studio-safe-bottom); display: flex; gap: 10px; align-items: center; }
  .btn { flex: 1; border: 0; border-radius: 999px; background: var(--studio-brand); color: #fff; padding: 11px; font-weight: 700; font-size: 13px; cursor: pointer; }
</style>
<div class="app">
  <div class="banner" data-inspect="detail-hero">
    <div style="display:flex;justify-content:space-between;font-size:11px;opacity:0.9"><span>← 返回</span><span>${esc(route)}</span></div>
    <div><div style="font-size:18px;font-weight:800">${esc(title)}</div><div style="font-size:11.5px;opacity:0.88;margin-top:3px">官方保障 · 实时库存校验</div></div>
  </div>
  <div class="main">
    <div class="card" data-inspect="price-card">
      <div style="display:flex;justify-content:space-between;align-items:baseline">
        <span id="price" style="font-size:22px;font-weight:800;color:var(--studio-brand)">¥299</span>
        <span style="font-size:11px;color:var(--studio-muted)">已售 1,240+</span>
      </div>
      <div style="font-size:12px;color:var(--studio-muted);margin-top:6px">支持 7 天无理由退换 · 企业开票</div>
    </div>
    <div class="card" data-inspect="spec-picker">
      <div style="font-size:12px;font-weight:700">选择规格版本</div>
      <div class="chips">
        <button class="chip active" onclick="setSpec(299,'标准版',this)">标准版 · ¥299</button>
        <button class="chip" onclick="setSpec(499,'专业版',this)">专业版 · ¥499</button>
        <button class="chip" onclick="setSpec(899,'团队版',this)">团队版 · ¥899</button>
      </div>
      <div style="display:flex;justify-content:space-between;align-items:center;margin-top:12px;font-size:12px">
        <span>数量</span>
        <div style="display:flex;align-items:center;gap:10px">
          <button class="chip" style="padding:3px 9px" onclick="chQty(-1)">-</button>
          <strong id="qty">1</strong>
          <button class="chip" style="padding:3px 9px" onclick="chQty(1)">+</button>
        </div>
      </div>
    </div>
    <div id="tip" style="font-size:11.5px;color:var(--studio-brand);text-align:center;min-height:16px"></div>
  </div>
  <div class="cta" data-inspect="bottom-cta">
    <div style="font-size:12px"><div style="color:var(--studio-muted);font-size:10px">合计</div><strong id="total" style="color:var(--studio-brand);font-size:15px">¥299</strong></div>
    <button class="btn" onclick="document.getElementById('tip').textContent='✓ 已加入待确认清单（'+specName+' × '+qty+'）'">立即办理</button>
  </div>
</div>
<script>
  var unit=299, qty=1, specName='标准版';
  function upd(){ document.getElementById('price').textContent='¥'+unit; document.getElementById('qty').textContent=qty; document.getElementById('total').textContent='¥'+(unit*qty); }
  function setSpec(p,n,el){ unit=p; specName=n; document.querySelectorAll('.chip').forEach(function(c){if(c.textContent.includes('¥'))c.classList.remove('active');}); el.classList.add('active'); upd(); }
  function chQty(d){ qty=Math.max(1,qty+d); upd(); }
</script>`,
  },
  {
    id: "mobile-checkout",
    name: "移动端确认表单 / 下单页",
    viewport: "mobile",
    category: "交易履约",
    description: "地址卡片、优惠券勾选实时算价与防重复提交按钮",
    defaultRoute: "/m/checkout",
    defaultSummary: "核对收货/联系信息、优惠折扣与最终应付金额并提交",
    states: {
      normal: "展示完整明细与可点击提交按钮",
      empty: "待结算清单为空，引导返回挑选",
      loading: "正在校验优惠券与生成单据",
      error: "支付通道异常或库存不足，弹窗提示",
    },
    buildHtml: (title, route) => `<style>
  .app { min-height: 100vh; display: flex; flex-direction: column; background: var(--studio-surface); color: var(--studio-text); }
  .top { background: var(--studio-card); padding: 12px 14px; border-bottom: 1px solid rgba(0,0,0,0.06); font-weight: 700; font-size: 14px; display: flex; justify-content: space-between; }
  .main { flex: 1; padding: 12px; display: flex; flex-direction: column; gap: 10px; }
  .card { background: var(--studio-card); border-radius: var(--studio-radius); padding: 12px; border: 1px solid rgba(0,0,0,0.06); font-size: 12px; }
  .row { display: flex; justify-content: space-between; align-items: center; padding: 5px 0; }
  .foot { background: var(--studio-card); border-top: 1px solid rgba(0,0,0,0.08); padding: 10px 14px var(--studio-safe-bottom); display: flex; justify-content: space-between; align-items: center; }
  .btn { border: 0; border-radius: 999px; background: var(--studio-brand); color: #fff; padding: 10px 22px; font-weight: 700; font-size: 13px; cursor: pointer; }
</style>
<div class="app">
  <div class="top" data-inspect="checkout-nav"><span>${esc(title)}</span><span style="font-size:10.5px;color:var(--studio-muted);font-family:monospace">${esc(route)}</span></div>
  <div class="main">
    <div class="card" data-inspect="address-card">
      <div style="font-weight:700">张先生 · 138****8024</div>
      <div style="color:var(--studio-muted);margin-top:4px">上海市徐汇区漕河泾科技园 A 座 12F</div>
    </div>
    <div class="card" data-inspect="order-summary">
      <div class="row"><span>专业版服务套餐 × 1</span><strong>¥499.00</strong></div>
      <div class="row"><span>优先技术支持</span><span style="color:var(--studio-brand)">赠送</span></div>
      <label class="row" style="cursor:pointer;border-top:1px solid rgba(0,0,0,0.06);margin-top:6px;padding-top:8px">
        <span>使用立减券 (-¥50)</span>
        <input id="cpn" type="checkbox" checked onchange="calc()" />
      </label>
    </div>
    <div id="done" style="text-align:center;font-size:12px;color:var(--studio-brand);font-weight:600"></div>
  </div>
  <div class="foot" data-inspect="checkout-bar">
    <div><span style="font-size:11px;color:var(--studio-muted)">实付 </span><strong id="pay" style="font-size:18px;color:var(--studio-brand)">¥449.00</strong></div>
    <button class="btn" onclick="document.getElementById('done').textContent='✓ 单据已生成（幂等键已校验）'">提交确认</button>
  </div>
</div>
<script>
  function calc(){ var on=document.getElementById('cpn').checked; document.getElementById('pay').textContent=on?'¥449.00':'¥499.00'; }
</script>`,
  },
  {
    id: "mobile-profile",
    name: "移动端个人中心 / 设置页",
    viewport: "mobile",
    category: "个人中心",
    description: "用户头卡、数据统计、功能菜单与交互开关",
    defaultRoute: "/m/profile",
    defaultSummary: "展示账号身份、资产概览与消息/隐私开关",
    states: {
      normal: "展示已登录用户信息与完整设置项",
      empty: "未登录态引导一键授权登录",
      loading: "拉取账号信息与权限列表",
      error: "登录态已过期，提示重新认证",
    },
    buildHtml: (title, route) => `<style>
  .app { min-height: 100vh; display: flex; flex-direction: column; background: var(--studio-surface); color: var(--studio-text); }
  .hero { background: linear-gradient(135deg, var(--studio-brand), var(--studio-brand-2)); color: #fff; padding: 20px 16px; display: flex; align-items: center; gap: 12px; }
  .ava { width: 46px; height: 46px; border-radius: 999px; background: rgba(255,255,255,0.22); display: flex; align-items: center; justify-content: center; font-weight: 800; font-size: 16px; }
  .main { padding: 12px; display: flex; flex-direction: column; gap: 10px; flex: 1; }
  .card { background: var(--studio-card); border-radius: var(--studio-radius); border: 1px solid rgba(0,0,0,0.06); overflow: hidden; }
  .row { padding: 12px 14px; display: flex; justify-content: space-between; align-items: center; font-size: 12.5px; border-bottom: 1px solid rgba(0,0,0,0.05); }
  .row:last-child { border-bottom: 0; }
</style>
<div class="app">
  <div class="hero" data-inspect="profile-header">
    <div class="ava">AM</div>
    <div>
      <div style="font-size:15px;font-weight:700">${esc(title)}</div>
      <div style="font-size:11px;opacity:0.85">${esc(route)} · 协作成员</div>
    </div>
  </div>
  <div class="main">
    <div class="card" style="display:grid;grid-template-columns:repeat(3,1fr);text-align:center;padding:12px 0" data-inspect="profile-stats">
      <div><strong style="font-size:16px">18</strong><div style="font-size:10.5px;color:var(--studio-muted)">待办</div></div>
      <div><strong style="font-size:16px">42</strong><div style="font-size:10.5px;color:var(--studio-muted)">已完成</div></div>
      <div><strong style="font-size:16px">5</strong><div style="font-size:10.5px;color:var(--studio-muted)">收藏</div></div>
    </div>
    <div class="card" data-inspect="settings-list">
      <label class="row"><span>实时变更消息提醒</span><input type="checkbox" checked /></label>
      <label class="row"><span>跟随系统深色模式</span><input type="checkbox" /></label>
      <div class="row"><span>账号安全与设备管理</span><span style="color:var(--studio-muted)">›</span></div>
      <div class="row"><span>关于与版本信息</span><span style="color:var(--studio-muted)">v5.0.0 ›</span></div>
    </div>
  </div>
</div>`,
  },
];

export function getTemplatesForViewport(viewport: "mobile" | "desktop"): ScreenTemplatePreset[] {
  return SCREEN_TEMPLATE_PRESETS.filter((t) => t.viewport === viewport);
}
