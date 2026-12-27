/**
 * 灵感便签 · 右侧工作台原生面板入口（ui/panel.mjs）
 * 零 iframe 直接挂载到右侧工作台 Tab，与全屏视图共享主控主机 KV + SSE 实时同步。
 */

const STORAGE_KEY = 'notes';

export function mount(container, sdk) {
  let notes = [];
  let version = 0;
  let disposed = false;

  const root = document.createElement('div');
  root.className = 'hw-panel';

  const ctxBox = document.createElement('div');
  ctxBox.className = 'hw-panel-ctx';
  ctxBox.textContent = '正在读取当前对话上下文…';

  const row = document.createElement('div');
  row.className = 'hw-panel-row';

  const inputEl = document.createElement('input');
  inputEl.className = 'hw-panel-input';
  inputEl.placeholder = '速记一条（与主视图实时同步）…';

  const addBtn = document.createElement('button');
  addBtn.type = 'button';
  addBtn.className = 'hw-panel-btn hw-panel-btn-primary';
  addBtn.textContent = '记录';

  row.append(inputEl, addBtn);

  const itemsEl = document.createElement('div');

  root.append(ctxBox, row, itemsEl);
  container.appendChild(root);

  function renderContext(ctx) {
    const agent = (ctx && ctx.agentId) || '未选择';
    const file = (ctx && ctx.activeFilePath) || '无';
    const host = (ctx && ctx.hostBase) || sdk.plugin.hostBase || 'local';
    ctxBox.innerHTML = '';
    const line1 = document.createElement('div');
    line1.append('当前 Agent：');
    const c1 = document.createElement('code');
    c1.textContent = agent;
    line1.append(c1, ' · 活跃文件：');
    const c2 = document.createElement('code');
    c2.textContent = file;
    line1.append(c2);

    const line2 = document.createElement('div');
    line2.append('原生零 iframe · 数据主机：');
    const c3 = document.createElement('code');
    c3.textContent = host;
    line2.append(c3);

    ctxBox.append(line1, line2);
  }

  function render() {
    itemsEl.innerHTML = '';
    if (!notes.length) {
      const empty = document.createElement('p');
      empty.className = 'hw-panel-empty';
      empty.textContent = '暂无便签';
      itemsEl.appendChild(empty);
      return;
    }

    for (const item of notes) {
      const card = document.createElement('div');
      card.className = 'hw-panel-item';

      const txt = document.createElement('div');
      txt.className = 'hw-panel-item-text';
      txt.textContent = item.text;

      const bar = document.createElement('div');
      bar.className = 'hw-panel-item-actions';

      const ins = document.createElement('button');
      ins.type = 'button';
      ins.className = 'hw-panel-btn';
      ins.textContent = '插入草稿';
      ins.addEventListener('click', () => sdk.chat.insertContext(item.text));

      const snd = document.createElement('button');
      snd.type = 'button';
      snd.className = 'hw-panel-btn hw-panel-btn-primary';
      snd.textContent = '直接发送';
      snd.addEventListener('click', () => sdk.chat.send(item.text));

      bar.append(ins, snd);
      card.append(txt, bar);
      itemsEl.appendChild(card);
    }
  }

  async function load() {
    try {
      const entry = await sdk.storage.get(STORAGE_KEY);
      if (disposed) return;
      notes = entry && Array.isArray(entry.value) ? entry.value : [];
      version = entry ? Number(entry.version || 0) : 0;
      render();
    } catch (err) {
      if (!disposed) {
        sdk.ui.toast(`读取便签失败：${err?.message || err}`, 'error');
      }
    }
  }

  async function quickAdd() {
    const text = inputEl.value.trim();
    if (!text) return;
    const next = [
      { id: `n_${Date.now()}`, text, createdAt: new Date().toLocaleTimeString() },
      ...notes,
    ];
    inputEl.value = '';
    try {
      const saved = await sdk.storage.set(STORAGE_KEY, next, version);
      if (disposed) return;
      notes = Array.isArray(saved.value) ? saved.value : next;
      version = Number(saved.version || version + 1);
      render();
    } catch (err) {
      if (err && err.status === 409) {
        await load();
      } else {
        sdk.ui.toast(`保存失败：${err?.message || err}`, 'error');
      }
    }
  }

  addBtn.addEventListener('click', () => {
    void quickAdd();
  });
  inputEl.addEventListener('keydown', (e) => {
    if (e.key === 'Enter') {
      void quickAdd();
    }
  });

  renderContext(sdk.context.get());
  const unsubCtx = sdk.context.onChange(renderContext);
  const unsubEvents = sdk.events.on((ev) => {
    if (ev.event_type !== 'plugin.data_changed') return;
    const payload = ev.payload || {};
    if (payload.key === STORAGE_KEY && payload.version !== version) {
      void load();
    }
  });

  void load();

  return () => {
    disposed = true;
    unsubCtx();
    unsubEvents();
  };
}
