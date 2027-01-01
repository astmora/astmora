/** 彩云天气 · 零 iframe 主界面。export function mount(container, sdk)。 */
const RPC = (sdk, method, params) => sdk.rpc.call(method, params || {});

function el(tag, cls, text) {
  const n = document.createElement(tag);
  if (cls) n.className = cls;
  if (text != null) n.textContent = text;
  return n;
}

function svgIcon(code) {
  const wrap = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  wrap.setAttribute('viewBox', '0 0 64 64');
  wrap.setAttribute('class', 'p-caiyun-ico');
  const c = code || '';
  const sun = c.includes('NIGHT') ? '#9db4ff' : '#ffc14d';
  const cloud = c.includes('RAIN') || c === 'CLOUDY' || c.includes('HAZE');
  if (!cloud) {
    const d = document.createElementNS('http://www.w3.org/2000/svg', 'circle');
    d.setAttribute('cx', '32'); d.setAttribute('cy', '32'); d.setAttribute('r', '12');
    d.setAttribute('fill', sun);
    wrap.appendChild(d);
  } else {
    const p = document.createElementNS('http://www.w3.org/2000/svg', 'path');
    p.setAttribute('d', 'M18 40h28a10 10 0 0 0 1-20 14 14 0 0 0-27-2A9 9 0 0 0 18 40z');
    p.setAttribute('fill', '#d5e4f7');
    wrap.appendChild(p);
  }
  return wrap;
}

function fmt(n, unit) {
  if (n == null || Number.isNaN(Number(n))) return '—';
  const v = Math.round(Number(n) * 10) / 10;
  return unit ? `${v}${unit}` : String(v);
}

export function mount(container, sdk) {
  let disposed = false;
  let timer = 0;
  const root = el('div', 'p-caiyun-root theme-clear');
  const style = document.createElement('link');
  style.rel = 'stylesheet';
  style.href = new URL('./entry.css', import.meta.url).href;
  root.appendChild(style);
  const view = el('div', 'p-caiyun-view');
  root.appendChild(view);
  container.appendChild(root);

  function theme(code) {
    const c = code || '';
    let name = 'theme-clear';
    if (c.includes('NIGHT')) name = 'theme-night';
    else if (c.includes('RAIN') || c.includes('SNOW')) name = 'theme-rain';
    else if (c === 'CLOUDY' || c.includes('HAZE') || c === 'FOG') name = 'theme-cloud';
    root.className = `p-caiyun-root ${name}`;
  }

  function guide(msg) {
    view.replaceChildren();
    const card = el('div', 'p-caiyun-card p-caiyun-guide');
    card.append(
      el('h2', 'p-caiyun-h', '连接彩云天气'),
      el('p', 'p-caiyun-p', msg || '尚未配置 Token。'),
      el('ol', 'p-caiyun-p', ''),
    );
    const ol = card.querySelector('ol');
    ['打开 dashboard.caiyunapp.com 创建应用并复制 Token', '在 Astmora 彩云天气应用配置中粘贴 Token（secret，不回显）', '保存后回到此页点刷新'].forEach((t) => ol.appendChild(el('li', '', t)));
    const btn = el('button', 'p-caiyun-btn', '刷新');
    btn.type = 'button';
    btn.addEventListener('click', () => { void load(); });
    card.appendChild(btn);
    view.appendChild(card);
  }

  function metric(label, value) {
    const box = el('div', 'p-caiyun-metric');
    box.append(el('span', 'p-caiyun-k', label), el('strong', 'p-caiyun-v', value));
    return box;
  }

  function bars(series) {
    const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    svg.setAttribute('viewBox', '0 0 240 48');
    svg.setAttribute('class', 'p-caiyun-bars');
    const data = (series || []).filter((_, i) => i % 5 === 0).slice(0, 24);
    const max = Math.max(0.2, ...data.map((n) => Number(n) || 0));
    data.forEach((n, i) => {
      const h = Math.max(1, ((Number(n) || 0) / max) * 40);
      const r = document.createElementNS('http://www.w3.org/2000/svg', 'rect');
      r.setAttribute('x', String(i * 10));
      r.setAttribute('y', String(46 - h));
      r.setAttribute('width', '7');
      r.setAttribute('height', String(h));
      r.setAttribute('rx', '2');
      r.setAttribute('fill', 'currentColor');
      svg.appendChild(r);
    });
    return svg;
  }

  function line(hours) {
    const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    svg.setAttribute('viewBox', '0 0 240 56');
    svg.setAttribute('class', 'p-caiyun-line');
    const vals = (hours || []).map((h) => Number(h.temperature)).filter((n) => !Number.isNaN(n));
    if (vals.length < 2) return svg;
    const min = Math.min(...vals);
    const max = Math.max(...vals);
    const span = Math.max(1, max - min);
    const pts = vals.map((v, i) => {
      const x = (i / (vals.length - 1)) * 236 + 2;
      const y = 46 - ((v - min) / span) * 36;
      return `${x},${y}`;
    }).join(' ');
    const p = document.createElementNS('http://www.w3.org/2000/svg', 'polyline');
    p.setAttribute('points', pts);
    p.setAttribute('fill', 'none');
    p.setAttribute('stroke', 'currentColor');
    p.setAttribute('stroke-width', '2');
    svg.appendChild(p);
    return svg;
  }

  function render(data) {
    view.replaceChildren();
    const rt = data.realtime || {};
    theme(rt.skycon_code);
    const head = el('div', 'p-caiyun-head');
    head.append(el('h1', 'p-caiyun-h', data.city || '彩云天气'), el('span', 'p-caiyun-muted', new Date().toLocaleTimeString()));
    const refresh = el('button', 'p-caiyun-btn', '刷新');
    refresh.type = 'button';
    refresh.addEventListener('click', () => { void load(); });
    head.appendChild(refresh);
    const hero = el('div', 'p-caiyun-hero p-caiyun-card');
    hero.append(svgIcon(rt.skycon_code), el('div', 'p-caiyun-temp', fmt(rt.temperature, '°')));
    const side = el('div', '');
    side.append(el('div', 'p-caiyun-sky', rt.skycon || '—'), el('div', 'p-caiyun-muted', '数据来源：彩云天气'));
    hero.appendChild(side);
    const grid = el('div', 'p-caiyun-grid');
    grid.append(
      metric('体感', fmt(rt.apparent_temperature, '°')),
      metric('湿度', rt.humidity == null ? '—' : `${Math.round(rt.humidity * 100)}%`),
      metric('风', `${rt.wind_direction || ''} ${fmt(rt.wind_speed, '')}`.trim()),
      metric('能见度', fmt(rt.visibility, 'km')),
      metric('气压', fmt(rt.pressure, 'hPa')),
      metric('AQI', rt.aqi == null ? '—' : `${Math.round(rt.aqi)} ${rt.aqi_zh || ''}`),
    );
    const minute = (data.minutely && data.minutely.summary) || {};
    const rainCard = el('section', 'p-caiyun-card');
    rainCard.append(el('h3', 'p-caiyun-h3', '分钟级降水'), el('p', 'p-caiyun-p', minute.text || '暂无分钟级降水'), bars(data.minutely && data.minutely.intensity));
    const hourCard = el('section', 'p-caiyun-card');
    hourCard.append(el('h3', 'p-caiyun-h3', '未来 24 小时'), line(data.hourly));
    const hourRow = el('div', 'p-caiyun-scroll');
    (data.hourly || []).slice(0, 24).forEach((h) => {
      const cell = el('div', 'p-caiyun-cell');
      const hh = String(h.time || '').slice(11, 16);
      cell.append(el('span', 'p-caiyun-muted', hh || '—'), el('strong', '', fmt(h.temperature, '°')), el('span', '', h.skycon || ''));
      hourRow.appendChild(cell);
    });
    hourCard.appendChild(hourRow);
    const dayCard = el('section', 'p-caiyun-card');
    dayCard.appendChild(el('h3', 'p-caiyun-h3', '未来 7 天'));
    (data.daily || []).slice(0, 7).forEach((d) => {
      const row = el('div', 'p-caiyun-day');
      row.append(el('span', '', String(d.date || '').slice(5)), el('span', '', `${d.day_skycon || ''} / ${d.night_skycon || ''}`), el('strong', '', `${fmt(d.min)}° ~ ${fmt(d.max)}°`));
      dayCard.appendChild(row);
    });
    view.append(head, hero, grid, rainCard, hourCard, dayCard);
    (data.alerts || []).forEach((text) => view.prepend(el('div', 'p-caiyun-alert', text)));
    try {
      sdk.ui.setStatusBar('caiyun-now', { side: 'right', label: `${data.city || ''} ${fmt(rt.temperature, '°')} ${rt.skycon || ''}`.trim(), command: 'open-caiyun-panel' });
    } catch { /* optional */ }
  }

  async function load() {
    try {
      const res = await RPC(sdk, 'weather.overview', {});
      if (disposed) return;
      const data = res && res.result ? res.result : res;
      if (!data || data.ok === false) {
        if (data && data.error_code === 'not_configured') guide(data.message);
        else guide((data && (data.message || data.error)) || '天气暂时不可用');
        return;
      }
      render(data);
    } catch (err) {
      if (!disposed) guide(err && err.message ? err.message : '请求失败');
    }
  }

  void load();
  timer = setInterval(() => { if (!document.hidden) void load(); }, 300000);
  return () => { disposed = true; clearInterval(timer); };
}
