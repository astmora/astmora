use std::collections::{HashMap, HashSet};

use serde_json::json;

use crate::{
    domain::SessionEntry,
    llm::{LlmMessage, MessageRole, ToolDefinition},
};

pub const DEFAULT_L1_KEEP_RECENT_ENTRIES: usize = 6;
pub const DEFAULT_L1_KEEP_RECENT_IMAGES: usize = 2;
pub const DEFAULT_L1_FOLD_THRESHOLD_BYTES: usize = 2048;
pub const DEFAULT_L1_PREVIEW_CHARS: usize = 240;

/// Conservative vision-token cost estimate per attached image sent to a multimodal LLM.
pub const IMAGE_ESTIMATED_TOKENS: usize = 1024;

#[derive(Clone, Copy, Debug)]
pub struct PruneOptions {
    pub keep_recent_entries: usize,
    pub keep_recent_image_messages: usize,
    pub keep_recent_reads: usize,
    pub fold_threshold_bytes: usize,
    pub preview_chars: usize,
    /// When `false`, leave earlier entries verbatim so the LLM prompt prefix stays strictly
    /// append-only for maximum KV-cache hit rate (98%+).
    pub prune_stale_reads: bool,
    pub fold_large_tool_outputs: bool,
    pub depreciate_images: bool,
}

impl Default for PruneOptions {
    fn default() -> Self {
        Self {
            keep_recent_entries: DEFAULT_L1_KEEP_RECENT_ENTRIES,
            keep_recent_image_messages: DEFAULT_L1_KEEP_RECENT_IMAGES,
            keep_recent_reads: 0,
            fold_threshold_bytes: DEFAULT_L1_FOLD_THRESHOLD_BYTES,
            preview_chars: DEFAULT_L1_PREVIEW_CHARS,
            prune_stale_reads: true,
            fold_large_tool_outputs: true,
            depreciate_images: true,
        }
    }
}

impl PruneOptions {
    /// Strictly append-only pass: preserves every entry verbatim so previously-sent messages
    /// remain byte-for-byte identical for upstream KV prefix caching.
    pub fn append_only() -> Self {
        Self {
            keep_recent_entries: usize::MAX,
            keep_recent_image_messages: usize::MAX,
            keep_recent_reads: 0,
            fold_threshold_bytes: usize::MAX,
            preview_chars: DEFAULT_L1_PREVIEW_CHARS,
            prune_stale_reads: false,
            fold_large_tool_outputs: false,
            depreciate_images: false,
        }
    }

    /// Tighter deterministic folding settings used when a session crosses the hard watermark
    /// (applied once to a frozen prefix slice `seq <= prune_upto_seq`).
    pub fn emergency() -> Self {
        Self {
            keep_recent_entries: 2,
            keep_recent_image_messages: 1,
            keep_recent_reads: 2,
            fold_threshold_bytes: 512,
            preview_chars: 120,
            prune_stale_reads: true,
            fold_large_tool_outputs: true,
            depreciate_images: true,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PruneResult {
    pub messages: Vec<LlmMessage>,
    pub stale_file_snapshots: usize,
    pub folded_tool_outputs: usize,
    pub folded_image_messages: usize,
    pub raw_tokens: usize,
    pub pruned_tokens: usize,
    pub images_tokens: usize,
}

/// Fast mixed CJK/ASCII token estimator (~4 ASCII bytes/token, ~1.5 CJK chars/token).
pub fn estimate_text_tokens(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let mut ascii_bytes = 0usize;
    let mut non_ascii_chars = 0usize;
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii_bytes += 1;
        } else {
            non_ascii_chars += 1;
        }
    }
    let ascii_tokens = ascii_bytes.div_ceil(4);
    let cjk_tokens = (non_ascii_chars * 2).div_ceil(3);
    (ascii_tokens + cjk_tokens).max(1)
}

pub fn estimate_message_text_tokens(msg: &LlmMessage) -> usize {
    let mut total = estimate_text_tokens(&msg.content) + 4;
    if let Some(reasoning) = msg.reasoning_content.as_deref() {
        total += estimate_text_tokens(reasoning);
    }
    for call in &msg.tool_calls {
        total += estimate_text_tokens(&call.name);
        total += estimate_text_tokens(&call.arguments.to_string());
    }
    total
}

pub fn estimate_message_image_tokens(msg: &LlmMessage) -> usize {
    msg.images.len().saturating_mul(IMAGE_ESTIMATED_TOKENS)
}

pub fn estimate_tool_defs_tokens(tools: &[ToolDefinition]) -> usize {
    tools
        .iter()
        .map(|t| {
            estimate_text_tokens(&t.name)
                + estimate_text_tokens(&t.description)
                + estimate_text_tokens(&t.parameters.to_string())
                + 8
        })
        .sum()
}

/// 0-Token deterministic pre-flight context purification applied before sending messages to the LLM.
/// Does NOT delete anything from disk or SQLite; full original text remains queryable by `seq`.
pub fn prune_entries_for_llm(entries: &[SessionEntry]) -> Vec<LlmMessage> {
    prune_entries_with_stats(entries, PruneOptions::default()).messages
}

#[derive(Clone, Copy, Debug)]
struct PathTouch {
    seq: i64,
    is_read: bool,
    read_range: Option<(usize, usize, bool)>,
}

fn is_read_tool_name(name: Option<&str>) -> bool {
    matches!(name, Some("read" | "file_read"))
}

fn parse_read_line_range(content: &str) -> Option<(usize, usize, bool)> {
    let val: serde_json::Value = serde_json::from_str(content).ok()?;
    if val.get("kind").and_then(|v| v.as_str()) != Some("text") {
        return None;
    }
    let start = val.get("start_line").and_then(|v| v.as_u64())? as usize;
    let end = val.get("end_line").and_then(|v| v.as_u64())? as usize;
    let truncated = val
        .get("truncated")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    Some((start, end, truncated))
}

fn touch_supersedes_read(touch: &PathTouch, earlier_range: Option<(usize, usize, bool)>) -> bool {
    if !touch.is_read {
        return true;
    }
    match (touch.read_range, earlier_range) {
        // Unbounded/non-JSON read or complete file read (start=1, truncated=false) covers everything.
        (None, _) | (Some((1, _, false)), _) => true,
        // Ranged read supersedes an earlier ranged read only when it strictly covers [start..=end].
        (Some((ls, le, _)), Some((es, ee, _))) => ls <= es && le >= ee,
        // Ranged read never supersedes a full/unranged earlier read.
        (Some(_), None) => false,
    }
}

/// 0-Token deterministic pre-flight context purification with full savings/folding telemetry:
/// 1. **Stale File Snapshot Eviction** (when `opts.prune_stale_reads`): if the same `tool_path`
///    was modified by a later `write`/`edit`/`apply_patch` or fully covered by a later `read`,
///    earlier `read` outputs for that path are replaced with a compact pointer recording the **first**
///    superseding `seq` (immutable across subsequent edits so the placeholder itself never churns).
///    Disjoint partial-line `read(start_line, end_line)` slices are NOT falsely evicted by each other.
/// 2. **L1 Micro-Compaction** (when `opts.fold_large_tool_outputs`): large tool outputs older than
///    `keep_recent_entries` are collapsed into metadata + `chat_history` `seq` pointer.
/// 3. **Multimodal Image Depreciation** (when `opts.depreciate_images`): base64 images attached to
///    messages older than the latest `keep_recent_image_messages` image-bearing entries are stripped
///    and replaced with a pointer.
pub fn prune_entries_with_stats(entries: &[SessionEntry], opts: PruneOptions) -> PruneResult {
    let mut touches_by_path: HashMap<&str, Vec<PathTouch>> = HashMap::new();
    let mut image_indices: Vec<usize> = Vec::new();
    if opts.prune_stale_reads || opts.depreciate_images {
        for (idx, entry) in entries.iter().enumerate() {
            if opts.prune_stale_reads {
                let is_read = is_read_tool_name(entry.tool_name.as_deref());
                let read_range = if is_read {
                    parse_read_line_range(&entry.content)
                } else {
                    None
                };
                let touch = PathTouch {
                    seq: entry.seq,
                    is_read,
                    read_range,
                };
                if let Some(path) = entry.tool_path.as_deref() {
                    touches_by_path.entry(path).or_default().push(touch);
                }
                for path in &entry.tool_paths {
                    if entry.tool_path.as_deref() != Some(path.as_str()) {
                        touches_by_path
                            .entry(path.as_str())
                            .or_default()
                            .push(touch);
                    }
                }
            }
            if opts.depreciate_images && !entry.images.is_empty() {
                image_indices.push(idx);
            }
        }
    }

    let keep_image_set: HashSet<usize> = if opts.depreciate_images {
        image_indices
            .iter()
            .rev()
            .take(opts.keep_recent_image_messages)
            .copied()
            .collect()
    } else {
        HashSet::new()
    };

    let protected_read_indices: HashSet<usize> = if opts.fold_large_tool_outputs
        && opts.keep_recent_reads > 0
    {
        let mut protected = HashSet::new();
        let mut seen_paths: HashSet<String> = HashSet::new();
        for (idx, entry) in entries.iter().enumerate().rev() {
            if protected.len() >= opts.keep_recent_reads {
                break;
            }
            if entry.role != MessageRole::Tool || !is_read_tool_name(entry.tool_name.as_deref()) {
                continue;
            }
            let is_stale = entry.tool_path.as_deref().is_some_and(|path| {
                touches_by_path.get(path).is_some_and(|touches| {
                    let earlier_range = parse_read_line_range(&entry.content);
                    touches
                        .iter()
                        .any(|t| t.seq > entry.seq && touch_supersedes_read(t, earlier_range))
                })
            });
            if is_stale {
                continue;
            }
            let dedup_key = entry
                .tool_path
                .as_deref()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("__anon_read_idx_{idx}"));
            if seen_paths.insert(dedup_key) {
                protected.insert(idx);
            }
        }
        protected
    } else {
        HashSet::new()
    };

    let cutoff_idx = if opts.fold_large_tool_outputs {
        entries.len().saturating_sub(opts.keep_recent_entries)
    } else {
        0
    };
    let mut out = Vec::with_capacity(entries.len());
    let mut stale_file_snapshots = 0usize;
    let mut folded_tool_outputs = 0usize;
    let mut folded_image_messages = 0usize;
    let mut raw_tokens = 0usize;
    let mut pruned_tokens = 0usize;
    let mut images_tokens = 0usize;

    for (idx, entry) in entries.iter().enumerate() {
        let mut msg = entry.to_llm_message();
        raw_tokens += estimate_message_text_tokens(&msg) + estimate_message_image_tokens(&msg);

        if entry.role == MessageRole::Tool {
            if opts.prune_stale_reads && is_read_tool_name(entry.tool_name.as_deref()) {
                if let Some(path) = entry.tool_path.as_deref() {
                    if let Some(touches) = touches_by_path.get(path) {
                        let earlier_range = parse_read_line_range(&entry.content);
                        // Pick the FIRST superseding seq > entry.seq so once evicted, this
                        // placeholder remains byte-for-byte immutable across future edits.
                        if let Some(first_newer) = touches
                            .iter()
                            .find(|t| t.seq > entry.seq && touch_supersedes_read(t, earlier_range))
                        {
                            msg.content = json!({
                                "pruned": true,
                                "reason": "stale_file_snapshot",
                                "path": path,
                                "superseded_by_seq": first_newer.seq,
                                "history_seq": entry.seq,
                            })
                            .to_string();
                            stale_file_snapshots += 1;
                            pruned_tokens += estimate_message_text_tokens(&msg);
                            out.push(msg);
                            continue;
                        }
                    }
                }
            }

            if opts.fold_large_tool_outputs
                && idx < cutoff_idx
                && !protected_read_indices.contains(&idx)
                && entry.content.len() > opts.fold_threshold_bytes
            {
                let preview = format_folded_tool_preview(
                    entry.tool_name.as_deref(),
                    &entry.content,
                    opts.preview_chars,
                );
                msg.content = json!({
                    "folded": true,
                    "reason": "l1_micro_compact",
                    "tool": entry.tool_name,
                    "bytes": entry.content.len(),
                    "history_seq": entry.seq,
                    "preview": preview,
                })
                .to_string();
                folded_tool_outputs += 1;
            }
        }

        if opts.depreciate_images && !msg.images.is_empty() && !keep_image_set.contains(&idx) {
            let count = msg.images.len();
            msg.images.clear();
            let note = format!(
                "[Folded {count} older image(s) from history_seq={}; re-read via read if needed]",
                entry.seq
            );
            if msg.content.trim().is_empty() {
                msg.content = note;
            } else {
                msg.content = format!("{}\n{}", msg.content.trim_end(), note);
            }
            folded_image_messages += 1;
        }

        pruned_tokens += estimate_message_text_tokens(&msg);
        images_tokens += estimate_message_image_tokens(&msg);
        out.push(msg);
    }

    PruneResult {
        messages: out,
        stale_file_snapshots,
        folded_tool_outputs,
        folded_image_messages,
        raw_tokens,
        pruned_tokens,
        images_tokens,
    }
}

fn clamp_chars_prefix(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn clamp_chars_tail(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_owned();
    }
    let keep = max_chars.saturating_sub(4);
    let tail: String = text.chars().skip(total.saturating_sub(keep)).collect();
    format!("... {tail}")
}

fn format_folded_tool_preview(
    tool_name: Option<&str>,
    raw_content: &str,
    max_chars: usize,
) -> String {
    let budget = max_chars.max(120);
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(raw_content) {
        if let Some(obj) = val.as_object() {
            match tool_name.unwrap_or("") {
                "bash" => {
                    let ok = obj.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                    let exit = obj
                        .get("exit_code")
                        .and_then(|v| v.as_i64())
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| "?".to_owned());
                    let err = obj
                        .get("stderr")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim();
                    let out = obj
                        .get("stdout")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim();
                    let spill = obj
                        .get("full_output_path")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let mut stream = String::new();
                    if !err.is_empty() {
                        stream.push_str(err);
                    }
                    if !out.is_empty() {
                        if !stream.is_empty() {
                            stream.push('\n');
                        }
                        stream.push_str(out);
                    }
                    let tail_snippet = if stream.is_empty() {
                        "(no output)".to_owned()
                    } else {
                        let non_empty: Vec<&str> = stream
                            .lines()
                            .map(str::trim_end)
                            .filter(|l| !l.trim().is_empty())
                            .collect();
                        let start = non_empty.len().saturating_sub(4);
                        clamp_chars_tail(&non_empty[start..].join(" | "), budget.saturating_sub(48))
                    };
                    let spill_note = spill.map(|s| format!(" log={s}")).unwrap_or_default();
                    return clamp_chars_prefix(
                        &format!("ok={ok} exit={exit}{spill_note} tail: {tail_snippet}"),
                        budget,
                    );
                }
                "read" | "file_read" => {
                    let path = obj.get("path").and_then(|v| v.as_str()).unwrap_or("?");
                    let start = obj.get("start_line").and_then(|v| v.as_u64()).unwrap_or(1);
                    let end = obj
                        .get("end_line")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(start);
                    let total = obj
                        .get("total_lines")
                        .and_then(|v| v.as_u64())
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| "?".to_owned());
                    let first_line = obj
                        .get("content")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.lines().map(str::trim).find(|l| !l.is_empty()))
                        .unwrap_or("");
                    return clamp_chars_prefix(
                        &format!("{path} L{start}..L{end}/{total} | {first_line}"),
                        budget,
                    );
                }
                "grep" => {
                    let pat = obj.get("pattern").and_then(|v| v.as_str()).unwrap_or("");
                    let matches = obj.get("match_lines").and_then(|v| v.as_u64()).unwrap_or(0);
                    let files_note = obj
                        .get("files_summary")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .take(5)
                                .filter_map(|item| {
                                    let p = item.get("path")?.as_str()?;
                                    let m = item.get("matches")?.as_u64()?;
                                    Some(format!("{p}({m})"))
                                })
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| {
                            obj.get("output")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .lines()
                                .take(2)
                                .collect::<Vec<_>>()
                                .join(" | ")
                        });
                    return clamp_chars_prefix(
                        &format!("grep `{pat}` lines={matches}: {files_note}"),
                        budget,
                    );
                }
                "apply_patch" | "edit" | "write" => {
                    let ok = obj.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                    let target = obj
                        .get("path")
                        .and_then(|v| v.as_str())
                        .map(ToOwned::to_owned)
                        .or_else(|| {
                            obj.get("updated").and_then(|v| v.as_array()).map(|a| {
                                a.iter()
                                    .filter_map(|x| x.as_str())
                                    .take(4)
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            })
                        })
                        .unwrap_or_default();
                    let diags = obj
                        .get("diagnostics_summary")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|s| format!(" | diags: {s}"))
                        .unwrap_or_default();
                    return clamp_chars_prefix(&format!("ok={ok} {target}{diags}"), budget);
                }
                _ => {}
            }
        }
    }

    let total_chars = raw_content.chars().count();
    if total_chars <= budget {
        return raw_content.to_owned();
    }
    let sep = " ... ";
    let avail = budget.saturating_sub(sep.len());
    let head_len = avail * 55 / 100;
    let tail_len = avail.saturating_sub(head_len);
    let head: String = raw_content.chars().take(head_len).collect();
    let tail: String = raw_content
        .chars()
        .skip(total_chars.saturating_sub(tail_len))
        .collect();
    format!("{head}{sep}{tail}")
}

/// Apply `anchor_opts` pruning strictly inside the frozen prefix slice `entry.seq <= prune_upto_seq`,
/// and emit every newer entry (`entry.seq > prune_upto_seq`) strictly verbatim (append-only).
/// Because the prefix slice is evaluated in complete isolation from future entries, its serialized
/// messages remain 100% byte-for-byte stable for upstream KV prefix caching across all later rounds.
pub fn prune_entries_with_frozen_prefix(
    entries: &[SessionEntry],
    prune_upto_seq: i64,
    anchor_opts: PruneOptions,
) -> PruneResult {
    let split = entries.partition_point(|e| e.seq <= prune_upto_seq);
    let prefix = &entries[..split];
    let tail = &entries[split..];

    let mut prefix_res = prune_entries_with_stats(prefix, anchor_opts);
    if tail.is_empty() {
        return prefix_res;
    }

    let tail_res = prune_entries_with_stats(tail, PruneOptions::append_only());
    prefix_res.messages.extend(tail_res.messages);
    prefix_res.raw_tokens += tail_res.raw_tokens;
    prefix_res.pruned_tokens += tail_res.pruned_tokens;
    prefix_res.images_tokens += tail_res.images_tokens;
    prefix_res
}

fn is_synthetic_image_llm_msg(msg: &LlmMessage) -> bool {
    msg.role == MessageRole::User
        && (msg.content.starts_with("[Attached image(s) from read:")
            || msg
                .content
                .starts_with("[Attached image(s) from file_read:"))
}

/// Ensure every `Assistant` message carrying `tool_calls` is paired with matching `Tool` result
/// messages (inserting synthetic error replies for any missing `call.id`, e.g. after a mid-turn
/// crash) and strip any orphaned `Tool` messages lacking a preceding `Assistant(tool_calls)`.
pub fn sanitize_tool_call_pairs(messages: &mut Vec<LlmMessage>) -> usize {
    let input = std::mem::take(messages);
    let mut out = Vec::with_capacity(input.len());
    let mut repaired = 0usize;
    let mut idx = 0usize;

    while idx < input.len() {
        let msg = &input[idx];
        if msg.role == MessageRole::Assistant && !msg.tool_calls.is_empty() {
            let expected_ids: Vec<&str> = msg.tool_calls.iter().map(|c| c.id.as_str()).collect();
            let expected_set: HashSet<&str> = expected_ids.iter().copied().collect();
            out.push(msg.clone());
            idx += 1;

            let mut matched_tools: Vec<LlmMessage> = Vec::new();
            let mut trailing_images: Vec<LlmMessage> = Vec::new();
            let mut seen_ids: HashSet<String> = HashSet::new();

            while idx < input.len() {
                let next = &input[idx];
                if next.role == MessageRole::Tool {
                    if let Some(cid) = next.tool_call_id.as_deref() {
                        if expected_set.contains(cid) && seen_ids.insert(cid.to_owned()) {
                            matched_tools.push(next.clone());
                        } else {
                            repaired += 1;
                        }
                    } else {
                        repaired += 1;
                    }
                    idx += 1;
                } else if is_synthetic_image_llm_msg(next) {
                    trailing_images.push(next.clone());
                    idx += 1;
                } else {
                    break;
                }
            }

            out.extend(matched_tools);
            for call_id in expected_ids {
                if !call_id.is_empty() && !seen_ids.contains(call_id) {
                    out.push(LlmMessage::tool_result(
                        call_id,
                        r#"{"ok":false,"error":"tool call result missing (interrupted)"}"#,
                    ));
                    repaired += 1;
                }
            }
            out.extend(trailing_images);
            continue;
        }

        if msg.role == MessageRole::Tool {
            repaired += 1;
            idx += 1;
            continue;
        }

        out.push(msg.clone());
        idx += 1;
    }

    *messages = out;
    repaired
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use crate::llm::ImageAttachment;

    use super::*;

    fn tool_entry(seq: i64, name: &str, path: Option<&str>, content: String) -> SessionEntry {
        SessionEntry {
            seq,
            role: MessageRole::Tool,
            content,
            thinking: None,
            images: Vec::new(),
            tool_calls: Vec::new(),
            tool_call_id: Some(format!("c{seq}")),
            tool_name: Some(name.to_owned()),
            tool_path: path.map(ToOwned::to_owned),
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: Utc::now(),
        }
    }

    fn user_image_entry(seq: i64, label: &str) -> SessionEntry {
        SessionEntry {
            seq,
            role: MessageRole::User,
            content: label.to_owned(),
            thinking: None,
            images: vec![ImageAttachment {
                mime_type: "image/png".to_owned(),
                data_base64: "AAAA".to_owned(),
            }],
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            tool_path: None,
            tool_paths: Vec::new(),
            responses_output: Vec::new(),
            created_at: Utc::now(),
        }
    }

    #[test]
    fn evicts_stale_read_snapshots_and_folds_old_large_outputs() {
        let mut entries = vec![
            tool_entry(1, "read", Some("/repo/a.rs"), "old v1 contents".into()),
            tool_entry(2, "bash", None, "x".repeat(4000)),
            tool_entry(3, "edit", Some("/repo/a.rs"), "edited ok".into()),
        ];
        // Pad recent tail so seq=2 falls behind DEFAULT_L1_KEEP_RECENT_ENTRIES.
        for seq in 4..=10 {
            entries.push(tool_entry(seq, "bash", None, format!("short-{seq}")));
        }

        let res = prune_entries_with_stats(&entries, PruneOptions::default());
        assert_eq!(res.stale_file_snapshots, 1);
        assert_eq!(res.folded_tool_outputs, 1);
        assert!(res.messages[0].content.contains("stale_file_snapshot"));
        assert!(res.messages[0].content.contains("\"superseded_by_seq\":3"));
        assert!(res.messages[1].content.contains("l1_micro_compact"));
        assert!(res.messages[1].content.contains("\"history_seq\":2"));
        assert_eq!(res.messages[2].content, "edited ok");
        assert!(res.raw_tokens > res.pruned_tokens);
    }

    #[test]
    fn depreciates_older_images_while_preserving_latest_image_messages() {
        let entries = vec![
            user_image_entry(1, "screenshot 1"),
            user_image_entry(2, "screenshot 2"),
            user_image_entry(3, "screenshot 3"),
        ];

        let res = prune_entries_with_stats(&entries, PruneOptions::default());
        assert_eq!(res.folded_image_messages, 1);
        assert!(res.messages[0].images.is_empty());
        assert!(res.messages[0].content.contains("Folded 1 older image(s)"));
        assert!(res.messages[0].content.contains("history_seq=1"));
        assert_eq!(res.messages[1].images.len(), 1);
        assert_eq!(res.messages[2].images.len(), 1);
        assert_eq!(res.images_tokens, 2 * IMAGE_ESTIMATED_TOKENS);
    }

    #[test]
    fn stale_file_snapshot_uses_immutable_first_superseding_seq() {
        let mut entries = vec![
            tool_entry(1, "read", Some("/repo/app.js"), "v1".into()),
            tool_entry(3, "edit", Some("/repo/app.js"), "ok v2".into()),
        ];
        let res1 = prune_entries_with_stats(&entries, PruneOptions::default());
        let first_pruned = res1.messages[0].content.clone();
        assert!(first_pruned.contains("\"superseded_by_seq\":3"));

        // Touching the same file again later MUST NOT mutate the already-evicted msg[0]!
        entries.push(tool_entry(7, "edit", Some("/repo/app.js"), "ok v3".into()));
        entries.push(tool_entry(
            11,
            "read",
            Some("/repo/app.js"),
            "v3 body".into(),
        ));
        let res2 = prune_entries_with_stats(&entries, PruneOptions::default());
        assert_eq!(res2.messages[0].content, first_pruned);
    }

    #[test]
    fn frozen_prefix_pruning_stays_byte_identical_as_tail_grows() {
        let mut entries = vec![
            tool_entry(1, "read", Some("/repo/a.js"), "old v1".into()),
            tool_entry(2, "bash", None, "y".repeat(3000)),
            tool_entry(3, "edit", Some("/repo/a.js"), "edited".into()),
            user_image_entry(4, "img 1"),
            user_image_entry(5, "img 2"),
        ];
        let base = prune_entries_with_frozen_prefix(&entries, 5, PruneOptions::emergency());
        let frozen_len = base.messages.len();

        // Append more edits to the same file, huge bash logs, and new images past anchor seq=5.
        entries.push(tool_entry(6, "read", Some("/repo/a.js"), "v2 body".into()));
        entries.push(tool_entry(
            7,
            "edit",
            Some("/repo/a.js"),
            "edited again".into(),
        ));
        entries.push(tool_entry(8, "bash", None, "z".repeat(6000)));
        entries.push(user_image_entry(9, "img 3"));
        entries.push(user_image_entry(10, "img 4"));

        let later = prune_entries_with_frozen_prefix(&entries, 5, PruneOptions::emergency());
        // Frozen prefix [0..5] MUST remain 100% byte-identical, and new tail stays verbatim!
        assert_eq!(later.messages[..frozen_len], base.messages[..]);
        assert_eq!(later.messages[5].content, "v2 body");
        assert_eq!(later.messages[7].content.len(), 6000);
        assert_eq!(later.messages[8].images.len(), 1);
        assert_eq!(later.messages[9].images.len(), 1);
    }

    #[test]
    fn multi_file_apply_patch_evicts_all_stale_reads_via_tool_paths() {
        let mut patch_entry = tool_entry(
            5,
            "apply_patch",
            None,
            r#"{"ok":true,"files_changed":3}"#.into(),
        );
        patch_entry.tool_paths = vec![
            "/repo/a.rs".into(),
            "/repo/b.rs".into(),
            "/repo/deleted.rs".into(),
        ];

        let entries = vec![
            tool_entry(1, "read", Some("/repo/a.rs"), "old a".repeat(200)),
            tool_entry(2, "read", Some("/repo/b.rs"), "old b".repeat(200)),
            tool_entry(3, "read", Some("/repo/deleted.rs"), "old del".repeat(200)),
            tool_entry(4, "read", Some("/repo/untouched.rs"), "keep me".into()),
            patch_entry,
        ];

        let res = prune_entries_with_stats(&entries, PruneOptions::default());
        assert_eq!(res.stale_file_snapshots, 3);
        assert!(res.messages[0].content.contains("\"superseded_by_seq\":5"));
        assert!(res.messages[1].content.contains("\"superseded_by_seq\":5"));
        assert!(res.messages[2].content.contains("\"superseded_by_seq\":5"));
        assert_eq!(res.messages[3].content, "keep me");
        assert!(res.pruned_tokens < res.raw_tokens);
    }

    #[test]
    fn disjoint_partial_line_reads_stay_preserved_while_overlaps_and_writes_evict() {
        let mk_slice = |start: usize, end: usize, truncated: bool, body: &str| {
            serde_json::json!({
                "kind": "text",
                "start_line": start,
                "end_line": end,
                "truncated": truncated,
                "content": body,
            })
            .to_string()
        };
        let r1 = tool_entry(
            1,
            "read",
            Some("/repo/big.rs"),
            mk_slice(1, 50, true, "fn a() {}"),
        );
        let r2 = tool_entry(
            2,
            "read",
            Some("/repo/big.rs"),
            mk_slice(100, 150, true, "fn b() {}"),
        );
        let r3_overlap = tool_entry(
            3,
            "read",
            Some("/repo/big.rs"),
            mk_slice(1, 160, true, "fn mid() {}"),
        );

        // Only r1 and r2 should survive disjointly until r3_overlap strictly covers [1..=160]!
        let disjoint_only =
            prune_entries_with_stats(&[r1.clone(), r2.clone()], PruneOptions::default());
        assert_eq!(disjoint_only.stale_file_snapshots, 0);

        let overlapped = prune_entries_with_stats(&[r1, r2, r3_overlap], PruneOptions::default());
        assert_eq!(overlapped.stale_file_snapshots, 2);
        assert!(overlapped.messages[0]
            .content
            .contains("stale_file_snapshot"));
        assert!(overlapped.messages[1]
            .content
            .contains("stale_file_snapshot"));
        assert!(overlapped.messages[2].content.contains("fn mid"));
    }

    #[test]
    fn l1_micro_compact_preserves_bash_tail_errors_and_read_metadata() {
        let mut long_stdout = "ok line\n".repeat(350);
        long_stdout.push_str("FAILED testing/test_doctest.py::test_leak - AssertionError\n1 failed, 150 passed in 2.1s\n");
        let bash_body = serde_json::json!({
            "ok": false,
            "exit_code": 1,
            "stdout": long_stdout,
            "stderr": "",
        })
        .to_string();
        let read_body = serde_json::json!({
            "ok": true,
            "kind": "text",
            "path": "/repo/src/_pytest/nodes.py",
            "start_line": 100,
            "end_line": 220,
            "total_lines": 700,
            "content": format!("L100: class Collector:\n{}", "    pass\n".repeat(400)),
        })
        .to_string();

        let mut entries = vec![
            tool_entry(1, "bash", None, bash_body),
            tool_entry(2, "read", Some("/repo/src/_pytest/nodes.py"), read_body),
        ];
        for seq in 3..=9 {
            entries.push(tool_entry(seq, "edit", Some("/repo/other.py"), "ok".into()));
        }

        let res = prune_entries_with_stats(&entries, PruneOptions::default());
        assert_eq!(res.folded_tool_outputs, 2);
        let bash_folded: serde_json::Value =
            serde_json::from_str(&res.messages[0].content).unwrap();
        let bash_preview = bash_folded["preview"].as_str().unwrap();
        assert!(
            bash_preview.contains("exit=1") && bash_preview.contains("1 failed, 150 passed"),
            "expected exit code and pytest tail summary in preview:\n{bash_preview}"
        );

        let read_folded: serde_json::Value =
            serde_json::from_str(&res.messages[1].content).unwrap();
        let read_preview = read_folded["preview"].as_str().unwrap();
        assert!(
            read_preview.contains("/repo/src/_pytest/nodes.py L100..L220/700"),
            "expected structured read location metadata in preview:\n{read_preview}"
        );
    }

    #[test]
    fn emergency_prune_preserves_recent_distinct_reads_while_folding_bash_and_older_reads() {
        let big = |tag: &str| {
            serde_json::json!({
                "ok": true,
                "kind": "text",
                "start_line": 1,
                "end_line": 80,
                "truncated": false,
                "content": format!("{tag}\n{}", "line;\n".repeat(250)),
            })
            .to_string()
        };
        let entries = vec![
            tool_entry(1, "read", Some("/repo/old.py"), big("OLD_READ_BODY")),
            tool_entry(2, "read", Some("/repo/b.py"), big("B_STALE_READ")),
            tool_entry(3, "edit", Some("/repo/b.py"), "ok edited b".into()),
            tool_entry(4, "read", Some("/repo/c.py"), big("C_RECENT_READ")),
            tool_entry(5, "bash", None, "x".repeat(3000)),
            tool_entry(6, "read", Some("/repo/d.py"), big("D_RECENT_READ")),
            tool_entry(7, "bash", None, "y".repeat(3000)),
            tool_entry(8, "bash", None, "z".repeat(120)),
        ];

        let res = prune_entries_with_stats(&entries, PruneOptions::emergency());
        assert!(
            res.messages[0].content.contains("l1_micro_compact"),
            "older read beyond keep_recent_reads=2 should fold"
        );
        assert!(
            res.messages[1].content.contains("stale_file_snapshot"),
            "superseded read must still evict"
        );
        assert!(
            res.messages[3].content.contains("C_RECENT_READ"),
            "2nd most recent non-stale distinct read should be preserved verbatim"
        );
        assert!(
            res.messages[4].content.contains("l1_micro_compact"),
            "large older bash log must fold"
        );
        assert!(
            res.messages[5].content.contains("D_RECENT_READ"),
            "most recent non-stale read should be preserved verbatim"
        );
        assert!(
            res.messages[6].content.contains("y".repeat(100).as_str()),
            "tail within keep_recent_entries=2 stays verbatim"
        );
    }
}
