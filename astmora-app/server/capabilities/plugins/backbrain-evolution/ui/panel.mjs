/**
 * 右侧工作台面板：快速查看后脑建设建议与触发巡检（零 iframe 原生 ESM）
 */

function unwrapRpc(resp) {
  if (resp && typeof resp === 'object' && 'result' in resp && resp.result) {
    return resp.result;
  }
  return resp || {};
}

export function mount(container, sdk) {
  let disposed = false;

  const root = document.createElement('div');
  root.className = 'p-backbrain-evolution-panel';

  const head = document.createElement('div');
  head.className = 'p-backbrain-evolution-panel-head';
  const title = document.createElement('strong');
  title.textContent = '后脑建设建议';
  const patrolBtn = document.createElement('button');
  patrolBtn.type = 'button';
  patrolBtn.className = 'p-backbrain-evolution-panel-btn';
  patrolBtn.textContent = '触发巡检';
  head.append(title, patrolBtn);

  const list = document.createElement('div');
  list.className = 'p-backbrain-evolution-panel-list';

  root.append(head, list);
  container.appendChild(root);

  async function refresh() {
    try {
      const data = unwrapRpc(await sdk.rpc.call('overview', {}));
      if (disposed) return;
      const proposals = Array.isArray(data.pending_proposals) ? data.pending_proposals : [];
      const executed = Array.isArray(data.recently_executed_proposals)
        ? data.recently_executed_proposals
        : [];
      list.innerHTML = '';
      if (proposals.length === 0 && executed.length === 0) {
        const empty = document.createElement('div');
        empty.className = 'p-backbrain-evolution-panel-empty';
        empty.textContent = '暂无待拍板或待验收建议';
        list.appendChild(empty);
        return;
      }
      for (const prop of proposals) {
        const card = document.createElement('div');
        card.className = 'p-backbrain-evolution-panel-card';
        const t = document.createElement('div');
        t.className = 'p-backbrain-evolution-panel-title';
        t.textContent = `[${prop.category}] ${prop.title}`;
        const s = document.createElement('p');
        s.className = 'p-backbrain-evolution-panel-desc';
        s.textContent = prop.summary || '';
        const row = document.createElement('div');
        row.className = 'p-backbrain-evolution-panel-actions';

        const okBtn = document.createElement('button');
        okBtn.type = 'button';
        okBtn.className = 'p-backbrain-evolution-panel-btn p-backbrain-evolution-panel-primary';
        okBtn.textContent = '批准执行';
        okBtn.addEventListener('click', async () => {
          await sdk.rpc.call('approve_proposal', { id: prop.id });
          sdk.ui.toast('已批准并派发执行', 'success');
          void refresh();
        });

        const noBtn = document.createElement('button');
        noBtn.type = 'button';
        noBtn.className = 'p-backbrain-evolution-panel-btn';
        noBtn.textContent = '忽略';
        noBtn.addEventListener('click', async () => {
          await sdk.rpc.call('dismiss_proposal', { id: prop.id });
          void refresh();
        });

        row.append(okBtn, noBtn);
        card.append(t, s, row);
        list.appendChild(card);
      }
      for (const prop of executed) {
        const card = document.createElement('div');
        card.className = 'p-backbrain-evolution-panel-card';
        const t = document.createElement('div');
        t.className = 'p-backbrain-evolution-panel-title';
        t.textContent = `[待验收] ${prop.title}`;
        const s = document.createElement('p');
        s.className = 'p-backbrain-evolution-panel-desc';
        s.textContent = prop.outcome_summary || prop.summary || '';
        const row = document.createElement('div');
        row.className = 'p-backbrain-evolution-panel-actions';

        const okBtn = document.createElement('button');
        okBtn.type = 'button';
        okBtn.className = 'p-backbrain-evolution-panel-btn p-backbrain-evolution-panel-primary';
        okBtn.textContent = '验收通过';
        okBtn.addEventListener('click', async () => {
          await sdk.rpc.call('verify_proposal', { id: prop.id, verified: true });
          sdk.ui.toast('已验收通过并闭环归档', 'success');
          void refresh();
        });

        const failBtn = document.createElement('button');
        failBtn.type = 'button';
        failBtn.className = 'p-backbrain-evolution-panel-btn';
        failBtn.textContent = '未达预期';
        failBtn.addEventListener('click', async () => {
          await sdk.rpc.call('verify_proposal', { id: prop.id, verified: false });
          void refresh();
        });

        row.append(okBtn, failBtn);
        card.append(t, s, row);
        list.appendChild(card);
      }
    } catch (err) {
      if (!disposed) {
        list.textContent = `加载失败：${err instanceof Error ? err.message : String(err)}`;
      }
    }
  }

  patrolBtn.addEventListener('click', async () => {
    patrolBtn.disabled = true;
    try {
      await sdk.rpc.call('patrol', { force: true, reason: 'panel_manual_patrol' });
      sdk.ui.toast('已向中枢后脑派发巡检', 'success');
      await refresh();
    } catch (err) {
      sdk.ui.toast(`巡检失败：${err instanceof Error ? err.message : String(err)}`, 'error');
    } finally {
      patrolBtn.disabled = false;
    }
  });

  void refresh();

  return () => {
    disposed = true;
  };
}
