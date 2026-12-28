use std::path::Path;

pub(crate) fn repo_path_priority_tier(rel: &str) -> u8 {
    let clean = rel.trim().replace('\\', "/");
    let clean = clean.strip_prefix("./").unwrap_or(&clean);
    let segments: Vec<&str> = clean.split('/').filter(|s| !s.is_empty()).collect();
    let Some(&filename) = segments.last() else {
        return 4;
    };

    if segments.len() == 1
        && matches!(
            filename,
            "Cargo.toml"
                | "pyproject.toml"
                | "setup.py"
                | "setup.cfg"
                | "package.json"
                | "tsconfig.json"
                | "go.mod"
                | "Makefile"
                | "CMakeLists.txt"
                | "README.md"
                | "CLAUDE.md"
                | "AGENTS.md"
        )
    {
        return 0;
    }

    let stem = filename
        .rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or(filename);
    let is_test_path = segments[..segments.len().saturating_sub(1)]
        .iter()
        .any(|s| {
            matches!(
                *s,
                "tests" | "testing" | "test" | "__tests__" | "spec" | "specs"
            )
        })
        || filename.starts_with("test_")
        || stem.ends_with("_test")
        || stem.ends_with(".test")
        || stem.ends_with("_spec")
        || stem.ends_with(".spec");

    let is_non_source_dir = segments[..segments.len().saturating_sub(1)]
        .iter()
        .any(|s| {
            s.starts_with('.')
                || matches!(
                    *s,
                    "doc"
                        | "docs"
                        | "changelog"
                        | "changelogs"
                        | "bench"
                        | "benchmarks"
                        | "example"
                        | "examples"
                        | "samples"
                        | "scripts"
                        | "script"
                        | "fixtures"
                        | "testdata"
                        | "assets"
                        | "static"
                        | "public"
                        | "dist"
                        | "build"
                        | "vendor"
                        | "third_party"
                        | "migrations"
                        | "locales"
                )
        });

    let is_code_ext = filename
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .is_some_and(|ext| {
            matches!(
                ext.as_str(),
                "rs" | "py"
                    | "pyi"
                    | "ts"
                    | "tsx"
                    | "mts"
                    | "cts"
                    | "js"
                    | "jsx"
                    | "mjs"
                    | "cjs"
                    | "go"
                    | "java"
                    | "kt"
                    | "kts"
                    | "c"
                    | "h"
                    | "cc"
                    | "cpp"
                    | "cxx"
                    | "hpp"
                    | "rb"
                    | "php"
                    | "swift"
                    | "cs"
                    | "ex"
                    | "exs"
                    | "scala"
                    | "zig"
            )
        });

    let is_primary_source_root = segments.len() >= 2
        && matches!(
            segments[0],
            "src"
                | "lib"
                | "pkg"
                | "internal"
                | "cmd"
                | "app"
                | "core"
                | "crates"
                | "packages"
                | "server"
                | "client"
                | "modules"
        );

    if is_code_ext && !is_test_path && !is_non_source_dir && is_primary_source_root {
        1
    } else if is_code_ext && !is_test_path && !is_non_source_dir {
        2
    } else if is_test_path {
        3
    } else {
        4
    }
}

fn render_repo_layout_summary(files: &[String]) -> Option<String> {
    let mut buckets: std::collections::HashMap<String, (u8, usize)> =
        std::collections::HashMap::new();
    for rel in files {
        let clean = rel.trim().replace('\\', "/");
        let clean = clean.strip_prefix("./").unwrap_or(&clean);
        let segs: Vec<&str> = clean.split('/').filter(|s| !s.is_empty()).collect();
        if segs.is_empty() {
            continue;
        }
        let bucket = if segs.len() <= 1 {
            "(root)".to_owned()
        } else if segs.len() >= 3
            && matches!(
                segs[0],
                "src" | "crates" | "packages" | "lib" | "pkg" | "internal" | "app"
            )
        {
            format!("{}/{}", segs[0], segs[1])
        } else {
            segs[0].to_owned()
        };
        let tier = repo_path_priority_tier(clean);
        let entry = buckets.entry(bucket).or_insert((tier, 0));
        entry.0 = entry.0.min(tier);
        entry.1 += 1;
    }
    if buckets.len() <= 1 {
        return None;
    }
    let mut ordered: Vec<(u8, usize, String)> = buckets
        .into_iter()
        .map(|(dir, (tier, count))| (tier, count, dir))
        .collect();
    ordered.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));

    let mut parts = Vec::new();
    let mut total_bytes = 0usize;
    let total_dirs = ordered.len();
    for (_, count, dir) in ordered.into_iter().take(14) {
        let piece = format!("{dir} ({count})");
        let add_len = piece.len() + if parts.is_empty() { 0 } else { 2 };
        if !parts.is_empty() && total_bytes + add_len > 280 {
            break;
        }
        total_bytes += add_len;
        parts.push(piece);
    }
    let omitted = total_dirs.saturating_sub(parts.len());
    let suffix = if omitted > 0 {
        format!(", (+{omitted} dirs)")
    } else {
        String::new()
    };
    Some(format!("- Layout: {}{}", parts.join(", "), suffix))
}

fn format_repo_file_label(root: &Path, rel: &str) -> String {
    let size_bytes = std::fs::metadata(root.join(rel))
        .map(|m| m.len())
        .unwrap_or(0);
    if size_bytes >= 16 * 1024 {
        format!("{rel} ({}KB)", size_bytes.div_ceil(1024))
    } else {
        rel.to_owned()
    }
}

pub(super) fn render_compact_repo_map(root: &Path, max_files: usize) -> String {
    if !root.is_dir() || max_files == 0 {
        return String::new();
    }
    let mut files: Vec<String> = Vec::new();
    if let Ok(out) = std::process::Command::new("git")
        .args(["-C", &root.display().to_string(), "ls-files"])
        .output()
    {
        if out.status.success() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let rel = line.trim().replace('\\', "/");
                if !rel.is_empty() && !rel.starts_with(".astmora/") && !rel.starts_with(".data/") {
                    files.push(rel);
                }
            }
        }
    }
    if files.is_empty() {
        collect_workspace_files_bounded(root, root, 0, 4, 400, &mut files);
    }
    if files.is_empty() {
        return String::new();
    }
    files.sort();
    files.dedup();
    let total = files.len();
    let mut rendered = if total <= max_files {
        let shown: Vec<String> = files
            .iter()
            .map(|rel| format_repo_file_label(root, rel))
            .collect();
        format!(
            "## Workspace Files (complete, {total} files)\n{}",
            shown.join(", ")
        )
    } else {
        let mut ranked: Vec<(u8, &String)> = files
            .iter()
            .map(|rel| (repo_path_priority_tier(rel), rel))
            .collect();
        ranked.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(b.1)));
        let shown: Vec<String> = ranked
            .iter()
            .take(max_files)
            .map(|(_, rel)| format_repo_file_label(root, rel))
            .collect();
        let mut s = format!(
            "## Workspace Files (source-prioritized {} of {total} files)\n{}, (+{} more)",
            shown.len(),
            shown.join(", "),
            total - max_files
        );
        if let Some(layout) = render_repo_layout_summary(&files) {
            s.push('\n');
            s.push_str(&layout);
        }
        s
    };
    for summary in extract_manifest_summaries(root) {
        rendered.push('\n');
        rendered.push_str(&summary);
    }
    let symbol_lines = extract_repo_symbol_map(root, &files);
    if !symbol_lines.is_empty() {
        rendered.push_str("\n- Symbols:");
        for line in symbol_lines {
            rendered.push('\n');
            rendered.push_str(&line);
        }
    }
    rendered
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '#' => return &line[..idx],
                _ => {}
            }
        }
    }
    line
}

fn unquote_toml_str(raw: &str) -> String {
    let s = raw.trim();
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        s[1..s.len() - 1].to_owned()
    } else {
        s.to_owned()
    }
}

fn format_dep_list(deps: &[String]) -> String {
    if deps.is_empty() {
        "deps=none".to_owned()
    } else if deps.len() <= 12 {
        format!("deps=[{}]", deps.join(", "))
    } else {
        format!(
            "deps=[{}, +{} more]",
            deps[..12].join(", "),
            deps.len() - 12
        )
    }
}

fn push_unique_str(out: &mut Vec<String>, val: String) {
    if !val.is_empty() && !out.iter().any(|existing| existing == &val) {
        out.push(val);
    }
}

fn summarize_cargo_toml(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > 16_384 {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let mut section = String::new();
    let mut pkg_name: Option<String> = None;
    let mut edition: Option<String> = None;
    let mut is_workspace = false;
    let mut deps: Vec<String> = Vec::new();
    let mut brace_depth: usize = 0;

    for raw_line in text.lines() {
        let trimmed = strip_toml_comment(raw_line).trim();
        if trimmed.is_empty() {
            continue;
        }
        if brace_depth == 0 && trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed[1..trimmed.len() - 1].trim().to_owned();
            if section == "workspace" {
                is_workspace = true;
            } else if let Some(rest) = section.strip_prefix("dependencies.") {
                if let Some(sub) = rest.split('.').next() {
                    push_unique_str(&mut deps, unquote_toml_str(sub));
                }
            }
            continue;
        }
        if brace_depth == 0 {
            if let Some((k, v)) = trimmed.split_once('=') {
                let key = unquote_toml_str(k);
                match section.as_str() {
                    "package" => {
                        if key == "name" && pkg_name.is_none() {
                            let val = unquote_toml_str(v);
                            if !val.is_empty() {
                                pkg_name = Some(val);
                            }
                        } else if key == "edition" && edition.is_none() {
                            let val = unquote_toml_str(v);
                            if !val.is_empty() {
                                edition = Some(val);
                            }
                        }
                    }
                    "dependencies" | "workspace.dependencies" => {
                        if !key.is_empty() && !key.contains([' ', '\t', '{', '}', '[', ']']) {
                            push_unique_str(&mut deps, key);
                        }
                    }
                    _ => {}
                }
            }
        }
        for ch in trimmed.chars() {
            match ch {
                '{' => brace_depth = brace_depth.saturating_add(1),
                '}' => brace_depth = brace_depth.saturating_sub(1),
                _ => {}
            }
        }
    }

    let mut parts = Vec::new();
    if let Some(name) = pkg_name {
        parts.push(format!("package=\"{name}\""));
    } else if is_workspace {
        parts.push("workspace".to_owned());
    }
    if let Some(ed) = edition {
        parts.push(format!("edition=\"{ed}\""));
    }
    parts.push(format_dep_list(&deps));
    Some(format!("- Manifest (Cargo.toml): {}", parts.join(", ")))
}

fn summarize_package_json(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > 32_768 {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&text).ok()?;
    let obj = val.as_object()?;
    let mut parts = Vec::new();
    if let Some(name) = obj
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(format!("name=\"{name}\""));
    }
    let mut deps: Vec<String> = obj
        .get("dependencies")
        .and_then(|v| v.as_object())
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    deps.sort();
    parts.push(format_dep_list(&deps));
    if let Some(dev_count) = obj
        .get("devDependencies")
        .and_then(|v| v.as_object())
        .map(|m| m.len())
        .filter(|&n| n > 0)
    {
        parts.push(format!("dev_deps={dev_count}"));
    }
    Some(format!("- Manifest (package.json): {}", parts.join(", ")))
}

fn summarize_go_mod(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > 16_384 {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let mut module_name: Option<String> = None;
    let mut go_ver: Option<String> = None;
    let mut deps: Vec<String> = Vec::new();
    let mut in_require_block = false;

    for raw_line in text.lines() {
        let no_comment = raw_line
            .split_once("//")
            .map(|(a, _)| a)
            .unwrap_or(raw_line);
        let trimmed = no_comment.trim();
        if trimmed.is_empty() {
            continue;
        }
        if in_require_block {
            if trimmed == ")" {
                in_require_block = false;
            } else if let Some(mod_path) = trimmed.split_whitespace().next() {
                push_unique_str(&mut deps, mod_path.to_owned());
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("module ") {
            let val = rest.trim();
            if !val.is_empty() && module_name.is_none() {
                module_name = Some(val.to_owned());
            }
        } else if let Some(rest) = trimmed.strip_prefix("go ") {
            let val = rest.trim();
            if !val.is_empty() && go_ver.is_none() {
                go_ver = Some(val.to_owned());
            }
        } else if trimmed.starts_with("require")
            && trimmed["require".len()..].trim_start().starts_with('(')
        {
            in_require_block = true;
        } else if let Some(rest) = trimmed.strip_prefix("require ") {
            if let Some(mod_path) = rest.split_whitespace().next() {
                push_unique_str(&mut deps, mod_path.to_owned());
            }
        }
    }

    let mut parts = Vec::new();
    if let Some(m) = module_name {
        parts.push(format!("module=\"{m}\""));
    }
    if let Some(v) = go_ver {
        parts.push(format!("go=\"{v}\""));
    }
    parts.push(format_dep_list(&deps));
    Some(format!("- Manifest (go.mod): {}", parts.join(", ")))
}

fn summarize_pyproject_toml(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > 16_384 {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let mut section = String::new();
    let mut name: Option<String> = None;
    let mut req_py: Option<String> = None;
    let mut has_deps: Option<bool> = None;
    let mut collecting_deps = false;
    let mut saw_dep_item = false;

    for raw_line in text.lines() {
        let trimmed = strip_toml_comment(raw_line).trim();
        if trimmed.is_empty() {
            continue;
        }
        if collecting_deps {
            if trimmed.contains(']') {
                let before_close = trimmed.split(']').next().unwrap_or("").trim();
                if !before_close.is_empty() {
                    saw_dep_item = true;
                }
                has_deps = Some(saw_dep_item);
                collecting_deps = false;
            } else {
                saw_dep_item = true;
            }
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed[1..trimmed.len() - 1].trim().to_owned();
            continue;
        }
        if section == "project" {
            if let Some((k, v)) = trimmed.split_once('=') {
                let key = unquote_toml_str(k);
                let val_trimmed = v.trim();
                if key == "name" && name.is_none() {
                    let s = unquote_toml_str(val_trimmed);
                    if !s.is_empty() {
                        name = Some(s);
                    }
                } else if key == "requires-python" && req_py.is_none() {
                    let s = unquote_toml_str(val_trimmed);
                    if !s.is_empty() {
                        req_py = Some(s);
                    }
                } else if key == "dependencies" {
                    if let Some(after_open) = val_trimmed.strip_prefix('[') {
                        if let Some(inner) = after_open.split(']').next() {
                            if after_open.contains(']') {
                                has_deps = Some(!inner.trim().is_empty());
                            } else {
                                collecting_deps = true;
                                saw_dep_item = !after_open.trim().is_empty();
                            }
                        }
                    }
                }
            }
        }
    }

    let mut parts = Vec::new();
    if let Some(n) = name {
        parts.push(format!("name=\"{n}\""));
    }
    if let Some(py) = req_py {
        parts.push(format!("requires-python=\"{py}\""));
    }
    if let Some(present) = has_deps {
        parts.push(
            if present {
                "deps=declared"
            } else {
                "deps=none"
            }
            .to_owned(),
        );
    }
    if parts.is_empty() {
        return None;
    }
    Some(format!("- Manifest (pyproject.toml): {}", parts.join(", ")))
}

fn extract_manifest_summaries(root: &Path) -> Vec<String> {
    let mut summaries = Vec::new();
    let candidates: [(&str, fn(&Path) -> Option<String>); 4] = [
        ("Cargo.toml", summarize_cargo_toml),
        ("package.json", summarize_package_json),
        ("go.mod", summarize_go_mod),
        ("pyproject.toml", summarize_pyproject_toml),
    ];
    for (rel, func) in candidates {
        if summaries.len() >= 2 {
            break;
        }
        let path = root.join(rel);
        if path.is_file() {
            if let Some(line) = func(&path) {
                summaries.push(line);
            }
        }
    }
    summaries
}

fn detect_python_local_packages(files: &[String]) -> Vec<String> {
    let mut pkgs = Vec::new();
    for rel in files {
        let clean = rel.trim().replace('\\', "/");
        if !(clean.ends_with(".py") || clean.ends_with(".pyi")) {
            continue;
        }
        let segs: Vec<&str> = clean.split('/').filter(|s| !s.is_empty()).collect();
        if segs.len() >= 3 && matches!(segs[0], "src" | "lib" | "app" | "core") {
            let pkg = segs[1];
            if !pkg.starts_with('.') && !pkg.contains('.') {
                push_unique_str(&mut pkgs, pkg.to_owned());
            }
        } else if segs.len() >= 2
            && clean.ends_with("/__init__.py")
            && repo_path_priority_tier(&clean) <= 2
        {
            let pkg = segs[0];
            if !pkg.starts_with('.') && !pkg.contains('.') {
                push_unique_str(&mut pkgs, pkg.to_owned());
            }
        }
    }
    pkgs.sort();
    pkgs
}

fn extract_local_imports(
    source: &str,
    lang: crate::runtime::symbols::SourceLang,
    py_local_pkgs: &[String],
) -> Vec<String> {
    let mut imports = Vec::new();
    for raw_line in source.lines().take(100) {
        if imports.len() >= 6 {
            break;
        }
        let trimmed = raw_line.trim();
        match lang {
            crate::runtime::symbols::SourceLang::Rust => {
                if trimmed.starts_with("#[cfg(test)]") {
                    break;
                }
                if let Some(rest) = trimmed
                    .strip_prefix("pub use ")
                    .or_else(|| trimmed.strip_prefix("use "))
                {
                    let target = rest.trim_start();
                    if let Some(after) = target
                        .strip_prefix("crate::")
                        .or_else(|| target.strip_prefix("super::"))
                    {
                        let ident = after
                            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                            .next()
                            .unwrap_or("");
                        if !ident.is_empty() && ident != "self" && ident != "super" {
                            push_unique_str(&mut imports, ident.to_owned());
                        }
                    }
                }
            }
            crate::runtime::symbols::SourceLang::TypeScript
            | crate::runtime::symbols::SourceLang::JavaScript => {
                for marker in ["from './", "from \"./", "from '../", "from \"../"] {
                    if let Some(idx) = trimmed.find(marker) {
                        let quote_start = idx + "from ".len();
                        let quote_ch = trimmed.as_bytes()[quote_start] as char;
                        let after = &trimmed[quote_start + 1..];
                        if let Some(end) = after.find(quote_ch) {
                            let rel = &after[..end];
                            if !rel.is_empty() {
                                push_unique_str(&mut imports, rel.to_owned());
                            }
                        }
                    }
                }
            }
            crate::runtime::symbols::SourceLang::Python => {
                if let Some(rest) = trimmed.strip_prefix("from ") {
                    if let Some(mod_name) = rest.split(" import").next() {
                        let clean = mod_name.trim();
                        if clean.starts_with('.') {
                            if !clean.is_empty() {
                                push_unique_str(&mut imports, clean.to_owned());
                            }
                        } else if py_local_pkgs.iter().any(|pkg| {
                            clean == pkg.as_str() || clean.starts_with(&format!("{pkg}."))
                        }) {
                            push_unique_str(&mut imports, clean.to_owned());
                        }
                    }
                } else if let Some(rest) = trimmed.strip_prefix("import ") {
                    let mod_name = rest
                        .split(" as ")
                        .next()
                        .unwrap_or(rest)
                        .split(',')
                        .next()
                        .unwrap_or("")
                        .trim();
                    if py_local_pkgs
                        .iter()
                        .any(|pkg| mod_name.starts_with(&format!("{pkg}.")))
                    {
                        push_unique_str(&mut imports, mod_name.to_owned());
                    }
                }
            }
            crate::runtime::symbols::SourceLang::Go => {
                if trimmed.starts_with("func ") || trimmed.starts_with("type ") {
                    break;
                }
                if let Some(start) = trimmed.find('"') {
                    let after = &trimmed[start + 1..];
                    if let Some(end) = after.find('"') {
                        let spec = &after[..end];
                        if spec.contains('/') {
                            if let Some(seg) = spec.rsplit('/').next().filter(|s| !s.is_empty()) {
                                push_unique_str(&mut imports, seg.to_owned());
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    imports
}

fn extract_repo_symbol_map(root: &Path, files: &[String]) -> Vec<String> {
    use std::collections::{HashMap, HashSet};
    use std::time::{Duration, Instant};

    let started = Instant::now();
    let py_local_pkgs = detect_python_local_packages(files);
    let mut ranked: Vec<(u8, &String)> = files
        .iter()
        .map(|rel| (repo_path_priority_tier(rel), rel))
        .collect();
    ranked.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(b.1)));
    let has_non_test_source = ranked.iter().any(|(tier, _)| *tier <= 2);

    // Phase 1: Parse top source files with compiled Tree-sitter AST (strict <45ms budget)
    // and gather per-file symbols + cross-file identifier usage for PageRank-style ranking.
    struct FileAnalysis {
        rel: String,
        tier: u8,
        imports: Vec<String>,
        symbols: Vec<(String, String)>, // (bare_name, formatted_label)
    }

    let mut analyzed: Vec<FileAnalysis> = Vec::new();
    let mut global_ident_file_freq: HashMap<String, usize> = HashMap::new();
    const MAX_ANALYZED_FILES: usize = 64;

    for (tier, rel) in ranked {
        if analyzed.len() >= MAX_ANALYZED_FILES || started.elapsed() > Duration::from_millis(45) {
            break;
        }
        if has_non_test_source && tier >= 3 {
            continue;
        }
        let Some(lang) = crate::runtime::symbols::SourceLang::from_path(Path::new(rel)) else {
            continue;
        };
        if matches!(
            lang,
            crate::runtime::symbols::SourceLang::Markdown
                | crate::runtime::symbols::SourceLang::Shell
        ) {
            continue;
        }
        let full = root.join(rel);
        let Ok(meta) = std::fs::metadata(&full) else {
            continue;
        };
        if !meta.is_file() || meta.len() > 256 * 1024 {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&full) else {
            continue;
        };
        let imports = extract_local_imports(&text, lang, &py_local_pkgs);
        let entries = crate::runtime::ast_engine::extract_ast_symbols_for_path(&text, &full)
            .unwrap_or_else(|| crate::runtime::symbols::extract_symbols(&text, lang));
        if let Some(ident_counts) =
            crate::runtime::ast_engine::extract_identifier_counts(&text, &full)
        {
            for ident in ident_counts.keys() {
                *global_ident_file_freq.entry(ident.clone()).or_insert(0) += 1;
            }
        }
        let mut syms: Vec<(String, String)> = Vec::new();
        let mut seen_labels: HashSet<String> = HashSet::new();
        for entry in entries {
            if (entry.kind == "mod" && entry.name == "tests")
                || entry.parent.as_deref() == Some("mod tests")
                || entry.parent.as_deref() == Some("tests")
                || entry.name.starts_with("test_")
                || entry.kind == "impl"
            {
                continue;
            }
            let formatted = if entry.kind == "method" {
                entry.name.clone()
            } else {
                format!("{} {}", entry.kind, entry.name)
            };
            if seen_labels.insert(formatted.clone()) {
                syms.push((entry.name, formatted));
            }
        }
        if imports.is_empty() && syms.is_empty() {
            continue;
        }
        analyzed.push(FileAnalysis {
            rel: rel.clone(),
            tier,
            imports,
            symbols: syms,
        });
    }

    // Phase 2: Score files & symbols by cross-file reference centrality (symbols referenced across
    // multiple files in the repo float to the top, giving the LLM the architectural backbone first).
    let mut scored: Vec<(u8, usize, String, Vec<String>, Vec<String>)> = analyzed
        .into_iter()
        .map(|mut fa| {
            let mut file_centrality = 0usize;
            let mut ranked_syms: Vec<(usize, usize, String)> = fa
                .symbols
                .drain(..)
                .enumerate()
                .map(|(orig_idx, (bare, label))| {
                    // Subtract 1 for defining file itself; clamp at 0.
                    let cross_refs = global_ident_file_freq
                        .get(&bare)
                        .copied()
                        .unwrap_or(0)
                        .saturating_sub(1);
                    file_centrality = file_centrality.saturating_add(cross_refs);
                    (cross_refs, orig_idx, label)
                })
                .collect();
            ranked_syms.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
            let top_labels: Vec<String> = ranked_syms.into_iter().map(|(_, _, l)| l).collect();
            (fa.tier, file_centrality, fa.rel, fa.imports, top_labels)
        })
        .collect();

    scored.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then(b.1.cmp(&a.1))
            .then(a.2.cmp(&b.2))
    });

    let mut lines = Vec::new();
    let mut total_bytes = 0usize;
    for (_tier, _centrality, rel, imports, syms) in scored {
        if lines.len() >= 16 {
            break;
        }
        let sym_str = if syms.len() > 10 {
            format!("{}, (+{} more)", syms[..10].join(", "), syms.len() - 10)
        } else {
            syms.join(", ")
        };
        let line = match (imports.is_empty(), sym_str.is_empty()) {
            (false, false) => format!("  {rel} (uses {}): {sym_str}", imports.join(", ")),
            (false, true) => format!("  {rel} (uses {})", imports.join(", ")),
            (true, false) => format!("  {rel}: {sym_str}"),
            (true, true) => continue,
        };
        if total_bytes + line.len() > 1800 {
            break;
        }
        total_bytes += line.len() + 1;
        lines.push(line);
    }
    lines
}

fn collect_workspace_files_bounded(
    root: &Path,
    dir: &Path,
    depth: usize,
    max_depth: usize,
    cap: usize,
    out: &mut Vec<String>,
) {
    if depth > max_depth || out.len() >= cap {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= cap {
            break;
        }
        let path = entry.path();
        let name = entry.file_name();
        let name_s = name.to_string_lossy();
        if matches!(
            name_s.as_ref(),
            ".git" | ".data" | ".astmora" | "target" | "node_modules" | ".venv" | "dist"
        ) {
            continue;
        }
        if path.is_dir() {
            collect_workspace_files_bounded(root, &path, depth + 1, max_depth, cap, out);
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if !rel.is_empty() {
                out.push(rel);
            }
        }
    }
}
