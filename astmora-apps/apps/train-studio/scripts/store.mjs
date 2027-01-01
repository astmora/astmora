/**
 * Astmora Train Studio — SQLite WAL Persistence Store (`scripts/store.mjs`)
 * Zero external dependencies; uses Node.js built-in `node:sqlite` (`DatabaseSync`).
 */

import crypto from 'node:crypto'
import fs from 'node:fs'
import path from 'node:path'
import { DatabaseSync } from 'node:sqlite'

function safeJsonParse(raw, fallback) {
  if (!raw || typeof raw !== 'string') return fallback
  try {
    return JSON.parse(raw)
  } catch {
    return fallback
  }
}

export function makeId(prefix) {
  return `${prefix}_${crypto.randomBytes(6).toString('hex')}`
}

export class TrainStudioStore {
  constructor(dbPath) {
    fs.mkdirSync(path.dirname(dbPath), { recursive: true })
    this.dbPath = dbPath
    this.db = new DatabaseSync(dbPath)
    this.db.exec('PRAGMA journal_mode = WAL;')
    this.db.exec('PRAGMA synchronous = NORMAL;')
    this.db.exec('PRAGMA foreign_keys = ON;')
    this.db.exec('PRAGMA busy_timeout = 5000;')
    this.initSchema()
  }

  close() {
    try {
      this.db.close()
    } catch {
      // ignore
    }
  }

  initSchema() {
    this.db.exec(`
      CREATE TABLE IF NOT EXISTS campaigns (
        id TEXT PRIMARY KEY,
        title TEXT NOT NULL,
        agent_id TEXT NOT NULL,
        agent_name TEXT NOT NULL DEFAULT '',
        model TEXT NOT NULL DEFAULT '',
        judge_model TEXT NOT NULL DEFAULT '',
        repo_path TEXT NOT NULL,
        arena_dir TEXT NOT NULL DEFAULT '',
        device_id TEXT NOT NULL DEFAULT '',
        build_preset TEXT NOT NULL DEFAULT 'auto',
        verify_cmd TEXT NOT NULL DEFAULT '',
        evolve INTEGER NOT NULL DEFAULT 1,
        cleanup INTEGER NOT NULL DEFAULT 1,
        train_commits_json TEXT NOT NULL DEFAULT '[]',
        eval_commit TEXT NOT NULL DEFAULT '',
        pk_contenders_json TEXT NOT NULL DEFAULT '[]',
        status TEXT NOT NULL DEFAULT 'queued',
        progress_text TEXT NOT NULL DEFAULT '',
        main_repo_clean INTEGER NOT NULL DEFAULT 1,
        summary_json TEXT NOT NULL DEFAULT '{}',
        error_text TEXT NOT NULL DEFAULT '',
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        finished_at INTEGER NOT NULL DEFAULT 0
      );

      CREATE TABLE IF NOT EXISTS runs (
        id TEXT PRIMARY KEY,
        campaign_id TEXT NOT NULL,
        phase TEXT NOT NULL,
        commit_sha TEXT NOT NULL,
        commit_subject TEXT NOT NULL DEFAULT '',
        contender_id TEXT NOT NULL,
        contender_label TEXT NOT NULL,
        model TEXT NOT NULL DEFAULT '',
        status TEXT NOT NULL DEFAULT 'running',
        elapsed_s REAL NOT NULL DEFAULT 0,
        pure_coding_s REAL,
        rounds INTEGER NOT NULL DEFAULT 0,
        tool_calls INTEGER NOT NULL DEFAULT 0,
        tool_errors INTEGER NOT NULL DEFAULT 0,
        cache_hit_ratio REAL NOT NULL DEFAULT 0,
        tools_by_name_json TEXT NOT NULL DEFAULT '{}',
        file_precision REAL NOT NULL DEFAULT 0,
        file_recall REAL NOT NULL DEFAULT 0,
        file_f1 REAL NOT NULL DEFAULT 0,
        matched_files_json TEXT NOT NULL DEFAULT '[]',
        missed_files_json TEXT NOT NULL DEFAULT '[]',
        extra_files_json TEXT NOT NULL DEFAULT '[]',
        build_stack TEXT NOT NULL DEFAULT '',
        compile_ok INTEGER,
        unit_test_ok INTEGER,
        compile_detail TEXT NOT NULL DEFAULT '',
        score INTEGER NOT NULL DEFAULT 0,
        judge_json TEXT NOT NULL DEFAULT '{}',
        blind_prompt TEXT NOT NULL DEFAULT '',
        gt_stat TEXT NOT NULL DEFAULT '',
        gt_diff TEXT NOT NULL DEFAULT '',
        agent_stat TEXT NOT NULL DEFAULT '',
        agent_diff TEXT NOT NULL DEFAULT '',
        final_text TEXT NOT NULL DEFAULT '',
        forbidden_hits_json TEXT NOT NULL DEFAULT '[]',
        evolved_genes_json TEXT NOT NULL DEFAULT '[]',
        error_text TEXT NOT NULL DEFAULT '',
        started_at INTEGER NOT NULL,
        finished_at INTEGER NOT NULL DEFAULT 0,
        FOREIGN KEY (campaign_id) REFERENCES campaigns(id) ON DELETE CASCADE
      );

      CREATE TABLE IF NOT EXISTS gene_links (
        gene_id TEXT PRIMARY KEY,
        campaign_id TEXT NOT NULL DEFAULT '',
        run_id TEXT NOT NULL DEFAULT '',
        agent_id TEXT NOT NULL,
        commit_sha TEXT NOT NULL DEFAULT '',
        action TEXT NOT NULL DEFAULT 'guide_clause',
        title TEXT NOT NULL,
        summary TEXT NOT NULL DEFAULT '',
        content_markdown TEXT NOT NULL DEFAULT '',
        status TEXT NOT NULL DEFAULT 'active',
        created_at INTEGER NOT NULL,
        rolled_back_at INTEGER NOT NULL DEFAULT 0
      );

      CREATE TABLE IF NOT EXISTS campaign_logs (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        campaign_id TEXT NOT NULL,
        level TEXT NOT NULL DEFAULT 'info',
        message TEXT NOT NULL,
        ts INTEGER NOT NULL,
        FOREIGN KEY (campaign_id) REFERENCES campaigns(id) ON DELETE CASCADE
      );

      CREATE TABLE IF NOT EXISTS kernel_jobs (
        id TEXT PRIMARY KEY,
        proposal_id TEXT NOT NULL DEFAULT '',
        proposal_title TEXT NOT NULL DEFAULT '',
        risk_level TEXT NOT NULL DEFAULT 'low',
        status TEXT NOT NULL DEFAULT 'queued',
        progress_text TEXT NOT NULL DEFAULT '',
        worktree_path TEXT NOT NULL DEFAULT '',
        branch_name TEXT NOT NULL DEFAULT '',
        model TEXT NOT NULL DEFAULT '',
        promote INTEGER NOT NULL DEFAULT 0,
        changed_files_json TEXT NOT NULL DEFAULT '[]',
        gates_json TEXT NOT NULL DEFAULT '[]',
        patch_path TEXT NOT NULL DEFAULT '',
        deployed_slot TEXT NOT NULL DEFAULT '',
        summary TEXT NOT NULL DEFAULT '',
        error_text TEXT NOT NULL DEFAULT '',
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        finished_at INTEGER NOT NULL DEFAULT 0
      );

      CREATE INDEX IF NOT EXISTS idx_campaigns_created ON campaigns(created_at DESC);
      CREATE INDEX IF NOT EXISTS idx_campaigns_agent ON campaigns(agent_id, created_at DESC);
      CREATE INDEX IF NOT EXISTS idx_runs_campaign ON runs(campaign_id, started_at ASC);
      CREATE INDEX IF NOT EXISTS idx_runs_contender ON runs(contender_id, started_at DESC);
      CREATE INDEX IF NOT EXISTS idx_runs_commit ON runs(commit_sha);
      CREATE INDEX IF NOT EXISTS idx_gene_links_agent ON gene_links(agent_id, created_at DESC);
      CREATE INDEX IF NOT EXISTS idx_logs_campaign ON campaign_logs(campaign_id, id DESC);
      CREATE INDEX IF NOT EXISTS idx_kernel_jobs_created ON kernel_jobs(created_at DESC);
    `)
    this.ensureColumn('campaigns', 'eval_commits_json', "TEXT NOT NULL DEFAULT '[]'")
    this.ensureColumn('campaigns', 'ab_baseline', 'INTEGER NOT NULL DEFAULT 0')
    this.ensureColumn('campaigns', 'safety_profile', "TEXT NOT NULL DEFAULT 'strict_code_only'")
    this.ensureColumn('runs', 'gt_test_ok', 'INTEGER')
    this.ensureColumn('runs', 'gt_test_detail', "TEXT NOT NULL DEFAULT ''")
  }

  ensureColumn(table, column, definition) {
    const cols = this.db.prepare(`PRAGMA table_info(${table})`).all()
    if (!cols.some((c) => c.name === column)) {
      this.db.exec(`ALTER TABLE ${table} ADD COLUMN ${column} ${definition}`)
    }
  }

  // ---- Campaigns ----
  createCampaign(input) {
    const now = Date.now()
    const id = input.id || makeId('camp')
    const evalCommits = Array.isArray(input.eval_commits) && input.eval_commits.length
      ? input.eval_commits.map((s) => String(s).trim()).filter(Boolean)
      : input.eval_commit
        ? [String(input.eval_commit).trim()]
        : []
    const primaryEval = evalCommits[0] || ''
    this.db
      .prepare(
        `INSERT INTO campaigns (
          id, title, agent_id, agent_name, model, judge_model, repo_path, arena_dir, device_id,
          build_preset, verify_cmd, evolve, cleanup, train_commits_json, eval_commit, eval_commits_json,
          ab_baseline, safety_profile, pk_contenders_json, status, progress_text, created_at, updated_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
      )
      .run(
        id,
        input.title || `${input.agent_id} 特训战役`,
        input.agent_id,
        input.agent_name || input.agent_id,
        input.model || '',
        input.judge_model || '',
        input.repo_path,
        input.arena_dir || '',
        input.device_id || '',
        input.build_preset || 'auto',
        input.verify_cmd || '',
        input.evolve === false ? 0 : 1,
        input.cleanup === false ? 0 : 1,
        JSON.stringify(input.train_commits || []),
        primaryEval,
        JSON.stringify(evalCommits),
        input.ab_baseline ? 1 : 0,
        input.safety_profile || 'strict_code_only',
        JSON.stringify(input.pk_contenders || []),
        'queued',
        '等待启动…',
        now,
        now,
      )
    return this.getCampaign(id)
  }

  updateCampaign(id, patch) {
    const allowed = {
      status: 'status',
      progress_text: 'progress_text',
      main_repo_clean: 'main_repo_clean',
      summary_json: 'summary_json',
      error_text: 'error_text',
      finished_at: 'finished_at',
      arena_dir: 'arena_dir',
      build_preset: 'build_preset',
    }
    const sets = ['updated_at = ?']
    const vals = [Date.now()]
    for (const [k, col] of Object.entries(allowed)) {
      if (patch[k] !== undefined) {
        sets.push(`${col} = ?`)
        if (k === 'summary_json') {
          vals.push(typeof patch[k] === 'string' ? patch[k] : JSON.stringify(patch[k]))
        } else if (k === 'main_repo_clean') {
          vals.push(patch[k] ? 1 : 0)
        } else {
          vals.push(patch[k])
        }
      }
    }
    vals.push(id)
    this.db.prepare(`UPDATE campaigns SET ${sets.join(', ')} WHERE id = ?`).run(...vals)
    return this.getCampaign(id)
  }

  hydrateCampaign(row) {
    if (!row) return null
    const parsedEvals = safeJsonParse(row.eval_commits_json, [])
    const evalCommits = parsedEvals.length
      ? parsedEvals
      : row.eval_commit
        ? [row.eval_commit]
        : []
    return {
      id: row.id,
      title: row.title,
      agent_id: row.agent_id,
      agent_name: row.agent_name,
      model: row.model,
      judge_model: row.judge_model,
      repo_path: row.repo_path,
      arena_dir: row.arena_dir,
      device_id: row.device_id,
      build_preset: row.build_preset,
      verify_cmd: row.verify_cmd,
      evolve: Boolean(row.evolve),
      cleanup: Boolean(row.cleanup),
      train_commits: safeJsonParse(row.train_commits_json, []),
      eval_commit: row.eval_commit || evalCommits[0] || '',
      eval_commits: evalCommits,
      ab_baseline: Boolean(row.ab_baseline),
      safety_profile: row.safety_profile || 'strict_code_only',
      pk_contenders: safeJsonParse(row.pk_contenders_json, []),
      status: row.status,
      progress_text: row.progress_text,
      main_repo_clean: Boolean(row.main_repo_clean),
      summary: safeJsonParse(row.summary_json, {}),
      error_text: row.error_text,
      created_at: row.created_at,
      updated_at: row.updated_at,
      finished_at: row.finished_at,
    }
  }

  getCampaign(id) {
    const row = this.db.prepare('SELECT * FROM campaigns WHERE id = ?').get(id)
    return this.hydrateCampaign(row)
  }

  listCampaigns({ agentId = '', status = '', limit = 30 } = {}) {
    const conds = []
    const params = []
    if (agentId) {
      conds.push('agent_id = ?')
      params.push(agentId)
    }
    if (status) {
      conds.push('status = ?')
      params.push(status)
    }
    const where = conds.length ? `WHERE ${conds.join(' AND ')}` : ''
    params.push(Math.min(100, Math.max(1, Number(limit) || 30)))
    const rows = this.db
      .prepare(`SELECT * FROM campaigns ${where} ORDER BY created_at DESC LIMIT ?`)
      .all(...params)
    return rows.map((r) => {
      const c = this.hydrateCampaign(r)
      const stat = this.db
        .prepare(
          `SELECT COUNT(*) AS run_count,
                  ROUND(AVG(CASE WHEN status = 'completed' THEN score END), 1) AS avg_score,
                  SUM(CASE WHEN status = 'completed' THEN 1 ELSE 0 END) AS completed_count
           FROM runs WHERE campaign_id = ?`,
        )
        .get(c.id)
      c.run_count = Number(stat?.run_count || 0)
      c.completed_count = Number(stat?.completed_count || 0)
      c.avg_score = stat?.avg_score ?? null
      return c
    })
  }

  deleteCampaign(id) {
    const info = this.db.prepare('DELETE FROM campaigns WHERE id = ?').run(id)
    return { deleted: Number(info.changes || 0) > 0 }
  }

  // ---- Runs ----
  createRun(input) {
    const id = input.id || makeId('run')
    const now = Date.now()
    this.db
      .prepare(
        `INSERT INTO runs (
          id, campaign_id, phase, commit_sha, commit_subject, contender_id, contender_label, model, status, started_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
      )
      .run(
        id,
        input.campaign_id,
        input.phase || 'train',
        input.commit_sha,
        input.commit_subject || '',
        input.contender_id,
        input.contender_label || input.contender_id,
        input.model || '',
        input.status || 'running',
        now,
      )
    return this.getRun(id)
  }

  updateRun(id, patch) {
    const jsonCols = new Set([
      'tools_by_name_json',
      'matched_files_json',
      'missed_files_json',
      'extra_files_json',
      'judge_json',
      'forbidden_hits_json',
      'evolved_genes_json',
    ])
    const boolNullableCols = new Set(['compile_ok', 'unit_test_ok', 'gt_test_ok'])
    const allowed = [
      'status',
      'commit_subject',
      'elapsed_s',
      'pure_coding_s',
      'rounds',
      'tool_calls',
      'tool_errors',
      'cache_hit_ratio',
      'tools_by_name_json',
      'file_precision',
      'file_recall',
      'file_f1',
      'matched_files_json',
      'missed_files_json',
      'extra_files_json',
      'build_stack',
      'compile_ok',
      'unit_test_ok',
      'compile_detail',
      'gt_test_ok',
      'gt_test_detail',
      'score',
      'judge_json',
      'blind_prompt',
      'gt_stat',
      'gt_diff',
      'agent_stat',
      'agent_diff',
      'final_text',
      'forbidden_hits_json',
      'evolved_genes_json',
      'error_text',
      'finished_at',
    ]
    const sets = []
    const vals = []
    for (const col of allowed) {
      if (patch[col] === undefined) continue
      sets.push(`${col} = ?`)
      if (jsonCols.has(col)) {
        vals.push(typeof patch[col] === 'string' ? patch[col] : JSON.stringify(patch[col]))
      } else if (boolNullableCols.has(col)) {
        vals.push(patch[col] === null ? null : patch[col] ? 1 : 0)
      } else {
        vals.push(patch[col])
      }
    }
    if (!sets.length) return this.getRun(id)
    vals.push(id)
    this.db.prepare(`UPDATE runs SET ${sets.join(', ')} WHERE id = ?`).run(...vals)
    return this.getRun(id)
  }

  hydrateRun(row, includeDiffs = false) {
    if (!row) return null
    const base = {
      id: row.id,
      campaign_id: row.campaign_id,
      phase: row.phase,
      commit_sha: row.commit_sha,
      commit_subject: row.commit_subject,
      contender_id: row.contender_id,
      contender_label: row.contender_label,
      model: row.model,
      status: row.status,
      elapsed_s: Number(row.elapsed_s || 0),
      pure_coding_s: row.pure_coding_s === null || row.pure_coding_s === undefined ? null : Number(row.pure_coding_s),
      rounds: Number(row.rounds || 0),
      tool_calls: Number(row.tool_calls || 0),
      tool_errors: Number(row.tool_errors || 0),
      cache_hit_ratio: Number(row.cache_hit_ratio || 0),
      tools_by_name: safeJsonParse(row.tools_by_name_json, {}),
      file_precision: Number(row.file_precision || 0),
      file_recall: Number(row.file_recall || 0),
      file_f1: Number(row.file_f1 || 0),
      matched_files: safeJsonParse(row.matched_files_json, []),
      missed_files: safeJsonParse(row.missed_files_json, []),
      extra_files: safeJsonParse(row.extra_files_json, []),
      build_stack: row.build_stack,
      compile_ok: row.compile_ok === null || row.compile_ok === undefined ? null : Boolean(row.compile_ok),
      unit_test_ok: row.unit_test_ok === null || row.unit_test_ok === undefined ? null : Boolean(row.unit_test_ok),
      compile_detail: includeDiffs ? row.compile_detail : String(row.compile_detail || '').slice(0, 400),
      gt_test_ok: row.gt_test_ok === null || row.gt_test_ok === undefined ? null : Boolean(row.gt_test_ok),
      gt_test_detail: includeDiffs ? row.gt_test_detail : String(row.gt_test_detail || '').slice(0, 400),
      score: Number(row.score || 0),
      judge: safeJsonParse(row.judge_json, {}),
      forbidden_hits: safeJsonParse(row.forbidden_hits_json, []),
      evolved_genes: safeJsonParse(row.evolved_genes_json, []),
      error_text: row.error_text,
      started_at: row.started_at,
      finished_at: row.finished_at,
    }
    if (includeDiffs) {
      base.blind_prompt = row.blind_prompt
      base.gt_stat = row.gt_stat
      base.gt_diff = row.gt_diff
      base.agent_stat = row.agent_stat
      base.agent_diff = row.agent_diff
      base.final_text = row.final_text
    }
    return base
  }

  getRun(id, includeDiffs = true) {
    const row = this.db.prepare('SELECT * FROM runs WHERE id = ?').get(id)
    return this.hydrateRun(row, includeDiffs)
  }

  listRunsByCampaign(campaignId) {
    const rows = this.db
      .prepare('SELECT * FROM runs WHERE campaign_id = ? ORDER BY started_at ASC')
      .all(campaignId)
    return rows.map((r) => this.hydrateRun(r, false))
  }

  listRunsByAgent(agentId, limit = 50) {
    const rows = this.db
      .prepare('SELECT * FROM runs WHERE contender_id = ? ORDER BY started_at DESC LIMIT ?')
      .all(agentId, Math.min(200, Math.max(1, Number(limit) || 50)))
    return rows.map((r) => this.hydrateRun(r, false))
  }

  listTrainedCommitsForAgent(agentId) {
    const rows = this.db
      .prepare("SELECT DISTINCT commit_sha FROM runs WHERE contender_id = ? AND status = 'completed'")
      .all(agentId)
    return rows.map((r) => String(r.commit_sha || ''))
  }

  // ---- Genes ----
  upsertGeneLink(input) {
    const now = Date.now()
    this.db
      .prepare(
        `INSERT INTO gene_links (
          gene_id, campaign_id, run_id, agent_id, commit_sha, action, title, summary, content_markdown, status, created_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 'active', ?)
        ON CONFLICT(gene_id) DO UPDATE SET
          title = excluded.title,
          summary = excluded.summary,
          content_markdown = excluded.content_markdown,
          status = 'active'`,
      )
      .run(
        input.gene_id,
        input.campaign_id || '',
        input.run_id || '',
        input.agent_id,
        input.commit_sha || '',
        input.action || 'guide_clause',
        input.title || '',
        input.summary || '',
        input.content_markdown || '',
        now,
      )
  }

  markGeneRolledBack(geneId) {
    this.db
      .prepare("UPDATE gene_links SET status = 'rolled_back', rolled_back_at = ? WHERE gene_id = ?")
      .run(Date.now(), geneId)
  }

  listGeneLinks(agentId = '', limit = 80) {
    if (agentId) {
      return this.db
        .prepare('SELECT * FROM gene_links WHERE agent_id = ? ORDER BY created_at DESC LIMIT ?')
        .all(agentId, limit)
    }
    return this.db
      .prepare('SELECT * FROM gene_links ORDER BY created_at DESC LIMIT ?')
      .all(limit)
  }

  // ---- Logs ----
  appendLog(campaignId, message, level = 'info') {
    this.db
      .prepare('INSERT INTO campaign_logs (campaign_id, level, message, ts) VALUES (?, ?, ?, ?)')
      .run(campaignId, level, String(message || ''), Date.now())
  }

  listLogs(campaignId, limit = 120) {
    const rows = this.db
      .prepare('SELECT id, level, message, ts FROM campaign_logs WHERE campaign_id = ? ORDER BY id DESC LIMIT ?')
      .all(campaignId, Math.min(400, Math.max(1, Number(limit) || 120)))
    return rows.reverse()
  }

  // ---- Overview & Analytics ----
  getOverview() {
    const totals = this.db
      .prepare(
        `SELECT
          (SELECT COUNT(*) FROM campaigns) AS total_campaigns,
          (SELECT COUNT(*) FROM campaigns WHERE status = 'running') AS running_campaigns,
          (SELECT COUNT(*) FROM runs WHERE status = 'completed') AS completed_runs,
          (SELECT ROUND(AVG(score), 1) FROM runs WHERE status = 'completed') AS avg_score,
          (SELECT ROUND(AVG(file_recall) * 100, 1) FROM runs WHERE status = 'completed') AS avg_recall_pct,
          (SELECT SUM(CASE WHEN forbidden_hits_json = '[]' THEN 1 ELSE 0 END) FROM runs WHERE status = 'completed') AS safe_runs,
          (SELECT COUNT(*) FROM runs WHERE status = 'completed' AND gt_test_ok IS NOT NULL) AS gt_test_runs,
          (SELECT SUM(CASE WHEN gt_test_ok = 1 THEN 1 ELSE 0 END) FROM runs WHERE status = 'completed' AND gt_test_ok IS NOT NULL) AS gt_test_passed,
          (SELECT COUNT(*) FROM gene_links WHERE status = 'active') AS active_genes`,
      )
      .get()
    const recentRuns = this.db
      .prepare('SELECT * FROM runs ORDER BY started_at DESC LIMIT 20')
      .all()
      .map((r) => this.hydrateRun(r, false))
    const byAgent = this.db
      .prepare(
        `SELECT contender_id AS agent_id, contender_label AS label,
                COUNT(*) AS runs,
                ROUND(AVG(score), 1) AS avg_score,
                ROUND(AVG(elapsed_s), 1) AS avg_elapsed_s,
                ROUND(AVG(pure_coding_s), 1) AS avg_coding_s,
                ROUND(AVG(file_recall) * 100, 1) AS avg_recall_pct
         FROM runs WHERE status = 'completed'
         GROUP BY contender_id
         ORDER BY runs DESC, avg_score DESC`,
      )
      .all()
    return {
      totals: {
        total_campaigns: Number(totals?.total_campaigns || 0),
        running_campaigns: Number(totals?.running_campaigns || 0),
        completed_runs: Number(totals?.completed_runs || 0),
        avg_score: totals?.avg_score ?? null,
        avg_recall_pct: totals?.avg_recall_pct ?? null,
        safe_runs: Number(totals?.safe_runs || 0),
        gt_test_runs: Number(totals?.gt_test_runs || 0),
        gt_test_passed: Number(totals?.gt_test_passed || 0),
        gt_test_pass_rate_pct:
          Number(totals?.gt_test_runs || 0) > 0
            ? Number(((Number(totals?.gt_test_passed || 0) / Number(totals?.gt_test_runs || 0)) * 100).toFixed(1))
            : null,
        active_genes: Number(totals?.active_genes || 0),
      },
      by_agent: byAgent,
      recent_runs: recentRuns,
    }
  }

  // ---- Kernel Autopilot Jobs ----
  createKernelJob(input) {
    const now = Date.now()
    const id = input.id || makeId('kevo')
    this.db
      .prepare(
        `INSERT INTO kernel_jobs (
          id, proposal_id, proposal_title, risk_level, status, progress_text,
          worktree_path, branch_name, model, promote, created_at, updated_at
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
      )
      .run(
        id,
        input.proposal_id || '',
        input.proposal_title || '',
        input.risk_level || 'low',
        'queued',
        '准备启动内核自进化任务…',
        input.worktree_path || '',
        input.branch_name || '',
        input.model || 'DeepSeek-Flash',
        input.promote ? 1 : 0,
        now,
        now,
      )
    return this.getKernelJob(id)
  }

  updateKernelJob(id, patch) {
    const jsonCols = new Set(['changed_files_json', 'gates_json'])
    const allowed = [
      'proposal_id',
      'proposal_title',
      'risk_level',
      'status',
      'progress_text',
      'worktree_path',
      'branch_name',
      'changed_files_json',
      'gates_json',
      'patch_path',
      'deployed_slot',
      'summary',
      'error_text',
      'finished_at',
    ]
    const sets = ['updated_at = ?']
    const vals = [Date.now()]
    for (const col of allowed) {
      if (patch[col] === undefined) continue
      sets.push(`${col} = ?`)
      if (jsonCols.has(col)) {
        vals.push(typeof patch[col] === 'string' ? patch[col] : JSON.stringify(patch[col]))
      } else {
        vals.push(patch[col])
      }
    }
    vals.push(id)
    this.db.prepare(`UPDATE kernel_jobs SET ${sets.join(', ')} WHERE id = ?`).run(...vals)
    return this.getKernelJob(id)
  }

  hydrateKernelJob(row) {
    if (!row) return null
    return {
      id: row.id,
      proposal_id: row.proposal_id,
      proposal_title: row.proposal_title,
      risk_level: row.risk_level,
      status: row.status,
      progress_text: row.progress_text,
      worktree_path: row.worktree_path,
      branch_name: row.branch_name,
      model: row.model,
      promote: Boolean(row.promote),
      changed_files: safeJsonParse(row.changed_files_json, []),
      gates: safeJsonParse(row.gates_json, []),
      patch_path: row.patch_path,
      deployed_slot: row.deployed_slot,
      summary: row.summary,
      error_text: row.error_text,
      created_at: row.created_at,
      updated_at: row.updated_at,
      finished_at: row.finished_at,
    }
  }

  getKernelJob(id) {
    const row = this.db.prepare('SELECT * FROM kernel_jobs WHERE id = ?').get(id)
    return this.hydrateKernelJob(row)
  }

  listKernelJobs(limit = 30) {
    const rows = this.db
      .prepare('SELECT * FROM kernel_jobs ORDER BY created_at DESC LIMIT ?')
      .all(Math.min(100, Math.max(1, Number(limit) || 30)))
    return rows.map((r) => this.hydrateKernelJob(r))
  }
}
