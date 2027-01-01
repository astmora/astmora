use serde_json::{json, Value};

use crate::domain::NewFrictionEvent;

/// High-level intent of a user turn inferred deterministically at 0-Token cost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnIntent {
    /// Read-only investigation, database/log inspection, diagnosis, design Q&A, status check, or code review.
    InvestigateOrQuery,
    /// Explicit code modification, bug fix, feature implementation, refactoring, or patch/commit task.
    ImplementOrFix,
    /// Ambiguous or general conversation.
    General,
}

/// Deterministic, 0-Token turn intent classifier used by `SteeringPolicy` so read-only
/// troubleshooting/query turns are NEVER falsely scolded for "zero file edits".
pub fn classify_turn_intent(user_text: &str) -> TurnIntent {
    let trimmed = user_text.trim();
    if trimmed.is_empty() {
        return TurnIntent::General;
    }
    let lower = trimmed.to_ascii_lowercase();

    // Hard read-only overrides always win even if the message discusses a bug or future fix.
    const READ_ONLY_OVERRIDES: &[&str] = &[
        "不要改",
        "先别改",
        "别改代码",
        "先不要改",
        "不要修改",
        "只查",
        "只看",
        "先查",
        "先看看",
        "先分析",
        "先排查",
        "先不要动",
        "do not modify",
        "don't modify",
        "do not edit",
        "don't edit",
        "read-only",
        "read only",
        "just investigate",
        "only inspect",
        "without editing",
        "without changing",
    ];
    if READ_ONLY_OVERRIDES.iter().any(|k| lower.contains(k)) {
        return TurnIntent::InvestigateOrQuery;
    }

    const IMPLEMENT_SIGNALS: &[&str] = &[
        "修改",
        "改一下",
        "改掉",
        "修复",
        "修一下",
        "修掉",
        "写一个",
        "写个",
        "实现",
        "新增",
        "添加",
        "重构",
        "补单测",
        "补测试",
        "加测试",
        "提交",
        "落盘",
        "改代码",
        "改完",
        "动工",
        "开始做",
        "帮我写",
        "帮我改",
        "帮我修",
        "implement",
        "fix the bug",
        "fix this",
        "fix bug",
        "patch",
        "refactor",
        "add support",
        "add feature",
        "write a ",
        "write tests",
        "edit the",
        "modify the",
        "update the code",
        "create a ",
        "build a ",
        "apply_patch",
    ];
    const INVESTIGATE_SIGNALS: &[&str] = &[
        "查一下",
        "查查",
        "查询",
        "查库",
        "查下",
        "看下",
        "看看",
        "排查",
        "分析",
        "为什么",
        "怎么回事",
        "什么原因",
        "原因是什么",
        "对不对",
        "做的对吗",
        "符合预期",
        "状态",
        "进度",
        "统计",
        "评估",
        "对比",
        "设计一下",
        "先设计",
        "能不能",
        "可以吗",
        "解释",
        "追踪",
        "核查",
        "核对",
        "复盘",
        "看看代码",
        "数据库",
        "sql",
        "investigate",
        "diagnose",
        "explain",
        "analyze",
        "analyse",
        "why is",
        "why does",
        "what happened",
        "what caused",
        "check why",
        "check the",
        "inspect",
        "query",
        "status",
        "review",
        "audit",
        "summarize",
        "summarise",
        "root cause",
    ];

    let has_implement = IMPLEMENT_SIGNALS.iter().any(|k| lower.contains(k));
    let has_investigate = INVESTIGATE_SIGNALS.iter().any(|k| lower.contains(k));

    if has_implement && !has_investigate {
        return TurnIntent::ImplementOrFix;
    }
    if has_investigate && !has_implement {
        return TurnIntent::InvestigateOrQuery;
    }
    if has_implement && has_investigate {
        // Look at whether an explicit action/fix request dominates (e.g., "排查并修复" / "investigate and fix")
        // vs pure analysis of a bug (e.g., "查一下为什么报错，怎么回事").
        const READ_ONLY_GUARDS: &[&str] = &[
            "只读",
            "不要改",
            "不改代码",
            "别改",
            "不要修改",
            "read-only",
            "read only",
            "do not modify",
            "don't modify",
        ];
        if READ_ONLY_GUARDS.iter().any(|k| lower.contains(k)) {
            return TurnIntent::InvestigateOrQuery;
        }
        const ACTION_CONJUNCTIONS: &[&str] = &[
            "并修复",
            "并修改",
            "顺便修",
            "直接修",
            "直接改",
            "修好",
            "改好",
            "要改代码就改",
            "改代码",
            "调教",
            "and fix",
            "and patch",
            "and implement",
            "then fix",
            "then edit",
            "fix the",
            "fix this",
        ];
        if ACTION_CONJUNCTIONS.iter().any(|k| lower.contains(k)) {
            return TurnIntent::ImplementOrFix;
        }
        return TurnIntent::InvestigateOrQuery;
    }

    TurnIntent::General
}

/// Evaluate whether an edit-focus nudge should be injected at `round`.
///
/// Hard invariant: `TurnIntent::InvestigateOrQuery` NEVER receives an "apply_patch / edit files"
/// nudge, preventing false-positive scolding on pure DB/log troubleshooting sessions.
///
/// `agent_category` is the agent's effective domain category (e.g. `engineering`, `product`).
/// Non-coding walkthrough roles (product/office/media/creative/life/meta/general) are exempt
/// from the edit nudge entirely: their job is inspecting UIs and answering questions, so
/// "zero file edits" is normal and the nudge is a false positive.
pub fn evaluate_focus_nudge(
    intent: TurnIntent,
    round: usize,
    has_edit_or_delegation: bool,
    agent_category: &str,
) -> Option<&'static str> {
    if has_edit_or_delegation {
        return None;
    }
    if intent == TurnIntent::InvestigateOrQuery {
        return None;
    }
    if is_non_coding_walkthrough_category(agent_category) {
        return None;
    }
    // Only nudge explicit ImplementOrFix turns at rounds 8 & 13 (0-indexed 7 & 12),
    // and General turns only at round 13 if they appear stuck without edits.
    match (intent, round) {
        (TurnIntent::ImplementOrFix, 7) => Some(
            "[System focus] You have spent 8 rounds inspecting without editing any files yet. Keep reasoning brief: apply your targeted edit with `apply_patch` or `edit`, then run the requested tests via `bash`.",
        ),
        (TurnIntent::ImplementOrFix, 12) => Some(
            "[System focus] Still zero edits after 13 rounds. Stop inspecting git log, changelogs, or unrelated files—apply your best targeted edit with `apply_patch` or `edit` now and run the requested tests.",
        ),
        _ => None,
    }
}

/// Non-coding agent categories that never receive "apply your edit" focus nudges.
/// `engineering` / `operations` / `data` remain nudge-eligible: engineering work is expected to
/// produce file edits, while ops/data agents may run scripts or data pipelines that mutate
/// workspaces and can still legitimately stall on inspection.
pub fn is_non_coding_walkthrough_category(category: &str) -> bool {
    let cat = category.trim().to_ascii_lowercase();
    matches!(
        cat.as_str(),
        "product" | "office" | "media" | "creative" | "life" | "meta" | "general"
    )
}

/// Heuristic detector for exploratory / cold-start discovery shell commands
/// (`--help`, `which`, `command -v`, `list`, `SHOW TABLES`, `information_schema`, `DESCRIBE`).
pub fn is_discovery_bash_command(command: &str) -> bool {
    let low = command.trim().to_ascii_lowercase();
    if low.is_empty() {
        return false;
    }
    const MARKERS: &[&str] = &[
        " --help",
        " -h",
        " help",
        "which ",
        "command -v",
        "type -a",
        "information_schema",
        "show tables",
        "show databases",
        "show columns",
        "show create table",
        "describe ",
        "desc ",
        "asset list",
        "assets list",
        " list",
        "ls -la",
        "find . -maxdepth",
    ];
    MARKERS.iter().any(|m| low.contains(m))
        || low.ends_with("help")
        || low.ends_with("--help")
        || low.ends_with("list")
}

/// Heuristic detector for read-only shell commands (DB queries, grep/ls/git log, linkctl sql).
pub fn is_readonly_bash_command(command: &str) -> bool {
    let low = command.trim().to_ascii_lowercase();
    if low.is_empty() {
        return false;
    }
    const MUTATING: &[&str] = &[
        "rm ",
        "mv ",
        "cp ",
        "git commit",
        "git push",
        "git checkout",
        "git reset",
        "cargo build",
        "cargo test",
        "mvn ",
        "npm ",
        "pnpm ",
        "pytest",
        "insert into",
        "update ",
        "delete from",
        "alter table",
        "drop table",
        " > ",
        " >> ",
    ];
    !MUTATING.iter().any(|m| low.contains(m))
}

/// Detects single-purpose read-only file-search or file-read shell commands (`grep`/`rg`/`sed -n`/
/// `cat`/`head`/`tail`/`find`/`ls`) that should instead use batched native `grep`/`glob`/`read`/
/// `symbols` tools (which Astmora executes concurrently in milliseconds without burning serial LLM
/// rounds). Explicitly excludes build/test/vcs/runtime commands (`mvn`, `cargo`, `git`, `pytest`,
/// `npm`, `python`, `node`, `java`, `curl`, `docker`, etc.).
pub fn is_file_inspect_bash_command(command: &str) -> bool {
    let low = command.trim().to_ascii_lowercase();
    if low.is_empty() || !is_readonly_bash_command(&low) {
        return false;
    }
    const NON_INSPECT_BINS: &[&str] = &[
        "mvn",
        "mvn.cmd",
        "mvnw",
        "gradle",
        "gradlew",
        "cargo",
        "rustc",
        "git",
        "pytest",
        "npm",
        "pnpm",
        "yarn",
        "python",
        "python3",
        "node",
        "java",
        "javac",
        "docker",
        "kubectl",
        "systemctl",
        "curl",
        "wget",
        "ssh",
        "mysql",
        "psql",
        "redis-cli",
        "astmora",
        "openssl",
    ];
    const INSPECT_BINS: &[&str] = &[
        "grep", "rg", "egrep", "fgrep", "sed", "cat", "head", "tail", "find", "wc", "awk", "nl",
    ];

    let mut saw_inspect = false;
    // Split on shell command/pipeline separators (`&&`, `||`, `;`, `|`, `\n`) and inspect each
    // command's executable token so flags like `--include=*.java .` never false-match `java`.
    for raw_seg in low.split(|c| matches!(c, ';' | '|' | '&' | '\n')) {
        let seg = raw_seg.trim();
        if seg.is_empty() {
            continue;
        }
        // Skip leading env assignments (`FOO=bar ...`) and shell keywords (`for`, `do`, `then`),
        // respecting quoted executable paths with spaces (e.g. `"/c/Program Files/.../mvn"`).
        let mut rest = seg;
        let mut first_bin: Option<&str> = None;
        while !rest.is_empty() {
            rest = rest.trim_start();
            if rest.is_empty() {
                break;
            }
            let (tok, after) = if let Some(q) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') {
                let tail = &rest[q.len_utf8()..];
                if let Some(end) = tail.find(q) {
                    (&tail[..end], &tail[end + q.len_utf8()..])
                } else {
                    (tail, "")
                }
            } else {
                let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
                (&rest[..end], &rest[end..])
            };
            rest = after;
            if tok.contains('=') && !tok.starts_with('-') && !tok.contains('/') && !tok.contains('\\') {
                continue;
            }
            if matches!(tok, "do" | "then" | "else" | "if" | "for" | "in" | "time" | "env") {
                continue;
            }
            let cleaned = tok.trim_matches(|c| matches!(c, '"' | '\'' | '(' | ')'));
            let basename = cleaned.rsplit(['/', '\\']).next().unwrap_or(cleaned);
            first_bin = Some(basename);
            break;
        }
        let Some(bin) = first_bin else {
            continue;
        };
        if NON_INSPECT_BINS.contains(&bin) {
            return false;
        }
        if INSPECT_BINS.contains(&bin) {
            saw_inspect = true;
        }
    }
    saw_inspect
}

/// Per-turn 0-Token friction tracker accumulating concrete inefficiency & harness defect signals.
#[derive(Clone, Debug, Default)]
pub struct TurnFrictionTracker {
    pub intent: Option<TurnIntent>,
    pub discovery_bash_calls: usize,
    pub discovery_samples: Vec<String>,
    pub consecutive_slow_ro_bash: usize,
    pub max_consecutive_slow_ro_bash: usize,
    pub total_slow_ro_bash_ms: u64,
    pub consecutive_serial_inspect_bash: usize,
    pub max_consecutive_serial_inspect_bash: usize,
    /// Cumulative count of single-tool `bash` file-inspect calls this turn.
    /// Never reset by interleaved native `read`/`grep` calls (closes the streak-reset blind spot).
    pub total_serial_inspect_bash: usize,
    pub cumulative_inspect_bash_nudge_fired: bool,
    pub serial_bash_nudges_fired: u8,
    pub steering_nudges_fired: usize,
    pub had_file_edits: bool,
    pub had_delegation: bool,
}

impl TurnFrictionTracker {
    pub fn new(intent: TurnIntent) -> Self {
        Self {
            intent: Some(intent),
            ..Default::default()
        }
    }

    pub fn observe_tool_call(
        &mut self,
        tool_name: &str,
        args: &Value,
        duration_ms: u64,
        batch_len: usize,
    ) {
        if matches!(tool_name, "write" | "edit" | "apply_patch") {
            self.had_file_edits = true;
        }
        if tool_name == "session_open" {
            self.had_delegation = true;
        }
        if tool_name == "bash" {
            let cmd = args
                .get("command")
                .or_else(|| args.get("cmd"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if is_discovery_bash_command(cmd) {
                self.discovery_bash_calls += 1;
                if self.discovery_samples.len() < 4 {
                    let snippet: String = cmd.trim().chars().take(100).collect();
                    self.discovery_samples.push(snippet);
                }
            }
            if batch_len == 1 && is_file_inspect_bash_command(cmd) {
                self.consecutive_serial_inspect_bash += 1;
                self.total_serial_inspect_bash += 1;
                if self.consecutive_serial_inspect_bash > self.max_consecutive_serial_inspect_bash
                {
                    self.max_consecutive_serial_inspect_bash = self.consecutive_serial_inspect_bash;
                }
            } else {
                self.consecutive_serial_inspect_bash = 0;
            }
            if batch_len == 1 && duration_ms >= 2_000 && is_readonly_bash_command(cmd) {
                self.consecutive_slow_ro_bash += 1;
                self.total_slow_ro_bash_ms = self.total_slow_ro_bash_ms.saturating_add(duration_ms);
                if self.consecutive_slow_ro_bash > self.max_consecutive_slow_ro_bash {
                    self.max_consecutive_slow_ro_bash = self.consecutive_slow_ro_bash;
                }
            } else {
                self.consecutive_slow_ro_bash = 0;
            }
        } else {
            self.consecutive_slow_ro_bash = 0;
            self.consecutive_serial_inspect_bash = 0;
        }
    }

    /// Runtime anti-serial-bash steering nudge: fires at most twice per turn (at consecutive streak
    /// 2 and streak 6) — or once at cumulative 8 interleaved inspect-bash calls — when a coding
    /// agent repeatedly burns serial LLM rounds on single-tool `bash(grep/sed/cat/find)` calls
    /// instead of batching parallel native `read`/`grep`/`symbols`/`glob`.
    pub fn evaluate_serial_bash_nudge(&mut self, agent_category: &str) -> Option<&'static str> {
        if is_non_coding_walkthrough_category(agent_category) {
            return None;
        }
        if self.serial_bash_nudges_fired == 0
            && !self.cumulative_inspect_bash_nudge_fired
            && self.consecutive_serial_inspect_bash >= 2
        {
            self.serial_bash_nudges_fired = 1;
            return Some(
                "[System efficiency] You ran 2 consecutive single-tool `bash` file-search/read calls (grep/sed/cat/find). Each serial round costs ~4-5s of LLM latency and consumes round budget. Switch to native `read`/`grep`/`symbols` and BATCH 3-8 independent calls in ONE round (executed concurrently in milliseconds). Reserve `bash` for builds, tests, and `git`.",
            );
        }
        if (self.serial_bash_nudges_fired == 1
            || (self.cumulative_inspect_bash_nudge_fired && self.serial_bash_nudges_fired < 2))
            && self.consecutive_serial_inspect_bash >= 6
        {
            self.serial_bash_nudges_fired = 2;
            return Some(
                "[System efficiency] Still running serial single-tool `bash` read/search calls (6 in a row). STOP using `bash` for `sed`/`grep`/`cat`/`find`: emit parallel native `read`/`grep`/`symbols` batches or start applying edits with `apply_patch`/`edit` now so you stay well within time budget.",
            );
        }
        // Cumulative (interleaved) blind spot: alternating bash(grep/sed/cat) with native
        // `read`/`grep` keeps resetting the consecutive streak, so the 2/6 streak nudges never
        // fire even though the agent is still paying serial round latency. Nudge once when the
        // cumulative inspect-bash count reaches 8 and no streak nudge has already fired.
        if !self.cumulative_inspect_bash_nudge_fired
            && self.serial_bash_nudges_fired == 0
            && self.total_serial_inspect_bash >= 8
        {
            self.cumulative_inspect_bash_nudge_fired = true;
            return Some(
                "[System efficiency] 8 single-tool `bash` file-search/read calls this turn (grep/sed/cat/find), mostly interleaved with other tools. Interleaving does not remove the cost: each serial round burns ~4-5s of latency. Batch independent `read(path, start_line, end_line)` / `grep` / `symbols` / `glob` calls 3-8 at a time in ONE round, and reserve `bash` for builds, tests, and `git`.",
            );
        }
        None
    }

    pub fn observe_steering_nudge(&mut self) {
        self.steering_nudges_fired += 1;
    }

    /// Finalize turn signals into structured friction events ready for SQLite `session_friction_events`.
    pub fn build_events(
        &self,
        agent_id: &str,
        session_id: &str,
        turn_span_id: &str,
        tool_errors: usize,
        doom_loop_hits: usize,
    ) -> Vec<NewFrictionEvent> {
        let mut out = Vec::new();

        if self.steering_nudges_fired > 0 && !self.had_file_edits && !self.had_delegation {
            out.push(NewFrictionEvent {
                agent_id: agent_id.to_owned(),
                session_id: session_id.to_owned(),
                turn_span_id: turn_span_id.to_owned(),
                kind: "false_positive_nudge".to_owned(),
                severity: "high".to_owned(),
                count: self.steering_nudges_fired as i64,
                detail: json!({
                    "intent": format!("{:?}", self.intent),
                    "steering_nudges_fired": self.steering_nudges_fired,
                }),
            });
        }

        if self.discovery_bash_calls >= 4 {
            out.push(NewFrictionEvent {
                agent_id: agent_id.to_owned(),
                session_id: session_id.to_owned(),
                turn_span_id: turn_span_id.to_owned(),
                kind: "cold_discovery_tax".to_owned(),
                severity: "medium".to_owned(),
                count: self.discovery_bash_calls as i64,
                detail: json!({
                    "discovery_bash_calls": self.discovery_bash_calls,
                    "samples": self.discovery_samples,
                }),
            });
        }

        if self.max_consecutive_slow_ro_bash >= 5 {
            out.push(NewFrictionEvent {
                agent_id: agent_id.to_owned(),
                session_id: session_id.to_owned(),
                turn_span_id: turn_span_id.to_owned(),
                kind: "serial_slow_chain".to_owned(),
                severity: "medium".to_owned(),
                count: self.max_consecutive_slow_ro_bash as i64,
                detail: json!({
                    "max_consecutive_slow_ro_bash": self.max_consecutive_slow_ro_bash,
                    "total_slow_ro_bash_ms": self.total_slow_ro_bash_ms,
                }),
            });
        }

        if self.max_consecutive_serial_inspect_bash >= 4 {
            out.push(NewFrictionEvent {
                agent_id: agent_id.to_owned(),
                session_id: session_id.to_owned(),
                turn_span_id: turn_span_id.to_owned(),
                kind: "serial_bash_inspect".to_owned(),
                severity: "medium".to_owned(),
                count: self.max_consecutive_serial_inspect_bash as i64,
                detail: json!({
                    "max_consecutive_serial_inspect_bash": self.max_consecutive_serial_inspect_bash,
                    "serial_bash_nudges_fired": self.serial_bash_nudges_fired,
                }),
            });
        }

        if tool_errors >= 2 {
            out.push(NewFrictionEvent {
                agent_id: agent_id.to_owned(),
                session_id: session_id.to_owned(),
                turn_span_id: turn_span_id.to_owned(),
                kind: "tool_error_burst".to_owned(),
                severity: "medium".to_owned(),
                count: tool_errors as i64,
                detail: json!({ "tool_errors": tool_errors }),
            });
        }

        if doom_loop_hits > 0 {
            out.push(NewFrictionEvent {
                agent_id: agent_id.to_owned(),
                session_id: session_id.to_owned(),
                turn_span_id: turn_span_id.to_owned(),
                kind: "doom_loop".to_owned(),
                severity: "high".to_owned(),
                count: doom_loop_hits as i64,
                detail: json!({ "doom_loop_hits": doom_loop_hits }),
            });
        }

        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_readonly_investigation_never_nudges_edit() {
        let cases = [
            "帮我查下 杜佳盈 在库里的次卡为什么扣错了，先分析原因",
            "查一下数据库，看看这个订单为什么异常，先别改代码",
            "investigate why package card 912 shows wrong remaining count",
            "看看 TradeClinicAppointmentServiceImpl 的逻辑有没有问题",
        ];
        for prompt in cases {
            let intent = classify_turn_intent(prompt);
            assert_eq!(intent, TurnIntent::InvestigateOrQuery, "prompt: {prompt}");
            assert!(
                evaluate_focus_nudge(intent, 7, false, "engineering").is_none(),
                "must never nudge edit on round 8 for investigation: {prompt}"
            );
            assert!(
                evaluate_focus_nudge(intent, 12, false, "engineering").is_none(),
                "must never nudge edit on round 13 for investigation: {prompt}"
            );
        }
    }

    #[test]
    fn classify_explicit_fix_still_nudges_when_stalled() {
        let cases = [
            "修复 TradeClinicAppointmentServiceImpl 的剩余次数计算 Bug 并补单测",
            "请帮我排查并修复订单扣减异常",
            "Implement the missing parser feature and add unit tests",
        ];
        for prompt in cases {
            let intent = classify_turn_intent(prompt);
            assert_eq!(intent, TurnIntent::ImplementOrFix, "prompt: {prompt}");
            assert!(evaluate_focus_nudge(intent, 7, false, "engineering").is_some());
            assert!(evaluate_focus_nudge(intent, 7, true, "engineering").is_none());
        }
    }

    #[test]
    fn product_role_is_exempt_from_edit_nudge_at_all_stall_rounds() {
        // Regression for #80: product-experience-officer (category "product") doing 8+ rounds
        // of browser walkthrough screenshots must NEVER be scolded for "zero file edits".
        let intent = classify_turn_intent("对项目工作台做真实浏览器走查并复测体验问题");
        for round in [0usize, 7, 12, 15, 20] {
            assert!(
                evaluate_focus_nudge(intent, round, false, "product").is_none(),
                "product role must not receive edit nudge at round {round}"
            );
        }
        // Even an explicit implement-intent prompt delivered to a product agent is exempt:
        // product agents do not edit source code, the delegate to engineers instead.
        let implement_intent = classify_turn_intent("修复这个 bug 并补单测");
        assert_eq!(implement_intent, TurnIntent::ImplementOrFix);
        for round in [7usize, 12] {
            assert!(
                evaluate_focus_nudge(implement_intent, round, false, "product").is_none(),
                "product role must not receive edit nudge even on implement intent at round {round}"
            );
        }
    }

    #[test]
    fn engineering_role_still_nudges_at_rounds_8_and_13() {
        let intent = TurnIntent::ImplementOrFix;
        assert!(evaluate_focus_nudge(intent, 7, false, "engineering").is_some());
        assert!(evaluate_focus_nudge(intent, 12, false, "engineering").is_some());
        // Non-lean / non-trigger rounds stay silent.
        assert!(evaluate_focus_nudge(intent, 8, false, "engineering").is_none());
        assert!(evaluate_focus_nudge(intent, 11, false, "engineering").is_none());
    }

    #[test]
    fn non_coding_walkthrough_categories_matcher_is_explicit() {
        for cat in [
            "product",
            "Product",
            " PRODUCT ",
            "office",
            "media",
            "creative",
            "life",
            "meta",
            "general",
        ] {
            assert!(
                is_non_coding_walkthrough_category(cat),
                "category {cat:?} should be a non-coding walkthrough category"
            );
        }
        for cat in ["engineering", "operations", "data", ""] {
            assert!(
                !is_non_coding_walkthrough_category(cat),
                "category {cat:?} should remain nudge-eligible"
            );
        }
    }

    #[test]
    fn friction_tracker_detects_cold_discovery_and_serial_slow_chain() {
        let mut tracker = TurnFrictionTracker::new(TurnIntent::InvestigateOrQuery);
        for i in 0..5 {
            tracker.observe_tool_call(
                "bash",
                &json!({ "command": format!("linkctl --help && mysql -e 'SHOW TABLES' # {i}") }),
                2500,
                1,
            );
        }
        let events = tracker.build_events("proj-demo", "main", "span-1", 0, 0);
        let kinds: Vec<&str> = events.iter().map(|e| e.kind.as_str()).collect();
        assert!(kinds.contains(&"cold_discovery_tax"), "{kinds:?}");
        assert!(kinds.contains(&"serial_slow_chain"), "{kinds:?}");
        assert!(!kinds.contains(&"false_positive_nudge"));
    }

    #[test]
    fn serial_inspect_bash_detector_and_nudge_fire_at_2_and_6_and_reset_on_native_read() {
        assert!(is_file_inspect_bash_command(
            "cd /d/repo && sed -n '10,80p' Foo.java"
        ));
        assert!(is_file_inspect_bash_command(
            "cd /d/repo && grep -rn \"goldNickName\" --include=*.java ."
        ));
        assert!(is_file_inspect_bash_command(
            "cd /d/repo && f=ActionListV2ServiceImpl.java && sed -n '10,80p' $f"
        ));
        assert!(!is_file_inspect_bash_command("mvn -o test-compile -DskipTests"));
        assert!(!is_file_inspect_bash_command(
            "cd /d/repo/base && \"/c/Program Files/JetBrains/maven/bin/mvn\" -o test-compile 2>&1 | grep ERROR"
        ));
        assert!(!is_file_inspect_bash_command("git diff --stat | head -20"));
        assert!(!is_file_inspect_bash_command("cargo test -p astmora-core"));

        let mut tracker = TurnFrictionTracker::new(TurnIntent::ImplementOrFix);
        tracker.observe_tool_call(
            "bash",
            &json!({ "command": "sed -n '1,50p' Service.java" }),
            90,
            1,
        );
        assert!(tracker.evaluate_serial_bash_nudge("engineering").is_none());
        // 2nd serial inspect bash triggers the first efficiency nudge
        tracker.observe_tool_call(
            "bash",
            &json!({ "command": "grep -rn Foo src/" }),
            120,
            1,
        );
        assert!(tracker.evaluate_serial_bash_nudge("product").is_none());
        let first = tracker.evaluate_serial_bash_nudge("engineering");
        assert!(first.is_some() && first.unwrap().contains("2 consecutive"));
        assert!(first.unwrap().contains("BATCH 3-8"));
        // Doesn't repeat immediately at streak 3
        tracker.observe_tool_call("bash", &json!({ "command": "cat Bar.java" }), 80, 1);
        assert!(tracker.evaluate_serial_bash_nudge("engineering").is_none());
        // Native `read` resets the streak
        tracker.observe_tool_call("read", &json!({ "path": "Bar.java" }), 2, 3);
        assert_eq!(tracker.consecutive_serial_inspect_bash, 0);
        // If agent falls back into 6 straight serial inspect bash calls, second nudge fires once
        for _ in 0..6 {
            tracker.observe_tool_call("bash", &json!({ "command": "sed -n '1,40p' X.java" }), 70, 1);
        }
        let second = tracker.evaluate_serial_bash_nudge("engineering");
        assert!(second.is_some() && second.unwrap().contains("6 in a row"));
        assert!(tracker.evaluate_serial_bash_nudge("engineering").is_none());
    }

    #[test]
    fn cumulative_interleaved_inspect_bash_nudges_once_at_8_without_streak() {
        let mut tracker = TurnFrictionTracker::new(TurnIntent::ImplementOrFix);

        // 7 interleaved bash/read pairs: the native `read` resets the consecutive streak every
        // time, so neither the streak-2 nor the streak-6 nudge can fire.
        for i in 1..=7usize {
            tracker.observe_tool_call(
                "bash",
                &json!({ "command": format!("sed -n '{i},60p' File{i}.java") }),
                85,
                1,
            );
            assert!(
                tracker.evaluate_serial_bash_nudge("engineering").is_none(),
                "no nudge before the cumulative threshold at bash #{i}"
            );
            tracker.observe_tool_call("read", &json!({ "path": format!("File{i}.java") }), 2, 3);
            assert_eq!(tracker.consecutive_serial_inspect_bash, 0);
            assert_eq!(tracker.total_serial_inspect_bash, i);
        }
        assert_eq!(tracker.max_consecutive_serial_inspect_bash, 1);
        assert_eq!(tracker.serial_bash_nudges_fired, 0);
        assert!(!tracker.cumulative_inspect_bash_nudge_fired);

        // Non-inspect bash (builds/tests) must NOT inflate the cumulative inspect counter.
        tracker.observe_tool_call("bash", &json!({ "command": "cargo test --lib" }), 900, 1);
        assert_eq!(tracker.total_serial_inspect_bash, 7);
        assert!(tracker.evaluate_serial_bash_nudge("engineering").is_none());

        // 8th interleaved inspect bash hits the cumulative threshold -> gentle nudge fires once.
        tracker.observe_tool_call(
            "bash",
            &json!({ "command": "grep -rn 'goldNickName' --include=*.java ." }),
            120,
            1,
        );
        assert_eq!(tracker.total_serial_inspect_bash, 8);
        // Non-coding walkthrough categories stay exempt from the cumulative nudge too.
        assert!(tracker.evaluate_serial_bash_nudge("product").is_none());
        assert!(!tracker.cumulative_inspect_bash_nudge_fired);
        let nudge = tracker.evaluate_serial_bash_nudge("engineering");
        assert!(
            nudge.is_some(),
            "cumulative inspect-bash nudge must fire at 8 interleaved calls"
        );
        assert!(nudge.unwrap().contains("8 single-tool"));
        assert!(tracker.cumulative_inspect_bash_nudge_fired);
        assert_eq!(tracker.serial_bash_nudges_fired, 0);

        // Fires at most once: further interleaved pairs never re-nudge.
        for i in 8..=14usize {
            tracker.observe_tool_call(
                "bash",
                &json!({ "command": format!("cat File{i}.java") }),
                60,
                1,
            );
            assert!(
                tracker.evaluate_serial_bash_nudge("engineering").is_none(),
                "cumulative nudge must not repeat at bash #{i}"
            );
            tracker.observe_tool_call("read", &json!({ "path": format!("File{i}.java") }), 2, 3);
        }
        assert_eq!(tracker.total_serial_inspect_bash, 15);
        assert!(tracker.evaluate_serial_bash_nudge("engineering").is_none());
    }
}
