/**
 * Astmora Net Studio — Right-Side Live Traffic Workbench Panel (`ui/panel.mjs`)
 * 100% synced with Astmora Light/Dark theme tokens. Zero external imports.
 */

function h(tag, attrs, ...children) {
  const el = document.createElement(tag)
  if (attrs) {
    for (const [k, v] of Object.entries(attrs)) {
      if (v === null || v === undefined || v === false) continue
      if (k === 'className') el.className = String(v)
      else if (k === 'style' && typeof v === 'object') Object.assign(el.style, v)
      else if (k.startsWith('on') && typeof v === 'function') {
        el.addEventListener(k.slice(2).toLowerCase(), v)
      } else if (k === 'value') {
        el.value = v
      } else {
        el.setAttribute(k, v === true ? '' : String(v))
      }
    }
  }
  for (const child of children.flat(Infinity)) {
    if (child === null || child === undefined || child === false) continue
    el.appendChild(typeof child === 'string' || typeof child === 'number' ? document.createTextNode(String(child)) : child)
  }
  return el
}

function buildCompactContext(flow) {
  const lines = [
    `[抓包 #${flow.seq}] ${flow.method} ${flow.url} → ${flow.statusCode || flow.statusText || 'ERR'} (${flow.durationMs}ms)`,
    `来源：${flow.sourceKind === 'mesh_peer' ? `Mesh 设备 (${flow.peerName || flow.peerId})` : flow.sourceKind} · 协议：${flow.protocol}`,
  ]
  if (flow.errorText) lines.push(`错误：${flow.errorText}`)
  if (flow.reqBodyText) lines.push(`Request:\n${flow.reqBodyText.slice(0, 900)}`)
  if (flow.resBodyText) lines.push(`Response:\n${flow.resBodyText.slice(0, 1400)}`)
  lines.push('请结合这条实时抓包帮我定位问题。')
  return lines.join('\n')
}

export function mount(container, sdk) {
  const state = {
    proxy: { running: false, port: 18888 },
    mesh: { captureProxyPort: null },
    adb: { active: [] },
    flows: [],
    selected: null,
    q: '',
    onlyMobile: false,
  }
  let destroyed = false
  let timer = null
  let searchTimer = null

  const root = h('div', { className: 'a-net-studio-panel' })
  container.innerHTML = ''
  container.appendChild(root)

  const rpc = (method, params = {}) => sdk.rpc.call(method, params)

  async function refresh() {
    try {
      const [st, list] = await Promise.all([
        rpc('status'),
        rpc('flows.list', {
          q: state.q,
          sourceKind: state.onlyMobile ? 'mobile' : 'all',
          hideRawTcp: true,
          limit: 60,
        }),
      ])
      if (destroyed) return
      state.proxy = st.proxy || state.proxy
      state.mesh = st.mesh || state.mesh
      state.adb = st.adb || state.adb
      state.flows = list.items || []
      render()
    } catch {
      // ignore transient errors
    }
  }

  async function selectFlow(id) {
    try {
      const res = await rpc('flows.get', { id })
      if (destroyed) return
      state.selected = res.flow
      render()
    } catch {
      // ignore
    }
  }

  function render() {
    if (destroyed) return
    const activeEl = document.activeElement
    const keepFocus = activeEl && root.contains(activeEl) && activeEl.getAttribute('data-nsp-search') === '1'
    const selStart = keepFocus && typeof activeEl.selectionStart === 'number' ? activeEl.selectionStart : null
    const meshOn = Boolean(state.mesh.captureProxyPort)
    const adbCount = (state.adb.active || []).length + (state.adb.logcatActive || []).length
    root.innerHTML = ''
    root.appendChild(
      h(
        'div',
        { className: 'a-net-studio-panel-head' },
        h(
          'div',
          { className: 'a-net-studio-panel-row' },
          h(
            'button',
            {
              className: `a-net-studio-panel-btn ${state.proxy.running ? 'a-net-studio-panel-btn-on' : ''}`,
              onClick: async () => {
                await rpc(state.proxy.running ? 'proxy.stop' : 'proxy.start')
                await refresh()
              },
            },
            state.proxy.running ? `监听 :${state.proxy.port}` : '启动抓包',
          ),
          adbCount > 0
            ? h('span', { className: 'a-net-studio-panel-btn a-net-studio-panel-btn-on' }, `ADB (${adbCount})`)
            : null,
          h(
            'button',
            {
              className: `a-net-studio-panel-btn ${meshOn ? 'a-net-studio-panel-btn-on' : ''}`,
              onClick: async () => {
                await rpc('mesh.sync', { enabled: !meshOn, autoAdvertiseExit: true })
                await refresh()
              },
            },
            meshOn ? 'Mesh 已接管' : '接管 Mesh',
          ),
          h(
            'button',
            {
              className: 'a-net-studio-panel-btn',
              onClick: () => sdk.commands?.execute?.('open-net-studio'),
            },
            '全屏打开',
          ),
        ),
        h(
          'div',
          { className: 'a-net-studio-panel-row' },
          h('input', {
            className: 'a-net-studio-panel-input',
            type: 'search',
            'data-nsp-search': '1',
            placeholder: '搜 URL / 入参 / 出参...',
            value: state.q,
            onInput: (e) => {
              state.q = e.target.value
              clearTimeout(searchTimer)
              searchTimer = setTimeout(() => refresh(), 250)
            },
          }),
          h(
            'button',
            {
              className: 'a-net-studio-panel-btn',
              onClick: async () => {
                await rpc('flows.clear', { keepStarred: true })
                state.selected = null
                await refresh()
              },
            },
            '清空',
          ),
        ),
      ),
    )

    root.appendChild(
      h(
        'div',
        { className: 'a-net-studio-panel-list' },
        state.flows.length === 0
          ? h('div', { style: { padding: '24px 12px', textAlign: 'center', color: 'var(--nsp-muted-fg)' } }, '暂无抓包记录')
          : state.flows.map((f) =>
              h(
                'div',
                {
                  className: 'a-net-studio-panel-item',
                  style: state.selected?.id === f.id ? { background: 'color-mix(in srgb, var(--nsp-primary) 12%, transparent)' } : null,
                  onClick: () => selectFlow(f.id),
                },
                h(
                  'div',
                  { className: 'a-net-studio-panel-item-top' },
                  h('strong', { style: { color: 'var(--nsp-primary)' } }, f.method),
                  h(
                    'span',
                    { style: { color: f.statusCode >= 400 ? 'var(--nsp-danger)' : 'var(--nsp-ok)', fontWeight: '700' } },
                    f.statusCode ? String(f.statusCode) : f.statusText || '...',
                  ),
                  h('span', { className: 'a-net-studio-panel-host' }, f.host),
                  h('span', { style: { color: 'var(--nsp-muted-fg)' } }, `${f.durationMs}ms`),
                ),
                h('div', { className: 'a-net-studio-panel-path' }, f.path || '/'),
              ),
            ),
      ),
    )

    if (state.selected) {
      const f = state.selected
      root.appendChild(
        h(
          'div',
          { className: 'a-net-studio-panel-preview' },
          h(
            'div',
            { className: 'a-net-studio-panel-preview-head' },
            h('strong', null, `#${f.seq} ${f.method} ${f.statusCode || ''}`),
            h(
              'div',
              { className: 'a-net-studio-panel-row' },
              sdk.chat?.insertContext
                ? h(
                    'button',
                    {
                      className: 'a-net-studio-panel-btn a-net-studio-panel-btn-ai',
                      onClick: () => {
                        sdk.chat.insertContext(buildCompactContext(f))
                        sdk.ui?.toast?.('已注入到智能体对话', 'success')
                      },
                    },
                    '注入对话',
                  )
                : null,
              h(
                'button',
                {
                  className: 'a-net-studio-panel-btn',
                  onClick: () => {
                    state.selected = null
                    render()
                  },
                },
                '关闭',
              ),
            ),
          ),
          h(
            'pre',
            { className: 'a-net-studio-panel-pre' },
            (() => {
              const parts = []
              if (f.errorText) parts.push(`错误: ${f.errorText}`)
              if (f.reqBodyText) parts.push(`↑ 入参:\n${f.reqBodyText.slice(0, 600)}`)
              const outText = f.aiMeta?.assistantText || f.resBodyText || ''
              if (outText) {
                try {
                  parts.push(`↓ 出参:\n${JSON.stringify(JSON.parse(outText), null, 2).slice(0, 1400)}`)
                } catch {
                  parts.push(`↓ 出参:\n${outText.slice(0, 1400)}`)
                }
              }
              return parts.length > 0 ? parts.join('\n\n') : f.url
            })(),
          ),
        ),
      )
    }

    if (keepFocus) {
      const inp = root.querySelector('[data-nsp-search="1"]')
      if (inp) {
        inp.focus()
        if (selStart !== null) {
          try { inp.setSelectionRange(selStart, selStart) } catch {}
        }
      }
    }
  }

  render()
  refresh()
  timer = setInterval(refresh, 2500)

  return () => {
    destroyed = true
    clearInterval(timer)
    clearTimeout(searchTimer)
  }
}
