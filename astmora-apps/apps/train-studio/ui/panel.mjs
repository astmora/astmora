/**
 * Astmora Train Studio — Right-Side Workbench Panel (`ui/panel.mjs`)
 */

function h(tag, attrs, ...children) {
  const el = document.createElement(tag)
  if (attrs) {
    for (const [k, v] of Object.entries(attrs)) {
      if (v === null || v === undefined || v === false) continue
      if (k === 'className') el.className = String(v)
      else if (k === 'style' && typeof v === 'object') Object.assign(el.style, v)
      else if (k.startsWith('on') && typeof v === 'function') el.addEventListener(k.slice(2).toLowerCase(), v)
      else el.setAttribute(k, v === true ? '' : String(v))
    }
  }
  for (const child of children.flat(Infinity)) {
    if (child === null || child === undefined || child === false) continue
    el.appendChild(typeof child === 'string' || typeof child === 'number' ? document.createTextNode(String(child)) : child)
  }
  return el
}

export function mount(container, sdk) {
  let destroyed = false
  let timer = null
  const state = { overview: null }
  const root = h('div', { className: 'a-train-studio-panel' })
  container.innerHTML = ''
  container.appendChild(root)

  async function refresh() {
    try {
      const ov = await sdk.rpc.call('dojo_overview', {})
      if (destroyed) return
      state.overview = ov
      render()
    } catch {
      // ignore
    }
  }

  function render() {
    root.innerHTML = ''
    const t = state.overview?.totals || {}
    const camps = (state.overview?.campaigns || []).slice(0, 6)
    const runs = (state.overview?.recent_runs || []).slice(0, 8)

    root.appendChild(
      h(
        'div',
        { className: 'a-train-studio-panel-card', style: { display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: '8px' } },
        h('div', null, h('div', { style: { fontWeight: '700' } }, '⚡ 智能体训练道场'), h('div', { style: { fontSize: '11.5px', color: 'var(--ts-muted-fg)', marginTop: '2px' } }, `完赛 ${t.completed_runs ?? 0} 场 · 均分 ${t.avg_score ?? '-'} · 基因 ${t.active_genes ?? 0}`)),
        h(
          'button',
          {
            className: 'a-train-studio-panel-btn',
            onClick: () =>
              sdk?.chat?.compose?.(
                '请由智能体训练师 (agent-trainer) 使用 train-studio 扫描项目历史 Commit，先预检基线可编译，再发起 2 题特训进化 + 1 题留出验收。',
              ),
          },
          '一键特训',
        ),
      ),
    )

    root.appendChild(
      h(
        'div',
        { className: 'a-train-studio-panel-card' },
        h('div', { style: { fontWeight: '700', marginBottom: '6px' } }, '最近战役'),
        camps.length === 0
          ? h('div', { style: { color: 'var(--ts-muted-fg)' } }, '暂无战役')
          : camps.map((c) =>
              h(
                'div',
                { style: { padding: '6px 0', borderBottom: '1px solid var(--ts-border)' } },
                h('div', { style: { display: 'flex', justifyContent: 'space-between', fontWeight: '600' } }, h('span', null, c.title), h('span', { style: { color: c.status === 'running' ? 'var(--ts-info)' : 'var(--ts-ok)' } }, c.status)),
                h('div', { style: { fontSize: '11px', color: 'var(--ts-muted-fg)', marginTop: '2px' } }, c.progress_text || `${c.agent_id}`),
              ),
            ),
      ),
    )

    root.appendChild(
      h(
        'div',
        { className: 'a-train-studio-panel-card' },
        h('div', { style: { fontWeight: '700', marginBottom: '6px' } }, '最近场次'),
        runs.length === 0
          ? h('div', { style: { color: 'var(--ts-muted-fg)' } }, '暂无记录')
          : runs.map((r) =>
              h(
                'div',
                { style: { padding: '5px 0', borderBottom: '1px solid var(--ts-border)', display: 'flex', justifyContent: 'space-between', gap: '6px' } },
                h('div', null, h('span', { style: { fontFamily: 'var(--ts-mono)', marginRight: '6px' } }, r.commit_sha), h('span', null, r.contender_label)),
                h('div', { style: { fontWeight: '700', color: 'var(--ts-brand)', whiteSpace: 'nowrap' } }, `${r.score}分 · ${r.elapsed_s}s`),
              ),
            ),
      ),
    )
  }

  render()
  refresh()
  timer = setInterval(refresh, 5000)

  return () => {
    destroyed = true
    clearInterval(timer)
  }
}
