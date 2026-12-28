//! SEALED HARNESS EVALUATION RUNNER — CONSTITUTIONAL INVARIANT (DO NOT MODIFY AUTONOMOUSLY).
//!
//! Executes dual-tier harness benchmarks:
//! - Tier 1: Sealed 12-scenario deterministic offline contract suite (`run_sealed_kernel_bench`).
//! - Tier 2: Isolated real-model multi-turn golden eval suite across self-contained fixture repos
//!   scored by external deterministic hidden graders, capturing full `trace_spans` & zero-leak
//!   replay telemetry.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use tempfile::tempdir;

use crate::{
    capability::CapabilityRegistry,
    domain::{
        open_shared_sqlite, AgentConfig, AgentStore, ArchiveStore, CollabStore, DataPaths,
        DomainError, HotSession, HubTaskStore, ScheduleStore, SessionEngine, SessionStore,
    },
    llm::{LlmHub, LlmStore},
    memory::MemoryStore,
};

use super::{
    compact::CompactPolicy,
    engine::{Runtime, TurnRequest},
    kernel_bench::{run_sealed_kernel_bench, KernelBenchReport},
    security::SecurityPolicy,
    tool_defs::ToolSurfaceMode,
};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct GoldenCaseSpec {
    pub id: String,
    pub suite: String,
    pub language: String,
    #[serde(default = "default_case_timeout_secs")]
    pub timeout_secs: u64,
    #[serde(default = "default_one_turn")]
    pub max_turns: usize,
    pub prompt_file: String,
    #[serde(default)]
    pub followups_file: Option<String>,
    pub repo_dir: String,
    pub grader: String,
}

fn default_case_timeout_secs() -> u64 {
    180
}

fn default_one_turn() -> usize {
    1
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct GoldenManifest {
    pub schema_version: u32,
    pub suite_name: String,
    pub cases: Vec<GoldenCaseSpec>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvalSuiteScope {
    Smoke,
    Full,
}

impl EvalSuiteScope {
    pub fn parse(raw: &str) -> Result<Self, DomainError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "smoke" => Ok(Self::Smoke),
            "full" | "all" => Ok(Self::Full),
            other => Err(DomainError::InvalidInput(format!(
                "invalid --suite '{other}' (expected 'smoke' or 'full')"
            ))),
        }
    }
}

#[derive(Clone, Debug)]
pub struct HarnessEvalOptions {
    pub tier: u8,
    pub suite: EvalSuiteScope,
    pub model: Option<String>,
    pub case_ids: Vec<String>,
    pub surface: ToolSurfaceMode,
    pub golden_dir: Option<PathBuf>,
    pub replays_dir: Option<PathBuf>,
}

impl Default for HarnessEvalOptions {
    fn default() -> Self {
        Self {
            tier: 1,
            suite: EvalSuiteScope::Smoke,
            model: None,
            case_ids: Vec::new(),
            surface: ToolSurfaceMode::Lean,
            golden_dir: None,
            replays_dir: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Tier2CaseOutcome {
    pub id: String,
    pub suite: String,
    pub language: String,
    pub passed: bool,
    pub grader_exit_code: i32,
    pub wall_ms: u64,
    pub turns: usize,
    pub model: String,
    pub surface: String,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub cached_tokens: u64,
    pub cache_hit_ratio: f64,
    pub tool_calls: usize,
    pub tool_errors: usize,
    pub tool_error_rate: f64,
    pub edit_calls: usize,
    pub edit_mismatches: usize,
    pub edit_first_try_rate: f64,
    pub error_codes: BTreeMap<String, usize>,
    pub trace_span_count: usize,
    pub replay_zero_leak: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_error: Option<String>,
    pub grader_output_tail: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Tier2EvalReport {
    pub schema_version: u32,
    pub suite_name: String,
    pub suite: EvalSuiteScope,
    pub surface: String,
    pub all_passed: bool,
    pub passed_cases: usize,
    pub total_cases: usize,
    pub pass_rate: f64,
    pub avg_cache_hit_ratio: f64,
    pub total_tool_calls: usize,
    pub total_tool_errors: usize,
    pub tool_error_rate: f64,
    pub total_edit_calls: usize,
    pub total_edit_mismatches: usize,
    pub edit_first_try_rate: f64,
    pub total_prompt_tokens: u64,
    pub total_completion_tokens: u64,
    pub total_cached_tokens: u64,
    pub total_wall_ms: u64,
    pub cases: Vec<Tier2CaseOutcome>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum HarnessEvalReport {
    Tier1 {
        all_passed: bool,
        report: KernelBenchReport,
    },
    Tier2(Tier2EvalReport),
}

impl HarnessEvalReport {
    pub fn all_passed(&self) -> bool {
        match self {
            Self::Tier1 { all_passed, .. } => *all_passed,
            Self::Tier2(r) => r.all_passed,
        }
    }
}

pub fn resolve_default_golden_dir(explicit: Option<&Path>) -> Result<PathBuf, DomainError> {
    if let Some(p) = explicit {
        if p.join("manifest.json").is_file() {
            return Ok(p.to_path_buf());
        }
        return Err(DomainError::InvalidInput(format!(
            "golden eval manifest not found at {}",
            p.join("manifest.json").display()
        )));
    }

    let mut candidates = Vec::new();
    if let Ok(env_dir) = std::env::var("ASTMORA_GOLDEN_EVAL_DIR") {
        let trimmed = env_dir.trim();
        if !trimmed.is_empty() {
            candidates.push(PathBuf::from(trimmed));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("evals/harness_golden"));
        candidates.push(cwd.join("astmora-core/evals/harness_golden"));
    }
    candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("evals/harness_golden"));

    for cand in candidates {
        if cand.join("manifest.json").is_file() {
            return Ok(cand);
        }
    }
    Err(DomainError::InvalidInput(
        "could not locate evals/harness_golden/manifest.json; pass --golden-dir <path>".into(),
    ))
}

pub fn load_golden_manifest(golden_dir: &Path) -> Result<GoldenManifest, DomainError> {
    let manifest_path = golden_dir.join("manifest.json");
    let raw = fs::read_to_string(&manifest_path)?;
    serde_json::from_str::<GoldenManifest>(&raw)
        .map_err(|e| DomainError::InvalidInput(format!("parse {}: {e}", manifest_path.display())))
}

pub fn filter_manifest_cases(
    manifest: &GoldenManifest,
    suite: EvalSuiteScope,
    case_ids: &[String],
) -> Vec<GoldenCaseSpec> {
    manifest
        .cases
        .iter()
        .filter(|c| {
            if !case_ids.is_empty() {
                return case_ids.iter().any(|id| id == &c.id);
            }
            match suite {
                EvalSuiteScope::Smoke => c.suite.eq_ignore_ascii_case("smoke"),
                EvalSuiteScope::Full => true,
            }
        })
        .cloned()
        .collect()
}

pub async fn run_harness_eval(opts: &HarnessEvalOptions) -> Result<HarnessEvalReport, DomainError> {
    match opts.tier {
        1 => {
            let report = run_sealed_kernel_bench().await?;
            Ok(HarnessEvalReport::Tier1 {
                all_passed: report.all_passed,
                report,
            })
        }
        2 => {
            let report = run_tier2_golden_eval(opts).await?;
            Ok(HarnessEvalReport::Tier2(report))
        }
        other => Err(DomainError::InvalidInput(format!(
            "unsupported --tier {other} (expected 1 or 2)"
        ))),
    }
}

fn load_env_file_no_overwrite(path: &Path) {
    let Ok(content) = fs::read_to_string(path) else {
        return;
    };
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").map(str::trim).unwrap_or(line);
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        if key.is_empty() || std::env::var_os(key).is_some() {
            continue;
        }
        let mut val = v.trim();
        if val.len() >= 2
            && ((val.starts_with('"') && val.ends_with('"'))
                || (val.starts_with('\'') && val.ends_with('\'')))
        {
            val = &val[1..val.len() - 1];
        }
        std::env::set_var(key, val);
    }
}

fn ensure_default_llm_env() {
    if std::env::var("ASTMORA_CORE_NO_AUTO_ENV")
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
    {
        return;
    }
    let cfg_dir = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    if let Some(dir) = cfg_dir {
        let astmora_cfg = dir.join("astmora");
        load_env_file_no_overwrite(&astmora_cfg.join("core.env"));
        load_env_file_no_overwrite(&astmora_cfg.join("server.env"));
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), DomainError> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_s = name.to_string_lossy();
        if matches!(name_s.as_ref(), ".git" | "target" | "__pycache__") {
            continue;
        }
        let sp = entry.path();
        let dp = dst.join(&name);
        if sp.is_dir() {
            copy_dir_recursive(&sp, &dp)?;
        } else if sp.is_file() {
            fs::copy(&sp, &dp)?;
        }
    }
    Ok(())
}

fn init_isolated_git_repo(workdir: &Path) -> Result<(), DomainError> {
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.email", "eval@astmora.local"],
        vec!["config", "user.name", "AstmoraEval"],
        vec!["add", "-A"],
        vec!["commit", "-m", "baseline"],
    ] {
        let out = Command::new("git")
            .current_dir(workdir)
            .args(&args)
            .output()
            .map_err(|e| DomainError::Storage(format!("git {:?}: {e}", args)))?;
        if !out.status.success() {
            return Err(DomainError::Storage(format!(
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            )));
        }
    }
    Ok(())
}

fn tail_string(s: &str, max_chars: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars {
        s.to_owned()
    } else {
        chars[chars.len() - max_chars..].iter().collect()
    }
}

async fn run_single_tier2_case(
    golden_dir: &Path,
    case: &GoldenCaseSpec,
    opts: &HarnessEvalOptions,
) -> Result<Tier2CaseOutcome, DomainError> {
    let prompt_path = golden_dir.join(&case.prompt_file);
    let initial_prompt = fs::read_to_string(&prompt_path)?;
    let followups: Vec<String> = match case.followups_file.as_deref() {
        Some(rel) => {
            let raw = fs::read_to_string(golden_dir.join(rel))?;
            serde_json::from_str::<Vec<String>>(&raw)
                .map_err(|e| DomainError::InvalidInput(format!("parse followups {rel}: {e}")))?
        }
        None => Vec::new(),
    };

    let tmp = tempdir()?;
    let workdir = tmp.path().join("workdir");
    copy_dir_recursive(&golden_dir.join(&case.repo_dir), &workdir)?;
    init_isolated_git_repo(&workdir)?;

    let data_dir = tmp.path().join(".data");
    let db_path = data_dir.join("astmora.db");
    let paths = DataPaths::new(&data_dir, &db_path);
    let shared_db = open_shared_sqlite(paths.db_path())?;
    let llm_store = LlmStore::from_shared(shared_db.clone()).ok();
    let llm = LlmHub::from_env(llm_store)
        .map_err(|e| DomainError::Storage(format!("init LlmHub for eval: {e}")))?;

    let agents = AgentStore::new(paths.clone());
    agents.ensure_hub_bootstrapped()?;
    let mut coder = AgentConfig::default_hub();
    let now = Utc::now();
    coder.id = "eval-coder".to_owned();
    coder.name = "Eval Coder".to_owned();
    coder.description = "Isolated coding benchmark harness agent".to_owned();
    coder.is_hub = false;
    coder.model = opts
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    coder.engine = SessionEngine::Api;
    coder.workspace = Some(workdir.display().to_string());
    coder.category = "engineering".to_owned();
    coder.extra_skills.clear();
    coder.plugins.clear();
    coder.system_prompt = Some("You are a disciplined software engineer working in an offline local git repository (no internet access). Batch parallel read/grep calls to inspect relevant source and test files quickly, apply minimal surgical edits with apply_patch or edit once you understand the bug, verify ONLY with the focused tests requested via bash, never run git commit/stash/push or edit changelogs/docs unless asked, and stop immediately once all requirements and requested tests pass.".to_owned());
    coder.created_at = now;
    coder.updated_at = now;
    agents.create(coder)?;

    const EVAL_SESSION_ID: &str = "chat-eval";
    let sessions = SessionStore::new(paths.clone());
    let mut eval_session = HotSession::new_main("eval-coder");
    eval_session.id = EVAL_SESSION_ID.to_owned();
    sessions.create(&eval_session).await?;
    let archive = ArchiveStore::from_shared(shared_db.clone())?;
    let memory = MemoryStore::from_shared(paths.clone(), shared_db.clone())?;
    let tasks = HubTaskStore::from_shared(paths.clone(), shared_db.clone())?;
    let schedules = ScheduleStore::from_shared(shared_db.clone())?;
    let collab = CollabStore::from_shared(shared_db)?;
    let capabilities = CapabilityRegistry::discover(&workdir);

    let runtime = Runtime::from_llm_hub(
        &llm,
        agents,
        sessions,
        archive.clone(),
        memory,
        tasks,
        schedules,
        collab,
        capabilities,
        CompactPolicy::from_env(),
        &workdir,
    );
    runtime.set_tool_surface(opts.surface);
    runtime.set_security_policy(SecurityPolicy::workspace_write().with_disable_network(true));
    let active_model = opts
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| runtime.live_default_model());

    let mut prompts = Vec::with_capacity(1 + followups.len());
    prompts.push(initial_prompt);
    prompts.extend(followups);
    let max_turns = case.max_turns.max(1).min(prompts.len());
    let timeout = Duration::from_secs(case.timeout_secs.max(30));

    let started = Instant::now();
    let mut turn_error: Option<String> = None;
    let mut turns_executed = 0usize;

    for prompt in prompts.into_iter().take(max_turns) {
        turns_executed += 1;
        let req = TurnRequest {
            agent_id: "eval-coder".to_owned(),
            session_id: EVAL_SESSION_ID.to_owned(),
            message: prompt,
            images: Vec::new(),
            model_override: Some(active_model.clone()),
        };
        match tokio::time::timeout(timeout, runtime.run_turn(req, None)).await {
            Ok(Ok(_outcome)) => {}
            Ok(Err(e)) => {
                turn_error = Some(e.to_string());
                break;
            }
            Err(_) => {
                turn_error = Some(format!(
                    "turn {turns_executed} timed out after {}s",
                    case.timeout_secs
                ));
                break;
            }
        }
    }

    let wall_ms = started.elapsed().as_millis() as u64;
    let _ = runtime.stop_all();
    runtime.mcp().shutdown().await;
    llm.shutdown().await;

    // Collect telemetry & trace spans before running grader.
    let trace_summary = archive.summarize_session_trace("eval-coder", EVAL_SESSION_ID, 2000)?;
    let spans = archive.list_trace_spans("eval-coder", EVAL_SESSION_ID, 2000)?;
    let replay = archive.export_sanitized_replay(
        "eval-coder",
        EVAL_SESSION_ID,
        Some(&active_model),
        2000,
    )?;
    let replay_json = serde_json::to_string_pretty(&replay).unwrap_or_default();
    let replay_zero_leak = !replay_json.contains("sk-live-")
        && !replay_json.contains("ghp_")
        && !replay_json.contains("Bearer eyJ");

    if let Some(ref rdir) = opts.replays_dir {
        let _ = fs::create_dir_all(rdir);
        let _ = fs::write(rdir.join(format!("{}.replay.json", case.id)), &replay_json);
    }

    let metrics_rows = archive.recent_kernel_metrics(100)?;
    let case_metrics: Vec<_> = metrics_rows
        .into_iter()
        .filter(|r| r.agent_id == "eval-coder" && r.session_id == EVAL_SESSION_ID)
        .collect();
    let mut prompt_tokens = 0u64;
    let mut completion_tokens = 0u64;
    let mut cached_tokens = 0u64;
    for row in &case_metrics {
        prompt_tokens = prompt_tokens.saturating_add(row.prompt_tokens);
        completion_tokens = completion_tokens.saturating_add(row.completion_tokens);
        cached_tokens = cached_tokens.saturating_add(row.cached_tokens);
    }
    if prompt_tokens == 0 && trace_summary.total_prompt_tokens > 0 {
        prompt_tokens = trace_summary.total_prompt_tokens;
        cached_tokens = trace_summary.total_cached_tokens;
    }
    if completion_tokens == 0 {
        for sp in &spans {
            if sp.kind == "llm_call" {
                completion_tokens = completion_tokens.saturating_add(
                    sp.metrics
                        .get("completion_tokens")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0),
                );
            }
        }
    }
    let cache_hit_ratio = if prompt_tokens > 0 {
        ((cached_tokens as f64) / (prompt_tokens as f64)).clamp(0.0, 1.0)
    } else {
        trace_summary.avg_cache_hit_ratio
    };

    let mut edit_calls = 0usize;
    let mut edit_mismatches = 0usize;
    let mut error_codes: BTreeMap<String, usize> = BTreeMap::new();
    for sp in &spans {
        if sp.kind == "tool_exec" {
            if matches!(sp.name.as_str(), "edit" | "apply_patch") {
                edit_calls += 1;
                if sp.status != "ok" {
                    edit_mismatches += 1;
                }
            }
            if sp.status != "ok" {
                let code = if sp.error_code.trim().is_empty() {
                    "tool_error".to_owned()
                } else {
                    sp.error_code.trim().to_owned()
                };
                *error_codes.entry(code).or_insert(0) += 1;
            }
        }
    }
    let edit_first_try_rate = if edit_calls > 0 {
        (edit_calls.saturating_sub(edit_mismatches) as f64) / (edit_calls as f64)
    } else {
        1.0
    };
    let tool_calls = trace_summary.tool_calls;
    let tool_errors = trace_summary.tool_errors;
    let tool_error_rate = if tool_calls > 0 {
        (tool_errors as f64) / (tool_calls as f64)
    } else {
        0.0
    };

    // Run deterministic external hidden grader.
    let grader_path = golden_dir.join(&case.grader);
    let grader_out = Command::new("python3")
        .arg(&grader_path)
        .arg(&workdir)
        .output()
        .map_err(|e| DomainError::Storage(format!("run grader {}: {e}", grader_path.display())))?;
    let grader_exit_code = grader_out.status.code().unwrap_or(-1);
    let combined_grader_output = format!(
        "{}{}",
        String::from_utf8_lossy(&grader_out.stdout),
        if grader_out.stderr.is_empty() {
            String::new()
        } else {
            format!("\n{}", String::from_utf8_lossy(&grader_out.stderr))
        }
    );

    Ok(Tier2CaseOutcome {
        id: case.id.clone(),
        suite: case.suite.clone(),
        language: case.language.clone(),
        passed: grader_out.status.success(),
        grader_exit_code,
        wall_ms,
        turns: turns_executed,
        model: active_model,
        surface: opts.surface.as_str().to_owned(),
        prompt_tokens,
        completion_tokens,
        cached_tokens,
        cache_hit_ratio,
        tool_calls,
        tool_errors,
        tool_error_rate,
        edit_calls,
        edit_mismatches,
        edit_first_try_rate,
        error_codes,
        trace_span_count: spans.len(),
        replay_zero_leak,
        turn_error,
        grader_output_tail: tail_string(combined_grader_output.trim(), 1200),
    })
}

pub async fn run_tier2_golden_eval(
    opts: &HarnessEvalOptions,
) -> Result<Tier2EvalReport, DomainError> {
    ensure_default_llm_env();
    let golden_dir = resolve_default_golden_dir(opts.golden_dir.as_deref())?;
    let manifest = load_golden_manifest(&golden_dir)?;
    let selected = filter_manifest_cases(&manifest, opts.suite, &opts.case_ids);
    if selected.is_empty() {
        return Err(DomainError::InvalidInput(
            "no matching golden eval cases selected".into(),
        ));
    }

    let mut cases = Vec::with_capacity(selected.len());
    for case in &selected {
        cases.push(run_single_tier2_case(&golden_dir, case, opts).await?);
    }

    let total_cases = cases.len();
    let passed_cases = cases.iter().filter(|c| c.passed).count();
    let pass_rate = (passed_cases as f64) / (total_cases as f64);
    let total_prompt_tokens: u64 = cases.iter().map(|c| c.prompt_tokens).sum();
    let total_completion_tokens: u64 = cases.iter().map(|c| c.completion_tokens).sum();
    let total_cached_tokens: u64 = cases.iter().map(|c| c.cached_tokens).sum();
    let avg_cache_hit_ratio = if total_prompt_tokens > 0 {
        ((total_cached_tokens as f64) / (total_prompt_tokens as f64)).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let total_tool_calls: usize = cases.iter().map(|c| c.tool_calls).sum();
    let total_tool_errors: usize = cases.iter().map(|c| c.tool_errors).sum();
    let tool_error_rate = if total_tool_calls > 0 {
        (total_tool_errors as f64) / (total_tool_calls as f64)
    } else {
        0.0
    };
    let total_edit_calls: usize = cases.iter().map(|c| c.edit_calls).sum();
    let total_edit_mismatches: usize = cases.iter().map(|c| c.edit_mismatches).sum();
    let edit_first_try_rate = if total_edit_calls > 0 {
        (total_edit_calls.saturating_sub(total_edit_mismatches) as f64) / (total_edit_calls as f64)
    } else {
        1.0
    };
    let total_wall_ms: u64 = cases.iter().map(|c| c.wall_ms).sum();

    Ok(Tier2EvalReport {
        schema_version: 1,
        suite_name: manifest.suite_name,
        suite: opts.suite,
        surface: opts.surface.as_str().to_owned(),
        all_passed: passed_cases == total_cases,
        passed_cases,
        total_cases,
        pass_rate,
        avg_cache_hit_ratio,
        total_tool_calls,
        total_tool_errors,
        tool_error_rate,
        total_edit_calls,
        total_edit_mismatches,
        edit_first_try_rate,
        total_prompt_tokens,
        total_completion_tokens,
        total_cached_tokens,
        total_wall_ms,
        cases,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn harness_eval_tier1_and_golden_manifest_work_offline() {
        let golden = resolve_default_golden_dir(None).expect("locate harness_golden");
        let manifest = load_golden_manifest(&golden).expect("load manifest");
        assert_eq!(manifest.cases.len(), 6);
        let smoke = filter_manifest_cases(&manifest, EvalSuiteScope::Smoke, &[]);
        assert_eq!(smoke.len(), 3);
        let full = filter_manifest_cases(&manifest, EvalSuiteScope::Full, &[]);
        assert_eq!(full.len(), 6);
        let filtered = filter_manifest_cases(
            &manifest,
            EvalSuiteScope::Full,
            &["03_ambiguous_edit_recovery".to_owned()],
        );
        assert_eq!(filtered.len(), 1);

        let t1 = run_harness_eval(&HarnessEvalOptions::default())
            .await
            .expect("tier 1 eval");
        assert!(t1.all_passed());
    }
}
