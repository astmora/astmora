/**
 * 米家智能家居 · HyperOS × Matt8707 × Bubble-Card 旗舰 Bento 中控台（ui/entry.mjs）
 *
 * 架构与美学亮点：
 * - 左侧固定环境时钟栏（实时时钟、超大号室温/湿度读数、舒适度判断、大磁贴手动场景、AI 中控入口）；
 * - 右侧不等宽 Bento 专属交互卡片，高频设备全部支持「卡内直控」（0 跳转）：
 *   * 循环扇/风扇：旋转动效扇叶 + 大电源键 + 卡内风速分段条 + 模式分段条 + 摆风快捷胶囊
 *   * 小爱音箱：Bubble-Card 整条填充式音量滑条 + 媒体控制坞 + 一行小爱播报/指令输入框 + 扬声器/麦克风静音
 *   * 智能喂食器：干燥剂预警条 + 份数步进器 + 二次确认防误触「立即出粮」+ 童锁/指示灯开关
 *   * 智能灯具：暖光光晕 + Bubble-Card 亮度与色温填充滑条
 *   * 通用设备：自适应 Bento 磁贴
 * - 点击任意卡片右上角「···」滑出磨砂玻璃全属性抽屉，100% 兼容任意 MIoT 设备。
 */

const FAVORITES_KEY = 'favorites';
const SVG_NS = 'http://www.w3.org/2000/svg';

const ICON_PATHS = {
  home: ['M3 10.5 12 3l9 7.5', 'M5 9.5V20h14V9.5', 'M9.5 20v-6h5v6'],
  power: ['M12 2v10', 'M18.4 6.6a9 9 0 1 1-12.8 0'],
  refresh: ['M21 12a9 9 0 1 1-2.64-6.36', 'M21 3v6h-6'],
  search: ['M11 19a8 8 0 1 0 0-16 8 8 0 0 0 0 16Z', 'm21 21-4.35-4.35'],
  zap: ['M13 2 3 14h9l-1 8 10-12h-9l1-8Z'],
  star: ['M12 2.8 14.9 8.7l6.5.9-4.7 4.6 1.1 6.5L12 17.6 6.2 20.7l1.1-6.5-4.7-4.6 6.5-.9L12 2.8Z'],
  spark: ['M12 3l1.9 5.1L19 10l-5.1 1.9L12 17l-1.9-5.1L5 10l5.1-1.9L12 3Z'],
  panel: ['M3 5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5Z', 'M15 3v18'],
  logout: ['M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4', 'M16 17l5-5-5-5', 'M21 12H9'],
  close: ['M18 6 6 18', 'M6 6l12 12'],
  more: ['M5 12h.01', 'M12 12h.01', 'M19 12h.01'],
  thermo: ['M14 14.76V3.5a2 2 0 0 0-4 0v11.26a4 4 0 1 0 4 0Z'],
  droplet: ['M12 2.69l5.66 5.66a8 8 0 1 1-11.31 0z'],
  shield: ['M12 2 4 5v6c0 5.5 3.8 9.7 8 11 4.2-1.3 8-5.5 8-11V5l-8-3Z'],
  chat: ['M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z'],
  filter: ['M3 5h18l-7 8v6l-4-2v-4L3 5Z'],
  play: ['M6 4l14 8-14 8V4Z'],
  pause: ['M6 4h4v16H6z', 'M14 4h4v16h-4z'],
  stop: ['M6 6h12v12H6z'],
  prev: ['M19 20 9 12l10-8v16Z', 'M5 19V5'],
  next: ['M5 4l10 8-10 8V4Z', 'M19 5v14'],
  vol: ['M11 5 6 9H2v6h4l5 4V5Z', 'M15.54 8.46a5 5 0 0 1 0 7.07', 'M19.07 4.93a10 10 0 0 1 0 14.14'],
  volOff: ['M11 5 6 9H2v6h4l5 4V5Z', 'm22 9-6 6', 'm16 9 6 6'],
  mic: ['M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3Z', 'M19 10v2a7 7 0 0 1-14 0v-2', 'M12 19v3'],
  micOff: ['m2 2 20 20', 'M18.89 13.23A7.12 7.12 0 0 0 19 12v-2', 'M5 10v2a7 7 0 0 0 12 5', 'M15 9.34V5a3 3 0 0 0-5.68-1.33', 'M9 9v3a3 3 0 0 0 5.12 2.12'],
  radio: ['M4.9 19.1C1 15.2 1 8.8 4.9 4.9', 'M7.8 16.2c-2.3-2.3-2.3-6.1 0-8.5', 'M12 12h.01', 'M16.2 7.8c2.3 2.3 2.3 6.1 0 8.5', 'M19.1 4.9C23 8.8 23 15.2 19.1 19.1'],
  music: ['M9 18V5l12-2v13', 'M6 18a3 3 0 1 0 0 .01', 'M18 16a3 3 0 1 0 0 .01'],
  bellOff: ['M8.7 3A6 6 0 0 1 18 8a21.3 21.3 0 0 0 .6 5', 'M17 17H3s3-2 3-9a4.7 4.7 0 0 1 .3-1.7', 'M10.3 21a1.94 1.94 0 0 0 3.4 0', 'm2 2 20 20'],
  send: ['M22 2 11 13', 'M22 2 15 22l-4-9-9-4 20-7Z'],
  sun: ['M12 16a4 4 0 1 0 0-8 4 4 0 0 0 0 8Z', 'M12 2v2', 'M12 20v2', 'm4.93 4.93 1.41 1.41', 'm17.66 17.66 1.41 1.41', 'M2 12h2', 'M20 12h2', 'm6.34 17.66-1.41 1.41', 'm19.07 4.93-1.41 1.41'],
  light: ['M9 18h6', 'M10 22h4', 'M12 2a7 7 0 0 0-4 12.7c.6.5 1 1.2 1 2v.3h6v-.3c0-.8.4-1.5 1-2A7 7 0 0 0 12 2Z'],
  fan: ['M12 12a2 2 0 1 0 0 .01', 'M12 10C12 6 15.5 3 17 5s-1 5-5 5', 'M14 12c4 0 7 3.5 5 5s-5-1-5-5', 'M12 14c0 4-3.5 7-5 5s1-5 5-5', 'M10 12c-4 0-7-3.5-5-5s5 1 5 5'],
  ac: ['M3 6a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V6Z', 'M7 10h10', 'M8 17c0 1.5-1 2.5-1 3', 'M12 17v3', 'M16 17c0 1.5 1 2.5 1 3'],
  outlet: ['M12 22v-5', 'M9 8V2', 'M15 8V2', 'M18 8v5a4 4 0 0 1-4 4h-4a4 4 0 0 1-4-4V8Z'],
  switch: ['M5 3h14a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2Z', 'M12 7v10', 'M9 10h6'],
  speaker: ['M6 3h12a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2Z', 'M12 14a3 3 0 1 0 0-.01', 'M12 7h.01'],
  camera: ['M23 7l-7 5 7 5V7Z', 'M3 5h11a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H3a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2Z'],
  lock: ['M5 11h14a2 2 0 0 1 2 2v7a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-7a2 2 0 0 1 2-2Z', 'M7 11V7a5 5 0 0 1 10 0v4'],
  router: ['M3 15h18a2 2 0 0 1 2 2v2a2 2 0 0 1-2 2H3a2 2 0 0 1-2-2v-2a2 2 0 0 1 2-2Z', 'M7 15v-5', 'M17 15v-5', 'M8.5 7.5a5 5 0 0 1 7 0', 'M6 18h.01', 'M10 18h.01'],
  feeder: ['M4 4h16l-2 10H6L4 4Z', 'M3 18h18', 'M6 14v4', 'M18 14v4'],
  vacuum: ['M12 21a9 9 0 1 0 0-18 9 9 0 0 0 0 18Z', 'M12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6Z', 'M12 3v3'],
  curtain: ['M3 4h18', 'M5 4v16', 'M19 4v16', 'M9 4c0 6-1 10-4 13', 'M15 4c0 6 1 10 4 13'],
  purifier: ['M6 3h12a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2Z', 'M8 8h8', 'M8 12h8', 'M12 16h.01'],
  tv: ['M4 5h16a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2Z', 'M8 21h8', 'M12 18v3'],
  sensor: ['M12 12a2 2 0 1 0 0-.01', 'M8.5 8.5a5 5 0 0 1 7 0', 'M5.5 5.5a9.5 9.5 0 0 1 13 0', 'M15.5 15.5a5 5 0 0 1-7 0'],
};

const CATEGORY_STYLE = {
  light: { icon: 'light', tone: 'p-mijia-home-tone-amber' },
  'air-conditioner': { icon: 'ac', tone: 'p-mijia-home-tone-sky' },
  fan: { icon: 'fan', tone: 'p-mijia-home-tone-sky' },
  outlet: { icon: 'outlet', tone: 'p-mijia-home-tone-teal' },
  switch: { icon: 'switch', tone: 'p-mijia-home-tone-teal' },
  curtain: { icon: 'curtain', tone: 'p-mijia-home-tone-amber' },
  'air-purifier': { icon: 'purifier', tone: 'p-mijia-home-tone-emerald' },
  humidifier: { icon: 'droplet', tone: 'p-mijia-home-tone-sky' },
  dehumidifier: { icon: 'droplet', tone: 'p-mijia-home-tone-sky' },
  heater: { icon: 'thermo', tone: 'p-mijia-home-tone-orange' },
  vacuum: { icon: 'vacuum', tone: 'p-mijia-home-tone-emerald' },
  speaker: { icon: 'speaker', tone: 'p-mijia-home-tone-violet' },
  camera: { icon: 'camera', tone: 'p-mijia-home-tone-rose' },
  lock: { icon: 'lock', tone: 'p-mijia-home-tone-rose' },
  gateway: { icon: 'router', tone: 'p-mijia-home-tone-teal' },
  sensor: { icon: 'sensor', tone: 'p-mijia-home-tone-emerald' },
  television: { icon: 'tv', tone: 'p-mijia-home-tone-violet' },
  feeder: { icon: 'feeder', tone: 'p-mijia-home-tone-orange' },
  router: { icon: 'router', tone: 'p-mijia-home-tone-emerald' },
  other: { icon: 'home', tone: 'p-mijia-home-tone-slate' },
};

const SERVICE_ZH = {
  light: '照明控制',
  fan: '风扇控制',
  'air-conditioner': '空调控制',
  switch: '开关控制',
  outlet: '插座控制',
  speaker: '音箱播放',
  'play-control': '媒体播放',
  microphone: '麦克风',
  'intelligent-speaker': '小爱智能交互',
  alarm: '提示音',
  clock: '闹钟与铃声',
  'indicator-light': '指示灯',
  'physical-controls-locked': '童锁保护',
  environment: '环境传感',
  'pet-feeder': '喂食控制',
  desiccant: '干燥剂监控',
  'night-mode': '夜间模式',
  countdown: '定时关机',
  motor: '电机与摇头',
  battery: '电池电源',
};

function icon(name, size = 16, fill = 'none', extraClass = '') {
  const svg = document.createElementNS(SVG_NS, 'svg');
  svg.setAttribute('width', String(size));
  svg.setAttribute('height', String(size));
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.setAttribute('fill', fill);
  svg.setAttribute('stroke', 'currentColor');
  svg.setAttribute('stroke-width', '1.9');
  svg.setAttribute('stroke-linecap', 'round');
  svg.setAttribute('stroke-linejoin', 'round');
  if (extraClass) svg.setAttribute('class', extraClass);
  for (const d of ICON_PATHS[name] || ICON_PATHS.home) {
    const p = document.createElementNS(SVG_NS, 'path');
    p.setAttribute('d', d);
    svg.appendChild(p);
  }
  return svg;
}

function h(tag, attrs, ...children) {
  const el = document.createElement(tag);
  if (attrs) {
    for (const [k, v] of Object.entries(attrs)) {
      if (v === undefined || v === null || v === false) continue;
      if (k === 'className') el.className = v;
      else if (k === 'textContent') el.textContent = String(v);
      else if (k === 'style' && typeof v === 'object') Object.assign(el.style, v);
      else if (k.startsWith('on') && typeof v === 'function') {
        el.addEventListener(k.slice(2).toLowerCase(), v);
      } else if (k === 'disabled' || k === 'checked' || k === 'selected') {
        el[k] = Boolean(v);
      } else {
        el.setAttribute(k, String(v));
      }
    }
  }
  for (const child of children) {
    if (child === undefined || child === null || child === false) continue;
    if (Array.isArray(child)) {
      for (const item of child) {
        if (item !== undefined && item !== null && item !== false) {
          el.appendChild(typeof item === 'string' ? document.createTextNode(item) : item);
        }
      }
    } else if (typeof child === 'string' || typeof child === 'number') {
      el.appendChild(document.createTextNode(String(child)));
    } else {
      el.appendChild(child);
    }
  }
  return el;
}

function formatUnit(unit) {
  if (!unit || unit === 'none') return '';
  if (unit === 'percentage') return '%';
  if (unit === 'celsius') return '°C';
  if (unit === 'kelvin') return 'K';
  if (unit === 'watt') return 'W';
  if (unit === 'seconds') return 's';
  if (unit === 'minutes') return 'min';
  if (unit === 'hours') return 'h';
  if (unit === 'days') return '天';
  if (unit === 'lux') return 'lux';
  return unit;
}

function formatValueDisplay(val, unit) {
  if (val === null || val === undefined) return '—';
  if (typeof val === 'boolean') return val ? '开启' : '关闭';
  const u = formatUnit(unit);
  return u ? `${val}${u}` : String(val);
}

function serviceLabel(svcName, svcDesc) {
  const key = String(svcName || '').toLowerCase();
  if (SERVICE_ZH[key]) return SERVICE_ZH[key];
  if (svcDesc && svcDesc !== svcName) return svcDesc;
  return svcName || '设备控制';
}

function friendlyPropLabel(prop) {
  const base = prop.label || prop.name;
  const svc = String(prop.service_name || '').toLowerCase();
  if (base === '静音' && svc === 'speaker') return '扬声器静音';
  if (base === '静音' && svc === 'microphone') return '麦克风静音';
  if (base === '开关' && svc === 'clock') return '闹钟开关';
  if (base === '开关' && svc === 'indicator-light') return '指示灯';
  return base;
}

function actionIconName(actName) {
  const n = String(actName || '').toLowerCase();
  if (n === 'play') return 'play';
  if (n === 'pause') return 'pause';
  if (n === 'stop' || n === 'stop-sweeping') return 'stop';
  if (n === 'previous') return 'prev';
  if (n === 'next') return 'next';
  if (n.includes('wake')) return 'mic';
  if (n.includes('radio')) return 'radio';
  if (n.includes('music')) return 'music';
  if (n.includes('alarm')) return 'bellOff';
  if (n.includes('toggle')) return 'power';
  return 'zap';
}

function clockSnapshot() {
  const now = new Date();
  const hh = String(now.getHours()).padStart(2, '0');
  const mm = String(now.getMinutes()).padStart(2, '0');
  const weeks = ['周日', '周一', '周二', '周三', '周四', '周五', '周六'];
  const hr = now.getHours();
  const period = hr < 6 ? '深夜' : hr < 11 ? '上午' : hr < 14 ? '中午' : hr < 18 ? '下午' : '晚上';
  return {
    time: `${hh}:${mm}`,
    date: `${now.getMonth() + 1}月${now.getDate()}日 · ${weeks[now.getDay()]} · ${period}`,
  };
}

function comfortSummary(temp, hum) {
  const parts = [];
  if (typeof temp === 'number') {
    if (temp < 18) parts.push('室内偏冷');
    else if (temp < 21) parts.push('微凉清爽');
    else if (temp <= 26) parts.push('温度舒适');
    else parts.push('室内偏暖');
  }
  if (typeof hum === 'number') {
    if (hum < 40) parts.push('空气干燥');
    else if (hum <= 68) parts.push('湿度宜人');
    else parts.push('略微偏湿');
  }
  return parts.join(' · ') || '全屋环境实时监测中';
}

function findProp(props, predicate) {
  return (props || []).find(predicate) || null;
}

function findAction(actions, name) {
  return (actions || []).find((a) => a.name === name || a.name.startsWith(`${name}-`)) || null;
}

export function mount(container, sdk) {
  let disposed = false;
  let qrPollTimer = null;
  let clockTimer = null;
  let feedConfirmTimer = null;

  const state = {
    loading: true,
    loadingStates: false,
    auth: { logged_in: false, region: 'cn', user_id_masked: '' },
    qrSession: null,
    homes: [],
    devices: [],
    scenes: [],
    consumables: [],
    consumablesLoaded: false,
    quickStates: {},
    favorites: new Set(),
    favoritesVersion: 0,
    activeTab: 'devices',
    selectedHomeId: 'all',
    selectedRoom: 'all',
    searchText: '',
    onlineOnly: false,
    offlineCollapsed: false,
    drawerDid: null,
    drawerLoading: false,
    drawerData: null,
    drawerError: '',
    busyDids: new Set(),
    busySceneIds: new Set(),
    // Per-card local interaction state (never persisted to browser storage)
    feederPortions: {},
    feederConfirmDid: null,
    speakerText: {},
    speakerSilent: {},
  };

  const root = h('div', { className: 'p-mijia-home-root' });
  container.appendChild(root);

  // Persistent IME-safe search box
  let isComposingSearch = false;
  const searchInputEl = h('input', {
    className: 'p-mijia-home-input p-mijia-home-input-search',
    placeholder: '搜索设备 / 房间…',
  });
  searchInputEl.addEventListener('compositionstart', () => {
    isComposingSearch = true;
  });
  searchInputEl.addEventListener('compositionend', (e) => {
    isComposingSearch = false;
    state.searchText = e.target.value;
    renderStageBodyOnly();
  });
  searchInputEl.addEventListener('input', (e) => {
    state.searchText = e.target.value;
    if (!isComposingSearch) renderStageBodyOnly();
  });

  let stageBodySlot = null;
  let drawerHost = null;
  let clockTimeNode = null;
  let clockDateNode = null;

  function stopQrPolling() {
    if (qrPollTimer) {
      clearInterval(qrPollTimer);
      qrPollTimer = null;
    }
  }

  function extractAmbient() {
    let tempNum = null;
    let humNum = null;
    for (const st of Object.values(state.quickStates)) {
      const vm = st?.values_map || {};
      for (const [k, v] of Object.entries(vm)) {
        if (tempNum === null && (k === 'temperature' || k.startsWith('temperature-')) && typeof v === 'number') {
          tempNum = v;
        }
        if (humNum === null && (k === 'relative-humidity' || k.startsWith('relative-humidity-')) && typeof v === 'number') {
          humNum = v;
        }
      }
      for (const m of st?.metrics || []) {
        if (tempNum === null && m.name === 'temperature' && typeof m.value === 'number') tempNum = m.value;
        if (humNum === null && m.name === 'relative-humidity' && typeof m.value === 'number') humNum = m.value;
      }
    }
    return {
      tempNum,
      humNum,
      tempText: tempNum !== null ? `${tempNum}°C` : '—',
      humText: humNum !== null ? `${humNum}%` : '—',
    };
  }

  function syncHostContext() {
    const onlineCount = state.devices.filter((d) => d.online).length;
    const amb = extractAmbient();
    sdk.ui.setPageContext({
      subtitle: state.auth.logged_in
        ? `米家全屋中控 · ${onlineCount}/${state.devices.length} 台在线${amb.tempNum !== null ? ` · ${amb.tempText}` : ''}`
        : '米家全屋中控 · 等待扫码登录',
      details: {
        '登录状态': state.auth.logged_in ? `已连接 (${state.auth.user_id_masked || 'OK'})` : '未登录',
        '在线设备': `${onlineCount} / ${state.devices.length}`,
        ...(amb.tempNum !== null ? { '室内温度': amb.tempText } : {}),
        ...(amb.humNum !== null ? { '室内湿度': amb.humText } : {}),
      },
    });
  }

  async function loadFavorites() {
    try {
      const entry = await sdk.storage.get(FAVORITES_KEY);
      if (disposed) return;
      const arr = entry && Array.isArray(entry.value) ? entry.value : [];
      state.favorites = new Set(arr.map(String));
      state.favoritesVersion = entry ? Number(entry.version || 0) : 0;
    } catch {
      // ignore
    }
  }

  async function toggleFavorite(did) {
    const next = new Set(state.favorites);
    if (next.has(did)) next.delete(did);
    else next.add(did);
    state.favorites = next;
    renderStageBodyOnly();
    try {
      const saved = await sdk.storage.set(FAVORITES_KEY, Array.from(next), state.favoritesVersion);
      if (!disposed) state.favoritesVersion = Number(saved.version || state.favoritesVersion + 1);
    } catch (err) {
      if (err && err.status === 409) {
        await loadFavorites();
        renderStageBodyOnly();
      }
    }
  }

  async function hydrateOnlineBentoStates(dids, silent = false) {
    if (!state.auth.logged_in || state.loadingStates) return;
    state.loadingStates = true;
    try {
      const res = await sdk.rpc.call('devices.quick_states', { dids: dids || null, limit: 24 });
      if (disposed) return;
      if (res && res.states) {
        Object.assign(state.quickStates, res.states);
      }
      // Graceful fallback when running against an un-restarted backend without enriched properties/actions
      const needsHydrate = (dids || []).filter((did) => {
        const st = state.quickStates[did];
        return !st || !Array.isArray(st.properties) || st.properties.length === 0;
      });
      if (needsHydrate.length > 0) {
        await Promise.all(
          needsHydrate.slice(0, 6).map(async (did) => {
            try {
              const full = await sdk.rpc.call('devices.state', { did, include_spec: true });
              if (disposed || !full?.spec) return;
              const prev = state.quickStates[did] || { did, online: true, metrics: [] };
              const pprop = full.spec.power_prop || prev.power_prop || null;
              state.quickStates[did] = {
                ...prev,
                power_prop: pprop,
                power_on: pprop && pprop.name in (full.values_map || {}) ? Boolean(full.values_map[pprop.name]) : prev.power_on,
                values_map: full.values_map || {},
                properties: full.spec.properties || [],
                actions: full.spec.actions || [],
              };
            } catch {
              // ignore individual offline/unsupported devices
            }
          }),
        );
      }
      if (!disposed) {
        syncHostContext();
        if (!silent) sdk.ui.toast('已同步全屋设备实时状态', 'success');
      }
    } catch (err) {
      if (!disposed && !silent) sdk.ui.toast(`同步实时状态失败：${err?.message || err}`, 'error');
    } finally {
      if (!disposed) {
        state.loadingStates = false;
        render();
      }
    }
  }

  async function loadOverview(forceRefresh = false) {
    state.loading = true;
    render();
    try {
      const data = await sdk.rpc.call('overview', { force_refresh: forceRefresh });
      if (disposed) return;
      state.auth = data.auth || { logged_in: false, region: 'cn' };
      state.homes = Array.isArray(data.homes) ? data.homes : [];
      state.devices = Array.isArray(data.devices) ? data.devices : [];
      state.scenes = Array.isArray(data.scenes) ? data.scenes : [];
      if (state.auth.qr_session && state.auth.qr_session.status === 'pending') {
        state.qrSession = state.auth.qr_session;
        startQrPolling(state.qrSession.session_id);
      } else if (state.auth.logged_in) {
        stopQrPolling();
        state.qrSession = null;
      }
      state.loading = false;
      syncHostContext();
      render();

      if (state.auth.logged_in) {
        const onlineDids = state.devices
          .filter((d) => d.online)
          .slice(0, 16)
          .map((d) => d.did);
        if (onlineDids.length > 0) {
          void hydrateOnlineBentoStates(onlineDids, true);
        }
      }
    } catch (err) {
      if (disposed) return;
      state.loading = false;
      sdk.ui.toast(`加载米家数据失败：${err?.message || err}`, 'error');
      render();
    }
  }

  async function loadConsumables() {
    if (!state.auth.logged_in) return;
    try {
      const res = await sdk.rpc.call('consumables.list', {
        home_id: state.selectedHomeId === 'all' ? null : state.selectedHomeId,
      });
      if (disposed) return;
      state.consumables = Array.isArray(res?.items) ? res.items : [];
      state.consumablesLoaded = true;
      renderStageBodyOnly();
    } catch (err) {
      if (!disposed) sdk.ui.toast(`获取耗材信息失败：${err?.message || err}`, 'error');
    }
  }

  async function startQrLogin(forceNew = false) {
    stopQrPolling();
    try {
      const res = await sdk.rpc.call('auth.start_qr', { force_new: forceNew });
      if (disposed) return;
      if (res.status === 'confirmed' || res.refreshed) {
        sdk.ui.toast(res.message || '米家登录成功', 'success');
        state.qrSession = null;
        await loadOverview(true);
        return;
      }
      state.qrSession = res;
      render();
      if (res.session_id) startQrPolling(res.session_id);
    } catch (err) {
      if (!disposed) sdk.ui.toast(`获取二维码失败：${err?.message || err}`, 'error');
    }
  }

  function startQrPolling(sessionId) {
    stopQrPolling();
    qrPollTimer = setInterval(async () => {
      if (disposed) {
        stopQrPolling();
        return;
      }
      try {
        const st = await sdk.rpc.call('auth.qr_status', { session_id: sessionId });
        if (disposed) return;
        state.qrSession = st;
        if (st.status === 'confirmed' || st.logged_in) {
          stopQrPolling();
          state.qrSession = null;
          sdk.ui.toast('米家账号扫码登录成功', 'success');
          await loadOverview(true);
          return;
        }
        if (st.status === 'expired' || st.status === 'error' || st.status === 'cancelled') {
          stopQrPolling();
        }
        render();
      } catch {
        // retry next tick
      }
    }, 1500);
  }

  async function doLogout() {
    stopQrPolling();
    try {
      await sdk.rpc.call('auth.logout', {});
      if (disposed) return;
      state.auth = { logged_in: false, region: state.auth.region || 'cn', user_id_masked: '' };
      state.homes = [];
      state.devices = [];
      state.scenes = [];
      state.consumables = [];
      state.consumablesLoaded = false;
      state.quickStates = {};
      state.drawerDid = null;
      state.drawerData = null;
      state.qrSession = null;
      sdk.ui.toast('已退出米家账号', 'success');
      syncHostContext();
      render();
    } catch (err) {
      if (!disposed) sdk.ui.toast(`退出失败：${err?.message || err}`, 'error');
    }
  }

  async function openDrawer(did) {
    state.drawerDid = did;
    state.drawerLoading = true;
    state.drawerError = '';
    state.drawerData = null;
    renderDrawerOnly();
    try {
      const data = await sdk.rpc.call('devices.state', { did, include_spec: true });
      if (disposed || state.drawerDid !== did) return;
      state.drawerData = data;
      state.drawerLoading = false;
      if (data?.spec) {
        const prev = state.quickStates[did] || { did, online: Boolean(data.device?.online), metrics: [] };
        const pprop = data.spec.power_prop || prev.power_prop || null;
        state.quickStates[did] = {
          ...prev,
          power_prop: pprop,
          power_on: pprop && pprop.name in (data.values_map || {}) ? Boolean(data.values_map[pprop.name]) : prev.power_on,
          values_map: { ...(prev.values_map || {}), ...(data.values_map || {}) },
          properties: data.spec.properties || prev.properties || [],
          actions: data.spec.actions || prev.actions || [],
        };
      }
      renderStageBodyOnly();
      renderDrawerOnly();
    } catch (err) {
      if (disposed || state.drawerDid !== did) return;
      state.drawerLoading = false;
      state.drawerError = err?.message || String(err);
      renderDrawerOnly();
    }
  }

  function closeDrawer() {
    state.drawerDid = null;
    state.drawerData = null;
    state.drawerError = '';
    renderDrawerOnly();
  }

  async function setDeviceProp(did, propSpec, newValue) {
    state.busyDids.add(did);
    renderStageBodyOnly();
    renderDrawerOnly();
    try {
      const res = await sdk.rpc.call('devices.set_property', {
        did,
        prop_name: propSpec.name || undefined,
        siid: propSpec.siid,
        piid: propSpec.piid,
        value: newValue,
      });
      if (disposed) return;
      if (res && res.ok) {
        sdk.ui.toast(`${res.device?.name || '设备'} · ${res.label || res.property} 已更新`, 'success');
        const st = state.quickStates[did];
        if (st) {
          if (!st.values_map) st.values_map = {};
          if (propSpec.name) st.values_map[propSpec.name] = res.value;
          if (st.power_prop?.siid === propSpec.siid && st.power_prop?.piid === propSpec.piid) {
            st.power_on = Boolean(res.value);
          }
        }
        if (state.drawerDid === did && state.drawerData) {
          const item = (state.drawerData.values || []).find(
            (v) => v.siid === propSpec.siid && v.piid === propSpec.piid,
          );
          if (item) {
            item.value = res.value;
            item.display_value = res.value;
            item.ok = true;
          }
          if (state.drawerData.values_map && res.property) {
            state.drawerData.values_map[res.property] = res.value;
          }
        }
      } else {
        sdk.ui.toast(`控制失败：${res?.result?.message || '设备未响应'}`, 'error');
      }
    } catch (err) {
      if (!disposed) sdk.ui.toast(`控制失败：${err?.message || err}`, 'error');
    } finally {
      if (!disposed) {
        state.busyDids.delete(did);
        renderStageBodyOnly();
        renderDrawerOnly();
      }
    }
  }

  async function runDeviceAction(did, actionSpec, inValues) {
    state.busyDids.add(did);
    renderStageBodyOnly();
    renderDrawerOnly();
    try {
      const res = await sdk.rpc.call('devices.run_action', {
        did,
        action_name: actionSpec.name,
        siid: actionSpec.siid,
        aiid: actionSpec.aiid,
        in_values: inValues && inValues.length ? inValues : undefined,
      });
      if (disposed) return;
      if (res && res.ok) {
        sdk.ui.toast(`${res.device?.name || '设备'} 已执行「${actionSpec.label || actionSpec.name}」`, 'success');
        if (state.drawerDid === did) {
          setTimeout(() => {
            if (!disposed && state.drawerDid === did) void openDrawer(did);
          }, 700);
        }
      } else {
        sdk.ui.toast(`动作执行失败：${res?.message || '未知错误'}`, 'error');
      }
    } catch (err) {
      if (!disposed) sdk.ui.toast(`动作执行失败：${err?.message || err}`, 'error');
    } finally {
      if (!disposed) {
        state.busyDids.delete(did);
        renderStageBodyOnly();
        renderDrawerOnly();
      }
    }
  }

  async function runScene(scene) {
    state.busySceneIds.add(scene.scene_id);
    render();
    try {
      const res = await sdk.rpc.call('scenes.run', {
        scene_id: scene.scene_id,
        home_id: scene.home_id,
      });
      if (disposed) return;
      sdk.ui.toast(res?.message || `已执行场景「${scene.name}」`, 'success');
    } catch (err) {
      if (!disposed) sdk.ui.toast(`执行场景失败：${err?.message || err}`, 'error');
    } finally {
      if (!disposed) {
        state.busySceneIds.delete(scene.scene_id);
        render();
      }
    }
  }

  function getFilteredDevices() {
    const q = state.searchText.trim().toLowerCase();
    return state.devices
      .filter((d) => {
        if (state.selectedHomeId !== 'all' && String(d.home_id) !== state.selectedHomeId) return false;
        if (state.selectedRoom === '__fav__' && !state.favorites.has(d.did)) return false;
        if (state.selectedRoom !== 'all' && state.selectedRoom !== '__fav__' && d.room_name !== state.selectedRoom) {
          return false;
        }
        if (state.onlineOnly && !d.online) return false;
        if (q) {
          const hay = `${d.name} ${d.room_name} ${d.model} ${d.category_label} ${d.did}`.toLowerCase();
          if (!hay.includes(q)) return false;
        }
        return true;
      })
      .sort((a, b) => {
        const favDiff = Number(state.favorites.has(b.did)) - Number(state.favorites.has(a.did));
        if (favDiff !== 0) return favDiff;
        const onDiff = Number(Boolean(b.online)) - Number(Boolean(a.online));
        if (onDiff !== 0) return onDiff;
        const richOrder = (cat) => (cat === 'fan' || cat === 'air-conditioner' ? 0 : cat === 'speaker' ? 1 : cat === 'light' ? 2 : cat === 'feeder' ? 3 : 4);
        const ro = richOrder(a.category) - richOrder(b.category);
        if (ro !== 0) return ro;
        return String(a.name).localeCompare(String(b.name), 'zh-CN');
      });
  }

  // ── Dedicated Bento Card Renderers (Zero-Click Direct Controls!) ──────

  function renderCardHeader(dev, catStyle, extraRight, badgeExtraClass = '', subExtra = '') {
    const isFav = state.favorites.has(dev.did);
    return h(
      'div',
      { className: 'p-mijia-home-bento-head' },
      h(
        'div',
        { className: 'p-mijia-home-bento-id' },
        h('div', { className: `p-mijia-home-cat-badge ${catStyle.tone}` }, icon(catStyle.icon, 21, 'none', badgeExtraClass)),
        h(
          'div',
          { style: { minWidth: 0 } },
          h('div', { className: 'p-mijia-home-bento-title', title: dev.name }, dev.name),
          h(
            'div',
            { className: 'p-mijia-home-bento-sub' },
            h('span', { className: 'p-mijia-home-dot p-mijia-home-dot-online' }),
            h('span', {}, `${dev.room_name} · ${dev.category_label}${subExtra ? ` · ${subExtra}` : ''}`),
          ),
        ),
      ),
      h(
        'div',
        { className: 'p-mijia-home-bento-head-ops' },
        h(
          'button',
          {
            type: 'button',
            className: 'p-mijia-home-btn p-mijia-home-btn-icon p-mijia-home-btn-ghost',
            title: isFav ? '取消常用收藏' : '加入常用收藏',
            style: isFav ? { color: '#f59e0b' } : undefined,
            onClick: () => void toggleFavorite(dev.did),
          },
          icon('star', 14, isFav ? 'currentColor' : 'none'),
        ),
        h(
          'button',
          {
            type: 'button',
            className: 'p-mijia-home-btn p-mijia-home-btn-icon p-mijia-home-more-btn',
            title: '展开完整 MIoT 控制与属性',
            onClick: () => void openDrawer(dev.did),
          },
          icon('more', 15),
        ),
        extraRight,
      ),
    );
  }

  function renderFanBentoCard(dev, st) {
    const props = st?.properties || [];
    const vm = st?.values_map || {};
    const isBusy = state.busyDids.has(dev.did);
    const pwr = st?.power_prop || findProp(props, (p) => p.type === 'bool' && (p.name === 'on' || p.name.startsWith('on-')));
    const isOn = Boolean(pwr ? vm[pwr.name] ?? st?.power_on : st?.power_on);
    const fanLevel = findProp(props, (p) => p.name === 'fan-level' && Array.isArray(p.value_list));
    const modeProp = findProp(props, (p) => p.name === 'mode' && Array.isArray(p.value_list));
    const hSwing = findProp(props, (p) => p.name === 'horizontal-swing' && p.type === 'bool');
    const vSwing = findProp(props, (p) => p.name === 'vertical-swing' && p.type === 'bool');
    const lockProp = findProp(props, (p) => p.name === 'physical-controls-locked' && p.type === 'bool');
    const tempVal = vm.temperature;
    const humVal = vm['relative-humidity'];
    const curLevel = fanLevel ? vm[fanLevel.name] : 1;

    const spinClass = isOn ? (Number(curLevel) >= 3 ? 'p-mijia-home-fan-spinning-fast' : 'p-mijia-home-fan-spinning') : '';
    const catStyle = CATEGORY_STYLE[dev.category] || CATEGORY_STYLE.fan;

    const powerBtn = pwr
      ? h(
          'button',
          {
            type: 'button',
            className: `p-mijia-home-power-btn ${isOn ? 'p-mijia-home-power-btn-on' : ''}`,
            title: isOn ? '关闭设备' : '开启设备',
            disabled: isBusy,
            onClick: () => void setDeviceProp(dev.did, pwr, !isOn),
          },
          icon('power', 16),
        )
      : null;

    const card = h('div', {
      className: `p-mijia-home-bento ${isOn ? 'p-mijia-home-bento-sky-on' : 'p-mijia-home-bento-sky p-mijia-home-bento-standby'}`,
    });
    card.appendChild(renderCardHeader(dev, catStyle, powerBtn, spinClass, pwr ? (isOn ? '运行中' : '待机') : ''));

    const body = h('div', { className: 'p-mijia-home-bento-body' });

    // Speed segmented track
    if (fanLevel) {
      const track = h('div', { className: 'p-mijia-home-seg-track' });
      for (const opt of fanLevel.value_list) {
        const active = curLevel === opt.value;
        track.appendChild(
          h(
            'button',
            {
              type: 'button',
              className: `p-mijia-home-seg-btn ${active ? 'p-mijia-home-seg-btn-active' : ''}`,
              disabled: isBusy,
              onClick: () => void setDeviceProp(dev.did, fanLevel, opt.value),
            },
            opt.label || opt.description || String(opt.value),
          ),
        );
      }
      body.appendChild(h('div', { className: 'p-mijia-home-seg-row' }, h('span', { className: 'p-mijia-home-seg-label' }, '风速'), track));
    }

    // Mode segmented track
    if (modeProp) {
      const curMode = vm[modeProp.name];
      const track = h('div', { className: 'p-mijia-home-seg-track' });
      for (const opt of modeProp.value_list) {
        const active = curMode === opt.value;
        track.appendChild(
          h(
            'button',
            {
              type: 'button',
              className: `p-mijia-home-seg-btn ${active ? 'p-mijia-home-seg-btn-active' : ''}`,
              disabled: isBusy,
              onClick: () => void setDeviceProp(dev.did, modeProp, opt.value),
            },
            opt.label || opt.description || String(opt.value),
          ),
        );
      }
      body.appendChild(h('div', { className: 'p-mijia-home-seg-row' }, h('span', { className: 'p-mijia-home-seg-label' }, '模式'), track));
    }

    // Quick toggle pills + live sensor pill
    const strip = h('div', { className: 'p-mijia-home-toggle-strip' });
    for (const [prop, lbl] of [
      [hSwing, '左右摆风'],
      [vSwing, '上下摆风'],
      [lockProp, '童锁'],
    ]) {
      if (!prop) continue;
      const val = Boolean(vm[prop.name]);
      strip.appendChild(
        h(
          'button',
          {
            type: 'button',
            className: `p-mijia-home-toggle-pill ${val ? 'p-mijia-home-toggle-pill-on' : ''}`,
            disabled: isBusy,
            onClick: () => void setDeviceProp(dev.did, prop, !val),
          },
          h('span', { className: `p-mijia-home-dot ${val ? 'p-mijia-home-dot-online' : ''}` }),
          lbl,
        ),
      );
    }
    if (typeof tempVal === 'number') {
      strip.appendChild(
        h('span', { className: 'p-mijia-home-stat-chip', style: { marginLeft: 'auto' } }, icon('thermo', 12), h('span', { className: 'p-mijia-home-stat-v' }, `${tempVal}°C`), typeof humVal === 'number' ? h('span', { className: 'p-mijia-home-stat-k' }, `· ${humVal}%`) : null),
      );
    }
    if (strip.childNodes.length > 0) body.appendChild(strip);

    card.appendChild(body);
    return card;
  }

  function renderSpeakerBentoCard(dev, st) {
    const props = st?.properties || [];
    const actions = st?.actions || [];
    const vm = st?.values_map || {};
    const isBusy = state.busyDids.has(dev.did);
    const catStyle = CATEGORY_STYLE.speaker;

    const volProp = findProp(props, (p) => p.name === 'volume' && Array.isArray(p.range));
    const spkMute = findProp(props, (p) => p.service_name === 'speaker' && p.name.startsWith('mute'));
    const micMute = findProp(props, (p) => p.service_name === 'microphone' && p.name.startsWith('mute'));

    const curVol = volProp && typeof vm[volProp.name] === 'number' ? vm[volProp.name] : 20;
    const isSpkMuted = spkMute ? Boolean(vm[spkMute.name]) : false;
    const isMicMuted = micMute ? Boolean(vm[micMute.name]) : false;

    const muteBtn = spkMute
      ? h(
          'button',
          {
            type: 'button',
            className: `p-mijia-home-toggle-pill ${isSpkMuted ? 'p-mijia-home-toggle-pill-violet' : ''}`,
            title: isSpkMuted ? '取消扬声器静音' : '开启扬声器静音',
            disabled: isBusy,
            onClick: () => void setDeviceProp(dev.did, spkMute, !isSpkMuted),
          },
          icon(isSpkMuted ? 'volOff' : 'vol', 14),
          isSpkMuted ? '已静音' : '声音',
        )
      : null;

    const card = h('div', { className: 'p-mijia-home-bento p-mijia-home-bento-violet' });
    card.appendChild(renderCardHeader(dev, catStyle, muteBtn));

    const body = h('div', { className: 'p-mijia-home-bento-body' });

    // Bubble-Card Full-Width Volume Fill Bar
    if (volProp) {
      const [min, max, stepRaw] = volProp.range;
      const pct = Math.max(0, Math.min(100, ((curVol - min) / Math.max(1, max - min)) * 100));
      const fillEl = h('div', {
        className: `p-mijia-home-bubble-fill ${isSpkMuted ? 'p-mijia-home-bubble-fill-muted' : ''}`,
        style: { width: `${pct}%` },
      });
      const valText = h('span', {}, isSpkMuted ? `${curVol}% · 静音` : `${curVol}%`);
      const rangeInput = h('input', {
        type: 'range',
        className: 'p-mijia-home-bubble-range',
        min: String(min),
        max: String(max),
        step: String(stepRaw || 1),
        value: String(curVol),
        disabled: isBusy,
        onInput: (e) => {
          const v = parseInt(e.target.value, 10);
          valText.textContent = `${v}%`;
          fillEl.style.width = `${((v - min) / Math.max(1, max - min)) * 100}%`;
        },
        onChange: (e) => {
          void setDeviceProp(dev.did, volProp, parseInt(e.target.value, 10));
        },
      });
      body.appendChild(
        h(
          'div',
          { className: 'p-mijia-home-bubble-slider', title: '拖动调节小爱音箱音量' },
          fillEl,
          h('div', { className: 'p-mijia-home-bubble-overlay' }, h('span', { style: { display: 'inline-flex', alignItems: 'center', gap: '6px' } }, icon(isSpkMuted ? 'volOff' : 'vol', 14), '音量'), valText),
          rangeInput,
        ),
      );
    }

    // Media Transport Dock + Distinct XiaoAi Voice Controls
    const prevAct = findAction(actions, 'previous');
    const playAct = findAction(actions, 'play');
    const pauseAct = findAction(actions, 'pause');
    const nextAct = findAction(actions, 'next');
    const stopAct = findAction(actions, 'stop');
    const wakeAct = findAction(actions, 'wake-up');

    if (prevAct || playAct || pauseAct || nextAct || wakeAct || micMute) {
      const dock = h('div', { className: 'p-mijia-home-media-bar' });
      const addMediaBtn = (act, iconName, title, extraCls = '', label = '') => {
        if (!act) return;
        dock.appendChild(
          h(
            'button',
            {
              type: 'button',
              className: `p-mijia-home-media-btn ${extraCls}`,
              title,
              disabled: isBusy,
              onClick: () => void runDeviceAction(dev.did, act, []),
            },
            icon(iconName, 14),
            label ? h('span', {}, label) : null,
          ),
        );
      };
      addMediaBtn(prevAct, 'prev', '上一首');
      addMediaBtn(playAct, 'play', '播放', 'p-mijia-home-media-btn-play');
      addMediaBtn(pauseAct, 'pause', '暂停');
      addMediaBtn(nextAct, 'next', '下一首');
      addMediaBtn(stopAct, 'stop', '停止播放');
      if (wakeAct || micMute) {
        dock.appendChild(h('span', { className: 'p-mijia-home-media-sep' }));
      }
      addMediaBtn(wakeAct, 'spark', '唤醒小爱同学', 'p-mijia-home-media-btn-pill', '唤醒');
      if (micMute) {
        dock.appendChild(
          h(
            'button',
            {
              type: 'button',
              className: `p-mijia-home-media-btn p-mijia-home-media-btn-pill ${isMicMuted ? 'p-mijia-home-media-btn-play' : ''}`,
              title: isMicMuted ? '取消麦克风静音' : '开启麦克风静音',
              disabled: isBusy,
              onClick: () => void setDeviceProp(dev.did, micMute, !isMicMuted),
            },
            icon(isMicMuted ? 'micOff' : 'mic', 13),
            h('span', {}, isMicMuted ? '已禁麦' : '麦开'),
          ),
        );
      }
      body.appendChild(dock);
    }

    // Inline XiaoAi TTS / Directive input
    const ttsAct = findAction(actions, 'play-text');
    const dirAct = findAction(actions, 'execute-text-directive');
    if (ttsAct || dirAct) {
      const inp = h('input', {
        className: 'p-mijia-home-input',
        style: { flex: '1' },
        value: state.speakerText[dev.did] || '',
        placeholder: '输入让小爱播报的话，或执行小爱指令…',
        onInput: (e) => {
          state.speakerText[dev.did] = e.target.value;
        },
      });
      const triggerTts = () => {
        const text = (state.speakerText[dev.did] || '').trim();
        if (!text) {
          sdk.ui.toast('请先输入播报或指令内容', 'warning');
          return;
        }
        if (ttsAct) {
          void runDeviceAction(dev.did, ttsAct, [text]);
        } else if (dirAct) {
          void runDeviceAction(dev.did, dirAct, [text, false]);
        }
        state.speakerText[dev.did] = '';
        inp.value = '';
      };
      inp.addEventListener('keydown', (e) => {
        if (e.key === 'Enter') triggerTts();
      });
      const voiceRow = h('div', { className: 'p-mijia-home-voice-bar' }, inp);
      if (ttsAct) {
        voiceRow.appendChild(
          h(
            'button',
            {
              type: 'button',
              className: 'p-mijia-home-btn p-mijia-home-btn-sm p-mijia-home-btn-primary',
              disabled: isBusy,
              onClick: triggerTts,
            },
            icon('send', 12),
            '播报',
          ),
        );
      }
      if (dirAct) {
        voiceRow.appendChild(
          h(
            'button',
            {
              type: 'button',
              className: 'p-mijia-home-btn p-mijia-home-btn-sm',
              title: '让小爱作为智能指令执行',
              disabled: isBusy,
              onClick: () => {
                const text = (state.speakerText[dev.did] || '').trim();
                if (!text) {
                  sdk.ui.toast('请先输入小爱指令', 'warning');
                  return;
                }
                void runDeviceAction(dev.did, dirAct, [text, false]);
                state.speakerText[dev.did] = '';
                inp.value = '';
              },
            },
            '指令',
          ),
        );
      }
      body.appendChild(voiceRow);
    }

    card.appendChild(body);
    return card;
  }

  function renderFeederBentoCard(dev, st) {
    const props = st?.properties || [];
    const actions = st?.actions || [];
    const vm = st?.values_map || {};
    const isBusy = state.busyDids.has(dev.did);
    const catStyle = CATEGORY_STYLE.feeder;

    const faultVal = vm.fault;
    const desiccantVal = vm['desiccant-left-time'];
    const nightProp = findProp(props, (p) => p.type === 'bool' && (p.name === 'on' || p.service_name === 'night-mode' || p.service_name === 'indicator-light'));
    const lockProp = findProp(props, (p) => p.name === 'physical-controls-locked' && p.type === 'bool');
    const feedAct = findAction(actions, 'pet-food-out');

    const statusBadge =
      faultVal === 0 || faultVal === undefined
        ? h('span', { className: 'p-mijia-home-pill p-mijia-home-pill-ok' }, '运行正常')
        : h('span', { className: 'p-mijia-home-pill p-mijia-home-pill-danger' }, `故障 ${faultVal}`);

    const card = h('div', { className: 'p-mijia-home-bento p-mijia-home-bento-orange' });
    card.appendChild(renderCardHeader(dev, catStyle, statusBadge));

    const body = h('div', { className: 'p-mijia-home-bento-body' });

    // Compact Feeder Health Telemetry (balances visual density with adjacent Bento cards)
    if (faultVal !== undefined || typeof desiccantVal === 'number') {
      const low = typeof desiccantVal === 'number' && desiccantVal <= 7;
      const healthGrid = h('div', { className: 'p-mijia-home-net-grid' });
      healthGrid.appendChild(
        h(
          'div',
          { className: 'p-mijia-home-net-cell' },
          h('span', { className: 'p-mijia-home-stat-k' }, '出粮机构'),
          h(
            'span',
            { className: `p-mijia-home-net-val ${faultVal === 0 || faultVal === undefined ? 'p-mijia-home-net-val-ok' : ''}` },
            h('span', { className: `p-mijia-home-dot ${faultVal === 0 || faultVal === undefined ? 'p-mijia-home-dot-online' : ''}` }),
            faultVal === 0 || faultVal === undefined ? '无故障 · 就绪' : `故障码 ${faultVal}`,
          ),
        ),
      );
      if (typeof desiccantVal === 'number') {
        healthGrid.appendChild(
          h(
            'div',
            { className: `p-mijia-home-net-cell ${low ? 'p-mijia-home-net-cell-warn' : ''}` },
            h('span', { className: 'p-mijia-home-stat-k' }, '干燥剂余量'),
            h('span', { className: `p-mijia-home-net-val ${low ? 'p-mijia-home-net-val-warn' : ''}` }, low ? `剩 ${desiccantVal} 天 · 需更换` : `剩 ${desiccantVal} 天`),
          ),
        );
      }
      body.appendChild(healthGrid);
    }

    // Portion stepper + 2-step safe Feed button
    if (feedAct) {
      const portion = state.feederPortions[dev.did] || 1;
      const isConfirming = state.feederConfirmDid === dev.did;
      const box = h(
        'div',
        { className: 'p-mijia-home-feed-box' },
        h(
          'div',
          { className: 'p-mijia-home-stepper' },
          h(
            'button',
            {
              type: 'button',
              className: 'p-mijia-home-step-btn',
              disabled: isBusy || portion <= 1,
              onClick: () => {
                state.feederPortions[dev.did] = Math.max(1, portion - 1);
                state.feederConfirmDid = null;
                renderStageBodyOnly();
              },
            },
            '−',
          ),
          h('span', { className: 'p-mijia-home-step-val' }, `${portion} 份`),
          h(
            'button',
            {
              type: 'button',
              className: 'p-mijia-home-step-btn',
              disabled: isBusy || portion >= 10,
              onClick: () => {
                state.feederPortions[dev.did] = Math.min(10, portion + 1);
                state.feederConfirmDid = null;
                renderStageBodyOnly();
              },
            },
            '+',
          ),
        ),
        h(
          'button',
          {
            type: 'button',
            className: `p-mijia-home-btn ${isConfirming ? 'p-mijia-home-btn-warn' : 'p-mijia-home-btn-primary'}`,
            disabled: isBusy,
            onClick: () => {
              if (!isConfirming) {
                state.feederConfirmDid = dev.did;
                if (feedConfirmTimer) clearTimeout(feedConfirmTimer);
                feedConfirmTimer = setTimeout(() => {
                  if (!disposed && state.feederConfirmDid === dev.did) {
                    state.feederConfirmDid = null;
                    renderStageBodyOnly();
                  }
                }, 4500);
                renderStageBodyOnly();
                return;
              }
              state.feederConfirmDid = null;
              if (feedConfirmTimer) clearTimeout(feedConfirmTimer);
              void runDeviceAction(dev.did, feedAct, [portion]);
            },
          },
          icon('zap', 13),
          isConfirming ? `确认出 ${portion} 份` : '立即出粮',
        ),
      );
      body.appendChild(box);
    }

    // Quick toggle pills
    const strip = h('div', { className: 'p-mijia-home-toggle-strip' });
    if (nightProp) {
      const nv = Boolean(vm[nightProp.name]);
      strip.appendChild(
        h(
          'button',
          {
            type: 'button',
            className: `p-mijia-home-toggle-pill ${nv ? 'p-mijia-home-toggle-pill-on' : ''}`,
            disabled: isBusy,
            onClick: () => void setDeviceProp(dev.did, nightProp, !nv),
          },
          h('span', { className: `p-mijia-home-dot ${nv ? 'p-mijia-home-dot-online' : ''}` }),
          friendlyPropLabel(nightProp),
        ),
      );
    }
    if (lockProp) {
      const lv = Boolean(vm[lockProp.name]);
      strip.appendChild(
        h(
          'button',
          {
            type: 'button',
            className: `p-mijia-home-toggle-pill ${lv ? 'p-mijia-home-toggle-pill-on' : ''}`,
            disabled: isBusy,
            onClick: () => void setDeviceProp(dev.did, lockProp, !lv),
          },
          h('span', { className: `p-mijia-home-dot ${lv ? 'p-mijia-home-dot-online' : ''}` }),
          '童锁',
        ),
      );
    }
    if (strip.childNodes.length > 0) body.appendChild(strip);

    card.appendChild(body);
    return card;
  }

  function renderLightBentoCard(dev, st) {
    const props = st?.properties || [];
    const vm = st?.values_map || {};
    const isBusy = state.busyDids.has(dev.did);
    const pwr = st?.power_prop || findProp(props, (p) => p.type === 'bool' && (p.name === 'on' || p.name.startsWith('on-')));
    const isOn = Boolean(pwr ? vm[pwr.name] ?? st?.power_on : st?.power_on);
    const bright = findProp(props, (p) => p.name === 'brightness' && Array.isArray(p.range));
    const ct = findProp(props, (p) => p.name === 'color-temperature' && Array.isArray(p.range));

    const pwrBtn = pwr
      ? h(
          'button',
          {
            type: 'button',
            className: `p-mijia-home-power-btn ${isOn ? 'p-mijia-home-power-btn-amber-on' : ''}`,
            disabled: isBusy,
            onClick: () => void setDeviceProp(dev.did, pwr, !isOn),
          },
          icon('power', 16),
        )
      : null;

    const card = h('div', {
      className: `p-mijia-home-bento ${isOn ? 'p-mijia-home-bento-amber-on' : ''}`,
    });
    card.appendChild(renderCardHeader(dev, CATEGORY_STYLE.light, pwrBtn));

    const body = h('div', { className: 'p-mijia-home-bento-body' });
    if (bright) {
      const [min, max, stepRaw] = bright.range;
      const cur = typeof vm[bright.name] === 'number' ? vm[bright.name] : min;
      const pct = Math.max(0, Math.min(100, ((cur - min) / Math.max(1, max - min)) * 100));
      const fill = h('div', { className: 'p-mijia-home-bubble-fill p-mijia-home-bubble-fill-amber', style: { width: `${pct}%` } });
      const txt = h('span', {}, `${cur}%`);
      body.appendChild(
        h(
          'div',
          { className: 'p-mijia-home-bubble-slider' },
          fill,
          h('div', { className: 'p-mijia-home-bubble-overlay' }, h('span', { style: { display: 'inline-flex', alignItems: 'center', gap: '6px' } }, icon('sun', 14), '亮度'), txt),
          h('input', {
            type: 'range',
            className: 'p-mijia-home-bubble-range',
            min: String(min),
            max: String(max),
            step: String(stepRaw || 1),
            value: String(cur),
            disabled: isBusy,
            onInput: (e) => {
              const v = parseInt(e.target.value, 10);
              txt.textContent = `${v}%`;
              fill.style.width = `${((v - min) / Math.max(1, max - min)) * 100}%`;
            },
            onChange: (e) => void setDeviceProp(dev.did, bright, parseInt(e.target.value, 10)),
          }),
        ),
      );
    }
    if (ct) {
      const [min, max, stepRaw] = ct.range;
      const cur = typeof vm[ct.name] === 'number' ? vm[ct.name] : min;
      const pct = Math.max(0, Math.min(100, ((cur - min) / Math.max(1, max - min)) * 100));
      const fill = h('div', { className: 'p-mijia-home-bubble-fill', style: { width: `${pct}%` } });
      const txt = h('span', {}, `${cur}K`);
      body.appendChild(
        h(
          'div',
          { className: 'p-mijia-home-bubble-slider' },
          fill,
          h('div', { className: 'p-mijia-home-bubble-overlay' }, h('span', {}, '色温'), txt),
          h('input', {
            type: 'range',
            className: 'p-mijia-home-bubble-range',
            min: String(min),
            max: String(max),
            step: String(stepRaw || 100),
            value: String(cur),
            disabled: isBusy,
            onInput: (e) => {
              const v = parseInt(e.target.value, 10);
              txt.textContent = `${v}K`;
              fill.style.width = `${((v - min) / Math.max(1, max - min)) * 100}%`;
            },
            onChange: (e) => void setDeviceProp(dev.did, ct, parseInt(e.target.value, 10)),
          }),
        ),
      );
    }
    card.appendChild(body);
    return card;
  }

  function renderGenericOnlineBentoCard(dev, st) {
    const isBusy = state.busyDids.has(dev.did);
    const catStyle = CATEGORY_STYLE[dev.category] || CATEGORY_STYLE.other;
    const pwr = st?.power_prop || null;
    const isOn = Boolean(pwr && st?.power_on);

    const rightEl = pwr
      ? h(
          'button',
          {
            type: 'button',
            className: `p-mijia-home-power-btn ${isOn ? 'p-mijia-home-power-btn-on' : ''}`,
            disabled: isBusy,
            onClick: () => void setDeviceProp(dev.did, pwr, !isOn),
          },
          icon('power', 15),
        )
      : h('span', { className: 'p-mijia-home-pill p-mijia-home-pill-ok' }, '在线');

    const card = h('div', {
      className: `p-mijia-home-bento ${dev.category === 'router' ? 'p-mijia-home-bento-emerald' : ''}`,
    });
    card.appendChild(renderCardHeader(dev, catStyle, rightEl));

    const body = h('div', { className: 'p-mijia-home-bento-body' });
    if (dev.category === 'router' && !(st && Array.isArray(st.metrics) && st.metrics.length > 0)) {
      const homeDevs = state.devices.filter((d) => String(d.home_id) === String(dev.home_id));
      const homeOnline = homeDevs.filter((d) => d.online).length;
      const sampleIp = homeDevs.find((d) => d.localip && d.localip.includes('.'))?.localip || '';
      const subnet = sampleIp ? `${sampleIp.split('.').slice(0, 3).join('.')}.x` : (dev.model || '—');
      const netGrid = h(
        'div',
        { className: 'p-mijia-home-net-grid' },
        h('div', { className: 'p-mijia-home-net-cell' }, h('span', { className: 'p-mijia-home-stat-k' }, '网关状态'), h('span', { className: 'p-mijia-home-net-val p-mijia-home-net-val-ok' }, h('span', { className: 'p-mijia-home-dot p-mijia-home-dot-online' }), '主路由正常')),
        h('div', { className: 'p-mijia-home-net-cell' }, h('span', { className: 'p-mijia-home-stat-k' }, '家庭设备'), h('span', { className: 'p-mijia-home-net-val' }, `${homeOnline} / ${homeDevs.length} 在线`)),
        h('div', { className: 'p-mijia-home-net-cell' }, h('span', { className: 'p-mijia-home-stat-k' }, sampleIp ? '局域网网段' : '设备型号'), h('span', { className: 'p-mijia-home-net-val p-mijia-home-mono' }, subnet)),
        h('div', { className: 'p-mijia-home-net-cell' }, h('span', { className: 'p-mijia-home-stat-k' }, 'MAC 地址'), h('span', { className: 'p-mijia-home-net-val p-mijia-home-mono' }, dev.mac || '—')),
      );
      body.appendChild(netGrid);
    } else {
      const row = h('div', { className: 'p-mijia-home-info-row' });
      if (st && Array.isArray(st.metrics) && st.metrics.length > 0) {
        for (const m of st.metrics.slice(0, 3)) {
          row.appendChild(
            h('span', { className: 'p-mijia-home-stat-chip' }, h('span', { className: 'p-mijia-home-stat-k' }, m.label), h('span', { className: 'p-mijia-home-stat-v' }, formatValueDisplay(m.display_value, m.unit))),
          );
        }
      } else {
        row.appendChild(h('span', { className: 'p-mijia-home-stat-chip' }, h('span', { className: 'p-mijia-home-stat-k' }, '位置'), h('span', { className: 'p-mijia-home-stat-v' }, dev.room_name)));
      }
      body.appendChild(row);
    }

    body.appendChild(
      h(
        'div',
        { className: 'p-mijia-home-toggle-strip' },
        h(
          'button',
          {
            type: 'button',
            className: 'p-mijia-home-btn p-mijia-home-btn-sm',
            onClick: () => void openDrawer(dev.did),
          },
          '查看详情与控制',
        ),
        h(
          'button',
          {
            type: 'button',
            className: 'p-mijia-home-btn p-mijia-home-btn-sm p-mijia-home-btn-ghost',
            onClick: () => {
              sdk.chat.insertContext(`[米家设备] ${dev.name} (${dev.room_name}, ${dev.category_label}, model=${dev.model}, mac=${dev.mac || '-'}, did=${dev.did})`);
              sdk.ui.toast('已引用设备到对话', 'success');
            },
          },
          icon('chat', 12),
          '引用',
        ),
      ),
    );
    card.appendChild(body);
    return card;
  }

  function renderOnlineBentoCard(dev) {
    const st = state.quickStates[dev.did];
    if (dev.category === 'fan' || dev.category === 'air-conditioner') {
      return renderFanBentoCard(dev, st);
    }
    if (dev.category === 'speaker') {
      return renderSpeakerBentoCard(dev, st);
    }
    if (dev.category === 'feeder') {
      return renderFeederBentoCard(dev, st);
    }
    if (dev.category === 'light') {
      return renderLightBentoCard(dev, st);
    }
    return renderGenericOnlineBentoCard(dev, st);
  }

  function renderOfflineCard(dev) {
    const catStyle = CATEGORY_STYLE[dev.category] || CATEGORY_STYLE.other;
    return h(
      'div',
      {
        className: 'p-mijia-home-offline-card',
        onClick: () => void openDrawer(dev.did),
      },
      h(
        'div',
        { className: 'p-mijia-home-offline-left' },
        h('div', { className: `p-mijia-home-cat-badge p-mijia-home-cat-badge-sm ${catStyle.tone}` }, icon(catStyle.icon, 15)),
        h(
          'div',
          { style: { minWidth: 0 } },
          h('div', { className: 'p-mijia-home-bento-title', style: { fontSize: '12.5px' }, title: dev.name }, dev.name),
          h('div', { className: 'p-mijia-home-bento-sub' }, `${dev.room_name} · ${dev.category_label}`),
        ),
      ),
      h('span', { className: 'p-mijia-home-pill' }, '离线'),
    );
  }

  // ── Slide-Over Glass Inspector Drawer (Full MIoT-Spec Fallback) ───────

  function renderDrawerProp(dev, prop, valByKey, isBusy) {
    const cur = valByKey.get(`${prop.siid}:${prop.piid}`);
    const curVal = cur && cur.ok ? cur.value : null;
    const labelText = friendlyPropLabel(prop);
    const card = h('div', { className: 'p-mijia-home-prop-card' });

    if (prop.type === 'bool') {
      const isOn = Boolean(curVal);
      card.appendChild(
        h(
          'div',
          { className: 'p-mijia-home-prop-top' },
          h('span', { className: 'p-mijia-home-prop-label', title: prop.name }, labelText),
          h(
            'button',
            {
              type: 'button',
              className: `p-mijia-home-switch ${isOn ? 'p-mijia-home-switch-on' : ''}`,
              disabled: isBusy || !dev.online,
              onClick: () => void setDeviceProp(dev.did, prop, !isOn),
            },
            h('span', { className: 'p-mijia-home-switch-thumb' }),
          ),
        ),
      );
    } else if (Array.isArray(prop.value_list) && prop.value_list.length > 0) {
      card.appendChild(h('div', { className: 'p-mijia-home-prop-label' }, labelText));
      const grid = h('div', { className: 'p-mijia-home-enum-grid' });
      for (const opt of prop.value_list) {
        grid.appendChild(
          h(
            'button',
            {
              type: 'button',
              className: `p-mijia-home-chip ${curVal === opt.value ? 'p-mijia-home-chip-active' : ''}`,
              disabled: isBusy || !dev.online,
              onClick: () => void setDeviceProp(dev.did, prop, opt.value),
            },
            opt.label || opt.description || String(opt.value),
          ),
        );
      }
      card.appendChild(grid);
    } else if (Array.isArray(prop.range) && prop.range.length >= 2) {
      const [min, max, stepRaw] = prop.range;
      const readout = h('span', { className: 'p-mijia-home-val-badge' }, formatValueDisplay(curVal ?? min, prop.unit));
      card.appendChild(h('div', { className: 'p-mijia-home-prop-top' }, h('span', { className: 'p-mijia-home-prop-label' }, labelText), readout));
      card.appendChild(
        h('input', {
          type: 'range',
          className: 'p-mijia-home-slider',
          min: String(min),
          max: String(max),
          step: String(stepRaw || (prop.type === 'float' ? 0.5 : 1)),
          value: String(curVal ?? min),
          disabled: isBusy || !dev.online,
          onInput: (e) => {
            readout.textContent = formatValueDisplay(e.target.value, prop.unit);
          },
          onChange: (e) => {
            const num = prop.type === 'float' ? parseFloat(e.target.value) : parseInt(e.target.value, 10);
            void setDeviceProp(dev.did, prop, num);
          },
        }),
      );
      card.appendChild(h('div', { className: 'p-mijia-home-slider-scale' }, h('span', {}, formatValueDisplay(min, prop.unit)), h('span', {}, formatValueDisplay(max, prop.unit))));
    } else {
      card.appendChild(h('div', { className: 'p-mijia-home-prop-label' }, labelText));
      const inp = h('input', { className: 'p-mijia-home-input', style: { flex: '1' }, value: curVal != null ? String(curVal) : '', placeholder: `输入${labelText}` });
      card.appendChild(
        h(
          'div',
          { className: 'p-mijia-home-voice-bar' },
          inp,
          h('button', { type: 'button', className: 'p-mijia-home-btn p-mijia-home-btn-sm p-mijia-home-btn-primary', disabled: isBusy || !dev.online, onClick: () => void setDeviceProp(dev.did, prop, inp.value) }, '应用'),
        ),
      );
    }
    return card;
  }

  function renderDrawerOnly() {
    if (!drawerHost) return;
    drawerHost.textContent = '';
    if (!state.drawerDid) return;

    const dev = state.devices.find((d) => d.did === state.drawerDid);
    if (!dev) return;

    const catStyle = CATEGORY_STYLE[dev.category] || CATEGORY_STYLE.other;
    const drawer = h('aside', { className: 'p-mijia-home-drawer', onClick: (e) => e.stopPropagation() });

    drawer.appendChild(
      h(
        'div',
        { className: 'p-mijia-home-drawer-head' },
        h(
          'div',
          { className: 'p-mijia-home-bento-id' },
          h('div', { className: `p-mijia-home-cat-badge ${catStyle.tone}` }, icon(catStyle.icon, 20)),
          h(
            'div',
            { style: { minWidth: 0 } },
            h('div', { className: 'p-mijia-home-bento-title' }, dev.name),
            h('div', { className: 'p-mijia-home-bento-sub' }, h('span', { className: `p-mijia-home-dot ${dev.online ? 'p-mijia-home-dot-online' : ''}` }), `${dev.online ? '在线' : '离线'} · ${dev.room_name} · ${dev.category_label}`),
          ),
        ),
        h(
          'div',
          { className: 'p-mijia-home-bento-head-ops' },
          h('button', { type: 'button', className: 'p-mijia-home-btn p-mijia-home-btn-icon p-mijia-home-btn-ghost', title: '刷新', onClick: () => void openDrawer(dev.did) }, icon('refresh', 14)),
          h('button', { type: 'button', className: 'p-mijia-home-btn p-mijia-home-btn-icon p-mijia-home-btn-ghost', title: '关闭', onClick: closeDrawer }, icon('close', 16)),
        ),
      ),
    );

    if (dev.sensitive) {
      drawer.appendChild(h('div', { className: 'p-mijia-home-warn-box' }, icon('shield', 15), '安防/门锁类敏感设备，请核对后再操作。'));
    }

    if (state.drawerLoading) {
      drawer.appendChild(h('div', { className: 'p-mijia-home-skeleton', style: { height: '84px' } }));
      drawer.appendChild(h('div', { className: 'p-mijia-home-skeleton', style: { height: '120px' } }));
    } else if (state.drawerError) {
      drawer.appendChild(h('div', { className: 'p-mijia-home-empty' }, `读取失败：${state.drawerError}`));
    } else if (state.drawerData?.spec) {
      const data = state.drawerData;
      const valByKey = new Map();
      for (const v of data.values || []) valByKey.set(`${v.siid}:${v.piid}`, v);
      const isBusy = state.busyDids.has(dev.did);

      const okReadonly = (data.spec.properties || []).filter((p) => {
        if (!String(p.rw || '').includes('r') || String(p.rw || '').includes('w')) return false;
        const cur = valByKey.get(`${p.siid}:${p.piid}`);
        return cur && cur.ok;
      });
      if (okReadonly.length > 0) {
        const sec = h('div', {});
        sec.appendChild(h('div', { className: 'p-mijia-home-section-head' }, `实时监测 (${okReadonly.length})`));
        const grid = h('div', { className: 'p-mijia-home-telemetry-grid' });
        for (const p of okReadonly) {
          const cur = valByKey.get(`${p.siid}:${p.piid}`);
          grid.appendChild(h('div', { className: 'p-mijia-home-telemetry-tile' }, h('div', { className: 'p-mijia-home-prop-key' }, friendlyPropLabel(p)), h('div', { className: 'p-mijia-home-telemetry-val' }, formatValueDisplay(cur.display_value, p.unit))));
        }
        sec.appendChild(grid);
        drawer.appendChild(sec);
      }

      const activeWritable = [];
      const unsupportedWritable = [];
      for (const p of data.spec.properties || []) {
        if (!String(p.rw || '').includes('w')) continue;
        const cur = valByKey.get(`${p.siid}:${p.piid}`);
        if (dev.online && String(p.rw || '').includes('r') && cur && !cur.ok) unsupportedWritable.push(p);
        else activeWritable.push(p);
      }

      const groups = new Map();
      for (const p of activeWritable) {
        const gk = p.service_name || 'default';
        if (!groups.has(gk)) groups.set(gk, { title: serviceLabel(p.service_name, p.service_desc), items: [] });
        groups.get(gk).items.push(p);
      }
      for (const grp of groups.values()) {
        const sec = h('div', {});
        sec.appendChild(h('div', { className: 'p-mijia-home-section-head' }, grp.title));
        for (const p of grp.items) sec.appendChild(renderDrawerProp(dev, p, valByKey, isBusy));
        drawer.appendChild(sec);
      }

      const actions = data.spec.actions || [];
      if (actions.length > 0) {
        const quickActs = actions.filter((a) => !Array.isArray(a.in_params) || a.in_params.length === 0);
        const paramActs = actions.filter((a) => Array.isArray(a.in_params) && a.in_params.length > 0);
        const sec = h('div', {});
        sec.appendChild(h('div', { className: 'p-mijia-home-section-head' }, '设备动作'));
        if (quickActs.length > 0) {
          const grid = h('div', { className: 'p-mijia-home-action-grid' });
          for (const act of quickActs) {
            grid.appendChild(
              h('button', { type: 'button', className: 'p-mijia-home-action-tile', disabled: isBusy || !dev.online, onClick: () => void runDeviceAction(dev.did, act, []) }, icon(actionIconName(act.name), 15), h('span', {}, act.label || act.name)),
            );
          }
          sec.appendChild(grid);
        }
        for (const act of paramActs) {
          const card = h('div', { className: 'p-mijia-home-prop-card' });
          card.appendChild(h('div', { className: 'p-mijia-home-prop-label' }, act.label || act.name));
          const getters = [];
          for (const param of act.in_params) {
            if (param.type === 'bool') {
              const cb = h('input', { type: 'checkbox' });
              getters.push(() => Boolean(cb.checked));
              card.appendChild(h('label', { style: { display: 'inline-flex', alignItems: 'center', gap: '6px', fontSize: '11.5px', color: 'var(--astmora-muted-fg)' } }, cb, param.label || param.name));
            } else {
              const inp = h('input', { className: 'p-mijia-home-input', type: param.type === 'int' || param.type === 'uint' || param.type === 'float' ? 'number' : 'text', placeholder: `输入${param.label || param.name}…` });
              getters.push(() => (param.type === 'int' || param.type === 'uint' ? parseInt(inp.value, 10) : param.type === 'float' ? parseFloat(inp.value) : inp.value));
              card.appendChild(inp);
            }
          }
          card.appendChild(
            h('button', { type: 'button', className: 'p-mijia-home-btn p-mijia-home-btn-sm p-mijia-home-btn-primary', disabled: isBusy || !dev.online, onClick: () => void runDeviceAction(dev.did, act, getters.map((fn) => fn())) }, icon('send', 12), `执行${act.label || act.name}`),
          );
          sec.appendChild(card);
        }
        drawer.appendChild(sec);
      }

      if (unsupportedWritable.length > 0) {
        const det = h('details', { className: 'p-mijia-home-details' });
        det.appendChild(h('summary', { className: 'p-mijia-home-details-summary' }, `扩展控制 · 当前固件未上报 (${unsupportedWritable.length})`));
        const inner = h('div', { className: 'p-mijia-home-details-body' });
        for (const p of unsupportedWritable) inner.appendChild(renderDrawerProp(dev, p, valByKey, isBusy));
        det.appendChild(inner);
        drawer.appendChild(det);
      }

      drawer.appendChild(
        h('div', { className: 'p-mijia-home-info-row' }, h('span', { className: 'p-mijia-home-pill' }, dev.model), dev.localip ? h('span', { className: 'p-mijia-home-pill' }, dev.localip) : null),
      );
      drawer.appendChild(
        h(
          'button',
          {
            type: 'button',
            className: 'p-mijia-home-btn',
            onClick: () => {
              const lines = (data.values || []).filter((v) => v.ok).map((v) => `- ${v.label || v.name}: ${formatValueDisplay(v.display_value, v.unit)}`);
              sdk.chat.insertContext(`[米家设备状态] ${dev.name} (${dev.room_name}, did=${dev.did}, ${dev.online ? '在线' : '离线'})\n${lines.join('\n') || '（无可读属性）'}`);
              sdk.ui.toast('已插入当前设备状态到对话', 'success');
              closeDrawer();
            },
          },
          icon('chat', 13),
          '将此设备状态插入对话',
        ),
      );
    }

    drawerHost.appendChild(h('div', { className: 'p-mijia-home-drawer-backdrop', onClick: closeDrawer }, drawer));
  }

  // ── Left Ambient Rail & Main Stage Body ───────────────────────────────

  function renderLeftRail() {
    const rail = h('aside', { className: 'p-mijia-home-rail' });
    const onlineCount = state.devices.filter((d) => d.online).length;
    const amb = extractAmbient();
    const clk = clockSnapshot();

    const mainCard = h('div', { className: 'p-mijia-home-rail-card' });

    // Clock & Account status
    clockTimeNode = h('div', { className: 'p-mijia-home-clock-time' }, clk.time);
    clockDateNode = h('span', {}, clk.date);
    mainCard.appendChild(
      h(
        'div',
        { className: 'p-mijia-home-clock-block' },
        clockTimeNode,
        h(
          'div',
          { className: 'p-mijia-home-clock-date' },
          clockDateNode,
          h('span', { className: 'p-mijia-home-pill p-mijia-home-pill-ok' }, h('span', { className: 'p-mijia-home-dot p-mijia-home-dot-online' }), `${(state.auth.region || 'cn').toUpperCase()}`),
        ),
      ),
    );

    // Ambient Climate Hero
    mainCard.appendChild(
      h(
        'div',
        { className: 'p-mijia-home-climate-hero' },
        h(
          'div',
          { className: 'p-mijia-home-climate-row' },
          h('div', { className: 'p-mijia-home-climate-stat' }, h('span', { className: 'p-mijia-home-climate-label' }, icon('thermo', 12), '室内温度'), h('div', { className: 'p-mijia-home-climate-num' }, amb.tempText)),
          h('div', { className: 'p-mijia-home-climate-stat' }, h('span', { className: 'p-mijia-home-climate-label' }, icon('droplet', 12), '相对湿度'), h('div', { className: 'p-mijia-home-climate-num' }, amb.humText)),
        ),
        h(
          'div',
          { className: 'p-mijia-home-climate-foot' },
          h('span', {}, comfortSummary(amb.tempNum, amb.humNum)),
          h('span', { style: { fontWeight: '600', color: 'var(--astmora-fg)' } }, `${onlineCount}/${state.devices.length} 在线`),
        ),
      ),
    );

    // Quick Manual Scenes Launchpad
    const homeScenes = state.scenes.filter(
      (s) => state.selectedHomeId === 'all' || String(s.home_id) === state.selectedHomeId,
    );
    if (homeScenes.length > 0) {
      mainCard.appendChild(h('div', { className: 'p-mijia-home-rail-label' }, '快捷场景', h('span', {}, `${homeScenes.length}`)));
      const single = homeScenes.length === 1;
      const scGrid = h('div', { className: `p-mijia-home-scene-stack ${single ? 'p-mijia-home-scene-stack-single' : ''}` });
      for (const sc of homeScenes.slice(0, 6)) {
        const busy = state.busySceneIds.has(sc.scene_id);
        scGrid.appendChild(
          h(
            'button',
            {
              type: 'button',
              className: 'p-mijia-home-scene-tile',
              disabled: busy,
              onClick: () => void runScene(sc),
            },
            h('span', { className: 'p-mijia-home-scene-icon' }, icon('zap', 15)),
            h('span', { style: { overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap', flex: '1', textAlign: 'left' } }, busy ? '执行中…' : sc.name),
            single ? h('span', { className: 'p-mijia-home-scene-cue' }, '一键执行 ▸') : null,
          ),
        );
      }
      mainCard.appendChild(scGrid);
    }

    // Smart Home Consumable / Maintenance Alert (only rendered when genuinely triggered)
    const alerts = [];
    for (const d of state.devices) {
      if (!d.online) continue;
      const vm = state.quickStates[d.did]?.values_map || {};
      if (typeof vm['desiccant-left-time'] === 'number' && vm['desiccant-left-time'] <= 7) {
        alerts.push({ did: d.did, title: d.name, detail: `干燥剂剩 ${vm['desiccant-left-time']} 天 · 建议更换` });
      }
      if (typeof vm['filter-life-level'] === 'number' && vm['filter-life-level'] <= 15) {
        alerts.push({ did: d.did, title: d.name, detail: `滤芯余量 ${vm['filter-life-level']}%` });
      }
    }
    if (alerts.length > 0) {
      const al = alerts[0];
      mainCard.appendChild(
        h(
          'button',
          {
            type: 'button',
            className: 'p-mijia-home-rail-alert',
            title: '点击查看设备耗材详情',
            onClick: () => void openDrawer(al.did),
          },
          icon('shield', 14),
          h(
            'span',
            { style: { display: 'flex', flexDirection: 'column', alignItems: 'flex-start', minWidth: 0, flex: '1' } },
            h('span', { className: 'p-mijia-home-rail-alert-title' }, al.title),
            h('span', { className: 'p-mijia-home-rail-alert-sub' }, al.detail),
          ),
        ),
      );
    }

    // AI Smart Home Control Entry + Utilities
    mainCard.appendChild(
      h(
        'button',
        {
          type: 'button',
          className: 'p-mijia-home-btn p-mijia-home-btn-primary',
          style: { width: '100%', height: '36px' },
          onClick: () => {
            const summary = state.devices
              .slice(0, 30)
              .map((d) => `- [${d.online ? '在线' : '离线'}] ${d.room_name} · ${d.name} (${d.category_label})`)
              .join('\n');
            sdk.chat.send(
              `请结合当前全屋米家状态（${onlineCount}/${state.devices.length} 台在线${amb.tempNum !== null ? `，室温 ${amb.tempText}` : ''}${amb.humNum !== null ? `，湿度 ${amb.humText}` : ''}）帮我巡检或执行控制：\n\n${summary}`,
            );
            sdk.ui.toast('已发送全屋态势给智能体', 'success');
          },
        },
        icon('spark', 14),
        '让智能体控全屋',
      ),
    );

    mainCard.appendChild(
      h(
        'div',
        { className: 'p-mijia-home-rail-tools' },
        h('button', { type: 'button', className: 'p-mijia-home-btn p-mijia-home-btn-sm', disabled: state.loading || state.loadingStates, onClick: () => void loadOverview(true) }, icon('refresh', 13), state.loadingStates ? '同步中' : '同步'),
        h('button', { type: 'button', className: 'p-mijia-home-btn p-mijia-home-btn-sm', onClick: () => sdk.ui.openPanel('mijia-quick') }, icon('panel', 13), '侧边栏'),
        h('button', { type: 'button', className: 'p-mijia-home-btn p-mijia-home-btn-icon p-mijia-home-btn-danger', style: { height: '28px', width: '28px' }, title: `退出米家账号 (${state.auth.user_id_masked || ''})`, onClick: () => void doLogout() }, icon('logout', 13)),
      ),
    );

    rail.appendChild(mainCard);
    return rail;
  }

  function renderStageBodyOnly() {
    if (!stageBodySlot || !state.auth.logged_in) return;
    stageBodySlot.textContent = '';

    if (state.activeTab === 'scenes') {
      const q = state.searchText.trim().toLowerCase();
      const scenes = state.scenes.filter((s) => (!q || s.name.toLowerCase().includes(q)) && (state.selectedHomeId === 'all' || String(s.home_id) === state.selectedHomeId));
      if (!scenes.length) {
        stageBodySlot.appendChild(h('div', { className: 'p-mijia-home-empty' }, icon('zap', 22), '暂无手动场景，可在手机米家 App 添加。'));
        return;
      }
      const grid = h('div', { className: 'p-mijia-home-bento-grid' });
      for (const sc of scenes) {
        const busy = state.busySceneIds.has(sc.scene_id);
        grid.appendChild(
          h(
            'div',
            { className: 'p-mijia-home-bento', style: { flexDirection: 'row', alignItems: 'center' } },
            h('div', { className: 'p-mijia-home-bento-id' }, h('div', { className: 'p-mijia-home-cat-badge p-mijia-home-tone-amber' }, icon('zap', 20)), h('div', {}, h('div', { className: 'p-mijia-home-bento-title' }, sc.name), h('div', { className: 'p-mijia-home-bento-sub' }, '米家手动场景'))),
            h('button', { type: 'button', className: 'p-mijia-home-btn p-mijia-home-btn-primary', disabled: busy, onClick: () => void runScene(sc) }, busy ? '执行中…' : '立即执行'),
          ),
        );
      }
      stageBodySlot.appendChild(grid);
      return;
    }

    if (state.activeTab === 'consumables') {
      if (!state.consumablesLoaded) {
        stageBodySlot.appendChild(h('div', { className: 'p-mijia-home-empty' }, '正在读取设备耗材余量…'));
        return;
      }
      if (!state.consumables.length) {
        stageBodySlot.appendChild(h('div', { className: 'p-mijia-home-empty' }, icon('filter', 22), '当前家庭暂无上报滤芯/耗材余量的设备。'));
        return;
      }
      const grid = h('div', { className: 'p-mijia-home-bento-grid' });
      for (const item of state.consumables) {
        const pct = typeof item.percent === 'number' ? Math.max(0, Math.min(100, item.percent)) : null;
        const fillClass = pct !== null && pct <= 15 ? 'p-mijia-home-progress-fill p-mijia-home-progress-crit' : pct !== null && pct <= 30 ? 'p-mijia-home-progress-fill p-mijia-home-progress-low' : 'p-mijia-home-progress-fill';
        const card = h('div', { className: 'p-mijia-home-bento' });
        card.appendChild(h('div', { className: 'p-mijia-home-prop-top' }, h('div', { className: 'p-mijia-home-bento-title' }, item.device_name), h('span', { className: pct !== null && pct <= 15 ? 'p-mijia-home-pill p-mijia-home-pill-danger' : 'p-mijia-home-pill p-mijia-home-pill-ok' }, pct !== null ? `${Math.round(pct)}%` : String(item.value ?? '—'))));
        card.appendChild(h('div', { className: 'p-mijia-home-bento-sub' }, `${item.description} · ${item.home_name}`));
        if (pct !== null) {
          const track = h('div', { className: 'p-mijia-home-progress-track' });
          track.appendChild(h('div', { className: fillClass, style: { width: `${pct}%` } }));
          card.appendChild(track);
        }
        grid.appendChild(card);
      }
      stageBodySlot.appendChild(grid);
      return;
    }

    // Devices Tab: Room filter bar + Online Bento Grid + Offline compact strip
    const homeDevices = state.selectedHomeId === 'all' ? state.devices : state.devices.filter((d) => String(d.home_id) === state.selectedHomeId);
    const roomCounts = new Map();
    for (const d of homeDevices) roomCounts.set(d.room_name, (roomCounts.get(d.room_name) || 0) + 1);

    const roomBar = h('div', { className: 'p-mijia-home-room-bar' });
    roomBar.appendChild(
      h('button', { type: 'button', className: `p-mijia-home-chip ${state.selectedRoom === 'all' ? 'p-mijia-home-chip-active' : ''}`, onClick: () => { state.selectedRoom = 'all'; renderStageBodyOnly(); } }, `全部 (${homeDevices.length})`),
    );
    if (state.favorites.size > 0) {
      const favCount = homeDevices.filter((d) => state.favorites.has(d.did)).length;
      roomBar.appendChild(
        h('button', { type: 'button', className: `p-mijia-home-chip ${state.selectedRoom === '__fav__' ? 'p-mijia-home-chip-active' : ''}`, onClick: () => { state.selectedRoom = '__fav__'; renderStageBodyOnly(); } }, icon('star', 11, 'currentColor'), `常用 (${favCount})`),
      );
    }
    for (const [rn, cnt] of roomCounts.entries()) {
      roomBar.appendChild(
        h('button', { type: 'button', className: `p-mijia-home-chip ${state.selectedRoom === rn ? 'p-mijia-home-chip-active' : ''}`, onClick: () => { state.selectedRoom = rn; renderStageBodyOnly(); } }, `${rn} (${cnt})`),
      );
    }
    stageBodySlot.appendChild(roomBar);

    const filtered = getFilteredDevices();
    const onlineDevs = filtered.filter((d) => d.online);
    const offlineDevs = filtered.filter((d) => !d.online);

    if (state.loading && state.devices.length === 0) {
      const sk = h('div', { className: 'p-mijia-home-bento-grid' });
      for (let i = 0; i < 4; i += 1) sk.appendChild(h('div', { className: 'p-mijia-home-skeleton' }));
      stageBodySlot.appendChild(sk);
      return;
    }

    if (filtered.length === 0) {
      stageBodySlot.appendChild(h('div', { className: 'p-mijia-home-empty' }, icon('search', 22), '没有匹配的设备，试试切换房间或清空搜索词。'));
      return;
    }

    if (onlineDevs.length > 0) {
      const grid = h('div', { className: 'p-mijia-home-bento-grid' });
      for (const dev of onlineDevs) grid.appendChild(renderOnlineBentoCard(dev));
      stageBodySlot.appendChild(grid);
    }

    if (offlineDevs.length > 0) {
      const offSec = h('div', { style: { marginTop: '4px' } });
      offSec.appendChild(
        h(
          'div',
          { className: 'p-mijia-home-group-bar' },
          h('div', { className: 'p-mijia-home-group-title' }, h('span', { className: 'p-mijia-home-dot' }), `离线设备 (${offlineDevs.length})`),
          h('button', { type: 'button', className: 'p-mijia-home-btn p-mijia-home-btn-sm p-mijia-home-btn-ghost', onClick: () => { state.offlineCollapsed = !state.offlineCollapsed; renderStageBodyOnly(); } }, state.offlineCollapsed ? '展开' : '收起'),
        ),
      );
      if (!state.offlineCollapsed) {
        const offGrid = h('div', { className: 'p-mijia-home-offline-grid' });
        for (const dev of offlineDevs) offGrid.appendChild(renderOfflineCard(dev));
        offSec.appendChild(offGrid);
      }
      stageBodySlot.appendChild(offSec);
    }
  }

  function renderAuthView() {
    const qr = state.qrSession;
    const card = h('div', { className: 'p-mijia-home-auth-card' });
    card.appendChild(h('div', { className: 'p-mijia-home-cat-badge p-mijia-home-tone-emerald', style: { width: '54px', height: '54px', borderRadius: '16px' } }, icon('home', 26)));
    card.appendChild(h('div', { className: 'p-mijia-home-bento-title', style: { fontSize: '20px' } }, '连接你的米家智能家居'));
    card.appendChild(h('div', { className: 'p-mijia-home-bento-sub' }, `使用手机「米家 App」扫码授权登录（${(state.auth.region || 'cn').toUpperCase()} 区），会话仅保存在主控主机。`));
    card.appendChild(
      h(
        'div',
        { className: 'p-mijia-home-auth-steps' },
        h('div', { className: 'p-mijia-home-auth-step' }, h('span', { className: 'p-mijia-home-auth-step-num' }, '1'), '打开手机米家 App'),
        h('div', { className: 'p-mijia-home-auth-step' }, h('span', { className: 'p-mijia-home-auth-step-num' }, '2'), '右上角扫一扫'),
        h('div', { className: 'p-mijia-home-auth-step' }, h('span', { className: 'p-mijia-home-auth-step-num' }, '3'), '确认登录自动同步'),
      ),
    );
    if (qr && (qr.qr_data_url || qr.qr_url)) {
      card.appendChild(h('div', { className: 'p-mijia-home-qr-frame' }, h('img', { className: 'p-mijia-home-qr-img', src: qr.qr_data_url || qr.qr_url, alt: '米家登录二维码' })));
      card.appendChild(
        h('div', { className: qr.status === 'pending' ? 'p-mijia-home-pill p-mijia-home-pill-ok' : 'p-mijia-home-pill p-mijia-home-pill-danger' }, qr.status === 'pending' ? `${qr.message || '等待扫码确认'} · 剩余 ${qr.expires_in_secs || 0}s` : qr.message || qr.status),
      );
      if (qr.login_url) card.appendChild(h('div', { className: 'p-mijia-home-qr-url' }, qr.login_url));
      card.appendChild(
        h(
          'div',
          { className: 'p-mijia-home-filters' },
          h('button', { type: 'button', className: 'p-mijia-home-btn p-mijia-home-btn-primary', onClick: () => void startQrLogin(true) }, icon('refresh', 13), '重新生成'),
          h('button', { type: 'button', className: 'p-mijia-home-btn', onClick: async () => { stopQrPolling(); await sdk.rpc.call('auth.cancel_qr', {}).catch(() => {}); state.qrSession = null; render(); } }, '取消'),
        ),
      );
    } else {
      card.appendChild(
        h('button', { type: 'button', className: 'p-mijia-home-btn p-mijia-home-btn-primary', style: { height: '38px', padding: '0 22px', fontSize: '13.5px' }, onClick: () => void startQrLogin(false) }, icon('power', 15), '生成米家登录二维码'),
      );
    }
    return card;
  }

  function render() {
    root.textContent = '';

    if (state.loading && !state.auth.logged_in && !state.qrSession) {
      root.appendChild(h('div', { className: 'p-mijia-home-empty', style: { maxWidth: '520px', margin: '60px auto' } }, '正在连接米家全屋中控…'));
      return;
    }

    if (!state.auth.logged_in) {
      root.appendChild(renderAuthView());
      return;
    }

    const shell = h('div', { className: 'p-mijia-home-shell' });
    shell.appendChild(renderLeftRail());

    const stage = h('main', { className: 'p-mijia-home-stage' });
    const tabBar = h(
      'div',
      { className: 'p-mijia-home-tab-bar' },
      h('button', { type: 'button', className: `p-mijia-home-tab ${state.activeTab === 'devices' ? 'p-mijia-home-tab-active' : ''}`, onClick: () => { state.activeTab = 'devices'; render(); } }, icon('home', 13), '全屋中控', h('span', { className: 'p-mijia-home-tab-count' }, String(state.devices.length))),
      h('button', { type: 'button', className: `p-mijia-home-tab ${state.activeTab === 'scenes' ? 'p-mijia-home-tab-active' : ''}`, onClick: () => { state.activeTab = 'scenes'; render(); } }, icon('zap', 13), '场景', h('span', { className: 'p-mijia-home-tab-count' }, String(state.scenes.length))),
      h('button', { type: 'button', className: `p-mijia-home-tab ${state.activeTab === 'consumables' ? 'p-mijia-home-tab-active' : ''}`, onClick: () => { state.activeTab = 'consumables'; render(); if (!state.consumablesLoaded) void loadConsumables(); } }, icon('filter', 13), '耗材'),
    );

    const filters = h('div', { className: 'p-mijia-home-filters' });
    if (state.homes.length > 1) {
      const homeSel = h('select', { className: 'p-mijia-home-select', onChange: (e) => { state.selectedHomeId = e.target.value; state.selectedRoom = 'all'; state.consumablesLoaded = false; render(); if (state.activeTab === 'consumables') void loadConsumables(); } });
      homeSel.appendChild(h('option', { value: 'all', selected: state.selectedHomeId === 'all' }, '全部家庭'));
      for (const hm of state.homes) homeSel.appendChild(h('option', { value: String(hm.id), selected: state.selectedHomeId === String(hm.id) }, hm.name));
      filters.appendChild(homeSel);
    }
    if (state.activeTab !== 'consumables') {
      searchInputEl.placeholder = state.activeTab === 'devices' ? '搜索设备 / 房间…' : '搜索场景…';
      if (searchInputEl.value !== state.searchText) searchInputEl.value = state.searchText;
      filters.appendChild(h('div', { className: 'p-mijia-home-search-wrap' }, h('span', { className: 'p-mijia-home-search-icon' }, icon('search', 13)), searchInputEl));
    }
    if (state.activeTab === 'devices') {
      filters.appendChild(
        h('button', { type: 'button', className: `p-mijia-home-chip ${state.onlineOnly ? 'p-mijia-home-chip-active' : ''}`, onClick: () => { state.onlineOnly = !state.onlineOnly; render(); } }, h('span', { className: `p-mijia-home-dot ${state.onlineOnly ? 'p-mijia-home-dot-online' : ''}` }), '仅看在线'),
      );
    }

    stage.appendChild(h('div', { className: 'p-mijia-home-topbar' }, tabBar, filters));

    stageBodySlot = h('div', { style: { display: 'flex', flexDirection: 'column', gap: '14px' } });
    stage.appendChild(stageBodySlot);
    shell.appendChild(stage);

    drawerHost = h('div', {});
    root.appendChild(shell);
    root.appendChild(drawerHost);

    renderStageBodyOnly();
    renderDrawerOnly();
  }

  // Live minute clock ticker
  clockTimer = setInterval(() => {
    if (disposed || !clockTimeNode) return;
    const snap = clockSnapshot();
    if (clockTimeNode.textContent !== snap.time) clockTimeNode.textContent = snap.time;
    if (clockDateNode && clockDateNode.textContent !== snap.date) clockDateNode.textContent = snap.date;
  }, 15_000);

  const unsubEvents = sdk.events.on((ev) => {
    if (disposed) return;
    if (ev.event_type === 'plugin.data_changed') {
      const kind = ev.payload?.kind;
      if (kind === 'auth_changed' || kind === 'auth_logout') {
        void loadOverview(true);
      } else if (ev.payload?.key === FAVORITES_KEY) {
        void loadFavorites().then(() => renderStageBodyOnly());
      } else if (ev.payload?.did) {
        void hydrateOnlineBentoStates([String(ev.payload.did)], true);
        if (state.drawerDid === String(ev.payload.did)) void openDrawer(state.drawerDid);
      }
    }
  });

  const onKeyDown = (e) => {
    if (e.key === 'Escape' && state.drawerDid) {
      closeDrawer();
    }
  };
  document.addEventListener('keydown', onKeyDown);

  void Promise.all([loadFavorites(), loadOverview(false)]);

  return () => {
    disposed = true;
    stopQrPolling();
    if (clockTimer) clearInterval(clockTimer);
    if (feedConfirmTimer) clearTimeout(feedConfirmTimer);
    document.removeEventListener('keydown', onKeyDown);
    unsubEvents();
  };
}
