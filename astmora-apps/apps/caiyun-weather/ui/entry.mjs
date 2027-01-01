/** 彩云天气 · 零 iframe 主界面（多城市 / 可交互图表 / 空气质量 / 生活指数）。 */
const SVG_NS = 'http://www.w3.org/2000/svg';
const FAV_KEY = 'caiyun_fav_cities_v1';
const CITY_KEY = 'caiyun_last_city_v1';
const RPC = (sdk, method, params) => Promise.resolve(sdk.rpc.call(method, params || {})).then((res) => {
  if (res && typeof res === 'object' && res.result && typeof res.result === 'object' && 'ok' in res.result) return res.result;
  return res;
});

function append(node, kids) {
  for (const kid of kids) {
    if (kid == null || kid === false || kid === true) continue;
    if (Array.isArray(kid)) { append(node, kid); continue; }
    if (typeof kid === 'object' && typeof kid.nodeType === 'number') node.appendChild(kid);
    else node.appendChild(document.createTextNode(String(kid)));
  }
}

function h(tag, attrs, ...kids) {
  const node = document.createElement(tag);
  if (attrs && typeof attrs === 'object' && attrs.nodeType === undefined && !Array.isArray(attrs)) {
    for (const key of Object.keys(attrs)) {
      const val = attrs[key];
      if (val == null || val === false) continue;
      if (key === 'class') node.className = val;
      else if (key === 'text') node.textContent = val;
      else if (key === 'style' && typeof val === 'object') Object.assign(node.style, val);
      else if (key.startsWith('on') && typeof val === 'function') node.addEventListener(key.slice(2).toLowerCase(), val);
      else node.setAttribute(key, val === true ? '' : String(val));
    }
  } else if (attrs != null) kids.unshift(attrs);
  append(node, kids);
  return node;
}

function s(tag, attrs, ...kids) {
  const node = document.createElementNS(SVG_NS, tag);
  if (attrs) {
    for (const key of Object.keys(attrs)) {
      const val = attrs[key];
      if (val == null || val === false) continue;
      if (key === 'text') node.textContent = String(val);
      else node.setAttribute(key, String(val));
    }
  }
  append(node, kids);
  return node;
}

function num(v) {
  if (v == null || v === '') return null;
  const n = Number(v);
  return Number.isNaN(n) ? null : n;
}

function fmt(v, unit) {
  const n = num(v);
  if (n === null) return '—';
  const r = Math.round(n * 10) / 10;
  return unit ? `${r}${unit}` : String(r);
}

function pct(v) {
  const n = num(v);
  return n === null ? '—' : `${Math.round(n)}%`;
}

/** 降水展示：优先百分比，缺失时退回降水量（彩云 weather.json 部分等级无概率字段）。 */
function rainText(it, compact) {
  const p = num((it || {}).precipitation_probability);
  if (p !== null) return `${Math.round(p)}%`;
  const mm = num((it || {}).precipitation);
  if (mm === null) return '—';
  if (mm <= 0) return compact ? '0mm' : '0 mm';
  return compact ? `${fmt(mm, 'mm')}` : `${fmt(mm, ' mm')}`;
}

function hhmm(iso) {
  const t = String(iso || '');
  const i = t.indexOf('T');
  return i > 0 ? t.slice(i + 1, i + 6) : (t.length >= 5 ? t.slice(0, 5) : '—');
}

function mmdd(date) {
  const t = String(date || '');
  return t.length >= 10 ? t.slice(5, 10) : t;
}

function weekday(date, idx) {
  if (idx === 0) return '今天';
  if (idx === 1) return '明天';
  const raw = String(date || '');
  const d = new Date(raw.includes('T') ? raw : `${raw}T00:00:00`);
  if (Number.isNaN(d.getTime())) return mmdd(date);
  return ['周日', '周一', '周二', '周三', '周四', '周五', '周六'][d.getDay()];
}

function aqiColor(v) {
  const n = num(v);
  if (n === null) return '#9aa8b8';
  if (n <= 50) return '#2fbf71';
  if (n <= 100) return '#e2bb2c';
  if (n <= 150) return '#ef8a2b';
  if (n <= 200) return '#e0473e';
  if (n <= 300) return '#9d4edd';
  return '#7b2d26';
}

function themeOf(code) {
  const c = String(code || '').toUpperCase();
  if (c.includes('NIGHT')) return 'theme-night';
  if (c.includes('SNOW')) return 'theme-snow';
  if (c.includes('RAIN')) return 'theme-rain';
  if (c.includes('HAZE') || c === 'FOG' || c === 'DUST' || c === 'SAND') return 'theme-haze';
  if (c === 'CLOUDY' || c.startsWith('PARTLY_CLOUDY')) return 'theme-cloud';
  if (c === 'WIND') return 'theme-cloud';
  return 'theme-clear';
}

/* ---------- 天气 SVG 图标体系 ---------- */
function sunGlyph(cx, cy, r, color) {
  const g = s('g', null);
  g.appendChild(s('circle', { cx, cy, r, fill: color }));
  for (let i = 0; i < 8; i += 1) {
    const a = (Math.PI * i) / 4;
    const q = Math.cos(a);
    const w = Math.sin(a);
    g.appendChild(s('line', {
      x1: cx + q * (r + 3), y1: cy + w * (r + 3),
      x2: cx + q * (r + 7.5), y2: cy + w * (r + 7.5),
      stroke: color, 'stroke-width': 2.2, 'stroke-linecap': 'round', opacity: 0.85,
    }));
  }
  return g;
}

function moonGlyph(scale) {
  const g = s('g', scale && scale !== 1 ? { transform: `translate(32 32) scale(${scale}) translate(-32 -32)` } : null);
  g.appendChild(s('path', { d: 'M41 11a21 21 0 1 0 12 36A23 23 0 0 1 41 11z', fill: '#dfe7ff' }));
  g.appendChild(s('circle', { cx: 20, cy: 16, r: 1.6, fill: '#dfe7ff', opacity: 0.9 }));
  g.appendChild(s('circle', { cx: 14, cy: 27, r: 1.2, fill: '#dfe7ff', opacity: 0.7 }));
  return g;
}

function cloudGlyph(scale, dy, color) {
  const g = s('g', { transform: `translate(32 ${32 + (dy || 0)}) scale(${scale || 1}) translate(-32 -32)` });
  g.appendChild(s('path', {
    d: 'M17 45h30a10.4 10.4 0 0 0 1.6-20.7A14.6 14.6 0 0 0 21 22 10.2 10.2 0 0 0 17 45z',
    fill: color || '#ffffff', opacity: color === 'rgba' ? 1 : 0.96,
  }));
  return g;
}

function precipGlyph(code) {
  const c = String(code || '');
  const g = s('g', null);
  if (c.includes('SNOW')) {
    for (const [x, y] of [[21, 50], [32, 54], [43, 50], [27, 58], [38, 58]]) {
      g.appendChild(s('circle', { cx: x, cy: y, r: 2.2, fill: '#eaf5ff' }));
    }
    return g;
  }
  const xs = c === 'LIGHT_RAIN' ? [27, 38] : c === 'MODERATE_RAIN' ? [22, 32, 42] : [18, 26, 34, 42, 50];
  for (const x of xs) {
    g.appendChild(s('line', {
      x1: x, y1: 48, x2: x - 3.4, y2: 57.5,
      stroke: '#5aa9ff', 'stroke-width': 2.6, 'stroke-linecap': 'round',
    }));
  }
  if (c.includes('STORM') || c === 'THUNDER') {
    g.appendChild(s('path', { d: 'M34 42l-8 13h5.6l-2.4 9 11-14h-5.6l3.2-8z', fill: '#ffd452' }));
  }
  return g;
}

function hazeGlyph() {
  const g = s('g', null);
  for (const [y, w] of [[38, 44], [47, 36], [56, 26]]) {
    g.appendChild(s('line', {
      x1: 32 - w / 2, y1: y, x2: 32 + w / 2, y2: y,
      stroke: '#e8c07a', 'stroke-width': 3, 'stroke-linecap': 'round', opacity: 0.85,
    }));
  }
  g.appendChild(s('circle', { cx: 32, cy: 24, r: 10, fill: '#e8b04a', opacity: 0.55 }));
  return g;
}

function windGlyph() {
  const g = s('g', null);
  for (const [d, color] of [
    ['M10 26h28a7 7 0 1 0-6-10', '#cfe2ff'],
    ['M8 38h40a8 8 0 1 1-7 12', '#eaf3ff'],
    ['M14 50h20a6 6 0 1 1-5 9', '#cfe2ff'],
  ]) {
    g.appendChild(s('path', { d, fill: 'none', stroke: color, 'stroke-width': 3, 'stroke-linecap': 'round' }));
  }
  return g;
}

function skyIcon(code, size) {
  const c = String(code || '').toUpperCase();
  const night = c.includes('NIGHT');
  const cloudColor = night ? '#8ea3c9' : '#ffffff';
  const wrap = s('svg', {
    viewBox: '0 0 64 64', class: 'p-caiyun-ico',
    width: size || 56, height: size || 56, 'aria-hidden': 'true',
  });
  if (!c) {
    wrap.appendChild(s('circle', { cx: 32, cy: 32, r: 11, fill: '#c9d6e8' }));
    return wrap;
  }
  const rain = c.includes('RAIN') || c === 'THUNDER';
  const snow = c.includes('SNOW');
  const haze = c.includes('HAZE') || c === 'FOG' || c === 'DUST' || c === 'SAND';
  if (c === 'CLEAR_DAY') wrap.appendChild(sunGlyph(32, 32, 12, '#ffc44d'));
  else if (c === 'CLEAR_NIGHT') wrap.appendChild(moonGlyph(1));
  else if (c === 'PARTLY_CLOUDY_DAY') {
    wrap.appendChild(sunGlyph(23, 21, 8.5, '#ffc44d'));
    wrap.appendChild(cloudGlyph(0.86, 4, cloudColor));
  } else if (c === 'PARTLY_CLOUDY_NIGHT') {
    wrap.appendChild(moonGlyph(0.72));
    wrap.appendChild(cloudGlyph(0.86, 4, cloudColor));
  } else if (rain || snow) {
    if (night) wrap.appendChild(moonGlyph(0.62));
    wrap.appendChild(cloudGlyph(0.94, -5, night ? '#9fb2d4' : '#e7effb'));
    wrap.appendChild(precipGlyph(c));
  } else if (haze) {
    wrap.appendChild(hazeGlyph());
  } else if (c === 'WIND') {
    wrap.appendChild(windGlyph());
  } else {
    wrap.appendChild(cloudGlyph(1, 0, cloudColor));
  }
  return wrap;
}

/* ---------- 可交互图表 ---------- */
function minutelyChart(series, summary) {
  const wrap = h('div', { class: 'p-caiyun-minu-wrap' });
  const W = 720;
  const H = 132;
  const top = 12;
  const base = 96;
  const svg = s('svg', { viewBox: `0 0 ${W} ${H}`, class: 'p-caiyun-minu-svg', preserveAspectRatio: 'none' });
  for (const y of [top, (top + base) / 2, base]) {
    svg.appendChild(s('line', { x1: 4, y1: y, x2: W - 4, y2: y, stroke: 'currentColor', 'stroke-width': 0.5, opacity: 0.14 }));
  }
  const vals = (Array.isArray(series) ? series : []).slice(0, 121).map((v) => num(v) || 0);
  const max = Math.max(0.12, ...vals);
  const bw = (W - 8) / 121;
  vals.forEach((v, i) => {
    const hgt = (v / max) * (base - top);
    if (hgt < 0.8) return;
    const color = v >= 1 ? '#2f6df6' : v >= 0.25 ? '#4f95ff' : '#7fbaff';
    svg.appendChild(s('rect', {
      x: 4 + i * bw, y: base - hgt, width: Math.max(1.6, bw - 0.5), height: hgt,
      rx: 1, fill: color, opacity: 0.92,
    }));
  });
  const sum = summary || {};
  if (sum.start_min != null) {
    const x = 4 + Number(sum.start_min) * bw;
    svg.appendChild(s('line', { x1: x, y1: top, x2: x, y2: base, stroke: '#2f6df6', 'stroke-width': 1.4, 'stroke-dasharray': '4 3' }));
  }
  if (sum.stop_min != null) {
    const x = 4 + Number(sum.stop_min) * bw;
    svg.appendChild(s('line', { x1: x, y1: top, x2: x, y2: base, stroke: '#8a9ab0', 'stroke-width': 1.2, 'stroke-dasharray': '4 3' }));
  }
  const marks = [[0, '现在', 'start'], [30, '+30 分', 'middle'], [60, '+1 小时', 'middle'], [90, '+1.5 小时', 'middle'], [120, '+2 小时', 'end']];
  for (const [m, label, anchor] of marks) {
    svg.appendChild(s('text', {
      x: 4 + m * bw, y: H - 8, 'text-anchor': anchor, class: 'p-caiyun-axis', text: label,
    }));
  }
  wrap.appendChild(svg);
  return wrap;
}

function tempChart(hours) {
  const wrap = h('div', { class: 'p-caiyun-chart-wrap' });
  const list = (Array.isArray(hours) ? hours : []).slice(0, 24);
  if (!list.length) {
    wrap.appendChild(h('p', { class: 'p-caiyun-muted', text: '暂无逐小时数据' }));
    return wrap;
  }
  const W = 720;
  const H = 214;
  const padL = 36;
  const padR = 14;
  const top = 28;
  const bottom = 44;
  const plotH = H - top - bottom;
  const barBase = top + plotH;
  const temps = list.map((it) => num(it.temperature)).filter((v) => v !== null);
  const lo = temps.length ? Math.min(...temps) : 0;
  const hi = temps.length ? Math.max(...temps) : 1;
  const span = Math.max(1, hi - lo);
  const min = lo - span * 0.18;
  const max = hi + span * 0.18;
  const xOf = (i) => padL + (list.length === 1 ? 0 : (i * (W - padL - padR)) / (list.length - 1));
  const yOf = (t) => top + ((max - t) / (max - min)) * plotH;
  const svg = s('svg', { viewBox: `0 0 ${W} ${H}`, class: 'p-caiyun-chart', role: 'img' });
  const defs = s('defs', null);
  const grad = s('linearGradient', { id: 'caiyunTempFill', x1: 0, y1: 0, x2: 0, y2: 1 });
  grad.append(
    s('stop', { offset: '0%', 'stop-color': '#ffb84d', 'stop-opacity': 0.4 }),
    s('stop', { offset: '100%', 'stop-color': '#ffb84d', 'stop-opacity': 0 }),
  );
  defs.appendChild(grad);
  svg.appendChild(defs);
  for (let k = 0; k <= 3; k += 1) {
    const t = min + ((max - min) * k) / 3;
    const y = yOf(t);
    svg.appendChild(s('line', {
      x1: padL, y1: y, x2: W - padR, y2: y, stroke: 'currentColor', 'stroke-width': 0.5, opacity: 0.12,
    }));
    svg.appendChild(s('text', {
      x: padL - 8, y: y + 4, 'text-anchor': 'end', class: 'p-caiyun-axis', text: `${Math.round(t)}°`,
    }));
  }
  const barMax = plotH * 0.42;
  const hasProb = list.some((it) => num(it.precipitation_probability) !== null);
  list.forEach((it, i) => {
    let p = num(it.precipitation_probability);
    if (p === null && !hasProb) {
      const mm = num(it.precipitation);
      p = mm === null ? null : Math.min(100, mm * 40);
    }
    if (p === null || p <= 0) return;
    const bh = Math.max(2, (Math.min(100, p) / 100) * barMax);
    svg.appendChild(s('rect', {
      x: xOf(i) - 8, y: barBase - bh, width: 16, height: bh, rx: 3, fill: '#5aa9ff', opacity: 0.3,
    }));
  });
  const pts = [];
  list.forEach((it, i) => {
    const t = num(it.temperature);
    if (t !== null) pts.push({ t, x: xOf(i), y: yOf(t) });
  });
  if (pts.length >= 2) {
    const linePath = pts.map((p, k) => `${k === 0 ? 'M' : 'L'}${p.x.toFixed(1)} ${p.y.toFixed(1)}`).join(' ');
    const areaPath = `${linePath} L${pts[pts.length - 1].x.toFixed(1)} ${barBase} L${pts[0].x.toFixed(1)} ${barBase} Z`;
    svg.appendChild(s('path', { d: areaPath, fill: 'url(#caiyunTempFill)' }));
    svg.appendChild(s('path', {
      d: linePath, fill: 'none', stroke: '#ff9f2e', 'stroke-width': 2.6,
      'stroke-linejoin': 'round', 'stroke-linecap': 'round',
    }));
  }
  pts.forEach((p) => {
    svg.appendChild(s('circle', { cx: p.x, cy: p.y, r: 2.6, fill: '#fff', stroke: '#ff9f2e', 'stroke-width': 1.8 }));
    svg.appendChild(s('text', {
      x: p.x, y: p.y - 10, 'text-anchor': 'middle', class: 'p-caiyun-pt', text: `${Math.round(p.t)}°`,
    }));
  });
  list.forEach((it, i) => {
    if (i % 3 !== 0) return;
    svg.appendChild(s('text', {
      x: xOf(i), y: H - 14, 'text-anchor': i === 0 ? 'start' : 'middle', class: 'p-caiyun-axis', text: hhmm(it.time),
    }));
  });
  const cursor = s('line', {
    x1: 0, y1: top, x2: 0, y2: barBase, stroke: 'currentColor', 'stroke-width': 1, opacity: 0, 'stroke-dasharray': '3 3',
  });
  const dot = s('circle', { cx: 0, cy: 0, r: 5, fill: '#ff9f2e', opacity: 0, stroke: '#fff', 'stroke-width': 2 });
  svg.append(cursor, dot);
  const tip = h('div', { class: 'p-caiyun-tip', style: { display: 'none' } });
  wrap.append(svg, tip);

  function locate(ev) {
    const rect = typeof svg.getBoundingClientRect === 'function' ? svg.getBoundingClientRect() : null;
    if (!rect || !rect.width) return -1;
    const rel = ((ev.clientX - rect.left) / rect.width) * W;
    let best = 0;
    let bd = Infinity;
    list.forEach((_, i) => {
      const d = Math.abs(xOf(i) - rel);
      if (d < bd) { bd = d; best = i; }
    });
    return best;
  }

  function show(idx) {
    const it = list[idx] || {};
    const x = xOf(idx);
    const t = num(it.temperature);
    cursor.setAttribute('x1', x);
    cursor.setAttribute('x2', x);
    cursor.setAttribute('opacity', 0.45);
    if (t !== null) {
      dot.setAttribute('cx', x);
      dot.setAttribute('cy', yOf(t));
      dot.setAttribute('opacity', 1);
    }
    const prob = num(it.precipitation_probability);
    tip.replaceChildren();
    append(tip, [
      h('strong', { text: hhmm(it.time) }),
      h('span', { text: `${fmt(it.temperature, '°')} ${it.skycon || ''}`.trim() }),
      prob === null
        ? (num(it.precipitation) === null ? null : h('span', { class: 'p-caiyun-tip-rain', text: `降水量 ${fmt(it.precipitation, ' mm/h')}` }))
        : h('span', { class: 'p-caiyun-tip-rain', text: `降水概率 ${Math.round(prob)}%` }),
    ]);
    tip.style.display = 'flex';
    tip.style.left = `${Math.min(74, Math.max(2, (x / W) * 100 - 10))}%`;
  }

  svg.addEventListener('pointermove', (ev) => {
    const i = locate(ev);
    if (i >= 0) show(i);
  });
  svg.addEventListener('pointerleave', () => {
    cursor.setAttribute('opacity', 0);
    dot.setAttribute('opacity', 0);
    tip.style.display = 'none';
  });
  return wrap;
}

/* ---------- 预报 / 空气质量 / 日出日落 / 生活指数 ---------- */
function clockMin(text) {
  const m = /^(\d{1,2}):(\d{2})$/.exec(String(text || '').trim());
  return m ? Number(m[1]) * 60 + Number(m[2]) : null;
}

function levelColor(level) {
  const map = { 优: '#2fbf71', 良: '#e2bb2c', 轻度污染: '#ef8a2b', 中度污染: '#e0473e', 重度污染: '#9d4edd', 严重污染: '#7b2d26' };
  return map[level] || '#9aa8b8';
}

function hourlyStrip(hours) {
  const wrap = h('div', { class: 'p-caiyun-scroll' });
  (Array.isArray(hours) ? hours : []).slice(0, 24).forEach((it, i) => {
    wrap.appendChild(h('div', { class: 'p-caiyun-cell' },
      h('span', { class: 'p-caiyun-muted', text: i === 0 ? '现在' : hhmm(it.time) }),
      skyIcon(it.skycon_code, 28),
      h('strong', { text: fmt(it.temperature, '°') }),
      h('span', { class: 'p-caiyun-rain', text: rainText(it, true) })));
  });
  return wrap;
}

function dailyList(days) {
  const card = h('section', { class: 'p-caiyun-card' });
  const list = (Array.isArray(days) ? days : []).slice(0, 7);
  card.appendChild(h('h3', { class: 'p-caiyun-h3', text: `未来 ${list.length || 7} 天` }));
  if (!list.length) {
    card.appendChild(h('p', { class: 'p-caiyun-muted', text: '暂无逐日预报' }));
    return card;
  }
  const mins = list.map((d) => num(d.min)).filter((v) => v !== null);
  const maxs = list.map((d) => num(d.max)).filter((v) => v !== null);
  const gMin = mins.length ? Math.min(...mins) : 0;
  const gMax = maxs.length ? Math.max(...maxs) : 1;
  const gSpan = Math.max(1, gMax - gMin);
  list.forEach((d, idx) => {
    const lo = num(d.min);
    const hi = num(d.max);
    const left = lo === null ? 0 : ((lo - gMin) / gSpan) * 100;
    const width = lo === null || hi === null ? 0 : Math.max(6, ((hi - lo) / gSpan) * 100);
    const track = h('div', { class: 'p-caiyun-range' },
      h('i', { class: 'p-caiyun-range-fill', style: { left: `${left}%`, width: `${width}%` } }));
    const row = h('button', { class: 'p-caiyun-dayrow', type: 'button', 'aria-expanded': 'false' },
      h('span', { class: 'p-caiyun-dayname' },
        h('strong', { text: weekday(d.date, idx) }),
        h('span', { class: 'p-caiyun-muted', text: mmdd(d.date) })),
      h('span', { class: 'p-caiyun-dayicon' }, skyIcon(d.day_skycon_code || 'CLOUDY', 30)),
      h('span', { class: 'p-caiyun-daytemp', text: fmt(d.min) }),
      track,
      h('span', { class: 'p-caiyun-daytemp', text: fmt(d.max) }),
      h('span', { class: 'p-caiyun-dayprob', text: rainText(d, true) }));
    const detail = h('div', { class: 'p-caiyun-daydetail', style: { display: 'none' } },
      h('span', null, '白天 ', h('strong', { text: d.day_skycon || '—' }), ' / 夜间 ', h('strong', { text: d.night_skycon || '—' })),
      h('span', null, '风 ', h('strong', { text: `${d.wind_direction || '—'} ${fmt(d.wind_speed, ' km/h')}`.trim() })),
      h('span', null, '日出 ', h('strong', { text: d.sunrise || '—' }), ' · 日落 ', h('strong', { text: d.sunset || '—' })),
      h('span', null, '降水概率 ', h('strong', { text: pct(d.precipitation_probability) }), ' · 降水量 ', h('strong', { text: fmt(d.precipitation, ' mm') })));
    row.addEventListener('click', () => {
      const open = detail.style.display === 'none';
      detail.style.display = open ? 'grid' : 'none';
      row.setAttribute('aria-expanded', open ? 'true' : 'false');
      row.classList.toggle('is-open', open);
    });
    card.append(row, detail);
  });
  return card;
}

function aqiCard(air) {
  const a = air || {};
  const card = h('section', { class: 'p-caiyun-card p-caiyun-aqi' });
  card.appendChild(h('h3', { class: 'p-caiyun-h3', text: '空气质量' }));
  const val = num(a.aqi);
  if (val === null) {
    card.appendChild(h('p', { class: 'p-caiyun-muted', text: '暂无空气质量数据' }));
    return card;
  }
  const sub = ['AQI 中国标准'];
  if (num(a.aqi_usa) !== null) sub.push(`美国标准 ${Math.round(num(a.aqi_usa))}`);
  if (a.description) sub.push(String(a.description));
  card.appendChild(h('div', { class: 'p-caiyun-aqi-head' },
    h('div', { class: 'p-caiyun-aqi-val', style: { color: aqiColor(val) }, text: String(Math.round(val)) }),
    h('div', null,
      h('strong', { class: 'p-caiyun-aqi-level', text: a.level || '—' }),
      h('div', { class: 'p-caiyun-muted', text: sub.join(' · ') }))));
  const scale = h('div', { class: 'p-caiyun-scale' });
  const segs = [[0, 50, '#2fbf71'], [50, 100, '#e2bb2c'], [100, 150, '#ef8a2b'], [150, 200, '#e0473e'], [200, 300, '#9d4edd']];
  for (const [from, to, color] of segs) {
    scale.appendChild(h('span', { style: { flex: `${(to - from) / 300} 1 0`, background: color } }));
  }
  scale.appendChild(h('i', {
    class: 'p-caiyun-scale-dot',
    style: { left: `${Math.min(100, Math.max(0, (val / 300) * 100))}%`, borderColor: aqiColor(val) },
  }));
  card.appendChild(scale);
  card.appendChild(h('div', { class: 'p-caiyun-scale-axis' },
    h('span', { text: '0 优' }), h('span', { text: '50' }), h('span', { text: '100 良' }),
    h('span', { text: '150' }), h('span', { text: '200' }), h('span', { text: '300' })));
  const pols = Array.isArray(a.pollutants) ? a.pollutants : [];
  if (pols.length) {
    const grid = h('div', { class: 'p-caiyun-pol-grid' });
    pols.forEach((p) => grid.appendChild(h('div', { class: 'p-caiyun-pol' },
      h('span', { class: 'p-caiyun-k', text: p.key === 'pm25' ? 'PM2.5' : String(p.label || p.key) }),
      h('strong', { text: fmt(p.value) }),
      h('span', { class: 'p-caiyun-muted', text: `${p.unit || ''}${p.level ? ` · ${p.level}` : ''}` }),
      h('i', { class: 'p-caiyun-dot', style: { background: levelColor(p.level) } }))));
    card.appendChild(grid);
  }
  return card;
}

function sunCard(day) {
  const card = h('section', { class: 'p-caiyun-card p-caiyun-sun' });
  card.appendChild(h('h3', { class: 'p-caiyun-h3', text: '日出日落' }));
  const rise = clockMin(day && day.sunrise);
  const set = clockMin(day && day.sunset);
  if (rise === null || set === null) {
    card.appendChild(h('p', { class: 'p-caiyun-muted', text: '暂无日出日落数据' }));
    return card;
  }
  const now = new Date();
  const nowMin = now.getHours() * 60 + now.getMinutes();
  const t = Math.min(1, Math.max(0, (nowMin - rise) / Math.max(1, set - rise)));
  const p0 = [10, 66];
  const p1 = [60, -14];
  const p2 = [110, 66];
  const bx = (1 - t) * (1 - t) * p0[0] + 2 * (1 - t) * t * p1[0] + t * t * p2[0];
  const by = (1 - t) * (1 - t) * p0[1] + 2 * (1 - t) * t * p1[1] + t * t * p2[1];
  const svg = s('svg', { viewBox: '0 0 120 84', class: 'p-caiyun-sun-svg' });
  svg.appendChild(s('line', { x1: 6, y1: 68, x2: 114, y2: 68, stroke: 'currentColor', 'stroke-width': 1, opacity: 0.22 }));
  svg.appendChild(s('path', {
    d: 'M10 66 Q60 -14 110 66', fill: 'none', stroke: 'currentColor',
    'stroke-width': 1.6, 'stroke-dasharray': '4 4', opacity: 0.35,
  }));
  svg.appendChild(s('circle', { cx: bx, cy: by, r: 7, fill: '#ffc44d', opacity: 0.28 }));
  svg.appendChild(s('circle', { cx: bx, cy: by, r: 3.4, fill: '#ffb02e' }));
  const span = Math.max(1, set - rise);
  card.append(
    h('div', { class: 'p-caiyun-sun-times' },
      h('div', null, h('span', { class: 'p-caiyun-k', text: '日出' }), h('strong', { text: day.sunrise })),
      h('div', null, h('span', { class: 'p-caiyun-k', text: '日落' }), h('strong', { text: day.sunset }))),
    svg,
    h('div', { class: 'p-caiyun-muted', text: `白昼时长 ${Math.floor(span / 60)} 小时 ${span % 60} 分 · 当前进度 ${Math.round(t * 100)}%` }),
  );
  return card;
}

function lifeCard(list) {
  const items = Array.isArray(list) ? list : [];
  if (!items.length) return null;
  const card = h('section', { class: 'p-caiyun-card' });
  card.appendChild(h('h3', { class: 'p-caiyun-h3', text: '生活指数' }));
  const grid = h('div', { class: 'p-caiyun-life-grid' });
  items.forEach((it) => grid.appendChild(h('div', { class: 'p-caiyun-life' },
    h('span', { class: 'p-caiyun-k', text: it.name || it.key }),
    h('strong', { class: 'p-caiyun-life-index', text: it.index || '—' }),
    h('span', { class: 'p-caiyun-muted', text: it.desc || '' }))));
  card.appendChild(grid);
  return card;
}

/* ---------- 宿主桥接存储 & 挂载 ---------- */
async function readStore(sdk, key) {
  try {
    if (sdk && sdk.storage && typeof sdk.storage.get === 'function') {
      const res = await sdk.storage.get(key);
      if (res && typeof res === 'object' && 'value' in res) return res.value;
      return res == null ? null : res;
    }
  } catch (e) { /* 回退 localStorage */ }
  try {
    const raw = typeof localStorage !== 'undefined' ? localStorage.getItem(`astmora_caiyun_${key}`) : null;
    return raw ? JSON.parse(raw) : null;
  } catch (e) { return null; }
}

async function writeStore(sdk, key, value) {
  try {
    if (sdk && sdk.storage && typeof sdk.storage.set === 'function') {
      await sdk.storage.set(key, value);
      return;
    }
  } catch (e) { /* 回退 localStorage */ }
  try {
    if (typeof localStorage !== 'undefined') localStorage.setItem(`astmora_caiyun_${key}`, JSON.stringify(value));
  } catch (e) { /* 忽略 */ }
}

function metric(label, value) {
  return h('div', { class: 'p-caiyun-metric' },
    h('span', { class: 'p-caiyun-k', text: label }),
    h('strong', { text: value }));
}

function browserGeo() {
  return new Promise((resolve) => {
    try {
      const nav = typeof navigator !== 'undefined' ? navigator : null;
      if (!nav || !nav.geolocation || typeof nav.geolocation.getCurrentPosition !== 'function') {
        resolve(null);
        return;
      }
      let settled = false;
      const finish = (val) => { if (!settled) { settled = true; resolve(val); } };
      const timer = setTimeout(() => finish(null), 5000);
      nav.geolocation.getCurrentPosition(
        (pos) => {
          clearTimeout(timer);
          const c = (pos && pos.coords) || {};
          const lat = num(c.latitude);
          const lng = num(c.longitude);
          finish(lat !== null && lng !== null ? { lat, lng } : null);
        },
        () => { clearTimeout(timer); finish(null); },
        { timeout: 5000, maximumAge: 600000, enableHighAccuracy: false },
      );
    } catch (e) { resolve(null); }
  });
}

export function mount(container, sdk) {
  const root = h('div', { class: 'p-caiyun-root theme-clear' });
  container.appendChild(root);
  const state = {
    city: '', favorites: [], cities: [], data: null, configured: true,
    loading: false, error: null, custom: null, seq: 0, showCoords: false, filter: '',
    locating: false,
  };

  function skyCode() {
    const rt = (state.data && state.data.realtime) || {};
    return rt.skycon_code || 'CLOUDY';
  }

  function updateTheme() {
    root.className = `p-caiyun-root ${themeOf(skyCode())}`;
  }

  function toggleFav(name) {
    if (!name) return;
    const idx = state.favorites.indexOf(name);
    if (idx >= 0) state.favorites.splice(idx, 1);
    else state.favorites.push(name);
    state.favorites = state.favorites.slice(0, 12);
    writeStore(sdk, FAV_KEY, state.favorites);
    toast(idx >= 0 ? `已取消收藏 ${name}` : `已收藏 ${name}`);
    render();
  }

  function toast(message) {
    try { sdk && sdk.ui && typeof sdk.ui.toast === 'function' && sdk.ui.toast(message, 'info'); } catch (e) { /* 忽略 */ }
  }

  async function selectCity(name, custom) {
    if (custom) {
      state.custom = custom;
      state.city = name || '自定义坐标';
    } else {
      state.custom = null;
      state.city = name;
    }
    writeStore(sdk, CITY_KEY, { city: state.city, custom: state.custom });
    await loadOverview();
  }

  async function autoLocate() {
    if (state.locating) return;
    state.locating = true;
    toast('正在自动定位…');
    render();
    try {
      let ip = null;
      try { ip = await RPC(sdk, 'weather.locate', {}); } catch (e) { ip = null; }
      const ipOk = !!(ip && ip.ok !== false && num(ip.lat) !== null && num(ip.lng) !== null);
      const place = ipOk ? (ip.city || ip.region || '当前位置') : '';
      const geo = await browserGeo();
      if (geo) {
        const label = place || '当前位置';
        await selectCity(`当前位置 · ${label}`, geo);
        toast(`已按精确定位更新到 ${label}`);
        return;
      }
      if (ipOk) {
        const label = place || '当前位置';
        await selectCity(`当前位置 · ${label}`, { lat: num(ip.lat), lng: num(ip.lng) });
        toast(`已按网络定位（${ip.source || 'IP'}）定位到 ${label}`);
        return;
      }
      toast(`自动定位失败：${(ip && ip.message) || '定位服务暂时不可用'}，请手动搜索城市`);
    } catch (e) {
      toast('自动定位失败，请手动搜索城市');
    } finally {
      state.locating = false;
      render();
    }
  }

  function cityBar() {
    const favOn = state.favorites.indexOf(state.city) >= 0;
    const input = h('input', {
      class: 'p-caiyun-input', type: 'text', placeholder: '搜索或输入城市名（深圳 / 北京 / 杭州…）',
      value: state.city || '', 'aria-label': '城市',
    });
    const drop = h('div', { class: 'p-caiyun-dropdown', style: { display: 'none' } });
    function renderDrop(keyword) {
      const kw = String(keyword || '').trim();
      const items = (state.cities || []).filter((c) => !kw || c.includes(kw)).slice(0, 40);
      drop.replaceChildren();
      if (!items.length) {
        drop.appendChild(h('div', { class: 'p-caiyun-dropitem p-caiyun-muted', text: '未找到匹配城市，回车可直接按名称查询' }));
      } else {
        items.forEach((c) => drop.appendChild(h('button', {
          class: 'p-caiyun-dropitem', type: 'button', text: c,
          onClick: () => { drop.style.display = 'none'; selectCity(c); },
        })));
      }
      drop.style.display = 'block';
    }
    input.addEventListener('focus', () => renderDrop(''));
    input.addEventListener('input', () => { state.filter = input.value; renderDrop(input.value); });
    input.addEventListener('keydown', (ev) => {
      if (ev.key === 'Enter' && input.value.trim()) {
        drop.style.display = 'none';
        selectCity(input.value.trim());
      }
    });
    const search = h('div', { class: 'p-caiyun-search' }, input, drop);
    const fbar = h('div', { class: 'p-caiyun-favbar' });
    (state.favorites.length ? state.favorites : [state.city]).filter(Boolean).forEach((name) => {
      fbar.appendChild(h('button', {
        class: `p-caiyun-chip${name === state.city ? ' is-active' : ''}`, type: 'button',
        text: name,
        onClick: () => selectCity(name),
      }));
    });
    const tools = h('div', { class: 'p-caiyun-tools' },
      h('button', {
        class: `p-caiyun-btn${state.locating ? ' is-on' : ''}`, type: 'button',
        title: '按当前网络位置自动定位并查询天气',
        text: state.locating ? '定位中…' : '📍 自动定位',
        onClick: () => autoLocate(),
      }),
      h('button', {
        class: `p-caiyun-btn${favOn ? ' is-on' : ''}`, type: 'button',
        title: '收藏当前城市', text: favOn ? '★ 已收藏' : '☆ 收藏',
        onClick: () => toggleFav(state.city),
      }),
      h('button', {
        class: 'p-caiyun-btn', type: 'button', text: '坐标',
        title: '按经纬度查询',
        onClick: () => { state.showCoords = !state.showCoords; render(); },
      }),
      h('button', {
        class: 'p-caiyun-btn', type: 'button', text: state.loading ? '刷新中…' : '刷新',
        onClick: () => { if (!state.configured) boot(); else loadOverview(); },
      }));
    const bar = h('header', { class: 'p-caiyun-citybar' }, search, tools, fbar);
    if (state.showCoords) {
      const latIn = h('input', { class: 'p-caiyun-input', type: 'text', placeholder: '纬度 lat，如 22.5431', value: (state.custom && state.custom.lat) || '' });
      const lngIn = h('input', { class: 'p-caiyun-input', type: 'text', placeholder: '经度 lng，如 114.0579', value: (state.custom && state.custom.lng) || '' });
      bar.appendChild(h('div', { class: 'p-caiyun-coords' },
        latIn, lngIn,
        h('button', {
          class: 'p-caiyun-btn', type: 'button', text: '查询坐标',
          onClick: () => {
            if (num(latIn.value) === null || num(lngIn.value) === null) { toast('请输入有效的经纬度数字'); return; }
            selectCity('自定义坐标', { lat: num(latIn.value), lng: num(lngIn.value) });
          },
        })));
    }
    return bar;
  }

  function heroCard() {
    const d = state.data || {};
    const rt = d.realtime || {};
    const today = (Array.isArray(d.daily_7d) && d.daily_7d[0]) || {};
    const aq = d.air_quality || {};
    const hum = num(rt.humidity);
    const card = h('section', { class: 'p-caiyun-card p-caiyun-hero' },
      skyIcon(rt.skycon_code, 88),
      h('div', { class: 'p-caiyun-hero-main' },
        h('div', { class: 'p-caiyun-temp', text: fmt(rt.temperature, '°') }),
        h('div', { class: 'p-caiyun-sky', text: `${rt.skycon || '—'} · 体感 ${fmt(rt.apparent_temperature, '°')}` }),
        h('div', { class: 'p-caiyun-muted', text: `今天 ${fmt(today.min)}° ~ ${fmt(today.max)}° · ${d.city || state.city}${d.cached ? ' · 缓存' : ' · 实时'}` })),
      h('div', { class: 'p-caiyun-metrics' },
        metric('湿度', hum === null ? '—' : `${Math.round(hum <= 1 ? hum * 100 : hum)}%`),
        metric('风', `${rt.wind_direction || '—'} ${fmt(rt.wind_speed)} ${rt.wind_speed_unit || 'km/h'}`),
        metric('气压', fmt(rt.pressure, ` ${rt.pressure_unit || 'hPa'}`)),
        metric('能见度', fmt(rt.visibility, ' km')),
        metric('降水强度', fmt(rt.precipitation, ' mm/h')),
        metric('空气质量', num(aq.aqi) === null ? '—' : `${Math.round(num(aq.aqi))} ${aq.level || ''}`)));
    return card;
  }

  function minutelyCard() {
    const d = state.data || {};
    const sum = d.minutely || {};
    const raining = sum.state === 'raining' || sum.state === 'later';
    const card = h('section', { class: 'p-caiyun-card' });
    card.appendChild(h('div', { class: 'p-caiyun-cardhead' },
      h('h3', { class: 'p-caiyun-h3', text: '未来 2 小时降水' }),
      h('span', { class: `p-caiyun-badge${raining ? ' is-rain' : ''}`, text: sum.level || (raining ? '有降水' : '无降水') })));
    card.appendChild(h('p', { class: 'p-caiyun-summary', text: sum.text || d.minutely_description || '暂无分钟级降水数据' }));
    const series = Array.isArray(d.minutely_intensity) ? d.minutely_intensity : [];
    if (series.length) card.appendChild(minutelyChart(series, sum));
    else card.appendChild(h('p', { class: 'p-caiyun-muted', text: '暂无分钟级降水强度数据' }));
    const meta = [];
    if (num(sum.start_min) !== null) meta.push(`开始：${num(sum.start_min) === 0 ? '现在' : `约 ${sum.start_min} 分钟后`}`);
    if (num(sum.stop_min) !== null) meta.push(`结束：约 ${sum.stop_min} 分钟后`);
    if (raining && meta.length) card.appendChild(h('div', { class: 'p-caiyun-muted', text: meta.join(' · ') }));
    return card;
  }

  function hourlyCard() {
    const d = state.data || {};
    const hours = Array.isArray(d.hourly_24h) ? d.hourly_24h : [];
    const hasProb = hours.some((it) => num(it.precipitation_probability) !== null);
    const card = h('section', { class: 'p-caiyun-card' });
    card.appendChild(h('div', { class: 'p-caiyun-cardhead' },
      h('h3', { class: 'p-caiyun-h3', text: '未来 24 小时' }),
      h('span', { class: 'p-caiyun-muted', text: hasProb ? '温度曲线 · 蓝色柱为降水概率' : '温度曲线 · 蓝色柱为降水强度' })));
    card.appendChild(hourlyStrip(hours));
    card.appendChild(tempChart(hours));
    return card;
  }

  function alertCards() {
    const list = Array.isArray(state.data && state.data.alerts) ? state.data.alerts : [];
    if (!list.length) return [];
    return [h('section', { class: 'p-caiyun-alerts' }, list.map((a) => (
      typeof a === 'string'
        ? h('div', { class: 'p-caiyun-alert' }, h('strong', { text: a }))
        : h('div', { class: 'p-caiyun-alert' },
          h('strong', { text: a.title || '气象预警' }),
          a.description ? h('div', { class: 'p-caiyun-alert-desc', text: a.description }) : null)
    )))];
  }

  function guideCard() {
    const card = h('section', { class: 'p-caiyun-card p-caiyun-guide' },
      h('h2', { class: 'p-caiyun-h', text: '还差一步：填入彩云天气 Token' }),
      h('p', { class: 'p-caiyun-p', text: '本应用需要彩云天气 Token 才能拉取实时天气。Token 只用于请求上游，不会回显、不会写入日志。' }),
      h('ol', { class: 'p-caiyun-steps' },
        h('li', { text: '打开 dashboard.caiyunapp.com，登录并创建应用，复制 Token' }),
        h('li', { text: '左侧栏应用菜单 →「应用配置与详情」→ 粘贴「彩云天气 Token」并保存' }),
        h('li', { text: '可选：在同一个表单里填写默认城市（默认深圳）' }),
        h('li', { text: '保存后点下面的「重新检查」即可看到实时天气' })),
      h('div', { class: 'p-caiyun-actions' },
        h('button', { class: 'p-caiyun-btn is-primary', type: 'button', text: '重新检查', onClick: () => boot() })));
    return card;
  }

  function errorCard(err) {
    const e = err || {};
    return h('section', { class: 'p-caiyun-card p-caiyun-guide' },
      h('h2', { class: 'p-caiyun-h', text: '天气数据获取失败' }),
      h('p', { class: 'p-caiyun-p', text: e.message || '请稍后重试' }),
      h('p', { class: 'p-caiyun-muted', text: `错误码：${e.code || 'unknown'}` }),
      h('div', { class: 'p-caiyun-actions' },
        h('button', { class: 'p-caiyun-btn is-primary', type: 'button', text: '重试', onClick: () => loadOverview() }),
        h('button', { class: 'p-caiyun-btn', type: 'button', text: '重新检查配置', onClick: () => boot() })));
  }

  function skeletonCard() {
    return h('section', { class: 'p-caiyun-card p-caiyun-skel' },
      h('div', { class: 'p-caiyun-muted', text: `正在加载 ${state.city || ''} 的天气数据…` }),
      h('div', { class: 'p-caiyun-skel-line' }),
      h('div', { class: 'p-caiyun-skel-line short' }));
  }

  function footer() {
    const d = state.data || {};
    const coords = d.coords || {};
    const bits = [`数据来源：${d.source || '彩云天气'}`];
    if (num(coords.lng) !== null && num(coords.lat) !== null) bits.push(`坐标 ${fmt(coords.lng)}, ${fmt(coords.lat)}`);
    bits.push(`更新于 ${new Date().toLocaleTimeString('zh-CN', { hour12: false })}`);
    try {
      if (sdk && sdk.ui && typeof sdk.ui.setStatusBar === 'function' && num((d.realtime || {}).temperature) !== null) {
        sdk.ui.setStatusBar(`天气 ${Math.round(num(d.realtime.temperature))}°`);
      }
    } catch (e) { /* 忽略 */ }
    return h('footer', { class: 'p-caiyun-foot' },
      h('span', { class: 'p-caiyun-muted', text: bits.join(' · ') }),
      h('button', {
        class: 'p-caiyun-btn is-primary', type: 'button', text: '在对话框中询问天气',
        onClick: () => {
          const t = (state.data && state.data.realtime) || {};
          try {
            if (sdk && sdk.chat && typeof sdk.chat.send === 'function') {
              sdk.chat.send(`查一下${state.city || ''}当前天气（气温 ${Math.round(num(t.temperature) || 0)}°，${t.skycon || ''}），并给出出行建议。`);
            } else { toast('当前宿主不支持发到对话框'); }
          } catch (e) { toast('发送失败'); }
        },
      }));
  }

  function render() {
    updateTheme();
    root.replaceChildren();
    const view = h('div', { class: 'p-caiyun-view' });
    view.appendChild(cityBar());
    if (!state.configured) {
      view.appendChild(guideCard());
      root.appendChild(view);
      return;
    }
    if (state.loading && !state.data) {
      view.appendChild(skeletonCard());
      root.appendChild(view);
      return;
    }
    if (state.error && !state.data) {
      view.appendChild(errorCard(state.error));
      root.appendChild(view);
      return;
    }
    if (!state.data) {
      view.appendChild(skeletonCard());
      root.appendChild(view);
      return;
    }
    const d = state.data;
    const today = (Array.isArray(d.daily_7d) && d.daily_7d[0]) || {};
    if (state.error) {
      view.appendChild(h('div', { class: 'p-caiyun-alert' },
        h('strong', { text: '刷新失败，当前展示的是上一次数据' }),
        h('button', { class: 'p-caiyun-btn', type: 'button', text: '重试', onClick: () => loadOverview() })));
    }
    alertCards().forEach((node) => view.appendChild(node));
    if (d.forecast_keypoint) {
      view.appendChild(h('section', { class: 'p-caiyun-card p-caiyun-keypoint' },
        h('span', { class: 'p-caiyun-keypoint-ico', text: '📣' }),
        h('span', { text: d.forecast_keypoint })));
    }
    view.appendChild(heroCard());
    view.appendChild(minutelyCard());
    view.appendChild(hourlyCard());
    view.appendChild(dailyList(d.daily_7d));
    view.appendChild(h('div', { class: 'p-caiyun-two' }, aqiCard(d.air_quality), sunCard(today)));
    const life = lifeCard(d.life_indices);
    if (life) view.appendChild(life);
    view.appendChild(footer());
    root.appendChild(view);
  }

  async function loadOverview() {
    state.seq += 1;
    const mine = state.seq;
    state.loading = true;
    state.error = null;
    render();
    const params = {};
    if (state.custom && num(state.custom.lat) !== null && num(state.custom.lng) !== null) {
      params.lat = num(state.custom.lat);
      params.lng = num(state.custom.lng);
      if (state.city && state.city !== '自定义坐标') params.city = state.city;
    } else if (state.city) {
      params.city = state.city;
    }
    try {
      const res = await RPC(sdk, 'weather.overview', params);
      if (mine !== state.seq) return;
      if (!res || res.ok === false) {
        const code = (res && res.error_code) || 'unknown';
        if (code === 'not_configured') state.configured = false;
        state.error = { code, message: (res && res.message) || '获取天气数据失败' };
        if (code === 'not_configured') state.data = null;
      } else {
        state.data = res;
        if (res.city && !state.custom) state.city = res.city;
        state.error = null;
      }
    } catch (err) {
      if (mine !== state.seq) return;
      state.error = { code: 'network_error', message: String((err && err.message) || err) };
    } finally {
      if (mine === state.seq) {
        state.loading = false;
        render();
      }
    }
  }

  async function boot() {
    state.loading = true;
    state.error = null;
    render();
    try {
      const st = await RPC(sdk, 'weather.status', {});
      state.configured = !(st && st.configured === false);
      const saved = await readStore(sdk, CITY_KEY);
      const fav = await readStore(sdk, FAV_KEY);
      state.favorites = Array.isArray(fav) ? fav.filter((x) => typeof x === 'string') : [];
      if (saved && typeof saved === 'object' && saved.city) {
        state.city = saved.city;
        state.custom = saved.custom || null;
      }
      if (!state.city && st && st.city) state.city = st.city;
      if (!state.city) state.city = '深圳';
      if (!state.favorites.length) state.favorites = [state.city];
      const cs = await RPC(sdk, 'weather.cities', {});
      state.cities = (cs && Array.isArray(cs.cities)) ? cs.cities : [];
    } catch (err) {
      state.error = { code: 'bootstrap_failed', message: String((err && err.message) || err) };
    }
    state.loading = false;
    if (!state.configured) { render(); return; }
    await loadOverview();
  }

  boot();
  setInterval(() => {
    if (state.configured && !state.loading) loadOverview();
  }, 300000);
}
