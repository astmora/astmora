use super::rehydrate::{is_real_user_turn_message, is_synthetic_image_attachment_message};
use super::*;

fn truncate_checkpoint_str(raw: &str, max_chars: usize) -> String {
    let single_line = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if single_line.chars().count() <= max_chars {
        return single_line;
    }
    let mut out: String = single_line
        .chars()
        .take(max_chars.saturating_sub(1))
        .collect();
    out.push('…');
    out
}

fn push_unique_checkpoint_path(out: &mut Vec<(String, usize)>, path: &str, count_inc: usize) {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return;
    }
    if let Some((_, count)) = out.iter_mut().find(|(p, _)| p == trimmed) {
        *count += count_inc;
    } else {
        out.push((trimmed.to_owned(), count_inc));
    }
}

fn format_bash_outcome_line(cmd: Option<&str>, result_content: &str) -> String {
    let parsed = serde_json::from_str::<serde_json::Value>(result_content).ok();
    let ok = parsed
        .as_ref()
        .and_then(|v| v.get("ok").and_then(|b| b.as_bool()));
    let exit_code = parsed
        .as_ref()
        .and_then(|v| v.get("exit_code").and_then(|n| n.as_i64()));
    let status_tag = match (ok, exit_code) {
        (Some(true), _) | (_, Some(0)) => "ok".to_owned(),
        (_, Some(code)) => format!("fail exit={code}"),
        (Some(false), None) => "fail".to_owned(),
        _ => "ran".to_owned(),
    };
    let tail_summary = parsed.as_ref().and_then(|v| {
        let err = v
            .get("stderr")
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .trim();
        let out = v
            .get("stdout")
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .trim();
        let pick = if !err.is_empty() && ok == Some(false) {
            err
        } else if !out.is_empty() {
            out
        } else {
            err
        };
        pick.lines()
            .rev()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(|l| truncate_checkpoint_str(l, 90))
    });
    let cmd_str = cmd
        .map(|c| truncate_checkpoint_str(c, 90))
        .unwrap_or_else(|| "bash".to_owned());
    match tail_summary {
        Some(tail) if !tail.is_empty() => format!("  * [{status_tag}] `{cmd_str}` -> {tail}"),
        _ => format!("  * [{status_tag}] `{cmd_str}`"),
    }
}

/// Deterministically synthesize a compact, frozen checkpoint ledger of compacted history
/// (`seq` entries dropped by `EmergencyPrefixAnchor`) so marathon sessions never suffer
/// amnesia about previously modified files, inspected files, commands run, or earlier notes.
pub(super) fn build_marathon_checkpoint_ledger(
    dropped_entries: &[&crate::domain::SessionEntry],
) -> Option<LlmMessage> {
    if dropped_entries.is_empty() {
        return None;
    }

    let mut modified_files: Vec<(String, usize)> = Vec::new();
    let mut inspected_files: Vec<(String, usize)> = Vec::new();
    let mut bash_calls: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    let mut command_lines: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();

    for entry in dropped_entries {
        match entry.role {
            MessageRole::Assistant => {
                for tc in &entry.tool_calls {
                    if tc.name == "bash" {
                        if let Some(cmd) = tc.arguments.get("command").and_then(|v| v.as_str()) {
                            bash_calls.insert(tc.id.clone(), cmd.to_owned());
                        }
                    }
                }
                let first_line = entry
                    .content
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .map(|l| truncate_checkpoint_str(l, 110));
                if let Some(note) = first_line {
                    if !note.is_empty() && !notes.iter().any(|existing| existing == &note) {
                        notes.push(note);
                    }
                }
            }
            MessageRole::Tool => {
                let tname = entry.tool_name.as_deref().unwrap_or("");
                if matches!(tname, "write" | "edit" | "apply_patch") {
                    if let Some(p) = entry.tool_path.as_deref() {
                        push_unique_checkpoint_path(&mut modified_files, p, 1);
                    }
                    for p in &entry.tool_paths {
                        if entry.tool_path.as_deref() != Some(p.as_str()) {
                            push_unique_checkpoint_path(&mut modified_files, p, 1);
                        }
                    }
                } else if matches!(tname, "read" | "file_read" | "symbols") {
                    if let Some(p) = entry.tool_path.as_deref() {
                        push_unique_checkpoint_path(&mut inspected_files, p, 1);
                    }
                } else if tname == "bash" {
                    let cmd = entry
                        .tool_call_id
                        .as_deref()
                        .and_then(|cid| bash_calls.get(cid))
                        .map(String::as_str);
                    command_lines.push(format_bash_outcome_line(cmd, &entry.content));
                }
            }
            _ => {}
        }
    }

    let first_seq = dropped_entries.first().map(|e| e.seq).unwrap_or(0);
    let last_seq = dropped_entries.last().map(|e| e.seq).unwrap_or(0);
    let mut lines = vec![format!(
        "[Marathon Context Checkpoint — {} earlier entries compacted (seq {first_seq}..{last_seq}) to fit context budget]",
        dropped_entries.len()
    )];

    if !modified_files.is_empty() {
        let mod_list: Vec<String> = modified_files
            .iter()
            .take(16)
            .map(|(p, n)| {
                if *n > 1 {
                    format!("{p} ({n}x)")
                } else {
                    p.clone()
                }
            })
            .collect();
        let extra = modified_files.len().saturating_sub(16);
        let suffix = if extra > 0 {
            format!(", (+{extra} more)")
        } else {
            String::new()
        };
        lines.push(format!(
            "- Modified files: {}{}",
            mod_list.join(", "),
            suffix
        ));
    }

    let inspected_only: Vec<String> = inspected_files
        .into_iter()
        .filter(|(p, _)| !modified_files.iter().any(|(mp, _)| mp == p))
        .map(|(p, _)| p)
        .collect();
    if !inspected_only.is_empty() {
        let shown: Vec<&str> = inspected_only.iter().take(16).map(String::as_str).collect();
        let extra = inspected_only.len().saturating_sub(16);
        let suffix = if extra > 0 {
            format!(", (+{extra} more)")
        } else {
            String::new()
        };
        lines.push(format!("- Inspected files: {}{}", shown.join(", "), suffix));
    }

    if !command_lines.is_empty() {
        lines.push("- Recent commands:".to_owned());
        let skip = command_lines.len().saturating_sub(6);
        for cl in &command_lines[skip..] {
            lines.push(cl.clone());
        }
    }

    if !notes.is_empty() {
        lines.push("- Earlier notes:".to_owned());
        for note in notes.into_iter().take(4) {
            lines.push(format!("  * {note}"));
        }
    }

    let mut out = String::new();
    const MAX_CHECKPOINT_BYTES: usize = 2200;
    for line in lines {
        let add = line.len() + if out.is_empty() { 0 } else { 1 };
        if !out.is_empty() && out.len() + add > MAX_CHECKPOINT_BYTES {
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&line);
    }
    Some(LlmMessage::user(out))
}

/// Apply a frozen `EmergencyPrefixAnchor` deterministically to `entries`:
/// drops entries below `drop_before_seq` (always keeping `preserve_first_user_seq` if pinned),
/// synthesizes a frozen `[Marathon Context Checkpoint ...]` ledger from dropped entries,
/// runs emergency pruning ONLY within `seq <= prune_upto_seq`, and emits newer entries verbatim.
pub(super) fn apply_emergency_anchor(
    entries: &[crate::domain::SessionEntry],
    anchor: EmergencyPrefixAnchor,
) -> (crate::runtime::prune::PruneResult, usize) {
    let mut kept: Vec<crate::domain::SessionEntry> = Vec::with_capacity(entries.len());
    let mut dropped_entries: Vec<&crate::domain::SessionEntry> = Vec::new();
    for e in entries {
        let should_keep = anchor.preserve_first_user_seq == Some(e.seq)
            || anchor
                .drop_before_seq
                .is_none_or(|min_seq| e.seq >= min_seq);
        if should_keep {
            kept.push(e.clone());
        } else {
            dropped_entries.push(e);
        }
    }
    let dropped = dropped_entries.len();
    let prune_opts = if anchor.preserve_recent_reads {
        PruneOptions::emergency()
    } else {
        PruneOptions {
            keep_recent_reads: 0,
            ..PruneOptions::emergency()
        }
    };
    let mut res = prune_entries_with_frozen_prefix(&kept, anchor.prune_upto_seq, prune_opts);
    if let Some(ledger) = build_marathon_checkpoint_ledger(&dropped_entries) {
        let ledger_tokens = estimate_message_text_tokens(&ledger);
        if anchor.preserve_first_user_seq.is_some() && !res.messages.is_empty() {
            res.messages.insert(1, ledger);
        } else {
            res.messages.insert(0, ledger);
        }
        res.pruned_tokens += ledger_tokens;
    }
    (res, dropped)
}

/// Compute coherent turn-aligned drop bounds (`drop_before_seq`, `preserve_first_user_seq`)
/// so emergency trimming brings conversation tokens down to `target_tokens` in ONE hysteresis cut:
/// - In multi-turn conversations, drops oldest complete turns while strictly preserving the latest
///   real `User` turn (ignoring synthetic `[Attached image(s) from read:...]`).
/// - In single-turn marathon sessions without a rolling summary, pins `entries[0]` (the user's
///   original task prompt) and drops oldest completed `[Assistant + Tool* + AttachedImage*]` rounds
///   right after it while preserving the latest active round.
pub(super) fn compute_emergency_drop_bounds(
    entries: &[crate::domain::SessionEntry],
    pruned_messages: &[LlmMessage],
    target_tokens: usize,
    _has_summary: bool,
    min_drop_before_seq: Option<i64>,
) -> (Option<i64>, Option<i64>) {
    if entries.len() != pruned_messages.len() || entries.len() <= 2 {
        return (None, None);
    }

    struct ItemMeta {
        seq: i64,
        tokens: usize,
        role: MessageRole,
        has_tool_calls: bool,
        is_real_user: bool,
        is_synthetic_image: bool,
    }

    let items: Vec<ItemMeta> = entries
        .iter()
        .zip(pruned_messages.iter())
        .map(|(e, m)| ItemMeta {
            seq: e.seq,
            tokens: estimate_message_text_tokens(m) + estimate_message_image_tokens(m),
            role: m.role,
            has_tool_calls: !m.tool_calls.is_empty(),
            is_real_user: is_real_user_turn_message(m),
            is_synthetic_image: is_synthetic_image_attachment_message(m.role, &m.content),
        })
        .collect();

    const MARATHON_LEDGER_RESERVE_TOKENS: usize = 450;
    let total_tokens: usize = items.iter().map(|i| i.tokens).sum();
    if min_drop_before_seq.is_none() && total_tokens <= target_tokens {
        return (None, None);
    }
    let effective_target = target_tokens
        .saturating_sub((target_tokens / 4).min(MARATHON_LEDGER_RESERVE_TOKENS))
        .max(128);

    let last_real_user_idx = items.iter().rposition(|i| i.is_real_user);
    let latest_assistant_start = items
        .iter()
        .rposition(|i| i.role == MessageRole::Assistant)
        .unwrap_or_else(|| items.len().saturating_sub(1));

    let (drop_start, protected_start, preserve_first_user_seq) = match last_real_user_idx {
        Some(0) if items.len() > 2 => {
            // Single-turn marathon session: always pin the original user task prompt at index 0
            // (even when a summary exists) so trimmed histories never begin with `Assistant`.
            let prot = latest_assistant_start.max(1);
            (1usize, prot, Some(items[0].seq))
        }
        Some(0) => (0usize, latest_assistant_start, None),
        Some(idx) => (0usize, idx, None),
        None => (0usize, latest_assistant_start, None),
    };

    let min_cursor = min_drop_before_seq
        .and_then(|min_seq| items.iter().position(|i| i.seq >= min_seq))
        .unwrap_or(drop_start)
        .clamp(drop_start, protected_start);
    let pre_dropped_tokens: usize = items[drop_start..min_cursor].iter().map(|i| i.tokens).sum();

    let mut remaining_tokens = total_tokens.saturating_sub(pre_dropped_tokens);
    let mut cursor = min_cursor;

    while remaining_tokens > effective_target && cursor < protected_start {
        let mut group_len = 1usize;
        if items[cursor].role == MessageRole::Assistant && items[cursor].has_tool_calls {
            while cursor + group_len < protected_start
                && (items[cursor + group_len].role == MessageRole::Tool
                    || items[cursor + group_len].is_synthetic_image)
            {
                group_len += 1;
            }
        }
        let group_tokens: usize = items[cursor..cursor + group_len]
            .iter()
            .map(|i| i.tokens)
            .sum();
        remaining_tokens = remaining_tokens.saturating_sub(group_tokens);
        cursor += group_len;
    }

    // Never leave an orphaned `Tool` reply or detached `[Attached image(s)]` at the front of the tail.
    while cursor < protected_start
        && (items[cursor].role == MessageRole::Tool || items[cursor].is_synthetic_image)
    {
        cursor += 1;
    }

    if cursor > drop_start {
        let drop_before_seq = items.get(cursor).map(|i| i.seq);
        (drop_before_seq, preserve_first_user_seq)
    } else {
        (None, None)
    }
}

/// Returns the `seq` of the trailing `Assistant` entry if entries after it are an unseen tool
/// burst (`Tool` replies / synthetic images) that still fit within `hard_conv_budget`, so
/// emergency trimming never collapses newly returned `read` results before the model sees them.
pub(super) fn detect_unseen_tail_prune_upto(
    entries: &[crate::domain::SessionEntry],
    hard_conv_budget: usize,
) -> Option<i64> {
    let assistant_idx = entries
        .iter()
        .rposition(|e| e.role == MessageRole::Assistant)?;
    let tail = entries.get(assistant_idx + 1..)?;
    if tail.is_empty()
        || !tail.iter().all(|e| {
            e.role == MessageRole::Tool || is_synthetic_image_attachment_message(e.role, &e.content)
        })
    {
        return None;
    }
    let unseen_tokens: usize = entries[assistant_idx..]
        .iter()
        .map(|e| {
            let msg = e.to_llm_message();
            estimate_message_text_tokens(&msg) + estimate_message_image_tokens(&msg)
        })
        .sum();
    (unseen_tokens < hard_conv_budget).then_some(entries[assistant_idx].seq)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn plan_emergency_anchor_with_fallback(
    entries: &[crate::domain::SessionEntry],
    session_watermark_seq: i64,
    prune_upto_seq: i64,
    recovery_budget: usize,
    hard_conv_budget: usize,
    has_summary: bool,
    prev_drop_before_seq: Option<i64>,
    prev_preserve_first_user_seq: Option<i64>,
    initial_preserve_recent_reads: bool,
) -> (
    EmergencyPrefixAnchor,
    crate::runtime::prune::PruneResult,
    usize,
) {
    let eval_candidate = |upto_seq: i64, preserve_recent_reads: bool| {
        let prune_opts = if preserve_recent_reads {
            PruneOptions::emergency()
        } else {
            PruneOptions {
                keep_recent_reads: 0,
                ..PruneOptions::emergency()
            }
        };
        let tight = prune_entries_with_frozen_prefix(entries, upto_seq, prune_opts);
        let tight_tokens = tight.pruned_tokens + tight.images_tokens;
        let (mut drop_before_seq, mut preserve_first_user_seq) =
            if tight_tokens <= recovery_budget && prev_drop_before_seq.is_none() {
                (None, None)
            } else {
                compute_emergency_drop_bounds(
                    entries,
                    &tight.messages,
                    recovery_budget,
                    has_summary,
                    prev_drop_before_seq,
                )
            };
        if drop_before_seq.is_none() && prev_drop_before_seq.is_some() {
            drop_before_seq = prev_drop_before_seq;
            preserve_first_user_seq = prev_preserve_first_user_seq;
        }
        let anchor = EmergencyPrefixAnchor {
            session_watermark_seq,
            prune_upto_seq: upto_seq,
            drop_before_seq,
            preserve_first_user_seq,
            preserve_recent_reads,
        };
        let (res, dropped) = apply_emergency_anchor(entries, anchor);
        (anchor, res, dropped)
    };

    let (anchor1, res1, drop1) = eval_candidate(prune_upto_seq, initial_preserve_recent_reads);
    let tokens1 = res1.pruned_tokens + res1.images_tokens;
    if tokens1 <= hard_conv_budget || !initial_preserve_recent_reads {
        let last_seq = entries.last().map(|e| e.seq).unwrap_or(prune_upto_seq);
        if tokens1 <= hard_conv_budget || last_seq <= prune_upto_seq {
            return (anchor1, res1, drop1);
        }
        let (anchor3, res3, drop3) = eval_candidate(last_seq, false);
        let tokens3 = res3.pruned_tokens + res3.images_tokens;
        return if tokens3 < tokens1 {
            (anchor3, res3, drop3)
        } else {
            (anchor1, res1, drop1)
        };
    }

    let (anchor2, res2, drop2) = eval_candidate(prune_upto_seq, false);
    let tokens2 = res2.pruned_tokens + res2.images_tokens;
    if tokens2 <= hard_conv_budget {
        return (anchor2, res2, drop2);
    }

    let last_seq = entries.last().map(|e| e.seq).unwrap_or(prune_upto_seq);
    if last_seq > prune_upto_seq {
        let (anchor3, res3, drop3) = eval_candidate(last_seq, false);
        if res3.pruned_tokens + res3.images_tokens < tokens2 {
            return (anchor3, res3, drop3);
        }
    }
    (anchor2, res2, drop2)
}
