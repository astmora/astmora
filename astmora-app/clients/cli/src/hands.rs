use std::fs;
use std::path::{Path, PathBuf};

use futures::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message;

use crate::cli::Socket;

const READ_CAP: usize = 128 * 1024;
const BLOB_CAP: usize = 8 * 1024 * 1024;

fn canonicalize_workspace(raw: &Path) -> Result<PathBuf, String> {
    let canonical = fs::canonicalize(raw).map_err(|error| format!("工作区打不开：{error}"))?;
    if !canonical.is_dir() {
        return Err("工作区必须是已经存在的目录".into());
    }
    Ok(canonical)
}

#[allow(dead_code)]
pub(crate) fn running_workspace() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|value| !value.is_empty()))?;
    default_workspace(Path::new(&home))
}

pub(crate) fn default_workspace(home: &Path) -> Option<PathBuf> {
    canonicalize_workspace(home).ok()
}

#[cfg(test)]
pub(crate) fn hello_body(client_id: &str, name: &str, workspace: Option<&Path>) -> Value {
    let mut hello = json!({
        "type": "hello",
        "clientId": client_id,
        "clientType": "cli",
        "protocolVersion": 1,
        "name": name,
        "os": std::env::consts::OS,
    });
    if let Some(workspace) = workspace {
        hello["hands"] = Value::Bool(true);
        hello["workspace"] = Value::String(workspace.display().to_string());
    }
    hello
}

pub(crate) async fn answer(
    socket: &mut Socket,
    workspace: &Path,
    value: &Value,
) -> Result<bool, String> {
    if let Some(frame) = workspace_tool_reply(workspace, value).await {
        socket
            .send(Message::Text(frame.to_string()))
            .await
            .map_err(|error| format!("结果没有送回：{error}"))?;
        return Ok(true);
    }
    let Some(frame) = command_reply(workspace, value) else {
        return Ok(false);
    };
    socket
        .send(Message::Text(frame.to_string()))
        .await
        .map_err(|error| format!("结果没有送回：{error}"))?;
    Ok(true)
}

pub(crate) fn command_reply(workspace: &Path, value: &Value) -> Option<Value> {
    if value.get("type").and_then(Value::as_str) != Some("device_command") {
        return None;
    }
    let request_id = value.get("requestId").and_then(Value::as_str).unwrap_or("");
    let command = value.get("command").and_then(Value::as_str).unwrap_or("");
    let arguments = value.get("arguments").cloned().unwrap_or_else(|| json!({}));
    let (ok, result) = match execute(workspace, command, &arguments) {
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

pub(crate) async fn serve(socket: &mut Socket, workspace: &Path) -> Result<(), String> {
    while let Some(message) = socket.next().await {
        let message = message.map_err(|error| format!("连接中断：{error}"))?;
        match message {
            Message::Text(text) => {
                let Ok(value) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                let frame = if let Some(frame) = workspace_tool_reply(workspace, &value).await {
                    frame
                } else if let Some(frame) = command_reply(workspace, &value) {
                    frame
                } else {
                    continue;
                };
                socket
                    .send(Message::Text(frame.to_string()))
                    .await
                    .map_err(|error| format!("结果没有送回：{error}"))?;
            }
            Message::Ping(payload) => {
                socket
                    .send(Message::Pong(payload))
                    .await
                    .map_err(|error| format!("连接中断：{error}"))?;
            }
            Message::Close(_) => return Ok(()),
            _ => {}
        }
    }
    Ok(())
}

async fn workspace_tool_reply(workspace: &Path, value: &Value) -> Option<Value> {
    if value.get("type").and_then(Value::as_str) != Some("device_command") {
        return None;
    }
    if value.get("command").and_then(Value::as_str) != Some("tool.exec") {
        return None;
    }
    let request_id = value.get("requestId").and_then(Value::as_str).unwrap_or("");
    let arguments = value.get("arguments").cloned().unwrap_or_else(|| json!({}));
    let (ok, result) = match crate::tool_work::exec(workspace, &arguments).await {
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

fn execute(root: &Path, command: &str, arguments: &Value) -> Result<Value, String> {
    match command {
        "fs.read" => read_file(root, required_str(arguments, "path")?),
        "fs.read_bytes" => read_bytes(root, required_str(arguments, "path")?),
        "fs.write" => {
            let path = required_str(arguments, "path")?;
            if let Some(b64) = arguments.get("content_base64").and_then(Value::as_str) {
                let bytes = base64::Engine::decode(
                    &base64::engine::general_purpose::STANDARD,
                    b64.trim(),
                )
                .map_err(|e| format!("invalid content_base64: {e}"))?;
                if bytes.len() > BLOB_CAP {
                    return Err("file_too_large".into());
                }
                write_bytes(root, path, &bytes)
            } else {
                write_file(root, path, required_string(arguments, "content")?)
            }
        }
        "fs.delete" => delete_entry(root, required_str(arguments, "path")?),
        "fs.mkdir" => mkdir_entry(root, required_str(arguments, "path")?),
        "fs.rename" => rename_entry(
            root,
            required_str(arguments, "from")?,
            required_str(arguments, "to")?,
        ),
        "fs.copy" => copy_entry(
            root,
            required_str(arguments, "from")?,
            required_str(arguments, "to")?,
        ),
        "fs.list" => list_dir(root, optional_str(arguments, "path").unwrap_or(".")),
        _ => Err("command_unknown".into()),
    }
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

fn read_file(root: &Path, user_path: &str) -> Result<Value, String> {
    let full = resolve_inside(root, user_path)?;
    let metadata = fs::metadata(&full).map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err("not_a_file".into());
    }
    if metadata.len() > READ_CAP as u64 {
        return Err("file_too_large".into());
    }
    let bytes = fs::read(&full).map_err(|error| error.to_string())?;
    let content = String::from_utf8(bytes).map_err(|_| "not_utf8".to_owned())?;
    Ok(json!({ "path": user_path, "content": content }))
}

fn read_bytes(root: &Path, user_path: &str) -> Result<Value, String> {
    let full = resolve_inside(root, user_path)?;
    let metadata = fs::metadata(&full).map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err("not_a_file".into());
    }
    if metadata.len() > BLOB_CAP as u64 {
        return Err("file_too_large".into());
    }
    let bytes = fs::read(&full).map_err(|error| error.to_string())?;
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

fn write_file(root: &Path, user_path: &str, content: &str) -> Result<Value, String> {
    write_bytes(root, user_path, content.as_bytes())
}

fn write_bytes(root: &Path, user_path: &str, bytes: &[u8]) -> Result<Value, String> {
    let full = resolve_inside(root, user_path)?;
    if full.is_dir() {
        return Err("not_a_file".into());
    }
    if let Some(parent) = full.parent() {
        if !within(root, parent) {
            return Err("path_escapes_workspace".into());
        }
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    fs::write(&full, bytes).map_err(|error| error.to_string())?;
    Ok(json!({ "path": user_path, "bytes": bytes.len() }))
}

fn delete_entry(root: &Path, user_path: &str) -> Result<Value, String> {
    let full = resolve_inside(root, user_path)?;
    if full == root {
        return Err("cannot_delete_root".into());
    }
    let meta = fs::symlink_metadata(&full).map_err(|error| error.to_string())?;
    if meta.is_dir() {
        fs::remove_dir_all(&full).map_err(|error| error.to_string())?;
    } else {
        fs::remove_file(&full).map_err(|error| error.to_string())?;
    }
    Ok(json!({ "ok": true, "path": user_path, "deleted": true }))
}

fn mkdir_entry(root: &Path, user_path: &str) -> Result<Value, String> {
    let full = resolve_inside(root, user_path)?;
    if full.exists() {
        return Err("already_exists".into());
    }
    fs::create_dir_all(&full).map_err(|error| error.to_string())?;
    Ok(json!({ "ok": true, "path": user_path, "kind": "directory" }))
}

fn rename_entry(root: &Path, from_path: &str, to_path: &str) -> Result<Value, String> {
    let src = resolve_inside(root, from_path)?;
    let dst = resolve_inside(root, to_path)?;
    if src == root || dst == root {
        return Err("cannot_rename_root".into());
    }
    if !src.exists() {
        return Err("file_not_found".into());
    }
    if src == dst {
        return Ok(json!({ "ok": true, "from": from_path, "to": to_path }));
    }
    if src.is_dir() && (dst == src || dst.starts_with(&src)) {
        return Err("invalid_move".into());
    }
    if dst.exists() {
        return Err("already_exists".into());
    }
    if let Some(parent) = dst.parent() {
        if !within(root, parent) {
            return Err("path_escapes_workspace".into());
        }
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    fs::rename(&src, &dst).map_err(|error| error.to_string())?;
    Ok(json!({ "ok": true, "from": from_path, "to": to_path }))
}

fn copy_entry(root: &Path, from_path: &str, to_path: &str) -> Result<Value, String> {
    let src = resolve_inside(root, from_path)?;
    let dst = resolve_inside(root, to_path)?;
    if !src.exists() {
        return Err("file_not_found".into());
    }
    if dst.exists() {
        return Err("already_exists".into());
    }
    if src.is_dir() && (dst == src || dst.starts_with(&src)) {
        return Err("invalid_move".into());
    }
    if let Some(parent) = dst.parent() {
        if !within(root, parent) {
            return Err("path_escapes_workspace".into());
        }
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    fn copy_rec(src: &Path, dst: &Path, count: &mut usize) -> Result<(), String> {
        *count += 1;
        if *count > 5_000 {
            return Err("file_too_large".into());
        }
        let meta = fs::symlink_metadata(src).map_err(|e| e.to_string())?;
        if meta.is_dir() {
            fs::create_dir_all(dst).map_err(|e| e.to_string())?;
            for entry in fs::read_dir(src).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                copy_rec(&entry.path(), &dst.join(entry.file_name()), count)?;
            }
        } else {
            fs::copy(src, dst).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    let mut count = 0usize;
    copy_rec(&src, &dst, &mut count)?;
    Ok(json!({ "ok": true, "from": from_path, "to": to_path, "entries": count }))
}

fn list_dir(root: &Path, user_path: &str) -> Result<Value, String> {
    let full = resolve_inside(root, user_path)?;
    if !full.is_dir() {
        return Err("not_a_directory".into());
    }
    let mut entries = Vec::new();
    for entry in fs::read_dir(&full).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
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

fn within(root: &Path, path: &Path) -> bool {
    path == root || path.starts_with(root)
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

    #[test]
    fn the_default_workspace_is_the_home_directory() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        assert_eq!(
            default_workspace(home.path()).as_deref(),
            Some(root.as_path())
        );
        let file = home.path().join("note.txt");
        fs::write(&file, "x").unwrap();
        assert!(default_workspace(&file).is_none());
    }

    #[test]
    fn a_running_directory_is_offered_as_hands() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let hello = hello_body("cli-1", "desk", Some(&root));
        assert_eq!(hello["hands"], true);
        assert_eq!(hello["clientType"], "cli");
        assert_eq!(hello["os"], std::env::consts::OS);
        assert_eq!(hello["workspace"], root.display().to_string());
        let plain = hello_body("cli-1", "desk", None);
        assert!(plain.get("hands").is_none());
        assert!(plain.get("workspace").is_none());
        assert_eq!(plain["os"], std::env::consts::OS);
    }

    #[test]
    fn a_file_command_replies_and_a_chat_frame_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let reply = command_reply(
            &root,
            &json!({
                "type": "device_command",
                "requestId": "r1",
                "command": "fs.write",
                "arguments": { "path": "note.txt", "content": "hello hands" }
            }),
        )
        .unwrap();
        assert_eq!(reply["ok"], true);
        assert_eq!(reply["requestId"], "r1");
        let read = command_reply(
            &root,
            &json!({
                "type": "device_command",
                "requestId": "r2",
                "command": "fs.read",
                "arguments": { "path": "note.txt" }
            }),
        )
        .unwrap();
        assert_eq!(read["result"]["content"], "hello hands");
        assert!(command_reply(&root, &json!({"type": "session", "message": {}})).is_none());
        let escaped = format!("../astmora-hands-{}.txt", uuid::Uuid::new_v4());
        let denied = command_reply(
            &root,
            &json!({
                "type": "device_command",
                "requestId": "r3",
                "command": "fs.read",
                "arguments": { "path": escaped }
            }),
        )
        .unwrap();
        assert_eq!(denied["ok"], false);
        assert_eq!(denied["result"]["error"], "path_escapes_workspace");
        assert!(!root
            .parent()
            .unwrap()
            .join(escaped.trim_start_matches("../"))
            .exists());
    }

    #[test]
    fn files_stay_inside_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let written = execute(
            &root,
            "fs.write",
            &json!({"path": "nested/note.txt", "content": "hello hands"}),
        )
        .unwrap();
        assert_eq!(written["bytes"], 11);
        let read = execute(&root, "fs.read", &json!({"path": "nested/note.txt"})).unwrap();
        assert_eq!(read["content"], "hello hands");
        let listed = execute(&root, "fs.list", &json!({"path": "."})).unwrap();
        assert!(listed["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["name"] == "nested" && entry["kind"] == "dir"));
        let escaped = format!("../astmora-hands-{}.txt", uuid::Uuid::new_v4());
        assert_eq!(
            execute(&root, "fs.read", &json!({"path": escaped})).unwrap_err(),
            "path_escapes_workspace"
        );
        assert_eq!(
            execute(
                &root,
                "fs.write",
                &json!({"path": "/etc/passwd", "content": "no"})
            )
            .unwrap_err(),
            "path_not_relative"
        );
        assert!(!root
            .parent()
            .unwrap()
            .join(escaped.trim_start_matches("../"))
            .exists());
    }

    #[test]
    fn a_big_or_binary_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("big.txt"), vec![b'a'; READ_CAP + 1]).unwrap();
        assert_eq!(
            execute(&root, "fs.read", &json!({"path": "big.txt"})).unwrap_err(),
            "file_too_large"
        );
        fs::write(root.join("bin.dat"), [0xff, 0xfe]).unwrap();
        assert_eq!(
            execute(&root, "fs.read", &json!({"path": "bin.dat"})).unwrap_err(),
            "not_utf8"
        );
    }

    #[test]
    fn read_bytes_returns_a_png_inside_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let png = b"\x89PNG\r\n\x1a\nrest";
        fs::write(root.join("shot.png"), png).unwrap();
        let read = execute(&root, "fs.read_bytes", &json!({"path": "shot.png"})).unwrap();
        let decoded = base64::Engine::decode(
            &base64::engine::general_purpose::STANDARD,
            read["content_base64"].as_str().unwrap(),
        )
        .unwrap();
        assert_eq!(decoded, png);
        assert_eq!(read["size"], png.len());
        let listed = execute(&root, "fs.list", &json!({"path": "."})).unwrap();
        let entry = listed["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["name"] == "shot.png")
            .unwrap();
        assert_eq!(entry["size"], png.len());
        let escaped = format!("../astmora-hands-{}.png", uuid::Uuid::new_v4());
        assert_eq!(
            execute(&root, "fs.read_bytes", &json!({"path": escaped})).unwrap_err(),
            "path_escapes_workspace"
        );
    }

    #[tokio::test]
    async fn tool_exec_writes_the_workspace_but_command_reply_does_not_know_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let frame = json!({
            "type": "device_command",
            "requestId": "t1",
            "command": "tool.exec",
            "arguments": {
                "name": "system_write_file",
                "arguments": {"path": "note.txt", "content": "same"}
            }
        });
        let denied = command_reply(&root, &frame).unwrap();
        assert_eq!(denied["ok"], false);
        assert_eq!(denied["result"]["error"], "command_unknown");
        assert!(!root.join("note.txt").exists());
        let reply = workspace_tool_reply(&root, &frame).await.unwrap();
        assert_eq!(reply["ok"], true);
        assert!(reply["result"]["text"]
            .as_str()
            .unwrap()
            .contains("wrote note.txt"));
        assert_eq!(fs::read_to_string(root.join("note.txt")).unwrap(), "same");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_cannot_leave_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::os::unix::fs::symlink("/etc", root.join("escape")).unwrap();
        assert_eq!(
            execute(&root, "fs.read", &json!({"path": "escape/passwd"})).unwrap_err(),
            "path_escapes_workspace"
        );
    }
}
