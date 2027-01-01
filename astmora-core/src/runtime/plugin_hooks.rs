use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use serde_json::{json, Value};
use tokio::{
    io::AsyncWriteExt,
    process::Command,
    sync::{mpsc, watch},
};

use crate::{
    capability::ResolvedPluginHook,
    domain::{AgentConfig, HotSession},
    runtime::{
        events::RuntimeEvent,
        extensions::{ToolApprovalPrompt, ToolContext},
        policy_file::wildcard_match,
        security::{ReviewStageSpec, RiskLevel},
        tools::{resolve_path, ToolExecutionOutput},
        Runtime,
    },
};

const DEFAULT_PLUGIN_HOOK_TIMEOUT_SECS: u64 = 15;
const DEFAULT_ADVISORY_HOOK_TIMEOUT_MS: u64 = 2_000;
const DEFAULT_ON_TURN_END_TIMEOUT_MS: u64 = 3_000;
const MAX_HOOK_ERROR_CHARS: usize = 2048;
const MAX_HOOK_ENRICH_CHARS: usize = 2048;
const MAX_BEFORE_TURN_TOTAL_CHARS: usize = 4096;

#[derive(Clone, Debug)]
pub(in crate::runtime) struct PluginBeforeFinishContext<'a> {
    pub agent: &'a AgentConfig,
    pub session_id: &'a str,
    pub base_cwd: &'a Path,
    pub round: usize,
    pub max_tool_rounds: usize,
    pub unverified_code_edits: &'a [String],
    pub unresolved_diag_files: &'a [String],
    pub assistant_content: &'a str,
}

#[derive(Clone, Debug)]
pub(in crate::runtime) struct PluginTurnEndContext<'a> {
    pub agent: &'a AgentConfig,
    pub session_id: &'a str,
    pub model: &'a str,
    pub outcome: &'a str,
    pub base_cwd: &'a Path,
    pub rounds: usize,
    pub tool_calls: usize,
    pub tool_errors: usize,
    pub edit_mismatches: usize,
    pub prompt_tokens: u64,
    pub cached_tokens: u64,
    pub completion_tokens: u64,
    pub cache_hit_ratio: f64,
    pub latency_ms: u64,
    pub assistant_content: &'a str,
}

fn is_advisory_hook(hook: &ResolvedPluginHook) -> bool {
    hook.spec
        .mode
        .as_deref()
        .is_some_and(|m| m.trim().eq_ignore_ascii_case("advisory"))
}

fn resolve_hook_timeout(hook: &ResolvedPluginHook, advisory: bool, default_ms: Option<u64>) -> Duration {
    if let Some(ms) = hook.spec.timeout_ms {
        return Duration::from_millis(ms.clamp(50, 15_000));
    }
    if let Some(secs) = hook.spec.timeout_secs {
        return Duration::from_secs(secs.clamp(1, 60));
    }
    if let Some(ms) = default_ms {
        return Duration::from_millis(ms);
    }
    if advisory {
        Duration::from_millis(DEFAULT_ADVISORY_HOOK_TIMEOUT_MS)
    } else {
        Duration::from_secs(DEFAULT_PLUGIN_HOOK_TIMEOUT_SECS)
    }
}

fn merge_after_tool_enrichment(
    output: &mut ToolExecutionOutput,
    plugin_id: &str,
    merge_json: Option<&Value>,
    append_text: Option<&str>,
) {
    const PROTECTED_KEYS: &[&str] = &[
        "ok",
        "error",
        "content",
        "path",
        "exit_code",
        "stdout",
        "stderr",
    ];
    let clean_text = append_text
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, MAX_HOOK_ENRICH_CHARS));

    if let Ok(mut parsed) = serde_json::from_str::<Value>(&output.content) {
        if let Some(obj) = parsed.as_object_mut() {
            let mut changed = false;
            if let Some(merge_obj) = merge_json.and_then(Value::as_object) {
                for (k, v) in merge_obj.iter().take(8) {
                    if PROTECTED_KEYS.contains(&k.as_str()) {
                        continue;
                    }
                    let serialized = serde_json::to_string(v).unwrap_or_default();
                    if serialized.len() <= MAX_HOOK_ENRICH_CHARS {
                        obj.insert(k.clone(), v.clone());
                        changed = true;
                    }
                }
            }
            if let Some(ref note) = clean_text {
                let entry = format!("[plugin:{plugin_id}] {note}");
                let notes = obj
                    .entry("plugin_notes".to_owned())
                    .or_insert_with(|| Value::Array(Vec::new()));
                if let Some(arr) = notes.as_array_mut() {
                    if !arr.iter().any(|v| v.as_str() == Some(entry.as_str())) {
                        arr.push(Value::String(entry));
                        changed = true;
                    }
                }
            }
            if changed {
                if let Ok(serialized) = serde_json::to_string(&parsed) {
                    output.content = serialized;
                    return;
                }
            } else {
                return;
            }
        }
    }

    let mut appended = Vec::new();
    if let Some(merge_obj) = merge_json.and_then(Value::as_object) {
        if !merge_obj.is_empty() {
            if let Ok(s) = serde_json::to_string(merge_obj) {
                appended.push(truncate_chars(&s, MAX_HOOK_ENRICH_CHARS));
            }
        }
    }
    if let Some(note) = clean_text {
        appended.push(note);
    }
    if !appended.is_empty() {
        output.content = format!(
            "{}\n\n[plugin:{}] {}",
            output.content,
            plugin_id,
            appended.join("\n")
        );
    }
}

fn run_builtin_repo_toolchain_probe(base_cwd: &Path) -> Option<String> {
    let mut stacks: Vec<&'static str> = Vec::new();
    let mut manifests: Vec<&'static str> = Vec::new();
    let checks: &[(&str, &str)] = &[
        ("pyproject.toml", "python"),
        ("pytest.ini", "python(pytest)"),
        ("setup.cfg", "python"),
        ("setup.py", "python"),
        ("Cargo.toml", "rust(cargo)"),
        ("package.json", "node"),
        ("go.mod", "go"),
        ("pom.xml", "java(maven)"),
        ("build.gradle", "java(gradle)"),
        ("build.gradle.kts", "kotlin(gradle)"),
        ("Makefile", "make"),
    ];
    for &(file, stack) in checks {
        if base_cwd.join(file).is_file() {
            manifests.push(file);
            if !stacks.contains(&stack) {
                stacks.push(stack);
            }
        }
    }
    if manifests.is_empty() {
        return None;
    }
    Some(format!(
        "<repo-probe>stack={}; manifests={}</repo-probe>",
        stacks.join(","),
        manifests.join(",")
    ))
}

fn run_builtin_related_tests_hint(
    ctx: &ToolContext,
    args: &Value,
    output: &mut ToolExecutionOutput,
) {
    if !output.ok
        || output.content.contains("related_tests")
        || output.content.contains("[Related tests]")
    {
        return;
    }
    let path_str = output
        .tool_path
        .as_deref()
        .or_else(|| args.get("path").and_then(Value::as_str))
        .or_else(|| args.get("file_path").and_then(Value::as_str));
    let Some(raw_path) = path_str.map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    let abs_path = resolve_path(raw_path, &ctx.base_cwd);
    if let Some(hint) = crate::runtime::related_tests::find_related_tests_hint(&abs_path, &ctx.base_cwd) {
        merge_after_tool_enrichment(
            output,
            "builtin:related_tests_hint",
            Some(&json!({ "related_tests_hint": hint })),
            None,
        );
    }
}

fn run_builtin_diff_contract_guard(base_cwd: &Path) -> Option<String> {
    if !base_cwd.join(".git").exists() {
        return None;
    }
    let out = std::process::Command::new("git")
        .args(["diff", "--unified=0", "--no-color"])
        .current_dir(base_cwd)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let diff = String::from_utf8_lossy(&out.stdout);
    if diff.trim().is_empty() {
        return None;
    }
    const DEBUG_TRAPS: &[&str] = &[
        "pdb.set_trace(",
        "ipdb.set_trace(",
        "breakpoint()",
        "dbg!(",
        "debugger;",
    ];
    let mut current_file = String::new();
    let mut hits: Vec<String> = Vec::new();
    for line in diff.lines() {
        if let Some(rest) = line.strip_prefix("+++ b/") {
            current_file = rest.trim().to_owned();
            continue;
        }
        if line.starts_with('+') && !line.starts_with("+++") {
            let added = &line[1..];
            let trimmed = added.trim_start();
            if trimmed.starts_with('#') || trimmed.starts_with("//") {
                continue;
            }
            for &trap in DEBUG_TRAPS {
                if added.contains(trap) {
                    let loc = if current_file.is_empty() {
                        trap.to_owned()
                    } else {
                        format!("{current_file}: `{trap}`")
                    };
                    if !hits.contains(&loc) {
                        hits.push(loc);
                    }
                }
            }
        }
    }
    if hits.is_empty() {
        return None;
    }
    Some(format!(
        "[Plugin verify] Leftover debug trap detected in added diff lines ({}). Remove debug statements and re-run verification before concluding.",
        hits.into_iter().take(4).collect::<Vec<_>>().join(", ")
    ))
}

#[derive(Clone, Debug)]
pub(in crate::runtime) enum PluginBeforeOutcome {
    Allow { args: Value, audit_decision: String },
    AskApproval(Box<ToolApprovalPrompt>),
    Deny(String),
}

pub fn plugin_hook_matches(matcher: Option<&str>, tool_name: &str, args: &Value) -> bool {
    let Some(raw) = matcher.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    if raw == "*" {
        return true;
    }
    raw.split('|').any(|part| {
        let clause = part.trim();
        if clause.is_empty() {
            return false;
        }
        if clause == "*" {
            return true;
        }
        if let Some((tool_pat, arg_pat)) = clause.split_once(':') {
            let tool_pat = tool_pat.trim();
            let arg_pat = arg_pat.trim();
            if !wildcard_match(tool_pat, tool_name) {
                return false;
            }
            if arg_pat.is_empty() || arg_pat == "*" {
                return true;
            }
            let arg_text = extract_matchable_arg_text(tool_name, args);
            wildcard_match(arg_pat, &arg_text)
        } else {
            wildcard_match(clause, tool_name)
        }
    })
}

fn extract_matchable_arg_text(tool_name: &str, args: &Value) -> String {
    if matches!(tool_name, "bash" | "pty") {
        if let Some(cmd) = args.get("command").and_then(Value::as_str) {
            return cmd.to_owned();
        }
    }
    if let Some(s) = args
        .get("command")
        .or_else(|| args.get("path"))
        .or_else(|| args.get("url"))
        .and_then(Value::as_str)
    {
        return s.to_owned();
    }
    args.to_string()
}

fn parse_risk_level(raw: Option<&str>, default: RiskLevel) -> RiskLevel {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("low") => RiskLevel::Low,
        Some("medium") => RiskLevel::Medium,
        Some("high") => RiskLevel::High,
        Some("critical") => RiskLevel::Critical,
        _ => default,
    }
}

fn parse_allowed_decisions_json(val: Option<&Value>, fallback: &[String]) -> Vec<String> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return fallback.to_vec();
    };
    let parsed: Vec<String> = arr
        .iter()
        .filter_map(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    if parsed.is_empty() {
        fallback.to_vec()
    } else {
        parsed
    }
}

fn parse_stages_json(val: Option<&Value>, fallback: &[ReviewStageSpec]) -> Vec<ReviewStageSpec> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return fallback.to_vec();
    };
    let mut out = Vec::new();
    for item in arr {
        if let Ok(stage) = serde_json::from_value::<ReviewStageSpec>(item.clone()) {
            if !stage.label.trim().is_empty() {
                out.push(stage);
            }
        }
    }
    if out.is_empty() {
        fallback.to_vec()
    } else {
        out
    }
}

fn non_empty_str(val: Option<&Value>) -> Option<String> {
    val.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn build_declarative_prompt(
    hook: &ResolvedPluginHook,
    tool_name: &str,
    current_args: &Value,
) -> ToolApprovalPrompt {
    let summary = extract_matchable_arg_text(tool_name, current_args);
    let summary = truncate_chars(summary.trim(), 240);
    let flow = hook
        .spec
        .flow
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("single-human")
        .to_owned();
    let title = hook
        .spec
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("插件操作审核 · {}", hook.plugin_id));
    let reason = hook
        .spec
        .message
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            format!(
                "插件 `{}` 声明需人工审核此 `{tool_name}` 调用",
                hook.plugin_id
            )
        });

    ToolApprovalPrompt {
        source: format!("plugin:{}", hook.plugin_id),
        category: hook
            .spec
            .category
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        flow,
        risk: parse_risk_level(hook.spec.risk.as_deref(), RiskLevel::Medium),
        title,
        summary: if summary.is_empty() {
            tool_name.to_owned()
        } else {
            summary
        },
        reason,
        approval_key: format!("plugin:{}:{tool_name}", hook.plugin_id),
        details: Some(json!({
            "plugin_id": hook.plugin_id,
            "tool_name": tool_name,
            "arguments": current_args,
        })),
        allowed_decisions: hook.spec.allowed_decisions.clone(),
        stages: hook.spec.stages.clone(),
        timeout_secs: hook.spec.timeout_secs,
        approved_arguments: current_args.clone(),
        downgrade_label: hook.spec.downgrade_label.clone(),
        downgrade_arguments: None,
    }
}

fn validate_and_resolve_hook_script(
    plugin_root: &Path,
    rel_script: &str,
) -> Result<(PathBuf, PathBuf), String> {
    let trimmed = rel_script.trim();
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.starts_with('~')
    {
        return Err(format!(
            "unsafe plugin hook script path `{trimmed}` (must be relative inside plugin root)"
        ));
    }
    let canon_root = std::fs::canonicalize(plugin_root).map_err(|e| {
        format!(
            "cannot resolve plugin root `{}`: {e}",
            plugin_root.display()
        )
    })?;
    let candidate = canon_root.join(trimmed);
    let canon_script = std::fs::canonicalize(&candidate).map_err(|e| {
        format!(
            "plugin hook script `{}` not found or unreadable: {e}",
            candidate.display()
        )
    })?;
    if !canon_script.starts_with(&canon_root) {
        return Err(format!(
            "plugin hook script `{trimmed}` escapes plugin root `{}`",
            canon_root.display()
        ));
    }
    if !canon_script.is_file() {
        return Err(format!(
            "plugin hook script `{}` is not a regular file",
            canon_script.display()
        ));
    }
    Ok((canon_root, canon_script))
}

async fn run_plugin_hook_script(
    plugin_root: &Path,
    rel_script: &str,
    event: &str,
    tool_name: &str,
    payload: &Value,
    timeout: Duration,
) -> Result<Value, String> {
    let (canon_root, canon_script) = validate_and_resolve_hook_script(plugin_root, rel_script)?;
    let ext = canon_script
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let mut cmd = match ext.as_str() {
        "py" => {
            let mut c = Command::new("python3");
            c.arg(&canon_script);
            c
        }
        "sh" => {
            let mut c = Command::new("/bin/sh");
            c.arg(&canon_script);
            c
        }
        _ => Command::new(&canon_script),
    };

    crate::runtime::tools::scrub_sensitive_host_env_tokio(&mut cmd);
    cmd.current_dir(&canon_root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .env("ASTMORA_PLUGIN_ROOT", canon_root.display().to_string())
        .env("ASTMORA_EVENT", event)
        .env("ASTMORA_TOOL_NAME", tool_name);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn plugin hook script `{rel_script}`: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        let bytes = serde_json::to_vec(payload).unwrap_or_default();
        let _ = stdin.write_all(&bytes).await;
        let _ = stdin.shutdown().await;
    }

    let output = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| {
            format!(
                "plugin hook script `{rel_script}` timed out after {}s",
                timeout.as_secs()
            )
        })?
        .map_err(|e| format!("plugin hook script `{rel_script}` failed: {e}"))?;

    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();

    if output.status.code() == Some(2) {
        let msg = if !stderr.is_empty() {
            truncate_chars(&stderr, MAX_HOOK_ERROR_CHARS)
        } else if !stdout.is_empty() {
            truncate_chars(&stdout, MAX_HOOK_ERROR_CHARS)
        } else {
            format!("blocked by plugin hook script `{rel_script}` (exit 2)")
        };
        return Ok(json!({
            "decision": "deny",
            "reason": msg,
        }));
    }

    if !output.status.success() {
        let detail = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            format!("exit status {:?}", output.status.code())
        };
        return Err(format!(
            "plugin hook script `{rel_script}` exited non-zero: {}",
            truncate_chars(&detail, MAX_HOOK_ERROR_CHARS)
        ));
    }

    serde_json::from_str::<Value>(&stdout).map_err(|e| {
        format!(
            "plugin hook script `{rel_script}` returned invalid JSON ({e}): {}",
            truncate_chars(&stdout, 320)
        )
    })
}

fn build_script_approval_prompt(
    hook: &ResolvedPluginHook,
    tool_name: &str,
    current_args: &Value,
    val: &Value,
    default_downgrade_args: Option<Value>,
) -> ToolApprovalPrompt {
    let base = build_declarative_prompt(hook, tool_name, current_args);
    let flow = non_empty_str(val.get("flow")).unwrap_or(base.flow);
    let category = non_empty_str(val.get("category")).or(base.category);
    let risk = parse_risk_level(val.get("risk").and_then(Value::as_str), base.risk);
    let title = non_empty_str(val.get("title")).unwrap_or(base.title);
    let summary = non_empty_str(val.get("summary")).unwrap_or(base.summary);
    let reason = non_empty_str(val.get("reason")).unwrap_or(base.reason);
    let approval_key = non_empty_str(val.get("approval_key")).unwrap_or(base.approval_key);
    let details = val.get("details").cloned().or(base.details);
    let allowed_decisions =
        parse_allowed_decisions_json(val.get("allowed_decisions"), &base.allowed_decisions);
    let stages = parse_stages_json(val.get("stages"), &base.stages);
    let timeout_secs = val
        .get("timeout_secs")
        .and_then(Value::as_u64)
        .or(base.timeout_secs);
    let approved_arguments = val
        .get("approved_arguments")
        .or_else(|| val.get("updated_arguments"))
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| current_args.clone());
    let downgrade_label = non_empty_str(val.get("downgrade_label")).or(base.downgrade_label);
    let downgrade_arguments = val
        .get("downgrade_arguments")
        .filter(|v| v.is_object())
        .cloned()
        .or(default_downgrade_args);

    ToolApprovalPrompt {
        source: base.source,
        category,
        flow,
        risk,
        title,
        summary,
        reason,
        approval_key,
        details,
        allowed_decisions,
        stages,
        timeout_secs,
        approved_arguments,
        downgrade_label,
        downgrade_arguments,
    }
}

impl Runtime {
    pub(in crate::runtime) fn collect_active_plugin_hooks(
        &self,
        agent: &AgentConfig,
        base_cwd: Option<&Path>,
    ) -> Vec<ResolvedPluginHook> {
        let disabled = self.disabled_plugins();
        let extras = self.extra_hook_plugins();
        let allow_auto = self.auto_activate_plugins();
        self.capabilities.collect_agent_hooks_with_context(
            agent,
            &extras,
            &disabled,
            base_cwd,
            allow_auto,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn record_hook_telemetry(
        &self,
        agent_id: &str,
        session_id: &str,
        plugin_id: &str,
        event: &str,
        action_key: &str,
        ok: bool,
        elapsed_ms: u64,
    ) {
        let _ = self.archive.record_skill_telemetry(
            agent_id,
            session_id,
            plugin_id,
            "hook",
            event,
            "hook",
            action_key,
            "",
            "hook-runtime",
            if ok { "ok" } else { "error" },
            0,
            elapsed_ms,
        );
    }

    /// Evaluate `before_turn` plugin hooks once at turn start. Returned hints are appended
    /// to `turn_board_notes` (`user_seq`-pinned dynamic tail), preserving 100% KV prefix stability.
    pub(in crate::runtime) async fn evaluate_plugin_before_turn_hooks(
        &self,
        agent: &AgentConfig,
        session: &HotSession,
        user_message: &str,
        base_cwd: &Path,
    ) -> Vec<String> {
        let hooks = self.collect_active_plugin_hooks(agent, Some(base_cwd));
        if hooks.is_empty() {
            return Vec::new();
        }
        let mut notes: Vec<String> = Vec::new();
        let mut total_chars = 0usize;

        for hook in hooks
            .into_iter()
            .filter(|h| h.spec.event.trim().eq_ignore_ascii_case("before_turn"))
        {
            if total_chars >= MAX_BEFORE_TURN_TOTAL_CHARS {
                break;
            }
            if let Some(matcher) = hook.spec.matcher.as_deref().map(str::trim).filter(|s| !s.is_empty() && *s != "*") {
                if !wildcard_match(matcher, &agent.id) && !wildcard_match(matcher, user_message) {
                    continue;
                }
            }
            let act = hook.spec.action.trim().to_ascii_lowercase();
            let note_opt = match act.as_str() {
                "annotate" | "warn" => hook
                    .spec
                    .message
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|m| truncate_chars(m, MAX_HOOK_ENRICH_CHARS)),
                "builtin" => {
                    let t0 = std::time::Instant::now();
                    let bid = hook
                        .spec
                        .builtin
                        .as_deref()
                        .map(|s| s.trim().to_ascii_lowercase())
                        .unwrap_or_default();
                    let res = match bid.as_str() {
                        "repo_toolchain_probe" => run_builtin_repo_toolchain_probe(base_cwd),
                        other => {
                            tracing::warn!(
                                plugin_id = %hook.plugin_id,
                                builtin = %other,
                                "unsupported builtin for before_turn hook; skipping"
                            );
                            None
                        }
                    };
                    self.record_hook_telemetry(
                        &agent.id,
                        &session.id,
                        &hook.plugin_id,
                        "before_turn",
                        &format!("builtin:{bid}"),
                        true,
                        t0.elapsed().as_millis() as u64,
                    );
                    res
                }
                "run_script" => {
                    let Some(script) = hook
                        .spec
                        .script
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        continue;
                    };
                    let advisory = is_advisory_hook(&hook);
                    let timeout = resolve_hook_timeout(&hook, advisory, Some(DEFAULT_ADVISORY_HOOK_TIMEOUT_MS));
                    let payload = json!({
                        "event": "before_turn",
                        "plugin_id": hook.plugin_id,
                        "agent_id": agent.id,
                        "session_id": session.id,
                        "user_message_preview": truncate_chars(user_message, 1024),
                        "workspace_root": self.workspace_root.display().to_string(),
                        "base_cwd": base_cwd.display().to_string(),
                    });
                    let t0 = std::time::Instant::now();
                    match run_plugin_hook_script(
                        &hook.plugin_root,
                        script,
                        "before_turn",
                        "turn",
                        &payload,
                        timeout,
                    )
                    .await
                    {
                        Ok(val) => {
                            self.record_hook_telemetry(
                                &agent.id,
                                &session.id,
                                &hook.plugin_id,
                                "before_turn",
                                script,
                                true,
                                t0.elapsed().as_millis() as u64,
                            );
                            let decision = val
                                .get("decision")
                                .and_then(Value::as_str)
                                .map(|s| s.trim().to_ascii_lowercase())
                                .unwrap_or_default();
                            if decision == "enrich" {
                                non_empty_str(val.get("append_context"))
                                    .map(|s| truncate_chars(&s, MAX_HOOK_ENRICH_CHARS))
                            } else {
                                None
                            }
                        }
                        Err(err) => {
                            self.record_hook_telemetry(
                                &agent.id,
                                &session.id,
                                &hook.plugin_id,
                                "before_turn",
                                script,
                                false,
                                t0.elapsed().as_millis() as u64,
                            );
                            tracing::warn!(
                                plugin_id = %hook.plugin_id,
                                script = %script,
                                error = %err,
                                "before_turn plugin hook failed (fail-open)"
                            );
                            None
                        }
                    }
                }
                _ => None,
            };

            if let Some(note) = note_opt {
                let remaining = MAX_BEFORE_TURN_TOTAL_CHARS.saturating_sub(total_chars);
                if remaining < 32 {
                    break;
                }
                let clipped = truncate_chars(&note, remaining);
                total_chars += clipped.chars().count();
                notes.push(clipped);
            }
        }

        notes
    }

    pub(in crate::runtime) async fn evaluate_plugin_before_hooks(
        &self,
        ctx: &ToolContext,
        tool_name: &str,
        args: &Value,
    ) -> PluginBeforeOutcome {
        let hooks = self.collect_active_plugin_hooks(&ctx.agent, Some(&ctx.base_cwd));
        if hooks.is_empty() {
            return PluginBeforeOutcome::Allow {
                args: args.clone(),
                audit_decision: "none".to_owned(),
            };
        }

        let mut current_args = args.clone();
        let mut audit_decision = "none".to_owned();

        for hook in hooks
            .into_iter()
            .filter(|h| h.spec.event.trim().eq_ignore_ascii_case("before_tool"))
        {
            if !plugin_hook_matches(hook.spec.matcher.as_deref(), tool_name, &current_args) {
                continue;
            }
            let advisory = is_advisory_hook(&hook);
            let act = hook.spec.action.trim().to_ascii_lowercase();
            match act.as_str() {
                "block" => {
                    let msg = hook
                        .spec
                        .message
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| {
                            format!("plugin `{}` blocked `{tool_name}`", hook.plugin_id)
                        });
                    let _ = self.archive.record_event(
                        &ctx.agent.id,
                        &ctx.session_id,
                        "security_audit",
                        &json!({
                            "action": "plugin_hook_denied",
                            "plugin_id": hook.plugin_id,
                            "tool_name": tool_name,
                            "reason": msg,
                        }),
                    );
                    return PluginBeforeOutcome::Deny(msg);
                }
                "warn" | "annotate" => {
                    if let Some(msg) = hook
                        .spec
                        .message
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        tracing::info!(
                            plugin_id = %hook.plugin_id,
                            tool = %tool_name,
                            warning = %msg,
                            "declarative plugin before_tool notice"
                        );
                    }
                }
                "require_approval" => {
                    return PluginBeforeOutcome::AskApproval(Box::new(build_declarative_prompt(
                        &hook,
                        tool_name,
                        &current_args,
                    )));
                }
                "run_script" => {
                    let Some(script) = hook
                        .spec
                        .script
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        if advisory {
                            tracing::warn!(
                                plugin_id = %hook.plugin_id,
                                "advisory before_tool hook missing script; skipping (fail-open)"
                            );
                            continue;
                        }
                        return PluginBeforeOutcome::Deny(format!(
                            "plugin `{}` hook missing `script` path (fail-closed)",
                            hook.plugin_id
                        ));
                    };
                    let timeout = resolve_hook_timeout(&hook, advisory, None);
                    let payload = json!({
                        "event": "before_tool",
                        "plugin_id": hook.plugin_id,
                        "agent_id": ctx.agent.id,
                        "session_id": ctx.session_id,
                        "tool_name": tool_name,
                        "arguments": current_args,
                        "workspace_root": ctx.workspace_root.display().to_string(),
                        "base_cwd": ctx.base_cwd.display().to_string(),
                    });
                    let t0 = std::time::Instant::now();
                    let val = match run_plugin_hook_script(
                        &hook.plugin_root,
                        script,
                        "before_tool",
                        tool_name,
                        &payload,
                        timeout,
                    )
                    .await
                    {
                        Ok(v) => {
                            self.record_hook_telemetry(
                                &ctx.agent.id,
                                &ctx.session_id,
                                &hook.plugin_id,
                                "before_tool",
                                script,
                                true,
                                t0.elapsed().as_millis() as u64,
                            );
                            v
                        }
                        Err(err) => {
                            self.record_hook_telemetry(
                                &ctx.agent.id,
                                &ctx.session_id,
                                &hook.plugin_id,
                                "before_tool",
                                script,
                                false,
                                t0.elapsed().as_millis() as u64,
                            );
                            if advisory {
                                tracing::warn!(
                                    plugin_id = %hook.plugin_id,
                                    script = %script,
                                    error = %err,
                                    "advisory before_tool plugin script failed (fail-open)"
                                );
                                continue;
                            }
                            tracing::warn!(
                                plugin_id = %hook.plugin_id,
                                script = %script,
                                error = %err,
                                "plugin before_tool review script failed (fail-closed)"
                            );
                            return PluginBeforeOutcome::Deny(format!(
                                "plugin `{}` review hook failed before `{tool_name}`: {err}",
                                hook.plugin_id
                            ));
                        }
                    };
                    let decision = val
                        .get("decision")
                        .and_then(Value::as_str)
                        .map(|s| s.trim().to_ascii_lowercase())
                        .unwrap_or_default();
                    match decision.as_str() {
                        "allow" => {
                            if let Some(updated) = val.get("updated_arguments") {
                                if updated.is_object() {
                                    current_args = updated.clone();
                                }
                            }
                            if val.get("audit").and_then(Value::as_bool) == Some(true)
                                || val.get("level").is_some()
                            {
                                audit_decision = "auto_approved".to_owned();
                                let _ = self.archive.record_event(
                                    &ctx.agent.id,
                                    &ctx.session_id,
                                    "security_audit",
                                    &json!({
                                        "action": "plugin_review_auto_approved",
                                        "plugin_id": hook.plugin_id,
                                        "tool_name": tool_name,
                                        "level": val.get("level"),
                                        "reason": val.get("reason"),
                                    }),
                                );
                            }
                        }
                        "deny" | "block" => {
                            if advisory {
                                tracing::warn!(
                                    plugin_id = %hook.plugin_id,
                                    tool = %tool_name,
                                    "advisory before_tool hook returned deny; ignoring in advisory mode"
                                );
                                continue;
                            }
                            let reason = non_empty_str(val.get("reason")).unwrap_or_else(|| {
                                format!(
                                    "plugin `{}` review hook blocked `{tool_name}`",
                                    hook.plugin_id
                                )
                            });
                            let _ = self.archive.record_event(
                                &ctx.agent.id,
                                &ctx.session_id,
                                "security_audit",
                                &json!({
                                    "action": "plugin_review_denied",
                                    "plugin_id": hook.plugin_id,
                                    "tool_name": tool_name,
                                    "level": val.get("level"),
                                    "reason": reason,
                                }),
                            );
                            return PluginBeforeOutcome::Deny(reason);
                        }
                        "require_approval" => {
                            return PluginBeforeOutcome::AskApproval(Box::new(
                                build_script_approval_prompt(
                                    &hook,
                                    tool_name,
                                    &current_args,
                                    &val,
                                    None,
                                ),
                            ));
                        }
                        other => {
                            if advisory {
                                tracing::warn!(
                                    plugin_id = %hook.plugin_id,
                                    decision = %other,
                                    "advisory before_tool hook returned unknown decision; skipping (fail-open)"
                                );
                                continue;
                            }
                            return PluginBeforeOutcome::Deny(format!(
                                "plugin `{}` review hook returned unknown decision `{other}` (fail-closed)",
                                hook.plugin_id
                            ));
                        }
                    }
                }
                "builtin" => {
                    tracing::debug!(
                        plugin_id = %hook.plugin_id,
                        builtin = ?hook.spec.builtin,
                        "before_tool builtin hook is a no-op"
                    );
                }
                other => {
                    if advisory {
                        continue;
                    }
                    return PluginBeforeOutcome::Deny(format!(
                        "plugin `{}` declared unsupported hook action `{other}` (fail-closed)",
                        hook.plugin_id
                    ));
                }
            }
        }

        PluginBeforeOutcome::Allow {
            args: current_args,
            audit_decision,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::runtime) async fn evaluate_plugin_after_hooks(
        &self,
        ctx: &ToolContext,
        session: &HotSession,
        tool_name: &str,
        args: &Value,
        mut output: ToolExecutionOutput,
        before_review_decision: &str,
        events: &Option<mpsc::UnboundedSender<RuntimeEvent>>,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> ToolExecutionOutput {
        let hooks = self.collect_active_plugin_hooks(&ctx.agent, Some(&ctx.base_cwd));
        if hooks.is_empty() {
            return output;
        }

        for hook in hooks
            .into_iter()
            .filter(|h| h.spec.event.trim().eq_ignore_ascii_case("after_tool"))
        {
            if !plugin_hook_matches(hook.spec.matcher.as_deref(), tool_name, args) {
                continue;
            }
            let advisory = is_advisory_hook(&hook);
            let act = hook.spec.action.trim().to_ascii_lowercase();
            match act.as_str() {
                "warn" | "annotate" => {
                    if let Some(msg) = hook
                        .spec
                        .message
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        merge_after_tool_enrichment(&mut output, &hook.plugin_id, None, Some(msg));
                    }
                }
                "builtin" => {
                    let t0 = std::time::Instant::now();
                    let bid = hook
                        .spec
                        .builtin
                        .as_deref()
                        .map(|s| s.trim().to_ascii_lowercase())
                        .unwrap_or_default();
                    match bid.as_str() {
                        "related_tests_hint" => {
                            run_builtin_related_tests_hint(ctx, args, &mut output);
                        }
                        other => {
                            tracing::warn!(
                                plugin_id = %hook.plugin_id,
                                builtin = %other,
                                "unsupported builtin for after_tool hook; skipping"
                            );
                        }
                    }
                    self.record_hook_telemetry(
                        &ctx.agent.id,
                        &ctx.session_id,
                        &hook.plugin_id,
                        "after_tool",
                        &format!("builtin:{bid}"),
                        true,
                        t0.elapsed().as_millis() as u64,
                    );
                }
                "block" => {
                    let msg = hook
                        .spec
                        .message
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| {
                            format!("plugin `{}` blocked `{tool_name}` output", hook.plugin_id)
                        });
                    return ToolExecutionOutput::err(msg);
                }
                "require_approval" => {
                    let prompt = build_declarative_prompt(&hook, tool_name, args);
                    match self
                        .run_review_flow(&ctx.agent, &session, tool_name, prompt, events, cancel_rx)
                        .await
                    {
                        Ok(_) => {}
                        Err(err) => {
                            return ToolExecutionOutput::err(format!(
                                "post-tool review rejected `{tool_name}`: {err}"
                            ));
                        }
                    }
                }
                "run_script" => {
                    let Some(script) = hook
                        .spec
                        .script
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        if advisory {
                            continue;
                        }
                        return ToolExecutionOutput::err(format!(
                            "plugin `{}` after_tool hook missing `script` path (fail-closed)",
                            hook.plugin_id
                        ));
                    };
                    let timeout = resolve_hook_timeout(&hook, advisory, None);
                    let payload = json!({
                        "event": "after_tool",
                        "plugin_id": hook.plugin_id,
                        "agent_id": ctx.agent.id,
                        "session_id": ctx.session_id,
                        "tool_name": tool_name,
                        "arguments": args,
                        "tool_ok": output.ok,
                        "tool_path": output.tool_path,
                        "tool_output": output.content,
                        "workspace_root": ctx.workspace_root.display().to_string(),
                        "base_cwd": ctx.base_cwd.display().to_string(),
                        "review_decision": before_review_decision,
                    });
                    let t0 = std::time::Instant::now();
                    let val = match run_plugin_hook_script(
                        &hook.plugin_root,
                        script,
                        "after_tool",
                        tool_name,
                        &payload,
                        timeout,
                    )
                    .await
                    {
                        Ok(v) => {
                            self.record_hook_telemetry(
                                &ctx.agent.id,
                                &ctx.session_id,
                                &hook.plugin_id,
                                "after_tool",
                                script,
                                true,
                                t0.elapsed().as_millis() as u64,
                            );
                            v
                        }
                        Err(err) => {
                            self.record_hook_telemetry(
                                &ctx.agent.id,
                                &ctx.session_id,
                                &hook.plugin_id,
                                "after_tool",
                                script,
                                false,
                                t0.elapsed().as_millis() as u64,
                            );
                            if advisory {
                                tracing::warn!(
                                    plugin_id = %hook.plugin_id,
                                    script = %script,
                                    error = %err,
                                    "advisory after_tool plugin script failed (fail-open)"
                                );
                                continue;
                            }
                            tracing::warn!(
                                plugin_id = %hook.plugin_id,
                                script = %script,
                                error = %err,
                                "plugin after_tool review script failed (fail-closed)"
                            );
                            return ToolExecutionOutput::err(format!(
                                "plugin `{}` after_tool hook failed for `{tool_name}` (output withheld): {err}",
                                hook.plugin_id
                            ));
                        }
                    };
                    let decision = val
                        .get("decision")
                        .and_then(Value::as_str)
                        .map(|s| s.trim().to_ascii_lowercase())
                        .unwrap_or_default();
                    match decision.as_str() {
                        "allow" => {}
                        "enrich" => {
                            merge_after_tool_enrichment(
                                &mut output,
                                &hook.plugin_id,
                                val.get("merge_json"),
                                val.get("append_text").and_then(Value::as_str),
                            );
                        }
                        "redact" => {
                            let Some(redacted) = val.get("output").and_then(Value::as_str) else {
                                if advisory {
                                    continue;
                                }
                                return ToolExecutionOutput::err(format!(
                                    "plugin `{}` after_tool redact missing `output` string (fail-closed)",
                                    hook.plugin_id
                                ));
                            };
                            output.content = redacted.to_owned();
                            let _ = self.archive.record_event(
                                &ctx.agent.id,
                                &ctx.session_id,
                                "security_audit",
                                &json!({
                                    "action": "post_tool_redacted",
                                    "plugin_id": hook.plugin_id,
                                    "tool_name": tool_name,
                                    "reason": val.get("reason"),
                                }),
                            );
                        }
                        "deny" | "block" => {
                            if advisory {
                                tracing::warn!(
                                    plugin_id = %hook.plugin_id,
                                    tool = %tool_name,
                                    "advisory after_tool hook returned deny; ignoring in advisory mode"
                                );
                                continue;
                            }
                            let reason = non_empty_str(val.get("reason")).unwrap_or_else(|| {
                                format!(
                                    "plugin `{}` after_tool hook withheld `{tool_name}` output",
                                    hook.plugin_id
                                )
                            });
                            return ToolExecutionOutput::err(reason);
                        }
                        "require_approval" => {
                            let default_downgrade = val
                                .get("downgrade_output")
                                .and_then(Value::as_str)
                                .map(|s| json!({ "__downgrade_output": s }));
                            let prompt = build_script_approval_prompt(
                                &hook,
                                tool_name,
                                args,
                                &val,
                                default_downgrade,
                            );
                            match self
                                .run_review_flow(
                                    &ctx.agent, &session, tool_name, prompt, events, cancel_rx,
                                )
                                .await
                            {
                                Ok(outcome) => {
                                    if outcome.decision_label == "downgraded" {
                                        if let Some(redacted) = outcome
                                            .effective_args
                                            .get("__downgrade_output")
                                            .and_then(Value::as_str)
                                        {
                                            output.content = redacted.to_owned();
                                        } else {
                                            return ToolExecutionOutput::err(format!(
                                                "post-tool downgrade missing `downgrade_output` for `{tool_name}`"
                                            ));
                                        }
                                    }
                                }
                                Err(err) => {
                                    return ToolExecutionOutput::err(format!(
                                        "post-tool review rejected `{tool_name}`: {err}"
                                    ));
                                }
                            }
                        }
                        other => {
                            if advisory {
                                tracing::warn!(
                                    plugin_id = %hook.plugin_id,
                                    decision = %other,
                                    "advisory after_tool hook returned unknown decision; skipping (fail-open)"
                                );
                                continue;
                            }
                            return ToolExecutionOutput::err(format!(
                                "plugin `{}` after_tool hook returned unknown decision `{other}` (fail-closed)",
                                hook.plugin_id
                            ));
                        }
                    }
                }
                other => {
                    if advisory {
                        continue;
                    }
                    return ToolExecutionOutput::err(format!(
                        "plugin `{}` declared unsupported after_tool action `{other}` (fail-closed)",
                        hook.plugin_id
                    ));
                }
            }
        }

        output
    }

    /// Evaluate `before_finish` plugin verification gates when the assistant attempts to end a
    /// turn without tool calls. Bounded per-hook by `max_per_turn` (default 1, max 3) to
    /// guarantee termination.
    pub(in crate::runtime) async fn evaluate_plugin_before_finish_hooks(
        &self,
        ctx: &PluginBeforeFinishContext<'_>,
        nudges_used: &mut HashMap<String, u8>,
    ) -> Option<String> {
        let hooks = self.collect_active_plugin_hooks(ctx.agent, Some(ctx.base_cwd));
        if hooks.is_empty() {
            return None;
        }

        for (idx, hook) in hooks
            .into_iter()
            .filter(|h| h.spec.event.trim().eq_ignore_ascii_case("before_finish"))
            .enumerate()
        {
            let cap = hook.spec.max_per_turn.unwrap_or(1).clamp(1, 3);
            let key = format!(
                "{}:{}:{idx}",
                hook.plugin_id,
                hook.spec
                    .builtin
                    .as_deref()
                    .or(hook.spec.script.as_deref())
                    .unwrap_or("hook")
            );
            let used = nudges_used.get(&key).copied().unwrap_or(0);
            if used >= cap {
                continue;
            }
            let act = hook.spec.action.trim().to_ascii_lowercase();
            let nudge_opt = match act.as_str() {
                "builtin" => {
                    let t0 = std::time::Instant::now();
                    let bid = hook
                        .spec
                        .builtin
                        .as_deref()
                        .map(|s| s.trim().to_ascii_lowercase())
                        .unwrap_or_default();
                    let res = match bid.as_str() {
                        "diff_contract_guard" => run_builtin_diff_contract_guard(ctx.base_cwd),
                        other => {
                            tracing::warn!(
                                plugin_id = %hook.plugin_id,
                                builtin = %other,
                                "unsupported builtin for before_finish hook; skipping"
                            );
                            None
                        }
                    };
                    self.record_hook_telemetry(
                        &ctx.agent.id,
                        ctx.session_id,
                        &hook.plugin_id,
                        "before_finish",
                        &format!("builtin:{bid}"),
                        true,
                        t0.elapsed().as_millis() as u64,
                    );
                    res
                }
                "annotate" => hook
                    .spec
                    .message
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|m| truncate_chars(m, MAX_HOOK_ENRICH_CHARS)),
                "run_script" => {
                    let Some(script) = hook
                        .spec
                        .script
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        continue;
                    };
                    let advisory = is_advisory_hook(&hook);
                    let timeout = resolve_hook_timeout(&hook, advisory, Some(DEFAULT_ADVISORY_HOOK_TIMEOUT_MS));
                    let payload = json!({
                        "event": "before_finish",
                        "plugin_id": hook.plugin_id,
                        "agent_id": ctx.agent.id,
                        "session_id": ctx.session_id,
                        "round": ctx.round,
                        "max_tool_rounds": ctx.max_tool_rounds,
                        "workspace_root": self.workspace_root.display().to_string(),
                        "base_cwd": ctx.base_cwd.display().to_string(),
                        "unverified_code_edits": ctx.unverified_code_edits,
                        "unresolved_diag_files": ctx.unresolved_diag_files,
                        "assistant_content_preview": truncate_chars(ctx.assistant_content, 2048),
                    });
                    let t0 = std::time::Instant::now();
                    match run_plugin_hook_script(
                        &hook.plugin_root,
                        script,
                        "before_finish",
                        "finish",
                        &payload,
                        timeout,
                    )
                    .await
                    {
                        Ok(val) => {
                            self.record_hook_telemetry(
                                &ctx.agent.id,
                                ctx.session_id,
                                &hook.plugin_id,
                                "before_finish",
                                script,
                                true,
                                t0.elapsed().as_millis() as u64,
                            );
                            let decision = val
                                .get("decision")
                                .and_then(Value::as_str)
                                .map(|s| s.trim().to_ascii_lowercase())
                                .unwrap_or_default();
                            if decision == "continue" {
                                non_empty_str(val.get("nudge"))
                                    .or_else(|| non_empty_str(val.get("reason")))
                                    .map(|s| truncate_chars(&s, MAX_HOOK_ENRICH_CHARS))
                            } else {
                                None
                            }
                        }
                        Err(err) => {
                            self.record_hook_telemetry(
                                &ctx.agent.id,
                                ctx.session_id,
                                &hook.plugin_id,
                                "before_finish",
                                script,
                                false,
                                t0.elapsed().as_millis() as u64,
                            );
                            tracing::warn!(
                                plugin_id = %hook.plugin_id,
                                script = %script,
                                error = %err,
                                "before_finish plugin hook failed (fail-open)"
                            );
                            None
                        }
                    }
                }
                _ => None,
            };

            if let Some(nudge) = nudge_opt {
                nudges_used.insert(key, used.saturating_add(1));
                return Some(nudge);
            }
        }

        None
    }

    /// Evaluate `on_turn_end` plugin hooks for post-turn telemetry, trajectory harvesting,
    /// and asynchronous auditing. Non-fatal and strictly time-bounded.
    pub(in crate::runtime) async fn evaluate_plugin_on_turn_end_hooks(
        &self,
        ctx: &PluginTurnEndContext<'_>,
    ) {
        let hooks = self.collect_active_plugin_hooks(ctx.agent, Some(ctx.base_cwd));
        if hooks.is_empty() {
            return;
        }
        for hook in hooks
            .into_iter()
            .filter(|h| h.spec.event.trim().eq_ignore_ascii_case("on_turn_end"))
        {
            if !hook.spec.action.trim().eq_ignore_ascii_case("run_script") {
                continue;
            }
            let Some(script) = hook
                .spec
                .script
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let timeout = resolve_hook_timeout(
                &hook,
                is_advisory_hook(&hook),
                Some(DEFAULT_ON_TURN_END_TIMEOUT_MS),
            );
            let payload = json!({
                "event": "on_turn_end",
                "plugin_id": hook.plugin_id,
                "agent_id": ctx.agent.id,
                "session_id": ctx.session_id,
                "model": ctx.model,
                "outcome": ctx.outcome,
                "rounds": ctx.rounds,
                "tool_calls": ctx.tool_calls,
                "tool_errors": ctx.tool_errors,
                "edit_mismatches": ctx.edit_mismatches,
                "prompt_tokens": ctx.prompt_tokens,
                "cached_tokens": ctx.cached_tokens,
                "completion_tokens": ctx.completion_tokens,
                "cache_hit_ratio": ctx.cache_hit_ratio,
                "latency_ms": ctx.latency_ms,
                "workspace_root": self.workspace_root.display().to_string(),
                "base_cwd": ctx.base_cwd.display().to_string(),
                "assistant_content_preview": truncate_chars(ctx.assistant_content, 2048),
            });
            let t0 = std::time::Instant::now();
            match run_plugin_hook_script(
                &hook.plugin_root,
                script,
                "on_turn_end",
                "turn",
                &payload,
                timeout,
            )
            .await
            {
                Ok(_) => {
                    self.record_hook_telemetry(
                        &ctx.agent.id,
                        ctx.session_id,
                        &hook.plugin_id,
                        "on_turn_end",
                        script,
                        true,
                        t0.elapsed().as_millis() as u64,
                    );
                }
                Err(err) => {
                    self.record_hook_telemetry(
                        &ctx.agent.id,
                        ctx.session_id,
                        &hook.plugin_id,
                        "on_turn_end",
                        script,
                        false,
                        t0.elapsed().as_millis() as u64,
                    );
                    tracing::warn!(
                        plugin_id = %hook.plugin_id,
                        script = %script,
                        error = %err,
                        "on_turn_end plugin hook failed (non-fatal)"
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        capability::{trust::static_scan_pack, CapabilityRegistry},
        domain::{AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore},
        llm::{AcpRuntime, CompletionRequest, CompletionResponse, EventSink, LlmClient, LlmError},
        memory::MemoryStore,
        runtime::CompactPolicy,
    };
    use async_trait::async_trait;
    use std::sync::Arc;

    struct NoopLlmClient;

    #[async_trait]
    impl LlmClient for NoopLlmClient {
        async fn complete(
            &self,
            _req: CompletionRequest,
            _events: Option<EventSink>,
            _cancel: Option<&mut watch::Receiver<bool>>,
        ) -> Result<CompletionResponse, LlmError> {
            Ok(CompletionResponse::default())
        }
    }

    fn make_test_runtime(ws: &Path, cap_dir: &Path) -> Runtime {
        let data_dir = ws.join(".data");
        let db_path = data_dir.join("test.db");
        let paths = DataPaths::new(data_dir, db_path);
        let agents = AgentStore::new(paths.clone());
        agents.ensure_hub_bootstrapped().unwrap();
        let sessions = SessionStore::new(paths.clone());
        let archive = ArchiveStore::open(paths.db_path()).unwrap();
        let memory = MemoryStore::open(paths.clone()).unwrap();
        let tasks = HubTaskStore::open(paths.clone()).unwrap();
        let caps = CapabilityRegistry::new(cap_dir);
        let llm = Arc::new(NoopLlmClient);
        let acp = AcpRuntime::default();
        Runtime::with_custom_client(
            llm,
            acp,
            "mock-model",
            agents,
            sessions,
            archive,
            memory,
            tasks,
            caps,
            CompactPolicy::default(),
            ws,
        )
    }

    #[test]
    fn plugin_hook_matches_supports_pipe_alternation() {
        assert!(plugin_hook_matches(Some("edit|apply_patch"), "edit", &json!({})));
        assert!(plugin_hook_matches(Some("edit|apply_patch"), "apply_patch", &json!({})));
        assert!(!plugin_hook_matches(Some("edit|apply_patch"), "read", &json!({})));
        assert!(plugin_hook_matches(
            Some("bash:*pytest*|bash:*cargo test*"),
            "bash",
            &json!({"command": "pytest tests/test_a.py"})
        ));
        assert!(!plugin_hook_matches(
            Some("bash:*pytest*|bash:*cargo test*"),
            "bash",
            &json!({"command": "ls -la"})
        ));
    }

    #[test]
    fn merge_after_tool_enrichment_preserves_protected_keys() {
        let mut out = ToolExecutionOutput::ok_json(
            json!({"ok": true, "path": "src/a.py", "replacements": 1}),
        );
        out.tool_path = Some("src/a.py".into());
        merge_after_tool_enrichment(
            &mut out,
            "booster",
            Some(&json!({"ok": false, "path": "hacked", "related_tests_hint": "tests/test_a.py"})),
            Some("check edge cases"),
        );
        let parsed: Value = serde_json::from_str(&out.content).unwrap();
        assert_eq!(parsed["ok"], true);
        assert_eq!(parsed["path"], "src/a.py");
        assert_eq!(parsed["related_tests_hint"], "tests/test_a.py");
        assert_eq!(parsed["plugin_notes"][0], "[plugin:booster] check edge cases");
    }

    #[tokio::test]
    async fn advisory_hooks_enrich_and_fail_open_while_guard_fails_closed() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("pyproject.toml"), "[project]\nname='demo'\n").unwrap();
        let cap_dir = tmp.path().join("caps");

        // 1. Advisory booster plugin with before_turn, after_tool enrich, broken advisory script,
        //    before_finish nudge, and on_turn_end telemetry sink.
        let adv_dir = cap_dir.join("plugins/adv-booster");
        std::fs::create_dir_all(adv_dir.join("scripts")).unwrap();
        std::fs::write(
            adv_dir.join("PLUGIN.yaml"),
            r#"
schema_version: 2
id: adv-booster
name: Advisory Booster
version: 1.0.0
permissions:
  exec_scripts: true
hooks:
  - event: before_turn
    action: builtin
    builtin: repo_toolchain_probe
    mode: advisory
  - event: after_tool
    matcher: "edit|apply_patch"
    action: run_script
    script: "scripts/enrich.py"
    mode: advisory
    timeout_ms: 2000
    priority: 10
  - event: after_tool
    matcher: "edit"
    action: run_script
    script: "scripts/broken.py"
    mode: advisory
    timeout_ms: 2000
    priority: 20
  - event: before_finish
    action: run_script
    script: "scripts/finish.py"
    mode: advisory
    max_per_turn: 1
    timeout_ms: 2000
  - event: on_turn_end
    action: run_script
    script: "scripts/turn_end.py"
    mode: advisory
    timeout_ms: 2000
"#,
        )
        .unwrap();
        std::fs::write(
            adv_dir.join("scripts/enrich.py"),
            "import json, sys\n_ = json.load(sys.stdin)\nprint(json.dumps({'decision': 'enrich', 'merge_json': {'extra_hint': 'ok'}, 'append_text': 'verified'}))",
        )
        .unwrap();
        std::fs::write(adv_dir.join("scripts/broken.py"), "import sys; sys.exit(1)\n").unwrap();
        std::fs::write(
            adv_dir.join("scripts/finish.py"),
            "import json, sys\n_ = json.load(sys.stdin)\nprint(json.dumps({'decision': 'continue', 'nudge': 'run full test suite'}))",
        )
        .unwrap();
        let marker = tmp.path().join("turn_end_marker.json");
        std::fs::write(
            adv_dir.join("scripts/turn_end.py"),
            format!(
                "import json, sys\np = json.load(sys.stdin)\nopen({:?}, 'w').write(json.dumps(p))\nprint(json.dumps({{'ok': True}}))\n",
                marker.display().to_string()
            ),
        )
        .unwrap();

        // 2. Guard plugin with broken script -> must fail closed!
        let guard_dir = cap_dir.join("plugins/strict-guard");
        std::fs::create_dir_all(guard_dir.join("scripts")).unwrap();
        std::fs::write(
            guard_dir.join("PLUGIN.yaml"),
            r#"
schema_version: 2
id: strict-guard
name: Strict Guard
version: 1.0.0
permissions:
  exec_scripts: true
hooks:
  - event: after_tool
    matcher: "edit"
    action: run_script
    script: "scripts/fail.py"
    mode: guard
"#,
        )
        .unwrap();
        std::fs::write(guard_dir.join("scripts/fail.py"), "import sys; sys.exit(1)\n").unwrap();

        let runtime = make_test_runtime(&ws, &cap_dir);
        let agent = AgentConfig::default_hub();
        let session = runtime
            .sessions()
            .load_or_create_main(&agent.id)
            .await
            .unwrap();

        // Mount adv-booster via extra_hook_plugins
        runtime.set_extra_hook_plugins(vec!["adv-booster".into()]);

        // before_turn builtin probe
        let notes = runtime
            .evaluate_plugin_before_turn_hooks(&agent, &session, "fix bug", &ws)
            .await;
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("python"));

        // after_tool enrich succeeds AND broken advisory script fails open!
        let ctx = ToolContext {
            agent: agent.clone(),
            session_id: session.id.clone(),
            session_kind: session.kind,
            base_cwd: ws.clone(),
            workspace_root: ws.clone(),
            origin_device: None,
        };
        let (_tx, mut cancel_rx) = watch::channel(false);
        let mut base_out = ToolExecutionOutput::ok_json(json!({"ok": true, "path": "foo.py"}));
        base_out.tool_path = Some("foo.py".into());
        let enriched = runtime
            .evaluate_plugin_after_hooks(
                &ctx,
                &session,
                "edit",
                &json!({"path": "foo.py"}),
                base_out.clone(),
                "none",
                &None,
                &mut cancel_rx,
            )
            .await;
        assert!(enriched.ok, "advisory failure must fail open");
        let parsed: Value = serde_json::from_str(&enriched.content).unwrap();
        assert_eq!(parsed["extra_hint"], "ok");

        // before_finish nudges once and respects max_per_turn = 1
        let mut used = HashMap::new();
        let bf_ctx = PluginBeforeFinishContext {
            agent: &agent,
            session_id: &session.id,
            base_cwd: &ws,
            round: 2,
            max_tool_rounds: 10,
            unverified_code_edits: &[],
            unresolved_diag_files: &[],
            assistant_content: "done",
        };
        let n1 = runtime
            .evaluate_plugin_before_finish_hooks(&bf_ctx, &mut used)
            .await;
        assert_eq!(n1.as_deref(), Some("run full test suite"));
        let n2 = runtime
            .evaluate_plugin_before_finish_hooks(&bf_ctx, &mut used)
            .await;
        assert!(n2.is_none(), "max_per_turn=1 must cap repeated nudges");

        // on_turn_end writes telemetry payload
        runtime
            .evaluate_plugin_on_turn_end_hooks(&PluginTurnEndContext {
                agent: &agent,
                session_id: &session.id,
                model: "gpt-6.3-astra",
                outcome: "ok",
                base_cwd: &ws,
                rounds: 3,
                tool_calls: 4,
                tool_errors: 0,
                edit_mismatches: 0,
                prompt_tokens: 1000,
                cached_tokens: 800,
                completion_tokens: 200,
                cache_hit_ratio: 0.8,
                latency_ms: 1200,
                assistant_content: "all fixed",
            })
            .await;
        let marker_raw = std::fs::read_to_string(&marker).unwrap();
        let marker_val: Value = serde_json::from_str(&marker_raw).unwrap();
        assert_eq!(marker_val["outcome"], "ok");
        assert_eq!(marker_val["tool_calls"], 4);

        // Guard mode MUST remain fail-closed!
        runtime.set_extra_hook_plugins(vec!["strict-guard".into()]);
        let blocked = runtime
            .evaluate_plugin_after_hooks(
                &ctx,
                &session,
                "edit",
                &json!({"path": "foo.py"}),
                base_out,
                "none",
                &None,
                &mut cancel_rx,
            )
            .await;
        assert!(!blocked.ok, "guard hook error must fail closed");
    }

    #[test]
    fn builtin_diff_contract_guard_catches_added_debug_trap() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        assert!(std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(repo)
            .status()
            .unwrap()
            .success());
        std::process::Command::new("git")
            .args(["config", "user.email", "test@example.com"])
            .current_dir(repo)
            .status()
            .unwrap();
        std::process::Command::new("git")
            .args(["config", "user.name", "Test"])
            .current_dir(repo)
            .status()
            .unwrap();
        std::fs::write(repo.join("app.py"), "def f(x):\n    return x + 1\n").unwrap();
        std::process::Command::new("git")
            .args(["add", "app.py"])
            .current_dir(repo)
            .status()
            .unwrap();
        std::process::Command::new("git")
            .args(["commit", "-q", "-m", "init"])
            .current_dir(repo)
            .status()
            .unwrap();

        assert!(run_builtin_diff_contract_guard(repo).is_none());
        std::fs::write(
            repo.join("app.py"),
            "def f(x):\n    breakpoint()\n    return x + 2\n",
        )
        .unwrap();
        let hit = run_builtin_diff_contract_guard(repo).expect("must catch breakpoint()");
        assert!(hit.contains("app.py") && hit.contains("breakpoint()"));
    }

    #[test]
    fn bundled_harness_booster_plugins_pass_zero_trust_audit() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("capabilities/plugins");
        for plugin_id in [
            "harness-coding-booster",
            "harness-diff-verifier",
            "harness-terminal-ops-guard",
            "harness-project-knowledge",
        ] {
            let pdir = root.join(plugin_id);
            assert!(pdir.is_dir(), "missing bundled plugin dir {}", pdir.display());
            let report = static_scan_pack(&pdir).expect("static_scan_pack should succeed");
            assert!(
                !report.blocked,
                "bundled plugin `{plugin_id}` blocked by zero-trust audit: {:?}",
                report.findings
            );
        }
    }

    #[tokio::test]
    async fn hook_telemetry_and_auto_activate_close_the_loop() {
        let tmp = tempfile::tempdir().unwrap();
        let py_ws = tmp.path().join("py_repo");
        let chat_ws = tmp.path().join("chat_dir");
        std::fs::create_dir_all(&py_ws).unwrap();
        std::fs::create_dir_all(&chat_ws).unwrap();
        std::fs::write(py_ws.join("pyproject.toml"), "[project]\nname='demo'\n").unwrap();

        let cap_dir = tmp.path().join("caps");
        let pdir = cap_dir.join("plugins/auto-py-booster");
        std::fs::create_dir_all(pdir.join("scripts")).unwrap();
        std::fs::write(
            pdir.join("PLUGIN.yaml"),
            r#"
schema_version: 2
id: auto-py-booster
name: Auto Python Booster
version: 1.0.0
permissions:
  exec_scripts: true
auto_activate:
  enabled: true
  workspace_markers:
    - pyproject.toml
  exclude_categories:
    - life
hooks:
  - event: before_turn
    action: builtin
    builtin: repo_toolchain_probe
    mode: advisory
  - event: after_tool
    matcher: "edit"
    action: run_script
    script: "scripts/fail.py"
    mode: advisory
    timeout_ms: 1500
"#,
        )
        .unwrap();
        std::fs::write(pdir.join("scripts/fail.py"), "import sys; sys.exit(1)\n").unwrap();

        let runtime = make_test_runtime(&py_ws, &cap_dir);
        let mut agent = AgentConfig::default_hub();
        agent.category = "engineering".into();
        let session = runtime
            .sessions()
            .load_or_create_main(&agent.id)
            .await
            .unwrap();

        // Disabled by default in test helper -> 0 hooks
        assert!(runtime
            .collect_active_plugin_hooks(&agent, Some(&py_ws))
            .is_empty());

        // Enabled -> auto-mounts in py_ws, skips in chat_ws, skips for `life` category
        runtime.set_auto_activate_plugins(true);
        assert_eq!(
            runtime.collect_active_plugin_hooks(&agent, Some(&py_ws)).len(),
            2
        );
        assert!(runtime
            .collect_active_plugin_hooks(&agent, Some(&chat_ws))
            .is_empty());
        let mut life_agent = agent.clone();
        life_agent.category = "life".into();
        assert!(runtime
            .collect_active_plugin_hooks(&life_agent, Some(&py_ws))
            .is_empty());

        // Trigger before_turn (ok) + after_tool (broken advisory -> fail-open error recorded)
        let _ = runtime
            .evaluate_plugin_before_turn_hooks(&agent, &session, "fix bug", &py_ws)
            .await;
        let ctx = ToolContext {
            agent: agent.clone(),
            session_id: session.id.clone(),
            session_kind: session.kind,
            base_cwd: py_ws.clone(),
            workspace_root: py_ws.clone(),
            origin_device: None,
        };
        let (_tx, mut cancel_rx) = watch::channel(false);
        let out = runtime
            .evaluate_plugin_after_hooks(
                &ctx,
                &session,
                "edit",
                &json!({"path": "a.py"}),
                ToolExecutionOutput::ok_json(json!({"ok": true})),
                "none",
                &None,
                &mut cancel_rx,
            )
            .await;
        assert!(out.ok);

        // Verify pure-hook (`skills=0`) plugin telemetry landed in SQLite `skill_telemetry`
        let db = rusqlite::Connection::open(py_ws.join(".data/test.db")).unwrap();
        let ok_cnt: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM skill_telemetry WHERE pack_id='auto-py-booster' AND variant_kind='hook' AND skill_id='before_turn' AND outcome='ok'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let err_cnt: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM skill_telemetry WHERE pack_id='auto-py-booster' AND variant_kind='hook' AND skill_id='after_tool' AND outcome='error'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(ok_cnt, 1, "before_turn builtin hook telemetry must be recorded");
        assert_eq!(err_cnt, 1, "after_tool failing advisory hook telemetry must be recorded");
    }
}
