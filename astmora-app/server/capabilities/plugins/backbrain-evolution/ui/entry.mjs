/**
 * 后脑动态进化与建设建议工作台（原生零 iframe ESM 主入口）
 */

const CATEGORY_LABELS = {
  new_plugin: '新建插件',
  new_skill: '沉淀技能',
  code_refactor: '源码优化',
  workflow_automation: '流程自动化',
  architecture: '架构建议',
  guide_tuning: '准则调优',
  experience_cleanup: '经验整理',
  improvement: '综合建议',
};

const RISK_LABELS = {
  low: '低风险',
  medium: '中风险',
  high: '高风险',
};

function unwrapRpc(resp) {
  if (resp && typeof resp === 'object' && 'result' in resp && resp.result) {
    return resp.result;
  }
  return resp || {};
}

export function mount(container, sdk) {
  let disposed = false;
  let overview = null;
  let busy = false;

  const root = document.createElement('div');
  root.className = 'p-backbrain-evolution-root';

  const wrap = document.createElement('div');
  wrap.className = 'p-backbrain-evolution-wrap';

  const header = document.createElement('div');
  header.className = 'p-backbrain-evolution-header';

  const titleBox = document.createElement('div');
  const h1 = document.createElement('h1');
  h1.className = 'p-backbrain-evolution-title';
  h1.textContent = '后脑动态进化与建设建议';
  const sub = document.createElement('p');
  sub.className = 'p-backbrain-evolution-sub';
  sub.textContent = '专供 brain-ops 后脑装配：动态决策经验总结、基因进化与带证据建设建议（前脑零污染）。';
  titleBox.append(h1, sub);

  const actions = document.createElement('div');
  actions.className = 'p-backbrain-evolution-actions';

  const refreshBtn = document.createElement('button');
  refreshBtn.type = 'button';
  refreshBtn.className = 'p-backbrain-evolution-btn';
  refreshBtn.textContent = '刷新';

  const patrolBtn = document.createElement('button');
  patrolBtn.type = 'button';
  patrolBtn.className = 'p-backbrain-evolution-btn p-backbrain-evolution-btn-primary';
  patrolBtn.textContent = '立即后脑巡检';

  actions.append(refreshBtn, patrolBtn);
  header.append(titleBox, actions);

  const metricsEl = document.createElement('div');
  metricsEl.className = 'p-backbrain-evolution-metrics';

  const proposalsCard = document.createElement('section');
  proposalsCard.className = 'p-backbrain-evolution-card';

  const executedCard = document.createElement('section');
  executedCard.className = 'p-backbrain-evolution-card';

  const genesCard = document.createElement('section');
  genesCard.className = 'p-backbrain-evolution-card';

  const runsCard = document.createElement('section');
  runsCard.className = 'p-backbrain-evolution-card';

  wrap.append(header, metricsEl, proposalsCard, executedCard, genesCard, runsCard);
  root.appendChild(wrap);
  container.appendChild(root);

  function render() {
    if (disposed) return;
    const data = overview || {};
    const fitness = data.today_fitness || {};
    const patrol = data.patrol || {};
    const proposals = Array.isArray(data.pending_proposals) ? data.pending_proposals : [];
    const executed = Array.isArray(data.recently_executed_proposals)
      ? data.recently_executed_proposals
      : [];
    const genes = Array.isArray(data.active_genes) ? data.active_genes : [];
    const runs = Array.isArray(data.recent_evolution_runs) ? data.recent_evolution_runs : [];

    try {
      sdk.ui.setStatusBar('evolution-proposals-pill', {
        side: 'right',
        label: proposals.length > 0 ? `进化建议 (${proposals.length})` : '进化建议',
        tone: proposals.length > 0 ? 'brand' : 'default',
      });
    } catch {
      // ignore status bar update errors
    }

    metricsEl.innerHTML = '';
    const metricItems = [
      ['待拍板建议', `${proposals.length} 条`],
      ['活跃基因', `${genes.length} 条`],
      ['今日巡检配额', `${patrol.today_count ?? 0} / ${patrol.daily_cap ?? 2}`],
      ['一次通过率', `${Math.round((fitness.first_pass_rate || 0) * 100)}%`],
    ];
    for (const [label, val] of metricItems) {
      const box = document.createElement('div');
      box.className = 'p-backbrain-evolution-metric';
      const l = document.createElement('div');
      l.className = 'p-backbrain-evolution-metric-label';
      l.textContent = label;
      const v = document.createElement('div');
      v.className = 'p-backbrain-evolution-metric-val';
      v.textContent = val;
      box.append(l, v);
      metricsEl.appendChild(box);
    }

    proposalsCard.innerHTML = '';
    const pTitle = document.createElement('h2');
    pTitle.className = 'p-backbrain-evolution-section-title';
    pTitle.textContent = `待拍板建设建议（${proposals.length}）`;
    proposalsCard.appendChild(pTitle);

    if (proposals.length === 0) {
      const empty = document.createElement('div');
      empty.className = 'p-backbrain-evolution-empty';
      empty.textContent = '暂无待拍板建议。空闲时后脑会自动巡检并提报高价值建设机会，也可点击右上角「立即后脑巡检」。';
      proposalsCard.appendChild(empty);
    } else {
      for (const prop of proposals) {
        const item = document.createElement('div');
        item.className = 'p-backbrain-evolution-item';

        const top = document.createElement('div');
        top.className = 'p-backbrain-evolution-item-top';

        const left = document.createElement('div');
        left.className = 'p-backbrain-evolution-item-head';
        const cat = document.createElement('span');
        cat.className = 'p-backbrain-evolution-badge';
        cat.textContent = CATEGORY_LABELS[prop.category] || prop.category || '建议';
        const risk = document.createElement('span');
        risk.className = `p-backbrain-evolution-badge p-backbrain-evolution-risk-${prop.risk_level || 'medium'}`;
        risk.textContent = RISK_LABELS[prop.risk_level] || '中风险';
        const ttl = document.createElement('strong');
        ttl.className = 'p-backbrain-evolution-item-title';
        ttl.textContent = prop.title;
        left.append(cat, risk, ttl);

        const btnRow = document.createElement('div');
        btnRow.className = 'p-backbrain-evolution-btn-row';

        const approveBtn = document.createElement('button');
        approveBtn.type = 'button';
        approveBtn.className = 'p-backbrain-evolution-btn p-backbrain-evolution-btn-primary';
        approveBtn.textContent = '批准执行';
        approveBtn.disabled = busy;
        approveBtn.addEventListener('click', () => void handleApprove(prop.id));

        const dismissBtn = document.createElement('button');
        dismissBtn.type = 'button';
        dismissBtn.className = 'p-backbrain-evolution-btn';
        dismissBtn.textContent = '忽略';
        dismissBtn.disabled = busy;
        dismissBtn.addEventListener('click', () => void handleDismiss(prop.id));

        btnRow.append(approveBtn, dismissBtn);
        top.append(left, btnRow);
        item.appendChild(top);

        if (prop.summary) {
          const desc = document.createElement('p');
          desc.className = 'p-backbrain-evolution-item-desc';
          desc.textContent = prop.summary;
          item.appendChild(desc);
        }
        if (prop.expected_benefit) {
          const ben = document.createElement('div');
          ben.className = 'p-backbrain-evolution-item-meta';
          ben.textContent = `预期收益：${prop.expected_benefit} · 执行智能体：${prop.target_agent_id}`;
          item.appendChild(ben);
        }
        if (prop.evidence_markdown) {
          const ev = document.createElement('pre');
          ev.className = 'p-backbrain-evolution-evidence';
          ev.textContent = prop.evidence_markdown;
          item.appendChild(ev);
        }
        proposalsCard.appendChild(item);
      }
    }

    executedCard.innerHTML = '';
    if (executed.length === 0) {
      executedCard.style.display = 'none';
    } else {
      executedCard.style.display = '';
      const eTitle = document.createElement('h2');
      eTitle.className = 'p-backbrain-evolution-section-title';
      eTitle.textContent = `已执行待验收建议（${executed.length}）`;
      executedCard.appendChild(eTitle);
      for (const prop of executed) {
        const item = document.createElement('div');
        item.className = 'p-backbrain-evolution-item';

        const top = document.createElement('div');
        top.className = 'p-backbrain-evolution-item-top';

        const left = document.createElement('div');
        left.className = 'p-backbrain-evolution-item-head';
        const st = document.createElement('span');
        st.className = 'p-backbrain-evolution-badge p-backbrain-evolution-risk-low';
        st.textContent = '待验收';
        const cat = document.createElement('span');
        cat.className = 'p-backbrain-evolution-badge';
        cat.textContent = CATEGORY_LABELS[prop.category] || prop.category || '建议';
        const ttl = document.createElement('strong');
        ttl.className = 'p-backbrain-evolution-item-title';
        ttl.textContent = prop.title;
        left.append(st, cat, ttl);

        const btnRow = document.createElement('div');
        btnRow.className = 'p-backbrain-evolution-btn-row';
        const okBtn = document.createElement('button');
        okBtn.type = 'button';
        okBtn.className = 'p-backbrain-evolution-btn p-backbrain-evolution-btn-primary';
        okBtn.textContent = '验收通过';
        okBtn.disabled = busy;
        okBtn.addEventListener('click', () => void handleVerify(prop.id, true));

        const failBtn = document.createElement('button');
        failBtn.type = 'button';
        failBtn.className = 'p-backbrain-evolution-btn';
        failBtn.textContent = '未达预期';
        failBtn.disabled = busy;
        failBtn.addEventListener('click', () => void handleVerify(prop.id, false));

        btnRow.append(okBtn, failBtn);
        top.append(left, btnRow);
        item.appendChild(top);

        if (prop.outcome_summary) {
          const desc = document.createElement('p');
          desc.className = 'p-backbrain-evolution-item-desc';
          desc.textContent = `交付：${prop.outcome_summary}`;
          item.appendChild(desc);
        }
        const meta = document.createElement('div');
        meta.className = 'p-backbrain-evolution-item-meta';
        meta.textContent = `执行智能体：${prop.target_agent_id}${
          prop.supersedes_gene_id ? ` · 已自动退役旧补丁 ${prop.supersedes_gene_id}` : ''
        }`;
        item.appendChild(meta);
        executedCard.appendChild(item);
      }
    }

    genesCard.innerHTML = '';
    const gTitle = document.createElement('h2');
    gTitle.className = 'p-backbrain-evolution-section-title';
    gTitle.textContent = `活跃进化基因（${genes.length}）`;
    genesCard.appendChild(gTitle);

    if (genes.length === 0) {
      const empty = document.createElement('div');
      empty.className = 'p-backbrain-evolution-empty';
      empty.textContent = '暂无活跃基因。';
      genesCard.appendChild(empty);
    } else {
      for (const gene of genes) {
        const item = document.createElement('div');
        item.className = 'p-backbrain-evolution-item';
        const top = document.createElement('div');
        top.className = 'p-backbrain-evolution-item-top';

        const left = document.createElement('div');
        left.className = 'p-backbrain-evolution-item-head';
        const kind = document.createElement('span');
        kind.className = 'p-backbrain-evolution-badge';
        kind.textContent = gene.kind;
        const scope = document.createElement('span');
        scope.className = 'p-backbrain-evolution-badge';
        scope.textContent = gene.target_scope;
        const ttl = document.createElement('strong');
        ttl.className = 'p-backbrain-evolution-item-title';
        ttl.textContent = gene.title;
        left.append(kind, scope, ttl);

        const right = document.createElement('div');
        right.className = 'p-backbrain-evolution-btn-row';
        const hits = document.createElement('span');
        hits.className = 'p-backbrain-evolution-item-meta';
        hits.textContent = `+${gene.positive_hits}/-${gene.negative_hits}`;
        const rb = document.createElement('button');
        rb.type = 'button';
        rb.className = 'p-backbrain-evolution-btn';
        rb.textContent = '回滚';
        rb.disabled = busy;
        rb.addEventListener('click', () => void handleRollback(gene.gene_id));
        right.append(hits, rb);

        top.append(left, right);
        item.appendChild(top);
        if (gene.summary) {
          const desc = document.createElement('p');
          desc.className = 'p-backbrain-evolution-item-desc';
          desc.textContent = gene.summary;
          item.appendChild(desc);
        }
        genesCard.appendChild(item);
      }
    }

    runsCard.innerHTML = '';
    const rTitle = document.createElement('h2');
    rTitle.className = 'p-backbrain-evolution-section-title';
    rTitle.textContent = `最近进化决策记录（${runs.length}）`;
    runsCard.appendChild(rTitle);
    if (runs.length === 0) {
      const empty = document.createElement('div');
      empty.className = 'p-backbrain-evolution-empty';
      empty.textContent = '暂无进化记录。';
      runsCard.appendChild(empty);
    } else {
      for (const run of runs.slice(0, 8)) {
        const row = document.createElement('div');
        row.className = 'p-backbrain-evolution-run-row';
        const left = document.createElement('span');
        left.textContent = `[${run.proposal_kind || run.status}] ${run.proposal_title || run.guardian_note || run.trigger_reason}`;
        const right = document.createElement('span');
        right.className = 'p-backbrain-evolution-badge';
        right.textContent = run.status;
        row.append(left, right);
        runsCard.appendChild(row);
      }
    }
  }

  async function load() {
    try {
      const res = await sdk.rpc.call('overview', {});
      overview = unwrapRpc(res);
      render();
    } catch (err) {
      sdk.ui.toast(`加载后脑进化状态失败：${err instanceof Error ? err.message : String(err)}`, 'error');
    }
  }

  async function handlePatrol() {
    busy = true;
    patrolBtn.disabled = true;
    patrolBtn.textContent = '派发巡检中…';
    try {
      const res = unwrapRpc(await sdk.rpc.call('patrol', { force: true, reason: 'plugin_ui_patrol' }));
      if (res.dispatched) {
        sdk.ui.toast('已向中枢后脑派发动态进化巡检指令', 'success');
      } else {
        sdk.ui.toast(`本轮未派发：${res.reason || '暂无新机会'}`, 'info');
      }
      await load();
    } catch (err) {
      sdk.ui.toast(`触发巡检失败：${err instanceof Error ? err.message : String(err)}`, 'error');
    } finally {
      busy = false;
      patrolBtn.disabled = false;
      patrolBtn.textContent = '立即后脑巡检';
      render();
    }
  }

  async function handleApprove(id) {
    busy = true;
    render();
    try {
      await sdk.rpc.call('approve_proposal', { id });
      sdk.ui.toast('已批准建设建议并入队执行', 'success');
      await load();
    } catch (err) {
      sdk.ui.toast(`批准失败：${err instanceof Error ? err.message : String(err)}`, 'error');
    } finally {
      busy = false;
      render();
    }
  }

  async function handleDismiss(id) {
    busy = true;
    render();
    try {
      await sdk.rpc.call('dismiss_proposal', { id, note: '用户在进化工作台忽略' });
      sdk.ui.toast('已忽略该建议，后脑 14 天内不会重复提出', 'info');
      await load();
    } catch (err) {
      sdk.ui.toast(`忽略失败：${err instanceof Error ? err.message : String(err)}`, 'error');
    } finally {
      busy = false;
      render();
    }
  }

  async function handleVerify(id, verified) {
    busy = true;
    render();
    try {
      await sdk.rpc.call('verify_proposal', {
        id,
        verified,
        note: verified ? '用户在进化工作台确认验收通过' : '用户在进化工作台标记未达预期',
      });
      sdk.ui.toast(verified ? '已标记验收通过并闭环归档' : '已标记未达预期，后续巡检将跟进修正', 'success');
      await load();
    } catch (err) {
      sdk.ui.toast(`验收提交失败：${err instanceof Error ? err.message : String(err)}`, 'error');
    } finally {
      busy = false;
      render();
    }
  }

  async function handleRollback(geneId) {
    busy = true;
    render();
    try {
      await sdk.rpc.call('rollback_gene', { gene_id: geneId });
      sdk.ui.toast('已回滚该基因到变更前快照', 'success');
      await load();
    } catch (err) {
      sdk.ui.toast(`回滚失败：${err instanceof Error ? err.message : String(err)}`, 'error');
    } finally {
      busy = false;
      render();
    }
  }

  refreshBtn.addEventListener('click', () => void load());
  patrolBtn.addEventListener('click', () => void handlePatrol());

  void load();

  return () => {
    disposed = true;
  };
}
