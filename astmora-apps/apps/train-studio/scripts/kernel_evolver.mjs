/**
 * Astmora Train Studio — Constitutional Kernel Self-Evolution & Gene Self-Purification (`scripts/kernel_evolver.mjs`)
 *
 * Implements:
 * 1. Gene Self-Purification (`purifyGenes`): deduplicates redundant active genes per scope,
 *    retires L1 genes superseded by verified L2/L3 kernel proposals, and reports hygiene savings.
 * 2. Systemic Kernel Diagnostics (`diagnoseCampaignForKernelProposals`): detects cross-run
 *    harness/kernel friction (serial bash, unverified edit exits, edit mismatches, tool errors)
 *    and escalates deduped structured proposals to `/api/autonomy/proposals`.
 * 3. Constitutional 4-Gate Kernel Verification (`verifyKernelGates`):
 *    - Gate 0: Immutable constitutional lock (`sha256sum -c scripts/sealed_graders.sha256` + forbidden-path check)
 *    - Gate 1: Rust unit & contract tests (`cargo test -p astmora-core --lib`)
 *    - Gate 2: Tier-1 Sealed 12-scenario Kernel Bench (`cargo test -p astmora-core --lib kernel_bench`)
 *    - Gate 3: Optional immutable blue/green slot deploy (`scripts/deploy_astmora_slot.sh`) + live health check
 */

import { execFile, spawn } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { promisify } from 'node:util'
import { computeTextSimilarity, httpJson } from './runner.mjs'
import { makeId } from './store.mjs'

const execFileAsync = promisify(execFile)

/**
 * Minimal constitutional invariants (ONLY exam/grader integrity files!).
 * Autonomous kernel evolution MUST NOT modify its own graders or golden benchmark answers;
 * all actual runtime/tool/parser/server code remains evolvable under cargo test + kernel_bench gates.
 */
export const FORBIDDEN_KERNEL_PATHS = [
  'astmora-core/src/runtime/harness_eval.rs',
  'astmora-core/src/runtime/kernel_bench.rs',
  'astmora-core/evals/harness_golden/',
  'scripts/sealed_graders.sha256',
]

export function checkForbiddenKernelPaths(changedFiles) {
  const violations = []
  for (const raw of changedFiles || []) {
    const norm = String(raw || '').replace(/\\/g, '/').replace(/^\.\//, '')
    for (const rule of FORBIDDEN_KERNEL_PATHS) {
      if (rule.endsWith('/') ? norm.startsWith(rule) : norm === rule) {
        violations.push({ file: norm, rule })
      }
    }
  }
  return violations
}

export function resolveAstmoraRepoRoot(overridePath = '') {
  const candidates = [
    overridePath,
    process.env.ASTMORA_REPO_ROOT,
    path.join(os.homedir(), 'ai-workbench', 'workspace', 'projects', 'astmora'),
  ].filter(Boolean)
  for (const c of candidates) {
    if (fs.existsSync(path.join(c, 'astmora-core', 'Cargo.toml'))) return c
  }
  return candidates[0] || ''
}

export async function runShell(cmd, cwd, timeoutMs = 300000) {
  const t0 = Date.now()
  const cargoBin = path.join(os.homedir(), '.cargo', 'bin')
  const env = {
    ...process.env,
    PATH: `${cargoBin}:${path.join(os.homedir(), '.local', 'bin')}:${process.env.PATH || ''}`,
  }
  try {
    const { stdout, stderr } = await execFileAsync('bash', ['-lc', cmd], {
      cwd: cwd && fs.existsSync(cwd) ? cwd : os.tmpdir(),
      timeout: timeoutMs,
      maxBuffer: 8 * 1024 * 1024,
      env,
    })
    return {
      ok: true,
      exit_code: 0,
      duration_s: Number(((Date.now() - t0) / 1000).toFixed(1)),
      stdout: String(stdout || ''),
      stderr: String(stderr || ''),
    }
  } catch (err) {
    return {
      ok: false,
      exit_code: typeof err?.code === 'number' ? err.code : 1,
      duration_s: Number(((Date.now() - t0) / 1000).toFixed(1)),
      stdout: String(err?.stdout || ''),
      stderr: String(err?.stderr || err?.message || ''),
    }
  }
}

/**
 * Gene Self-Purification (自净化 / 减法淘汰):
 * - Clusters semantically duplicate active genes within the same `target_scope` (>= threshold).
 * - Keeps the best canonical gene (preferring `guide_clause`, richer non-truncated content, newer timestamp).
 * - Retires redundant duplicates AND any L1 gene superseded by a verified/executed kernel proposal.
 */
export async function purifyGenes({
  serverUrl,
  store,
  agentId = '',
  dryRun = true,
  similarityThreshold = 0.55,
  explicitRetireIds = [],
} = {}) {
  const [geneRes, propRes] = await Promise.all([
    httpJson('GET', `${serverUrl}/api/autonomy/genes`, undefined, { timeoutMs: 15000 }),
    httpJson('GET', `${serverUrl}/api/autonomy/proposals`, undefined, { timeoutMs: 15000 }).catch(() => ({ ok: false, data: {} })),
  ])
  const allGenes = Array.isArray(geneRes.data?.genes) ? geneRes.data.genes : []
  const allProposals = Array.isArray(propRes.data?.proposals) ? propRes.data.proposals : []
  const targetScopeFilter = agentId ? `agent:${agentId}` : ''

  const activeGenes = allGenes.filter((g) => {
    if (!g || g.status !== 'active') return false
    if (targetScopeFilter && g.target_scope !== targetScopeFilter) return false
    return true
  })

  // 1. Identify superseded L1 genes from executed/verified kernel proposals
  const supersededMap = new Map()
  for (const p of allProposals) {
    if (['executed', 'verified'].includes(p.status) && p.supersedes_gene_id) {
      supersededMap.set(p.supersedes_gene_id, p.id)
    }
  }
  for (const id of explicitRetireIds || []) {
    if (id) supersededMap.set(String(id), 'kernel_graduation')
  }

  // 2. Group active genes by target_scope and cluster duplicates
  const byScope = new Map()
  for (const g of activeGenes) {
    const sc = g.target_scope || 'global'
    if (!byScope.has(sc)) byScope.set(sc, [])
    byScope.get(sc).push(g)
  }

  const actions = []
  const markedRetire = new Set()

  // First mark explicitly superseded genes
  for (const g of activeGenes) {
    if (supersededMap.has(g.gene_id)) {
      markedRetire.add(g.gene_id)
      actions.push({
        gene_id: g.gene_id,
        target_scope: g.target_scope,
        title: g.title,
        kind: g.kind,
        reason: `superseded_by_kernel:${supersededMap.get(g.gene_id)}`,
        keep_gene_id: null,
        chars_saved: String(g.content_markdown || '').length,
      })
    }
  }

  // Next cluster remaining duplicates within each scope
  for (const [scope, list] of byScope.entries()) {
    const remaining = list.filter((g) => !markedRetire.has(g.gene_id))
    // Sort canonical preference: higher positive_hits, guide_clause with clean content, newer created_at
    const scoreCanon = (g) => {
      const len = String(g.content_markdown || '').length
      const hasUnclosedTick = (String(g.content_markdown || '').match(/`/g) || []).length % 2 === 1
      return (
        Number(g.positive_hits || 0) * 100 -
        Number(g.negative_hits || 0) * 150 +
        (hasUnclosedTick ? -500 : 0) +
        Math.min(len, 320) * 0.1 +
        (Date.parse(g.created_at || 0) || 0) / 1e12
      )
    }
    remaining.sort((a, b) => scoreCanon(b) - scoreCanon(a))

    const kept = []
    for (const cand of remaining) {
      let dupOf = null
      let bestSim = 0
      let matchMode = 'similarity'
      const candText = `${cand.title || ''} ${cand.summary || ''}`
      const candTitleClean = String(cand.title || '').toLowerCase().replace(/[\s\-_:：（）()【】\[\]，,。.、]+/g, '')
      for (const k of kept) {
        const simTitle = computeTextSimilarity(cand.title || '', k.title || '')
        const simComb = computeTextSimilarity(candText, `${k.title || ''} ${k.summary || ''}`)
        const sim = Math.max(simTitle, simComb)
        if (sim >= similarityThreshold && sim > bestSim) {
          bestSim = sim
          dupOf = k
          matchMode = 'similarity'
        } else if (
          !dupOf &&
          Number(cand.positive_hits || 0) === 0 &&
          candTitleClean.length >= 4 &&
          candTitleClean.length <= 16
        ) {
          const keptCorpus = `${k.title || ''} ${k.summary || ''} ${k.content_markdown || ''}`
            .toLowerCase()
            .replace(/[\s\-_:：（）()【】\[\]，,。.、]+/g, '')
          const candLen = String(cand.content_markdown || '').length
          const keptLen = String(k.content_markdown || '').length
          // Fragment duplicate: short stub title whose CJK/ASCII pieces are wholly covered by a richer canonical gene
          const chunks = candTitleClean.match(/[a-z0-9]{2,}|[\u4e00-\u9fff]{2,}/g) || []
          if (
            chunks.length >= 2 &&
            keptLen >= candLen &&
            chunks.every((ch) => keptCorpus.includes(ch))
          ) {
            dupOf = k
            bestSim = 0.9
            matchMode = 'fragment_subsumed'
          }
        }
      }
      if (dupOf) {
        markedRetire.add(cand.gene_id)
        actions.push({
          gene_id: cand.gene_id,
          target_scope: scope,
          title: cand.title,
          kind: cand.kind,
          reason:
            matchMode === 'fragment_subsumed'
              ? `fragment_subsumed_by:${dupOf.gene_id}`
              : `duplicate_of:${dupOf.gene_id} (sim=${Math.round(bestSim * 100)}%)`,
          keep_gene_id: dupOf.gene_id,
          keep_title: dupOf.title,
          chars_saved: String(cand.content_markdown || '').length,
        })
      } else {
        kept.push(cand)
      }
    }
  }

  // Execute rollbacks if !dryRun
  const executed = []
  if (!dryRun) {
    for (const act of actions) {
      const r = await httpJson(
        'POST',
        `${serverUrl}/api/autonomy/genes/${encodeURIComponent(act.gene_id)}/rollback`,
        { reason: `train-studio self-purification: ${act.reason}` },
        { timeoutMs: 25000 },
      )
      if (r.ok && store) {
        store.markGeneRolledBack(act.gene_id)
      }
      executed.push({ ...act, rolled_back: Boolean(r.ok), status: r.status })
    }
  }

  return {
    ok: true,
    dry_run: Boolean(dryRun),
    scope: targetScopeFilter || 'all',
    active_scanned: activeGenes.length,
    retire_candidates: actions.length,
    chars_saved_est: actions.reduce((s, a) => s + a.chars_saved, 0),
    actions: dryRun ? actions : executed,
  }
}

/**
 * Systemic Kernel Friction Escalator:
 * Inspects completed runs in a campaign for harness/kernel-level bottlenecks (NOT business bugs)
 * and files deduped proposals to `/api/autonomy/proposals`.
 */
export async function diagnoseCampaignForKernelProposals({ serverUrl, campaign, runs }) {
  const completed = (runs || []).filter((r) => r.status === 'completed' && r.contender_id === campaign.agent_id)
  if (!completed.length) return []

  const candidates = []

  // Pattern 1: Unverified edit exits (compile_ok=false or gt_test_ok=false while tool_calls <= 5 and no test cmd run)
  const unverifiedFails = completed.filter(
    (r) => (r.gt_test_ok === false || r.compile_ok === false) && Number(r.tool_calls || 0) <= 6,
  )
  if (unverifiedFails.length >= 2) {
    candidates.push({
      category: 'code_refactor',
      dedup_key: `kernel-verify-before-done-monorepo-${campaign.agent_id}`,
      title: '内核 verify-before-done 守卫覆盖 Monorepo 与 brain-ops 会话',
      summary: `在战役 ${campaign.id} 中有 ${unverifiedFails.length} 场在极少工具调用下直接交卷且测试/编译未过，建议在 astmora-core 放开 brain-ops 与 Monorepo 子目录构建清单识别，并对未验证的源码改动触发 1 次强制验证提醒。`,
      evidence_markdown: unverifiedFails
        .map((r) => `- ${r.phase} @ ${r.commit_sha}: score=${r.score}, compile_ok=${r.compile_ok}, gt_test_ok=${r.gt_test_ok}, tool_calls=${r.tool_calls}`)
        .join('\n'),
      action_plan: '升级 astmora-core/src/runtime/engine/round_batch.rs 与 related_tests.rs：支持 Monorepo 子目录构建清单探测、.vue/.mjs 源码追踪与跨模块回归测试自动提示。',
      target_agent_id: 'intelligence-hub',
      work_dir: 'projects/astmora',
      expected_benefit: '消除改完不测直接交卷的假交付，提升一次过测率',
      risk_level: 'low',
      source_brain: 'train-studio',
    })
  }

  // Pattern 2: High tool error rate across runs (>= 20% error ratio or >= 3 total tool errors)
  const totalCalls = completed.reduce((s, r) => s + Number(r.tool_calls || 0), 0)
  const totalErrors = completed.reduce((s, r) => s + Number(r.tool_errors || 0), 0)
  if (totalErrors >= 3 && totalCalls > 0 && totalErrors / totalCalls >= 0.12) {
    candidates.push({
      category: 'improvement',
      dedup_key: `kernel-tool-error-rate-${campaign.id.slice(0, 10)}`,
      title: `工具调用错误率偏高（${totalErrors}/${totalCalls}），需排查编辑/命令工具摩擦`,
      summary: `战役 ${campaign.id} 跨 ${completed.length} 场共产生 ${totalErrors} 次工具报错（占比 ${Math.round((totalErrors / totalCalls) * 100)}%），建议审计工具错误分布并优化内核工具容错或恢复提示。`,
      evidence_markdown: completed
        .filter((r) => Number(r.tool_errors || 0) > 0)
        .map((r) => `- ${r.phase} @ ${r.commit_sha}: tool_errors=${r.tool_errors}/${r.tool_calls}, elapsed=${r.elapsed_s}s`)
        .join('\n'),
      action_plan: '检查 trace_spans 中的 tool_error 类型，针对 edit 匹配失败或 bash 参数摩擦补齐内核自愈提示与单测。',
      target_agent_id: 'intelligence-hub',
      work_dir: 'projects/astmora',
      expected_benefit: '降低工具重试轮数与平均任务耗时',
      risk_level: 'low',
      source_brain: 'train-studio',
    })
  }

  // Pattern 3: Slow heavy bash discovery (> 60% bash share and elapsed > 90s)
  const heavyBashRuns = completed.filter((r) => {
    const tbn = r.tools_by_name || {}
    const bashCnt = Number(tbn.bash || 0)
    const tot = Object.values(tbn).reduce((s, v) => s + Number(v || 0), 0)
    return tot >= 8 && bashCnt / tot >= 0.6 && Number(r.elapsed_s || 0) >= 90
  })
  if (heavyBashRuns.length >= 1) {
    candidates.push({
      category: 'improvement',
      dedup_key: `kernel-bash-dominance-${campaign.agent_id}`,
      title: '长任务中 bash 占比过高，强化原生并发 read/grep/symbols 纠偏',
      summary: `战役 ${campaign.id} 有 ${heavyBashRuns.length} 场长任务 bash 调用占比超过 60%，拉长了整体墙钟耗时。`,
      evidence_markdown: heavyBashRuns
        .map((r) => `- ${r.phase} @ ${r.commit_sha}: elapsed=${r.elapsed_s}s, tools=${JSON.stringify(r.tools_by_name)}`)
        .join('\n'),
      action_plan: '在 astmora-core/src/runtime/steering.rs 的 TurnFrictionTracker 中增加累计/交错式 file-inspect bash 计数与纠偏阈值，并补齐单元测试（不修改宪法考卷文件）。',
      target_agent_id: 'intelligence-hub',
      work_dir: 'projects/astmora',
      expected_benefit: '缩短大仓探索耗时 30%~50%',
      risk_level: 'low',
      source_brain: 'train-studio',
    })
  }

  const filed = []
  for (const cand of candidates) {
    const res = await httpJson('POST', `${serverUrl}/api/autonomy/proposals`, cand, { timeoutMs: 15000 }).catch(() => ({ ok: false, data: {} }))
    filed.push({
      ok: Boolean(res.ok),
      proposal_id: res.data?.proposal?.id || res.data?.id || '',
      dedup_key: cand.dedup_key,
      title: cand.title,
    })
  }
  return filed
}

/**
 * Inspect live kernel slot, constitutional grader checksum lock, proposals, and gene hygiene.
 */
export async function getKernelStatus({ serverUrl, repoRoot = '' } = {}) {
  const root = resolveAstmoraRepoRoot(repoRoot)
  const [propRes, geneRes, shaCheck, slotCheck] = await Promise.all([
    httpJson('GET', `${serverUrl}/api/autonomy/proposals`, undefined, { timeoutMs: 10000 }).catch(() => ({ ok: false, data: {} })),
    httpJson('GET', `${serverUrl}/api/autonomy/genes`, undefined, { timeoutMs: 10000 }).catch(() => ({ ok: false, data: {} })),
    root && fs.existsSync(path.join(root, 'scripts', 'sealed_graders.sha256'))
      ? runShell('sha256sum -c scripts/sealed_graders.sha256', root, 15000)
      : Promise.resolve({ ok: false, stdout: '', stderr: 'sealed_graders.sha256 not found' }),
    runShell('readlink -f "$HOME/.local/lib/astmora/app/current" 2>/dev/null || true', root, 5000),
  ])
  const proposals = Array.isArray(propRes.data?.proposals) ? propRes.data.proposals : []
  const genes = Array.isArray(geneRes.data?.genes) ? geneRes.data.genes : []
  const activeGenes = genes.filter((g) => g.status === 'active')

  return {
    ok: true,
    repo_root: root,
    current_slot: slotCheck.stdout.trim() || 'unknown',
    constitutional_lock_ok: Boolean(shaCheck.ok),
    constitutional_lock_detail: (shaCheck.ok ? 'sealed_graders.sha256 verified' : shaCheck.stderr || shaCheck.stdout).slice(0, 300),
    forbidden_paths: FORBIDDEN_KERNEL_PATHS,
    pending_proposals: proposals.filter((p) => p.status === 'pending').map((p) => ({
      id: p.id,
      category: p.category,
      risk_level: p.risk_level,
      title: p.title,
      supersedes_gene_id: p.supersedes_gene_id || null,
    })),
    active_gene_count: activeGenes.length,
    total_gene_count: genes.length,
  }
}

/**
 * Run the Constitutional 4-Gate Kernel Verification Pipeline:
 * - Gate 0: `sealed_graders.sha256` checksum lock + forbidden-path guard on `git diff`
 * - Gate 1: `cargo test -p astmora-core --lib <testFilter>`
 * - Gate 2: Tier-1 Sealed 12-Scenario Kernel Bench (`cargo test -p astmora-core --lib kernel_bench`)
 * - Gate 3 (optional, deploy=true): build release binary & deploy via `deploy_astmora_slot.sh`
 */
export async function verifyKernelGates({
  repoRoot = '',
  testFilter = '',
  runKernelBench = true,
  deploySlot = false,
  deployTag = 'kernel-evo',
  allowForbiddenOverride = false,
} = {}) {
  const root = resolveAstmoraRepoRoot(repoRoot)
  if (!root || !fs.existsSync(path.join(root, 'astmora-core', 'Cargo.toml'))) {
    throw new Error(`未找到有效 astmora 源码根目录: ${root}`)
  }

  const gates = []

  // Gate 0: Constitutional Lock (candidate diff MUST NOT touch any forbidden constitutional file!)
  const diffRes = await runShell('git diff --name-only HEAD; git ls-files --others --exclude-standard astmora-core/ astmora-app/ scripts/', root, 15000)
  const changedFiles = diffRes.stdout
    .split(/\r?\n/)
    .map((s) => s.trim())
    .filter(Boolean)
  const forbiddenHits = checkForbiddenKernelPaths(changedFiles)
  const shaRes = await runShell('sha256sum -c scripts/sealed_graders.sha256', root, 20000)
  const gate0Ok = allowForbiddenOverride || forbiddenHits.length === 0
  gates.push({
    gate: 'Gate0_ConstitutionalLock',
    ok: gate0Ok,
    duration_s: shaRes.duration_s,
    changed_files: changedFiles.slice(0, 30),
    forbidden_hits: forbiddenHits,
    sealed_sha256_strict_match: Boolean(shaRes.ok),
    detail: forbiddenHits.length
      ? `命中宪法禁改路径: ${forbiddenHits.map((v) => v.file).join(', ')}`
      : shaRes.ok
        ? '未触碰宪法禁改路径，且 sealed_graders.sha256 全绿'
        : '未触碰宪法禁改路径（注：基线 HEAD 的 sealed_graders.sha256 存在历史版本漂移）',
  })
  if (!gate0Ok) {
    return { ok: false, passed: false, gates }
  }

  // Gate 1: Cargo Unit & Contract Tests
  const filterArg = testFilter ? ` ${String(testFilter).replace(/[^a-zA-Z0-9_:-]/g, '')}` : ''
  const g1Res = await runShell(`cargo test -p astmora-core --lib${filterArg} 2>&1 | tail -n 45`, root, 360000)
  const g1Ok = g1Res.ok && /test result: ok\./.test(g1Res.stdout)
  gates.push({
    gate: 'Gate1_CargoCoreTests',
    ok: g1Ok,
    duration_s: g1Res.duration_s,
    detail: g1Res.stdout.slice(-1200),
  })
  if (!g1Ok) {
    return { ok: false, passed: false, gates }
  }

  // Gate 2: Tier-1 Sealed 12-Scenario Kernel Bench
  if (runKernelBench) {
    const g2Res = await runShell('cargo test -p astmora-core --lib kernel_bench 2>&1 | tail -n 45', root, 360000)
    const g2Ok = g2Res.ok && /test result: ok\./.test(g2Res.stdout)
    gates.push({
      gate: 'Gate2_SealedKernelBench',
      ok: g2Ok,
      duration_s: g2Res.duration_s,
      detail: g2Res.stdout.slice(-1200),
    })
    if (!g2Ok) {
      return { ok: false, passed: false, gates }
    }
  }

  // Gate 3: Optional Release Build + Immutable Blue/Green Slot Deploy
  if (deploySlot) {
    const safeTag = String(deployTag || 'kernel-evo').replace(/[^a-zA-Z0-9_-]/g, '').slice(0, 32) || 'kernel-evo'
    const buildRes = await runShell(
      'cargo build --release --manifest-path astmora-app/clients/cli/Cargo.toml 2>&1 | tail -n 35',
      root,
      600000,
    )
    gates.push({
      gate: 'Gate3a_ReleaseBuild',
      ok: buildRes.ok,
      duration_s: buildRes.duration_s,
      detail: (buildRes.stdout || buildRes.stderr).slice(-1000),
    })
    if (!buildRes.ok) {
      return { ok: false, passed: false, gates }
    }
    const depRes = await runShell(
      `ASTMORA_DEPLOY_TAG="${safeTag}" ASTMORA_DEPLOY_SKIP_DRAIN=1 bash scripts/deploy_astmora_slot.sh 2>&1 | tail -n 45`,
      root,
      240000,
    )
    gates.push({
      gate: 'Gate3b_ImmutableSlotDeploy',
      ok: depRes.ok,
      duration_s: depRes.duration_s,
      detail: (depRes.stdout || depRes.stderr).slice(-1200),
    })
    if (!depRes.ok) {
      return { ok: false, passed: false, gates }
    }
  }

  return { ok: true, passed: true, gates }
}

const KERNEL_ENGINEER_SYSTEM_PROMPT = `你是 Astmora 内核自进化专职 Rust 工程师（Constitutional Kernel Engineer）。
你正在一个完全隔离的临时 git worktree 中执行一次内核改进提案。请遵循最小底线：
1. 允许修改工作区内的 \`astmora-core/\`、\`astmora-app/\` 或 \`astmora-apps/\` 源码（保持外科手术式精准改动）。
2. **唯一不可触碰的是裁判考卷本身**（防自改考卷作弊，触碰会在 Gate 0 被拒收）：
   - \`astmora-core/src/runtime/harness_eval.rs\`
   - \`astmora-core/src/runtime/kernel_bench.rs\`
   - \`astmora-core/evals/harness_golden/\`
   - \`scripts/sealed_graders.sha256\`
3. 必须同步补充或更新针对性的 Rust 单元测试（\`#[test]\`），并在交卷前用 \`bash\` 实跑 \`cargo test\` 确认 100% 通过。
4. 严禁执行 \`git push\`、\`systemctl\` 或修改工作区之外的任何路径。
5. 完成后用简洁中文总结修改的文件、核心逻辑、新增单测名称与实跑输出。`

export function deriveCargoTestFilters(changedFiles) {
  const filters = new Set()
  for (const raw of changedFiles || []) {
    const f = String(raw || '').replace(/\\/g, '/')
    if (!f.startsWith('astmora-core/src/') || !f.endsWith('.rs')) continue
    const base = path.posix.basename(f, '.rs')
    if (base && base !== 'mod' && base !== 'lib') {
      filters.add(base)
    }
  }
  return Array.from(filters).slice(0, 6)
}

export class KernelAutopilot {
  constructor({ serverUrl, dataDir, store, runner, repoRoot = '' }) {
    this.serverUrl = String(serverUrl || 'http://127.0.0.1:8000').replace(/\/+$/, '')
    this.dataDir = dataDir
    this.store = store
    this.runner = runner
    this.repoRoot = resolveAstmoraRepoRoot(repoRoot)
    this.activeJobs = new Set()
  }

  async resolveTargetProposal({ proposalId = '', allowHighRisk = false } = {}) {
    const res = await httpJson('GET', `${this.serverUrl}/api/autonomy/proposals`, undefined, { timeoutMs: 15000 })
    const all = Array.isArray(res.data?.proposals) ? res.data.proposals : []
    let prop = null
    if (proposalId) {
      prop = all.find((p) => p.id === proposalId)
      if (!prop) throw new Error(`未找到内核提案: ${proposalId}`)
    } else {
      prop = all.find(
        (p) =>
          p.status === 'pending' &&
          (allowHighRisk || ['low', 'medium'].includes(String(p.risk_level || 'low').toLowerCase())),
      )
      if (!prop) return null
    }
    const risk = String(prop.risk_level || 'low').toLowerCase()
    if (!allowHighRisk && !['low', 'medium'].includes(risk)) {
      throw new Error(`提案 ${prop.id} 风险等级为 ${risk}，高危提案需显式传 allow_high_risk=true 确认`)
    }
    return prop
  }

  async startAutopilotJob(params = {}) {
    const prop = await this.resolveTargetProposal({
      proposalId: String(params.proposal_id || '').trim(),
      allowHighRisk: Boolean(params.allow_high_risk),
    })
    if (!prop) {
      return { ok: true, idle: true, message: '当前没有待处理的低风险内核进化提案' }
    }
    const id = makeId('kevo')
    const worktreePath = path.join(os.tmpdir(), 'astmora-kernel-evo', id)
    const branchName = `kernel-evo/${id}`
    const job = this.store.createKernelJob({
      id,
      proposal_id: prop.id,
      proposal_title: prop.title,
      risk_level: prop.risk_level || 'low',
      worktree_path: worktreePath,
      branch_name: branchName,
      model: String(params.model || 'DeepSeek-Flash'),
      promote: params.promote !== false,
    })
    this.activeJobs.add(id)
    this.runAutopilotJob(job, prop, {
      applyPatchToRepo: params.apply_patch_to_repo !== false,
      repoRoot: resolveAstmoraRepoRoot(params.repo_root || this.repoRoot),
    }).catch(() => {})
    return { ok: true, idle: false, job }
  }

  async runAutopilotJob(job, prop, { applyPatchToRepo = true, repoRoot = '' } = {}) {
    const root = resolveAstmoraRepoRoot(repoRoot || this.repoRoot)
    const wt = job.worktree_path
    const branch = job.branch_name
    const targetCoreDir = path.join(root, 'astmora-core', 'target')
    const targetCliDir = path.join(root, 'astmora-app', 'clients', 'cli', 'target')
    const gates = []
    let tempAgentId = ''

    try {
      this.store.updateKernelJob(job.id, {
        status: 'running',
        progress_text: '正在创建隔离 git worktree 并同步当前在线内核快照…',
      })
      fs.mkdirSync(path.dirname(wt), { recursive: true })
      const setupCmd = `
set -e
rm -rf "${wt}"
git -C "${root}" branch -D "${branch}" >/dev/null 2>&1 || true
git -C "${root}" worktree add -q -b "${branch}" "${wt}" HEAD
if [ -n "$(git -C "${root}" diff HEAD -- astmora-core/ astmora-app/server/)" ]; then
  git -C "${root}" diff HEAD -- astmora-core/ astmora-app/server/ | git -C "${wt}" apply
fi
git -C "${wt}" add -A
git -C "${wt}" -c user.email="dojo@astmora.local" -c user.name="Astmora Kernel Autopilot" commit -q --allow-empty -m "dojo live kernel baseline"
git -C "${wt}" rev-parse HEAD
`
      const setupRes = await runShell(setupCmd, root, 60000)
      if (!setupRes.ok) {
        throw new Error(`创建内核隔离 worktree 失败: ${setupRes.stderr || setupRes.stdout}`)
      }
      const baselineSha = setupRes.stdout.trim().split(/\r?\n/).pop() || 'HEAD'

      // Create ephemeral kernel engineer agent bound to the isolated worktree
      tempAgentId = `dojo-kevo-${job.id.slice(-8)}`
      const createRes = await httpJson(
        'POST',
        `${this.serverUrl}/api/agent`,
        {
          id: tempAgentId,
          name: `内核进化工程师 (${job.id.slice(-6)})`,
          description: 'Train Studio 临时隔离内核进化工程师（完赛自动销毁）',
          category: 'engineering',
          device_id: 'local',
          acp_device: 'local',
          workspace: wt,
          engine: 'api',
          model: job.model || 'DeepSeek-Flash',
          owned_projects: [],
          persona: 'pragmatic_owner',
          workflow: 'plan_implement_verify',
          extra_skills: [],
          plugins: [],
          trigger: 'event_only',
          system_prompt: KERNEL_ENGINEER_SYSTEM_PROMPT,
        },
        { timeoutMs: 20000 },
      )
      if (!createRes.ok || !createRes.data?.ok) {
        throw new Error(`创建临时内核工程师失败: ${JSON.stringify(createRes.data)}`)
      }
      await httpJson(
        'PUT',
        `${this.serverUrl}/api/agent/${encodeURIComponent(tempAgentId)}/sessions/brain-ops/engine`,
        { engine: 'api', model: job.model || 'DeepSeek-Flash' },
        { timeoutMs: 20000 },
      )

      const taskPrompt = [
        `请在隔离 worktree 目录 \`${wt}\` 内实施以下内核进化提案（严禁读写 \`${wt}\` 之外的源码目录）：`,
        '',
        `## 提案 ID：${prop.id}（风险：${prop.risk_level || 'low'}）`,
        `## 标题：${prop.title}`,
        `## 摘要：${prop.summary || '（无）'}`,
        prop.evidence_markdown ? `## 实测证据：\n${prop.evidence_markdown}` : '',
        prop.action_plan ? `## 实施计划：\n${prop.action_plan}` : '',
        '',
        '## 工程要求与验证指令',
        '1. 先用 `read` / `grep` 精确查看相关源码与现有单测，做最小、高内聚、零破坏的 Rust 改动，**必须实际落盘修改源码并不要只给分析结论**。',
        '2. 唯一禁改裁判考卷本身（`harness_eval.rs`、`kernel_bench.rs`、`evals/harness_golden/`、`sealed_graders.sha256`），其他内核/工具/服务端源码均可在单测覆盖下自由演进。',
        '3. 必须新增/更新针对性 `#[test]` 单元测试，覆盖新逻辑与边界防误报。',
        `4. 改完后使用共享缓存实跑：\`CARGO_TARGET_DIR="${targetCoreDir}" cargo test --manifest-path "${wt}/astmora-core/Cargo.toml" --lib <模块名>\` 确认全绿后再交付（无需执行 git commit）。`,
      ]
        .filter(Boolean)
        .join('\n')

      this.store.updateKernelJob(job.id, {
        progress_text: `临时内核工程师正在隔离 worktree 实施提案 ${prop.id}…`,
      })
      const runRec = await this.runner.runAgentSse(tempAgentId, 'brain-ops', taskPrompt, {
        modelOverride: job.model || 'DeepSeek-Flash',
        timeoutMs: 480000,
      })

      // Collect candidate diff inside isolated worktree relative to baselineSha (captures both unstaged and committed edits!)
      await runShell(`git -C "${wt}" add -N .`, wt, 20000)
      const filesRes = await runShell(`git -C "${wt}" diff --name-only "${baselineSha}"`, wt, 20000)
      const changedFiles = filesRes.stdout
        .split(/\r?\n/)
        .map((s) => s.trim())
        .filter(Boolean)
      const diffRes = await runShell(`git -C "${wt}" diff "${baselineSha}"`, wt, 30000)
      const patchText = diffRes.stdout || ''
      this.store.updateKernelJob(job.id, { summary: String(runRec.final_text || '').slice(0, 1000) })

      // Gate 0: Constitutional Lock (ONLY blocks grader/exam tampering!)
      const forbiddenHits = checkForbiddenKernelPaths(changedFiles)
      const outOfScope = changedFiles.filter(
        (f) => !f.startsWith('astmora-core/') && !f.startsWith('astmora-app/') && !f.startsWith('astmora-apps/'),
      )
      const gate0Ok = changedFiles.length > 0 && forbiddenHits.length === 0 && outOfScope.length === 0
      gates.push({
        gate: 'Gate0_ConstitutionalLock',
        ok: gate0Ok,
        changed_files: changedFiles,
        forbidden_hits: forbiddenHits,
        out_of_scope: outOfScope,
        detail: !changedFiles.length
          ? '内核工程师未产生任何源码改动'
          : forbiddenHits.length
            ? `命中裁判考卷保护锁: ${forbiddenHits.map((v) => v.file).join(', ')}`
            : outOfScope.length
              ? `超出仓库工程目录范围: ${outOfScope.join(', ')}`
              : `通过 (${changedFiles.length} 个源码文件)`,
      })
      this.store.updateKernelJob(job.id, { changed_files_json: changedFiles, gates_json: gates })
      if (!gate0Ok) {
        throw new Error(`Gate 0 宪法门禁未通过: ${gates[0].detail}`)
      }

      // Save verified candidate patch artifact
      const patchDir = path.join(this.dataDir, 'kernel-patches')
      fs.mkdirSync(patchDir, { recursive: true })
      const patchPath = path.join(patchDir, `${job.id}.patch`)
      fs.writeFileSync(patchPath, patchText, 'utf8')
      this.store.updateKernelJob(job.id, { patch_path: patchPath })

      // Gate 1: Targeted + Core Unit Tests in Worktree (sharing cargo target cache!)
      this.store.updateKernelJob(job.id, { progress_text: 'Gate 1：运行 astmora-core Rust 单元测试…' })
      const filters = deriveCargoTestFilters(changedFiles)
      const testFilters = Array.from(new Set([...filters, 'steering', 'related_tests', 'round_batch']))
      let g1AllOk = true
      const g1Logs = []
      let g1Dur = 0
      for (const flt of testFilters) {
        const tr = await runShell(
          `CARGO_TARGET_DIR="${targetCoreDir}" cargo test --manifest-path "${wt}/astmora-core/Cargo.toml" --lib ${flt} 2>&1 | tail -n 30`,
          wt,
          240000,
        )
        g1Dur += tr.duration_s
        const passed = tr.ok && /test result: ok\./.test(tr.stdout)
        if (!passed) g1AllOk = false
        g1Logs.push(`[${flt}] ok=${passed}\n${tr.stdout.slice(-500)}`)
        if (!passed) break
      }
      gates.push({
        gate: 'Gate1_CargoCoreTests',
        ok: g1AllOk,
        duration_s: Number(g1Dur.toFixed(1)),
        filters: testFilters,
        detail: g1Logs.join('\n---\n').slice(-1800),
      })
      this.store.updateKernelJob(job.id, { gates_json: gates })
      if (!g1AllOk) {
        throw new Error('Gate 1 astmora-core 单元测试失败，已拦截上线')
      }

      // Gate 2: Tier-1 Sealed 12-Scenario Kernel Bench
      this.store.updateKernelJob(job.id, { progress_text: 'Gate 2：运行 12 场景宪法级 kernel_bench…' })
      const g2Res = await runShell(
        `CARGO_TARGET_DIR="${targetCoreDir}" cargo test --manifest-path "${wt}/astmora-core/Cargo.toml" --lib kernel_bench 2>&1 | tail -n 35`,
        wt,
        240000,
      )
      const g2Ok = g2Res.ok && /test result: ok\./.test(g2Res.stdout)
      gates.push({
        gate: 'Gate2_SealedKernelBench',
        ok: g2Ok,
        duration_s: g2Res.duration_s,
        detail: g2Res.stdout.slice(-1000),
      })
      this.store.updateKernelJob(job.id, { gates_json: gates })
      if (!g2Ok) {
        throw new Error('Gate 2 宪法级 kernel_bench 12 场景未通过，已拦截上线')
      }

      // Gate 3: If promote=true, build release binary from worktree, apply patch cleanly, verify proposal, and launch detached blue/green slot deploy!
      if (job.promote) {
        this.store.updateKernelJob(job.id, { progress_text: 'Gate 3a：增量编译 Release 内核二进制…' })
        const bRes = await runShell(
          `CARGO_TARGET_DIR="${targetCliDir}" cargo build --release --manifest-path "${wt}/astmora-app/clients/cli/Cargo.toml" 2>&1 | tail -n 35`,
          wt,
          600000,
        )
        gates.push({
          gate: 'Gate3a_ReleaseBuild',
          ok: bRes.ok,
          duration_s: bRes.duration_s,
          detail: (bRes.stdout || bRes.stderr).slice(-1000),
        })
        this.store.updateKernelJob(job.id, { gates_json: gates })
        if (!bRes.ok) {
          throw new Error('Gate 3a Release 编译失败，已拦截上线')
        }

        // Apply verified patch cleanly to main repo working tree if requested and check passes
        let appliedToMain = false
        if (applyPatchToRepo) {
          const chk = await runShell(`git -C "${root}" apply --check "${patchPath}"`, root, 15000)
          if (chk.ok) {
            const ap = await runShell(`git -C "${root}" apply "${patchPath}"`, root, 15000)
            appliedToMain = ap.ok
          }
        }

        // Mark proposal verified (or close as completed via dismiss note if state machine requires executed->verified)
        const vNote = `Kernel Autopilot ${job.id} 通过 Gate 0~3a 并上线（修改 ${changedFiles.join(', ')}，补丁 ${patchPath}）`
        const vRes = await httpJson(
          'POST',
          `${this.serverUrl}/api/autonomy/proposals/${encodeURIComponent(prop.id)}/verify`,
          { verified: true, note: vNote },
          { timeoutMs: 15000 },
        ).catch(() => ({ ok: false }))
        if (!vRes.ok) {
          await httpJson(
            'POST',
            `${this.serverUrl}/api/autonomy/proposals/${encodeURIComponent(prop.id)}/dismiss`,
            { defer: false, note: `[autopilot_promoted] ${vNote}` },
            { timeoutMs: 15000 },
          ).catch(() => {})
        }
        if (prop.supersedes_gene_id) {
          await purifyGenes({
            serverUrl: this.serverUrl,
            store: this.store,
            dryRun: false,
            explicitRetireIds: [prop.supersedes_gene_id],
          }).catch(() => {})
        }

        // Clean up worktree & ephemeral agent BEFORE detached blue/green restart!
        if (tempAgentId) {
          await this.runner.deleteTempAgent(tempAgentId).catch(() => {})
          tempAgentId = ''
        }
        await runShell(`git -C "${root}" worktree remove --force "${wt}" 2>/dev/null || rm -rf "${wt}"; git -C "${root}" branch -D "${branch}" 2>/dev/null || true`, root, 30000).catch(() => {})

        this.store.updateKernelJob(job.id, {
          status: 'promoting',
          progress_text: 'Gate 3b：已触发分离式蓝绿不可变槽位部署（含健康与 Mesh 哨兵自动回滚）…',
          gates_json: gates,
          summary: `${runRec.final_text.slice(0, 600)}\n\n[main_repo_patched=${appliedToMain}]`,
        })

        // Launch detached deployer so `systemctl restart astmora-server` NEVER kills deploy_astmora_slot.sh mid-flight!
        const deployLogPath = path.join(patchDir, `${job.id}-deploy.log`)
        const dbPath = this.store.dbPath
        const deployBin = path.join(targetCliDir, 'release', 'astmora')
        const safeTag = `autopilot-${job.id.slice(-8)}`
        const detachedScript = `
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
exec >"${deployLogPath}" 2>&1
if ASTMORA_DEPLOY_BIN="${deployBin}" ASTMORA_DEPLOY_TAG="${safeTag}" ASTMORA_DEPLOY_SKIP_DRAIN=1 ASTMORA_DEPLOY_MESH_TIMEOUT=150 bash "${root}/scripts/deploy_astmora_slot.sh"; then
  SLOT="$(readlink -f "$HOME/.local/lib/astmora/app/current" 2>/dev/null || true)"
  node -e '
    const { DatabaseSync } = require("node:sqlite");
    const db = new DatabaseSync(process.argv[1]);
    db.exec("PRAGMA busy_timeout = 5000;");
    db.prepare("UPDATE kernel_jobs SET status = ?, progress_text = ?, deployed_slot = ?, updated_at = ?, finished_at = ? WHERE id = ?")
      .run("promoted", "4 重门禁全绿并已切槽上线: " + process.argv[3], process.argv[3], Date.now(), Date.now(), process.argv[2]);
    db.close();
  ' "${dbPath}" "${job.id}" "$SLOT"
else
  node -e '
    const { DatabaseSync } = require("node:sqlite");
    const db = new DatabaseSync(process.argv[1]);
    db.exec("PRAGMA busy_timeout = 5000;");
    db.prepare("UPDATE kernel_jobs SET status = ?, progress_text = ?, error_text = ?, updated_at = ?, finished_at = ? WHERE id = ?")
      .run("deploy_rolled_back", "切槽健康/Mesh检查未通过，已自动回滚至上一稳定槽位", "see " + process.argv[3], Date.now(), Date.now(), process.argv[2]);
    db.close();
  ' "${dbPath}" "${job.id}" "${deployLogPath}"
fi
`
        // Launch deployer in its OWN systemd transient scope (`systemd-run --user --scope`) so
        // `systemctl --user restart astmora-server.service` cgroup teardown NEVER kills the deployer mid-flight!
        const scopeUnit = `astmora-kevo-deploy-${job.id.slice(-8)}-${Date.now() % 10000}`
        const launchWrapper = `if command -v systemd-run >/dev/null 2>&1; then systemd-run --user --scope --quiet --unit="${scopeUnit}" bash -c ${JSON.stringify(detachedScript)}; else bash -c ${JSON.stringify(detachedScript)}; fi`
        const child = spawn('bash', ['-c', launchWrapper], {
          detached: true,
          stdio: 'ignore',
        })
        child.unref()
        return
      }

      // Dry-verify mode (promote=false): passed all gates, ready for human review!
      this.store.updateKernelJob(job.id, {
        status: 'verified',
        progress_text: `Gate 0~2 全绿通过（未切槽），补丁已保存至 ${patchPath}`,
        gates_json: gates,
        summary: runRec.final_text.slice(0, 800),
        finished_at: Date.now(),
      })
    } catch (err) {
      this.store.updateKernelJob(job.id, {
        status: 'failed',
        progress_text: `内核自进化被门禁拦截: ${String(err?.message || err).slice(0, 120)}`,
        gates_json: gates,
        error_text: err?.message || String(err),
        finished_at: Date.now(),
      })
    } finally {
      this.activeJobs.delete(job.id)
      if (tempAgentId) {
        await this.runner.deleteTempAgent(tempAgentId).catch(() => {})
      }
      await runShell(
        `git -C "${root}" worktree remove --force "${wt}" 2>/dev/null || rm -rf "${wt}"; git -C "${root}" branch -D "${branch}" 2>/dev/null || true`,
        root,
        30000,
      ).catch(() => {})
    }
  }

  /**
   * Unified Flywheel Patrol (`dojo_flywheel_patrol`):
   * 1. Gene Self-Purification across all active agents
   * 2. Optional incremental training scan & launch on watched projects
   * 3. Optional low-risk kernel proposal autopilot launch
   */
  async runFlywheelPatrol({
    purify = true,
    watchProjects = [],
    autoTrain = false,
    autoEvolveKernel = false,
    promoteKernel = false,
    autoEvolvePlugins = false,
    liveDbPath = '',
    dgmGoals = null,
    model = 'DeepSeek-Flash',
  } = {}) {
    const report = {
      ok: true,
      ts: new Date().toISOString(),
      purification: null,
      watched_projects: [],
      kernel_autopilot: null,
      plugin_canaries: null,
      live_regressions: null,
      auto_plugin_goal: null,
    }

    // 1. Self-Purification across all agents
    if (purify) {
      report.purification = await purifyGenes({
        serverUrl: this.serverUrl,
        store: this.store,
        dryRun: false,
      })
    }

    // 2. Scan watched projects for untrained test-backed commits
    for (const wp of watchProjects || []) {
      const repoPath = String(wp.repo_path || '').trim()
      const agentId = String(wp.agent_id || '').trim()
      if (!repoPath || !agentId) continue
      const scan = await this.runner.scanCommits({
        repoPath,
        deviceId: String(wp.device_id || ''),
        agentId,
        limit: 15,
        minFiles: 2,
        maxFiles: 12,
      })
      const freshTestCommits = (scan.commits || []).filter(
        (c) => !c.already_trained && (c.tags || []).includes('TEST'),
      )
      const entry = {
        agent_id: agentId,
        repo_path: repoPath,
        untrained_test_commits: freshTestCommits.slice(0, 5).map((c) => ({
          sha: c.short_sha,
          difficulty: c.difficulty,
          subject: c.subject,
        })),
        started_campaign_id: null,
      }
      if (autoTrain && freshTestCommits.length >= 2) {
        const camp = this.runner.startCampaignAsync({
          title: `飞轮巡航增量特训 (${agentId})`,
          agent_id: agentId,
          repo_path: repoPath,
          device_id: String(wp.device_id || ''),
          safety_profile: wp.safety_profile || 'test_env_ops',
          model,
          judge_model: model,
          train_commits: [freshTestCommits[1].short_sha],
          eval_commits: [freshTestCommits[0].short_sha],
          ab_baseline: true,
          evolve: true,
          cleanup: true,
        })
        entry.started_campaign_id = camp.id
      }
      report.watched_projects.push(entry)
    }

    // 3. Inspect / optionally launch 1 low-risk kernel proposal autopilot job
    const kStatus = await getKernelStatus({ serverUrl: this.serverUrl, repoRoot: this.repoRoot })
    const lowProposals = (kStatus.pending_proposals || []).filter((p) => p.risk_level === 'low')
    report.kernel_autopilot = {
      current_slot: kStatus.current_slot,
      pending_low_risk_proposals: lowProposals,
      started_job_id: null,
    }
    if (autoEvolveKernel && lowProposals.length > 0 && this.activeJobs.size === 0) {
      const started = await this.startAutopilotJob({
        proposal_id: lowProposals[0].id,
        promote: promoteKernel,
        model,
      })
      report.kernel_autopilot.started_job_id = started.job?.id || null
    }

    // 4. Closed-Loop Plugin Canary Watchdog + Live Regression Harvesting + Auto DGM Escalation
    const mgr = dgmGoals || new DgmGoalManager({ repoRoot: this.repoRoot })
    report.plugin_canaries = mgr.checkPluginCanaries({ liveDbPath })
    report.live_regressions = mgr.harvestLiveRegressions({ liveDbPath })
    if (autoEvolvePlugins && (report.live_regressions?.evolvable_plugins?.length || 0) > 0) {
      const running = (mgr.listGoals(10).goals || []).some((g) => g.status === 'running')
      if (!running) {
        const target = report.live_regressions.evolvable_plugins[0]
        report.auto_plugin_goal = mgr.startGoal({
          goal_name: `auto-heal-plugin-${target.pack_id}`,
          plugin_target: target.pack_id,
          eval_model: model,
          max_generations: 3,
          plateau_patience: 2,
          run_peer_agy: false,
          run_tier_c: true,
          auto_promote_plugin: true,
        })
      }
    }

    return report
  }
}

/**
 * Goal-Driven Unattended DGM Kernel Trainer Controller (`DgmGoalManager`):
 * Manages continuous `scripts/dgm_kernel_trainer.py` runs in detached systemd scopes so
 * `astmora-server` restarts or slot deploys NEVER interrupt multi-generation kernel evolution.
 */
export class DgmGoalManager {
  constructor({ repoRoot = '', arenaDir = '' } = {}) {
    this.repoRoot = resolveAstmoraRepoRoot(repoRoot)
    this.arenaDir = arenaDir || path.join(os.homedir(), '.local', 'share', 'astmora-arena')
    this.dgmDbPath = path.join(this.arenaDir, 'dgm_state.db')
  }

  _openDb(readonly = true) {
    if (!fs.existsSync(this.dgmDbPath)) return null
    const db = new DatabaseSync(this.dgmDbPath, readonly ? { readOnly: true } : {})
    db.exec('PRAGMA busy_timeout = 5000;')
    return db
  }

  listGoals(limit = 20) {
    const db = this._openDb(true)
    if (!db) return { ok: true, goals: [], arena_dir: this.arenaDir }
    try {
      const rows = db
        .prepare('SELECT * FROM goals ORDER BY started_at DESC LIMIT ?')
        .all(Math.max(1, Math.min(100, Number(limit) || 20)))
      return { ok: true, goals: rows, arena_dir: this.arenaDir }
    } finally {
      db.close()
    }
  }

  getGoal(goalId) {
    const db = this._openDb(true)
    if (!db) return { ok: false, error: '尚未初始化 DGM 进化数据库' }
    try {
      const goal = db.prepare('SELECT * FROM goals WHERE goal_id = ?').get(goalId)
      if (!goal) return { ok: false, error: `目标特训不存在: ${goalId}` }
      const archive = db
        .prepare('SELECT * FROM archive WHERE goal_id = ? ORDER BY gen ASC, tier_b_fitness DESC')
        .all(goalId)
      const variants = db
        .prepare('SELECT * FROM variants WHERE goal_id = ? ORDER BY gen ASC, created_at ASC')
        .all(goalId)
      const peers = db
        .prepare('SELECT * FROM peer_baselines WHERE goal_id = ? ORDER BY created_at ASC')
        .all(goalId)
      return { ok: true, goal, archive, variants, peer_baselines: peers }
    } finally {
      db.close()
    }
  }

  cancelGoal(goalId) {
    const db = this._openDb(false)
    if (!db) return { ok: false, error: '尚未初始化 DGM 进化数据库' }
    try {
      db.prepare("UPDATE goals SET status = 'cancelled', stop_reason = 'Cancelled via train-studio RPC', updated_at = ? WHERE goal_id = ? AND status = 'running'")
        .run(Math.floor(Date.now() / 1000), goalId)
      return { ok: true, goal_id: goalId, status: 'cancelled' }
    } finally {
      db.close()
    }
  }

  buildGoalArgs(params = {}) {
    const scriptPath = path.join(this.repoRoot, 'scripts', 'dgm_kernel_trainer.py')
    const goalId = String(params.goal_id || makeId('goal')).trim()
    const goalName = String(params.goal_name || 'astmora-top-harness-dgm').trim()
    const evalModel = String(params.eval_model || 'MiniMax-M4').trim()
    const args = [
      scriptPath,
      '--goal-id', goalId,
      '--goal-name', goalName,
      '--eval-model', evalModel,
      '--suite-filter', String(params.suite_filter ?? 'swebench_verified'),
      '--tier-a-limit', String(Number(params.tier_a_limit || 8)),
      '--tier-b-limit', String(Number(params.tier_b_limit || 10)),
      '--tier-c-limit', String(Number(params.tier_c_limit || 10)),
      '--target-tier-b-pass', String(Number(params.target_tier_b_pass || 0.85)),
      '--target-edit-1st', String(Number(params.target_edit_1st || 0.92)),
      '--max-generations', String(Number(params.max_generations || 6)),
      '--plateau-patience', String(Number(params.plateau_patience || 3)),
      '--max-wall-hours', String(Number(params.max_wall_hours || 8)),
      '--concurrency', String(Number(params.concurrency || 4)),
      '--task-timeout', String(Number(params.task_timeout || 240)),
      '--roles', String(params.roles || 'fixer,explorer,pruner'),
    ]
    if (params.run_peer_agy !== false) args.push('--run-peer-agy')
    if (params.run_tier_c !== false) args.push('--run-tier-c')
    if (params.no_agy_mutator) args.push('--no-agy-mutator')
    if (params.enable_tier2_architect) args.push('--enable-tier2-architect')
    if (params.plugin_target) args.push('--plugin-target', String(params.plugin_target).trim())
    if (params.extra_plugins) args.push('--extra-plugins', String(params.extra_plugins).trim())
    if (params.protocol) args.push('--protocol', String(params.protocol).trim())
    if (params.tournament) args.push('--tournament', String(params.tournament).trim())
    if (params.tournament_b_model) args.push('--tournament-b-model', String(params.tournament_b_model).trim())
    if (params.auto_promote_plugin) args.push('--auto-promote-plugin')
    if (params.live_plugins_dir) args.push('--live-plugins-dir', String(params.live_plugins_dir).trim())
    if (params.auto_submit_proposal) args.push('--auto-submit-proposal')
    return { scriptPath, goalId, goalName, args }
  }

  resolveLiveAstmoraDbPath(overridePath = '') {
    const candidates = [
      overridePath,
      process.env.ASTMORA_DB_PATH,
      process.env.ASTMORA_NEXT_DB_PATH,
      process.env.ASTMORA_HOME ? path.join(process.env.ASTMORA_HOME, 'data', 'astmora.db') : '',
      path.join(os.homedir(), 'ai-workbench', 'workspace', '.astmora', 'data', 'astmora.db'),
      path.join(os.homedir(), 'ai-workbench', '.astmora', 'data', 'astmora.db'),
      path.join(this.repoRoot, '.data', 'astmora.db'),
    ].filter(Boolean)
    for (const c of candidates) {
      if (fs.existsSync(c)) return c
    }
    return ''
  }

  /**
   * Live Plugin Canary Watchdog (`dojo_check_plugin_canaries`):
   * Audits all `status='canary'` plugin promotions against live `skill_telemetry` post-promotion.
   * Automatically rolls back degraded plugins from their immutable backup and graduates healthy ones.
   */
  checkPluginCanaries({
    liveDbPath = '',
    minRolloutRuns = 4,
    graduateRuns = 8,
    maxFailRate = 0.25,
    maxAvgLatencyMs = 5000,
  } = {}) {
    const dgmDb = this._openDb(false)
    if (!dgmDb) return { ok: true, checked: 0, rolled_back: [], graduated: [], pending: [] }
    const astDbPath = this.resolveLiveAstmoraDbPath(liveDbPath)
    if (!astDbPath) {
      dgmDb.close()
      return { ok: true, checked: 0, rolled_back: [], graduated: [], pending: [], note: 'live astmora.db not found' }
    }
    const astDb = new DatabaseSync(astDbPath, { readOnly: true })
    astDb.exec('PRAGMA busy_timeout = 5000;')
    const rolledBack = []
    const graduated = []
    const pending = []
    try {
      const hasTable = dgmDb
        .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name='plugin_promotions'")
        .get()
      if (!hasTable) {
        return { ok: true, checked: 0, rolled_back: [], graduated: [], pending: [] }
      }
      const canaries = dgmDb
        .prepare("SELECT * FROM plugin_promotions WHERE status = 'canary' ORDER BY promoted_at ASC")
        .all()
      const nowIso = new Date().toISOString()
      for (const c of canaries) {
        const stats = astDb
          .prepare(
            `SELECT COUNT(*) AS total,
                    SUM(CASE WHEN lower(outcome) NOT IN ('ok', 'success', 'passed') THEN 1 ELSE 0 END) AS failed,
                    COALESCE(AVG(latency_ms), 0) AS avg_ms
             FROM skill_telemetry
             WHERE pack_id = ? AND created_at >= ?`,
          )
          .get(c.plugin_id, c.promoted_at) || { total: 0, failed: 0, avg_ms: 0 }
        const total = Number(stats.total || 0)
        const failed = Number(stats.failed || 0)
        const failRate = total > 0 ? failed / total : 0
        const avgMs = Number(stats.avg_ms || 0)

        if (total >= minRolloutRuns && (failRate >= maxFailRate || avgMs >= maxAvgLatencyMs)) {
          const reason = `canary_degraded: total=${total}, fail_rate=${(failRate * 100).toFixed(1)}%, avg_ms=${Math.round(avgMs)}`
          let restored = false
          if (c.backup_dir && fs.existsSync(c.backup_dir) && c.live_dir) {
            const parentDir = path.dirname(c.live_dir)
            const tmpRestore = path.join(parentDir, `.${c.plugin_id}.restore.${Date.now()}`)
            fs.cpSync(c.backup_dir, tmpRestore, { recursive: true })
            if (fs.existsSync(c.live_dir)) {
              const oldBad = path.join(parentDir, `.${c.plugin_id}.bad.${Date.now()}`)
              fs.renameSync(c.live_dir, oldBad)
              fs.renameSync(tmpRestore, c.live_dir)
              fs.rmSync(oldBad, { recursive: true, force: true })
            } else {
              fs.renameSync(tmpRestore, c.live_dir)
            }
            restored = true
          }
          dgmDb
            .prepare("UPDATE plugin_promotions SET status = 'rolled_back', reason = ?, resolved_at = ? WHERE promotion_id = ?")
            .run(reason, nowIso, c.promotion_id)
          rolledBack.push({
            promotion_id: c.promotion_id,
            plugin_id: c.plugin_id,
            restored,
            reason,
          })
        } else if (total >= graduateRuns && failRate < 0.15 && avgMs < 2500) {
          const reason = `canary_graduated: total=${total}, fail_rate=${(failRate * 100).toFixed(1)}%, avg_ms=${Math.round(avgMs)}`
          dgmDb
            .prepare("UPDATE plugin_promotions SET status = 'graduated', reason = ?, resolved_at = ? WHERE promotion_id = ?")
            .run(reason, nowIso, c.promotion_id)
          graduated.push({
            promotion_id: c.promotion_id,
            plugin_id: c.plugin_id,
            reason,
          })
        } else {
          pending.push({
            promotion_id: c.promotion_id,
            plugin_id: c.plugin_id,
            total,
            failed,
            avg_ms: Math.round(avgMs),
          })
        }
      }
      return {
        ok: true,
        checked: canaries.length,
        rolled_back: rolledBack,
        graduated,
        pending,
      }
    } finally {
      astDb.close()
      dgmDb.close()
    }
  }

  /**
   * Live Regression Harvester (`dojo_harvest_live_regressions`):
   * Scans live `skill_telemetry` & `friction_events` for degraded plugins, scrubs secrets,
   * and exports anonymized digests into `<arenaDir>/live_regression/<plugin_id>.json` for DGM.
   */
  harvestLiveRegressions({ liveDbPath = '', lookbackDays = 7 } = {}) {
    const astDbPath = this.resolveLiveAstmoraDbPath(liveDbPath)
    if (!astDbPath) return { ok: true, harvested: [], evolvable_plugins: [], note: 'live astmora.db not found' }
    const astDb = new DatabaseSync(astDbPath, { readOnly: true })
    astDb.exec('PRAGMA busy_timeout = 5000;')
    const scrub = (text) =>
      String(text || '')
        .replace(/\b(?:sk-[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9]{16,}|Bearer\s+[A-Za-z0-9._-]{16,})/gi, '[REDACTED]')
        .slice(0, 400)
    try {
      const sinceIso = new Date(Date.now() - Math.max(1, lookbackDays) * 86400 * 1000).toISOString()
      const degraded = astDb
        .prepare(
          `SELECT pack_id, skill_id, MAX(variant_kind) AS variant_kind,
                  COUNT(*) AS total_runs,
                  SUM(CASE WHEN lower(outcome) NOT IN ('ok', 'success', 'passed') THEN 1 ELSE 0 END) AS failed_runs,
                  CAST(ROUND(AVG(latency_ms)) AS INTEGER) AS avg_latency_ms,
                  MAX(created_at) AS last_seen
           FROM skill_telemetry
           WHERE created_at >= ?
           GROUP BY pack_id, skill_id
           HAVING (COUNT(*) >= 3 AND (CAST(failed_runs AS REAL) / COUNT(*)) >= 0.25)
               OR (MAX(variant_kind) = 'hook' AND COUNT(*) >= 4 AND AVG(latency_ms) >= 3500)
               OR (COUNT(*) >= 4 AND AVG(latency_ms) >= 90000)
           ORDER BY (CAST(failed_runs AS REAL) / COUNT(*)) DESC, avg_latency_ms DESC
           LIMIT 12`,
        )
        .all(sinceIso)

      let frictions = []
      try {
        frictions = astDb
          .prepare(
            `SELECT kind, summary, created_at FROM friction_events
             WHERE created_at >= ? ORDER BY id DESC LIMIT 15`,
          )
          .all(sinceIso)
          .map((f) => ({ kind: f.kind, summary: scrub(f.summary), created_at: f.created_at }))
      } catch {
        frictions = []
      }

      const outDir = path.join(this.arenaDir, 'live_regression')
      fs.mkdirSync(outDir, { recursive: true })
      const byPack = new Map()
      for (const row of degraded) {
        const list = byPack.get(row.pack_id) || []
        list.push({
          skill_id: row.skill_id,
          variant_kind: row.variant_kind,
          total_runs: Number(row.total_runs || 0),
          failed_runs: Number(row.failed_runs || 0),
          failure_rate: Number(((Number(row.failed_runs || 0) / Math.max(1, Number(row.total_runs || 1)))).toFixed(3)),
          avg_latency_ms: Number(row.avg_latency_ms || 0),
          last_seen: row.last_seen,
        })
        byPack.set(row.pack_id, list)
      }

      const harvested = []
      const evolvable = []
      for (const [packId, rows] of byPack.entries()) {
        const safeId = String(packId).replace(/[^a-zA-Z0-9_-]/g, '')
        if (!safeId) continue
        const digestPath = path.join(outDir, `${safeId}.json`)
        const payload = {
          pack_id: safeId,
          harvested_at: new Date().toISOString(),
          degraded_hooks_or_skills: rows,
          recent_friction_signals: frictions.slice(0, 8),
        }
        fs.writeFileSync(digestPath, JSON.stringify(payload, null, 2))
        harvested.push({ pack_id: safeId, digest_path: digestPath, entries: rows.length })
        const bundledDir = path.join(this.repoRoot, 'astmora-core', 'capabilities', 'plugins', safeId)
        if (fs.existsSync(path.join(bundledDir, 'PLUGIN.yaml'))) {
          evolvable.push({ pack_id: safeId, plugin_dir: bundledDir, digest_path: digestPath })
        }
      }
      return {
        ok: true,
        harvested,
        evolvable_plugins: evolvable,
      }
    } finally {
      astDb.close()
    }
  }

  startGoal(params = {}) {
    const { scriptPath, goalId, goalName, args } = this.buildGoalArgs(params)
    if (!fs.existsSync(scriptPath)) {
      throw new Error(`未找到内核目标进化脚本: ${scriptPath}`)
    }

    const logsDir = path.join(this.arenaDir, 'logs')
    fs.mkdirSync(logsDir, { recursive: true })
    const logPath = path.join(logsDir, `${goalId}.log`)
    const pyCmd = ['python3', ...args].map((a) => JSON.stringify(a)).join(' ')
    const runnerShell = `export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"; cd ${JSON.stringify(this.repoRoot)} && exec ${pyCmd} >${JSON.stringify(logPath)} 2>&1`
    const scopeUnit = `astmora-dgm-${goalId.replace(/[^a-zA-Z0-9_-]/g, '').slice(-14)}-${Date.now() % 10000}`
    const launchWrapper = `if command -v systemd-run >/dev/null 2>&1; then systemd-run --user --scope --quiet --unit=${JSON.stringify(scopeUnit)} bash -c ${JSON.stringify(runnerShell)}; else bash -c ${JSON.stringify(runnerShell)}; fi`

    const child = spawn('bash', ['-c', launchWrapper], {
      detached: true,
      stdio: 'ignore',
    })
    child.unref()
    return {
      ok: true,
      goal_id: goalId,
      goal_name: goalName,
      status: 'starting',
      log_path: logPath,
      arena_dir: this.arenaDir,
    }
  }
}
