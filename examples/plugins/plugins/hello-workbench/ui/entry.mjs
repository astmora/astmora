/**
 * 灵感便签 · 零 iframe 原生 ESM 插件主入口（ui/entry.mjs）
 *
 * 运行机制：
 * - 插件代码随宿主通过 P2P 自动同步并安全安装到当前客户端电脑本地；
 * - 直接挂载在宿主工作台 DOM 中（零 iframe、零 postMessage 序列化开销）；
 * - 所有便签数据、乐观锁版本、SSE 实时广播全部统一保存在主控主机 A。
 */

const STORAGE_KEY = 'notes';

function formatSourceLabel(source) {
  if (source === 'local-disk') return '客户端本机已安装';
  if (source === 'idb-cache') return '浏览器缓存命中';
  return 'P2P 已同步';
}

export function mount(container, sdk) {
  let notes = [];
  let version = 0;
  let disposed = false;

  const root = document.createElement('div');
  root.className = 'hw-root';

  const wrap = document.createElement('div');
  wrap.className = 'hw-wrap';

  // Header
  const header = document.createElement('div');
  header.className = 'hw-header';

  const titleWrap = document.createElement('div');
  const titleEl = document.createElement('h1');
  titleEl.className = 'hw-title';
  const titleText = document.createTextNode('灵感便签');
  const verPill = document.createElement('span');
  verPill.className = 'hw-pill';
  verPill.textContent = 'v0 · 0 条';
  const modePill = document.createElement('span');
  modePill.className = 'hw-pill hw-pill-brand';
  modePill.textContent = '原生零 iframe';
  titleEl.append(titleText, verPill, modePill);

  const subEl = document.createElement('p');
  subEl.className = 'hw-sub';
  subEl.textContent = '代码按需 P2P 同步到当前电脑运行，数据统一保存在主控主机（乐观锁 KV + SSE 实时同步）。';

  const metaBar = document.createElement('div');
  metaBar.className = 'hw-meta-bar';
  const srcPill = document.createElement('span');
  srcPill.className = 'hw-pill';
  srcPill.textContent = `代码来源：${formatSourceLabel(sdk.plugin.source)}`;
  const hostPill = document.createElement('span');
  hostPill.className = 'hw-pill';
  hostPill.textContent = `数据主机：${sdk.plugin.hostBase || 'local'}`;
  metaBar.append(srcPill, hostPill);

  titleWrap.append(titleEl, subEl, metaBar);

  const actions = document.createElement('div');
  actions.className = 'hw-actions';

  const openPanelBtn = document.createElement('button');
  openPanelBtn.type = 'button';
  openPanelBtn.className = 'hw-btn';
  openPanelBtn.textContent = '在右侧工作台打开';
  openPanelBtn.addEventListener('click', () => sdk.ui.openPanel('quick-notes'));

  const sendAllBtn = document.createElement('button');
  sendAllBtn.type = 'button';
  sendAllBtn.className = 'hw-btn hw-btn-primary';
  sendAllBtn.textContent = '发给 Agent 总结';
  sendAllBtn.addEventListener('click', () => {
    if (notes.length === 0) {
      sdk.ui.toast('还没有便签可发送', 'warning');
      return;
    }
    const summary = notes.map((n, idx) => `${idx + 1}. ${n.text}`).join('\n');
    sdk.chat.send(`请帮我把以下 ${notes.length} 条灵感便签整理为可执行优先级清单：\n\n${summary}`);
    sdk.ui.toast('已发送给当前智能体', 'success');
  });

  actions.append(openPanelBtn, sendAllBtn);
  header.append(titleWrap, actions);

  // Composer
  const composer = document.createElement('div');
  composer.className = 'hw-composer';
  const inputEl = document.createElement('input');
  inputEl.className = 'hw-input';
  inputEl.placeholder = '记录一条想法、任务或上下文，回车保存到主控主机…';
  const addBtn = document.createElement('button');
  addBtn.type = 'button';
  addBtn.className = 'hw-btn hw-btn-primary';
  addBtn.textContent = '添加便签';
  composer.append(inputEl, addBtn);

  // List
  const listEl = document.createElement('div');
  listEl.className = 'hw-list';

  wrap.append(header, composer, listEl);
  root.appendChild(wrap);
  container.appendChild(root);

  function syncHostMetadata() {
    verPill.textContent = `v${version} · ${notes.length} 条`;
    sdk.ui.setPageContext({
      subtitle: `灵感便签（原生）· 共 ${notes.length} 条`,
      details: {
        '便签数量': String(notes.length),
        '最新便签': notes[0] ? notes[0].text : '（暂无）',
        '数据主机': sdk.plugin.hostBase || 'local',
      },
    });
    try {
      sdk.ui.setStatusBar('count', {
        side: 'right',
        label: '便签',
        badge: String(notes.length),
        tone: notes.length > 0 ? 'brand' : 'default',
        title: `灵感便签当前共有 ${notes.length} 条记录`,
        command: 'open-panel',
      });
    } catch {
      // statusBar scope optional
    }
  }

  function render() {
    listEl.innerHTML = '';
    if (notes.length === 0) {
      const empty = document.createElement('div');
      empty.className = 'hw-empty';
      empty.textContent = '暂无便签。在上方输入一条想法，或按 Ctrl/Cmd+K 搜索「灵感便签」命令体验全套扩展能力。';
      listEl.appendChild(empty);
      syncHostMetadata();
      return;
    }

    for (const item of notes) {
      const row = document.createElement('div');
      row.className = 'hw-note';

      const body = document.createElement('div');
      body.className = 'hw-note-body';
      const txt = document.createElement('div');
      txt.className = 'hw-note-text';
      txt.textContent = item.text;
      const meta = document.createElement('div');
      meta.className = 'hw-note-meta';
      meta.textContent = `创建于 ${item.createdAt || '刚刚'}`;
      body.append(txt, meta);

      const ops = document.createElement('div');
      ops.className = 'hw-actions';

      const insertBtn = document.createElement('button');
      insertBtn.type = 'button';
      insertBtn.className = 'hw-btn';
      insertBtn.textContent = '插入对话';
      insertBtn.addEventListener('click', () => {
        sdk.chat.insertContext(`[灵感便签] ${item.text}`);
        sdk.ui.toast('已插入到聊天输入框', 'success');
      });

      const delBtn = document.createElement('button');
      delBtn.type = 'button';
      delBtn.className = 'hw-btn hw-btn-danger';
      delBtn.textContent = '删除';
      delBtn.addEventListener('click', () => {
        void saveNotes(notes.filter((n) => n.id !== item.id));
      });

      ops.append(insertBtn, delBtn);
      row.append(body, ops);
      listEl.appendChild(row);
    }

    syncHostMetadata();
  }

  async function loadNotes() {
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

  async function saveNotes(nextList) {
    try {
      const saved = await sdk.storage.set(STORAGE_KEY, nextList, version);
      if (disposed) return;
      notes = Array.isArray(saved.value) ? saved.value : nextList;
      version = Number(saved.version || version + 1);
      render();
    } catch (err) {
      if (err && err.status === 409) {
        sdk.ui.toast('检测到主控主机数据有并发更新，正在自动合并刷新…', 'warning');
        await loadNotes();
      } else {
        sdk.ui.toast(`保存失败：${err?.message || err}`, 'error');
      }
    }
  }

  async function addNote() {
    const text = inputEl.value.trim();
    if (!text) return;
    const next = [
      { id: `n_${Date.now()}`, text, createdAt: new Date().toLocaleTimeString() },
      ...notes,
    ];
    inputEl.value = '';
    await saveNotes(next);
  }

  addBtn.addEventListener('click', () => {
    void addNote();
  });
  inputEl.addEventListener('keydown', (e) => {
    if (e.key === 'Enter') {
      void addNote();
    }
  });

  const unsubEvents = sdk.events.on((ev) => {
    if (ev.event_type !== 'plugin.data_changed') return;
    const payload = ev.payload || {};
    if (payload.key === STORAGE_KEY && payload.version !== version) {
      void loadNotes();
    }
  });

  void loadNotes();

  return () => {
    disposed = true;
    unsubEvents();
  };
}
