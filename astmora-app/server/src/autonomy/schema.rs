//! Core SQLite schema and cryptographic signing helpers for Astmora Autonomy v3.

use sha2::{Digest, Sha256};

pub const AUTONOMY_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS jobs (
    id                      TEXT PRIMARY KEY,
    agent_id                TEXT NOT NULL,
    lane                    TEXT NOT NULL DEFAULT 'immediate', -- immediate | scheduled | long_term
    kind                    TEXT NOT NULL DEFAULT 'agent_turn', -- agent_turn | system_compact | plugin_staging | peer_verify
    parent_job_id           TEXT,
    title                   TEXT NOT NULL,
    prompt                  TEXT NOT NULL,
    priority                INTEGER NOT NULL DEFAULT 50,
    concurrency_key         TEXT NOT NULL DEFAULT '',
    dedup_key               TEXT NOT NULL DEFAULT '',
    work_dir                TEXT NOT NULL DEFAULT '',
    run_at                  TEXT,
    cron_expr               TEXT,
    verify_spec_json        TEXT NOT NULL DEFAULT '{}',
    source                  TEXT NOT NULL DEFAULT 'user',
    external_ref            TEXT NOT NULL DEFAULT '',
    callback_url            TEXT NOT NULL DEFAULT '',
    callback_secret         TEXT NOT NULL DEFAULT '',
    status                  TEXT NOT NULL DEFAULT 'queued', -- queued | running | verifying | done | failed | suspended | blocked | cancelled
    session_id              TEXT,
    model_override          TEXT,
    attempt_count           INTEGER NOT NULL DEFAULT 0,
    max_retries             INTEGER NOT NULL DEFAULT 3,
    golden_sample           INTEGER NOT NULL DEFAULT 0,
    golden_harvested        INTEGER NOT NULL DEFAULT 0,
    failure_class           TEXT NOT NULL DEFAULT '',
    error_sig               TEXT NOT NULL DEFAULT '',
    last_error              TEXT NOT NULL DEFAULT '',
    result_summary          TEXT NOT NULL DEFAULT '',
    verify_output           TEXT NOT NULL DEFAULT '',
    injected_gene_ids_json  TEXT NOT NULL DEFAULT '[]',
    ops_hint                TEXT NOT NULL DEFAULT '',
    created_at              TEXT NOT NULL,
    started_at              TEXT,
    finished_at             TEXT,
    updated_at              TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_jobs_lane_status_prio
    ON jobs (lane, status, priority DESC, created_at ASC);

CREATE INDEX IF NOT EXISTS idx_jobs_agent_status
    ON jobs (agent_id, status, lane);

CREATE INDEX IF NOT EXISTS idx_jobs_scheduled_due
    ON jobs (lane, status, run_at);

CREATE INDEX IF NOT EXISTS idx_jobs_dedup
    ON jobs (dedup_key, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_jobs_golden
    ON jobs (golden_sample, golden_harvested, finished_at DESC);

CREATE TABLE IF NOT EXISTS gene_fitness (
    gene_id                 TEXT PRIMARY KEY,
    kind                    TEXT NOT NULL,          -- memory_rule | sop_card | plugin_evolve
    target_scope            TEXT NOT NULL,          -- global | agent:<id> | domain:<slug>
    target_ref              TEXT NOT NULL DEFAULT '', -- memory record id / sop card id / plugin id
    title                   TEXT NOT NULL,
    summary                 TEXT NOT NULL DEFAULT '',
    content_markdown        TEXT NOT NULL DEFAULT '',
    tags_json               TEXT NOT NULL DEFAULT '[]',
    status                  TEXT NOT NULL DEFAULT 'active', -- active | demoted | archived | rolled_back
    inject_count            INTEGER NOT NULL DEFAULT 0,
    positive_hits           INTEGER NOT NULL DEFAULT 0,
    negative_hits           INTEGER NOT NULL DEFAULT 0,
    source_job_ids_json     TEXT NOT NULL DEFAULT '[]',
    rollback_snapshot_json  TEXT NOT NULL DEFAULT '{}',
    created_at              TEXT NOT NULL,
    updated_at              TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_gene_fitness_scope_status
    ON gene_fitness (target_scope, status, updated_at DESC);

CREATE TABLE IF NOT EXISTS evolution_runs (
    id                      TEXT PRIMARY KEY,
    trigger_reason          TEXT NOT NULL,
    digest_json             TEXT NOT NULL DEFAULT '{}',
    proposal_kind           TEXT NOT NULL DEFAULT '',
    proposal_title          TEXT NOT NULL DEFAULT '',
    proposer_brain          TEXT NOT NULL DEFAULT 'brain-ops',
    guardian_brain          TEXT NOT NULL DEFAULT 'brain-ops',
    guardian_verdict        TEXT NOT NULL DEFAULT '', -- approve | reject | noop
    guardian_note           TEXT NOT NULL DEFAULT '',
    gene_id                 TEXT,
    staging_job_id          TEXT,
    status                  TEXT NOT NULL DEFAULT 'running', -- running | noop | approved | rejected | committed | staging_queued | failed
    duration_ms             INTEGER NOT NULL DEFAULT 0,
    created_at              TEXT NOT NULL,
    updated_at              TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_evolution_runs_created
    ON evolution_runs (created_at DESC);

CREATE TABLE IF NOT EXISTS fitness_daily_snapshots (
    day                     TEXT PRIMARY KEY, -- YYYY-MM-DD (UTC)
    jobs_total              INTEGER NOT NULL DEFAULT 0,
    jobs_done               INTEGER NOT NULL DEFAULT 0,
    jobs_first_pass         INTEGER NOT NULL DEFAULT 0,
    jobs_self_healed        INTEGER NOT NULL DEFAULT 0,
    jobs_failed             INTEGER NOT NULL DEFAULT 0,
    jobs_suspended          INTEGER NOT NULL DEFAULT 0,
    first_pass_rate         REAL NOT NULL DEFAULT 0.0,
    self_heal_rate          REAL NOT NULL DEFAULT 0.0,
    friction_events         INTEGER NOT NULL DEFAULT 0,
    tool_calls              INTEGER NOT NULL DEFAULT 0,
    friction_rate           REAL NOT NULL DEFAULT 0.0,
    genes_promoted          INTEGER NOT NULL DEFAULT 0,
    genes_active            INTEGER NOT NULL DEFAULT 0,
    genes_demoted           INTEGER NOT NULL DEFAULT 0,
    learning_roi            REAL NOT NULL DEFAULT 0.0,
    updated_at              TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS autonomy_watermarks (
    key                     TEXT PRIMARY KEY,
    value                   TEXT NOT NULL,
    updated_at              TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS evolution_proposals (
    id                      TEXT PRIMARY KEY,
    category                TEXT NOT NULL DEFAULT 'improvement',
    title                   TEXT NOT NULL,
    summary                 TEXT NOT NULL DEFAULT '',
    evidence_markdown       TEXT NOT NULL DEFAULT '',
    action_plan             TEXT NOT NULL DEFAULT '',
    target_agent_id         TEXT NOT NULL DEFAULT '',
    work_dir                TEXT NOT NULL DEFAULT '',
    expected_benefit        TEXT NOT NULL DEFAULT '',
    risk_level              TEXT NOT NULL DEFAULT 'medium',
    source_brain            TEXT NOT NULL DEFAULT 'intelligence-hub/brain-ops',
    dedup_key               TEXT NOT NULL DEFAULT '',
    status                  TEXT NOT NULL DEFAULT 'pending',
    linked_job_id           TEXT,
    decision_note           TEXT NOT NULL DEFAULT '',
    supersedes_gene_id      TEXT,
    outcome_summary         TEXT NOT NULL DEFAULT '',
    completed_at            TEXT,
    verified_at             TEXT,
    verification_note       TEXT NOT NULL DEFAULT '',
    created_at              TEXT NOT NULL,
    updated_at              TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_evolution_proposals_status
    ON evolution_proposals (status, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_evolution_proposals_dedup
    ON evolution_proposals (dedup_key, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_evolution_proposals_job
    ON evolution_proposals (linked_job_id);
"#;

/// Standard RFC 2104 HMAC-SHA256 returned as lowercase hex string (zero external crate deps).
pub fn hmac_sha256_hex(secret: &[u8], data: &[u8]) -> String {
    const BLOCK_SIZE: usize = 64;
    let mut key_block = [0u8; BLOCK_SIZE];
    if secret.len() > BLOCK_SIZE {
        let hashed = Sha256::digest(secret);
        key_block[..hashed.len()].copy_from_slice(&hashed);
    } else {
        key_block[..secret.len()].copy_from_slice(secret);
    }

    let mut ipad = [0x36u8; BLOCK_SIZE];
    let mut opad = [0x5cu8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        ipad[i] ^= key_block[i];
        opad[i] ^= key_block[i];
    }

    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    let mac = outer.finalize();

    let mut out = String::with_capacity(64);
    for b in mac {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Constant-time hex signature comparison.
pub fn verify_hmac_sha256_hex(secret: &[u8], data: &[u8], provided_hex: &str) -> bool {
    let expected = hmac_sha256_hex(secret, data);
    let cleaned = provided_hex
        .trim()
        .strip_prefix("sha256=")
        .unwrap_or(provided_hex.trim())
        .to_ascii_lowercase();
    if expected.len() != cleaned.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in expected.bytes().zip(cleaned.bytes()) {
        diff |= a ^ b;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_sha256_matches_rfc4231_vector_2() {
        // RFC 4231 Test Case 2: Key = "Jefe", Data = "what do ya want for nothing?"
        let mac = hmac_sha256_hex(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            mac,
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert!(verify_hmac_sha256_hex(
            b"Jefe",
            b"what do ya want for nothing?",
            &format!("sha256={mac}")
        ));
        assert!(!verify_hmac_sha256_hex(
            b"Jefe",
            b"tampered",
            &mac
        ));
    }
}
