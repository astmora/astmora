//! Gene Fitness Ledger & Daily 5-Metric Fitness Scoreboard for Astmora Autonomy v3.

use chrono::Utc;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use astmora_core::{
    domain::{SharedSqlite, SQL_EXCLUDE_HUB_INTROSPECTION_SESSIONS},
    runtime::Runtime,
};

use crate::library::experiences::ExperienceService;

use super::schema::AUTONOMY_SCHEMA_SQL;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GeneRecord {
    pub gene_id: String,
    pub kind: String,         // memory_rule | sop_card | plugin_evolve
    pub target_scope: String, // global | agent:<id> | domain:<slug>
    pub target_ref: String,
    pub title: String,
    pub summary: String,
    pub content_markdown: String,
    pub tags: Vec<String>,
    pub status: String, // active | demoted | archived | rolled_back
    pub inject_count: i64,
    pub positive_hits: i64,
    pub negative_hits: i64,
    pub source_job_ids: Vec<String>,
    pub rollback_snapshot: Value,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CreateGeneReq {
    pub kind: String,
    pub target_scope: String,
    pub target_ref: String,
    pub title: String,
    pub summary: String,
    pub content_markdown: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub source_job_ids: Vec<String>,
    #[serde(default)]
    pub rollback_snapshot: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FitnessDailySnapshot {
    pub day: String,
    pub jobs_total: i64,
    pub jobs_done: i64,
    pub jobs_first_pass: i64,
    pub jobs_self_healed: i64,
    pub jobs_failed: i64,
    pub jobs_suspended: i64,
    pub first_pass_rate: f64,
    pub self_heal_rate: f64,
    pub friction_events: i64,
    pub tool_calls: i64,
    pub friction_rate: f64,
    pub genes_promoted: i64,
    pub genes_active: i64,
    pub genes_demoted: i64,
    pub learning_roi: f64,
    pub updated_at: String,
}

#[derive(Clone)]
pub struct GeneStore {
    db: SharedSqlite,
}

impl GeneStore {
    pub fn open(db: SharedSqlite) -> Result<Self, String> {
        {
            let conn = db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
            conn.execute_batch(AUTONOMY_SCHEMA_SQL)
                .map_err(|e| format!("init autonomy fitness schema: {e}"))?;
        }
        Ok(Self { db })
    }

    pub fn create_gene(&self, req: CreateGeneReq) -> Result<GeneRecord, String> {
        let now = Utc::now().to_rfc3339();
        let gene_id = format!("gene-{}", &Uuid::new_v4().simple().to_string()[..12]);
        let tags_json = serde_json::to_string(&req.tags).unwrap_or_else(|_| "[]".to_owned());
        let src_json =
            serde_json::to_string(&req.source_job_ids).unwrap_or_else(|_| "[]".to_owned());
        let snap_json =
            serde_json::to_string(&req.rollback_snapshot).unwrap_or_else(|_| "{}".to_owned());

        {
            let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
            conn.execute(
                "INSERT INTO gene_fitness (
                    gene_id, kind, target_scope, target_ref, title, summary, content_markdown,
                    tags_json, status, inject_count, positive_hits, negative_hits,
                    source_job_ids_json, rollback_snapshot_json, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'active', 0, 0, 0, ?9, ?10, ?11, ?11)",
                params![
                    gene_id,
                    req.kind.trim(),
                    req.target_scope.trim(),
                    req.target_ref.trim(),
                    req.title.trim(),
                    req.summary.trim(),
                    req.content_markdown.trim(),
                    tags_json,
                    src_json,
                    snap_json,
                    now,
                ],
            )
            .map_err(|e| format!("insert gene_fitness: {e}"))?;
        }

        self.get_gene(&gene_id)?
            .ok_or_else(|| "inserted gene disappeared".to_owned())
    }

    pub fn get_gene(&self, gene_id: &str) -> Result<Option<GeneRecord>, String> {
        let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
        conn.query_row(
            "SELECT gene_id, kind, target_scope, target_ref, title, summary, content_markdown,
                    tags_json, status, inject_count, positive_hits, negative_hits,
                    source_job_ids_json, rollback_snapshot_json, created_at, updated_at
             FROM gene_fitness WHERE gene_id = ?1",
            params![gene_id],
            row_to_gene,
        )
        .optional()
        .map_err(|e| format!("get gene: {e}"))
    }

    pub fn list_genes(&self, status_filter: Option<&str>, limit: usize) -> Result<Vec<GeneRecord>, String> {
        let cap = limit.clamp(1, 200) as i64;
        let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
        if let Some(st) = status_filter.map(str::trim).filter(|s| !s.is_empty()) {
            let mut stmt = conn
                .prepare(
                    "SELECT gene_id, kind, target_scope, target_ref, title, summary, content_markdown,
                            tags_json, status, inject_count, positive_hits, negative_hits,
                            source_job_ids_json, rollback_snapshot_json, created_at, updated_at
                     FROM gene_fitness WHERE status = ?1
                     ORDER BY updated_at DESC LIMIT ?2",
                )
                .map_err(|e| format!("prepare list_genes: {e}"))?;
            let rows = stmt
                .query_map(params![st, cap], row_to_gene)
                .map_err(|e| format!("query list_genes: {e}"))?
                .filter_map(|r| r.ok())
                .collect();
            Ok(rows)
        } else {
            let mut stmt = conn
                .prepare(
                    "SELECT gene_id, kind, target_scope, target_ref, title, summary, content_markdown,
                            tags_json, status, inject_count, positive_hits, negative_hits,
                            source_job_ids_json, rollback_snapshot_json, created_at, updated_at
                     FROM gene_fitness
                     ORDER BY updated_at DESC LIMIT ?1",
                )
                .map_err(|e| format!("prepare list_genes: {e}"))?;
            let rows = stmt
                .query_map(params![cap], row_to_gene)
                .map_err(|e| format!("query list_genes: {e}"))?
                .filter_map(|r| r.ok())
                .collect();
            Ok(rows)
        }
    }

    /// Selects active genes relevant to an agent + work_dir + prompt context for deterministic
    /// prompt injection.
    pub fn select_active_genes_for_job(
        &self,
        agent_id: &str,
        work_dir: &str,
        prompt: &str,
        max_genes: usize,
    ) -> Result<Vec<GeneRecord>, String> {
        let all_active = self.list_genes(Some("active"), 100)?;
        let agent_scope = format!("agent:{agent_id}");
        let haystack = format!("{} {}", work_dir, prompt).to_lowercase();

        let mut scored: Vec<(i64, GeneRecord)> = Vec::new();
        for g in all_active {
            let mut score: i64 = 0;
            let scope = g.target_scope.trim().to_lowercase();
            let lower_tags: Vec<String> = g
                .tags
                .iter()
                .map(|t| t.trim().to_lowercase())
                .filter(|t| t.len() >= 2)
                .collect();

            // Context-specific modality/interface tags: if a `global` gene is tagged with one of
            // these, only inject it when the job prompt/work_dir actually pertains to that domain
            // (prevents e.g. CLI stdout envelope rules from polluting pure library jobs).
            let has_cli_tag = lower_tags
                .iter()
                .any(|t| t == "cli" || t == "exit-code" || t == "command-line");
            let job_is_cli = haystack.contains("cli")
                || haystack.contains("命令行")
                || haystack.contains("--version")
                || haystack.contains("subcommand")
                || haystack.contains("子命令");
            if scope == "global" && has_cli_tag && !job_is_cli {
                continue;
            }

            let mut tag_hits: i64 = 0;
            for t in &lower_tags {
                if haystack.contains(t) {
                    tag_hits += 1;
                }
            }

            if scope == "global" {
                // Untagged global rules always apply; tagged global rules apply when at least 1
                // tag matches (or title keyword matches) so Fitness Ledger stays noise-free.
                if lower_tags.is_empty() || tag_hits > 0 || (has_cli_tag && job_is_cli) {
                    score += 40 + tag_hits * 20;
                }
            } else if scope == agent_scope.to_lowercase() {
                score += 60 + tag_hits * 20;
            } else if let Some(slug) = scope.strip_prefix("domain:") {
                let slug_t = slug.trim();
                if !slug_t.is_empty() && haystack.contains(slug_t) {
                    score += 80 + tag_hits * 20;
                }
            } else if tag_hits > 0 {
                score += tag_hits * 20;
            }
            if score > 0 {
                score += (g.positive_hits - g.negative_hits).clamp(-20, 40);
                scored.push((score, g));
            }
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.created_at.cmp(&a.1.created_at)));
        Ok(scored
            .into_iter()
            .take(max_genes.clamp(1, 10))
            .map(|(_, g)| g)
            .collect())
    }

    pub fn record_gene_injection(&self, gene_ids: &[String]) -> Result<(), String> {
        if gene_ids.is_empty() {
            return Ok(());
        }
        let now = Utc::now().to_rfc3339();
        let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
        for id in gene_ids {
            let _ = conn.execute(
                "UPDATE gene_fitness
                 SET inject_count = inject_count + 1, updated_at = ?2
                 WHERE gene_id = ?1 AND status = 'active'",
                params![id, now],
            );
        }
        Ok(())
    }

    pub fn record_gene_outcome(
        &self,
        gene_ids: &[String],
        positive: bool,
    ) -> Result<Vec<String>, String> {
        if gene_ids.is_empty() {
            return Ok(Vec::new());
        }
        let now = Utc::now().to_rfc3339();
        let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
        let mut demoted = Vec::new();
        for id in gene_ids {
            if positive {
                let _ = conn.execute(
                    "UPDATE gene_fitness
                     SET positive_hits = positive_hits + 1, updated_at = ?2
                     WHERE gene_id = ?1 AND status = 'active'",
                    params![id, now],
                );
            } else {
                let _ = conn.execute(
                    "UPDATE gene_fitness
                     SET negative_hits = negative_hits + 1, updated_at = ?2
                     WHERE gene_id = ?1 AND status = 'active'",
                    params![id, now],
                );
            }
            if let Ok(Some((inj, pos, neg))) = conn
                .query_row(
                    "SELECT inject_count, positive_hits, negative_hits
                     FROM gene_fitness WHERE gene_id = ?1 AND status = 'active'",
                    params![id],
                    |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)),
                )
                .optional()
            {
                let should_demote = (inj >= 10 && neg > pos) || (neg >= 3 && pos == 0);
                if should_demote {
                    let _ = conn.execute(
                        "UPDATE gene_fitness SET status = 'demoted', updated_at = ?2 WHERE gene_id = ?1",
                        params![id, now],
                    );
                    demoted.push(id.clone());
                }
            }
        }
        Ok(demoted)
    }

    pub fn rollback_gene(
        &self,
        gene_id: &str,
        runtime: &Runtime,
        experiences: &ExperienceService,
    ) -> Result<GeneRecord, String> {
        let gene = self
            .get_gene(gene_id)?
            .ok_or_else(|| format!("gene not found: {gene_id}"))?;
        let snap = &gene.rollback_snapshot;
        match gene.kind.as_str() {
            "memory_rule" => {
                let mem_id = snap
                    .get("memory_id")
                    .and_then(Value::as_str)
                    .unwrap_or(&gene.target_ref);
                if !mem_id.trim().is_empty() {
                    let _ = runtime.memory().set_record_status(mem_id, "archived");
                }
            }
            "sop_card" => {
                let exp_id = snap
                    .get("experience_id")
                    .and_then(Value::as_str)
                    .unwrap_or(&gene.target_ref);
                if !exp_id.trim().is_empty() {
                    let _ = experiences.delete(exp_id);
                }
            }
            "guide_clause" => {
                let target_agent = snap
                    .get("agent_id")
                    .and_then(Value::as_str)
                    .or_else(|| gene.target_scope.strip_prefix("agent:"))
                    .unwrap_or(&gene.target_ref);
                if !target_agent.trim().is_empty() {
                    // Prefer surgical clause removal so concurrent human or subsequent gene edits
                    // to GUIDE.md are never clobbered by a full-file snapshot restore.
                    let guide_op = snap.get("guide_op").and_then(Value::as_str).unwrap_or("add");
                    let added_clause = snap
                        .get("added_clause")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            matches!(guide_op, "add" | "replace")
                                .then_some(gene.content_markdown.trim())
                                .filter(|s| !s.is_empty())
                        });
                    if guide_op == "add" {
                        if let Some(clause) = added_clause {
                            let _ = astmora_core::runtime::apply_guide_evolution_op(
                                runtime.workspace_root(),
                                target_agent,
                                astmora_core::runtime::GuideClauseOp::Remove {
                                    match_pattern: clause.to_owned(),
                                },
                            )?;
                        }
                    } else if guide_op == "replace" {
                        let guide_path = astmora_core::runtime::agent_guide_path(
                            runtime.workspace_root(),
                            target_agent,
                        );
                        let current_file = std::fs::read_to_string(&guide_path).ok();
                        let expected_new = snap.get("new_content").and_then(Value::as_str);
                        let untouched_since = match (&current_file, expected_new) {
                            (Some(cur), Some(exp)) => cur == exp,
                            _ => false,
                        };
                        if untouched_since {
                            if let Some(prev) = snap.get("previous_content").and_then(Value::as_str)
                            {
                                astmora_core::runtime::restore_guide_snapshot(
                                    runtime.workspace_root(),
                                    target_agent,
                                    prev,
                                )?;
                            }
                        } else if let Some(clause) = added_clause {
                            let _ = astmora_core::runtime::apply_guide_evolution_op(
                                runtime.workspace_root(),
                                target_agent,
                                astmora_core::runtime::GuideClauseOp::Remove {
                                    match_pattern: clause.to_owned(),
                                },
                            )?;
                        } else if let Some(prev) =
                            snap.get("previous_content").and_then(Value::as_str)
                        {
                            astmora_core::runtime::restore_guide_snapshot(
                                runtime.workspace_root(),
                                target_agent,
                                prev,
                            )?;
                        }
                    } else if let Some(prev) = snap.get("previous_content").and_then(Value::as_str) {
                        astmora_core::runtime::restore_guide_snapshot(
                            runtime.workspace_root(),
                            target_agent,
                            prev,
                        )?;
                    }
                }
            }
            _ => {}
        }
        // Also remove mirrored GUIDE.md clause if a memory_rule / sop_card evolution appended one.
        if let Some(g_agent) = snap
            .get("guide_agent_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(added_clause) = snap
                .get("guide_added_clause")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let _ = astmora_core::runtime::apply_guide_evolution_op(
                    runtime.workspace_root(),
                    g_agent,
                    astmora_core::runtime::GuideClauseOp::Remove {
                        match_pattern: added_clause.to_owned(),
                    },
                );
            } else if let Some(g_prev) = snap.get("guide_previous_content").and_then(Value::as_str)
            {
                let _ = astmora_core::runtime::restore_guide_snapshot(
                    runtime.workspace_root(),
                    g_agent,
                    g_prev,
                );
            }
        }
        let now = Utc::now().to_rfc3339();
        {
            let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
            conn.execute(
                "UPDATE gene_fitness SET status = 'rolled_back', updated_at = ?2 WHERE gene_id = ?1",
                params![gene_id, now],
            )
            .map_err(|e| format!("rollback gene_fitness: {e}"))?;
        }
        self.get_gene(gene_id)?
            .ok_or_else(|| "rolled-back gene disappeared".to_owned())
    }

    /// Captures a 0-Token pre-evolution chat baseline for `agent_id` from recent non-system
    /// `trace_spans` (`kind = 'turn'`). Stored inside `rollback_snapshot` for post-activation
    /// fitness evaluation and automatic regression rollback.
    pub fn capture_agent_chat_baseline(&self, agent_id: &str) -> Value {
        let Ok(conn) = self.db.lock() else {
            return json!({});
        };
        let max_span_id: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(id), 0) FROM trace_spans",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let baseline_sql = format!(
            "SELECT metrics_json
             FROM trace_spans
             WHERE agent_id = ?1 AND kind = 'turn'
               AND {SQL_EXCLUDE_HUB_INTROSPECTION_SESSIONS}
             ORDER BY id DESC LIMIT 10"
        );
        let mut stmt = match conn.prepare(&baseline_sql) {
            Ok(s) => s,
            Err(_) => {
                return json!({
                    "baseline_span_id": max_span_id,
                    "last_settled_span_id": max_span_id,
                    "baseline_turns": 0,
                    "baseline_error_rate": 0.0,
                    "baseline_avg_rounds": 0.0,
                })
            }
        };
        let rows: Vec<String> = stmt
            .query_map(params![agent_id], |r| r.get::<_, String>(0))
            .ok()
            .into_iter()
            .flatten()
            .filter_map(|r| r.ok())
            .collect();
        let mut turns = 0i64;
        let mut total_tool_calls = 0i64;
        let mut total_tool_errors = 0i64;
        let mut total_rounds = 0i64;
        for raw in rows {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                turns += 1;
                total_tool_calls += v.get("tool_calls").and_then(Value::as_i64).unwrap_or(0);
                total_tool_errors += v.get("tool_errors").and_then(Value::as_i64).unwrap_or(0);
                total_rounds += v.get("rounds").and_then(Value::as_i64).unwrap_or(1);
            }
        }
        let err_rate = if total_tool_calls > 0 {
            total_tool_errors as f64 / total_tool_calls as f64
        } else {
            0.0
        };
        let avg_rounds = if turns > 0 {
            total_rounds as f64 / turns as f64
        } else {
            0.0
        };
        json!({
            "baseline_span_id": max_span_id,
            "last_settled_span_id": max_span_id,
            "baseline_turns": turns,
            "baseline_error_rate": err_rate,
            "baseline_avg_rounds": avg_rounds,
        })
    }

    /// 0-Token post-evolution chat fitness settlement for active `guide_clause` genes.
    ///
    /// Every 5 non-system chat turns after a `guide_clause` takes effect, compares post-evolution
    /// tool error rate & round count against the recorded baseline. If the clause improves or
    /// sustains 0 errors, increments `positive_hits`; if it regresses repeatedly, automatically
    /// rolls back `GUIDE.md` to its pre-evolution snapshot and marks the gene `rolled_back`.
    pub fn settle_guide_gene_fitness(
        &self,
        runtime: &Runtime,
        experiences: &ExperienceService,
    ) -> Result<Vec<String>, String> {
        let active_guides: Vec<GeneRecord> = self
            .list_genes(Some("active"), 60)?
            .into_iter()
            .filter(|g| g.kind == "guide_clause")
            .collect();
        let mut auto_rolled_back = Vec::new();
        for g in active_guides {
            let Some(agent_id) = g
                .rollback_snapshot
                .get("agent_id")
                .and_then(Value::as_str)
                .or_else(|| g.target_scope.strip_prefix("agent:"))
            else {
                continue;
            };
            let last_settled = g
                .rollback_snapshot
                .get("last_settled_span_id")
                .or_else(|| g.rollback_snapshot.get("baseline_span_id"))
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let baseline_err_rate = g
                .rollback_snapshot
                .get("baseline_error_rate")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let baseline_avg_rounds = g
                .rollback_snapshot
                .get("baseline_avg_rounds")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);

            let (window_rows, max_seen_id) = {
                let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
                let settle_sql = format!(
                    "SELECT id, metrics_json
                     FROM trace_spans
                     WHERE agent_id = ?1 AND kind = 'turn' AND id > ?2
                       AND {SQL_EXCLUDE_HUB_INTROSPECTION_SESSIONS}
                     ORDER BY id ASC LIMIT 20"
                );
                let mut stmt = match conn.prepare(&settle_sql) {
                    Ok(s) => s,
                    Err(_) => continue,
                };
                let collected: Vec<(i64, String)> = stmt
                    .query_map(params![agent_id, last_settled], |r| {
                        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
                    })
                    .ok()
                    .into_iter()
                    .flatten()
                    .filter_map(|r| r.ok())
                    .collect();
                let max_id = collected.last().map(|x| x.0).unwrap_or(last_settled);
                (collected, max_id)
            };

            if window_rows.len() < 5 {
                continue;
            }

            let mut total_calls = 0i64;
            let mut total_errors = 0i64;
            let mut total_rounds = 0i64;
            for (_, raw) in &window_rows {
                if let Ok(v) = serde_json::from_str::<Value>(raw) {
                    total_calls += v.get("tool_calls").and_then(Value::as_i64).unwrap_or(0);
                    total_errors += v.get("tool_errors").and_then(Value::as_i64).unwrap_or(0);
                    total_rounds += v.get("rounds").and_then(Value::as_i64).unwrap_or(1);
                }
            }
            let post_err_rate = if total_calls > 0 {
                total_errors as f64 / total_calls as f64
            } else {
                0.0
            };
            let post_avg_rounds = total_rounds as f64 / window_rows.len() as f64;
            let regressed = post_err_rate > baseline_err_rate + 0.10
                || (baseline_avg_rounds > 0.0
                    && post_avg_rounds > baseline_avg_rounds * 1.4
                    && total_errors > 0);
            let improved = !regressed;

            // Advance `last_settled_span_id` inside rollback_snapshot_json and update hits
            let mut updated_snap = g.rollback_snapshot.clone();
            if let Some(obj) = updated_snap.as_object_mut() {
                obj.insert("last_settled_span_id".to_owned(), json!(max_seen_id));
                obj.insert("last_post_error_rate".to_owned(), json!(post_err_rate));
                obj.insert("last_post_avg_rounds".to_owned(), json!(post_avg_rounds));
            }
            let snap_json =
                serde_json::to_string(&updated_snap).unwrap_or_else(|_| "{}".to_owned());
            let now = Utc::now().to_rfc3339();
            let should_rollback = {
                let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
                let _ = conn.execute(
                    "UPDATE gene_fitness
                     SET inject_count = inject_count + ?2,
                         positive_hits = positive_hits + ?3,
                         negative_hits = negative_hits + ?4,
                         rollback_snapshot_json = ?5,
                         updated_at = ?6
                     WHERE gene_id = ?1 AND status = 'active'",
                    params![
                        g.gene_id,
                        window_rows.len() as i64,
                        if improved { 1i64 } else { 0i64 },
                        if regressed { 1i64 } else { 0i64 },
                        snap_json,
                        now,
                    ],
                );
                let (pos, neg): (i64, i64) = conn
                    .query_row(
                        "SELECT positive_hits, negative_hits FROM gene_fitness WHERE gene_id = ?1",
                        params![g.gene_id],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .unwrap_or((0, 0));
                (neg >= 2 && pos == 0) || (neg >= 3 && neg > pos)
            };

            if should_rollback {
                tracing::warn!(
                    gene_id = %g.gene_id,
                    agent_id = %agent_id,
                    post_err_rate,
                    baseline_err_rate,
                    "guide_clause gene regressed in chat fitness settlement; auto-rolling back GUIDE.md"
                );
                if self.rollback_gene(&g.gene_id, runtime, experiences).is_ok() {
                    auto_rolled_back.push(g.gene_id.clone());
                }
            }
        }
        // Also sync real 1v1 chat recall/utility stats for `memory_rule` and `sop_card` genes
        // so everyday chat usage feeds back into `gene_fitness` (preventing false-positive stale culling).
        let _ = self.sync_chat_memory_and_experience_hits(runtime, experiences);
        Ok(auto_rolled_back)
    }

    /// 0-Token chat-level feedback bridge for `memory_rule` and `sop_card` genes:
    /// reads real `memory_records` (`hit_count`/`useful_count`/`negative_count`) and
    /// `experience_cards` (`hits`) counters and reflects deltas into `gene_fitness`.
    pub fn sync_chat_memory_and_experience_hits(
        &self,
        _runtime: &Runtime,
        experiences: &ExperienceService,
    ) -> Result<usize, String> {
        let active_genes = self.list_genes(Some("active"), 80)?;
        let mut synced = 0usize;
        let now = Utc::now().to_rfc3339();

        for g in active_genes {
            if g.target_ref.trim().is_empty() {
                continue;
            }
            match g.kind.as_str() {
                "memory_rule" => {
                    let mem_counts: Option<(i64, i64, i64)> = {
                        let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
                        conn.query_row(
                            "SELECT hit_count, useful_count, negative_count
                             FROM memory_records WHERE id = ?1",
                            params![g.target_ref],
                            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                        )
                        .ok()
                    };
                    let Some((hits, useful, neg)) = mem_counts else {
                        continue;
                    };
                    let prev_hits = g
                        .rollback_snapshot
                        .get("last_synced_mem_hits")
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    let prev_useful = g
                        .rollback_snapshot
                        .get("last_synced_mem_useful")
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    let prev_neg = g
                        .rollback_snapshot
                        .get("last_synced_mem_neg")
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    let d_hits = (hits - prev_hits).max(0);
                    let d_useful = (useful - prev_useful).max(0);
                    let d_neg = (neg - prev_neg).max(0);
                    if d_hits == 0 && d_useful == 0 && d_neg == 0 {
                        continue;
                    }
                    let mut snap = g.rollback_snapshot.clone();
                    if let Some(obj) = snap.as_object_mut() {
                        obj.insert("last_synced_mem_hits".to_owned(), json!(hits));
                        obj.insert("last_synced_mem_useful".to_owned(), json!(useful));
                        obj.insert("last_synced_mem_neg".to_owned(), json!(neg));
                    }
                    let snap_json = serde_json::to_string(&snap).unwrap_or_else(|_| "{}".to_owned());
                    let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
                    let _ = conn.execute(
                        "UPDATE gene_fitness
                         SET inject_count = inject_count + ?2,
                             positive_hits = positive_hits + ?3,
                             negative_hits = negative_hits + ?4,
                             rollback_snapshot_json = ?5,
                             updated_at = ?6
                         WHERE gene_id = ?1 AND status = 'active'",
                        params![g.gene_id, d_hits, d_useful, d_neg, snap_json, now],
                    );
                    if let Ok((inj, pos, total_neg)) = conn.query_row(
                        "SELECT inject_count, positive_hits, negative_hits FROM gene_fitness WHERE gene_id = ?1",
                        params![g.gene_id],
                        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)),
                    ) {
                        if (inj >= 10 && total_neg > pos) || (total_neg >= 3 && pos == 0) {
                            let _ = conn.execute(
                                "UPDATE gene_fitness SET status = 'demoted', updated_at = ?2 WHERE gene_id = ?1",
                                params![g.gene_id, now],
                            );
                        }
                    }
                    synced += 1;
                }
                "sop_card" => {
                    let Ok(Some(card)) = experiences.get(&g.target_ref) else {
                        continue;
                    };
                    let hits = card.hits as i64;
                    let prev_hits = g
                        .rollback_snapshot
                        .get("last_synced_exp_hits")
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    let d_hits = (hits - prev_hits).max(0);
                    if d_hits == 0 {
                        continue;
                    }
                    let mut snap = g.rollback_snapshot.clone();
                    if let Some(obj) = snap.as_object_mut() {
                        obj.insert("last_synced_exp_hits".to_owned(), json!(hits));
                    }
                    let snap_json = serde_json::to_string(&snap).unwrap_or_else(|_| "{}".to_owned());
                    let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
                    let _ = conn.execute(
                        "UPDATE gene_fitness
                         SET inject_count = inject_count + ?2,
                             positive_hits = positive_hits + ?2,
                             rollback_snapshot_json = ?3,
                             updated_at = ?4
                         WHERE gene_id = ?1 AND status = 'active'",
                        params![g.gene_id, d_hits, snap_json, now],
                    );
                    synced += 1;
                }
                _ => {}
            }
        }
        Ok(synced)
    }

    pub fn compute_and_store_daily_fitness(&self) -> Result<FitnessDailySnapshot, String> {
        let now = Utc::now();
        let day = now.format("%Y-%m-%d").to_string();
        let day_prefix = format!("{day}%");
        let now_str = now.to_rfc3339();

        let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
        let jobs_total: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM jobs WHERE created_at LIKE ?1 OR updated_at LIKE ?1",
                params![day_prefix],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let jobs_done: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM jobs WHERE status = 'done' AND finished_at LIKE ?1",
                params![day_prefix],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let jobs_first_pass: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM jobs WHERE status = 'done' AND attempt_count = 1 AND finished_at LIKE ?1",
                params![day_prefix],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let jobs_self_healed: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM jobs WHERE status = 'done' AND attempt_count >= 2 AND finished_at LIKE ?1",
                params![day_prefix],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let jobs_failed: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM jobs WHERE status = 'failed' AND updated_at LIKE ?1",
                params![day_prefix],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let jobs_suspended: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM jobs WHERE status = 'suspended' AND updated_at LIKE ?1",
                params![day_prefix],
                |r| r.get(0),
            )
            .unwrap_or(0);

        let terminal = jobs_done + jobs_failed + jobs_suspended;
        let first_pass_rate = if terminal > 0 {
            jobs_first_pass as f64 / terminal as f64
        } else {
            0.0
        };
        let retried_or_broken = jobs_self_healed + jobs_failed + jobs_suspended;
        let self_heal_rate = if retried_or_broken > 0 {
            jobs_self_healed as f64 / retried_or_broken as f64
        } else if jobs_done > 0 {
            1.0
        } else {
            0.0
        };

        let friction_events: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM session_friction_events WHERE created_at LIKE ?1",
                params![day_prefix],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let tool_calls: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM trace_spans WHERE kind = 'tool_exec' AND created_at LIKE ?1",
                params![day_prefix],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let friction_rate = if tool_calls > 0 {
            friction_events as f64 / tool_calls as f64
        } else {
            0.0
        };

        let genes_promoted: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM gene_fitness WHERE created_at LIKE ?1",
                params![day_prefix],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let genes_active: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM gene_fitness WHERE status = 'active'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let genes_demoted: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM gene_fitness WHERE status = 'demoted'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);

        let (total_pos, total_hits): (i64, i64) = conn
            .query_row(
                "SELECT COALESCE(SUM(positive_hits), 0), COALESCE(SUM(positive_hits + negative_hits), 0)
                 FROM gene_fitness WHERE status IN ('active', 'demoted')",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap_or((0, 0));
        let learning_roi = if total_hits > 0 {
            total_pos as f64 / total_hits as f64
        } else {
            0.0
        };

        conn.execute(
            "INSERT INTO fitness_daily_snapshots (
                day, jobs_total, jobs_done, jobs_first_pass, jobs_self_healed, jobs_failed,
                jobs_suspended, first_pass_rate, self_heal_rate, friction_events, tool_calls,
                friction_rate, genes_promoted, genes_active, genes_demoted, learning_roi, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
             ON CONFLICT(day) DO UPDATE SET
                jobs_total = excluded.jobs_total,
                jobs_done = excluded.jobs_done,
                jobs_first_pass = excluded.jobs_first_pass,
                jobs_self_healed = excluded.jobs_self_healed,
                jobs_failed = excluded.jobs_failed,
                jobs_suspended = excluded.jobs_suspended,
                first_pass_rate = excluded.first_pass_rate,
                self_heal_rate = excluded.self_heal_rate,
                friction_events = excluded.friction_events,
                tool_calls = excluded.tool_calls,
                friction_rate = excluded.friction_rate,
                genes_promoted = excluded.genes_promoted,
                genes_active = excluded.genes_active,
                genes_demoted = excluded.genes_demoted,
                learning_roi = excluded.learning_roi,
                updated_at = excluded.updated_at",
            params![
                day,
                jobs_total,
                jobs_done,
                jobs_first_pass,
                jobs_self_healed,
                jobs_failed,
                jobs_suspended,
                first_pass_rate,
                self_heal_rate,
                friction_events,
                tool_calls,
                friction_rate,
                genes_promoted,
                genes_active,
                genes_demoted,
                learning_roi,
                now_str,
            ],
        )
        .map_err(|e| format!("upsert fitness_daily_snapshots: {e}"))?;

        Ok(FitnessDailySnapshot {
            day,
            jobs_total,
            jobs_done,
            jobs_first_pass,
            jobs_self_healed,
            jobs_failed,
            jobs_suspended,
            first_pass_rate,
            self_heal_rate,
            friction_events,
            tool_calls,
            friction_rate,
            genes_promoted,
            genes_active,
            genes_demoted,
            learning_roi,
            updated_at: now_str,
        })
    }

    pub fn list_fitness_history(&self, days: usize) -> Result<Vec<FitnessDailySnapshot>, String> {
        let cap = days.clamp(1, 90) as i64;
        let conn = self.db.lock().map_err(|_| "autonomy sqlite mutex poisoned")?;
        let mut stmt = conn
            .prepare(
                "SELECT day, jobs_total, jobs_done, jobs_first_pass, jobs_self_healed, jobs_failed,
                        jobs_suspended, first_pass_rate, self_heal_rate, friction_events, tool_calls,
                        friction_rate, genes_promoted, genes_active, genes_demoted, learning_roi, updated_at
                 FROM fitness_daily_snapshots
                 ORDER BY day DESC LIMIT ?1",
            )
            .map_err(|e| format!("prepare list_fitness_history: {e}"))?;
        let rows = stmt
            .query_map(params![cap], |r| {
                Ok(FitnessDailySnapshot {
                    day: r.get(0)?,
                    jobs_total: r.get(1)?,
                    jobs_done: r.get(2)?,
                    jobs_first_pass: r.get(3)?,
                    jobs_self_healed: r.get(4)?,
                    jobs_failed: r.get(5)?,
                    jobs_suspended: r.get(6)?,
                    first_pass_rate: r.get(7)?,
                    self_heal_rate: r.get(8)?,
                    friction_events: r.get(9)?,
                    tool_calls: r.get(10)?,
                    friction_rate: r.get(11)?,
                    genes_promoted: r.get(12)?,
                    genes_active: r.get(13)?,
                    genes_demoted: r.get(14)?,
                    learning_roi: r.get(15)?,
                    updated_at: r.get(16)?,
                })
            })
            .map_err(|e| format!("query list_fitness_history: {e}"))?
            .filter_map(|r| r.ok())
            .collect();
        Ok(rows)
    }
}

fn row_to_gene(row: &rusqlite::Row<'_>) -> rusqlite::Result<GeneRecord> {
    let tags_raw: String = row.get(7)?;
    let src_raw: String = row.get(12)?;
    let snap_raw: String = row.get(13)?;
    Ok(GeneRecord {
        gene_id: row.get(0)?,
        kind: row.get(1)?,
        target_scope: row.get(2)?,
        target_ref: row.get(3)?,
        title: row.get(4)?,
        summary: row.get(5)?,
        content_markdown: row.get(6)?,
        tags: serde_json::from_str(&tags_raw).unwrap_or_default(),
        status: row.get(8)?,
        inject_count: row.get(9)?,
        positive_hits: row.get(10)?,
        negative_hits: row.get(11)?,
        source_job_ids: serde_json::from_str(&src_raw).unwrap_or_default(),
        rollback_snapshot: serde_json::from_str(&snap_raw).unwrap_or_else(|_| json!({})),
        created_at: row.get(14)?,
        updated_at: row.get(15)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gene_selection_injection_and_auto_demotion() {
        let dir = tempfile::tempdir().unwrap();
        let conn = rusqlite::Connection::open(&dir.path().join("t.db")).unwrap();
        let db = std::sync::Arc::new(std::sync::Mutex::new(conn));
        let store = GeneStore::open(db).unwrap();

        let g = store
            .create_gene(CreateGeneReq {
                kind: "memory_rule".into(),
                target_scope: "global".into(),
                target_ref: "mem-1".into(),
                title: "Strict JSON output rule".into(),
                summary: "Always output canonical JSON".into(),
                content_markdown: "Always sort keys and print valid JSON".into(),
                tags: vec!["json".into(), "cli".into()],
                source_job_ids: vec!["job-1".into()],
                rollback_snapshot: json!({"memory_id": "mem-1"}),
            })
            .unwrap();

        let picked = store
            .select_active_genes_for_job("proj-astmora", "/tmp/my-cli", "build a json cli", 5)
            .unwrap();
        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].gene_id, g.gene_id);

        // CLI-tagged global gene must NOT pollute a pure non-CLI Python library job
        let skipped = store
            .select_active_genes_for_job(
                "proj-astmora",
                "projects/_exp-rate-limiter",
                "implement class RateLimiter in limiter.py",
                5,
            )
            .unwrap();
        assert!(skipped.is_empty());

        store.record_gene_injection(&[g.gene_id.clone()]).unwrap();
        let demoted1 = store.record_gene_outcome(&[g.gene_id.clone()], false).unwrap();
        assert!(demoted1.is_empty());
        let _ = store.record_gene_outcome(&[g.gene_id.clone()], false).unwrap();
        let demoted3 = store.record_gene_outcome(&[g.gene_id.clone()], false).unwrap();
        assert_eq!(demoted3, vec![g.gene_id.clone()]);

        let updated = store.get_gene(&g.gene_id).unwrap().unwrap();
        assert_eq!(updated.status, "demoted");
    }

    #[tokio::test]
    async fn surgical_guide_clause_rollback_preserves_subsequent_edits() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().to_path_buf();
        let data_dir = ws.join(".data");
        let paths = astmora_core::domain::DataPaths::from_data_dir(data_dir.clone());
        let shared_db = astmora_core::domain::open_shared_in_memory().unwrap();
        let agents = astmora_core::domain::AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let runtime = astmora_core::runtime::Runtime::from_llm_hub(
            &astmora_core::llm::LlmHub::new(
                std::sync::Arc::new(
                    astmora_core::llm::ApiLlmClient::new(
                        Some(astmora_core::llm::LlmStore::open_in_memory().unwrap()),
                        "mock",
                    )
                    .unwrap(),
                ),
                astmora_core::llm::AcpRuntime::default(),
            ),
            agents,
            astmora_core::domain::SessionStore::new(paths.clone()),
            astmora_core::domain::ArchiveStore::from_shared(shared_db.clone()).unwrap(),
            astmora_core::memory::MemoryStore::from_shared(paths.clone(), shared_db.clone())
                .unwrap(),
            astmora_core::domain::HubTaskStore::from_shared(paths.clone(), shared_db.clone())
                .unwrap(),
            astmora_core::domain::ScheduleStore::from_shared(shared_db.clone()).unwrap(),
            astmora_core::domain::CollabStore::from_shared(shared_db.clone()).unwrap(),
            astmora_core::capability::CapabilityRegistry::new(ws.join("caps")),
            astmora_core::runtime::CompactPolicy::default(),
            &ws,
        );
        let lib = crate::library::LibraryEngine::open_with_llm(
            data_dir,
            ws.clone(),
            runtime.memory().clone(),
            runtime.memory_embedder(),
            false,
            None,
        )
        .unwrap();
        let store = GeneStore::open(shared_db).unwrap();

        astmora_core::runtime::write_agent_guide(
            &ws,
            "eng-a",
            "# Role\n\n## 0. Redline\nKEEP_REDLINE\n",
        )
        .unwrap();
        let clause_1 = "**Rule A**：Check exit code first".to_owned();
        let out_1 = astmora_core::runtime::apply_guide_evolution_op(
            &ws,
            "eng-a",
            astmora_core::runtime::GuideClauseOp::Add {
                clause: clause_1.clone(),
            },
        )
        .unwrap();
        let gene_1 = store
            .create_gene(CreateGeneReq {
                kind: "guide_clause".into(),
                target_scope: "agent:eng-a".into(),
                target_ref: out_1.path.to_string_lossy().into_owned(),
                title: "Rule A".into(),
                summary: "Check exit code first".into(),
                content_markdown: clause_1.clone(),
                tags: vec![],
                source_job_ids: vec![],
                rollback_snapshot: json!({
                    "kind": "guide_clause",
                    "agent_id": "eng-a",
                    "guide_op": "add",
                    "added_clause": clause_1,
                    "previous_content": out_1.previous_content,
                }),
            })
            .unwrap();

        // A later human/gene edit appends Rule B before Rule A gets rolled back.
        let clause_2 = "**Rule B**：Never drop user edits".to_owned();
        astmora_core::runtime::apply_guide_evolution_op(
            &ws,
            "eng-a",
            astmora_core::runtime::GuideClauseOp::Add {
                clause: clause_2.clone(),
            },
        )
        .unwrap();

        store
            .rollback_gene(&gene_1.gene_id, &runtime, &lib.state().experiences)
            .unwrap();

        let final_guide =
            std::fs::read_to_string(astmora_core::runtime::agent_guide_path(&ws, "eng-a"))
                .unwrap();
        assert!(!final_guide.contains("Rule A"), "rolled back clause must be removed");
        assert!(
            final_guide.contains("Rule B"),
            "subsequent edits must NOT be clobbered by rollback: {final_guide}"
        );
        assert!(final_guide.contains("KEEP_REDLINE"));

        // Verify `replace` rollback also preserves subsequent edits when file diverged from `new_content`.
        let replaced = astmora_core::runtime::apply_guide_evolution_op(
            &ws,
            "eng-a",
            astmora_core::runtime::GuideClauseOp::Replace {
                match_pattern: "Rule B".to_owned(),
                new_clause: "**Rule B v2**：Replaced clause".to_owned(),
            },
        )
        .unwrap();
        let gene_2 = store
            .create_gene(CreateGeneReq {
                kind: "guide_clause".into(),
                target_scope: "agent:eng-a".into(),
                target_ref: replaced.path.to_string_lossy().into_owned(),
                title: "Rule B v2".into(),
                summary: "Replaced clause".into(),
                content_markdown: "**Rule B v2**：Replaced clause".into(),
                tags: vec![],
                source_job_ids: vec![],
                rollback_snapshot: json!({
                    "kind": "guide_clause",
                    "agent_id": "eng-a",
                    "guide_op": "replace",
                    "added_clause": "**Rule B v2**：Replaced clause",
                    "previous_content": replaced.previous_content,
                    "new_content": replaced.new_content,
                }),
            })
            .unwrap();
        astmora_core::runtime::apply_guide_evolution_op(
            &ws,
            "eng-a",
            astmora_core::runtime::GuideClauseOp::Add {
                clause: "**Rule C**：Added after replace".to_owned(),
            },
        )
        .unwrap();
        store
            .rollback_gene(&gene_2.gene_id, &runtime, &lib.state().experiences)
            .unwrap();
        let after_replace_rb =
            std::fs::read_to_string(astmora_core::runtime::agent_guide_path(&ws, "eng-a"))
                .unwrap();
        assert!(!after_replace_rb.contains("Rule B v2"));
        assert!(
            after_replace_rb.contains("Rule C"),
            "replace rollback must not clobber subsequent edits: {after_replace_rb}"
        );
    }

    #[tokio::test]
    async fn sync_chat_memory_and_experience_hits_updates_gene_fitness_and_demotes_regressed() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().to_path_buf();
        let data_dir = ws.join(".data");
        let paths = astmora_core::domain::DataPaths::from_data_dir(data_dir.clone());
        let shared_db = astmora_core::domain::open_shared_in_memory().unwrap();
        let agents = astmora_core::domain::AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let runtime = astmora_core::runtime::Runtime::from_llm_hub(
            &astmora_core::llm::LlmHub::new(
                std::sync::Arc::new(
                    astmora_core::llm::ApiLlmClient::new(
                        Some(astmora_core::llm::LlmStore::open_in_memory().unwrap()),
                        "mock",
                    )
                    .unwrap(),
                ),
                astmora_core::llm::AcpRuntime::default(),
            ),
            agents,
            astmora_core::domain::SessionStore::new(paths.clone()),
            astmora_core::domain::ArchiveStore::from_shared(shared_db.clone()).unwrap(),
            astmora_core::memory::MemoryStore::from_shared(paths.clone(), shared_db.clone())
                .unwrap(),
            astmora_core::domain::HubTaskStore::from_shared(paths.clone(), shared_db.clone())
                .unwrap(),
            astmora_core::domain::ScheduleStore::from_shared(shared_db.clone()).unwrap(),
            astmora_core::domain::CollabStore::from_shared(shared_db.clone()).unwrap(),
            astmora_core::capability::CapabilityRegistry::new(ws.join("caps")),
            astmora_core::runtime::CompactPolicy::default(),
            &ws,
        );
        let lib = crate::library::LibraryEngine::open_with_llm(
            data_dir,
            ws.clone(),
            runtime.memory().clone(),
            runtime.memory_embedder(),
            false,
            None,
        )
        .unwrap();
        let store = GeneStore::open(shared_db.clone()).unwrap();

        // 1. Memory rule gene gets real chat hits & useful feedback -> gene_fitness reflects it.
        let (mem_good, _, _) = runtime
            .memory()
            .write_memory_with_options(
                &astmora_core::memory::MemoryScope::User,
                astmora_core::memory::MemoryKind::Rule,
                "Use UTC+8 for all daily reports",
                astmora_core::memory::MemoryTier::Hot,
                astmora_core::memory::MemoryWriteOptions::default(),
            )
            .unwrap();
        let gene_good = store
            .create_gene(CreateGeneReq {
                kind: "memory_rule".into(),
                target_scope: "global".into(),
                target_ref: mem_good.id.clone(),
                title: "UTC+8 reporting".into(),
                summary: "Use UTC+8".into(),
                content_markdown: "Use UTC+8".into(),
                tags: vec![],
                source_job_ids: vec![],
                rollback_snapshot: json!({ "memory_id": mem_good.id }),
            })
            .unwrap();

        // 2. Bad memory rule gene gets 3 negative chat hits -> auto-demoted.
        let (mem_bad, _, _) = runtime
            .memory()
            .write_memory_with_options(
                &astmora_core::memory::MemoryScope::User,
                astmora_core::memory::MemoryKind::Rule,
                "Bad noisy rule",
                astmora_core::memory::MemoryTier::Hot,
                astmora_core::memory::MemoryWriteOptions::default(),
            )
            .unwrap();
        let gene_bad = store
            .create_gene(CreateGeneReq {
                kind: "memory_rule".into(),
                target_scope: "global".into(),
                target_ref: mem_bad.id.clone(),
                title: "Noisy rule".into(),
                summary: "bad".into(),
                content_markdown: "bad".into(),
                tags: vec![],
                source_job_ids: vec![],
                rollback_snapshot: json!({ "memory_id": mem_bad.id }),
            })
            .unwrap();

        {
            let conn = shared_db.lock().unwrap();
            conn.execute(
                "UPDATE memory_records SET hit_count = 4, useful_count = 3, negative_count = 0 WHERE id = ?1",
                params![mem_good.id],
            )
            .unwrap();
            conn.execute(
                "UPDATE memory_records SET hit_count = 3, useful_count = 0, negative_count = 3 WHERE id = ?1",
                params![mem_bad.id],
            )
            .unwrap();
        }

        let synced = store
            .sync_chat_memory_and_experience_hits(&runtime, &lib.state().experiences)
            .unwrap();
        assert_eq!(synced, 2);

        let good_after = store.get_gene(&gene_good.gene_id).unwrap().unwrap();
        assert_eq!(good_after.inject_count, 4);
        assert_eq!(good_after.positive_hits, 3);
        assert_eq!(good_after.status, "active");

        let bad_after = store.get_gene(&gene_bad.gene_id).unwrap().unwrap();
        assert_eq!(bad_after.negative_hits, 3);
        assert_eq!(bad_after.status, "demoted");

        // Second sync with unchanged counters must be idempotent (delta = 0).
        let synced_again = store
            .sync_chat_memory_and_experience_hits(&runtime, &lib.state().experiences)
            .unwrap();
        assert_eq!(synced_again, 0);
    }
}
