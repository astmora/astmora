use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

const MAX_BOOKMARK_FILE_BYTES: usize = 8 * 1024 * 1024;
const MAX_PREFERENCES_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiscoveredBookmark {
    pub id: String,
    pub title: String,
    pub url: String,
    pub folder: String,
    pub folder_path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DiscoveredBookmarkSource {
    pub id: String,
    pub browser: String,
    pub profile: String,
    pub source_path: String,
    pub bookmark_count: usize,
    pub folders: Vec<String>,
    pub bookmarks: Vec<DiscoveredBookmark>,
}

pub fn normalize_bookmark_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let normalized = if trimmed.len() >= 8 && trimmed[..8].eq_ignore_ascii_case("https://") {
        format!("https://{}", &trimmed[8..])
    } else if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("http://") {
        format!("http://{}", &trimmed[7..])
    } else {
        return None;
    };
    let parsed = reqwest::Url::parse(&normalized).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?;
    if host.is_empty() {
        return None;
    }
    Some(normalized)
}

pub fn bookmark_dedup_key(url: &str) -> String {
    let trimmed = url.trim();
    if let Ok(parsed) = reqwest::Url::parse(trimmed) {
        let scheme = parsed.scheme().to_ascii_lowercase();
        let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
        let mut key = if let Some(port) = parsed.port() {
            format!("{scheme}://{host}:{port}")
        } else {
            format!("{scheme}://{host}")
        };
        let path = parsed.path();
        if path != "/" {
            key.push_str(path);
        }
        if let Some(q) = parsed.query() {
            key.push('?');
            key.push_str(q);
        }
        if let Some(frag) = parsed.fragment() {
            key.push('#');
            key.push_str(frag);
        }
        return key;
    }
    trimmed.trim_end_matches('/').to_ascii_lowercase()
}

pub fn extract_bookmark_host(url: &str) -> String {
    if let Ok(parsed) = reqwest::Url::parse(url.trim()) {
        if let Some(host) = parsed.host_str() {
            let lower = host.to_ascii_lowercase();
            return lower.strip_prefix("www.").unwrap_or(&lower).to_owned();
        }
    }
    url.trim().to_owned()
}

fn decode_html_entities(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp_idx) = rest.find('&') {
        out.push_str(&rest[..amp_idx]);
        let after_amp = &rest[amp_idx..];
        if let Some(semi_idx) = after_amp[1..].find(';').filter(|idx| *idx <= 12) {
            let entity = &after_amp[1..=semi_idx];
            let decoded: Option<char> = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    u32::from_str_radix(&entity[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if entity.starts_with('#') => entity[1..]
                    .parse::<u32>()
                    .ok()
                    .and_then(char::from_u32),
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
                rest = &after_amp[semi_idx + 2..];
                continue;
            }
        }
        out.push('&');
        rest = &after_amp[1..];
    }
    out.push_str(rest);
    out
}

fn is_generic_bookmark_root(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "bookmarks"
            | "bookmarks bar"
            | "bookmarks toolbar"
            | "bookmarks menu"
            | "other bookmarks"
            | "mobile bookmarks"
            | "favorites bar"
            | "favorites"
            | "书签栏"
            | "收藏夹栏"
            | "书签菜单"
            | "其他书签"
            | "移动设备书签"
    )
}

fn resolve_folder_summary(stack: &[String], default_folder: &str) -> (String, String) {
    let clean: Vec<&str> = stack
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if clean.is_empty() {
        return (default_folder.to_owned(), default_folder.to_owned());
    }
    let folder = if clean.len() >= 2 && is_generic_bookmark_root(clean[0]) {
        clean[1].to_owned()
    } else {
        clean[0].to_owned()
    };
    (folder, clean.join(" / "))
}

pub fn parse_chromium_bookmarks_json(raw: &str) -> Result<Vec<DiscoveredBookmark>, String> {
    if raw.len() > MAX_BOOKMARK_FILE_BYTES {
        return Err("书签文件超过 8MB 限制".to_owned());
    }
    let root_val: Value =
        serde_json::from_str(raw).map_err(|e| format!("解析 Chromium 书签 JSON 失败: {e}"))?;
    let roots = root_val
        .get("roots")
        .and_then(Value::as_object)
        .ok_or_else(|| "无效的 Chromium 书签文件（缺少 roots 字段）".to_owned())?;

    let mut out = Vec::new();
    let mut seen = HashSet::new();

    fn walk_node(
        node: &Value,
        path: &mut Vec<String>,
        out: &mut Vec<DiscoveredBookmark>,
        seen: &mut HashSet<String>,
    ) {
        let kind = node.get("type").and_then(Value::as_str).unwrap_or("");
        if kind == "folder" || node.get("children").and_then(Value::as_array).is_some() {
            if let Some(children) = node.get("children").and_then(Value::as_array) {
                for child in children {
                    let child_kind = child.get("type").and_then(Value::as_str).unwrap_or("");
                    if child_kind == "folder"
                        || child.get("children").and_then(Value::as_array).is_some()
                    {
                        let child_name = child
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim();
                        if !child_name.is_empty() {
                            path.push(child_name.to_owned());
                        }
                        walk_node(child, path, out, seen);
                        if !child_name.is_empty() {
                            path.pop();
                        }
                    } else {
                        walk_node(child, path, out, seen);
                    }
                }
            }
            return;
        }

        if kind == "url" || node.get("url").and_then(Value::as_str).is_some() {
            let Some(raw_url) = node.get("url").and_then(Value::as_str) else {
                return;
            };
            let Some(url) = normalize_bookmark_url(raw_url) else {
                return;
            };
            let key = bookmark_dedup_key(&url);
            if !seen.insert(key) {
                return;
            }
            let raw_title = node.get("name").and_then(Value::as_str).unwrap_or("").trim();
            let title = if raw_title.is_empty() {
                extract_bookmark_host(&url)
            } else {
                raw_title.to_owned()
            };
            let (folder, folder_path) = resolve_folder_summary(path, "书签栏");
            out.push(DiscoveredBookmark {
                id: format!("bm_{}", out.len() + 1),
                title,
                url,
                folder,
                folder_path,
            });
        }
    }

    let ordered_roots = [
        ("bookmark_bar", "书签栏"),
        ("other", "其他书签"),
        ("synced", "移动设备书签"),
    ];
    for (root_key, root_label) in ordered_roots {
        if let Some(node) = roots.get(root_key) {
            let mut path = vec![root_label.to_owned()];
            walk_node(node, &mut path, &mut out, &mut seen);
        }
    }
    for (root_key, node) in roots {
        if matches!(root_key.as_str(), "bookmark_bar" | "other" | "synced") {
            continue;
        }
        if node.is_object() {
            let label = node
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(root_key.as_str())
                .to_owned();
            let mut path = vec![label];
            walk_node(node, &mut path, &mut out, &mut seen);
        }
    }

    Ok(out)
}

fn extract_tag_attr(tag: &str, attr_name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let needle = format!("{attr_name}=");
    let mut search_from = 0;
    while let Some(rel_idx) = lower[search_from..].find(&needle) {
        let abs_idx = search_from + rel_idx;
        let boundary_ok = abs_idx == 0
            || bytes[abs_idx - 1].is_ascii_whitespace()
            || bytes[abs_idx - 1] == b'<';
        if !boundary_ok {
            search_from = abs_idx + needle.len();
            continue;
        }
        let rest = tag[abs_idx + needle.len()..].trim_start();
        if let Some(stripped) = rest.strip_prefix('"') {
            let end = stripped.find('"')?;
            return Some(stripped[..end].trim().to_owned());
        }
        if let Some(stripped) = rest.strip_prefix('\'') {
            let end = stripped.find('\'')?;
            return Some(stripped[..end].trim().to_owned());
        }
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '>')
            .unwrap_or(rest.len());
        return Some(rest[..end].trim().to_owned());
    }
    None
}

pub fn parse_netscape_bookmarks_html(html: &str) -> Vec<DiscoveredBookmark> {
    let lower = html.to_ascii_lowercase();
    let mut cursor = 0;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut folder_stack: Vec<String> = Vec::new();
    let mut dl_pushed: Vec<bool> = Vec::new();
    let mut pending_folder: Option<String> = None;

    while let Some(rel_lt) = lower[cursor..].find('<') {
        let tag_start = cursor + rel_lt;
        let Some(rel_gt) = lower[tag_start..].find('>') else {
            break;
        };
        let tag_end = tag_start + rel_gt;
        let tag_low = lower[tag_start + 1..tag_end].trim_start();
        cursor = tag_end + 1;

        if tag_low.starts_with("h3")
            && (tag_low.len() == 2
                || tag_low.as_bytes()[2].is_ascii_whitespace()
                || tag_low.as_bytes()[2] == b'>')
        {
            if let Some(rel_close) = lower[cursor..].find("</h3>") {
                let raw_name = &html[cursor..cursor + rel_close];
                let clean = decode_html_entities(raw_name).trim().to_owned();
                if !clean.is_empty() {
                    pending_folder = Some(clean);
                }
                cursor += rel_close + 5;
            }
        } else if tag_low == "dl"
            || tag_low
                .strip_prefix("dl")
                .is_some_and(|rest| rest.starts_with(char::is_whitespace) || rest.starts_with('/'))
        {
            if let Some(name) = pending_folder.take() {
                folder_stack.push(name);
                dl_pushed.push(true);
            } else {
                dl_pushed.push(false);
            }
        } else if tag_low.starts_with("/dl") {
            pending_folder = None;
            if dl_pushed.pop() == Some(true) {
                folder_stack.pop();
            }
        } else if tag_low.starts_with("a")
            && tag_low
                .as_bytes()
                .get(1)
                .is_some_and(|b| b.is_ascii_whitespace())
        {
            let tag_raw = &html[tag_start..=tag_end];
            let Some(href_raw) = extract_tag_attr(tag_raw, "href") else {
                continue;
            };
            let href = decode_html_entities(&href_raw);
            let Some(url) = normalize_bookmark_url(&href) else {
                continue;
            };
            let title_text = if let Some(rel_close) = lower[cursor..].find("</a>") {
                let raw_text = &html[cursor..cursor + rel_close];
                cursor += rel_close + 4;
                decode_html_entities(raw_text).trim().to_owned()
            } else {
                String::new()
            };
            let key = bookmark_dedup_key(&url);
            if !seen.insert(key) {
                continue;
            }
            let title = if title_text.is_empty() {
                extract_bookmark_host(&url)
            } else {
                title_text
            };
            let (folder, folder_path) = resolve_folder_summary(&folder_stack, "浏览器书签");
            out.push(DiscoveredBookmark {
                id: format!("bm_{}", out.len() + 1),
                title,
                url,
                folder,
                folder_path,
            });
        }
    }

    out
}

pub fn parse_bookmark_file_content(raw: &str) -> Result<Vec<DiscoveredBookmark>, String> {
    if raw.len() > MAX_BOOKMARK_FILE_BYTES {
        return Err("书签文件超过 8MB 限制".to_owned());
    }
    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return Err("书签文件内容为空".to_owned());
    }
    if trimmed.starts_with('{') {
        let items = parse_chromium_bookmarks_json(trimmed)?;
        if items.is_empty() {
            return Err("未在书签 JSON 中找到有效的 http/https 网址".to_owned());
        }
        return Ok(items);
    }
    let items = parse_netscape_bookmarks_html(trimmed);
    if items.is_empty() {
        return Err("未能识别为有效的浏览器书签文件（支持导出的 HTML 或 Chromium Bookmarks JSON）".to_owned());
    }
    Ok(items)
}

fn read_chromium_profile_display_name(profile_dir: &Path, fallback: &str) -> String {
    let prefs_path = profile_dir.join("Preferences");
    let Ok(meta) = std::fs::metadata(&prefs_path) else {
        return fallback.to_owned();
    };
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_PREFERENCES_BYTES {
        return fallback.to_owned();
    }
    let Ok(raw) = std::fs::read_to_string(&prefs_path) else {
        return fallback.to_owned();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return fallback.to_owned();
    };
    let name = val
        .get("profile")
        .and_then(|p| p.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match name {
        Some(n) if !n.eq_ignore_ascii_case(fallback) => format!("{fallback} ({n})"),
        _ => fallback.to_owned(),
    }
}

fn collect_ordered_folders(bookmarks: &[DiscoveredBookmark]) -> Vec<String> {
    let mut folders = Vec::new();
    let mut seen = HashSet::new();
    for bm in bookmarks {
        if seen.insert(bm.folder.clone()) {
            folders.push(bm.folder.clone());
        }
    }
    folders
}

fn browser_user_data_roots() -> Vec<(&'static str, PathBuf)> {
    let mut roots = Vec::new();

    #[cfg(target_os = "linux")]
    {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let config_dir = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|h| h.join(".config")));
        if let Some(cfg) = config_dir {
            roots.push(("Google Chrome", cfg.join("google-chrome")));
            roots.push(("Google Chrome Beta", cfg.join("google-chrome-beta")));
            roots.push(("Chromium", cfg.join("chromium")));
            roots.push(("Microsoft Edge", cfg.join("microsoft-edge")));
            roots.push(("Brave", cfg.join("BraveSoftware").join("Brave-Browser")));
            roots.push(("Vivaldi", cfg.join("vivaldi")));
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            let support = home.join("Library").join("Application Support");
            roots.push(("Google Chrome", support.join("Google").join("Chrome")));
            roots.push(("Chromium", support.join("Chromium")));
            roots.push(("Microsoft Edge", support.join("Microsoft Edge")));
            roots.push(("Brave", support.join("BraveSoftware").join("Brave-Browser")));
            roots.push(("Vivaldi", support.join("Vivaldi")));
        }
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            roots.push((
                "Google Chrome",
                local.join("Google").join("Chrome").join("User Data"),
            ));
            roots.push(("Chromium", local.join("Chromium").join("User Data")));
            roots.push((
                "Microsoft Edge",
                local.join("Microsoft").join("Edge").join("User Data"),
            ));
            roots.push((
                "Brave",
                local
                    .join("BraveSoftware")
                    .join("Brave-Browser")
                    .join("User Data"),
            ));
            roots.push(("Vivaldi", local.join("Vivaldi").join("User Data")));
        }
    }

    roots
}

fn find_profile_dirs(user_data_dir: &Path) -> Vec<PathBuf> {
    if !user_data_dir.is_dir() {
        return Vec::new();
    }
    let mut dirs = Vec::new();
    let default_dir = user_data_dir.join("Default");
    if default_dir.is_dir() {
        dirs.push(default_dir);
    }
    if let Ok(entries) = std::fs::read_dir(user_data_dir) {
        let mut extra: Vec<(String, PathBuf)> = entries
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                if !path.is_dir() {
                    return None;
                }
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with("Profile ") {
                    Some((name, path))
                } else {
                    None
                }
            })
            .collect();
        extra.sort_by(|a, b| a.0.cmp(&b.0));
        for (_, path) in extra {
            dirs.push(path);
        }
    }
    dirs
}

pub fn discover_local_browser_bookmarks() -> Vec<DiscoveredBookmarkSource> {
    let mut sources = Vec::new();

    for (browser, root_dir) in browser_user_data_roots() {
        for profile_dir in find_profile_dirs(&root_dir) {
            let bookmarks_file = profile_dir.join("Bookmarks");
            let Ok(meta) = std::fs::metadata(&bookmarks_file) else {
                continue;
            };
            if !meta.is_file() || meta.len() == 0 || meta.len() as usize > MAX_BOOKMARK_FILE_BYTES {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(&bookmarks_file) else {
                continue;
            };
            let Ok(bookmarks) = parse_chromium_bookmarks_json(&raw) else {
                continue;
            };
            if bookmarks.is_empty() {
                continue;
            }
            let dir_name = profile_dir
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Default");
            let profile = read_chromium_profile_display_name(&profile_dir, dir_name);
            let folders = collect_ordered_folders(&bookmarks);
            let bookmark_count = bookmarks.len();
            sources.push(DiscoveredBookmarkSource {
                id: format!("src_{}", sources.len() + 1),
                browser: browser.to_owned(),
                profile,
                source_path: bookmarks_file.to_string_lossy().into_owned(),
                bookmark_count,
                folders,
                bookmarks,
            });
        }
    }

    sources
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_and_dedup_urls_handle_schemes_trailing_slash_and_reject_xss() {
        assert_eq!(
            normalize_bookmark_url("  HTTPS://GitHub.com/ "),
            Some("https://GitHub.com/".to_owned())
        );
        assert_eq!(
            normalize_bookmark_url("http://192.168.1.10:8080/login?next=%2Fhome"),
            Some("http://192.168.1.10:8080/login?next=%2Fhome".to_owned())
        );
        assert_eq!(normalize_bookmark_url("javascript:alert(1)"), None);
        assert_eq!(normalize_bookmark_url("chrome://settings"), None);
        assert_eq!(normalize_bookmark_url("file:///etc/passwd"), None);
        assert_eq!(normalize_bookmark_url("data:text/html,hi"), None);
        assert_eq!(normalize_bookmark_url("https://bad host.com"), None);

        assert_eq!(
            bookmark_dedup_key("https://GitHub.com/"),
            bookmark_dedup_key("HTTPS://github.com")
        );
        assert_ne!(
            bookmark_dedup_key("https://example.com/a"),
            bookmark_dedup_key("https://example.com/b")
        );
        assert_eq!(
            extract_bookmark_host("https://www.DeepSeek.com:443/chat"),
            "deepseek.com"
        );
    }

    #[test]
    fn parse_chromium_bookmarks_json_preserves_folders_and_deduplicates() {
        let json = r#"{
          "checksum": "abc",
          "roots": {
            "bookmark_bar": {
              "type": "folder",
              "name": "书签栏",
              "children": [
                {
                  "type": "url",
                  "name": "DeepSeek",
                  "url": "https://chat.deepseek.com/"
                },
                {
                  "type": "url",
                  "name": "Bookmarklet",
                  "url": "javascript:void(0)"
                },
                {
                  "type": "folder",
                  "name": "AI 工具",
                  "children": [
                    {
                      "type": "url",
                      "name": "ChatGPT",
                      "url": "https://chatgpt.com/"
                    },
                    {
                      "type": "folder",
                      "name": "代码助手",
                      "children": [
                        {
                          "type": "url",
                          "name": "GitHub",
                          "url": "https://github.com"
                        }
                      ]
                    }
                  ]
                }
              ]
            },
            "other": {
              "type": "folder",
              "name": "其他书签",
              "children": [
                {
                  "type": "url",
                  "name": "GitHub Duplicate",
                  "url": "https://github.com/"
                },
                {
                  "type": "url",
                  "name": "",
                  "url": "https://news.ycombinator.com"
                }
              ]
            }
          },
          "version": 1
        }"#;

        let parsed = parse_chromium_bookmarks_json(json).expect("parse chromium json");
        assert_eq!(parsed.len(), 4);

        assert_eq!(parsed[0].title, "DeepSeek");
        assert_eq!(parsed[0].folder, "书签栏");
        assert_eq!(parsed[0].folder_path, "书签栏");

        assert_eq!(parsed[1].title, "ChatGPT");
        assert_eq!(parsed[1].folder, "AI 工具");
        assert_eq!(parsed[1].folder_path, "书签栏 / AI 工具");

        assert_eq!(parsed[2].title, "GitHub");
        assert_eq!(parsed[2].folder, "AI 工具");
        assert_eq!(parsed[2].folder_path, "书签栏 / AI 工具 / 代码助手");

        assert_eq!(parsed[3].title, "news.ycombinator.com");
        assert_eq!(parsed[3].folder, "其他书签");
    }

    #[test]
    fn parse_netscape_bookmarks_html_parses_nested_folders_and_entities() {
        let html = r#"<!DOCTYPE NETSCAPE-Bookmark-file-1>
        <META HTTP-EQUIV="Content-Type" CONTENT="text/html; charset=UTF-8">
        <TITLE>Bookmarks</TITLE>
        <H1>Bookmarks</H1>
        <DL><p>
          <DT><H3 PERSONAL_TOOLBAR_FOLDER="true">书签栏</H3>
          <DL><p>
            <DT><H3>研发工具</H3>
            <DL><p>
              <DT><A HREF="https://github.com/trending?q=a&amp;b=1">GitHub &amp; GitLab</A>
              <DT><A HREF='javascript:alert(1)'>Bad Link</A>
            </DL><p>
            <DT><A HREF="https://feishu.cn/">飞书</A>
          </DL><p>
        </DL><p>"#;

        let parsed = parse_netscape_bookmarks_html(html);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].title, "GitHub & GitLab");
        assert_eq!(parsed[0].url, "https://github.com/trending?q=a&b=1");
        assert_eq!(parsed[0].folder, "研发工具");
        assert_eq!(parsed[0].folder_path, "书签栏 / 研发工具");

        assert_eq!(parsed[1].title, "飞书");
        assert_eq!(parsed[1].folder, "书签栏");
        assert_eq!(parsed[1].folder_path, "书签栏");
    }

    #[test]
    fn parse_bookmark_file_content_auto_detects_json_and_html() {
        let html = r#"<DL><p><DT><A HREF="https://astmora.dev">Astmora</A></DL><p>"#;
        let from_html = parse_bookmark_file_content(html).expect("html");
        assert_eq!(from_html.len(), 1);
        assert_eq!(from_html[0].folder, "浏览器书签");

        let json = r#"{ "roots": { "bookmark_bar": { "type": "folder", "children": [ { "type": "url", "name": "Rust", "url": "https://www.rust-lang.org/" } ] } } }"#;
        let from_json = parse_bookmark_file_content(json).expect("json");
        assert_eq!(from_json.len(), 1);
        assert_eq!(from_json[0].title, "Rust");

        assert!(parse_bookmark_file_content("   ").is_err());
        assert!(parse_bookmark_file_content("not a bookmark file").is_err());
    }
}
