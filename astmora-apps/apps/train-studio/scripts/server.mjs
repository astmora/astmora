/**
 * Astmora Train Studio — Official Managed HTTP/RPC Service (`scripts/server.mjs`)
 *
 * Zero external npm dependencies. Exposes:
 * - `GET  /health`   L2 health check
 * - `POST /rpc`      Unified RPC for Native UI, `app_call`, and `astmora app call train-studio`
 */

import fs from 'node:fs'
import http from 'node:http'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

import { DojoRunner, httpJson } from './runner.mjs'
import { DgmGoalManager, KernelAutopilot, getKernelStatus, purifyGenes, verifyKernelGates } from './kernel_evolver.mjs'
import { TrainStudioStore } from './store.mjs'

function parseCliArgs(argv) {
  const out = { port: 0, dataDir: '' }
  for (let i = 0; i < argv.length; i += 1) {
    const a = argv[i]
    if (a === '--port' && argv[i + 1]) {
      out.port = Number.parseInt(argv[i + 1], 10) || 0
      i += 1
    } else if (a.startsWith('--port=')) {
      out.port = Number.parseInt(a.slice(7), 10) || 0
    } else if (a === '--data-dir' && argv[i + 1]) {
      out.dataDir = argv[i + 1]
      i += 1
    } else if (a.startsWith('--data-dir=')) {
      out.dataDir = a.slice(11)
    }
  }
  return out
}

function readRuntimeEnv() {
  const cli = parseCliArgs(process.argv.slice(2))
  const appId = String(process.env.ASTMORA_APP_ID || process.env.ASTMORA_PLUGIN_ID || 'train-studio').trim()
  const serverUrl = String(process.env.ASTMORA_SERVER_URL || 'http://127.0.0.1:8000').replace(/\/+$/, '')
  const workspaceRoot =
    String(process.env.ASTMORA_WORKSPACE_ROOT || '').trim() ||
    path.join(String(process.env.ASTMORA_ROOT || path.join(os.homedir(), 'ai-workbench')), 'workspace')
  const port = cli.port || Number(process.env.ASTMORA_APP_PORT || process.env.ASTMORA_PLUGIN_PORT || 0) || 18940
  const dataDir =
    cli.dataDir ||
    process.env.ASTMORA_APP_DATA_DIR ||
    process.env.ASTMORA_PLUGIN_DATA_DIR ||
    path.join(os.tmpdir(), 'astmora-train-studio')
  return { appId, serverUrl, workspaceRoot, port, dataDir }
}

function sendJson(res, statusCode, payload) {
  const body = JSON.stringify(payload)
  res.writeHead(statusCode, {
    'content-type': 'application/json; charset=utf-8',
    'content-length': Buffer.byteLength(body),
    'cache-control': 'no-store',
  })
  res.end(body)
}

async function readJsonBody(req, maxBytes = 8 * 1024 * 1024) {
  const chunks = []
  let total = 0
  for await (const chunk of req) {
    const b = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk)
    total += b.length
    if (total > maxBytes) throw new Error('Request body too large')
    chunks.push(b)
  }
  const raw = Buffer.concat(chunks).toString('utf8').trim()
  return raw ? JSON.parse(raw) : {}
}

const RPC_METHOD_SPECS = [
  {
    name: 'dojo_overview',
    description: '获取训练道场全局战绩总览、按智能体聚合指标与最近训练/PK 场次',
    required: [],
  },
  {
    name: 'dojo_list_agents',
    description: '列出 Astmora 所有智能体（含工作区/绑定设备/是否有 GUIDE.md）、Mesh 在线设备与可用 PK 对手',
    required: [],
  },
  {
    name: 'dojo_agent_profile',
    description: '查看指定智能体的历史成长曲线（得分/耗时/召回率）、GUIDE.md 进化条款、热记忆与道场关联基因',
    required: ['agent_id'],
  },
  {
    name: 'dojo_scan_commits',
    description: '扫描本地或远端 Mesh 设备的 Git 仓库，按技能标签（XML/SQL、并发/安全、单测、多模块）与难度分类候选 Commit，自动标记已练提交',
    required: ['repo_path'],
  },
  {
    name: 'dojo_precheck_baseline',
    description: '在临时沙箱预检指定 Commit 的父版本 (<sha>^) 能否离线通过编译校验并自动清理沙箱；耗时较长的远端编译会返回 status=running 与 precheck_id，再传 precheck_id 轮询即可',
    required: [],
  },
  {
    name: 'dojo_start_campaign',
    description: '启动异步全自动训练 / A/B 前后留出对照 / PK 战役（支持 Monorepo 分栈构建、前端 node_modules 软链、SWE-bench GT 单测 Fail→Pass 验真、基因语义去重、eval_commits 多题与 ab_baseline 对照）',
    required: ['agent_id', 'repo_path'],
  },
  {
    name: 'dojo_list_campaigns',
    description: '列出所有训练与 PK 战役列表（含进度与平均分）',
    required: [],
  },
  {
    name: 'dojo_get_campaign',
    description: '查看战役详情、全部训练/PK 场次与实时执行日志流',
    required: ['campaign_id'],
  },
  {
    name: 'dojo_cancel_campaign',
    description: '取消运行中的训练战役并触发沙箱回收',
    required: ['campaign_id'],
  },
  {
    name: 'dojo_get_run',
    description: '查看单场训练/PK 完整详情（盲测任务单、Ground Truth vs Agent Diff、评审明细、编译日志、安全审计与沉淀基因）',
    required: ['run_id'],
  },
  {
    name: 'dojo_commit_gene',
    description: '通过 Astmora 原生 Autonomy v3 引擎写入一条通用进化基因（guide_clause 或 memory_rule）并登记到道场基因库',
    required: ['agent_id', 'title', 'content_markdown'],
  },
  {
    name: 'dojo_rollback_gene',
    description: '一键回滚指定进化基因（调用 Astmora 原生 /api/autonomy/genes/{id}/rollback）',
    required: ['gene_id'],
  },
  {
    name: 'dojo_delete_campaign',
    description: '删除指定战役及其关联的历史记录',
    required: ['campaign_id'],
  },
  {
    name: 'dojo_purify_genes',
    description: '基因自净化（减法淘汰）：按作用域聚类去重冗余基因、退役已被内核根治提案替代的 L1 临时补丁（支持 dry_run 预览）',
    required: [],
  },
  {
    name: 'dojo_kernel_status',
    description: '查看 Astmora 内核当前运行槽位、宪法校验锁 (sealed_graders.sha256)、待办内核进化提案与全平台基因卫生度',
    required: [],
  },
  {
    name: 'dojo_verify_kernel',
    description: '运行内核自进化 4 重宪法门禁（Gate0 宪法锁与禁改路径检查 → Gate1 cargo test → Gate2 12场景 kernel_bench → Gate3 可选蓝绿槽位部署）',
    required: [],
  },
  {
    name: 'dojo_autopilot_kernel',
    description: '无人值守内核自进化施工器：读取低风险内核提案 → 创建隔离 git worktree → 派临时内核工程师修 Rust 源码与单测 → 过 4 重宪法门禁 → 分离式蓝绿切槽上线（异常自动回滚）并退役被替代的 L1 基因',
    required: [],
  },
  {
    name: 'dojo_get_kernel_job',
    description: '查看指定内核自进化任务状态、改动文件、4 重门禁明细、补丁路径与上线槽位',
    required: ['job_id'],
  },
  {
    name: 'dojo_list_kernel_jobs',
    description: '列出历史与进行中的内核自进化任务列表',
    required: [],
  },
  {
    name: 'dojo_flywheel_patrol',
    description: '一键执行完整飞轮巡航：全平台基因自净化 + 活跃仓库新增单测提交增量特训（退化自动回滚）+ 低风险内核提案自动巡检/接棒',
    required: [],
  },
  {
    name: 'dojo_start_kernel_goal',
    description: '启动目标驱动的无人值守 DGM 连续自进化（支持内核代码进化与免编译增益插件进化 plugin_target；脱离服务端独立运行，并行 Fixer/Explorer/Pruner 变异 → 密封盲测淘汰 → 达标或平台期自动停机并出终考战报）',
    required: [],
  },
  {
    name: 'dojo_get_kernel_goal',
    description: '查看指定内核目标自进化战役的实时进度、达尔文变体谱系树（Archive）、变体尝试明细与对手基线',
    required: ['goal_id'],
  },
  {
    name: 'dojo_list_kernel_goals',
    description: '列出历史与进行中的内核目标自进化战役',
    required: [],
  },
  {
    name: 'dojo_cancel_kernel_goal',
    description: '安全取消进行中的内核目标自进化战役',
    required: ['goal_id'],
  },
  {
    name: 'dojo_check_plugin_canaries',
    description: '巡检所有灰度上线中的冠军插件遥测表现：退化则秒级原子回滚备份，稳定达标则自动转正毕业',
    required: [],
  },
  {
    name: 'dojo_harvest_live_regressions',
    description: '从线上 skill_telemetry 与 friction_events 脱敏蒸馏劣化插件与摩擦样本至 DGM 回归集，识别可自动触发免编译进化的插件目标',
    required: [],
  },
]

export async function createTrainStudioRuntime(overrides = {}) {
  const env = { ...readRuntimeEnv(), ...overrides }
  const dbPath = path.join(env.dataDir, 'train-studio.db')
  const store = new TrainStudioStore(dbPath)
  const runner = new DojoRunner({
    serverUrl: env.serverUrl,
    workspaceRoot: env.workspaceRoot,
    store,
  })
  const autopilot = new KernelAutopilot({
    serverUrl: env.serverUrl,
    dataDir: env.dataDir,
    store,
    runner,
  })
  const dgmGoals = new DgmGoalManager()

  const rpcHandlers = {
    async 'rpc.methods'() {
      return { ok: true, methods: RPC_METHOD_SPECS }
    },

    async dojo_overview() {
      const ov = store.getOverview()
      const campaigns = store.listCampaigns({ limit: 12 })
      const genes = store.listGeneLinks('', 30)
      return { ok: true, ...ov, campaigns, genes }
    },

    async dojo_list_agents() {
      const [agRes, devRes, modelRes] = await Promise.all([
        httpJson('GET', `${env.serverUrl}/api/agent`, undefined, { timeoutMs: 10000 }).catch(() => ({ ok: false, data: {} })),
        httpJson('GET', `${env.serverUrl}/api/mesh/nodes`, undefined, { timeoutMs: 10000 }).catch(() => ({ ok: false, data: {} })),
        httpJson('GET', `${env.serverUrl}/api/llm/catalog`, undefined, { timeoutMs: 10000 }).catch(() => ({ ok: false, data: {} })),
      ])
      const rawAgents = Array.isArray(agRes.data) ? agRes.data : agRes.data?.agents || []
      const agents = rawAgents
        .filter((a) => !a.archived)
        .map((a) => {
          const guide = runner.readCurrentGuide(a.id)
          const clauses = guide
            .split(/\r?\n/)
            .filter((l) => l.trim().startsWith('- **'))
            .length
          return {
            id: a.id,
            name: a.name || a.id,
            category: a.category || 'general',
            workspace: a.workspace || '',
            device_id: a.device_id || 'local',
            device_name: a.device_name || '本机',
            is_hub: Boolean(a.is_hub),
            has_guide: Boolean(guide),
            guide_clauses: clauses,
          }
        })
      const rawNodes = Array.isArray(devRes.data) ? devRes.data : devRes.data?.nodes || []
      const devices = rawNodes.map((n) => ({
        node_id: n.node_id || n.id || '',
        name: n.name || n.hostname || n.node_id || '',
        os: n.os || n.platform || '',
        online: Boolean(n.online),
        acp_agents: Array.isArray(n.capabilities?.acp_agents) ? n.capabilities.acp_agents : [],
      }))
      const rawModels = Array.isArray(modelRes.data?.api_models)
        ? modelRes.data.api_models
        : Array.isArray(modelRes.data?.models)
          ? modelRes.data.models
          : []
      const models = rawModels
        .filter((m) => m && m.enabled !== false)
        .map((m) => m.id || m.name)
        .filter(Boolean)
      if (!models.length) models.push('DeepSeek-Flash', 'glm-5-turbo')
      return {
        ok: true,
        agents,
        devices,
        models,
        pk_presets: [
          { id: 'acp:grok/grok-4.7-build-fast', label: 'Grok Build (grok-4.7-build-fast)' },
          { id: 'acp:codex', label: 'Codex CLI (ACP)' },
          { id: 'acp:claude', label: 'Claude Code (ACP)' },
          { id: 'api:DeepSeek-Flash', label: '白板 DeepSeek-Flash (无进化基线)' },
        ],
      }
    },

    async dojo_agent_profile(params = {}) {
      const agentId = String(params.agent_id || '').trim()
      if (!agentId) throw new Error('缺少必填参数 agent_id')
      const [agRes, geneRes] = await Promise.all([
        httpJson('GET', `${env.serverUrl}/api/agent/${encodeURIComponent(agentId)}`, undefined, { timeoutMs: 10000 }).catch(() => ({ ok: false, data: {} })),
        httpJson('GET', `${env.serverUrl}/api/autonomy/genes`, undefined, { timeoutMs: 10000 }).catch(() => ({ ok: false, data: {} })),
      ])
      const runs = store.listRunsByAgent(agentId, Number(params.limit) || 50)
      const chronological = [...runs].filter((r) => r.status === 'completed').reverse()
      const curve = chronological.map((r, idx) => ({
        index: idx + 1,
        run_id: r.id,
        phase: r.phase,
        commit_sha: r.commit_sha,
        score: r.score,
        elapsed_s: r.elapsed_s,
        pure_coding_s: r.pure_coding_s,
        file_recall_pct: Math.round(r.file_recall * 100),
        started_at: r.started_at,
      }))
      const linkedGenes = store.listGeneLinks(agentId, 60)
      const allLiveGenes = Array.isArray(geneRes.data?.genes) ? geneRes.data.genes : []
      const liveGenesMap = new Map(allLiveGenes.map((g) => [g.gene_id, g]))
      const seenGeneIds = new Set()
      const genes = linkedGenes.map((lg) => {
        seenGeneIds.add(lg.gene_id)
        const live = liveGenesMap.get(lg.gene_id)
        return {
          ...lg,
          live_status: live?.status || lg.status,
          inject_count: live?.inject_count || 0,
          positive_hits: live?.positive_hits || 0,
          negative_hits: live?.negative_hits || 0,
        }
      })
      const targetScope = `agent:${agentId}`
      for (const live of allLiveGenes) {
        if (!live?.gene_id || seenGeneIds.has(live.gene_id)) continue
        if (live.target_scope !== targetScope) continue
        genes.push({
          gene_id: live.gene_id,
          campaign_id: '',
          run_id: '',
          agent_id: agentId,
          commit_sha: '',
          action: live.kind || 'guide_clause',
          title: live.title || live.gene_id,
          summary: live.summary || '',
          content_markdown: live.content_markdown || '',
          status: live.status || 'active',
          live_status: live.status || 'active',
          inject_count: live.inject_count || 0,
          positive_hits: live.positive_hits || 0,
          negative_hits: live.negative_hits || 0,
          created_at: live.created_at || '',
        })
      }
      return {
        ok: true,
        agent: agRes.data?.agent || { id: agentId },
        hot_memory: agRes.data?.hot_memory || '',
        guide_markdown: runner.readCurrentGuide(agentId),
        runs,
        curve,
        genes,
      }
    },

    async dojo_scan_commits(params = {}) {
      const repoPath = String(params.repo_path || '').trim()
      if (!repoPath) throw new Error('缺少必填参数 repo_path')
      return await runner.scanCommits({
        repoPath,
        deviceId: String(params.device_id || ''),
        agentId: String(params.agent_id || ''),
        limit: Number(params.limit) || 40,
        minFiles: Number(params.min_files) || 2,
        maxFiles: Number(params.max_files) || 12,
      })
    },

    async dojo_precheck_baseline(params = {}) {
      const precheckId = String(params.precheck_id || '').trim()
      const repoPath = String(params.repo_path || '').trim()
      const commitSha = String(params.commit_sha || '').trim()
      if (!precheckId && (!repoPath || !commitSha)) {
        throw new Error('缺少必填参数 repo_path / commit_sha（或传 precheck_id 轮询已有预检）')
      }
      return await runner.precheckBaselineOrPoll({
        precheckId,
        repoPath,
        commitSha,
        deviceId: String(params.device_id || ''),
        arenaDir: String(params.arena_dir || ''),
        buildPreset: String(params.build_preset || 'auto'),
        verifyCmd: String(params.verify_cmd || ''),
        waitMs: params.wait_ms !== undefined ? Number(params.wait_ms) : 18000,
      })
    },

    async dojo_start_campaign(params = {}) {
      const agentId = String(params.agent_id || '').trim()
      const repoPath = String(params.repo_path || '').trim()
      if (!agentId || !repoPath) throw new Error('缺少必填参数 agent_id 或 repo_path')
      const campaign = runner.startCampaignAsync(params)
      return { ok: true, campaign }
    },

    async dojo_list_campaigns(params = {}) {
      const campaigns = store.listCampaigns({
        agentId: String(params.agent_id || ''),
        status: String(params.status || ''),
        limit: Number(params.limit) || 30,
      })
      return { ok: true, campaigns }
    },

    async dojo_get_campaign(params = {}) {
      const id = String(params.campaign_id || '').trim()
      if (!id) throw new Error('缺少必填参数 campaign_id')
      const campaign = store.getCampaign(id)
      if (!campaign) return { ok: false, error: `战役不存在: ${id}` }
      const runs = store.listRunsByCampaign(id)
      const logs = store.listLogs(id, Number(params.log_limit) || 150)
      return { ok: true, campaign, runs, logs }
    },

    async dojo_cancel_campaign(params = {}) {
      const id = String(params.campaign_id || '').trim()
      if (!id) throw new Error('缺少必填参数 campaign_id')
      return runner.cancelCampaign(id)
    },

    async dojo_get_run(params = {}) {
      const id = String(params.run_id || '').trim()
      if (!id) throw new Error('缺少必填参数 run_id')
      const run = store.getRun(id, true)
      if (!run) return { ok: false, error: `训练记录不存在: ${id}` }
      return { ok: true, run }
    },

    async dojo_commit_gene(params = {}) {
      const agentId = String(params.agent_id || '').trim()
      const title = String(params.title || '').trim()
      const content = String(params.content_markdown || '').trim()
      if (!agentId || !title || !content) {
        throw new Error('缺少必填参数 agent_id / title / content_markdown')
      }
      return await runner.commitGene(agentId, params, {
        campaignId: String(params.campaign_id || ''),
        runId: String(params.run_id || ''),
        commitSha: String(params.commit_sha || ''),
      })
    },

    async dojo_rollback_gene(params = {}) {
      const geneId = String(params.gene_id || '').trim()
      if (!geneId) throw new Error('缺少必填参数 gene_id')
      return await runner.rollbackGene(geneId)
    },

    async dojo_delete_campaign(params = {}) {
      const id = String(params.campaign_id || '').trim()
      if (!id) throw new Error('缺少必填参数 campaign_id')
      runner.cancelCampaign(id)
      return { ok: true, ...store.deleteCampaign(id) }
    },

    async dojo_purify_genes(params = {}) {
      return await purifyGenes({
        serverUrl: env.serverUrl,
        store,
        agentId: String(params.agent_id || '').trim(),
        dryRun: params.dry_run !== false,
        similarityThreshold: params.similarity_threshold !== undefined ? Number(params.similarity_threshold) : 0.55,
        explicitRetireIds: Array.isArray(params.explicit_retire_ids) ? params.explicit_retire_ids : [],
      })
    },

    async dojo_kernel_status(params = {}) {
      return await getKernelStatus({
        serverUrl: env.serverUrl,
        repoRoot: String(params.repo_root || '').trim(),
      })
    },

    async dojo_verify_kernel(params = {}) {
      return await verifyKernelGates({
        repoRoot: String(params.repo_root || '').trim(),
        testFilter: String(params.test_filter || '').trim(),
        runKernelBench: params.run_kernel_bench !== false,
        deploySlot: Boolean(params.deploy_slot),
        deployTag: String(params.deploy_tag || 'kernel-evo').trim(),
      })
    },

    async dojo_autopilot_kernel(params = {}) {
      return await autopilot.startAutopilotJob(params)
    },

    async dojo_get_kernel_job(params = {}) {
      const id = String(params.job_id || '').trim()
      if (!id) throw new Error('缺少必填参数 job_id')
      const job = store.getKernelJob(id)
      if (!job) return { ok: false, error: `内核进化任务不存在: ${id}` }
      return { ok: true, job }
    },

    async dojo_list_kernel_jobs(params = {}) {
      return { ok: true, jobs: store.listKernelJobs(Number(params.limit) || 30) }
    },

    async dojo_flywheel_patrol(params = {}) {
      return await autopilot.runFlywheelPatrol({
        purify: params.purify !== false,
        watchProjects: Array.isArray(params.watch_projects) ? params.watch_projects : [],
        autoTrain: Boolean(params.auto_train),
        autoEvolveKernel: Boolean(params.auto_evolve_kernel),
        promoteKernel: Boolean(params.promote_kernel),
        autoEvolvePlugins: Boolean(params.auto_evolve_plugins),
        liveDbPath: String(params.live_db_path || ''),
        dgmGoals,
        model: String(params.model || 'DeepSeek-Flash'),
      })
    },

    async dojo_start_kernel_goal(params = {}) {
      return dgmGoals.startGoal(params)
    },

    async dojo_get_kernel_goal(params = {}) {
      const id = String(params.goal_id || '').trim()
      if (!id) throw new Error('缺少必填参数 goal_id')
      return dgmGoals.getGoal(id)
    },

    async dojo_list_kernel_goals(params = {}) {
      return dgmGoals.listGoals(Number(params.limit) || 20)
    },

    async dojo_cancel_kernel_goal(params = {}) {
      const id = String(params.goal_id || '').trim()
      if (!id) throw new Error('缺少必填参数 goal_id')
      return dgmGoals.cancelGoal(id)
    },

    async dojo_check_plugin_canaries(params = {}) {
      return dgmGoals.checkPluginCanaries({
        liveDbPath: String(params.live_db_path || ''),
        minRolloutRuns: Number(params.min_rollout_runs) || 4,
        graduateRuns: Number(params.graduate_runs) || 8,
        maxFailRate: Number(params.max_fail_rate) || 0.25,
        maxAvgLatencyMs: Number(params.max_avg_latency_ms) || 5000,
      })
    },

    async dojo_harvest_live_regressions(params = {}) {
      return dgmGoals.harvestLiveRegressions({
        liveDbPath: String(params.live_db_path || ''),
        lookbackDays: Number(params.lookback_days) || 7,
      })
    },
  }

  const appServer = http.createServer(async (req, res) => {
    try {
      const url = new URL(req.url || '/', 'http://127.0.0.1')
      if (req.method === 'GET' && url.pathname === '/health') {
        sendJson(res, 200, {
          ok: true,
          app: 'train-studio',
          version: '1.3.0',
          activeCampaigns: runner.activeCampaigns.size,
          dbPath,
        })
        return
      }
      if (req.method === 'POST' && url.pathname === '/rpc') {
        const body = await readJsonBody(req)
        const methodName = String(body.method || '').trim()
        const params = body.params && typeof body.params === 'object' ? body.params : {}
        const handler = rpcHandlers[methodName]
        if (!handler) {
          sendJson(res, 404, { ok: false, error: `未知 RPC 方法: ${methodName}` })
          return
        }
        const result = await handler(params)
        sendJson(res, 200, result)
        return
      }
      sendJson(res, 404, { ok: false, error: 'Not Found' })
    } catch (err) {
      sendJson(res, 500, { ok: false, error: err?.message || String(err) })
    }
  })

  await new Promise((resolve, reject) => {
    appServer.once('error', reject)
    appServer.listen(env.port, '127.0.0.1', () => {
      appServer.off('error', reject)
      resolve()
    })
  })
  const addr = appServer.address()
  const appPort = typeof addr === 'object' && addr ? addr.port : env.port

  const close = async () => {
    await new Promise((resolve) => appServer.close(() => resolve()))
    store.close()
  }

  return { appServer, appPort, store, runner, rpcHandlers, close }
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === path.resolve(fileURLToPath(import.meta.url))
if (isMain) {
  createTrainStudioRuntime()
    .then((rt) => {
      const shutdown = async () => {
        await rt.close()
        process.exit(0)
      }
      process.once('SIGTERM', shutdown)
      process.once('SIGINT', shutdown)
      process.stderr.write(`[train-studio] service=127.0.0.1:${rt.appPort}\n`)
    })
    .catch((err) => {
      process.stderr.write(`[train-studio] startup failed: ${err?.stack || err}\n`)
      process.exit(1)
    })
}
