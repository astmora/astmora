/** 彩云天气右侧快捷面板（精简当前天气 + 分钟级降水 + 发到对话框）。 */
const SVG_NS = 'http://www.w3.org/2000/svg';
function el(tag, cls, ...kids) {
  const n = document.createElement(tag);
  if (cls) n.className = cls;
  for (const kid of kids) {
    if (kid == null) continue;
    if (typeof kid === 'object' && typeof kid.nodeType === 'number') n.appendChild(kid);
    else n.textContent = String(kid);
  }
  return n;
}
function fmt(n, unit) {
  if (n == null || n === '' || Number.isNaN(Number(n))) return '—';
  return `${Math.round(Number(n) * 10) / 10}${unit || ''}`;
}
function svgEl(tag, attrs, ...kids) {
  const n = document.createElementNS(SVG_NS, tag);
  if (attrs) {
    for (const k of Object.keys(attrs)) {
      if (attrs[k] == null) continue;
      n.setAttribute(k, String(attrs[k]));
    }
  }
  for (const kid of kids) {
    if (kid && typeof kid === 'object') n.appendChild(kid);
  }
  return n;
}

function miniIcon(code, size) {
  const c = String(code || 'CLOUDY').toUpperCase();
  const night = c.includes('NIGHT');
  const svg = svgEl('svg', { viewBox: '0 0 64 64', class: 'p-caiyun-panel-ico', width: size || 52, height: size || 52 });
  const cloudFill = night ? '#8ea3c9' : '#ffffff';
  const cloud = () => svgEl('path', {
    d: 'M17 45h30a10.4 10.4 0 0 0 1.6-20.7A14.6 14.6 0 0 0 21 22 10.2 10.2 0 0 0 17 45z',
    fill: cloudFill,
  });
  const drops = (count) => {
    const xs = count === 2 ? [27, 38] : [22, 32, 42];
    for (const x of xs) {
      svg.appendChild(svgEl('line', {
        x1: x, y1: 48, x2: x - 3, y2: 57, stroke: '#5aa9ff', 'stroke-width': 3, 'stroke-linecap': 'round',
      }));
    }
  };
  if (c === 'CLEAR_DAY') {
    svg.appendChild(svgEl('circle', { cx: 32, cy: 32, r: 12, fill: '#ffc44d' }));
  } else if (c === 'CLEAR_NIGHT') {
    svg.appendChild(svgEl('path', { d: 'M41 11a21 21 0 1 0 12 36A23 23 0 0 1 41 11z', fill: '#dfe7ff' }));
  } else if (c.includes('PARTLY_CLOUDY')) {
    if (night) svg.appendChild(svgEl('circle', { cx: 22, cy: 20, r: 8, fill: '#dfe7ff' }));
    else svg.appendChild(svgEl('circle', { cx: 22, cy: 20, r: 9, fill: '#ffc44d' }));
    svg.appendChild(cloud());
  } else if (c.includes('RAIN') || c === 'THUNDER') {
    svg.appendChild(cloud());
    drops(c === 'LIGHT_RAIN' ? 2 : 3);
  } else if (c.includes('SNOW')) {
    svg.appendChild(cloud());
    for (const [x, y] of [[24, 52], [34, 55], [44, 52]]) {
      svg.appendChild(svgEl('circle', { cx: x, cy: y, r: 2.6, fill: '#eaf5ff' }));
    }
  } else if (c.includes('HAZE') || c === 'FOG' || c === 'DUST' || c === 'SAND') {
    for (const [y, w] of [[32, 40], [42, 32], [52, 22]]) {
      svg.appendChild(svgEl('line', {
        x1: 32 - w / 2, y1: y, x2: 32 + w / 2, y2: y, stroke: '#e8c07a', 'stroke-width': 3.4, 'stroke-linecap': 'round',
      }));
    }
  } else {
    svg.appendChild(cloud());
  }
  return svg;
}

function themeOf(code) {
  const c = String(code || '').toUpperCase();
  if (c.includes('NIGHT')) return 'is-night';
  if (c.includes('RAIN')) return 'is-rain';
  if (c.includes('SNOW')) return 'is-snow';
  if (c === 'CLOUDY' || c.startsWith('PARTLY_CLOUDY') || c.includes('HAZE')) return 'is-cloud';
  return 'is-clear';
}

function aqiColor(v) {
  const n = Number(v);
  if (v == null || Number.isNaN(n)) return '#9aa8b8';
  if (n <= 50) return '#2fbf71';
  if (n <= 100) return '#e2bb2c';
  if (n <= 150) return '#ef8a2b';
  if (n <= 200) return '#e0473e';
  if (n <= 300) return '#9d4edd';
  return '#7b2d26';
}

export function mount(container, sdk) {
  let disposed = false;
  const root = el('div', 'p-caiyun-panel is-clear');
  const body = el('div', 'p-caiyun-panel-body');
  root.appendChild(body);
  container.appendChild(root);

  function unwrap(res) {
    if (res && typeof res === 'object' && res.result && typeof res.result === 'object' && 'ok' in res.result) return res.result;
    return res;
  }
  function toast(msg) {
    try { sdk && sdk.ui && typeof sdk.ui.toast === 'function' && sdk.ui.toast(msg, 'info'); } catch (e) { /* 可选 */ }
  }

  function actions() {
    const row = el('div', 'p-caiyun-panel-row');
    const locate = el('button', 'p-caiyun-panel-btn', '📍 定位');
    locate.type = 'button';
    locate.addEventListener('click', () => { void autoLocate(); });
    const refresh = el('button', 'p-caiyun-panel-btn', '刷新');
    refresh.type = 'button';
    refresh.addEventListener('click', () => { void load(); });
    const send = el('button', 'p-caiyun-panel-btn is-primary', '发到对话框');
    send.type = 'button';
    send.addEventListener('click', () => {
      const d = last || {};
      const rt = d.realtime || {};
      const text = `【${d.city || '当前城市'}天气】${rt.skycon || ''} ${fmt(rt.temperature, '°')}，`
        + `体感 ${fmt(rt.apparent_temperature, '°')}，湿度 ${fmt((Number(rt.humidity) || 0) <= 1 ? Number(rt.humidity) * 100 : rt.humidity, '%')}，`
        + `AQI ${fmt((d.air_quality || {}).aqi)} ${(d.air_quality || {}).level || ''}。`
        + `${(d.minutely || {}).text || ''} ${d.forecast_keypoint || ''}`.trim();
      try {
        if (sdk && sdk.chat && typeof sdk.chat.send === 'function') sdk.chat.send(text);
        else toast('当前宿主不支持发到对话框');
      } catch (e) { toast('发送失败'); }
    });
    const open = el('button', 'p-caiyun-panel-btn', '打开完整应用');
    open.type = 'button';
    open.addEventListener('click', () => { try { sdk.ui.openPage(); } catch (e) { /* 可选 */ } });
    row.append(locate, refresh, send, open);
    return row;
  }

  let last = null;
  let place = null;

  function paint(data) {
    body.replaceChildren();
    if (!data || data.ok === false) {
      const code = (data && data.error_code) || '';
      root.className = 'p-caiyun-panel is-cloud';
      body.append(
        el('div', 'p-caiyun-panel-city', '彩云天气'),
        el('p', 'p-caiyun-panel-muted', code === 'not_configured' || !code
          ? '尚未配置 Token：请在「应用配置与详情」里填入彩云天气 Token 后点重新检查。'
          : `${(data && data.message) || '天气数据获取失败'}（${code}）`),
      );
      const retry = el('button', 'p-caiyun-panel-btn is-primary', '重新检查');
      retry.type = 'button';
      retry.addEventListener('click', () => { void load(); });
      body.appendChild(retry);
      return;
    }
    last = data;
    const rt = data.realtime || {};
    const minute = data.minutely || {};
    const today = (data.daily_7d || data.daily_3d || [])[0] || {};
    const aq = data.air_quality || {};
    root.className = `p-caiyun-panel ${themeOf(rt.skycon_code)}`;
    const hum = Number(rt.humidity);
    const humText = Number.isNaN(hum) ? '—' : `${Math.round(hum <= 1 ? hum * 100 : hum)}%`;
    const heroMain = el('div', 'p-caiyun-panel-hero-main');
    heroMain.append(
      el('div', 'p-caiyun-panel-temp', fmt(rt.temperature, '°')),
      el('div', 'p-caiyun-panel-sky', `${rt.skycon || '—'} · 体感 ${fmt(rt.apparent_temperature, '°')}`),
      el('div', 'p-caiyun-panel-muted', `今日 ${fmt(today.min)}° ~ ${fmt(today.max)}°`),
    );
    body.append(
      el('div', 'p-caiyun-panel-city', `${data.city || '彩云天气'}${data.cached ? ' · 缓存' : ''}`),
      el('div', 'p-caiyun-panel-hero', miniIcon(rt.skycon_code, 54), heroMain),
    );
    const chips = el('div', 'p-caiyun-panel-chips');
    for (const [k, v] of [['湿度', humText], ['风', `${rt.wind_direction || '—'} ${fmt(rt.wind_speed)} ${rt.wind_speed_unit || 'km/h'}`], ['气压', fmt(rt.pressure, ' hPa')]]) {
      const chip = el('div', 'p-caiyun-panel-chip');
      chip.append(el('span', 'p-caiyun-panel-k', k), el('strong', '', v));
      chips.appendChild(chip);
    }
    const aqiVal = Number(aq.aqi);
    if (!Number.isNaN(aqiVal)) {
      const chip = el('div', 'p-caiyun-panel-chip');
      const strong = el('strong', '', `${Math.round(aqiVal)} ${aq.level || ''}`);
      strong.style.color = aqiColor(aqiVal);
      chip.append(el('span', 'p-caiyun-panel-k', '空气质量'), strong);
      chips.appendChild(chip);
    }
    body.appendChild(chips);
    if (minute.text) {
      const rain = el('div', 'p-caiyun-panel-rain', minute.text);
      body.appendChild(rain);
    }
    if (data.forecast_keypoint) body.appendChild(el('p', 'p-caiyun-panel-muted', data.forecast_keypoint));
    const alerts = Array.isArray(data.alerts) ? data.alerts : [];
    if (alerts.length) body.appendChild(el('div', 'p-caiyun-panel-alert', `⚠ ${alerts[0].title || '气象预警'}`));
    body.appendChild(actions());
  }

  async function autoLocate() {
    toast('正在定位…');
    try {
      const res = unwrap(await sdk.rpc.call('weather.locate', {}));
      const lat = Number(res && res.lat);
      const lng = Number(res && res.lng);
      if (!res || res.ok === false || Number.isNaN(lat) || Number.isNaN(lng)) {
        toast(`自动定位失败：${(res && res.message) || '定位服务不可用'}，请打开完整应用搜索城市`);
        return;
      }
      const name = res.city || res.region || '当前位置';
      place = { lat, lng, city: `当前位置 · ${name}` };
      toast(`已按网络定位（${res.source || 'IP'}）定位到 ${name}`);
      await load();
    } catch (err) {
      toast('自动定位失败，请稍后重试');
    }
  }

  async function load() {
    try {
      const params = place ? { lat: place.lat, lng: place.lng, city: place.city } : {};
      const res = unwrap(await sdk.rpc.call('weather.overview', params));
      if (disposed) return;
      paint(res);
    } catch (err) {
      if (!disposed) paint({ ok: false, message: err && err.message ? err.message : '加载失败', error_code: 'network_error' });
    }
  }

  paint({ ok: false, message: '正在加载天气数据…' });
  void load();
  const timer = setInterval(() => { if (!document.hidden) void load(); }, 300000);
  return () => { disposed = true; clearInterval(timer); };
}
