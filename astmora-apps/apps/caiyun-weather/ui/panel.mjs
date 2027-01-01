/** 彩云天气右侧快捷面板。 */
function el(tag, cls, text) {
  const n = document.createElement(tag);
  if (cls) n.className = cls;
  if (text != null) n.textContent = text;
  return n;
}
function fmt(n) {
  if (n == null || Number.isNaN(Number(n))) return '—';
  return String(Math.round(Number(n) * 10) / 10);
}

export function mount(container, sdk) {
  let disposed = false;
  const root = el('div', 'p-caiyun-panel');
  const link = document.createElement('link');
  link.rel = 'stylesheet';
  link.href = new URL('./panel.css', import.meta.url).href;
  root.appendChild(link);
  const body = el('div', 'p-caiyun-panel-body');
  root.appendChild(body);
  container.appendChild(root);

  function paint(data) {
    body.replaceChildren();
    if (!data || data.ok === false) {
      body.appendChild(el('p', 'p-caiyun-panel-muted', (data && data.message) || '未配置 Token，请在应用配置中填写。'));
      return;
    }
    const rt = data.realtime || {};
    const minute = data.minutely || {};
    const today = (data.daily_3d || [])[0] || {};
    body.append(
      el('div', 'p-caiyun-panel-city', data.city || '彩云天气'),
      el('div', 'p-caiyun-panel-temp', `${fmt(rt.temperature)}°`),
      el('div', 'p-caiyun-panel-sky', rt.skycon || '—'),
      el('p', 'p-caiyun-panel-muted', minute.text || '暂无分钟级降水'),
      el('div', 'p-caiyun-panel-muted', `今日 ${fmt(today.min)}° ~ ${fmt(today.max)}°`),
    );
    const row = el('div', 'p-caiyun-panel-row');
    const refresh = el('button', 'p-caiyun-panel-btn', '刷新');
    refresh.type = 'button';
    refresh.addEventListener('click', () => { void load(); });
    const open = el('button', 'p-caiyun-panel-btn', '打开完整应用');
    open.type = 'button';
    open.addEventListener('click', () => { try { sdk.ui.openPage(); } catch { /* host optional */ } });
    row.append(refresh, open);
    body.appendChild(row);
  }

  async function load() {
    try {
      const res = await sdk.rpc.call('weather.overview', {});
      if (disposed) return;
      paint(res && res.result ? res.result : res);
    } catch (err) {
      if (!disposed) paint({ ok: false, message: err && err.message ? err.message : '加载失败' });
    }
  }
  void load();
  const timer = setInterval(() => { if (!document.hidden) void load(); }, 300000);
  return () => { disposed = true; clearInterval(timer); };
}
