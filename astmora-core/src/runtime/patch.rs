use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
};

use serde_json::{json, Value};

use crate::domain::atomic_write_bytes;

use super::tools::{resolve_path, ToolExecutionOutput};

const BEGIN_PATCH_MARKER: &str = "*** Begin Patch";
const END_PATCH_MARKER: &str = "*** End Patch";
const ADD_FILE_PREFIX: &str = "*** Add File:";
const DELETE_FILE_PREFIX: &str = "*** Delete File:";
const UPDATE_FILE_PREFIX: &str = "*** Update File:";
const MOVE_TO_PREFIX: &str = "*** Move to:";
const END_OF_FILE_MARKER: &str = "*** End of File";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatchOp {
    AddFile {
        path: String,
        lines: Vec<String>,
    },
    DeleteFile {
        path: String,
    },
    UpdateFile {
        path: String,
        move_to: Option<String>,
        hunks: Vec<UpdateHunk>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateHunk {
    pub change_context: Option<String>,
    pub old_lines: Vec<String>,
    pub new_lines: Vec<String>,
    pub is_eof: bool,
}

#[derive(Clone, Debug)]
struct VirtualFile {
    content: Option<String>,
    #[cfg(unix)]
    preserved_permissions: Option<std::fs::Permissions>,
}

/// Validated, ready-to-commit multi-file patch plan computed entirely in memory.
/// If any hunk or file check fails during planning, zero files are modified on disk.
#[derive(Clone, Debug)]
pub struct PatchPlan {
    base_cwd: PathBuf,
    touched_paths: Vec<PathBuf>,
    final_states: BTreeMap<PathBuf, VirtualFile>,
    before_contents: BTreeMap<PathBuf, String>,
    added: Vec<String>,
    updated: Vec<String>,
    deleted: Vec<String>,
    moved: Vec<(String, String)>,
    hunks_applied: usize,
}

impl PatchPlan {
    /// Every resolved filesystem path that will be created, overwritten, moved, or deleted.
    /// Callers should snapshot each path into `CheckpointStore` right before committing.
    pub fn touched_paths(&self) -> &[PathBuf] {
        &self.touched_paths
    }
}

/// Parse and strictly pre-validate an `apply_patch` tool invocation entirely in memory.
pub fn prepare_apply_patch(args: &Value, base_cwd: &Path) -> Result<PatchPlan, String> {
    let raw_patch = args
        .get("patch")
        .or_else(|| args.get("input"))
        .and_then(Value::as_str)
        .ok_or_else(|| "missing required parameter: patch".to_owned())?;

    let ops = parse_patch(raw_patch)?;
    plan_patch(&ops, base_cwd)
}

/// Commit a pre-validated `PatchPlan` to disk using atomic writes (preserving Unix permissions).
pub fn commit_apply_patch(plan: PatchPlan) -> ToolExecutionOutput {
    // 1. Apply all creations / updates first so moved files materialize before old paths vanish.
    for (path, state) in &plan.final_states {
        let Some(content) = state.content.as_deref() else {
            continue;
        };
        if let Err(err) = atomic_write_bytes(path, content.as_bytes()) {
            return ToolExecutionOutput::err(format!(
                "apply_patch failed writing {}: {err}",
                path.display()
            ));
        }
        #[cfg(unix)]
        if let Some(perms) = &state.preserved_permissions {
            let _ = std::fs::set_permissions(path, perms.clone());
        }
    }

    // 1.5 Canonicalize EVERY touched path BEFORE removing deleted/moved-from sources so both
    // newly created files and soon-to-be-deleted files resolve to their exact canonical path
    // matching earlier `read` tool_paths (enabling 0-token stale-read eviction for multi-file patches).
    let mut all_canonical_paths: Vec<String> = Vec::with_capacity(plan.touched_paths.len());
    for p in &plan.touched_paths {
        let canon = p
            .canonicalize()
            .unwrap_or_else(|_| p.clone())
            .display()
            .to_string();
        if !all_canonical_paths.contains(&canon) {
            all_canonical_paths.push(canon);
        }
    }

    // 2. Remove deleted files and moved-from source paths.
    for (path, state) in &plan.final_states {
        if state.content.is_some() {
            continue;
        }
        if path.exists() {
            if let Err(err) = std::fs::remove_file(path) {
                return ToolExecutionOutput::err(format!(
                    "apply_patch failed deleting {}: {err}",
                    path.display()
                ));
            }
        }
    }

    let moved_json: Vec<Value> = plan
        .moved
        .iter()
        .map(|(from, to)| json!({ "from": from, "to": to }))
        .collect();

    let files_changed =
        plan.added.len() + plan.updated.len() + plan.deleted.len() + plan.moved.len();

    // Populate `tool_path` when a single live file was added or updated so stale-read pruning
    // matches `write`/`edit` behavior seamlessly, and always populate `tool_paths` with every
    // touched canonical path so multi-file/move/delete patches also evict all stale `read`s.
    let single_live_path = if files_changed == 1 && plan.deleted.is_empty() && plan.moved.is_empty()
    {
        all_canonical_paths.first().cloned()
    } else {
        None
    };

    let mut payload = json!({
        "ok": true,
        "files_changed": files_changed,
        "hunks_applied": plan.hunks_applied,
        "added": plan.added,
        "updated": plan.updated,
        "moved": moved_json,
        "deleted": plan.deleted,
    });

    // Attach bounded cross-file AST symbol impact hints for updated production files (max 2 files).
    let mut impacts: Vec<Value> = Vec::new();
    for (path, before) in &plan.before_contents {
        if impacts.len() >= 2 {
            break;
        }
        let Some(after) = plan
            .final_states
            .get(path)
            .and_then(|st| st.content.as_deref())
        else {
            continue;
        };
        if let Some(Value::Array(items)) =
            super::symbols::compute_edit_symbol_impact(path, before, after, &plan.base_cwd)
        {
            for item in items {
                if impacts.len() < 4 {
                    impacts.push(item);
                }
            }
        }
    }
    if !impacts.is_empty() {
        payload["symbol_impact"] = Value::Array(impacts);
    }

    ToolExecutionOutput {
        ok: true,
        content: payload.to_string(),
        images: Vec::new(),
        tool_path: single_live_path,
        tool_paths: all_canonical_paths,
        fork_done_summary: None,
        compact_applied: None,
        error_code: None,
        spilled_path: None,
    }
}

/// Convenience helper for standalone execution (without external checkpoint callbacks).
#[cfg(test)]
pub fn execute_apply_patch(args: &Value, base_cwd: &Path) -> ToolExecutionOutput {
    match prepare_apply_patch(args, base_cwd) {
        Ok(plan) => commit_apply_patch(plan),
        Err(err) => ToolExecutionOutput::err(err),
    }
}

/// Strip an accidental outer markdown code fence (e.g. ```diff ... ```) and normalize CRLF -> LF.
fn normalize_patch_input(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized.trim();
    if let Some(rest) = trimmed.strip_prefix("```") {
        if let Some(first_nl) = rest.find('\n') {
            let body = &rest[first_nl + 1..];
            if let Some(stripped) = body.strip_suffix("```") {
                return stripped.trim().to_owned();
            }
        }
    }
    trimmed.to_owned()
}

/// Parse structured `*** Begin Patch` ... `*** End Patch` text into typed operations.
pub fn parse_patch(raw: &str) -> Result<Vec<PatchOp>, String> {
    let text = normalize_patch_input(raw);
    if text.is_empty() {
        return Err("patch cannot be empty".to_owned());
    }

    let lines: Vec<&str> = text.lines().collect();
    let (body_start, body_end) = if let Some(begin_idx) =
        lines.iter().position(|l| l.trim() == BEGIN_PATCH_MARKER)
    {
        let end_idx = lines
            .iter()
            .rposition(|l| is_end_patch_marker(l))
            .ok_or_else(|| "invalid patch: missing `*** End Patch` footer".to_owned())?;
        if end_idx <= begin_idx {
            return Err(
                "invalid patch: `*** End Patch` appears before `*** Begin Patch`".to_owned(),
            );
        }
        (begin_idx + 1, end_idx)
    } else if let Some(first_op_idx) = lines.iter().position(|l| is_file_header(l)) {
        let end_idx = match lines.iter().rposition(|l| is_end_patch_marker(l)) {
            Some(end_idx) if end_idx <= first_op_idx => {
                return Err(
                    "invalid patch: `*** End Patch` appears before file operations".to_owned(),
                );
            }
            Some(end_idx) => end_idx,
            None => lines.len(),
        };
        (first_op_idx, end_idx)
    } else {
        return Err(
            "invalid patch: missing `*** Begin Patch` header (wrap changes between `*** Begin Patch` and `*** End Patch`)"
                .to_owned(),
        );
    };

    let body = &lines[body_start..body_end];
    let mut ops = Vec::new();
    let mut i = 0usize;

    while i < body.len() {
        let line = body[i].trim_end();
        if line.trim().is_empty() {
            i += 1;
            continue;
        }

        if let Some(rest) = line.strip_prefix(ADD_FILE_PREFIX) {
            let path = clean_header_path(rest).to_owned();
            if path.is_empty() {
                return Err(format!(
                    "invalid patch at line {}: `*** Add File:` requires a file path",
                    body_start + i + 1
                ));
            }
            i += 1;
            let mut added_lines = Vec::new();
            while i < body.len() && !is_file_header(body[i]) {
                let l = body[i];
                if l.is_empty() && next_non_empty_is_boundary(body, i + 1) {
                    i += 1;
                    break;
                }
                if let Some(content) = l.strip_prefix('+') {
                    added_lines.push(content.to_owned());
                } else {
                    return Err(format!(
                        "invalid `*** Add File: {path}` at line {}: expected line starting with `+`, got {:?}",
                        body_start + i + 1,
                        l
                    ));
                }
                i += 1;
            }
            ops.push(PatchOp::AddFile {
                path,
                lines: added_lines,
            });
            continue;
        }

        if let Some(rest) = line.strip_prefix(DELETE_FILE_PREFIX) {
            let path = clean_header_path(rest).to_owned();
            if path.is_empty() {
                return Err(format!(
                    "invalid patch at line {}: `*** Delete File:` requires a file path",
                    body_start + i + 1
                ));
            }
            i += 1;
            ops.push(PatchOp::DeleteFile { path });
            continue;
        }

        if let Some(rest) = line.strip_prefix(UPDATE_FILE_PREFIX) {
            let path = clean_header_path(rest).to_owned();
            if path.is_empty() {
                return Err(format!(
                    "invalid patch at line {}: `*** Update File:` requires a file path",
                    body_start + i + 1
                ));
            }
            i += 1;

            let mut move_to = None;
            if i < body.len() {
                if let Some(dest) = body[i].trim_end().strip_prefix(MOVE_TO_PREFIX) {
                    let dest_trimmed = clean_header_path(dest).to_owned();
                    if dest_trimmed.is_empty() {
                        return Err(format!(
                            "invalid patch at line {}: `*** Move to:` requires a destination path",
                            body_start + i + 1
                        ));
                    }
                    move_to = Some(dest_trimmed);
                    i += 1;
                }
            }

            let mut hunks = Vec::new();
            while i < body.len() && !is_file_header(body[i]) {
                let raw_line = body[i];
                if raw_line.trim().is_empty() && hunks.is_empty() {
                    i += 1;
                    continue;
                }
                if !raw_line.starts_with("@@") {
                    return Err(format!(
                        "invalid `*** Update File: {path}` at line {}: expected `@@` hunk header, got {:?}",
                        body_start + i + 1,
                        raw_line
                    ));
                }

                let change_context = parse_hunk_header_context(raw_line);
                i += 1;

                let mut old_lines = Vec::new();
                let mut new_lines = Vec::new();
                let mut is_eof = false;
                let mut saw_hunk_line = false;

                while i < body.len() {
                    let hl = body[i];
                    if is_file_header(hl) || hl.starts_with("@@") {
                        break;
                    }
                    if hl.trim() == END_OF_FILE_MARKER {
                        is_eof = true;
                        i += 1;
                        break;
                    }
                    if hl.starts_with("\\ No newline at end of file") {
                        i += 1;
                        continue;
                    }
                    if hl.is_empty() {
                        // A completely empty line right before the next file header / `*** End Patch`
                        // is a visual separator between sections, not a trailing blank context line.
                        if next_non_empty_is_boundary(body, i + 1) {
                            i += 1;
                            break;
                        }
                        // Otherwise models frequently omit the leading space on blank context lines.
                        old_lines.push(String::new());
                        new_lines.push(String::new());
                        saw_hunk_line = true;
                        i += 1;
                        continue;
                    }
                    let mut chars = hl.chars();
                    let prefix = chars.next().unwrap_or('\0');
                    let rest_str = chars.as_str();
                    match prefix {
                        ' ' => {
                            old_lines.push(rest_str.to_owned());
                            new_lines.push(rest_str.to_owned());
                            saw_hunk_line = true;
                        }
                        '-' => {
                            old_lines.push(rest_str.to_owned());
                            saw_hunk_line = true;
                        }
                        '+' => {
                            new_lines.push(rest_str.to_owned());
                            saw_hunk_line = true;
                        }
                        _ => {
                            return Err(format!(
                                "invalid hunk line in `{path}` at line {}: lines inside a hunk must start with `' '`, `'-'`, or `'+'`, got {:?}",
                                body_start + i + 1,
                                hl
                            ));
                        }
                    }
                    i += 1;
                }

                if !saw_hunk_line {
                    return Err(format!(
                        "invalid `*** Update File: {path}`: empty `@@` hunk with no context, additions, or deletions"
                    ));
                }

                hunks.push(UpdateHunk {
                    change_context,
                    old_lines,
                    new_lines,
                    is_eof,
                });
            }

            if hunks.is_empty() && move_to.is_none() {
                return Err(format!(
                    "invalid `*** Update File: {path}`: expected at least one `@@` hunk or `*** Move to:`"
                ));
            }

            ops.push(PatchOp::UpdateFile {
                path,
                move_to,
                hunks,
            });
            continue;
        }

        return Err(format!(
            "invalid patch at line {}: unexpected header {:?} (expected `*** Add File:`, `*** Update File:`, or `*** Delete File:`)",
            body_start + i + 1,
            line
        ));
    }

    if ops.is_empty() {
        return Err(
            "invalid patch: no file operations found between `*** Begin Patch` and `*** End Patch`"
                .to_owned(),
        );
    }

    Ok(ops)
}

fn is_file_header(line: &str) -> bool {
    let trimmed = line.trim_end();
    trimmed.starts_with(ADD_FILE_PREFIX)
        || trimmed.starts_with(DELETE_FILE_PREFIX)
        || trimmed.starts_with(UPDATE_FILE_PREFIX)
        || is_end_patch_marker(line)
}

/// `*** End Patch` optionally followed by trailing `*` and/or whitespace.
/// Models frequently emit `*** End Patch ***`; treat those variants as the same
/// boundary without relaxing to arbitrary `***`-prefixed lines.
fn is_end_patch_marker(line: &str) -> bool {
    match line.trim().strip_prefix(END_PATCH_MARKER) {
        Some(rest) => rest.trim().chars().all(|c| c == '*'),
        None => false,
    }
}

/// Strip trailing `***` and whitespace that models append after header paths,
/// so `*** Update File: src/a.rs ***` never resolves to a file literally named `src/a.rs ***`.
fn clean_header_path(rest: &str) -> &str {
    rest.trim().trim_end_matches('*').trim_end()
}

fn next_non_empty_is_boundary(body: &[&str], mut idx: usize) -> bool {
    while idx < body.len() && body[idx].is_empty() {
        idx += 1;
    }
    idx >= body.len() || is_file_header(body[idx])
}

/// Extract optional semantic context anchor after `@@`.
/// Handles both context-header style (`@@ fn handle_request()`) and unified-diff style
/// (`@@ -12,5 +12,7 @@ fn handle_request()`).
fn parse_hunk_header_context(line: &str) -> Option<String> {
    let after_first = line.strip_prefix("@@")?.trim();
    if after_first.is_empty() {
        return None;
    }
    if let Some((_, trailing)) = after_first.split_once("@@") {
        let hint = trailing.trim();
        return (!hint.is_empty()).then(|| hint.to_owned());
    }
    Some(after_first.to_owned())
}

fn plan_patch(ops: &[PatchOp], base_cwd: &Path) -> Result<PatchPlan, String> {
    let mut overlay: BTreeMap<PathBuf, VirtualFile> = BTreeMap::new();
    let mut before_contents: BTreeMap<PathBuf, String> = BTreeMap::new();
    let mut touched_paths: Vec<PathBuf> = Vec::new();
    let mut touched_seen: HashSet<PathBuf> = HashSet::new();

    let mut added = Vec::new();
    let mut updated = Vec::new();
    let mut deleted = Vec::new();
    let mut moved = Vec::new();
    let mut hunks_applied = 0usize;

    let mut record_touched = |p: &Path| {
        if touched_seen.insert(p.to_path_buf()) {
            touched_paths.push(p.to_path_buf());
        }
    };

    for op in ops {
        match op {
            PatchOp::AddFile { path, lines } => {
                let resolved = resolve_path(path, base_cwd);
                if resolved.is_dir() {
                    return Err(format!(
                        "cannot add file `{path}`: path is an existing directory"
                    ));
                }
                let content = if lines.is_empty() {
                    String::new()
                } else {
                    format!("{}\n", lines.join("\n"))
                };
                record_touched(&resolved);
                overlay.insert(
                    resolved,
                    VirtualFile {
                        content: Some(content),
                        #[cfg(unix)]
                        preserved_permissions: None,
                    },
                );
                added.push(path.clone());
            }
            PatchOp::DeleteFile { path } => {
                let resolved = resolve_path(path, base_cwd);
                if resolved.is_dir() {
                    return Err(format!(
                        "cannot delete `{path}`: path is a directory, not a file"
                    ));
                }
                let exists = match overlay.get(&resolved) {
                    Some(vf) => vf.content.is_some(),
                    None => resolved.is_file(),
                };
                if !exists {
                    return Err(format!("cannot delete missing file `{path}`"));
                }
                record_touched(&resolved);
                overlay.insert(
                    resolved,
                    VirtualFile {
                        content: None,
                        #[cfg(unix)]
                        preserved_permissions: None,
                    },
                );
                deleted.push(path.clone());
            }
            PatchOp::UpdateFile {
                path,
                move_to,
                hunks,
            } => {
                let src = resolve_path(path, base_cwd);
                if src.is_dir() {
                    return Err(format!(
                        "cannot update `{path}`: path is a directory, not a file"
                    ));
                }

                let existing_content = if let Some(vf) = overlay.get(&src) {
                    vf.content.clone().ok_or_else(|| {
                        format!("cannot update `{path}`: file was deleted earlier in this patch")
                    })?
                } else {
                    std::fs::read_to_string(&src)
                        .map_err(|e| format!("cannot read `{path}` for update: {e}"))?
                };
                before_contents
                    .entry(src.clone())
                    .or_insert_with(|| existing_content.clone());

                #[cfg(unix)]
                let src_perms = overlay
                    .get(&src)
                    .and_then(|vf| vf.preserved_permissions.clone())
                    .or_else(|| std::fs::metadata(&src).ok().map(|m| m.permissions()));

                let new_content = if hunks.is_empty() {
                    existing_content
                } else {
                    apply_hunks_to_text(path, &existing_content, hunks)?
                };
                hunks_applied += hunks.len();

                if let Some(dest_raw) = move_to {
                    let dst = resolve_path(dest_raw, base_cwd);
                    if dst.is_dir() {
                        return Err(format!(
                            "cannot move `{path}` to `{dest_raw}`: destination is a directory"
                        ));
                    }
                    record_touched(&src);
                    record_touched(&dst);
                    if dst != src {
                        overlay.insert(
                            src.clone(),
                            VirtualFile {
                                content: None,
                                #[cfg(unix)]
                                preserved_permissions: None,
                            },
                        );
                        #[cfg(unix)]
                        let dst_perms = if dst.is_file() { None } else { src_perms };
                        overlay.insert(
                            dst,
                            VirtualFile {
                                content: Some(new_content),
                                #[cfg(unix)]
                                preserved_permissions: dst_perms,
                            },
                        );
                        moved.push((path.clone(), dest_raw.clone()));
                    } else {
                        overlay.insert(
                            src,
                            VirtualFile {
                                content: Some(new_content),
                                #[cfg(unix)]
                                preserved_permissions: src_perms,
                            },
                        );
                        updated.push(path.clone());
                    }
                } else {
                    record_touched(&src);
                    overlay.insert(
                        src,
                        VirtualFile {
                            content: Some(new_content),
                            #[cfg(unix)]
                            preserved_permissions: src_perms,
                        },
                    );
                    updated.push(path.clone());
                }
            }
        }
    }

    Ok(PatchPlan {
        base_cwd: base_cwd.to_path_buf(),
        touched_paths,
        final_states: overlay,
        before_contents,
        added,
        updated,
        deleted,
        moved,
        hunks_applied,
    })
}

fn split_file_lines(content: &str) -> (Vec<String>, &'static str, bool) {
    let eol = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    if content.is_empty() {
        return (Vec::new(), eol, false);
    }
    let had_trailing_newline = content.ends_with('\n');
    let stripped = content
        .strip_suffix("\r\n")
        .or_else(|| content.strip_suffix('\n'))
        .unwrap_or(content);
    let lines: Vec<String> = stripped
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).to_owned())
        .collect();
    (lines, eol, had_trailing_newline)
}

fn apply_hunks_to_text(
    display_path: &str,
    original: &str,
    hunks: &[UpdateHunk],
) -> Result<String, String> {
    let (mut lines, eol, had_trailing_newline) = split_file_lines(original);
    let orig_was_empty = original.is_empty();
    let mut cursor = 0usize;

    for (hunk_idx, hunk) in hunks.iter().enumerate() {
        // Handle pure-addition hunks (no context/deletion lines).
        if hunk.old_lines.is_empty() {
            let insert_at = if lines.is_empty() {
                0
            } else if hunk.is_eof {
                lines.len()
            } else if let Some(ctx) = hunk.change_context.as_deref() {
                find_context_header(&lines, ctx, cursor)
                    .map(|idx| idx + 1)
                    .ok_or_else(|| {
                        format!(
                            "failed to apply hunk #{} in `{display_path}`: context anchor `@@ {ctx}` not found",
                            hunk_idx + 1
                        )
                    })?
            } else {
                return Err(format!(
                    "failed to apply hunk #{} in `{display_path}`: insertion-only hunk into non-empty file requires context lines, a `@@ <anchor>` header, or `*** End of File`",
                    hunk_idx + 1
                ));
            };
            lines.splice(insert_at..insert_at, hunk.new_lines.iter().cloned());
            cursor = insert_at + hunk.new_lines.len();
            continue;
        }

        // Optional semantic `@@ <context>` hint advances the search window without making
        // slightly stale headers fatal when the hunk body itself matches cleanly.
        let search_start = if let Some(ctx) = hunk.change_context.as_deref() {
            find_context_header(&lines, ctx, cursor)
                .map(|idx| idx + 1)
                .unwrap_or(cursor)
        } else {
            cursor
        };

        let anchored = hunk.is_eof || hunk.change_context.is_some();
        let found = seek_sequence(&lines, &hunk.old_lines, search_start, hunk.is_eof, anchored)
            .or_else(|e| {
                // If `@@ <context>` narrowed past the real spot (e.g. context line itself is inside old_lines),
                // retry from `cursor` before failing.
                if search_start > cursor {
                    seek_sequence(&lines, &hunk.old_lines, cursor, hunk.is_eof, anchored)
                } else {
                    Err(e)
                }
            })
            .or_else(|e| {
                // Recover automatically when multi-hunk patches list unique hunks out of file order.
                if cursor > 0 {
                    seek_sequence_unique_anywhere(&lines, &hunk.old_lines)
                } else {
                    Err(e)
                }
            })
            .map_err(|reason| {
                let preview = hunk
                    .old_lines
                    .iter()
                    .take(4)
                    .map(|s| format!("  {s}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                let query_refs: Vec<&str> = hunk.old_lines.iter().map(String::as_str).collect();
                let closest = format_closest_file_window(&lines, &query_refs, 10, 1200)
                    .map(|s| format!("\n{s}"))
                    .unwrap_or_default();
                format!(
                    "failed to apply hunk #{} in `{display_path}` ({reason}). Expected lines:\n{preview}{closest}",
                    hunk_idx + 1
                )
            })?;

        let end = found + hunk.old_lines.len();
        lines.splice(found..end, hunk.new_lines.iter().cloned());
        cursor = found + hunk.new_lines.len();
    }

    if lines.is_empty() {
        return Ok(String::new());
    }
    let mut joined = lines.join(eol);
    if had_trailing_newline || orig_was_empty {
        joined.push_str(eol);
    }
    Ok(joined)
}

fn find_context_header(lines: &[String], header: &str, start: usize) -> Option<usize> {
    let target = header.trim();
    if target.is_empty() || start >= lines.len() {
        return None;
    }
    // 1. Exact line match
    if let Some(pos) = lines[start..].iter().position(|l| l == header) {
        return Some(start + pos);
    }
    // 2. Trimmed equality
    if let Some(pos) = lines[start..].iter().position(|l| l.trim() == target) {
        return Some(start + pos);
    }
    // 3. Substring containment (useful for `@@ fn foo` matching `pub async fn foo(x: i32) {`)
    lines[start..]
        .iter()
        .position(|l| l.contains(target))
        .map(|pos| start + pos)
}

/// Locate `pattern` inside `lines[start..]` using progressively looser equivalence classes:
/// 1. Exact line equality
/// 2. Trailing-whitespace trimmed equality
/// 3. Both-ends trimmed equality (guarded against ambiguous tiny snippets)
/// 4. Unicode punctuation normalization (smart quotes/dashes/NBSP -> ASCII)
fn seek_sequence(
    lines: &[String],
    pattern: &[String],
    start: usize,
    is_eof: bool,
    anchored: bool,
) -> Result<usize, String> {
    if pattern.len() > lines.len() || start > lines.len().saturating_sub(pattern.len()) {
        return Err("hunk is longer than remaining file lines".to_owned());
    }
    let last_possible = lines.len() - pattern.len();

    // Helper: check a specific candidate index under predicate `eq`.
    let matches_at = |idx: usize, eq: fn(&str, &str) -> bool| -> bool {
        pattern
            .iter()
            .enumerate()
            .all(|(off, pat)| eq(&lines[idx + off], pat))
    };

    // Pass 1: Exact match
    if is_eof && last_possible >= start && matches_at(last_possible, eq_exact) {
        return Ok(last_possible);
    }
    for idx in start..=last_possible {
        if matches_at(idx, eq_exact) {
            return Ok(idx);
        }
    }

    // Pass 2: Trailing whitespace trimmed
    if is_eof && last_possible >= start && matches_at(last_possible, eq_trim_end) {
        return Ok(last_possible);
    }
    for idx in start..=last_possible {
        if matches_at(idx, eq_trim_end) {
            return Ok(idx);
        }
    }

    // Pass 3: Leading & trailing whitespace trimmed (require uniqueness for tiny unanchored snippets)
    if is_eof && last_possible >= start && matches_at(last_possible, eq_trim) {
        return Ok(last_possible);
    }
    let trim_matches: Vec<usize> = (start..=last_possible)
        .filter(|&idx| matches_at(idx, eq_trim))
        .collect();
    if trim_matches.len() == 1 {
        return Ok(trim_matches[0]);
    }
    if trim_matches.len() > 1 {
        if anchored || pattern.len() >= 3 {
            return Ok(trim_matches[0]);
        }
        return Err(format!(
            "ambiguous whitespace-trimmed match ({} occurrences); provide more surrounding context lines",
            trim_matches.len()
        ));
    }

    // Pass 4: Unicode typography normalization (curly quotes / en-em dashes / NBSP)
    if is_eof && last_possible >= start && matches_at(last_possible, eq_unicode_normalized) {
        return Ok(last_possible);
    }
    let norm_matches: Vec<usize> = (start..=last_possible)
        .filter(|&idx| matches_at(idx, eq_unicode_normalized))
        .collect();
    if norm_matches.len() == 1 {
        return Ok(norm_matches[0]);
    }
    if norm_matches.len() > 1 {
        return Err(format!(
            "ambiguous normalized match ({} occurrences); provide more surrounding context lines",
            norm_matches.len()
        ));
    }

    Err("context/old lines not found in file".to_owned())
}

/// Locate a unique match anywhere in `lines` for out-of-order multi-hunk recovery.
/// Refuses to guess if multiple occurrences exist.
fn seek_sequence_unique_anywhere(lines: &[String], pattern: &[String]) -> Result<usize, String> {
    if pattern.is_empty() || pattern.len() > lines.len() {
        return Err("context/old lines not found in file".to_owned());
    }
    let last_possible = lines.len() - pattern.len();
    let predicates: [fn(&str, &str) -> bool; 4] =
        [eq_exact, eq_trim_end, eq_trim, eq_unicode_normalized];
    for eq in predicates {
        let mut first_hit: Option<usize> = None;
        let mut ambiguous = false;
        for idx in 0..=last_possible {
            let matched = pattern
                .iter()
                .enumerate()
                .all(|(off, pat)| eq(&lines[idx + off], pat));
            if matched {
                if first_hit.is_some() {
                    ambiguous = true;
                    break;
                }
                first_hit = Some(idx);
            }
        }
        if ambiguous {
            return Err("pattern matches multiple locations in file".to_owned());
        }
        if let Some(hit) = first_hit {
            return Ok(hit);
        }
    }
    Err("context/old lines not found in file".to_owned())
}

fn ascii_ident_tokens(s: &str) -> HashSet<&str> {
    s.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|tok| !tok.is_empty())
        .collect()
}

/// Find the closest matching numbered window in `file_lines` for failed `apply_patch` / `edit`
/// hunks so the model can self-correct without wasting an extra full-file `read` round.
pub(super) fn format_closest_file_window(
    file_lines: &[String],
    query_lines: &[&str],
    max_window_lines: usize,
    max_chars: usize,
) -> Option<String> {
    if file_lines.is_empty()
        || file_lines.len() > 20_000
        || query_lines.is_empty()
        || max_window_lines == 0
        || max_chars == 0
    {
        return None;
    }
    let q_nonempty: Vec<&str> = query_lines
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .take(12)
        .collect();
    if q_nonempty.is_empty() {
        return None;
    }
    let q_tokens: Vec<HashSet<&str>> = q_nonempty.iter().map(|q| ascii_ident_tokens(q)).collect();

    let mut line_scores = Vec::with_capacity(file_lines.len());
    for line in file_lines {
        let fl = line.trim();
        if fl.is_empty() {
            line_scores.push(0usize);
            continue;
        }
        let fl_toks = ascii_ident_tokens(fl);
        let mut best_for_line = 0usize;
        for (qi, &q) in q_nonempty.iter().enumerate() {
            let score = if fl == q {
                10
            } else if fl.len().min(q.len()) >= 6 && (fl.contains(q) || q.contains(fl)) {
                6
            } else {
                let qt = &q_tokens[qi];
                let mut shared = 0usize;
                let mut has_long_shared = false;
                for &tok in &fl_toks {
                    if qt.contains(tok) {
                        shared += 1;
                        if tok.len() >= 5 {
                            has_long_shared = true;
                        }
                    }
                }
                if shared >= 2 || (shared == 1 && has_long_shared) {
                    (shared * 5) / fl_toks.len().max(qt.len()).max(1)
                } else {
                    0
                }
            };
            if score > best_for_line {
                best_for_line = score;
            }
        }
        line_scores.push(best_for_line);
    }

    let win_len = q_nonempty.len().clamp(1, 8).min(file_lines.len());
    let mut prefix = Vec::with_capacity(file_lines.len() + 1);
    prefix.push(0usize);
    for &s in &line_scores {
        prefix.push(prefix.last().copied().unwrap_or(0) + s);
    }

    let mut best_score = 0usize;
    let mut best_start = 0usize;
    for start in 0..=(file_lines.len() - win_len) {
        let score = prefix[start + win_len] - prefix[start];
        if score > best_score {
            best_score = score;
            best_start = start;
        }
    }
    if best_score < 4 {
        return None;
    }

    let mut disp_start = best_start.saturating_sub(1);
    let mut disp_end = (best_start + win_len + 1).min(file_lines.len());
    if disp_end - disp_start > max_window_lines {
        disp_start = best_start;
        disp_end = (best_start + max_window_lines).min(file_lines.len());
    }

    let mut rendered = String::new();
    for idx in disp_start..disp_end {
        if idx > disp_start {
            rendered.push('\n');
        }
        rendered.push_str(&format!("L{}: {}", idx + 1, file_lines[idx]));
    }
    if rendered.len() > max_chars {
        let mut cut = max_chars.saturating_sub(3);
        while cut > 0 && !rendered.is_char_boundary(cut) {
            cut -= 1;
        }
        rendered.truncate(cut);
        rendered.push_str("...");
    }

    Some(format!(
        "Closest lines in file (L{}..L{}):\n{}",
        disp_start + 1,
        disp_end,
        rendered
    ))
}

fn eq_exact(a: &str, b: &str) -> bool {
    a == b
}

fn eq_trim_end(a: &str, b: &str) -> bool {
    a.trim_end() == b.trim_end()
}

fn eq_trim(a: &str, b: &str) -> bool {
    a.trim() == b.trim()
}

fn eq_unicode_normalized(a: &str, b: &str) -> bool {
    normalize_unicode_punct(a.trim()) == normalize_unicode_punct(b.trim())
}

fn normalize_unicode_punct(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' | '\u{2014}' | '\u{2015}'
            | '\u{2212}' => '-',
            '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' => '\'',
            '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{201F}' => '"',
            '\u{00A0}' | '\u{2002}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' => ' ',
            other => other,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn multi_file_add_update_move_delete_in_single_patch() {
        let dir = tempdir().unwrap();
        let root = dir.path();

        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("src/lib.rs"),
            "pub fn alpha() -> i32 {\n    1\n}\n\npub fn beta() -> i32 {\n    2\n}\n",
        )
        .unwrap();
        std::fs::write(root.join("old_script.sh"), "#!/bin/sh\necho old\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(
                root.join("old_script.sh"),
                std::fs::Permissions::from_mode(0o755),
            )
            .unwrap();
        }
        std::fs::write(root.join("obsolete.txt"), "remove me\n").unwrap();

        let patch = r#"*** Begin Patch
*** Add File: src/new_mod.rs
+pub fn gamma() -> i32 {
+    3
+}
*** Update File: src/lib.rs
@@ pub fn alpha() -> i32 {
 pub fn alpha() -> i32 {
-    1
+    10
 }
@@ pub fn beta() -> i32 {
 pub fn beta() -> i32 {
-    2
+    20
 }
*** Update File: old_script.sh
*** Move to: bin/new_script.sh
@@
 #!/bin/sh
-echo old
+echo new
*** Delete File: obsolete.txt
*** End Patch"#;

        let out = execute_apply_patch(&json!({ "patch": patch }), root);
        assert!(out.ok, "apply_patch failed: {}", out.content);
        let parsed: Value = serde_json::from_str(&out.content).unwrap();
        assert_eq!(parsed["files_changed"], 4);
        assert_eq!(parsed["hunks_applied"], 3);

        assert_eq!(
            std::fs::read_to_string(root.join("src/new_mod.rs")).unwrap(),
            "pub fn gamma() -> i32 {\n    3\n}\n"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("src/lib.rs")).unwrap(),
            "pub fn alpha() -> i32 {\n    10\n}\n\npub fn beta() -> i32 {\n    20\n}\n"
        );
        assert!(!root.join("old_script.sh").exists());
        assert_eq!(
            std::fs::read_to_string(root.join("bin/new_script.sh")).unwrap(),
            "#!/bin/sh\necho new\n"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(root.join("bin/new_script.sh"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(
                mode, 0o755,
                "moved script must preserve executable mode 0755, got {mode:o}"
            );
        }
        assert!(!root.join("obsolete.txt").exists());
    }

    #[test]
    fn atomic_prevalidation_leaves_disk_untouched_when_later_file_fails() {
        let dir = tempdir().unwrap();
        let root = dir.path();

        std::fs::write(root.join("a.txt"), "hello\nworld\n").unwrap();
        std::fs::write(root.join("b.txt"), "foo\nbar\n").unwrap();

        let bad_patch = r#"*** Begin Patch
*** Add File: created_should_not_exist.txt
+should never touch disk
*** Update File: a.txt
@@
-hello
+HELLO
 world
*** Update File: b.txt
@@
-THIS_LINE_DOES_NOT_EXIST
+replacement
*** End Patch"#;

        let out = execute_apply_patch(&json!({ "patch": bad_patch }), root);
        assert!(!out.ok, "patch with non-matching hunk must fail");
        assert!(out.content.contains("b.txt"));
        assert!(
            !root.join("created_should_not_exist.txt").exists(),
            "atomic rollback failed: Add File leaked to disk"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("a.txt")).unwrap(),
            "hello\nworld\n",
            "atomic rollback failed: earlier Update File leaked to disk"
        );
    }

    #[test]
    fn handles_crlf_fuzzy_whitespace_eof_anchor_and_markdown_fences() {
        let dir = tempdir().unwrap();
        let root = dir.path();

        std::fs::write(
            root.join("win.txt"),
            "line1  \r\n    indented()\r\nfooter\r\n",
        )
        .unwrap();

        // Wrapped in ```diff fence, uses `input` alias, trailing/leading ws drift, and *** End of File.
        let patch = "```diff\n*** Begin Patch\n*** Update File: win.txt\n@@ -1,3 +1,4 @@\n line1\n-  indented()\n+    updated_indented()\n footer\n+appended\n*** End of File\n*** End Patch\n```";

        let out = execute_apply_patch(&json!({ "input": patch }), root);
        assert!(out.ok, "apply_patch failed: {}", out.content);
        assert_eq!(
            std::fs::read_to_string(root.join("win.txt")).unwrap(),
            "line1\r\n    updated_indented()\r\nfooter\r\nappended\r\n"
        );
    }

    #[test]
    fn supports_pure_rename_without_hunks_and_chained_add_then_update() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("before.txt"), "unchanged\n").unwrap();

        let patch = r#"*** Begin Patch
*** Update File: before.txt
*** Move to: after.txt
*** Add File: chain.txt
+one
+two
*** Update File: chain.txt
@@
 one
-two
+TWO
*** End Patch"#;

        let out = execute_apply_patch(&json!({ "patch": patch }), root);
        assert!(out.ok, "apply_patch failed: {}", out.content);
        assert!(!root.join("before.txt").exists());
        assert_eq!(
            std::fs::read_to_string(root.join("after.txt")).unwrap(),
            "unchanged\n"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("chain.txt")).unwrap(),
            "one\nTWO\n"
        );
    }

    #[test]
    fn rejects_ambiguous_tiny_whitespace_only_match_without_anchor() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("dup.rs"), "    }\n    x();\n        }\n").unwrap();

        let patch = r#"*** Begin Patch
*** Update File: dup.rs
@@
-}
+    } // edited
*** End Patch"#;

        let out = execute_apply_patch(&json!({ "patch": patch }), root);
        assert!(!out.ok, "ambiguous tiny trimmed match must fail safely");
        assert!(
            out.content.contains("ambiguous"),
            "error should explain ambiguity: {}",
            out.content
        );
    }

    #[test]
    fn handles_blank_context_line_without_leading_space_and_preserves_no_trailing_newline() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("no_nl.txt"), "first\n\nlast").unwrap();

        // Notice the empty line between ` first` and `-last` omits the leading space.
        let patch = "*** Begin Patch\n*** Update File: no_nl.txt\n@@\n first\n\n-last\n+LAST\n*** End Patch";

        let out = execute_apply_patch(&json!({ "patch": patch }), root);
        assert!(out.ok, "apply_patch failed: {}", out.content);
        assert_eq!(
            std::fs::read_to_string(root.join("no_nl.txt")).unwrap(),
            "first\n\nLAST"
        );
    }

    #[test]
    fn tolerates_blank_separator_lines_between_file_sections() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("a.rs"), "fn a() {\n    1\n}\n").unwrap();
        std::fs::write(root.join("b.rs"), "fn b() {\n    2\n}\n").unwrap();

        let patch = r#"*** Begin Patch
*** Update File: a.rs
@@
 fn a() {
-    1
+    10
 }

*** Update File: b.rs
@@
 fn b() {
-    2
+    20
 }

*** Add File: c.rs
+fn c() {}

*** End Patch"#;

        let out = execute_apply_patch(&json!({ "patch": patch }), root);
        assert!(out.ok, "apply_patch failed: {}", out.content);
        assert_eq!(
            std::fs::read_to_string(root.join("a.rs")).unwrap(),
            "fn a() {\n    10\n}\n"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("b.rs")).unwrap(),
            "fn b() {\n    20\n}\n"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("c.rs")).unwrap(),
            "fn c() {}\n"
        );
    }

    #[test]
    fn apply_patch_recovers_out_of_order_unique_hunks() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        std::fs::write(
            root.join("order.rs"),
            "fn alpha() {\n    let a = 1;\n}\n\nfn beta() {\n    let b = 2;\n}\n",
        )
        .unwrap();

        let patch = r#"*** Begin Patch
*** Update File: order.rs
@@
 fn beta() {
-    let b = 2;
+    let b = 20;
 }
@@
 fn alpha() {
-    let a = 1;
+    let a = 10;
 }
*** End Patch"#;

        let out = execute_apply_patch(&json!({ "patch": patch }), root);
        assert!(
            out.ok,
            "out-of-order unique hunks should recover: {}",
            out.content
        );
        assert_eq!(
            std::fs::read_to_string(root.join("order.rs")).unwrap(),
            "fn alpha() {\n    let a = 10;\n}\n\nfn beta() {\n    let b = 20;\n}\n"
        );
    }

    #[test]
    fn apply_patch_mismatch_error_includes_closest_actual_lines() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        std::fs::write(
            root.join("target.rs"),
            "fn first() {}\n\nfn parse_expr_node(tokens: &[Token], depth: usize) -> i64 {\n    let value = 42;\n    value\n}\n\nfn last() {}\n",
        )
        .unwrap();

        let patch = r#"*** Begin Patch
*** Update File: target.rs
@@
 fn parse_expr_node(tokens: &[Token], depth: usize) -> i64 {
-    let wrong_name = 99;
+    let value = 100;
     value
 }
*** End Patch"#;

        let out = execute_apply_patch(&json!({ "patch": patch }), root);
        assert!(!out.ok, "mismatched patch must still fail");
        assert!(
            out.content.contains("Closest lines in file (L"),
            "missing closest window hint: {}",
            out.content
        );
        assert!(
            out.content.contains("L4:     let value = 42;"),
            "closest window should include numbered actual line: {}",
            out.content
        );
    }

    #[test]
    fn parses_wrapperless_file_header_patches_and_rejects_malformed_inputs() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("demo.rs"), "pub fn val() -> i32 { 1 }\n").unwrap();

        let wrapperless = "*** Update File: demo.rs\n@@\n-pub fn val() -> i32 { 1 }\n+pub fn val() -> i32 { 2 }\n";
        let out = execute_apply_patch(&json!({ "patch": wrapperless }), root);
        assert!(out.ok, "wrapperless patch should succeed: {}", out.content);
        assert_eq!(
            std::fs::read_to_string(root.join("demo.rs")).unwrap(),
            "pub fn val() -> i32 { 2 }\n"
        );

        let no_headers = execute_apply_patch(&json!({ "patch": "plain random text" }), root);
        assert!(!no_headers.ok);
        assert!(no_headers
            .content
            .contains("missing `*** Begin Patch` header"));

        let reversed = execute_apply_patch(
            &json!({ "patch": "*** End Patch\n*** Update File: demo.rs\n@@\n-2\n+3\n" }),
            root,
        );
        assert!(!reversed.ok);
    }

    #[test]
    fn accepts_end_patch_marker_with_trailing_stars() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("demo.rs"), "pub fn val() -> i32 { 1 }\n").unwrap();

        let patch = "*** Update File: demo.rs\n@@\n-pub fn val() -> i32 { 1 }\n+pub fn val() -> i32 { 2 }\n*** End Patch ***";
        let out = execute_apply_patch(&json!({ "patch": patch }), root);
        assert!(
            out.ok,
            "trailing-star end marker should parse: {}",
            out.content
        );
        assert_eq!(
            std::fs::read_to_string(root.join("demo.rs")).unwrap(),
            "pub fn val() -> i32 { 2 }\n"
        );
    }

    #[test]
    fn strips_trailing_stars_from_header_paths() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("demo.rs"), "pub fn val() -> i32 { 1 }\n").unwrap();

        let patch = "*** Begin Patch\n*** Update File: demo.rs ***\n@@\n-pub fn val() -> i32 { 1 }\n+pub fn val() -> i32 { 2 }\n*** End Patch";
        let out = execute_apply_patch(&json!({ "patch": patch }), root);
        assert!(
            out.ok,
            "header path with trailing stars should apply: {}",
            out.content
        );
        assert_eq!(
            std::fs::read_to_string(root.join("demo.rs")).unwrap(),
            "pub fn val() -> i32 { 2 }\n"
        );
        assert!(
            !root.join("demo.rs ***").exists(),
            "must never create a file whose name keeps the trailing stars"
        );
    }

    #[test]
    fn plain_end_patch_marker_still_parses() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("demo.rs"), "pub fn val() -> i32 { 1 }\n").unwrap();

        let plain = "*** Begin Patch\n*** Update File: demo.rs\n@@\n-pub fn val() -> i32 { 1 }\n+pub fn val() -> i32 { 2 }\n*** End Patch";
        let out = execute_apply_patch(&json!({ "patch": plain }), root);
        assert!(out.ok, "plain end marker must keep working: {}", out.content);

        let indented = "*** Begin Patch\n*** Update File: demo.rs\n@@\n-pub fn val() -> i32 { 2 }\n+pub fn val() -> i32 { 3 }\n   *** End Patch";
        let out2 = execute_apply_patch(&json!({ "patch": indented }), root);
        assert!(
            out2.ok,
            "leading-whitespace end marker must keep working: {}",
            out2.content
        );
        assert_eq!(
            std::fs::read_to_string(root.join("demo.rs")).unwrap(),
            "pub fn val() -> i32 { 3 }\n"
        );
    }

    #[test]
    fn still_rejects_invalid_hunk_lines() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("demo.rs"), "pub fn val() -> i32 { 1 }\n").unwrap();

        let patch = "*** Begin Patch\n*** Update File: demo.rs\n@@\n-pub fn val() -> i32 { 1 }\n+pub fn val() -> i32 { 2 }\nbogus line\n*** End Patch";
        let out = execute_apply_patch(&json!({ "patch": patch }), root);
        assert!(!out.ok, "invalid hunk line must still be rejected");
        assert!(
            out.content.contains("invalid hunk line"),
            "unexpected error: {}",
            out.content
        );
    }
}
