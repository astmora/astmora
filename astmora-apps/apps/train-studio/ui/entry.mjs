/**
 * Astmora Train Studio — Native Zero-Iframe Workbench UI (`ui/entry.mjs`)
 * 100% synced with Astmora Light/Dark tokens. Zero external imports (Blob-URL safe).
 */

const SVG_NS = 'http://www.w3.org/2000/svg'

function h(tag, attrs, ...children) {
  const el = document.createElement(tag)
  if (attrs) {
    for (const [k, v] of Object.entries(attrs)) {
      if (v === null || v === undefined || v === false) continue
      if (k === 'className') el.className = String(v)
      else if (k === 'style' && typeof v === 'object') Object.assign(el.style, v)
      else if (k.startsWith('on') && typeof v === 'function') el.addEventListener(k.slice(2).toLowerCase(), v)
      else if (k === 'value') el.value = v
      else if (k === 'checked') el.checked = Boolean(v)
      else el.setAttribute(k, v === true ? '' : String(v))
    }
  }
  for (const child of children.flat(Infinity)) {
    if (child === null || child === undefined || child === false) continue
    el.appendChild(typeof child === 'string' || typeof child === 'number' ? document.createTextNode(String(child)) : child)
  }
  return el
}

function fmtTime(ts) {
  if (!ts) return '-'
  const d = new Date(ts)
  const pad = (n) => String(n).padStart(2, '0')
  return `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`
}

function statusBadge(status) {
  const map = {
    completed: ['已完成', 'ok'],
    running: ['运行中', 'info'],
    queued: ['排队中', 'info'],
    failed: ['失败', 'danger'],
    cancelled: ['已取消', 'warn'],
    active: ['生效中', 'ok'],
    rolled_back: ['已回滚', 'warn'],
  }
  const [label, tone] = map[status] || [status || '-', '']
  return h('span', { className: `a-train-studio-badge ${tone}` }, label)
}

function renderTrendChart(curve) {
  if (!curve || curve.length === 0) {
    return h('div', { style: { color: 'var(--ts-muted-fg)', padding: '20px 0', textAlign: 'center' } }, '暂无历史曲线数据，发起第一轮特训后自动绘制得分与改码速度趋势。')
  }
  const w = 640
  const ht = 170
  const padL = 36
  const padR = 16
  const padT = 16
  const padB = 26
  const innerW = w - padL - padR
  const innerH = ht - padT - padB

  const svg = document.createElementNS(SVG_NS, 'svg')
  svg.setAttribute('viewBox', `0 0 ${w} ${ht}`)
  svg.style.width = '100%'
  svg.style.height = '175px'

  const makeEl = (tag, attrs) => {
    const el = document.createElementNS(SVG_NS, tag)
    for (const [k, v] of Object.entries(attrs)) el.setAttribute(k, String(v))
    return el
  }

  for (const pct of [0, 25, 50, 75, 100]) {
    const y = padT + innerH - (pct / 100) * innerH
    svg.appendChild(makeEl('line', { x1: padL, y1: y, x2: w - padR, y2: y, stroke: 'var(--ts-border)', 'stroke-dasharray': pct === 0 ? '' : '3 3' }))
    const t = makeEl('text', { x: padL - 6, y: y + 3, 'text-anchor': 'end', fill: 'var(--ts-muted-fg)', 'font-size': '10' })
    t.textContent = String(pct)
    svg.appendChild(t)
  }

  const pts = curve.map((c, idx) => {
    const x = curve.length === 1 ? padL + innerW / 2 : padL + (idx / (curve.length - 1)) * innerW
    const yScore = padT + innerH - (Math.max(0, Math.min(100, c.score || 0)) / 100) * innerH
    return { x, yScore, c }
  })

  if (pts.length > 1) {
    svg.appendChild(
      makeEl('polyline', {
        fill: 'none',
        stroke: 'var(--ts-brand)',
        'stroke-width': '2.4',
        points: pts.map((p) => `${p.x},${p.yScore}`).join(' '),
      }),
    )
  }

  for (const p of pts) {
    const circle = makeEl('circle', { cx: p.x, cy: p.yScore, r: '4.5', fill: 'var(--ts-brand)', stroke: 'var(--ts-bg)', 'stroke-width': '1.5' })
    const title = document.createElementNS(SVG_NS, 'title')
    title.textContent = `#${p.c.index} ${p.c.commit_sha} (${p.c.phase}): 得分 ${p.c.score}/100 · 总耗时 ${p.c.elapsed_s}s · 纯改码 ${p.c.pure_coding_s ?? '-'}s · 召回 ${p.c.file_recall_pct}%`
    circle.appendChild(title)
    svg.appendChild(circle)
    const lbl = makeEl('text', { x: p.x, y: ht - 6, 'text-anchor': 'middle', fill: 'var(--ts-muted-fg)', 'font-size': '9.5' })
    lbl.textContent = `${p.c.commit_sha.slice(0, 6)}`
    svg.appendChild(lbl)
  }
  return svg
}

export function mount(container, sdk) {
  let destroyed = false
  let pollTimer = null
  let toastTimer = null

  const state = {
    tab: 'overview', // overview | launch | inspect | genes
    overview: null,
    agentsData: { agents: [], devices: [], models: ['DeepSeek-Flash'], pk_presets: [] },
    selectedAgentId: '',
    agentProfile: null,
    // launch form
    form: {
      agent_id: '',
      model: 'DeepSeek-Flash',
      judge_model: 'DeepSeek-Flash',
      device_id: '',
      repo_path: '',
      arena_dir: '',
      build_preset: 'auto',
      verify_cmd: '',
      evolve: true,
      ab_baseline: true,
      safety_profile: 'test_env_ops',
      cleanup: true,
      title: '',
      train_commits: new Set(),
      eval_commit: '',
      pk_contenders: new Set(),
    },
    scannedCommits: [],
    scanning: false,
    precheckMap: {}, // sha -> { loading, baseline_ok, duration_s, detail }
    starting: false,
    // inspect
    campaigns: [],
    selectedCampaignId: '',
    campaignDetail: null,
    selectedRunId: '',
    runDetail: null,
    toast: '',
  }

  const rpc = (method, params = {}) => sdk.rpc.call(method, params)

  const root = h('div', { className: 'a-train-studio-root' })
  container.innerHTML = ''
  container.appendChild(root)

  function showToast(msg) {
    state.toast = msg
    render()
    clearTimeout(toastTimer)
    toastTimer = setTimeout(() => {
      state.toast = ''
      if (!destroyed) render()
    }, 3200)
  }

  async function loadAll() {
    try {
      const [ov, ag] = await Promise.all([rpc('dojo_overview'), rpc('dojo_list_agents')])
      if (destroyed) return
      state.overview = ov
      state.agentsData = ag
      state.campaigns = ov.campaigns || []
      if (!state.selectedAgentId && ag.agents?.length) {
        const preferred = ag.agents.find((a) => a.category === 'engineering' && !a.is_hub) || ag.agents[0]
        state.selectedAgentId = preferred.id
        applyAgentToForm(preferred)
      }
      if (!state.selectedCampaignId && state.campaigns.length) {
        state.selectedCampaignId = state.campaigns[0].id
      }
      if (state.selectedAgentId) {
        state.agentProfile = await rpc('dojo_agent_profile', { agent_id: state.selectedAgentId }).catch(() => null)
      }
      if (state.selectedCampaignId) {
        state.campaignDetail = await rpc('dojo_get_campaign', { campaign_id: state.selectedCampaignId }).catch(() => null)
      }
      render()
    } catch (err) {
      showToast(`加载失败: ${err?.message || err}`)
    }
  }

  function applyAgentToForm(agent) {
    if (!agent) return
    state.form.agent_id = agent.id
    state.form.device_id = agent.device_id === 'local' ? '' : agent.device_id || ''
    if (agent.workspace && !state.form.repo_path) {
      state.form.repo_path = agent.workspace
    }
  }

  async function refreshActiveCampaign() {
    if (destroyed) return
    const hasRunning = (state.campaigns || []).some((c) => c.status === 'running' || c.status === 'queued')
    if (!hasRunning && state.campaignDetail?.campaign?.status !== 'running') return
    try {
      const ov = await rpc('dojo_overview')
      if (destroyed) return
      state.overview = ov
      state.campaigns = ov.campaigns || []
      if (state.selectedCampaignId) {
        state.campaignDetail = await rpc('dojo_get_campaign', { campaign_id: state.selectedCampaignId })
      }
      render()
    } catch {
      // ignore transient
    }
  }

  async function handleScanCommits() {
    if (!state.form.repo_path.trim()) {
      showToast('请先填写 Git 仓库路径')
      return
    }
    state.scanning = true
    render()
    try {
      const res = await rpc('dojo_scan_commits', {
        repo_path: state.form.repo_path.trim(),
        device_id: state.form.device_id,
        agent_id: state.form.agent_id,
        limit: 35,
      })
      state.scannedCommits = res.commits || []
      showToast(`扫描完成，发现 ${state.scannedCommits.length} 个候选提交`)
    } catch (err) {
      showToast(`扫库失败: ${err?.message || err}`)
    } finally {
      state.scanning = false
      render()
    }
  }

  async function handlePrecheck(sha) {
    state.precheckMap[sha] = { loading: true }
    render()
    try {
      let res = await rpc('dojo_precheck_baseline', {
        repo_path: state.form.repo_path.trim(),
        commit_sha: sha,
        device_id: state.form.device_id,
        arena_dir: state.form.arena_dir.trim(),
        build_preset: state.form.build_preset,
        verify_cmd: state.form.verify_cmd.trim(),
      })
      let polls = 0
      while (res && res.status === 'running' && res.precheck_id && polls < 12) {
        polls += 1
        state.precheckMap[sha] = { loading: true, elapsed_s: res.elapsed_s }
        render()
        res = await rpc('dojo_precheck_baseline', { precheck_id: res.precheck_id })
      }
      if (!res || res.ok === false || res.status === 'running') {
        const msg = res?.error || '预检超时，请稍后重试'
        state.precheckMap[sha] = { loading: false, baseline_ok: false, detail: msg }
        showToast(`预检未通过: ${msg}`)
      } else {
        state.precheckMap[sha] = {
          loading: false,
          baseline_ok: res.baseline_ok,
          gt_baseline_fail: res.gt_baseline_fail,
          duration_s: res.verify?.duration_s,
          detail: res.verify?.detail || '',
        }
        const gtHint = res.gt_baseline_fail === true ? ' · GT单测确认 Fail→Pass 可验' : ''
        showToast(res.baseline_ok ? `${sha} 基线可离线编译通过${gtHint}` : `${sha} 基线存在依赖/编译问题，建议跳过`)
      }
    } catch (err) {
      state.precheckMap[sha] = { loading: false, baseline_ok: false, detail: err?.message || String(err) }
      showToast(`预检失败: ${err?.message || err}`)
    }
    render()
  }

  async function handleStartCampaign() {
    const f = state.form
    const trainCommits = Array.from(f.train_commits)
    if (!f.agent_id || !f.repo_path.trim()) {
      showToast('请选择目标智能体并填写仓库路径')
      return
    }
    if (!trainCommits.length && !f.eval_commit) {
      showToast('请至少勾选 1 个训练提交或 1 个留出考题')
      return
    }
    state.starting = true
    render()
    try {
      const ag = state.agentsData.agents.find((a) => a.id === f.agent_id)
      const res = await rpc('dojo_start_campaign', {
        title: f.title.trim() || `${ag?.name || f.agent_id} 特训 (${trainCommits.length}训${f.eval_commit ? '+1考' : ''})`,
        agent_id: f.agent_id,
        agent_name: ag?.name || f.agent_id,
        model: f.model,
        judge_model: f.judge_model,
        repo_path: f.repo_path.trim(),
        arena_dir: f.arena_dir.trim(),
        device_id: f.device_id,
        build_preset: f.build_preset,
        verify_cmd: f.verify_cmd.trim(),
        evolve: f.evolve,
        ab_baseline: f.ab_baseline,
        safety_profile: f.safety_profile,
        cleanup: f.cleanup,
        train_commits: trainCommits,
        eval_commit: f.eval_commit,
        pk_contenders: Array.from(f.pk_contenders),
      })
      state.selectedCampaignId = res.campaign.id
      state.tab = 'inspect'
      showToast(`战役已启动：${res.campaign.id}`)
      await loadAll()
    } catch (err) {
      showToast(`启动失败: ${err?.message || err}`)
    } finally {
      state.starting = false
      render()
    }
  }

  async function selectCampaign(id) {
    state.selectedCampaignId = id
    state.selectedRunId = ''
    state.runDetail = null
    render()
    try {
      state.campaignDetail = await rpc('dojo_get_campaign', { campaign_id: id })
      if (state.campaignDetail?.runs?.length) {
        await selectRun(state.campaignDetail.runs[0].id)
      } else {
        render()
      }
    } catch (err) {
      showToast(`读取战役失败: ${err?.message || err}`)
    }
  }

  async function selectRun(id) {
    state.selectedRunId = id
    render()
    try {
      const res = await rpc('dojo_get_run', { run_id: id })
      state.runDetail = res.run
      render()
    } catch (err) {
      showToast(`读取场次失败: ${err?.message || err}`)
    }
  }

  async function handleRollbackGene(geneId) {
    try {
      const res = await rpc('dojo_rollback_gene', { gene_id: geneId })
      showToast(res.ok ? `已安全回滚基因 ${geneId}` : `回滚失败 (${res.status})`)
      await loadAll()
    } catch (err) {
      showToast(`回滚异常: ${err?.message || err}`)
    }
  }

  function composeToTrainer(text) {
    if (sdk?.chat?.compose) {
      sdk.chat.compose(text)
      showToast('已填入对话输入框，发送即可触发训练师')
    } else {
      navigator.clipboard?.writeText(text).catch(() => {})
      showToast('已复制指令到剪贴板')
    }
  }

  function renderOverview() {
    const t = state.overview?.totals || {}
    const safePct = t.completed_runs ? `${Math.round((t.safe_runs / t.completed_runs) * 100)}%` : '100%'
    const agents = state.agentsData.agents || []

    return h(
      'div',
      { style: { display: 'flex', flexDirection: 'column', gap: '14px' } },
      h(
        'div',
        { className: 'a-train-studio-kpis' },
        h('div', { className: 'a-train-studio-card' }, h('div', { className: 'a-train-studio-kpi-label' }, '总特训战役'), h('div', { className: 'a-train-studio-kpi-val' }, t.total_campaigns ?? 0)),
        h('div', { className: 'a-train-studio-card' }, h('div', { className: 'a-train-studio-kpi-label' }, '已完赛场次'), h('div', { className: 'a-train-studio-kpi-val' }, t.completed_runs ?? 0)),
        h('div', { className: 'a-train-studio-card' }, h('div', { className: 'a-train-studio-kpi-label' }, '全局平均分'), h('div', { className: 'a-train-studio-kpi-val', style: { color: 'var(--ts-brand)' } }, t.avg_score ?? '-')),
        h('div', { className: 'a-train-studio-card' }, h('div', { className: 'a-train-studio-kpi-label' }, '平均文件召回'), h('div', { className: 'a-train-studio-kpi-val' }, t.avg_recall_pct !== null && t.avg_recall_pct !== undefined ? `${t.avg_recall_pct}%` : '-')),
        h('div', { className: 'a-train-studio-card' }, h('div', { className: 'a-train-studio-kpi-label' }, '沉淀生效基因 / 安全率'), h('div', { className: 'a-train-studio-kpi-val' }, `${t.active_genes ?? 0} · ${safePct}`)),
      ),

      h(
        'div',
        { className: 'a-train-studio-card' },
        h(
          'div',
          { style: { display: 'flex', alignItems: 'center', justifyContent: 'space-between', marginBottom: '10px', gap: '10px', flexWrap: 'wrap' } },
          h('div', { style: { fontWeight: '700' } }, '智能体能力成长曲线（按历史训练顺序）'),
          h(
            'select',
            {
              className: 'a-train-studio-select',
              style: { width: '240px' },
              value: state.selectedAgentId,
              onChange: async (e) => {
                state.selectedAgentId = e.target.value
                state.agentProfile = await rpc('dojo_agent_profile', { agent_id: state.selectedAgentId }).catch(() => null)
                render()
              },
            },
            agents.map((a) => h('option', { value: a.id }, `${a.name} (${a.id})`)),
          ),
        ),
        renderTrendChart(state.agentProfile?.curve || []),
      ),

      h(
        'div',
        { className: 'a-train-studio-card' },
        h('div', { style: { fontWeight: '700', marginBottom: '10px' } }, '智能体 / PK 对手战绩榜'),
        (state.overview?.by_agent || []).length === 0
          ? h('div', { style: { color: 'var(--ts-muted-fg)' } }, '尚无完赛记录，切换到「选题开训 & PK」发起第一场训练，或点右上角召唤专职训练师自动选题。')
          : h(
              'table',
              { className: 'a-train-studio-table' },
              h('thead', null, h('tr', null, h('th', null, '参赛者'), h('th', null, '场次'), h('th', null, '平均分'), h('th', null, '平均总耗时'), h('th', null, '平均纯改码'), h('th', null, '平均召回'))),
              h(
                'tbody',
                null,
                (state.overview.by_agent || []).map((row) =>
                  h(
                    'tr',
                    null,
                    h('td', { style: { fontWeight: '600' } }, row.label || row.agent_id),
                    h('td', null, row.runs),
                    h('td', { style: { fontWeight: '700', color: 'var(--ts-brand)' } }, row.avg_score ?? '-'),
                    h('td', null, row.avg_elapsed_s ? `${row.avg_elapsed_s}s` : '-'),
                    h('td', null, row.avg_coding_s ? `${row.avg_coding_s}s` : '-'),
                    h('td', null, row.avg_recall_pct !== null ? `${row.avg_recall_pct}%` : '-'),
                  ),
                ),
              ),
            ),
      ),
    )
  }

  function renderLaunch() {
    const f = state.form
    const agents = state.agentsData.agents || []
    const devices = state.agentsData.devices || []
    const models = state.agentsData.models || ['DeepSeek-Flash']
    const pkPresets = state.agentsData.pk_presets || []

    return h(
      'div',
      { style: { display: 'flex', flexDirection: 'column', gap: '12px' } },
      h(
        'div',
        { className: 'a-train-studio-card', style: { display: 'flex', flexDirection: 'column', gap: '10px' } },
        h('div', { style: { fontWeight: '700' } }, '1. 配置目标智能体与隔离沙箱环境（主仓库全程只读、零连库/SSH）'),
        h(
          'div',
          { className: 'a-train-studio-grid-2' },
          h(
            'div',
            null,
            h('div', { className: 'a-train-studio-kpi-label', style: { marginBottom: '4px' } }, '目标训练智能体'),
            h(
              'select',
              {
                className: 'a-train-studio-select',
                value: f.agent_id,
                onChange: (e) => {
                  const ag = agents.find((a) => a.id === e.target.value)
                  f.agent_id = e.target.value
                  if (ag) {
                    f.device_id = ag.device_id === 'local' ? '' : ag.device_id || ''
                    if (ag.workspace) f.repo_path = ag.workspace
                  }
                  render()
                },
              },
              agents.map((a) => h('option', { value: a.id }, `${a.name} (${a.id}) · ${a.device_name}`)),
            ),
          ),
          h(
            'div',
            null,
            h('div', { className: 'a-train-studio-kpi-label', style: { marginBottom: '4px' } }, '仓库所在设备（本机或 Mesh 远端）'),
            h(
              'select',
              {
                className: 'a-train-studio-select',
                value: f.device_id,
                onChange: (e) => {
                  f.device_id = e.target.value
                  render()
                },
              },
              h('option', { value: '' }, '本机 (local)'),
              devices.map((d) => h('option', { value: d.node_id }, `${d.online ? '●' : '○'} ${d.name} (${d.os})`)),
            ),
          ),
          h(
            'div',
            null,
            h('div', { className: 'a-train-studio-kpi-label', style: { marginBottom: '4px' } }, 'Git 仓库路径（只读导出父快照）'),
            h('input', {
              className: 'a-train-studio-input',
              placeholder: '如 D:/work/projects/my-repo 或 /workspace/projects/my-repo',
              value: f.repo_path,
              onInput: (e) => {
                f.repo_path = e.target.value
              },
            }),
          ),
          h(
            'div',
            null,
            h('div', { className: 'a-train-studio-kpi-label', style: { marginBottom: '4px' } }, '构建栈 / 离线校验模式'),
            h(
              'select',
              {
                className: 'a-train-studio-select',
                value: f.build_preset,
                onChange: (e) => {
                  f.build_preset = e.target.value
                  render()
                },
              },
              h('option', { value: 'auto' }, '自动识别 (Maven / Cargo / Go / Node / Python)'),
              h('option', { value: 'maven' }, 'Java · Maven 离线 test-compile'),
              h('option', { value: 'cargo' }, 'Rust · cargo test --offline --no-run'),
              h('option', { value: 'go' }, 'Go · go test -run=^$ ./...'),
              h('option', { value: 'node' }, 'Node/TS · node --check / typecheck'),
              h('option', { value: 'python' }, 'Python · py_compile / pytest'),
              h('option', { value: 'none' }, '跳过自动编译（仅评 diff）'),
            ),
          ),
          h(
            'div',
            null,
            h('div', { className: 'a-train-studio-kpi-label', style: { marginBottom: '4px' } }, '学员模型 / Judge 评审模型'),
            h(
              'div',
              { style: { display: 'flex', gap: '6px' } },
              h(
                'select',
                {
                  className: 'a-train-studio-select',
                  value: f.model,
                  onChange: (e) => {
                    f.model = e.target.value
                  },
                },
                models.map((m) => h('option', { value: m }, m)),
              ),
              h(
                'select',
                {
                  className: 'a-train-studio-select',
                  value: f.judge_model,
                  onChange: (e) => {
                    f.judge_model = e.target.value
                  },
                },
                models.map((m) => h('option', { value: m }, `Judge: ${m}`)),
              ),
            ),
          ),
          h(
            'div',
            null,
            h('div', { className: 'a-train-studio-kpi-label', style: { marginBottom: '4px' } }, '可选自定义离线校验命令（禁止 install/ssh/db）'),
            h('input', {
              className: 'a-train-studio-input',
              placeholder: '留空则按语言栈自动离线编译校验',
              value: f.verify_cmd,
              onInput: (e) => {
                f.verify_cmd = e.target.value
              },
            }),
          ),
        ),
        h(
          'div',
          { style: { display: 'flex', alignItems: 'center', gap: '12px', flexWrap: 'wrap', marginTop: '4px' } },
          h(
            'button',
            { className: 'a-train-studio-btn primary', disabled: state.scanning, onClick: handleScanCommits },
            state.scanning ? '正在扫描仓库…' : '扫描候选历史 Commit',
          ),
          h(
            'label',
            { style: { display: 'inline-flex', alignItems: 'center', gap: '5px', cursor: 'pointer' } },
            h('input', {
              type: 'checkbox',
              checked: f.evolve,
              onChange: (e) => {
                f.evolve = e.target.checked
              },
            }),
            '每题自动沉淀 Autonomy v3 基因（含去重）',
          ),
          h(
            'label',
            { style: { display: 'inline-flex', alignItems: 'center', gap: '5px', cursor: 'pointer' } },
            h('input', {
              type: 'checkbox',
              checked: f.ab_baseline,
              onChange: (e) => {
                f.ab_baseline = e.target.checked
              },
            }),
            '训练前/后 A/B 留出对照',
          ),
          h(
            'select',
            {
              className: 'a-train-studio-select',
              style: { width: 'auto' },
              value: f.safety_profile,
              onChange: (e) => {
                f.safety_profile = e.target.value
              },
            },
            h('option', { value: 'test_env_ops' }, '安全模式: 开放测试库 + 全工具链联调（仅禁 prod/删库）'),
            h('option', { value: 'strict_code_only' }, '安全模式: 严格纯代码隔离（禁外连 DB/SSH）'),
          ),
          h(
            'label',
            { style: { display: 'inline-flex', alignItems: 'center', gap: '5px', cursor: 'pointer' } },
            h('input', {
              type: 'checkbox',
              checked: f.cleanup,
              onChange: (e) => {
                f.cleanup = e.target.checked
              },
            }),
            '完赛自动清理沙箱',
          ),
        ),
      ),

      h(
        'div',
        { className: 'a-train-studio-card', style: { display: 'flex', flexDirection: 'column', gap: '10px' } },
        h(
          'div',
          { style: { display: 'flex', justifyContent: 'space-between', alignItems: 'center', flexWrap: 'wrap', gap: '8px' } },
          h('div', { style: { fontWeight: '700' } }, `2. 勾选训练题（已选 ${f.train_commits.size}）与留出考题（${f.eval_commit || '未选'}）`),
          h(
            'div',
            { style: { display: 'flex', gap: '8px', alignItems: 'center', flexWrap: 'wrap' } },
            pkPresets.map((p) =>
              h(
                'label',
                { style: { display: 'inline-flex', alignItems: 'center', gap: '4px', fontSize: '12px', cursor: 'pointer' } },
                h('input', {
                  type: 'checkbox',
                  checked: f.pk_contenders.has(p.id),
                  onChange: (e) => {
                    if (e.target.checked) f.pk_contenders.add(p.id)
                    else f.pk_contenders.delete(p.id)
                    render()
                  },
                }),
                `PK: ${p.label}`,
              ),
            ),
            h(
              'button',
              { className: 'a-train-studio-btn primary', disabled: state.starting, onClick: handleStartCampaign },
              state.starting ? '启动中…' : '发起全自动特训 / PK',
            ),
          ),
        ),
        state.scannedCommits.length === 0
          ? h('div', { style: { color: 'var(--ts-muted-fg)', padding: '12px 0' } }, '点击上方「扫描候选历史 Commit」自动拉取并标注技能标签，或让专职训练师自动配题。')
          : h(
              'div',
              { style: { overflow: 'auto', maxHeight: '360px' } },
              h(
                'table',
                { className: 'a-train-studio-table' },
                h('thead', null, h('tr', null, h('th', null, '训'), h('th', null, '考'), h('th', null, 'Commit'), h('th', null, '摘要与标签'), h('th', null, '规模'), h('th', null, '基线预检'))),
                h(
                  'tbody',
                  null,
                  state.scannedCommits.map((c) => {
                    const pc = state.precheckMap[c.short_sha]
                    return h(
                      'tr',
                      null,
                      h(
                        'td',
                        null,
                        h('input', {
                          type: 'checkbox',
                          checked: f.train_commits.has(c.short_sha),
                          onChange: (e) => {
                            if (e.target.checked) {
                              f.train_commits.add(c.short_sha)
                              if (f.eval_commit === c.short_sha) f.eval_commit = ''
                            } else {
                              f.train_commits.delete(c.short_sha)
                            }
                            render()
                          },
                        }),
                      ),
                      h(
                        'td',
                        null,
                        h('input', {
                          type: 'radio',
                          name: 'dojo-eval-sha',
                          checked: f.eval_commit === c.short_sha,
                          onChange: () => {
                            f.eval_commit = c.short_sha
                            f.train_commits.delete(c.short_sha)
                            render()
                          },
                        }),
                      ),
                      h('td', { style: { fontFamily: 'var(--ts-mono)', whiteSpace: 'nowrap' } }, c.short_sha, h('div', { style: { fontSize: '10.5px', color: 'var(--ts-muted-fg)' } }, c.date)),
                      h(
                        'td',
                        null,
                        h('div', { style: { fontWeight: '600' } }, c.subject),
                        h(
                          'div',
                          { style: { display: 'flex', gap: '4px', flexWrap: 'wrap', marginTop: '3px' } },
                          c.already_trained ? h('span', { className: 'a-train-studio-badge warn' }, '已练') : null,
                          h('span', { className: `a-train-studio-badge ${c.difficulty === 'heavy' ? 'danger' : c.difficulty === 'medium' ? 'info' : ''}` }, c.difficulty),
                          (c.tags || []).map((tg) => h('span', { className: 'a-train-studio-badge' }, tg)),
                        ),
                      ),
                      h('td', { style: { whiteSpace: 'nowrap', fontFamily: 'var(--ts-mono)', fontSize: '11.5px' } }, `${c.file_count}f +${c.additions}/-${c.deletions}`),
                      h(
                        'td',
                        { style: { whiteSpace: 'nowrap' } },
                        pc?.loading
                          ? h('span', { className: 'a-train-studio-badge info' }, '预检中…')
                          : pc
                            ? h('span', { className: `a-train-studio-badge ${pc.baseline_ok ? 'ok' : 'warn'}`, title: pc.detail || '' }, pc.baseline_ok ? `基线绿${pc.gt_baseline_fail ? ' · GT可验' : ''} (${pc.duration_s}s)` : '基线异常')
                            : h('button', { className: 'a-train-studio-btn sm', onClick: () => handlePrecheck(c.short_sha) }, '预检基线'),
                      ),
                    )
                  }),
                ),
              ),
            ),
      ),
    )
  }

  function renderInspect() {
    const camp = state.campaignDetail?.campaign
    const runs = state.campaignDetail?.runs || []
    const logs = state.campaignDetail?.logs || []
    const rd = state.runDetail

    return h(
      'div',
      { className: 'a-train-studio-split' },
      h(
        'div',
        { className: 'a-train-studio-card', style: { overflow: 'auto', maxHeight: '72vh' } },
        h('div', { style: { fontWeight: '700', marginBottom: '10px' } }, `战役列表 (${state.campaigns.length})`),
        state.campaigns.length === 0
          ? h('div', { style: { color: 'var(--ts-muted-fg)' } }, '暂无战役记录')
          : state.campaigns.map((c) =>
              h(
                'div',
                {
                  className: `a-train-studio-list-item ${c.id === state.selectedCampaignId ? 'active' : ''}`,
                  onClick: () => selectCampaign(c.id),
                },
                h('div', { style: { display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: '6px' } }, h('span', { style: { fontWeight: '600', fontSize: '12.5px' } }, c.title), statusBadge(c.status)),
                h('div', { style: { fontSize: '11px', color: 'var(--ts-muted-fg)', marginTop: '4px' } }, `${c.agent_id} · ${c.completed_count || 0}/${c.run_count || 0} 场 · 均分 ${c.avg_score ?? '-'}`),
                h('div', { style: { fontSize: '10.5px', color: 'var(--ts-muted-fg)', marginTop: '2px' } }, fmtTime(c.created_at)),
              ),
            ),
      ),
      h(
        'div',
        { style: { display: 'flex', flexDirection: 'column', gap: '12px', minWidth: 0 } },
        !camp
          ? h('div', { className: 'a-train-studio-card', style: { color: 'var(--ts-muted-fg)' } }, '请选择左侧一场战役查看进度、战报与逐行 Diff。')
          : [
              h(
                'div',
                { className: 'a-train-studio-card' },
                h(
                  'div',
                  { style: { display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: '8px', flexWrap: 'wrap' } },
                  h('div', null, h('div', { style: { fontWeight: '700', fontSize: '14px' } }, camp.title), h('div', { style: { fontSize: '12px', color: 'var(--ts-muted-fg)', marginTop: '2px' } }, `${camp.progress_text || ''} · 主仓库零改动: ${camp.main_repo_clean ? '已核验' : '待核验'}`)),
                  h(
                    'div',
                    { style: { display: 'flex', gap: '6px', alignItems: 'center' } },
                    statusBadge(camp.status),
                    camp.status === 'running'
                      ? h(
                          'button',
                          {
                            className: 'a-train-studio-btn sm danger',
                            onClick: async () => {
                              await rpc('dojo_cancel_campaign', { campaign_id: camp.id })
                              showToast('已发送取消指令')
                            },
                          },
                          '中止战役',
                        )
                      : null,
                  ),
                ),
                camp.summary?.ab_lift
                  ? h(
                      'div',
                      {
                        style: {
                          marginTop: '10px',
                          padding: '8px 10px',
                          borderRadius: '8px',
                          border: '1px solid var(--ts-border)',
                          background: 'color-mix(in srgb, var(--ts-brand) 8%, transparent)',
                          fontSize: '12px',
                          display: 'flex',
                          gap: '14px',
                          flexWrap: 'wrap',
                          alignItems: 'center',
                        },
                      },
                      h(
                        'span',
                        { className: `a-train-studio-badge ${camp.summary.ab_lift.verdict === 'IMPROVED' ? 'ok' : camp.summary.ab_lift.verdict === 'REGRESSED' ? 'danger' : 'info'}` },
                        `A/B 对照: ${camp.summary.ab_lift.verdict}`,
                      ),
                      h('span', null, `留出均分 ${camp.summary.ab_lift.pre_avg_score} → ${camp.summary.ab_lift.post_avg_score} (${camp.summary.ab_lift.delta_score >= 0 ? '+' : ''}${camp.summary.ab_lift.delta_score})`),
                      camp.summary.ab_lift.gt_total > 0
                        ? h('span', null, `GT单测 ${camp.summary.ab_lift.pre_gt_passed}/${camp.summary.ab_lift.gt_total} → ${camp.summary.ab_lift.post_gt_passed}/${camp.summary.ab_lift.gt_total}`)
                        : null,
                      h('span', null, `耗时 ${camp.summary.ab_lift.pre_avg_elapsed_s}s → ${camp.summary.ab_lift.post_avg_elapsed_s}s (${camp.summary.ab_lift.speedup_pct >= 0 ? '提速' : '变慢'} ${Math.abs(camp.summary.ab_lift.speedup_pct)}%)`),
                    )
                  : null,
                runs.length > 0
                  ? h(
                      'table',
                      { className: 'a-train-studio-table', style: { marginTop: '10px' } },
                      h('thead', null, h('tr', null, h('th', null, '阶段'), h('th', null, 'Commit'), h('th', null, '参赛者'), h('th', null, '耗时/改码'), h('th', null, '文件'), h('th', null, '编译'), h('th', null, 'GT单测'), h('th', null, '得分'))),
                      h(
                        'tbody',
                        null,
                        runs.map((r) =>
                          h(
                            'tr',
                            {
                              style: { cursor: 'pointer', background: r.id === state.selectedRunId ? 'color-mix(in srgb, var(--ts-brand) 10%, transparent)' : '' },
                              onClick: () => selectRun(r.id),
                            },
                            h('td', null, h('span', { className: 'a-train-studio-badge' }, r.phase)),
                            h('td', { style: { fontFamily: 'var(--ts-mono)' } }, r.commit_sha),
                            h('td', null, r.contender_label),
                            h('td', null, `${r.elapsed_s}s / ${r.pure_coding_s ?? '-'}s`),
                            h('td', null, `${(r.matched_files || []).length}/${(r.matched_files || []).length + (r.missed_files || []).length}`),
                            h('td', null, r.compile_ok === null ? '-' : h('span', { className: `a-train-studio-badge ${r.compile_ok ? 'ok' : 'warn'}` }, r.compile_ok ? 'PASS' : 'FAIL')),
                            h('td', null, r.gt_test_ok === null || r.gt_test_ok === undefined ? '-' : h('span', { className: `a-train-studio-badge ${r.gt_test_ok ? 'ok' : 'danger'}` }, r.gt_test_ok ? 'PASS' : 'FAIL')),
                            h('td', { style: { fontWeight: '700', color: 'var(--ts-brand)' } }, r.status === 'completed' ? r.score : r.status),
                          ),
                        ),
                      ),
                    )
                  : null,
              ),
              rd
                ? h(
                    'div',
                    { className: 'a-train-studio-card', style: { display: 'flex', flexDirection: 'column', gap: '10px' } },
                    h(
                      'div',
                      { style: { display: 'flex', justifyContent: 'space-between', alignItems: 'center', flexWrap: 'wrap', gap: '8px' } },
                      h('div', { style: { fontWeight: '700' } }, `错题复盘 · ${rd.commit_sha} (${rd.contender_label}) · ${rd.score}/100`),
                      h(
                        'button',
                        {
                          className: 'a-train-studio-btn sm',
                          onClick: () =>
                            composeToTrainer(
                              `请用 train-studio 的 dojo_get_run(run_id="${rd.id}") 深度复盘这场训练（${rd.commit_sha}，得分 ${rd.score}），分析短板并决定是否补充进化基因。`,
                            ),
                        },
                        '发给训练师深度复盘',
                      ),
                    ),
                    h('div', { style: { fontSize: '12.5px' } }, h('strong', null, '评审结论：'), rd.judge?.correctness_summary || '-'),
                    h('div', { style: { fontSize: '12px', color: 'var(--ts-muted-fg)' } }, h('strong', null, '效率诊断：'), rd.judge?.efficiency_notes || '-'),
                    (rd.judge?.gaps || []).length
                      ? h(
                          'div',
                          null,
                          h('div', { style: { fontWeight: '600', color: 'var(--ts-warn)', marginBottom: '4px' } }, '差距与改进点'),
                          h('ul', { style: { margin: '0 0 0 18px', padding: 0 } }, rd.judge.gaps.map((g) => h('li', null, g))),
                        )
                      : null,
                    h(
                      'div',
                      { className: 'a-train-studio-grid-2' },
                      h('div', null, h('div', { className: 'a-train-studio-kpi-label', style: { marginBottom: '4px' } }, 'Agent 实际产出 Diff'), h('pre', { className: 'a-train-studio-pre' }, rd.agent_diff || '（无改动）')),
                      h('div', null, h('div', { className: 'a-train-studio-kpi-label', style: { marginBottom: '4px' } }, 'Ground Truth 参考 Diff'), h('pre', { className: 'a-train-studio-pre' }, rd.gt_diff || '（空）')),
                    ),
                  )
                : null,
              logs.length > 0
                ? h(
                    'div',
                    { className: 'a-train-studio-card' },
                    h('div', { style: { fontWeight: '700', marginBottom: '6px' } }, '实时执行日志'),
                    h(
                      'pre',
                      { className: 'a-train-studio-pre', style: { maxHeight: '180px' } },
                      logs.map((l) => `[${fmtTime(l.ts)}] [${l.level.toUpperCase()}] ${l.message}`).join('\n'),
                    ),
                  )
                : null,
            ],
      ),
    )
  }

  function renderGenes() {
    const profile = state.agentProfile
    const genes = profile?.genes || []
    const agents = state.agentsData.agents || []

    return h(
      'div',
      { style: { display: 'flex', flexDirection: 'column', gap: '12px' } },
      h(
        'div',
        { className: 'a-train-studio-card', style: { display: 'flex', alignItems: 'center', justifyContent: 'space-between', flexWrap: 'wrap', gap: '10px' } },
        h('div', { style: { fontWeight: '700' } }, '智能体进化基因库 & GUIDE.md 活手册'),
        h(
          'select',
          {
            className: 'a-train-studio-select',
            style: { width: '260px' },
            value: state.selectedAgentId,
            onChange: async (e) => {
              state.selectedAgentId = e.target.value
              state.agentProfile = await rpc('dojo_agent_profile', { agent_id: state.selectedAgentId }).catch(() => null)
              render()
            },
          },
          agents.map((a) => h('option', { value: a.id }, `${a.name} (${a.id})`)),
        ),
      ),
      h(
        'div',
        { className: 'a-train-studio-card' },
        h('div', { style: { fontWeight: '700', marginBottom: '8px' } }, `道场沉淀的 Autonomy v3 基因 (${genes.length})`),
        genes.length === 0
          ? h('div', { style: { color: 'var(--ts-muted-fg)' } }, '该智能体尚无通过训练道场沉淀的关联基因。')
          : h(
              'table',
              { className: 'a-train-studio-table' },
              h('thead', null, h('tr', null, h('th', null, '基因标题 / 来源'), h('th', null, '类型'), h('th', null, '状态'), h('th', null, '注入/正负命中'), h('th', null, '操作'))),
              h(
                'tbody',
                null,
                genes.map((g) =>
                  h(
                    'tr',
                    null,
                    h('td', null, h('div', { style: { fontWeight: '600' } }, g.title), h('div', { style: { fontSize: '11px', color: 'var(--ts-muted-fg)', marginTop: '2px' } }, g.content_markdown)),
                    h('td', null, h('span', { className: 'a-train-studio-badge' }, g.action)),
                    h('td', null, statusBadge(g.live_status || g.status)),
                    h('td', { style: { fontFamily: 'var(--ts-mono)', fontSize: '11.5px', whiteSpace: 'nowrap' } }, `${g.inject_count} / +${g.positive_hits} -${g.negative_hits}`),
                    h(
                      'td',
                      null,
                      (g.live_status || g.status) === 'active'
                        ? h('button', { className: 'a-train-studio-btn sm danger', onClick: () => handleRollbackGene(g.gene_id) }, '安全回滚')
                        : h('span', { style: { color: 'var(--ts-muted-fg)', fontSize: '11px' } }, '已撤回'),
                    ),
                  ),
                ),
              ),
            ),
      ),
      h(
        'div',
        { className: 'a-train-studio-card' },
        h('div', { style: { fontWeight: '700', marginBottom: '6px' } }, `当前生效的 GUIDE.md（_ai/guides/${state.selectedAgentId || '_'}.md）`),
        h('pre', { className: 'a-train-studio-pre' }, profile?.guide_markdown || '（该智能体尚未生成专属 GUIDE.md）'),
      ),
    )
  }

  function render() {
    root.innerHTML = ''
    const runningCount = state.overview?.totals?.running_campaigns || 0

    root.appendChild(
      h(
        'div',
        { className: 'a-train-studio-header' },
        h(
          'div',
          { className: 'a-train-studio-brand' },
          h('span', { style: { color: 'var(--ts-brand)' } }, '⚡'),
          h('span', null, '智能体训练道场 · Train Studio'),
          runningCount > 0 ? h('span', { className: 'a-train-studio-badge info' }, `进行中 ${runningCount}`) : h('span', { className: 'a-train-studio-badge ok' }, '沙箱隔离就绪'),
        ),
        h(
          'div',
          { style: { display: 'flex', gap: '8px', alignItems: 'center' } },
          h(
            'button',
            {
              className: 'a-train-studio-btn primary',
              onClick: () =>
                composeToTrainer(
                  `请让智能体训练师 (agent-trainer) 使用 train-studio 对 ${state.selectedAgentId || '目标项目负责人'} 自动扫描仓库挑选 3 道基线可离线编译通过的多样化历史 Commit 开展特训进化，并留出 1 道新题验收汇报成长曲线。`,
                ),
            },
            '召唤训练师自动特训',
          ),
          h('button', { className: 'a-train-studio-btn', onClick: () => loadAll() }, '刷新'),
        ),
      ),
    )

    const tabs = [
      ['overview', '战情总览 & 曲线'],
      ['launch', '选题开训 & PK'],
      ['inspect', '战役实况 & 错题 Diff'],
      ['genes', '进化基因库 & 回滚'],
    ]
    root.appendChild(
      h(
        'div',
        { className: 'a-train-studio-tabs' },
        tabs.map(([id, label]) =>
          h(
            'button',
            {
              className: `a-train-studio-tab ${state.tab === id ? 'active' : ''}`,
              onClick: () => {
                state.tab = id
                render()
              },
            },
            label,
          ),
        ),
      ),
    )

    const body = h('div', { className: 'a-train-studio-body' })
    if (state.tab === 'overview') body.appendChild(renderOverview())
    else if (state.tab === 'launch') body.appendChild(renderLaunch())
    else if (state.tab === 'inspect') body.appendChild(renderInspect())
    else if (state.tab === 'genes') body.appendChild(renderGenes())
    root.appendChild(body)

    if (state.toast) {
      root.appendChild(h('div', { className: 'a-train-studio-toast' }, state.toast))
    }
  }

  render()
  loadAll()
  pollTimer = setInterval(refreshActiveCampaign, 4000)

  return () => {
    destroyed = true
    clearInterval(pollTimer)
    clearTimeout(toastTimer)
  }
}
