use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

const READ_CAP: usize = 128 * 1024;
const BLOB_CAP: usize = 8 * 1024 * 1024;

pub fn canonicalize_workspace(raw: &Path) -> Result<PathBuf, String> {
    let canonical = fs::canonicalize(raw).map_err(|error| format!("工作区打不开：{error}"))?;
    if !canonical.is_dir() {
        return Err("工作区必须是已经存在的目录".into());
    }
    Ok(canonical)
}

/// Resolve the active workspace for a node: prefer explicit `--cwd`, otherwise current working
/// directory (`pwd`) rather than exposing the entire user home directory by default.
pub fn resolve_workspace(explicit_cwd: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = explicit_cwd {
        return canonicalize_workspace(path).ok();
    }
    std::env::current_dir()
        .ok()
        .and_then(|dir| canonicalize_workspace(&dir).ok())
}

pub fn resolve_default_full_disk_cwd(explicit_cwd: Option<&Path>) -> PathBuf {
    if let Some(p) = explicit_cwd.and_then(|c| canonicalize_workspace(c).ok()) {
        return p;
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        if let Ok(canon) = canonicalize_workspace(Path::new(&home)) {
            return canon;
        }
    }
    if let Some(ws) = resolve_workspace(None) {
        return ws;
    }
    if cfg!(windows) {
        PathBuf::from("C:\\")
    } else {
        PathBuf::from("/")
    }
}

pub async fn execute_device_command(
    workspace: &Path,
    read_only: bool,
    command: &str,
    arguments: &Value,
) -> Result<Value, String> {
    execute_device_command_with_scope(workspace, false, read_only, command, arguments).await
}

/// Handle an incoming WebSocket `device_command` JSON frame against `workspace` and produce the
/// corresponding `device_result` JSON frame (returns `None` for non-`device_command` frames).
pub async fn device_command_reply(
    workspace: &Path,
    read_only: bool,
    value: &Value,
) -> Option<Value> {
    if value.get("type").and_then(Value::as_str) != Some("device_command") {
        return None;
    }
    let request_id = value.get("requestId").and_then(Value::as_str).unwrap_or("");
    let command = value.get("command").and_then(Value::as_str).unwrap_or("");
    let arguments = value.get("arguments").cloned().unwrap_or_else(|| json!({}));
    let (ok, result) = match execute_device_command(workspace, read_only, command, &arguments).await
    {
        Ok(result) => (true, result),
        Err(error) => (false, json!({ "error": error })),
    };
    Some(json!({
        "type": "device_result",
        "requestId": request_id,
        "ok": ok,
        "result": result,
    }))
}

pub async fn execute_device_command_with_scope(
    workspace: &Path,
    full_disk: bool,
    read_only: bool,
    command: &str,
    arguments: &Value,
) -> Result<Value, String> {
    if command == "tool.exec" {
        if read_only {
            let name = arguments.get("name").and_then(Value::as_str).unwrap_or("");
            if matches!(
                name,
                "write"
                    | "edit"
                    | "apply_patch"
                    | "system_write_file"
                    | "system_edit_file"
                    | "bash"
                    | "shell"
                    | "system_terminal"
            ) {
                return Err(format!("node is in read-only mode; tool `{name}` denied"));
            }
        }
        return crate::tool_work::exec_with_scope(workspace, full_disk, arguments).await;
    }
    match command {
        "fs.read" => {
            let path_str = required_str(arguments, "path")?;
            let full = resolve_fs_target(workspace, full_disk, path_str)?;
            read_file_abs(&full, path_str)
        }
        "fs.read_bytes" => {
            let path_str = required_str(arguments, "path")?;
            let full = resolve_fs_target(workspace, full_disk, path_str)?;
            read_bytes_abs(&full, path_str)
        }
        "fs.write" => {
            if read_only {
                return Err("node is in read-only mode; fs.write denied".into());
            }
            let path_str = required_str(arguments, "path")?;
            let full = resolve_fs_target_for_write(workspace, full_disk, path_str)?;
            if let Some(b64) = arguments.get("content_base64").and_then(Value::as_str) {
                let bytes = base64::Engine::decode(
                    &base64::engine::general_purpose::STANDARD,
                    b64.trim(),
                )
                .map_err(|e| format!("invalid content_base64: {e}"))?;
                if bytes.len() > BLOB_CAP {
                    return Err("file_too_large".into());
                }
                write_bytes_abs(&full, path_str, &bytes)
            } else {
                let content = required_string(arguments, "content")?;
                if content.len() > BLOB_CAP {
                    return Err("file_too_large".into());
                }
                write_file_abs(&full, path_str, content)
            }
        }
        "fs.delete" => {
            if read_only {
                return Err("node is in read-only mode; fs.delete denied".into());
            }
            let path_str = required_str(arguments, "path")?;
            let full = resolve_fs_target(workspace, full_disk, path_str)?;
            delete_abs(workspace, full_disk, &full, path_str)
        }
        "fs.mkdir" => {
            if read_only {
                return Err("node is in read-only mode; fs.mkdir denied".into());
            }
            let path_str = required_str(arguments, "path")?;
            let full = resolve_fs_target(workspace, full_disk, path_str)?;
            mkdir_abs(&full, path_str)
        }
        "fs.rename" => {
            if read_only {
                return Err("node is in read-only mode; fs.rename denied".into());
            }
            let from_str = required_str(arguments, "from")?;
            let to_str = required_str(arguments, "to")?;
            let src = resolve_fs_target(workspace, full_disk, from_str)?;
            let dst = resolve_fs_target(workspace, full_disk, to_str)?;
            rename_abs(workspace, full_disk, &src, &dst, from_str, to_str)
        }
        "fs.copy" => {
            if read_only {
                return Err("node is in read-only mode; fs.copy denied".into());
            }
            let from_str = required_str(arguments, "from")?;
            let to_str = required_str(arguments, "to")?;
            let src = resolve_fs_target(workspace, full_disk, from_str)?;
            let dst = resolve_fs_target(workspace, full_disk, to_str)?;
            copy_abs(&src, &dst, from_str, to_str)
        }
        "fs.list" => {
            let rel = optional_str(arguments, "path").unwrap_or(".");
            if full_disk && is_root_list_request(rel) {
                #[cfg(windows)]
                {
                    return Ok(json!({ "path": "", "entries": windows_drive_entries() }));
                }
                #[cfg(not(windows))]
                {
                    return list_dir_abs(Path::new("/"), "");
                }
            }
            let full = resolve_fs_target(workspace, full_disk, rel)?;
            list_dir_abs(&full, rel)
        }
        _ => Err("command_unknown".into()),
    }
}

pub(crate) fn is_root_list_request(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.is_empty()
        || trimmed == "."
        || trimmed == "/"
        || trimmed == "\\"
        || trimmed == "__drives__"
}

pub(crate) fn strip_leading_slash_before_drive(raw: &str) -> &str {
    let bytes = raw.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
        &raw[1..]
    } else {
        raw
    }
}

pub(crate) fn normalize_windows_drive_path_for(
    raw: &str,
    is_windows: bool,
) -> std::borrow::Cow<'_, str> {
    let stripped = strip_leading_slash_before_drive(raw);
    if !is_windows {
        return std::borrow::Cow::Borrowed(stripped);
    }
    let bytes = stripped.as_bytes();
    if bytes.len() == 2 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() {
        let drive = (bytes[1] as char).to_ascii_uppercase();
        return std::borrow::Cow::Owned(format!("{drive}:\\"));
    }
    if bytes.len() >= 3
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && (bytes[2] == b'/' || bytes[2] == b'\\')
    {
        let drive = (bytes[1] as char).to_ascii_uppercase();
        return std::borrow::Cow::Owned(format!("{drive}:{}", &stripped[2..]));
    }
    std::borrow::Cow::Borrowed(stripped)
}

pub(crate) fn is_windows_drive_only(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

#[cfg(windows)]
pub(crate) fn windows_drive_entries() -> Vec<Value> {
    let mut entries = Vec::new();
    for letter in b'A'..=b'Z' {
        let ch = letter as char;
        let probe = format!("{ch}:\\");
        if Path::new(&probe).is_dir() {
            entries.push(json!({ "name": format!("{ch}:"), "kind": "dir", "size": 0 }));
        }
    }
    entries
}

#[cfg(not(windows))]
#[allow(dead_code)]
pub(crate) fn windows_drive_entries() -> Vec<Value> {
    Vec::new()
}

fn resolve_full_disk_fs_path(default_cwd: &Path, user_path: &str) -> Result<PathBuf, String> {
    let trimmed = user_path.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("path_empty".into());
    }
    let normalized_drive = normalize_windows_drive_path_for(trimmed, cfg!(windows));
    let clean = normalized_drive.as_ref();
    let candidate = if is_windows_drive_only(clean) {
        PathBuf::from(format!("{clean}\\"))
    } else if Path::new(clean).is_absolute()
        || clean.as_bytes().get(1..3).is_some_and(|s| s == b":/" || s == b":\\")
    {
        PathBuf::from(clean)
    } else if !cfg!(windows) {
        // On Unix virtual root browsing (`""` -> `/`, `"home/user"` -> `/home/user`),
        // map non-dot relative paths directly under `/`.
        if clean == "." {
            PathBuf::from("/")
        } else {
            Path::new("/").join(clean)
        }
    } else {
        default_cwd.join(clean)
    };
    let normalized = normalize(&candidate);
    if normalized.exists() {
        fs::canonicalize(&normalized).map_err(|e| e.to_string())
    } else {
        Ok(normalized)
    }
}

fn resolve_fs_target(workspace: &Path, full_disk: bool, user_path: &str) -> Result<PathBuf, String> {
    if full_disk {
        resolve_full_disk_fs_path(workspace, user_path)
    } else {
        resolve_inside(workspace, user_path)
    }
}

fn resolve_fs_target_for_write(
    workspace: &Path,
    full_disk: bool,
    user_path: &str,
) -> Result<PathBuf, String> {
    if !full_disk {
        let full = resolve_inside(workspace, user_path)?;
        if full.is_dir() {
            return Err("not_a_file".into());
        }
        if let Some(parent) = full.parent() {
            if !within(workspace, parent) {
                return Err("path_escapes_workspace".into());
            }
        }
        return Ok(full);
    }
    let full = resolve_full_disk_fs_path(workspace, user_path)?;
    if full.is_dir() {
        return Err("not_a_file".into());
    }
    Ok(full)
}

fn required_str<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    match value.get(key) {
        Some(Value::String(text)) if !text.is_empty() => Ok(text.as_str()),
        Some(Value::String(_)) => Err("path_empty".into()),
        Some(_) => Err(format!("bad_{key}")),
        None => Err(format!("missing_{key}")),
    }
}

fn required_string<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    match value.get(key) {
        Some(Value::String(text)) => Ok(text.as_str()),
        Some(_) => Err(format!("bad_{key}")),
        None => Err(format!("missing_{key}")),
    }
}

fn optional_str<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn read_file_abs(full: &Path, user_path: &str) -> Result<Value, String> {
    let metadata = fs::metadata(full).map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err("not_a_file".into());
    }
    if metadata.len() > READ_CAP as u64 {
        return Err("file_too_large".into());
    }
    let bytes = fs::read(full).map_err(|error| error.to_string())?;
    let content = String::from_utf8(bytes).map_err(|_| "not_utf8".to_owned())?;
    Ok(json!({ "path": user_path, "content": content }))
}

fn read_bytes_abs(full: &Path, user_path: &str) -> Result<Value, String> {
    let metadata = fs::metadata(full).map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err("not_a_file".into());
    }
    if metadata.len() > BLOB_CAP as u64 {
        return Err("file_too_large".into());
    }
    let bytes = fs::read(full).map_err(|error| error.to_string())?;
    if bytes.len() > BLOB_CAP {
        return Err("file_too_large".into());
    }
    Ok(json!({
        "path": user_path,
        "size": bytes.len(),
        "content_base64": base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            &bytes,
        ),
    }))
}

fn write_file_abs(full: &Path, user_path: &str, content: &str) -> Result<Value, String> {
    write_bytes_abs(full, user_path, content.as_bytes())
}

fn write_bytes_abs(full: &Path, user_path: &str, bytes: &[u8]) -> Result<Value, String> {
    if full.is_dir() {
        return Err("not_a_file".into());
    }
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    fs::write(full, bytes).map_err(|error| error.to_string())?;
    Ok(json!({ "path": user_path, "bytes": bytes.len() }))
}

fn delete_abs(
    workspace: &Path,
    full_disk: bool,
    full: &Path,
    user_path: &str,
) -> Result<Value, String> {
    if full.parent().is_none() {
        return Err("cannot_delete_root".into());
    }
    if !full_disk {
        if let Ok(canon_ws) = fs::canonicalize(workspace) {
            if canon_ws == full {
                return Err("cannot_delete_root".into());
            }
        }
    }
    let meta = fs::symlink_metadata(full).map_err(|error| error.to_string())?;
    if meta.is_dir() {
        fs::remove_dir_all(full).map_err(|error| error.to_string())?;
    } else {
        fs::remove_file(full).map_err(|error| error.to_string())?;
    }
    Ok(json!({ "ok": true, "path": user_path, "deleted": true }))
}

fn mkdir_abs(full: &Path, user_path: &str) -> Result<Value, String> {
    if full.exists() {
        return Err("already_exists".into());
    }
    fs::create_dir_all(full).map_err(|error| error.to_string())?;
    Ok(json!({ "ok": true, "path": user_path, "kind": "directory" }))
}

fn is_same_or_descendant(parent: &Path, candidate: &Path) -> bool {
    candidate == parent || candidate.starts_with(parent)
}

fn rename_abs(
    workspace: &Path,
    full_disk: bool,
    src: &Path,
    dst: &Path,
    from_str: &str,
    to_str: &str,
) -> Result<Value, String> {
    if src.parent().is_none() || dst.parent().is_none() {
        return Err("cannot_rename_root".into());
    }
    if !full_disk {
        if let Ok(canon_ws) = fs::canonicalize(workspace) {
            if canon_ws == src || canon_ws == dst {
                return Err("cannot_rename_root".into());
            }
        }
    }
    if !src.exists() {
        return Err("file_not_found".into());
    }
    if src == dst {
        return Ok(json!({ "ok": true, "from": from_str, "to": to_str }));
    }
    if src.is_dir() && is_same_or_descendant(src, dst) {
        return Err("invalid_move".into());
    }
    let case_only_same = cfg!(windows)
        && src
            .to_string_lossy()
            .eq_ignore_ascii_case(&dst.to_string_lossy());
    if dst.exists() && !case_only_same {
        return Err("already_exists".into());
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    if let Err(err) = fs::rename(src, dst) {
        // Cross-filesystem move fallback (e.g. C: -> D: on Windows or across mount points).
        let mut count = 0usize;
        copy_recursive(src, dst, &mut count, 5_000).map_err(|_| err.to_string())?;
        if src.is_dir() {
            fs::remove_dir_all(src).map_err(|e| e.to_string())?;
        } else {
            fs::remove_file(src).map_err(|e| e.to_string())?;
        }
    }
    Ok(json!({ "ok": true, "from": from_str, "to": to_str }))
}

fn copy_abs(src: &Path, dst: &Path, from_str: &str, to_str: &str) -> Result<Value, String> {
    if !src.exists() {
        return Err("file_not_found".into());
    }
    if dst.exists() {
        return Err("already_exists".into());
    }
    if src.is_dir() && is_same_or_descendant(src, dst) {
        return Err("invalid_move".into());
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let mut count = 0usize;
    copy_recursive(src, dst, &mut count, 5_000)?;
    Ok(json!({ "ok": true, "from": from_str, "to": to_str, "entries": count }))
}

fn copy_recursive(
    src: &Path,
    dst: &Path,
    count: &mut usize,
    max_entries: usize,
) -> Result<(), String> {
    *count += 1;
    if *count > max_entries {
        return Err("file_too_large".into());
    }
    let meta = fs::symlink_metadata(src).map_err(|e| e.to_string())?;
    if meta.is_dir() {
        fs::create_dir_all(dst).map_err(|e| e.to_string())?;
        for entry in fs::read_dir(src).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            copy_recursive(&entry.path(), &dst.join(entry.file_name()), count, max_entries)?;
        }
    } else {
        fs::copy(src, dst).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn list_dir_abs(full: &Path, user_path: &str) -> Result<Value, String> {
    if !full.is_dir() {
        return Err("not_a_directory".into());
    }
    let mut entries = Vec::new();
    for entry in fs::read_dir(full).map_err(|error| error.to_string())? {
        let Ok(entry) = entry else {
            continue;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        let kind = match entry.file_type() {
            Ok(kind) if kind.is_dir() => "dir",
            Ok(kind) if kind.is_file() => "file",
            Ok(kind) if kind.is_symlink() => "link",
            _ => "other",
        };
        let size = if kind == "file" {
            entry.metadata().map(|meta| meta.len()).unwrap_or(0)
        } else {
            0
        };
        entries.push(json!({ "name": name, "kind": kind, "size": size }));
    }
    entries.sort_by(|left, right| {
        left["name"]
            .as_str()
            .unwrap_or("")
            .cmp(right["name"].as_str().unwrap_or(""))
    });
    Ok(json!({ "path": user_path, "entries": entries }))
}

fn resolve_inside(root: &Path, user_path: &str) -> Result<PathBuf, String> {
    if user_path.is_empty() {
        return Err("path_empty".into());
    }
    let user = Path::new(user_path);
    if user.is_absolute() {
        return Err("path_not_relative".into());
    }
    let lexical = normalize(&root.join(user));
    if !within(root, &lexical) {
        return Err("path_escapes_workspace".into());
    }
    if lexical.exists() {
        let canonical = fs::canonicalize(&lexical).map_err(|error| error.to_string())?;
        if !within(root, &canonical) {
            return Err("path_escapes_workspace".into());
        }
        return Ok(canonical);
    }
    let mut cursor = lexical.as_path();
    let mut pending = Vec::new();
    while !cursor.exists() {
        let Some(name) = cursor.file_name() else {
            return Err("path_escapes_workspace".into());
        };
        pending.push(name.to_os_string());
        cursor = cursor
            .parent()
            .ok_or_else(|| "path_escapes_workspace".to_owned())?;
    }
    let ancestor = fs::canonicalize(cursor).map_err(|error| error.to_string())?;
    if !within(root, &ancestor) {
        return Err("path_escapes_workspace".into());
    }
    let mut full = ancestor;
    for name in pending.iter().rev() {
        full.push(name);
    }
    let full = normalize(&full);
    if !within(root, &full) {
        return Err("path_escapes_workspace".into());
    }
    Ok(full)
}

fn within(root: &Path, candidate: &Path) -> bool {
    candidate == root || candidate.starts_with(root)
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn full_disk_allows_outside_workspace_while_sandbox_blocks_and_read_only_enforced() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        let sibling = dir.path().join("other-drive");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&sibling).unwrap();

        let outside_file = sibling.join("hello.txt");
        fs::write(&outside_file, "from-other-disk").unwrap();
        let outside_str = outside_file.display().to_string();

        // Sandboxed mode rejects paths outside workspace
        assert!(
            execute_device_command_with_scope(
                &ws,
                false,
                false,
                "fs.read",
                &json!({ "path": outside_str }),
            )
            .await
            .is_err()
        );

        // Full-disk mode reads and writes outside workspace
        let read_res = execute_device_command_with_scope(
            &ws,
            true,
            false,
            "fs.read",
            &json!({ "path": outside_file.display().to_string() }),
        )
        .await
        .unwrap();
        assert_eq!(read_res["content"], "from-other-disk");

        let new_file = sibling.join("sub").join("created.txt");
        execute_device_command_with_scope(
            &ws,
            true,
            false,
            "fs.write",
            &json!({ "path": new_file.display().to_string(), "content": "ok-disk" }),
        )
        .await
        .unwrap();
        assert_eq!(fs::read_to_string(&new_file).unwrap(), "ok-disk");

        // Read-only still blocks writes even in full-disk mode
        assert!(
            execute_device_command_with_scope(
                &ws,
                true,
                true,
                "fs.write",
                &json!({ "path": new_file.display().to_string(), "content": "blocked" }),
            )
            .await
            .is_err()
        );

        // tool.exec in full_disk can read & edit outside workspace too
        let tool_read = execute_device_command_with_scope(
            &ws,
            true,
            false,
            "tool.exec",
            &json!({ "name": "read", "arguments": { "path": new_file.display().to_string() } }),
        )
        .await
        .unwrap();
        assert_eq!(tool_read["text"], "ok-disk");

        // read_only also blocks apply_patch & fs.delete
        assert!(
            execute_device_command_with_scope(
                &ws,
                true,
                true,
                "tool.exec",
                &json!({ "name": "apply_patch", "arguments": { "patch": "*** Begin Patch\n*** End Patch" } }),
            )
            .await
            .is_err()
        );
        assert!(
            execute_device_command_with_scope(
                &ws,
                true,
                true,
                "fs.delete",
                &json!({ "path": new_file.display().to_string() }),
            )
            .await
            .is_err()
        );

        // fs.write binary base64 + fs.read_bytes roundtrip + fs.delete
        let bin_file = sibling.join("blob.bin");
        let b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, [1u8, 2, 3, 254]);
        execute_device_command_with_scope(
            &ws,
            true,
            false,
            "fs.write",
            &json!({ "path": bin_file.display().to_string(), "content_base64": b64 }),
        )
        .await
        .unwrap();
        let read_bin = execute_device_command_with_scope(
            &ws,
            true,
            false,
            "fs.read_bytes",
            &json!({ "path": bin_file.display().to_string() }),
        )
        .await
        .unwrap();
        assert_eq!(read_bin["content_base64"], b64);
        let del = execute_device_command_with_scope(
            &ws,
            true,
            false,
            "fs.delete",
            &json!({ "path": bin_file.display().to_string() }),
        )
        .await
        .unwrap();
        assert_eq!(del["deleted"], true);
        assert!(!bin_file.exists());

        // fs.mkdir + fs.copy + fs.rename roundtrip + read_only guard
        let mk_dir = sibling.join("sub-folder");
        execute_device_command_with_scope(
            &ws,
            true,
            false,
            "fs.mkdir",
            &json!({ "path": mk_dir.display().to_string() }),
        )
        .await
        .unwrap();
        assert!(mk_dir.is_dir());

        let copied_file = mk_dir.join("copied.txt");
        execute_device_command_with_scope(
            &ws,
            true,
            false,
            "fs.copy",
            &json!({
                "from": new_file.display().to_string(),
                "to": copied_file.display().to_string()
            }),
        )
        .await
        .unwrap();
        assert_eq!(fs::read_to_string(&copied_file).unwrap(), "ok-disk");

        let renamed_file = mk_dir.join("renamed.txt");
        execute_device_command_with_scope(
            &ws,
            true,
            false,
            "fs.rename",
            &json!({
                "from": copied_file.display().to_string(),
                "to": renamed_file.display().to_string()
            }),
        )
        .await
        .unwrap();
        assert!(!copied_file.exists());
        assert_eq!(fs::read_to_string(&renamed_file).unwrap(), "ok-disk");

        // read_only blocks mkdir / rename / copy
        assert!(
            execute_device_command_with_scope(
                &ws,
                true,
                true,
                "fs.mkdir",
                &json!({ "path": sibling.join("ro-dir").display().to_string() }),
            )
            .await
            .is_err()
        );
    }

    #[test]
    fn windows_drive_path_normalizer_converts_msys2_drive_paths_only() {
        assert_eq!(normalize_windows_drive_path_for("/c", true), "C:\\");
        assert_eq!(normalize_windows_drive_path_for("/c/", true), "C:/");
        assert_eq!(
            normalize_windows_drive_path_for("/c/Users/Alex", true),
            "C:/Users/Alex"
        );
        assert_eq!(
            normalize_windows_drive_path_for("/D:\\Work\\repo", true),
            "D:\\Work\\repo"
        );
        assert_eq!(
            normalize_windows_drive_path_for("/C:/Users/Alex", true),
            "C:/Users/Alex"
        );
        assert_eq!(
            normalize_windows_drive_path_for("/home/alex/app", true),
            "/home/alex/app"
        );
        assert_eq!(normalize_windows_drive_path_for("/tmp", true), "/tmp");
        assert_eq!(
            normalize_windows_drive_path_for("/c/Users/Alex", false),
            "/c/Users/Alex"
        );
    }
}
