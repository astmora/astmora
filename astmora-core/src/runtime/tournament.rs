//! Adaptive Fork-and-Verify Patch Tournament (RFC-02)
//!
//! Preserves the fast 30s single-trajectory path on clean tasks and escalates ONLY when
//! observable uncertainty warrants a second independent clean-slate candidate:
//! 1. Candidate A (incumbent) runs normally on the workspace.
//! 2. A deterministic escalation predicate inspects Candidate A's git diff and SQLite
//!    trace telemetry (`symbol_impact`, narrow-only verification, failed bash verification,
//!    or empty patch).
//! 3. When escalated, Candidate A's patch is snapshotted, the git workspace is cleanly
//!    reset to `HEAD`, and Candidate B runs in an isolated fresh session with an
//!    adversarial root-cause & contract-verification brief.
//! 4. Deterministic verification evidence + a bounded 1-shot LLM Patch Judge select the
//!    stronger, more complete patch and materialize it cleanly onto the workspace.

use std::{
    path::Path,
    process::Command,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::mpsc;

use crate::{
    domain::{DomainError, TraceSpanRow},
    llm::{CompletionRequest, LlmMessage},
};

use super::{Runtime, RuntimeEvent, TurnOutcome, TurnRequest};

pub const TOURNAMENT_MODE_ENV: &str = "ASTMORA_TOURNAMENT_MODE";
pub const TOURNAMENT_B_MODEL_ENV: &str = "ASTMORA_TOURNAMENT_B_MODEL";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TournamentMode {
    #[default]
    Off,
    Adaptive,
    Always,
}

impl TournamentMode {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "adaptive" | "auto" | "on" | "1" | "true" => Self::Adaptive,
            "always" | "force" => Self::Always,
            _ => Self::Off,
        }
    }

    pub fn from_env_or_arg(arg: Option<&str>) -> Self {
        if let Some(a) = arg.map(str::trim).filter(|s| !s.is_empty()) {
            return Self::parse(a);
        }
        std::env::var(TOURNAMENT_MODE_ENV)
            .ok()
            .map(|v| Self::parse(&v))
            .unwrap_or(Self::Off)
    }
}

#[derive(Clone, Debug, Default)]
pub struct CandidateEvidence {
    pub patch: String,
    pub changed_files: Vec<String>,
    pub changed_lines: usize,
    pub bash_cmds: Vec<(String, bool)>,
    pub last_bash_ok: bool,
    pub has_unfiltered_test_run: bool,
    pub had_narrow_filter_only: bool,
    pub had_symbol_impact: bool,
    pub tool_errors: usize,
}

impl CandidateEvidence {
    pub fn deterministic_score(&self) -> i32 {
        if self.patch.trim().is_empty() {
            return -100;
        }
        let mut score = 10;
        if self.last_bash_ok {
            score += 20;
        } else {
            score -= 25;
        }
        if self.has_unfiltered_test_run {
            score += 15;
        }
        if !self.had_narrow_filter_only {
            score += 5;
        }
        score -= (self.tool_errors as i32).min(6) * 3;
        score
    }

    pub fn verification_summary(&self) -> String {
        let mut lines = vec![
            format!(
                "changed_files={} ({}), changed_lines={}, tool_errors={}, last_bash_ok={}, unfiltered_test_run={}",
                self.changed_files.len(),
                self.changed_files.join(", "),
                self.changed_lines,
                self.tool_errors,
                self.last_bash_ok,
                self.has_unfiltered_test_run
            ),
        ];
        for (cmd, ok) in self.bash_cmds.iter().rev().take(5).rev() {
            let trimmed: String = cmd.chars().take(160).collect();
            lines.push(format!("  - [{}] {}", if *ok { "OK" } else { "FAIL" }, trimmed));
        }
        lines.join("\n")
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TournamentSummary {
    pub escalated: bool,
    pub escalation_reason: Option<String>,
    pub winner: String,
    pub judge_reason: String,
}

/// Classify whether a bash command is a real repository test runner invocation, and whether
/// it was narrowly filtered (`-k`, `::`, `python -c`, `--maxfail=1`, `--disable-warnings`).
pub fn classify_test_command(cmd: &str) -> (bool, bool) {
    let low = cmd.to_ascii_lowercase();
    let is_runner = low.contains("pytest")
        || low.contains("runtests.py")
        || low.contains("bin/test")
        || low.contains("cargo test")
        || low.contains("go test")
        || low.contains("npm test")
        || low.contains("unittest")
        || low.contains("node --test")
        || low.contains("vitest")
        || low.contains("jest");
    let is_inline_smoke = low.contains("python -c")
        || low.contains("python3 -c")
        || low.contains("python - <<")
        || low.contains("python3 - <<");
    if !is_runner && !is_inline_smoke {
        return (false, false);
    }
    let is_narrow = is_inline_smoke
        || low.contains(" -k ")
        || low.contains(" -k'")
        || low.contains(" -k\"")
        || low.contains(".py::")
        || low.contains("--maxfail=1")
        || low.contains("--disable-warnings")
        || low.contains("-w ignore");
    (true, is_narrow)
}

/// Summarize tool telemetry spans from SQLite for one candidate session.
pub fn summarize_session_evidence(
    spans: &[TraceSpanRow],
    patch: String,
    changed_files: Vec<String>,
    changed_lines: usize,
) -> CandidateEvidence {
    let mut ev = CandidateEvidence {
        patch,
        changed_files,
        changed_lines,
        last_bash_ok: true,
        ..Default::default()
    };

    // Spans from `list_trace_spans` are DESC; iterate chronologically (ASC).
    let mut any_test_cmd = false;
    let mut any_unfiltered_ok = false;
    for sp in spans.iter().rev() {
        if sp.kind != "tool_exec" && sp.kind != "tool_call" {
            continue;
        }
        let ok = sp.status == "ok";
        if !ok {
            ev.tool_errors += 1;
        }
        if matches!(sp.name.as_str(), "edit" | "apply_patch") {
            let out_s = sp.output_summary.to_string();
            if out_s.contains("symbol_impact") {
                ev.had_symbol_impact = true;
            }
        } else if sp.name == "bash" {
            let cmd = sp
                .input_summary
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if !cmd.is_empty() {
                let (is_test, is_narrow) = classify_test_command(&cmd);
                if is_test {
                    any_test_cmd = true;
                    if ok && !is_narrow {
                        any_unfiltered_ok = true;
                    }
                }
                ev.last_bash_ok = ok;
                ev.bash_cmds.push((cmd, ok));
            }
        }
    }
    ev.has_unfiltered_test_run = any_unfiltered_ok;
    ev.had_narrow_filter_only = any_test_cmd && !any_unfiltered_ok;
    ev
}

/// Deterministic adaptive escalation policy (zero overhead on cleanly verified easy tasks).
pub fn evaluate_escalation(
    ev: &CandidateEvidence,
    mode: TournamentMode,
) -> Option<&'static str> {
    match mode {
        TournamentMode::Off => None,
        TournamentMode::Always => Some("tournament_mode_always"),
        TournamentMode::Adaptive => {
            if ev.patch.trim().is_empty() {
                return Some("empty_patch");
            }
            if !ev.last_bash_ok {
                return Some("last_verification_failed");
            }
            if ev.tool_errors >= 2 {
                return Some("elevated_tool_errors");
            }
            if ev.had_symbol_impact && !ev.has_unfiltered_test_run {
                return Some("cross_file_symbol_impact_without_unfiltered_tests");
            }
            if ev.had_narrow_filter_only && !ev.has_unfiltered_test_run {
                return Some("narrow_verification_only");
            }
            None
        }
    }
}

fn git_cmd(repo: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "safe.directory")
        .env("GIT_CONFIG_VALUE_0", "*")
        .output()
        .ok()?;
    if out.status.success() {
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        None
    }
}

fn is_git_repo(repo: &Path) -> bool {
    repo.join(".git").exists()
}

fn capture_git_patch(repo: &Path) -> (String, Vec<String>, usize) {
    if !is_git_repo(repo) {
        return (String::new(), Vec::new(), 0);
    }
    let _ = git_cmd(repo, &["add", "-N", "."]);
    let patch = git_cmd(repo, &["diff", "HEAD"]).unwrap_or_default();
    let files: Vec<String> = git_cmd(repo, &["diff", "--name-only", "HEAD"])
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    let changed_lines = patch
        .lines()
        .filter(|l| {
            (l.starts_with('+') && !l.starts_with("+++"))
                || (l.starts_with('-') && !l.starts_with("---"))
        })
        .count();
    (patch, files, changed_lines)
}

fn reset_git_workspace(repo: &Path) -> bool {
    if !is_git_repo(repo) {
        return false;
    }
    let ok1 = git_cmd(repo, &["reset", "--hard", "HEAD"]).is_some();
    let ok2 = git_cmd(repo, &["clean", "-fd"]).is_some();
    ok1 && ok2
}

fn apply_git_patch(repo: &Path, patch: &str) -> bool {
    if patch.trim().is_empty() {
        return true;
    }
    let tmp = std::env::temp_dir().join(format!(
        "astmora_tournament_{}.patch",
        uuid::Uuid::new_v4().simple()
    ));
    if std::fs::write(&tmp, patch.as_bytes()).is_err() {
        return false;
    }
    let ok = git_cmd(
        repo,
        &[
            "apply",
            "--whitespace=nowarn",
            tmp.to_string_lossy().as_ref(),
        ],
    )
    .is_some();
    let _ = std::fs::remove_file(&tmp);
    ok
}

fn build_adversarial_candidate_b_prompt(original_prompt: &str, escalation_reason: &str) -> String {
    format!(
        "[Independent Deep-Verification Pass — reason: {escalation_reason}]\n\
         Solve the task below from a completely fresh engineering perspective with strict contract completeness:\n\
         1. Before making any edit, search the codebase for ALL parallel/sibling implementations of the affected behavior and downstream callers/consumers that share the same contract.\n\
         2. First reproduce the exact defect and check boundary/edge cases (including deprecation/warning behavior and coupled sibling classes/functions).\n\
         3. After patching, run the full relevant affected test file(s) AND downstream caller test file(s) WITHOUT hiding warnings (`--disable-warnings`) or relying solely on narrow `-k` filters. Review `git diff` once before concluding.\n\n\
         {original_prompt}"
    )
}

pub fn parse_judge_verdict(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    if end <= start {
        return None;
    }
    let v: Value = serde_json::from_str(&trimmed[start..=end]).ok()?;
    let winner = v
        .get("winner")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_uppercase())?;
    if winner != "A" && winner != "B" {
        return None;
    }
    let reason = v
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or("judge decision")
        .trim()
        .to_owned();
    Some((winner, reason))
}

async fn judge_competing_patches(
    runtime: &Runtime,
    model: &str,
    original_prompt: &str,
    ev_a: &CandidateEvidence,
    ev_b: &CandidateEvidence,
) -> (String, String) {
    // 1. Deterministic short-circuits before calling LLM judge.
    if ev_a.patch.trim().is_empty() && !ev_b.patch.trim().is_empty() {
        return ("B".into(), "Candidate A produced empty patch; B produced valid patch".into());
    }
    if ev_b.patch.trim().is_empty() && !ev_a.patch.trim().is_empty() {
        return ("A".into(), "Candidate B produced empty patch; retaining incumbent A".into());
    }
    if ev_a.patch.trim() == ev_b.patch.trim() {
        return ("A".into(), "Candidates A and B converged on identical patch".into());
    }
    if ev_b.last_bash_ok && ev_b.has_unfiltered_test_run && !ev_a.last_bash_ok {
        return ("B".into(), "Candidate B passed unfiltered tests while A failed final verification".into());
    }
    if ev_a.last_bash_ok && ev_a.has_unfiltered_test_run && !ev_b.last_bash_ok {
        return ("A".into(), "Candidate A passed unfiltered tests while B failed final verification".into());
    }

    // 2. Bounded 1-shot LLM Patch Judge comparing completeness, sibling coverage & verification.
    let task_snip: String = original_prompt.chars().take(2800).collect();
    let patch_a_snip: String = ev_a.patch.chars().take(10000).collect();
    let patch_b_snip: String = ev_b.patch.chars().take(10000).collect();
    let judge_prompt = format!(
        "You are a Principal Software Engineer judging two competing patches (A vs B) for the same task.\n\
         Choose the patch that is MORE COMPLETE, handles ALL sibling/caller/edge-case contracts without regressions, \
         and has stronger verification evidence. Prefer smaller/cleaner diff only when correctness is tied.\n\n\
         ## Task\n{task_snip}\n\n\
         ## Candidate A Verification\n{}\n\n## Candidate A Diff\n```diff\n{patch_a_snip}\n```\n\n\
         ## Candidate B Verification\n{}\n\n## Candidate B Diff\n```diff\n{patch_b_snip}\n```\n\n\
         Return STRICT JSON ONLY: {{\"winner\": \"A\" | \"B\", \"reason\": \"concise <=120 char rationale\"}}",
        ev_a.verification_summary(),
        ev_b.verification_summary()
    );

    let req = CompletionRequest {
        model: model.to_owned(),
        agent_id: None,
        window_id: None,
        messages: vec![
            LlmMessage::system("Strict JSON patch evaluator. Never output prose outside JSON."),
            LlmMessage::user(judge_prompt),
        ],
        tools: Vec::new(),
        tool_choice: None,
        reasoning_effort: Some("low".into()),
        max_output_tokens: Some(350),
        temperature: Some(0.0),
    };

    match runtime.llm_client().complete(req, None, None).await {
        Ok(resp) => {
            if let Some(parsed) = parse_judge_verdict(&resp.content) {
                return parsed;
            }
        }
        Err(err) => {
            tracing::warn!(error = %err, "tournament judge LLM call failed; falling back to deterministic score");
        }
    }

    if ev_b.deterministic_score() > ev_a.deterministic_score() {
        ("B".into(), "Deterministic verification score favored B".into())
    } else {
        ("A".into(), "Deterministic fallback retained incumbent A".into())
    }
}

/// Run a turn with optional Adaptive Fork-and-Verify Patch Tournament (`TournamentMode`).
pub async fn run_turn_with_tournament(
    runtime: &Runtime,
    req: TurnRequest,
    mode: TournamentMode,
    tx: Option<mpsc::UnboundedSender<RuntimeEvent>>,
) -> Result<(TurnOutcome, TournamentSummary), DomainError> {
    let agent_id = req.agent_id.clone();
    let session_id = req.session_id.clone();
    let orig_message = req.message.clone();
    let model_override = req.model_override.clone();

    // Candidate A (incumbent fast path)
    let outcome_a = runtime.run_turn(req, tx).await?;
    let ws = runtime.workspace_root().to_path_buf();

    if mode == TournamentMode::Off || !is_git_repo(&ws) {
        return Ok((
            outcome_a,
            TournamentSummary {
                escalated: false,
                escalation_reason: None,
                winner: "A".into(),
                judge_reason: "tournament_disabled_or_non_git".into(),
            },
        ));
    }

    let (patch_a, files_a, lines_a) = capture_git_patch(&ws);
    let spans_a = runtime
        .archive()
        .list_trace_spans(&agent_id, &session_id, 120)
        .unwrap_or_default();
    let ev_a = summarize_session_evidence(&spans_a, patch_a.clone(), files_a, lines_a);

    let Some(reason) = evaluate_escalation(&ev_a, mode) else {
        return Ok((
            outcome_a,
            TournamentSummary {
                escalated: false,
                escalation_reason: None,
                winner: "A".into(),
                judge_reason: "incumbent_cleanly_verified".into(),
            },
        ));
    };

    eprintln!(
        "[tournament] escalating to Candidate B (reason={reason}, A_files={}, A_lines={}, A_unfiltered={})",
        ev_a.changed_files.len(),
        ev_a.changed_lines,
        ev_a.has_unfiltered_test_run
    );

    // Reset workspace cleanly for isolated Candidate B
    if !reset_git_workspace(&ws) {
        return Ok((
            outcome_a,
            TournamentSummary {
                escalated: false,
                escalation_reason: Some(reason.into()),
                winner: "A".into(),
                judge_reason: "workspace_reset_failed_retained_incumbent".into(),
            },
        ));
    }

    let session_b = format!("{session_id}-tourn-b");
    let model_b = std::env::var(TOURNAMENT_B_MODEL_ENV)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| model_override.clone());
    let req_b = TurnRequest {
        agent_id: agent_id.clone(),
        session_id: session_b.clone(),
        message: build_adversarial_candidate_b_prompt(&orig_message, reason),
        images: Vec::new(),
        model_override: model_b,
    };

    let outcome_b_res = runtime.run_turn(req_b, None).await;
    let (patch_b, files_b, lines_b) = capture_git_patch(&ws);
    let spans_b = runtime
        .archive()
        .list_trace_spans(&agent_id, &session_b, 120)
        .unwrap_or_default();
    let ev_b = summarize_session_evidence(&spans_b, patch_b.clone(), files_b, lines_b);

    let judge_model = model_override
        .clone()
        .unwrap_or_else(|| runtime.live_default_model());
    let (winner, judge_reason) =
        judge_competing_patches(runtime, &judge_model, &orig_message, &ev_a, &ev_b).await;

    eprintln!("[tournament] winner={winner} reason={judge_reason}");

    if winner == "B" {
        if let Ok(outcome_b) = outcome_b_res {
            return Ok((
                outcome_b,
                TournamentSummary {
                    escalated: true,
                    escalation_reason: Some(reason.into()),
                    winner,
                    judge_reason,
                },
            ));
        }
    }

    // Materialize incumbent A back cleanly onto the workspace.
    if reset_git_workspace(&ws) {
        let _ = apply_git_patch(&ws, &patch_a);
    }
    Ok((
        outcome_a,
        TournamentSummary {
            escalated: true,
            escalation_reason: Some(reason.into()),
            winner: "A".into(),
            judge_reason,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_narrow_vs_unfiltered_test_commands() {
        assert_eq!(
            classify_test_command("python -m pytest -q astropy/table/tests/test_table.py -k ndarray"),
            (true, true)
        );
        assert_eq!(
            classify_test_command("python -m pytest -q tests/test_domain_py.py --disable-warnings"),
            (true, true)
        );
        assert_eq!(
            classify_test_command("python -c 'assert 1 == 1'"),
            (true, true)
        );
        assert_eq!(
            classify_test_command("python -m pytest -q astropy/table/tests/test_table.py"),
            (true, false)
        );
        assert_eq!(
            classify_test_command("cargo test --lib runtime::symbols::tests"),
            (true, false)
        );
        assert_eq!(classify_test_command("git diff --stat"), (false, false));
    }

    #[test]
    fn adaptive_escalation_skips_clean_tasks_and_escalates_uncertain_ones() {
        let clean = CandidateEvidence {
            patch: "diff --git a/a.py b/a.py\n+x = 1\n".into(),
            changed_files: vec!["a.py".into()],
            changed_lines: 2,
            last_bash_ok: true,
            has_unfiltered_test_run: true,
            had_narrow_filter_only: false,
            had_symbol_impact: true,
            tool_errors: 0,
            ..Default::default()
        };
        assert_eq!(evaluate_escalation(&clean, TournamentMode::Adaptive), None);
        assert!(evaluate_escalation(&clean, TournamentMode::Always).is_some());

        let narrow = CandidateEvidence {
            has_unfiltered_test_run: false,
            had_narrow_filter_only: true,
            ..clean.clone()
        };
        assert_eq!(
            evaluate_escalation(&narrow, TournamentMode::Adaptive),
            Some("cross_file_symbol_impact_without_unfiltered_tests")
        );

        let failed = CandidateEvidence {
            last_bash_ok: false,
            ..clean
        };
        assert_eq!(
            evaluate_escalation(&failed, TournamentMode::Adaptive),
            Some("last_verification_failed")
        );
    }

    #[test]
    fn parses_strict_and_fenced_judge_verdicts() {
        assert_eq!(
            parse_judge_verdict(r#"{"winner":"B","reason":"covers sibling class"}"#),
            Some(("B".into(), "covers sibling class".into()))
        );
        assert_eq!(
            parse_judge_verdict("```json\n{\"winner\": \"a\", \"reason\": \"cleaner diff\"}\n```"),
            Some(("A".into(), "cleaner diff".into()))
        );
        assert_eq!(parse_judge_verdict(r#"{"winner":"C"}"#), None);
    }

    #[test]
    fn git_patch_snapshot_reset_and_restore_roundtrips_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        assert!(git_cmd(repo, &["init", "-q"]).is_some());
        std::fs::write(repo.join("app.py"), "def f(x):\n    return x\n").unwrap();
        assert!(git_cmd(repo, &["add", "."]).is_some());
        assert!(
            git_cmd(
                repo,
                &[
                    "-c",
                    "user.email=test@astmora.local",
                    "-c",
                    "user.name=Test",
                    "commit",
                    "-q",
                    "-m",
                    "init"
                ]
            )
            .is_some()
        );

        std::fs::write(repo.join("app.py"), "def f(x):\n    return x + 1\n").unwrap();
        let (patch_a, files_a, lines_a) = capture_git_patch(repo);
        assert_eq!(files_a, vec!["app.py"]);
        assert_eq!(lines_a, 2);
        assert!(patch_a.contains("+    return x + 1"));

        assert!(reset_git_workspace(repo));
        assert_eq!(
            std::fs::read_to_string(repo.join("app.py")).unwrap(),
            "def f(x):\n    return x\n"
        );

        assert!(apply_git_patch(repo, &patch_a));
        assert_eq!(
            std::fs::read_to_string(repo.join("app.py")).unwrap(),
            "def f(x):\n    return x + 1\n"
        );
    }
}
