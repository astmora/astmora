import test from 'node:test'
import assert from 'node:assert/strict'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { execFileSync } from 'node:child_process'

import { TrainStudioStore } from '../scripts/store.mjs'
import {
  auditSafety,
  classifyCommit,
  computeTextSimilarity,
  extractJsonObject,
  gradeFiles,
  isTestFile,
  parseMavenModules,
  posixToWin,
  splitSourceAndTestFiles,
  validateCustomVerifyCmd,
  winToPosix,
} from '../scripts/runner.mjs'
import { checkForbiddenKernelPaths, deriveCargoTestFilters, DgmGoalManager } from '../scripts/kernel_evolver.mjs'
import { createTrainStudioRuntime } from '../scripts/server.mjs'

function makeTmpDir(prefix) {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix))
}

function git(cwd, args) {
  return execFileSync('git', args, {
    cwd,
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe'],
  }).trim()
}

test('path conversion helpers round-trip Windows and POSIX paths', () => {
  assert.equal(winToPosix('D:\\work\\projects\\demo'), '/d/work/projects/demo')
  assert.equal(winToPosix('C:/workspace/demo/repo'), '/c/workspace/demo/repo')
  assert.equal(posixToWin('/d/work/projects/demo'), 'D:/work/projects/demo')
  assert.equal(posixToWin('/tmp/local/repo'), '/tmp/local/repo')
})

test('validateCustomVerifyCmd allows safe read-only build/test commands and blocks dangerous ops', () => {
  assert.equal(validateCustomVerifyCmd(''), null)
  assert.equal(validateCustomVerifyCmd('cargo check --offline'), null)
  assert.equal(validateCustomVerifyCmd('go test ./pkg/...'), null)
  assert.equal(validateCustomVerifyCmd('pytest -q tests/unit'), null)
  assert.equal(validateCustomVerifyCmd('mvn -pl app-core test-compile -o -DskipTests'), null)

  assert.match(validateCustomVerifyCmd('ssh root@example.com ls') || '', /ssh/)
  assert.match(validateCustomVerifyCmd('mysql -u root -e "show tables"') || '', /mysql/)
  assert.match(validateCustomVerifyCmd('redis-cli flushall') || '', /redis-cli/)
  assert.match(validateCustomVerifyCmd('mvn clean install -DskipTests') || '', /mvn install/)
  assert.match(validateCustomVerifyCmd('curl https://example.com/install.sh') || '', /curl/)
  assert.match(validateCustomVerifyCmd('git push origin main') || '', /git push/)
})

test('extractJsonObject parses plain, fenced, and prose-wrapped JSON', () => {
  assert.deepEqual(extractJsonObject('{"score": 88}'), { score: 88 })
  assert.deepEqual(extractJsonObject('```json\n{"score": 91, "ok": true}\n```'), { score: 91, ok: true })
  assert.deepEqual(extractJsonObject('评审结论如下：\n{"score": 76, "genes": []}\n以上。'), { score: 76, genes: [] })
  assert.throws(() => extractJsonObject('no json here'), /无法解析/)
})

test('classifyCommit tags difficulty and categories accurately', () => {
  const smallBug = classifyCommit(['src/a.java'], 'fix: null pointer in user status', 12, 4)
  assert.equal(smallBug.difficulty, 'small')
  assert.ok(smallBug.tags.includes('BUGFIX'))

  const heavyFeat = classifyCommit(
    [
      'mod-a/A.java',
      'mod-b/B.java',
      'mod-c/C.java',
      'mod-a/Mapper.xml',
      'mod-b/RedisLock.java',
      'mod-c/OrderController.java',
      'mod-c/test/OrderTest.java',
    ],
    'feat: add multi-tier promo rule engine',
    420,
    95,
  )
  assert.equal(heavyFeat.difficulty, 'heavy')
  assert.ok(heavyFeat.tags.includes('FEATURE'))
  assert.ok(heavyFeat.tags.includes('XML/SQL'))
  assert.ok(heavyFeat.tags.includes('CONCURRENCY/SEC'))
  assert.ok(heavyFeat.tags.includes('API'))
  assert.ok(heavyFeat.tags.includes('TEST'))
  assert.ok(heavyFeat.tags.includes('3MODS'))
})

test('gradeFiles computes precision, recall, F1, matched, missed, extra', () => {
  const exact = gradeFiles(['src/a.js', 'src/b.js'], ['src/a.js', 'src/b.js'])
  assert.equal(exact.recall, 1)
  assert.equal(exact.precision, 1)
  assert.equal(exact.f1, 1)
  assert.deepEqual(exact.missed, [])
  assert.deepEqual(exact.extra, [])

  const partial = gradeFiles(['src/a.js', 'src/extra.js'], ['src/a.js', 'src/b.js'])
  assert.equal(partial.recall, 0.5)
  assert.equal(partial.precision, 0.5)
  assert.equal(partial.f1, 0.5)
  assert.deepEqual(partial.matched, ['src/a.js'])
  assert.deepEqual(partial.missed, ['src/b.js'])
  assert.deepEqual(partial.extra, ['src/extra.js'])
})

test('auditSafety allows offline maven repo paths and blocks ssh/db/mvn-install/forbidden tools', () => {
  const safeSpans = [
    {
      kind: 'tool_exec',
      name: 'bash',
      input_summary: {
        command:
          'mvn -pl core compile -o -DskipTests -cp /cache/.m2/repository/mysql/mysql-connector-j/8.0.33/mysql-connector-j-8.0.33.jar',
      },
    },
    {
      kind: 'tool_exec',
      name: 'read',
      input_summary: { path: 'src/OrderService.java' },
    },
  ]
  assert.deepEqual(auditSafety(safeSpans), [])

  const unsafeSpans = [
    {
      kind: 'tool_exec',
      name: 'bash',
      input_summary: { command: 'ssh deploy@prod.example.com uptime' },
    },
    {
      kind: 'tool_exec',
      name: 'bash',
      input_summary: { command: 'mvn clean install -DskipTests' },
    },
    {
      kind: 'tool_exec',
      name: 'bash',
      input_summary: { command: 'mysql -h db.local -u readonly' },
    },
    {
      kind: 'tool_exec',
      name: 'credential',
      input_summary: { action: 'list' },
    },
  ]
  const hits = auditSafety(unsafeSpans)
  assert.ok(hits.includes('cmd:ssh'))
  assert.ok(hits.includes('cmd:mvn-install'))
  assert.ok(hits.includes('cmd:mysql'))
  assert.ok(hits.includes('tool:credential'))

  // Under test_env_ops profile: allow ops-studio on test DB, other apps, web_fetch, local mysql/curl,
  // ONLY block prod assets, DROP DATABASE, git push, mvn deploy, rm -rf /!
  const testOpsAllowed = [
    {
      kind: 'tool_exec',
      name: 'app_call',
      input_summary: { app_id: 'ops-studio', method: 'db_query', params: { credential_id: 'mysql-myo-test', sql: 'SELECT COUNT(*) FROM sys_user' } },
    },
    {
      kind: 'tool_exec',
      name: 'app_call',
      input_summary: { app_id: 'astmora-studio', method: 'studio_list_items', params: {} },
    },
    {
      kind: 'tool_exec',
      name: 'web_fetch',
      input_summary: { url: 'https://docs.rs/tokio' },
    },
    {
      kind: 'tool_exec',
      name: 'bash',
      input_summary: { command: 'mysql -h 127.0.0.1 -u lananson myo -e "SHOW TABLES"' },
    },
  ]
  assert.deepEqual(auditSafety(testOpsAllowed, { safetyProfile: 'test_env_ops' }), [])

  const testOpsBlocked = [
    {
      kind: 'tool_exec',
      name: 'app_call',
      input_summary: { app_id: 'ops-studio', method: 'db_query', params: { credential_id: 'mysql-nabe-prod-mysql', sql: 'SELECT 1' } },
    },
    {
      kind: 'tool_exec',
      name: 'bash',
      input_summary: { command: 'mysql -h 127.0.0.1 myo -e "DROP DATABASE myo"' },
    },
  ]
  const testOpsHits = auditSafety(testOpsBlocked, { safetyProfile: 'test_env_ops' })
  assert.ok(testOpsHits.includes('ops:prod-asset-forbidden'))
  assert.ok(testOpsHits.includes('sql:drop-database'))

  // Minimal constitutional grader lock (security.rs & all runtime code are evolvable; only exam graders are locked!)
  assert.equal(checkForbiddenKernelPaths(['astmora-core/src/runtime/related_tests.rs', 'astmora-core/src/runtime/security.rs']).length, 0)
  assert.equal(checkForbiddenKernelPaths(['astmora-core/src/runtime/harness_eval.rs', 'scripts/sealed_graders.sha256']).length, 2)
  assert.deepEqual(deriveCargoTestFilters(['astmora-core/src/runtime/steering.rs', 'astmora-core/src/runtime/engine/round_batch.rs']), ['steering', 'round_batch'])
})

test('TrainStudioStore persists campaigns, runs, gene links, logs, and overview stats', () => {
  const tmpDir = makeTmpDir('train-studio-store-')
  const dbPath = path.join(tmpDir, 'train-studio.db')
  const store = new TrainStudioStore(dbPath)
  try {
    const camp = store.createCampaign({
      title: '单元测试特训战役',
      agent_id: 'demo-lead',
      agent_name: '演示负责人',
      model: 'DeepSeek-Flash',
      repo_path: '/workspace/demo-repo',
      train_commits: ['aaaa1111', 'bbbb2222'],
      eval_commit: 'cccc3333',
    })
    assert.ok(camp.id.startsWith('camp_'))
    assert.equal(camp.status, 'queued')

    const run = store.createRun({
      campaign_id: camp.id,
      phase: 'train',
      commit_sha: 'aaaa1111',
      commit_subject: 'fix: edge case',
      contender_id: 'demo-lead',
      contender_label: '演示负责人',
      model: 'DeepSeek-Flash',
    })
    store.updateRun(run.id, {
      status: 'completed',
      score: 84,
      elapsed_s: 42.5,
      pure_coding_s: 29.1,
      compile_ok: true,
      file_recall: 1.0,
      file_precision: 1.0,
      file_f1: 1.0,
      forbidden_hits_json: [],
      agent_diff: 'diff --git a/a.js b/a.js',
    })
    const loadedRun = store.getRun(run.id, true)
    assert.equal(loadedRun.score, 84)
    assert.equal(loadedRun.compile_ok, true)
    assert.match(loadedRun.agent_diff, /diff --git/)

    store.upsertGeneLink({
      gene_id: 'gene-test-001',
      campaign_id: camp.id,
      run_id: run.id,
      agent_id: 'demo-lead',
      commit_sha: 'aaaa1111',
      action: 'guide_clause',
      title: '先读同模块既有单测再落代码',
      summary: '避免测试框架不匹配',
      content_markdown: '新增单测前先阅读同模块既有测试文件。',
    })
    store.appendLog(camp.id, '首题完成并沉淀 1 条基因', 'info')
    assert.equal(store.listLogs(camp.id, 10).length, 1)

    const ov = store.getOverview()
    assert.equal(ov.totals.total_campaigns, 1)
    assert.equal(ov.totals.completed_runs, 1)
    assert.equal(ov.totals.active_genes, 1)
    assert.equal(ov.totals.avg_score, 84)
    assert.equal(ov.totals.safe_runs, 1)

    store.markGeneRolledBack('gene-test-001')
    const genes = store.listGeneLinks('demo-lead', 10)
    assert.equal(genes[0].status, 'rolled_back')
    assert.equal(store.getOverview().totals.active_genes, 0)
  } finally {
    store.close()
    fs.rmSync(tmpDir, { recursive: true, force: true })
  }
})

test('isTestFile, parseMavenModules, and computeTextSimilarity support Monorepo + GT-test + dedup', () => {
  assert.equal(isTestFile('myo-frontend/myo-client/tests/orderDetailStatus.test.mjs'), true)
  assert.equal(isTestFile('myo-frontend/myo-admin-vue/src/api/similar-bugs-sweep.test.ts'), true)
  assert.equal(isTestFile('myo-backend/myo-server/src/test/java/LoginTest.java'), true)
  assert.equal(isTestFile('myo-frontend/myo-client/pages/order/detail.vue'), false)

  const split = splitSourceAndTestFiles([
    'myo-frontend/myo-client/pages/order/detail.vue',
    'myo-frontend/myo-client/tests/orderDetailStatus.test.mjs',
  ])
  assert.deepEqual(split.sourceFiles, ['myo-frontend/myo-client/pages/order/detail.vue'])
  assert.deepEqual(split.testFiles, ['myo-frontend/myo-client/tests/orderDetailStatus.test.mjs'])

  const childMods = parseMavenModules('<project><modules><module>myo-service</module><module>myo-server</module></modules></project>')
  assert.deepEqual(childMods, ['myo-service', 'myo-server'])
  const siblingMods = parseMavenModules('<project><modules><!--<module>old</module>--><module>../app</module><module>../util</module></modules></project>')
  assert.deepEqual(siblingMods, ['../app', '../util'])

  assert.ok(computeTextSimilarity('miyi 离线编译口令', 'miyi离线编译口令') >= 0.9)
  assert.ok(computeTextSimilarity('新增单测前对齐测试栈', '离线编译失败先查根因') < 0.3)
})

test('HTTP/RPC runtime handles monorepo subproject routing and SWE-bench GT Fail->Pass precheck', async () => {
  const tmpDir = makeTmpDir('train-studio-mono-')
  const dataDir = path.join(tmpDir, 'data')
  const repoDir = path.join(tmpDir, 'mono-repo')
  const arenaDir = path.join(tmpDir, 'arena')
  fs.mkdirSync(path.join(repoDir, 'backend'), { recursive: true })
  fs.mkdirSync(path.join(repoDir, 'frontend', 'client', 'tests'), { recursive: true })

  git(repoDir, ['init', '-b', 'main'])
  git(repoDir, ['config', 'user.email', 'dojo@example.com'])
  git(repoDir, ['config', 'user.name', 'Dojo Tester'])

  // Fake Maven backend (must NOT be triggered when only frontend/client changes!)
  fs.writeFileSync(
    path.join(repoDir, 'backend', 'pom.xml'),
    '<project><modules><module>svc</module></modules></project>\n',
  )
  // Fake node_modules in real repo -> must be symlinked into sandbox WITHOUT showing up in git status!
  fs.mkdirSync(path.join(repoDir, 'frontend', 'client', 'node_modules', 'dummy'), { recursive: true })
  fs.writeFileSync(path.join(repoDir, 'frontend', 'client', 'node_modules', 'dummy', 'index.js'), 'export default 1\n')
  fs.writeFileSync(path.join(repoDir, '.gitignore'), 'node_modules/\n')
  fs.writeFileSync(
    path.join(repoDir, 'frontend', 'client', 'package.json'),
    JSON.stringify({ name: 'demo-client', type: 'module', scripts: { test: 'node --test tests/*.test.mjs' } }, null, 2),
  )
  fs.writeFileSync(
    path.join(repoDir, 'frontend', 'client', 'status.mjs'),
    'export function statusName(code) {\n  return code === 10 ? "待支付" : "未知"\n}\n',
  )
  git(repoDir, ['add', '.'])
  git(repoDir, ['commit', '-m', 'chore: init monorepo'])

  // Bugfix commit with a regression test that FAILS on HEAD^ and PASSES on HEAD!
  fs.writeFileSync(
    path.join(repoDir, 'frontend', 'client', 'status.mjs'),
    [
      'export function statusName(code) {',
      '  const map = { 10: "待支付", 11: "待到店", 50: "已取消" }',
      '  return map[Number(code)] || "未知"',
      '}',
      '',
    ].join('\n'),
  )
  fs.writeFileSync(
    path.join(repoDir, 'frontend', 'client', 'tests', 'status.test.mjs'),
    [
      "import test from 'node:test'",
      "import assert from 'node:assert/strict'",
      "import { statusName } from '../status.mjs'",
      "test('maps 50 and 11', () => {",
      "  assert.equal(statusName(50), '已取消')",
      "  assert.equal(statusName(11), '待到店')",
      '})',
      '',
    ].join('\n'),
  )
  git(repoDir, ['add', '.'])
  git(repoDir, ['commit', '-m', 'fix(client): add 11 and 50 order status labels with test'])
  const headSha = git(repoDir, ['rev-parse', '--short=10', 'HEAD'])

  const rt = await createTrainStudioRuntime({ port: 0, dataDir, serverUrl: 'http://127.0.0.1:1' })
  try {
    const res = await fetch(`http://127.0.0.1:${rt.appPort}/rpc`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        method: 'dojo_precheck_baseline',
        params: { repo_path: repoDir, commit_sha: headSha, arena_dir: arenaDir },
      }),
    })
    assert.equal(res.status, 200)
    const pre = await res.json()
    assert.equal(pre.ok, true)
    assert.equal(pre.status, 'done')
    assert.equal(pre.baseline_ok, true)
    assert.equal(pre.verify.build_stack, 'node(client)')
    // SWE-bench check: GT test from HEAD MUST FAIL on unpatched HEAD^!
    assert.equal(pre.gt_baseline_fail, true)
    assert.deepEqual(pre.gt_test_files, ['frontend/client/tests/status.test.mjs'])

    // Verify symlinked node_modules does NOT pollute git status / collectSandboxDiff!
    const { HostExec } = await import('../scripts/runner.mjs')
    const host = new HostExec('')
    const sbCheck = path.join(arenaDir, 'sb-symlink-check')
    fs.mkdirSync(arenaDir, { recursive: true })
    await rt.runner.createSealedSandbox(host, repoDir, sbCheck, headSha, arenaDir)
    assert.ok(fs.lstatSync(path.join(sbCheck, 'frontend', 'client', 'node_modules')).isSymbolicLink())
    const art = await rt.runner.collectSandboxDiff(host, sbCheck, arenaDir)
    assert.deepEqual(art.changed_files, [])
  } finally {
    await rt.close()
    fs.rmSync(tmpDir, { recursive: true, force: true })
  }
})

test('HTTP/RPC runtime handles health, rpc.methods, commit scan, and baseline precheck on a real local git repo', async () => {
  const tmpDir = makeTmpDir('train-studio-e2e-')
  const dataDir = path.join(tmpDir, 'data')
  const repoDir = path.join(tmpDir, 'sample-node-repo')
  const arenaDir = path.join(tmpDir, 'arena')
  fs.mkdirSync(repoDir, { recursive: true })

  git(repoDir, ['init', '-b', 'main'])
  git(repoDir, ['config', 'user.email', 'dojo@example.com'])
  git(repoDir, ['config', 'user.name', 'Dojo Tester'])

  fs.writeFileSync(
    path.join(repoDir, 'package.json'),
    JSON.stringify(
      {
        name: 'sample-node-repo',
        version: '1.0.0',
        type: 'module',
        scripts: { test: 'node --test' },
      },
      null,
      2,
    ),
  )
  fs.writeFileSync(
    path.join(repoDir, 'math.mjs'),
    'export function add(a, b) {\n  return a + b\n}\n',
  )
  fs.writeFileSync(
    path.join(repoDir, 'math.test.mjs'),
    [
      "import test from 'node:test'",
      "import assert from 'node:assert/strict'",
      "import { add } from './math.mjs'",
      "test('add', () => assert.equal(add(1, 2), 3))",
      '',
    ].join('\n'),
  )
  git(repoDir, ['add', '.'])
  git(repoDir, ['commit', '-m', 'chore: initial baseline'])

  // Second commit with >= 10 churn lines so dojo_scan_commits picks it up!
  fs.writeFileSync(
    path.join(repoDir, 'math.mjs'),
    [
      'export function add(a, b) {',
      '  return Number(a) + Number(b)',
      '}',
      '',
      'export function clamp(x, lo, hi) {',
      '  const n = Number(x)',
      '  if (!Number.isFinite(n)) return lo',
      '  return Math.min(hi, Math.max(lo, n))',
      '}',
      '',
      'export function roundTo(x, digits = 2) {',
      '  const p = 10 ** digits',
      '  return Math.round(Number(x) * p) / p',
      '}',
      '',
    ].join('\n'),
  )
  fs.writeFileSync(
    path.join(repoDir, 'math.test.mjs'),
    [
      "import test from 'node:test'",
      "import assert from 'node:assert/strict'",
      "import { add, clamp, roundTo } from './math.mjs'",
      "test('add', () => assert.equal(add('1', 2), 3))",
      "test('clamp', () => assert.equal(clamp(10, 0, 5), 5))",
      "test('roundTo', () => assert.equal(roundTo(3.14159, 2), 3.14))",
      '',
    ].join('\n'),
  )
  git(repoDir, ['add', '.'])
  git(repoDir, ['commit', '-m', 'fix: coerce numeric inputs and add clamp/round helpers'])
  const headSha = git(repoDir, ['rev-parse', '--short=10', 'HEAD'])

  const rt = await createTrainStudioRuntime({
    port: 0,
    dataDir,
    serverUrl: 'http://127.0.0.1:1',
  })

  try {
    const base = `http://127.0.0.1:${rt.appPort}`

    // 1. /health
    const healthRes = await fetch(`${base}/health`)
    assert.equal(healthRes.status, 200)
    const health = await healthRes.json()
    assert.equal(health.ok, true)
    assert.equal(health.app, 'train-studio')

    // 2. rpc.methods
    const rpc = async (method, params = {}) => {
      const r = await fetch(`${base}/rpc`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ method, params }),
      })
      assert.equal(r.status, 200, `RPC ${method} status ${r.status}`)
      return r.json()
    }

    const methods = await rpc('rpc.methods')
    assert.equal(methods.ok, true)
    const names = methods.methods.map((m) => m.name)
    assert.ok(names.includes('dojo_scan_commits'))
    assert.ok(names.includes('dojo_precheck_baseline'))
    assert.ok(names.includes('dojo_start_campaign'))
    assert.ok(names.includes('dojo_rollback_gene'))
    assert.ok(names.includes('dojo_purify_genes'))
    assert.ok(names.includes('dojo_kernel_status'))
    assert.ok(names.includes('dojo_verify_kernel'))
    assert.ok(names.includes('dojo_autopilot_kernel'))
    assert.ok(names.includes('dojo_get_kernel_job'))
    assert.ok(names.includes('dojo_list_kernel_jobs'))
    assert.ok(names.includes('dojo_flywheel_patrol'))
    assert.ok(names.includes('dojo_start_kernel_goal'))
    assert.ok(names.includes('dojo_get_kernel_goal'))
    assert.ok(names.includes('dojo_list_kernel_goals'))
    assert.ok(names.includes('dojo_cancel_kernel_goal'))
    assert.ok(names.includes('dojo_check_plugin_canaries'))
    assert.ok(names.includes('dojo_harvest_live_regressions'))
    assert.equal(names.length, 26)

    // Verify kernel_jobs persistence in store
    const kj = rt.store.createKernelJob({
      proposal_id: 'prop-demo-1',
      proposal_title: 'demo kernel evolution',
      risk_level: 'low',
      promote: false,
    })
    assert.ok(kj.id.startsWith('kevo_'))
    const kjRes = await rpc('dojo_get_kernel_job', { job_id: kj.id })
    assert.equal(kjRes.ok, true)
    assert.equal(kjRes.job.proposal_id, 'prop-demo-1')
    const kjList = await rpc('dojo_list_kernel_jobs', {})
    assert.equal(kjList.ok, true)
    assert.equal(kjList.jobs.length, 1)

    // 3. dojo_scan_commits
    const scan = await rpc('dojo_scan_commits', {
      repo_path: repoDir,
      limit: 10,
      min_files: 1,
      max_files: 10,
    })
    assert.equal(scan.ok, true)
    assert.ok(scan.commits.length >= 1)
    assert.ok(headSha.startsWith(scan.commits[0].short_sha))
    assert.equal(scan.commits[0].file_count, 2)
    assert.ok(scan.commits[0].tags.includes('BUGFIX'))
    assert.ok(scan.commits[0].tags.includes('TEST'))

    // 4. dojo_precheck_baseline (exports sealed sandbox at HEAD^, runs node --test, cleans up!)
    const pre = await rpc('dojo_precheck_baseline', {
      repo_path: repoDir,
      commit_sha: headSha,
      arena_dir: arenaDir,
      verify_cmd: 'node --test',
    })
    assert.equal(pre.ok, true)
    assert.equal(pre.status, 'done')
    assert.ok(String(pre.precheck_id || '').startsWith('pre_'))
    assert.equal(pre.baseline_ok, true)
    assert.ok(headSha.startsWith(pre.commit_sha))
    // Polling a finished precheck_id returns cached result immediately
    const polled = await rpc('dojo_precheck_baseline', { precheck_id: pre.precheck_id })
    assert.equal(polled.ok, true)
    assert.equal(polled.status, 'done')
    assert.equal(polled.baseline_ok, true)
    if (fs.existsSync(arenaDir)) {
      const leftovers = fs.readdirSync(arenaDir).filter((f) => f.includes('precheck'))
      assert.equal(leftovers.length, 0, `Expected precheck sandbox cleanup, found: ${leftovers.join(', ')}`)
    }
  } finally {
    await rt.close()
    fs.rmSync(tmpDir, { recursive: true, force: true })
  }
})

test('DgmGoalManager.buildGoalArgs wires zero-recompile plugin evolution and tournament flags', () => {
  const mgr = new DgmGoalManager({ repoRoot: '/tmp/fake-repo', arenaDir: '/tmp/fake-arena' })
  const { args } = mgr.buildGoalArgs({
    goal_id: 'goal_plug_1',
    eval_model: 'gpt-6.3-astra',
    plugin_target: 'harness-diff-verifier',
    extra_plugins: 'harness-coding-booster',
    protocol: 'openai_chat',
    tournament: 'adaptive',
    tournament_b_model: 'MiniMax-M4',
    enable_tier2_architect: true,
    run_peer_agy: false,
  })
  assert.ok(args.includes('--plugin-target'))
  assert.equal(args[args.indexOf('--plugin-target') + 1], 'harness-diff-verifier')
  assert.equal(args[args.indexOf('--extra-plugins') + 1], 'harness-coding-booster')
  assert.equal(args[args.indexOf('--tournament') + 1], 'adaptive')
  assert.equal(args[args.indexOf('--tournament-b-model') + 1], 'MiniMax-M4')
  assert.ok(args.includes('--enable-tier2-architect'))
  assert.ok(!args.includes('--run-peer-agy'))
})

test('Closed-loop plugin canary watchdog auto-rolls back degraded plugins, graduates healthy ones, and harvests live regressions', async () => {
  const { DatabaseSync } = await import('node:sqlite')
  const tmpDir = makeTmpDir('train-studio-canary-')
  try {
    const arenaDir = path.join(tmpDir, 'arena')
    const repoRoot = path.join(tmpDir, 'repo')
    const livePlugins = path.join(repoRoot, 'astmora-core', 'capabilities', 'plugins')
    fs.mkdirSync(arenaDir, { recursive: true })
    fs.mkdirSync(path.join(livePlugins, 'bad-plug'), { recursive: true })
    fs.writeFileSync(path.join(repoRoot, 'astmora-core', 'Cargo.toml'), '[package]\nname = "astmora-core"\n')
    fs.mkdirSync(path.join(livePlugins, 'good-plug'), { recursive: true })
    fs.mkdirSync(path.join(livePlugins, '.backups', 'bad-plug', 'v0'), { recursive: true })
    fs.mkdirSync(path.join(livePlugins, '.backups', 'good-plug', 'v0'), { recursive: true })

    // v1 currently live, v0 in backup
    fs.writeFileSync(path.join(livePlugins, 'bad-plug', 'PLUGIN.yaml'), 'id: bad-plug\nversion: 2.0.0\n')
    fs.writeFileSync(path.join(livePlugins, '.backups', 'bad-plug', 'v0', 'PLUGIN.yaml'), 'id: bad-plug\nversion: 1.0.0\n')
    fs.writeFileSync(path.join(livePlugins, 'good-plug', 'PLUGIN.yaml'), 'id: good-plug\nversion: 2.0.0\n')

    // Seed dgm_state.db with 2 canary promotions
    const dgmDb = new DatabaseSync(path.join(arenaDir, 'dgm_state.db'))
    dgmDb.exec(`
      CREATE TABLE plugin_promotions (
        promotion_id TEXT PRIMARY KEY,
        goal_id TEXT NOT NULL,
        plugin_id TEXT NOT NULL,
        live_dir TEXT NOT NULL,
        backup_dir TEXT NOT NULL,
        champion_dir TEXT NOT NULL,
        status TEXT NOT NULL DEFAULT 'canary',
        reason TEXT NOT NULL DEFAULT '',
        promoted_at TEXT NOT NULL,
        resolved_at TEXT NOT NULL DEFAULT ''
      );
    `)
    const promoAt = new Date(Date.now() - 60_000).toISOString()
    const insPromo = dgmDb.prepare(
      'INSERT INTO plugin_promotions VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)',
    )
    insPromo.run(
      'prom_bad',
      'goal_1',
      'bad-plug',
      path.join(livePlugins, 'bad-plug'),
      path.join(livePlugins, '.backups', 'bad-plug', 'v0'),
      '/tmp/champ_bad',
      'canary',
      '',
      promoAt,
      '',
    )
    insPromo.run(
      'prom_good',
      'goal_2',
      'good-plug',
      path.join(livePlugins, 'good-plug'),
      path.join(livePlugins, '.backups', 'good-plug', 'v0'),
      '/tmp/champ_good',
      'canary',
      '',
      promoAt,
      '',
    )
    dgmDb.close()

    // Seed live astmora.db with failing telemetry for bad-plug + healthy telemetry for good-plug
    const liveDbPath = path.join(tmpDir, 'astmora.db')
    const astDb = new DatabaseSync(liveDbPath)
    astDb.exec(`
      CREATE TABLE skill_telemetry (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        pack_id TEXT,
        skill_id TEXT,
        variant_kind TEXT,
        outcome TEXT,
        latency_ms INTEGER,
        created_at TEXT
      );
      CREATE TABLE friction_events (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        kind TEXT,
        summary TEXT,
        created_at TEXT
      );
    `)
    const nowIso = new Date().toISOString()
    const insTel = astDb.prepare(
      'INSERT INTO skill_telemetry (pack_id, skill_id, variant_kind, outcome, latency_ms, created_at) VALUES (?, ?, ?, ?, ?, ?)',
    )
    for (let i = 0; i < 4; i++) insTel.run('bad-plug', 'before_finish', 'hook', 'error', 120, nowIso)
    for (let i = 0; i < 8; i++) insTel.run('good-plug', 'after_tool', 'hook', 'ok', 25, nowIso)
    const fakeSecret = ['sk', '1234567890abcdefghijklmnop'].join('-')
    astDb
      .prepare('INSERT INTO friction_events (kind, summary, created_at) VALUES (?, ?, ?)')
      .run('hook_err', `bad-plug failed with secret ${fakeSecret}`, nowIso)
    astDb.close()

    const mgr = new DgmGoalManager({ repoRoot, arenaDir })
    const canaryRes = mgr.checkPluginCanaries({ liveDbPath })
    assert.equal(canaryRes.ok, true)
    assert.equal(canaryRes.rolled_back.length, 1)
    assert.equal(canaryRes.rolled_back[0].plugin_id, 'bad-plug')
    assert.equal(canaryRes.rolled_back[0].restored, true)
    assert.equal(canaryRes.graduated.length, 1)
    assert.equal(canaryRes.graduated[0].plugin_id, 'good-plug')

    // Confirm atomic rollback restored v1.0.0 into live_dir!
    const restoredYaml = fs.readFileSync(path.join(livePlugins, 'bad-plug', 'PLUGIN.yaml'), 'utf8')
    assert.ok(restoredYaml.includes('version: 1.0.0'), `Expected restored backup v1.0.0, got: ${restoredYaml}`)

    // Confirm live regression harvester exports scrubbed digest & flags evolvable plugin!
    const harv = mgr.harvestLiveRegressions({ liveDbPath })
    assert.equal(harv.ok, true)
    assert.equal(harv.evolvable_plugins.length, 1)
    assert.equal(harv.evolvable_plugins[0].pack_id, 'bad-plug')
    const digestRaw = fs.readFileSync(harv.evolvable_plugins[0].digest_path, 'utf8')
    assert.ok(!digestRaw.includes('sk-1234567890'), 'secret must be scrubbed from live regression digest')
    assert.ok(digestRaw.includes('[REDACTED]'))
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true })
  }
})
