/**
 * 米家智能家居 · 右侧工作台零 iframe 快捷面板（ui/panel.mjs）
 */

const FAVORITES_KEY = 'favorites';
const SVG_NS = 'http://www.w3.org/2000/svg';

const P_ICONS = {
  home: ['M3 10.5 12 3l9 7.5', 'M5 9.5V20h14V9.5', 'M9.5 20v-6h5v6'],
  power: ['M12 2v10', 'M18.4 6.6a9 9 0 1 1-12.8 0'],
  refresh: ['M21 12a9 9 0 1 1-2.64-6.36', 'M21 3v6h-6'],
  expand: ['M15 3h6v6', 'M9 21H3v-6', 'M21 3l-7 7', 'M3 21l7-7'],
  search: ['M11 19a8 8 0 1 0 0-16 8 8 0 0 0 0 16Z', 'm21 21-4.35-4.35'],
  zap: ['M13 2 3 14h9l-1 8 10-12h-9l1-8Z'],
  thermo: ['M14 14.76V3.5a2 2 0 0 0-4 0v11.26a4 4 0 1 0 4 0Z'],
  droplet: ['M12 2.69l5.66 5.66a8 8 0 1 1-11.31 0z'],
  chat: ['M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z'],
  light: ['M9 18h6', 'M10 22h4', 'M12 2a7 7 0 0 0-4 12.7c.6.5 1 1.2 1 2v.3h6v-.3c0-.8.4-1.5 1-2A7 7 0 0 0 12 2Z'],
  fan: ['M12 12a2 2 0 1 0 0 .01', 'M12 10C12 6 15.5 3 17 5s-1 5-5 5', 'M14 12c4 0 7 3.5 5 5s-5-1-5-5', 'M12 14c0 4-3.5 7-5 5s1-5 5-5', 'M10 12c-4 0-7-3.5-5-5s5 1 5 5'],
  speaker: ['M6 3h12a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2Z', 'M12 14a3 3 0 1 0 0-.01', 'M12 7h.01'],
  outlet: ['M12 22v-5', 'M9 8V2', 'M15 8V2', 'M18 8v5a4 4 0 0 1-4 4h-4a4 4 0 0 1-4-4V8Z'],
  router: ['M3 15h18a2 2 0 0 1 2 2v2a2 2 0 0 1-2 2H3a2 2 0 0 1-2-2v-2a2 2 0 0 1 2-2Z', 'M7 15v-5', 'M17 15v-5'],
  feeder: ['M4 4h16l-2 10H6L4 4Z', 'M3 18h18'],
  camera: ['M23 7l-7 5 7 5V7Z', 'M3 5h11a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H3a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2Z'],
  lock: ['M5 11h14a2 2 0 0 1 2 2v7a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-7a2 2 0 0 1 2-2Z', 'M7 11V7a5 5 0 0 1 10 0v4'],
};

function pIcon(name, size = 14) {
  const svg = document.createElementNS(SVG_NS, 'svg');
  svg.setAttribute('width', String(size));
  svg.setAttribute('height', String(size));
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.setAttribute('fill', 'none');
  svg.setAttribute('stroke', 'currentColor');
  svg.setAttribute('stroke-width', '2');
  svg.setAttribute('stroke-linecap', 'round');
  svg.setAttribute('stroke-linejoin', 'round');
  for (const d of P_ICONS[name] || P_ICONS.home) {
    const p = document.createElementNS(SVG_NS, 'path');
    p.setAttribute('d', d);
    svg.appendChild(p);
  }
  return svg;
}

function catIconName(cat) {
  if (cat === 'light') return 'light';
  if (cat === 'fan' || cat === 'air-conditioner') return 'fan';
  if (cat === 'speaker') return 'speaker';
  if (cat === 'outlet' || cat === 'switch') return 'outlet';
  if (cat === 'router' || cat === 'gateway') return 'router';
  if (cat === 'feeder') return 'feeder';
  if (cat === 'camera') return 'camera';
  if (cat === 'lock') return 'lock';
  return 'home';
}

function h(tag, attrs, ...children) {
  const el = document.createElement(tag);
  if (attrs) {
    for (const [k, v] of Object.entries(attrs)) {
      if (v === undefined || v === null || v === false) continue;
      if (k === 'className') el.className = v;
      else if (k === 'textContent') el.textContent = String(v);
      else if (k.startsWith('on') && typeof v === 'function') {
        el.addEventListener(k.slice(2).toLowerCase(), v);
      } else if (k === 'disabled') {
        el.disabled = Boolean(v);
      } else {
        el.setAttribute(k, String(v));
      }
    }
  }
  for (const child of children) {
    if (child === undefined || child === null || child === false) continue;
    if (typeof child === 'string' || typeof child === 'number') {
      el.appendChild(document.createTextNode(String(child)));
    } else {
      el.appendChild(child);
    }
  }
  return el;
}

function fmtUnit(u) {
  if (!u || u === 'none') return '';
  if (u === 'percentage') return '%';
  if (u === 'celsius') return '°C';
  if (u === 'kelvin') return 'K';
  if (u === 'watt') return 'W';
  return u;
}

export function mount(container, sdk) {
  let disposed = false;
  let pollTimer = null;

  const state = {
    loading: true,
    auth: { logged_in: false, region: 'cn' },
    qrSession: null,
    devices: [],
    scenes: [],
    quickStates: {},
    favorites: new Set(),
    search: '',
    busyDid: null,
    busySceneId: null,
  };

  const root = h('div', { className: 'p-mijia-home-panel-root' });
  container.appendChild(root);

  let isComposing = false;
  let bodySlot = null;
  const searchInput = h('input', {
    className: 'p-mijia-home-panel-input',
    placeholder: '搜索设备或房间…',
  });
  searchInput.addEventListener('compositionstart', () => {
    isComposing = true;
  });
  searchInput.addEventListener('compositionend', (e) => {
    isComposing = false;
    state.search = e.target.value;
    renderDeviceBody();
  });
  searchInput.addEventListener('input', (e) => {
    state.search = e.target.value;
    if (!isComposing) renderDeviceBody();
  });

  function stopPoll() {
    if (pollTimer) {
      clearInterval(pollTimer);
      pollTimer = null;
    }
  }

  function readAmbient() {
    let temp = null;
    let hum = null;
    for (const st of Object.values(state.quickStates)) {
      for (const m of st?.metrics || []) {
        if (temp === null && m.name === 'temperature' && m.value != null) temp = `${m.value}${fmtUnit(m.unit || 'celsius')}`;
        if (hum === null && m.name === 'relative-humidity' && m.value != null) hum = `${m.value}${fmtUnit(m.unit || 'percentage')}`;
      }
    }
    return { temp, hum };
  }

  async function loadAll(forceRefresh = false) {
    state.loading = true;
    render();
    try {
      const [ov, favEntry] = await Promise.all([
        sdk.rpc.call('overview', { force_refresh: forceRefresh }),
        sdk.storage.get(FAVORITES_KEY).catch(() => null),
      ]);
      if (disposed) return;
      state.auth = ov.auth || { logged_in: false, region: 'cn' };
      state.devices = Array.isArray(ov.devices) ? ov.devices : [];
      state.scenes = Array.isArray(ov.scenes) ? ov.scenes : [];
      state.favorites = new Set(Array.isArray(favEntry?.value) ? favEntry.value.map(String) : []);
      state.loading = false;
      render();

      if (state.auth.logged_in && state.devices.length > 0) {
        const prioritized = [...state.devices]
          .filter((d) => d.online)
          .sort((a, b) => Number(state.favorites.has(b.did)) - Number(state.favorites.has(a.did)))
          .slice(0, 12)
          .map((d) => d.did);
        if (prioritized.length > 0) {
          const qs = await sdk.rpc.call('devices.quick_states', { dids: prioritized, limit: 12 }).catch(() => null);
          if (!disposed && qs?.states) {
            state.quickStates = qs.states;
            render();
          }
        }
      }
    } catch (err) {
      if (!disposed) {
        state.loading = false;
        sdk.ui.toast(`米家面板加载失败：${err?.message || err}`, 'error');
        render();
      }
    }
  }

  async function startQr() {
    stopPoll();
    try {
      const res = await sdk.rpc.call('auth.start_qr', { force_new: false });
      if (disposed) return;
      if (res.status === 'confirmed' || res.refreshed) {
        await loadAll(true);
        return;
      }
      state.qrSession = res;
      render();
      if (res.session_id) {
        pollTimer = setInterval(async () => {
          if (disposed) {
            stopPoll();
            return;
          }
          const st = await sdk.rpc.call('auth.qr_status', { session_id: res.session_id }).catch(() => null);
          if (disposed || !st) return;
          state.qrSession = st;
          if (st.status === 'confirmed' || st.logged_in) {
            stopPoll();
            state.qrSession = null;
            sdk.ui.toast('米家扫码登录成功', 'success');
            await loadAll(true);
          } else if (st.status === 'expired' || st.status === 'error') {
            stopPoll();
            render();
          }
        }, 1800);
      }
    } catch (err) {
      if (!disposed) sdk.ui.toast(`生成二维码失败：${err?.message || err}`, 'error');
    }
  }

  async function toggleDevicePower(dev, qs) {
    if (!qs?.power_prop) return;
    state.busyDid = dev.did;
    renderDeviceBody();
    try {
      const nextVal = !qs.power_on;
      const res = await sdk.rpc.call('devices.set_property', {
        did: dev.did,
        prop_name: qs.power_prop.name,
        siid: qs.power_prop.siid,
        piid: qs.power_prop.piid,
        value: nextVal,
      });
      if (!disposed && res?.ok) {
        qs.power_on = nextVal;
        sdk.ui.toast(`${dev.name} 已${nextVal ? '开启' : '关闭'}`, 'success');
      } else if (!disposed) {
        sdk.ui.toast(`操作失败：${res?.result?.message || '未响应'}`, 'error');
      }
    } catch (err) {
      if (!disposed) sdk.ui.toast(`操作失败：${err?.message || err}`, 'error');
    } finally {
      if (!disposed) {
        state.busyDid = null;
        renderDeviceBody();
      }
    }
  }

  async function triggerScene(sc) {
    state.busySceneId = sc.scene_id;
    render();
    try {
      const res = await sdk.rpc.call('scenes.run', { scene_id: sc.scene_id, home_id: sc.home_id });
      if (!disposed) sdk.ui.toast(res?.message || `已执行「${sc.name}」`, 'success');
    } catch (err) {
      if (!disposed) sdk.ui.toast(`场景执行失败：${err?.message || err}`, 'error');
    } finally {
      if (!disposed) {
        state.busySceneId = null;
        render();
      }
    }
  }

  function render() {
    root.textContent = '';

    const onlineCount = state.devices.filter((d) => d.online).length;
    const head = h(
      'div',
      { className: 'p-mijia-home-panel-head' },
      h(
        'div',
        { className: 'p-mijia-home-panel-brand' },
        h('div', { className: 'p-mijia-home-panel-logo' }, pIcon('home', 15)),
        h(
          'div',
          {},
          h('h3', { className: 'p-mijia-home-panel-title' }, '米家家居'),
          h(
            'div',
            { className: 'p-mijia-home-panel-sub' },
            state.auth.logged_in ? `${onlineCount}/${state.devices.length} 台在线` : '未连接账号',
          ),
        ),
      ),
      h(
        'div',
        { className: 'p-mijia-home-panel-row' },
        h(
          'button',
          {
            type: 'button',
            className: 'p-mijia-home-panel-btn',
            title: '刷新数据',
            onClick: () => void loadAll(true),
          },
          pIcon('refresh', 13),
        ),
        h(
          'button',
          {
            type: 'button',
            className: 'p-mijia-home-panel-btn',
            title: '打开全屏控制台',
            onClick: () => sdk.commands.execute('open-mijia-home'),
          },
          pIcon('expand', 13),
          '全屏',
        ),
      ),
    );
    root.appendChild(head);

    if (state.loading) {
      root.appendChild(h('div', { className: 'p-mijia-home-panel-empty' }, '正在加载米家设备…'));
      return;
    }

    if (!state.auth.logged_in) {
      const card = h('div', { className: 'p-mijia-home-panel-card' });
      card.appendChild(h('div', { className: 'p-mijia-home-panel-item-name' }, '绑定你的米家账号'));
      card.appendChild(
        h('div', { className: 'p-mijia-home-panel-item-sub' }, '点击生成二维码后，用手机「米家 App」扫码确认。'),
      );
      if (state.qrSession && (state.qrSession.qr_data_url || state.qrSession.qr_url)) {
        card.appendChild(
          h('img', {
            className: 'p-mijia-home-panel-qr',
            src: state.qrSession.qr_data_url || state.qrSession.qr_url,
            alt: '米家登录二维码',
          }),
        );
        card.appendChild(
          h('div', { className: 'p-mijia-home-panel-item-sub' }, state.qrSession.message || '等待扫码确认…'),
        );
      }
      card.appendChild(
        h(
          'div',
          { className: 'p-mijia-home-panel-row' },
          h(
            'button',
            {
              type: 'button',
              className: 'p-mijia-home-panel-btn p-mijia-home-panel-btn-primary',
              onClick: () => void startQr(),
            },
            state.qrSession ? '刷新二维码' : '扫码登录',
          ),
          h(
            'button',
            {
              type: 'button',
              className: 'p-mijia-home-panel-btn',
              onClick: () => sdk.commands.execute('open-mijia-home'),
            },
            '打开主控制台',
          ),
        ),
      );
      root.appendChild(card);
      return;
    }

    const amb = readAmbient();
    if (amb.temp || amb.hum) {
      const envRow = h('div', { className: 'p-mijia-home-panel-env' });
      if (amb.temp) {
        envRow.appendChild(h('span', { className: 'p-mijia-home-panel-kpi' }, pIcon('thermo', 12), '室温', h('span', { className: 'p-mijia-home-panel-kpi-v' }, amb.temp)));
      }
      if (amb.hum) {
        envRow.appendChild(h('span', { className: 'p-mijia-home-panel-kpi' }, pIcon('droplet', 12), '湿度', h('span', { className: 'p-mijia-home-panel-kpi-v' }, amb.hum)));
      }
      root.appendChild(envRow);
    }

    if (searchInput.value !== state.search) {
      searchInput.value = state.search;
    }
    root.appendChild(
      h(
        'div',
        { className: 'p-mijia-home-panel-search-wrap' },
        h('span', { className: 'p-mijia-home-panel-search-icon' }, pIcon('search', 13)),
        searchInput,
      ),
    );

    if (state.scenes.length > 0) {
      root.appendChild(h('div', { className: 'p-mijia-home-panel-section' }, '快捷场景'));
      const scWrap = h('div', { className: 'p-mijia-home-panel-scenes' });
      for (const sc of state.scenes.slice(0, 8)) {
        scWrap.appendChild(
          h(
            'button',
            {
              type: 'button',
              className: 'p-mijia-home-panel-scene-btn',
              disabled: state.busySceneId === sc.scene_id,
              onClick: () => void triggerScene(sc),
            },
            pIcon('zap', 12),
            state.busySceneId === sc.scene_id ? `${sc.name}…` : sc.name,
          ),
        );
      }
      root.appendChild(scWrap);
    }

    bodySlot = h('div', { className: 'p-mijia-home-panel-list' });
    root.appendChild(bodySlot);
    renderDeviceBody();
  }

  function renderDeviceBody() {
    if (!bodySlot) return;
    bodySlot.textContent = '';

    const q = state.search.trim().toLowerCase();
    const list = [...state.devices]
      .filter((d) => {
        if (!q) return true;
        return `${d.name} ${d.room_name} ${d.category_label}`.toLowerCase().includes(q);
      })
      .sort((a, b) => {
        const favDiff = Number(state.favorites.has(b.did)) - Number(state.favorites.has(a.did));
        if (favDiff !== 0) return favDiff;
        return Number(Boolean(b.online)) - Number(Boolean(a.online));
      })
      .slice(0, 20);

    bodySlot.appendChild(
      h('div', { className: 'p-mijia-home-panel-section' }, `设备 (${list.length}/${state.devices.length})`),
    );

    if (list.length === 0) {
      bodySlot.appendChild(h('div', { className: 'p-mijia-home-panel-empty' }, '暂无匹配设备'));
      return;
    }

    for (const dev of list) {
      const qs = state.quickStates[dev.did];
      const hasPwr = Boolean(qs && qs.power_prop && dev.online);
      const isOn = Boolean(hasPwr && qs.power_on);
      const right = h('div', { className: 'p-mijia-home-panel-row' });

      if (hasPwr) {
        right.appendChild(
          h(
            'button',
            {
              type: 'button',
              className: `p-mijia-home-panel-pwr ${isOn ? 'p-mijia-home-panel-pwr-on' : ''}`,
              title: isOn ? '点击关闭' : '点击开启',
              disabled: state.busyDid === dev.did,
              onClick: () => void toggleDevicePower(dev, qs),
            },
            pIcon('power', 13),
          ),
        );
      }

      right.appendChild(
        h(
          'button',
          {
            type: 'button',
            className: 'p-mijia-home-panel-btn',
            title: '将此设备插入当前对话',
            onClick: () => {
              sdk.chat.insertContext(`[米家设备] ${dev.name} (${dev.room_name}, did=${dev.did})`);
              sdk.ui.toast('已插入对话', 'success');
            },
          },
          pIcon('chat', 12),
        ),
      );

      const metricText =
        qs && Array.isArray(qs.metrics) && qs.metrics.length > 0
          ? qs.metrics
              .slice(0, 2)
              .map((m) => `${m.label} ${m.display_value}${fmtUnit(m.unit)}`)
              .join(' · ')
          : `${dev.online ? '在线' : '离线'} · ${dev.room_name}`;

      bodySlot.appendChild(
        h(
          'div',
          {
            className: `p-mijia-home-panel-item ${isOn ? 'p-mijia-home-panel-item-on' : ''} ${dev.online ? '' : 'p-mijia-home-panel-item-off'}`,
          },
          h('div', { className: 'p-mijia-home-panel-cat' }, pIcon(catIconName(dev.category), 15)),
          h(
            'div',
            { className: 'p-mijia-home-panel-item-info' },
            h('div', { className: 'p-mijia-home-panel-item-name', title: dev.name }, dev.name),
            h('div', { className: 'p-mijia-home-panel-item-sub' }, metricText),
          ),
          right,
        ),
      );
    }
  }

  const unsub = sdk.events.on((ev) => {
    if (!disposed && ev.event_type === 'plugin.data_changed') {
      void loadAll(false);
    }
  });

  void loadAll(false);

  return () => {
    disposed = true;
    stopPoll();
    unsub();
  };
}
