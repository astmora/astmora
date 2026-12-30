/**
 * Astmora Script RPC Toolkit — Native Zero-Iframe ESM Workbench App (`ui/entry.mjs`)
 */

function el(tag, attrs = {}, children = []) {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (k === 'className') node.className = v;
    else if (k === 'style' && typeof v === 'string') node.setAttribute('style', v);
    else if (k.startsWith('on') && typeof v === 'function') node.addEventListener(k.slice(2).toLowerCase(), v);
    else if (v !== undefined && v !== null) node.setAttribute(k, String(v));
  }
  for (const child of Array.isArray(children) ? children : [children]) {
    if (child === null || child === undefined) continue;
    node.append(typeof child === 'string' ? document.createTextNode(child) : child);
  }
  return node;
}

export function mount(container, sdk) {
  let disposed = false;

  const pingText = el('div', { className: 'a-script-rpc-muted' }, '点击探测后端 scripts/rpc.py（支持 Vault 密钥自动注入）');
  const hashInput = el('input', { placeholder: '输入任意文本计算哈希（配置 Vault 密钥后自动生成 HMAC）…', style: 'flex:1;' });
  const hashOut = el('pre', {}, '等待输入…');
  const snipTitle = el('input', { placeholder: '片段标题（如：常用排查命令）' });
  const snipBody = el('textarea', { placeholder: '片段内容…' });
  const snipList = el('div', { style: 'display:grid;gap:8px;' });

  async function doPing() {
    try {
      const res = await sdk.rpc.call('ping', {});
      if (disposed) return;
      pingText.textContent = (res && res.message) || JSON.stringify(res);
      sdk.ui?.toast?.('后端脚本 RPC 响应正常', 'success');
    } catch (e) {
      if (disposed) return;
      pingText.textContent = '调用失败：' + (e?.message || e);
    }
  }

  async function doHash() {
    try {
      const res = await sdk.rpc.call('hash_text', { text: hashInput.value });
      if (disposed) return;
      hashOut.textContent = JSON.stringify(res, null, 2);
    } catch (e) {
      if (disposed) return;
      hashOut.textContent = '错误：' + (e?.message || e);
    }
  }

  async function loadSnippets() {
    try {
      const res = await sdk.rpc.call('list_snippets', {});
      if (disposed) return;
      const items = (res && res.snippets) || [];
      snipList.replaceChildren();
      if (!items.length) {
        snipList.append(el('div', { className: 'a-script-rpc-muted' }, '暂无保存的片段'));
        return;
      }
      for (const s of items) {
        const insBtn = el('button', { type: 'button', onClick: () => sdk.chat?.insertContext?.(s.body) }, '插入对话');
        const delBtn = el('button', {
          type: 'button',
          onClick: async () => {
            await sdk.rpc.call('delete_snippet', { id: s.id });
            await loadSnippets();
          },
        }, '删除');
        const head = el('div', { className: 'a-script-rpc-row', style: 'justify-content:space-between;align-items:center;' }, [
          el('strong', {}, `${s.title} (${s.id})`),
          el('div', { className: 'a-script-rpc-row' }, [insBtn, delBtn]),
        ]);
        snipList.append(el('div', { className: 'a-script-rpc-snip' }, [head, el('pre', {}, s.body)]));
      }
    } catch (e) {
      if (disposed) return;
      snipList.replaceChildren(el('div', { className: 'a-script-rpc-muted' }, '加载失败：' + (e?.message || e)));
    }
  }

  const root = el('div', { className: 'a-script-rpc-root' }, [
    el('div', { className: 'a-script-rpc-grid' }, [
      el('div', { className: 'a-script-rpc-card' }, [
        el('div', { className: 'a-script-rpc-row', style: 'justify-content:space-between;align-items:center;' }, [
          el('div', {}, [el('h2', {}, '按需脚本 RPC 状态'), pingText]),
          el('button', { type: 'button', className: 'primary', onClick: () => void doPing() }, 'Ping 后端'),
        ]),
      ]),
      el('div', { className: 'a-script-rpc-card' }, [
        el('h2', {}, 'SHA-256 / Vault HMAC 签名'),
        el('div', { className: 'a-script-rpc-row' }, [
          hashInput,
          el('button', { type: 'button', className: 'primary', onClick: () => void doHash() }, '计算'),
        ]),
        hashOut,
      ]),
      el('div', { className: 'a-script-rpc-card' }, [
        el('h2', {}, '私有目录片段库（存储在插件独立 data_dir）'),
        snipTitle,
        snipBody,
        el('div', { className: 'a-script-rpc-row' }, [
          el('button', {
            type: 'button',
            className: 'primary',
            onClick: async () => {
              const title = snipTitle.value.trim();
              const body = snipBody.value.trim();
              if (!title || !body) {
                sdk.ui?.toast?.('请填写标题和内容', 'warning');
                return;
              }
              await sdk.rpc.call('save_snippet', { title, body });
              snipTitle.value = '';
              snipBody.value = '';
              sdk.ui?.toast?.('已保存到插件私有数据目录', 'success');
              await loadSnippets();
            },
          }, '保存片段'),
          el('button', { type: 'button', onClick: () => void loadSnippets() }, '刷新列表'),
        ]),
        snipList,
      ]),
    ]),
  ]);

  container.replaceChildren(root);
  void doPing();
  void loadSnippets();

  return () => {
    disposed = true;
    container.replaceChildren();
  };
}

export default { mount };
