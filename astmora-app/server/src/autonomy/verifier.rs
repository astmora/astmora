//! 0-Token Objective Verifier (`verify_spec`) & Deterministic Failure Classifier.
//!
//! No job with an objective `verify_spec` is allowed to transition to `done` on agent self-report
//! alone. Failure output is compressed into a clean `error_sig` + `stderr` feedback packet.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use astmora_core::domain::HotSession;
use astmora_core::runtime::{Runtime, TurnRequest};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum VerifySpec {
    None,
    ShellCmd {
        cmd: String,
        #[serde(default)]
        cwd: Option<String>,
        #[serde(default)]
        timeout_secs: Option<u64>,
    },
    HttpCheck {
        url: String,
        #[serde(default)]
        expected_status: Option<u16>,
        #[serde(default)]
        contains: Option<String>,
        #[serde(default)]
        timeout_secs: Option<u64>,
    },
    FileExists {
        #[serde(default)]
        paths: Vec<String>,
        #[serde(default)]
        path: Option<String>,
    },
    PeerVerify {
        reviewer_agent_id: String,
        criteria: String,
    },
    All {
        checks: Vec<VerifySpec>,
    },
    Invalid {
        reason: String,
    },
}

impl VerifySpec {
    pub fn from_value(v: &Value) -> Self {
        if v.is_null() || v.as_object().is_some_and(|m| m.is_empty()) {
            return Self::None;
        }
        match serde_json::from_value(v.clone()) {
            Ok(spec) => spec,
            Err(err) => Self::Invalid {
                reason: format!("invalid verify_spec JSON: {err}; raw={v}"),
            },
        }
    }

    pub fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct VerifyOutcome {
    pub passed: bool,
    pub output: String,
    pub error_sig: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureClass {
    TransientInfra,
    VerifyFailed,
    EnvBlocked,
    SameErrorLoop,
    RuntimeError,
}

impl FailureClass {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TransientInfra => "transient_infra",
            Self::VerifyFailed => "verify_failed",
            Self::EnvBlocked => "env_blocked",
            Self::SameErrorLoop => "same_error_loop",
            Self::RuntimeError => "runtime_error",
        }
    }
}

/// Normalize an error string into a stable short signature so repeated identical failures
/// can be detected deterministically (breaking infinite retry loops early).
pub fn compute_error_signature(raw: &str) -> String {
    let cleaned: String = raw
        .lines()
        .filter(|l| !l.trim().is_empty())
        .take(6)
        .map(|l| {
            // Strip hex addresses / timestamps / volatile line numbers
            l.trim()
                .chars()
                .map(|c| if c.is_ascii_digit() { '#' } else { c.to_ascii_lowercase() })
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("|");
    if cleaned.is_empty() {
        return String::new();
    }
    let digest = Sha256::digest(cleaned.as_bytes());
    let mut hex = String::with_capacity(16);
    for b in &digest[..8] {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

pub fn classify_failure(
    is_verify_stage: bool,
    err_msg: &str,
    prev_error_sig: &str,
    current_error_sig: &str,
) -> FailureClass {
    let lower = err_msg.to_ascii_lowercase();
    let is_transient = lower.contains("429")
        || lower.contains("rate limit")
        || lower.contains("rate_limit")
        || lower.contains("timeout")
        || lower.contains("timed out")
        || lower.contains("502")
        || lower.contains("503")
        || lower.contains("504")
        || lower.contains("connection refused")
        || lower.contains("connection reset")
        || lower.contains("2056")
        || lower.contains("insufficient_quota")
        || lower.contains("overloaded")
        || lower.contains("gateway")
        || lower.contains("request cancelled")
        || lower.contains("request canceled")
        || lower.contains("shutting down");

    if !is_verify_stage && is_transient {
        return FailureClass::TransientInfra;
    }

    let is_env_blocked = lower.contains("dirty_repo")
        || lower.contains("permission denied")
        || lower.contains("no space left on device");
    if is_env_blocked {
        return FailureClass::EnvBlocked;
    }

    if !prev_error_sig.is_empty() && !current_error_sig.is_empty() && prev_error_sig == current_error_sig {
        return FailureClass::SameErrorLoop;
    }

    if is_verify_stage {
        FailureClass::VerifyFailed
    } else {
        FailureClass::RuntimeError
    }
}

/// Deterministic retry backoff in seconds. Supports `ASTMORA_QUEUE_BACKOFF_SCALE` (default 1.0)
/// for fast local verification without waiting minutes.
pub fn compute_backoff_secs(attempt: u32, class: FailureClass) -> u64 {
    let base: u64 = match class {
        FailureClass::TransientInfra => match attempt {
            0 | 1 => 20,
            2 => 60,
            _ => 180,
        },
        FailureClass::VerifyFailed => match attempt {
            0 | 1 => 10,
            2 => 30,
            _ => 90,
        },
        _ => match attempt {
            0 | 1 => 15,
            2 => 45,
            _ => 120,
        },
    };
    let scale = std::env::var("ASTMORA_QUEUE_BACKOFF_SCALE")
        .ok()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| *v > 0.0 && *v <= 10.0)
        .unwrap_or(1.0);
    ((base as f64) * scale).round().max(1.0) as u64
}

fn resolve_work_dir(workspace_root: &Path, job_work_dir: &str, override_cwd: Option<&str>) -> PathBuf {
    let raw = override_cwd
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let trimmed = job_work_dir.trim();
            (!trimmed.is_empty()).then_some(trimmed)
        });
    match raw {
        Some(p) => {
            let pb = PathBuf::from(p);
            if pb.is_absolute() {
                pb
            } else {
                workspace_root.join(pb)
            }
        }
        None => workspace_root.to_path_buf(),
    }
}

fn truncate_output(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let tail: String = trimmed
        .chars()
        .rev()
        .take(max_chars)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    format!("...[truncated]...\n{tail}")
}

pub fn run_verifier<'a>(
    spec: &'a VerifySpec,
    workspace_root: &'a Path,
    job_work_dir: &'a str,
    runtime: &'a Runtime,
    job_id: &'a str,
    agent_result: &'a str,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = VerifyOutcome> + Send + 'a>> {
    Box::pin(async move {
        match spec {
            VerifySpec::None => VerifyOutcome {
                passed: true,
                output: "no verifier configured".to_owned(),
                error_sig: String::new(),
            },
            VerifySpec::ShellCmd {
                cmd,
                cwd,
                timeout_secs,
            } => {
                let dir = resolve_work_dir(workspace_root, job_work_dir, cwd.as_deref());
                let timeout = Duration::from_secs(timeout_secs.unwrap_or(120).clamp(5, 600));
                let mut child = match astmora_core::runtime::tools::build_tokio_shell_command(cmd) {
                    Ok((c, _)) => c,
                    Err(err) => {
                        return VerifyOutcome {
                            passed: false,
                            output: format!("failed to resolve host shell: {err}"),
                            error_sig: err,
                        };
                    }
                };
                crate::autonomy::qa_sandbox::scrub_sensitive_host_env(&mut child);
                child.current_dir(&dir).kill_on_drop(true);
                // Ensure cargo/node user bins are on PATH for Rust/TS verification
                let home_opt = std::env::var("HOME")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| {
                        std::env::var("USERPROFILE")
                            .ok()
                            .filter(|s| !s.trim().is_empty())
                    });
                if let Some(home) = home_opt {
                    let cur = std::env::var("PATH").unwrap_or_default();
                    let sep = if cfg!(windows) { ';' } else { ':' };
                    let cargo_bin = std::path::PathBuf::from(&home).join(".cargo").join("bin");
                    let local_bin = std::path::PathBuf::from(&home).join(".local").join("bin");
                    let existing_env_path = child
                        .as_std()
                        .get_envs()
                        .find_map(|(k, v)| {
                            k.to_str()
                                .filter(|name| name.eq_ignore_ascii_case("PATH"))
                                .and_then(|_| v.and_then(|val| val.to_str()).map(str::to_owned))
                        })
                        .unwrap_or(cur);
                    child.env(
                        "PATH",
                        format!(
                            "{}{sep}{}{sep}{existing_env_path}",
                            cargo_bin.display(),
                            local_bin.display()
                        ),
                    );
                }
                match tokio::time::timeout(timeout, child.output()).await {
                    Ok(Ok(out)) => {
                        let stdout = String::from_utf8_lossy(&out.stdout);
                        let stderr = String::from_utf8_lossy(&out.stderr);
                        let combined = format!(
                            "exit={}\n--- stdout ---\n{}\n--- stderr ---\n{}",
                            out.status.code().unwrap_or(-1),
                            truncate_output(&stdout, 1800),
                            truncate_output(&stderr, 1800),
                        );
                        if out.status.success() {
                            VerifyOutcome {
                                passed: true,
                                output: combined,
                                error_sig: String::new(),
                            }
                        } else {
                            let sig_src = if !stderr.trim().is_empty() {
                                stderr.as_ref()
                            } else {
                                stdout.as_ref()
                            };
                            VerifyOutcome {
                                passed: false,
                                output: combined,
                                error_sig: compute_error_signature(sig_src),
                            }
                        }
                    }
                    Ok(Err(err)) => {
                        let msg = format!("spawn shell_cmd `{cmd}` in `{}` failed: {err}", dir.display());
                        VerifyOutcome {
                            passed: false,
                            error_sig: compute_error_signature(&msg),
                            output: msg,
                        }
                    }
                    Err(_) => {
                        let msg = format!("shell_cmd `{cmd}` timed out after {}s", timeout.as_secs());
                        VerifyOutcome {
                            passed: false,
                            error_sig: compute_error_signature(&msg),
                            output: msg,
                        }
                    }
                }
            }
            VerifySpec::HttpCheck {
                url,
                expected_status,
                contains,
                timeout_secs,
            } => {
                let timeout = Duration::from_secs(timeout_secs.unwrap_or(10).clamp(2, 60));
                let client = match reqwest::Client::builder().timeout(timeout).build() {
                    Ok(c) => c,
                    Err(e) => {
                        let msg = format!("http client build failed: {e}");
                        return VerifyOutcome {
                            passed: false,
                            error_sig: compute_error_signature(&msg),
                            output: msg,
                        };
                    }
                };
                match client.get(url).send().await {
                    Ok(resp) => {
                        let status = resp.status().as_u16();
                        let body = resp.text().await.unwrap_or_default();
                        let want_status = expected_status.unwrap_or(200);
                        let status_ok = status == want_status;
                        let body_ok = contains
                            .as_deref()
                            .map(|needle| body.contains(needle))
                            .unwrap_or(true);
                        let output = format!(
                            "GET {url} -> HTTP {status} (expected {want_status}), body={}",
                            truncate_output(&body, 600)
                        );
                        if status_ok && body_ok {
                            VerifyOutcome {
                                passed: true,
                                output,
                                error_sig: String::new(),
                            }
                        } else {
                            VerifyOutcome {
                                passed: false,
                                error_sig: compute_error_signature(&output),
                                output,
                            }
                        }
                    }
                    Err(e) => {
                        let msg = format!("GET {url} failed: {e}");
                        VerifyOutcome {
                            passed: false,
                            error_sig: compute_error_signature(&msg),
                            output: msg,
                        }
                    }
                }
            }
            VerifySpec::Invalid { reason } => VerifyOutcome {
                passed: false,
                error_sig: compute_error_signature(reason),
                output: reason.clone(),
            },
            VerifySpec::FileExists { paths, path } => {
                let base = resolve_work_dir(workspace_root, job_work_dir, None);
                let mut all_paths = paths.clone();
                if let Some(single) = path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    all_paths.push(single.to_owned());
                }
                if all_paths.is_empty() {
                    let msg = "file_exists verifier requires non-empty `path` or `paths`".to_owned();
                    return VerifyOutcome {
                        passed: false,
                        error_sig: compute_error_signature(&msg),
                        output: msg,
                    };
                }
                let mut missing = Vec::new();
                for p in &all_paths {
                    let candidate = {
                        let pb = PathBuf::from(p);
                        if pb.is_absolute() { pb } else { base.join(pb) }
                    };
                    if !candidate.exists() {
                        missing.push(p.clone());
                    }
                }
                if missing.is_empty() {
                    VerifyOutcome {
                        passed: true,
                        output: format!("all {} required files exist", all_paths.len()),
                        error_sig: String::new(),
                    }
                } else {
                    let msg = format!("missing required files: {}", missing.join(", "));
                    VerifyOutcome {
                        passed: false,
                        error_sig: compute_error_signature(&msg),
                        output: msg,
                    }
                }
            }
            VerifySpec::PeerVerify {
                reviewer_agent_id,
                criteria,
            } => {
                let sid = format!(
                    "verify-{job_id}-{}",
                    &uuid::Uuid::new_v4().simple().to_string()[..8]
                );
                let mut sess = HotSession::new_main(reviewer_agent_id);
                sess.id = sid.clone();
                sess.kind = astmora_core::domain::SessionKind::Background;
                sess.background = true;
                sess.goal = Some(format!("独立验收任务 {job_id}"));
                let base = resolve_work_dir(workspace_root, job_work_dir, None);
                sess.cwd = Some(base.display().to_string());
                let _ = runtime.sessions().create(&sess).await;

                let review_prompt = format!(
                    "你是独立验收官，请客观只读核查任务 `{job_id}` 的交付结果是否满足验收标准。\n\
                     工作目录：{}\n\
                     验收标准：{criteria}\n\
                     执行者自述摘要：\n{}\n\n\
                     请实测/核查后，在回复第一行严格输出 `VERDICT: PASS` 或 `VERDICT: FAIL`，并在后续行写出具体核查证据。",
                    base.display(),
                    truncate_output(agent_result, 1500),
                );
                let req = TurnRequest {
                    agent_id: reviewer_agent_id.clone(),
                    session_id: sid.clone(),
                    message: review_prompt,
                    images: Vec::new(),
                    model_override: None,
                };
                let outcome = match tokio::time::timeout(
                    Duration::from_secs(180),
                    runtime.run_turn(req, None),
                )
                .await
                {
                    Ok(Ok(outcome)) => {
                        let txt = outcome.content.trim().to_owned();
                        let passed = txt
                            .lines()
                            .take(3)
                            .any(|l| l.to_ascii_uppercase().contains("VERDICT: PASS"));
                        VerifyOutcome {
                            passed,
                            error_sig: if passed {
                                String::new()
                            } else {
                                compute_error_signature(&txt)
                            },
                            output: truncate_output(&txt, 1800),
                        }
                    }
                    Ok(Err(e)) => {
                        let msg = format!("peer_verify agent error: {e}");
                        VerifyOutcome {
                            passed: false,
                            error_sig: compute_error_signature(&msg),
                            output: msg,
                        }
                    }
                    Err(_) => {
                        let msg = "peer_verify timed out after 180s".to_owned();
                        VerifyOutcome {
                            passed: false,
                            error_sig: compute_error_signature(&msg),
                            output: msg,
                        }
                    }
                };
                let _ = runtime.sessions().close_and_remove(reviewer_agent_id, &sid).await;
                outcome
            }
            VerifySpec::All { checks } => {
                let mut logs = Vec::new();
                for (idx, chk) in checks.iter().enumerate() {
                    let res =
                        run_verifier(chk, workspace_root, job_work_dir, runtime, job_id, agent_result)
                            .await;
                    logs.push(format!("[check {}] passed={}\n{}", idx + 1, res.passed, res.output));
                    if !res.passed {
                        return VerifyOutcome {
                            passed: false,
                            output: logs.join("\n\n"),
                            error_sig: res.error_sig,
                        };
                    }
                }
                VerifyOutcome {
                    passed: true,
                    output: logs.join("\n\n"),
                    error_sig: String::new(),
                }
            }
        }
    })
}

// Note: remove stray attribute below via normal function (we used manual Pin<Box<...>>).
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_classifier_distinguishes_transient_loop_and_verify() {
        assert_eq!(
            classify_failure(false, "HTTP 429 rate limit exceeded", "", "abc"),
            FailureClass::TransientInfra
        );
        assert_eq!(
            classify_failure(true, "assertion failed", "sig1", "sig1"),
            FailureClass::SameErrorLoop
        );
        assert_eq!(
            classify_failure(true, "cargo test failed", "sig0", "sig1"),
            FailureClass::VerifyFailed
        );
        assert_eq!(
            classify_failure(false, "dirty_repo: uncommitted files", "", "sig2"),
            FailureClass::EnvBlocked
        );
    }

    #[test]
    fn error_signature_normalizes_numbers() {
        let s1 = compute_error_signature("error at line 12: expected 400");
        let s2 = compute_error_signature("error at line 99: expected 500");
        assert_eq!(s1, s2);
    }

    #[test]
    fn verify_spec_supports_single_path_and_fails_closed_on_invalid() {
        let single = VerifySpec::from_value(&serde_json::json!({
            "type": "file_exists",
            "path": "METRICS_NOTES.md"
        }));
        assert!(matches!(single, VerifySpec::FileExists { path: Some(_), .. }));

        let bad = VerifySpec::from_value(&serde_json::json!({
            "type": "unknown_verifier_kind",
            "foo": "bar"
        }));
        assert!(matches!(bad, VerifySpec::Invalid { .. }));

        assert_eq!(
            classify_failure(false, "storage error: request cancelled", "", "abc"),
            FailureClass::TransientInfra
        );
    }
}
