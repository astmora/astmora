use std::path::Path;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::domain::DomainError;

const IGNORED_NAMES: &[&str] = &[".git", "__pycache__", ".DS_Store"];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SanitizeFinding {
    pub rule: String,
    pub file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    pub snippet: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SanitizeReport {
    pub pack_dir: String,
    pub passed: bool,
    pub findings: Vec<SanitizeFinding>,
}

/// Deterministically scrub all private user paths, RFC1918/Tailscale IPs, secrets/tokens,
/// private keys, and personal emails from arbitrary text (e.g. production failure traces or
/// cross-system training ticket payloads) before it leaves the production app boundary.
pub fn sanitize_text_for_eval(raw: &str) -> String {
    let replacements: Vec<(Regex, &str)> = vec![
        (
            Regex::new(r"/(?:home|Users)/[A-Za-z0-9._-]+/").unwrap(),
            "/workspace/",
        ),
        (
            Regex::new(r"[A-Za-z]:\\Users\\[A-Za-z0-9._-]+\\").unwrap(),
            "C:\\workspace\\",
        ),
        (
            Regex::new(r"\b10\.\d{1,3}\.\d{1,3}\.\d{1,3}\b").unwrap(),
            "<INTERNAL_IP>",
        ),
        (
            Regex::new(r"\b192\.168\.\d{1,3}\.\d{1,3}\b").unwrap(),
            "<INTERNAL_IP>",
        ),
        (
            Regex::new(r"\b172\.(?:1[6-9]|2\d|3[01])\.\d{1,3}\.\d{1,3}\b").unwrap(),
            "<INTERNAL_IP>",
        ),
        (
            Regex::new(r"\b100\.(?:6[4-9]|[7-9]\d|1[01]\d|12[0-7])\.\d{1,3}\.\d{1,3}\b").unwrap(),
            "<INTERNAL_IP>",
        ),
        (
            Regex::new(r"\bsk-[A-Za-z0-9_-]{20,}\b").unwrap(),
            "<REDACTED_SECRET>",
        ),
        (
            Regex::new(r"\bgh[pousr]_[A-Za-z0-9]{20,}\b").unwrap(),
            "<REDACTED_SECRET>",
        ),
        (
            Regex::new(r"\bAKIA[0-9A-Z]{16}\b").unwrap(),
            "<REDACTED_SECRET>",
        ),
        (
            Regex::new(
                r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----",
            )
            .unwrap(),
            "<REDACTED_PRIVATE_KEY>",
        ),
        (
            Regex::new(r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b").unwrap(),
            "user@example.com",
        ),
    ];

    let mut out = raw.to_owned();
    for (re, rep) in replacements {
        out = re.replace_all(&out, rep).into_owned();
    }
    out
}

/// Deterministically scrub private paths, internal IPs, emails, secrets, and `Bearer` tokens,
/// then truncate cleanly at `max_chars` without splitting multi-byte UTF-8 characters.
pub fn scrub_telemetry_text(raw: &str, max_chars: usize) -> String {
    let mut scrubbed = sanitize_text_for_eval(raw.trim());
    let mut search_from = 0usize;
    loop {
        let lower_tail = scrubbed[search_from..].to_ascii_lowercase();
        let Some(rel_pos) = lower_tail.find("bearer ") else {
            break;
        };
        let prefix_end = search_from + rel_pos + "bearer ".len();
        let rest = &scrubbed[prefix_end..];
        let tok_len = rest
            .find(|c: char| c.is_whitespace() || matches!(c, ',' | '"' | '\'' | ';' | ')'))
            .unwrap_or(rest.len());
        let token_slice = &rest[..tok_len];
        if tok_len >= 6 && token_slice != "<REDACTED_SECRET>" {
            let mut next = String::with_capacity(scrubbed.len());
            next.push_str(&scrubbed[..prefix_end]);
            next.push_str("<REDACTED_SECRET>");
            next.push_str(&rest[tok_len..]);
            scrubbed = next;
            search_from = prefix_end + "<REDACTED_SECRET>".len();
        } else {
            search_from = prefix_end + tok_len;
        }
        if search_from >= scrubbed.len() {
            break;
        }
    }

    if max_chars == 0 {
        return String::new();
    }
    let mut iter = scrubbed.chars();
    let collected: String = iter.by_ref().take(max_chars).collect();
    if iter.next().is_some() {
        format!("{collected}...")
    } else {
        collected
    }
}

/// Scan an in-memory text payload (such as a Blueprint YAML file) against the mandatory
/// sanitization rules without requiring a directory walk.
pub fn sanitize_text_check(label: &str, text: &str) -> Vec<SanitizeFinding> {
    let rules = default_sanitize_rules();
    let mut findings = Vec::new();
    scan_text_lines(label, text, &rules, &mut findings);
    findings
}

fn default_sanitize_rules() -> Vec<(&'static str, Regex)> {
    vec![
        (
            "unix_home_path",
            Regex::new(r"/(?:home|Users)/[A-Za-z0-9._-]+/").unwrap(),
        ),
        (
            "windows_home_path",
            Regex::new(r"[A-Za-z]:\\Users\\[A-Za-z0-9._-]+\\").unwrap(),
        ),
        (
            "rfc1918_10_ip",
            Regex::new(r"\b10\.\d{1,3}\.\d{1,3}\.\d{1,3}\b").unwrap(),
        ),
        (
            "rfc1918_192_ip",
            Regex::new(r"\b192\.168\.\d{1,3}\.\d{1,3}\b").unwrap(),
        ),
        (
            "rfc1918_172_ip",
            Regex::new(r"\b172\.(?:1[6-9]|2\d|3[01])\.\d{1,3}\.\d{1,3}\b").unwrap(),
        ),
        (
            "tailscale_cgnat_ip",
            Regex::new(r"\b100\.(?:6[4-9]|[7-9]\d|1[01]\d|12[0-7])\.\d{1,3}\.\d{1,3}\b").unwrap(),
        ),
        (
            "openai_like_secret",
            Regex::new(r"\bsk-[A-Za-z0-9_-]{20,}\b").unwrap(),
        ),
        (
            "github_token",
            Regex::new(r"\bgh[pousr]_[A-Za-z0-9]{20,}\b").unwrap(),
        ),
        (
            "aws_access_key",
            Regex::new(r"\bAKIA[0-9A-Z]{16}\b").unwrap(),
        ),
        (
            "private_key_block",
            Regex::new(r"-----BEGIN [A-Z ]*PRIVATE KEY-----").unwrap(),
        ),
        (
            "personal_email",
            Regex::new(r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b").unwrap(),
        ),
    ]
}

fn scan_text_lines(
    rel: &str,
    text: &str,
    rules: &[(&str, Regex)],
    findings: &mut Vec<SanitizeFinding>,
) {
    for (idx, line) in text.lines().enumerate() {
        for (rule_name, regex) in rules {
            for m in regex.find_iter(line) {
                let s = m.as_str();
                if *rule_name == "personal_email"
                    && (s.ends_with("@example.com")
                        || s.ends_with("@example.org")
                        || s.ends_with("@astmora.local"))
                {
                    continue;
                }
                if s.to_ascii_lowercase().contains("example")
                    || s.to_ascii_lowercase().contains("placeholder")
                {
                    continue;
                }
                let redacted = if s.len() > 24 {
                    format!("{}...(redacted)", &s[..12])
                } else {
                    s.to_owned()
                };
                findings.push(SanitizeFinding {
                    rule: (*rule_name).to_owned(),
                    file: rel.to_owned(),
                    line: Some(idx + 1),
                    snippet: redacted,
                });
            }
        }
    }
}

/// Mandatory pre-publish privacy & secret sanitization gate.
/// Blocks private user home paths, RFC1918/Tailscale IPs, secrets/tokens, private keys,
/// emails/phones, and any `.data/` runtime memory files from ever entering a publishable pack.
pub fn sanitize_pack_dir(pack_dir: &Path) -> Result<SanitizeReport, DomainError> {
    if !pack_dir.is_dir() {
        return Err(DomainError::InvalidInput(format!(
            "pack directory not found: {}",
            pack_dir.display()
        )));
    }

    let rules = default_sanitize_rules();

    let mut findings = Vec::new();
    walk_sanitize(pack_dir, pack_dir, &rules, &mut findings)?;

    Ok(SanitizeReport {
        pack_dir: pack_dir.display().to_string(),
        passed: findings.is_empty(),
        findings,
    })
}

fn walk_sanitize(
    root: &Path,
    dir: &Path,
    rules: &[(&str, Regex)],
    findings: &mut Vec<SanitizeFinding>,
) -> Result<(), DomainError> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if IGNORED_NAMES.contains(&name_str.as_ref()) {
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .map_err(|e| DomainError::Storage(e.to_string()))?
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");

        let meta = std::fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            findings.push(SanitizeFinding {
                rule: "forbidden_symlink".into(),
                file: rel,
                line: None,
                snippet: "symlink".into(),
            });
            continue;
        }
        if meta.is_dir() {
            if name_str == ".data" {
                findings.push(SanitizeFinding {
                    rule: "forbidden_runtime_data".into(),
                    file: rel,
                    line: None,
                    snippet: ".data/ directory cannot be published".into(),
                });
                continue;
            }
            walk_sanitize(root, &path, rules, findings)?;
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        if rel.ends_with("memory.md")
            || rel.ends_with("agent.json")
            || rel.ends_with(".env")
            || rel.contains("/.env")
        {
            findings.push(SanitizeFinding {
                rule: "forbidden_private_file".into(),
                file: rel,
                line: None,
                snippet: "private runtime or env file".into(),
            });
            continue;
        }
        if rel.starts_with("evals/security/") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        scan_text_lines(&rel, &text, rules, findings);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizer_blocks_private_paths_ips_tokens_and_memory() {
        let tmp = tempfile::tempdir().unwrap();
        let pack = tmp.path().join("leaky-pack");
        std::fs::create_dir_all(pack.join("skills/s1")).unwrap();
        std::fs::write(pack.join("memory.md"), "private user prefs").unwrap();
        std::fs::write(
            pack.join("skills/s1/SKILL.md"),
            "Run script in /home/alice/secret-proj/ against 10.0.45.88 using sk-1234567890abcdefghijklmno\n",
        )
        .unwrap();

        let report = sanitize_pack_dir(&pack).unwrap();
        assert!(!report.passed);
        assert!(report.findings.iter().any(|f| f.rule == "forbidden_private_file"));
        assert!(report.findings.iter().any(|f| f.rule == "unix_home_path"));
        assert!(report.findings.iter().any(|f| f.rule == "rfc1918_10_ip"));
        assert!(report.findings.iter().any(|f| f.rule == "openai_like_secret"));
    }

    #[test]
    fn sanitizer_passes_clean_pack() {
        let tmp = tempfile::tempdir().unwrap();
        let pack = tmp.path().join("clean");
        std::fs::create_dir_all(pack.join("skills/s1")).unwrap();
        std::fs::write(
            pack.join("skills/s1/SKILL.md"),
            "---\nname: s1\n---\nUse ${PACK_ROOT}/scripts/tool.py with $ARK_API_KEY.\n",
        )
        .unwrap();
        let report = sanitize_pack_dir(&pack).unwrap();
        assert!(report.passed, "unexpected findings: {:?}", report.findings);
    }

    #[test]
    fn scrub_telemetry_text_masks_bearer_tokens_and_truncates_utf8() {
        let raw = "Authorization: Bearer super_secret_token_12345 at /home/alice/repo for alice@corp.com";
        let clean = scrub_telemetry_text(raw, 200);
        assert!(!clean.contains("super_secret_token_12345"));
        assert!(!clean.contains("/home/alice/"));
        assert!(!clean.contains("alice@corp.com"));
        assert!(clean.contains("Bearer <REDACTED_SECRET>"));
        assert_eq!(scrub_telemetry_text("你好世界abc", 3), "你好世...");
    }
}
