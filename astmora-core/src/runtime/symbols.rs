use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::{process::Command, sync::watch};

use super::{
    sandbox::{prepare_command_wrapper, prepare_sandbox, ChildContainmentGuard, SandboxConfig},
    tools::{resolve_path, ToolExecutionOutput},
};

const MAX_SOURCE_FILE_BYTES: u64 = 1024 * 1024;
const MAX_WALKED_FILES: usize = 4000;

const SKIP_DIRS: &[&str] = &[
    ".git",
    ".astmora",
    "target",
    "node_modules",
    "dist",
    "build",
    ".next",
    ".nuxt",
    ".venv",
    "venv",
    "__pycache__",
    ".data",
    ".gradle",
    ".idea",
    ".vscode",
    "vendor",
    ".cargo",
    "out",
    "coverage",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceLang {
    Rust,
    TypeScript,
    JavaScript,
    Python,
    Go,
    Kotlin,
    Java,
    CCpp,
    Shell,
    Markdown,
}

impl SourceLang {
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "rs" => Some(Self::Rust),
            "ts" | "tsx" | "mts" | "cts" => Some(Self::TypeScript),
            "js" | "jsx" | "mjs" | "cjs" => Some(Self::JavaScript),
            "py" | "pyi" => Some(Self::Python),
            "go" => Some(Self::Go),
            "kt" | "kts" => Some(Self::Kotlin),
            "java" => Some(Self::Java),
            "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" => Some(Self::CCpp),
            "sh" | "bash" | "zsh" => Some(Self::Shell),
            "md" | "mdx" => Some(Self::Markdown),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::TypeScript => "typescript",
            Self::JavaScript => "javascript",
            Self::Python => "python",
            Self::Go => "go",
            Self::Kotlin => "kotlin",
            Self::Java => "java",
            Self::CCpp => "c_cpp",
            Self::Shell => "shell",
            Self::Markdown => "markdown",
        }
    }

    fn uses_braces(self) -> bool {
        !matches!(self, Self::Python | Self::Markdown)
    }

    fn line_comment_prefix(self) -> &'static str {
        match self {
            Self::Python | Self::Shell => "#",
            Self::Markdown => "",
            _ => "//",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolEntry {
    pub kind: String,
    pub name: String,
    pub line: usize,
    pub end_line: usize,
    pub signature: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticEntry {
    pub severity: String,
    pub file: String,
    pub line: usize,
    pub column: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub message: String,
}

/// Execute the built-in `symbols` tool (`outline` | `definition` | `references` | `hover` | `call_graph` | `code_actions` | `diagnostics`).
pub async fn execute_symbols(
    args: &Value,
    base_cwd: &Path,
    workspace_root: &Path,
    sandbox: Option<&SandboxConfig>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> ToolExecutionOutput {
    execute_symbols_with_lsp(args, base_cwd, workspace_root, sandbox, None, cancel_rx).await
}

/// Execute `symbols` with optional live `LspManager` backing for LSP-first `definition`,
/// `references`, `hover`, and `code_actions`, seamlessly falling back to compiled Tree-sitter AST.
pub async fn execute_symbols_with_lsp(
    args: &Value,
    base_cwd: &Path,
    workspace_root: &Path,
    sandbox: Option<&SandboxConfig>,
    lsp: Option<&super::lsp::LspManager>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> ToolExecutionOutput {
    let action = args
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    match action.as_str() {
        "outline" => {
            let args = args.clone();
            let cwd = base_cwd.to_path_buf();
            let root = workspace_root.to_path_buf();
            tokio::task::spawn_blocking(move || execute_outline(&args, &cwd, &root))
                .await
                .unwrap_or_else(|e| {
                    ToolExecutionOutput::err(format!("symbols outline task failed: {e}"))
                })
        }
        "definition" | "def" | "definitions" => {
            if let (Some(lsp_mgr), Some(raw_path), Some(line), Some(col)) = (
                lsp,
                args.get("path").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()),
                args.get("line").and_then(Value::as_u64).filter(|&n| n >= 1),
                args.get("column").and_then(Value::as_u64).filter(|&n| n >= 1),
            ) {
                let target = resolve_path(raw_path, base_cwd);
                if target.is_file() {
                    if let Some(locs) = lsp_mgr
                        .lsp_goto_definition(
                            workspace_root,
                            &target,
                            line as usize,
                            col as usize,
                            Duration::from_millis(2500),
                        )
                        .await
                    {
                        return ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "action": "definition",
                            "backend": "lsp",
                            "count": locs.len(),
                            "definitions": locs,
                        }));
                    }
                }
            }
            let args = args.clone();
            let cwd = base_cwd.to_path_buf();
            let root = workspace_root.to_path_buf();
            tokio::task::spawn_blocking(move || execute_definition(&args, &cwd, &root))
                .await
                .unwrap_or_else(|e| {
                    ToolExecutionOutput::err(format!("symbols definition task failed: {e}"))
                })
        }
        "references" | "refs" | "ref" => {
            if let (Some(lsp_mgr), Some(raw_path), Some(line), Some(col)) = (
                lsp,
                args.get("path").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()),
                args.get("line").and_then(Value::as_u64).filter(|&n| n >= 1),
                args.get("column").and_then(Value::as_u64).filter(|&n| n >= 1),
            ) {
                let target = resolve_path(raw_path, base_cwd);
                let limit = args
                    .get("limit")
                    .and_then(Value::as_u64)
                    .unwrap_or(60)
                    .clamp(1, 200) as usize;
                if target.is_file() {
                    if let Some(locs) = lsp_mgr
                        .lsp_find_references(
                            workspace_root,
                            &target,
                            line as usize,
                            col as usize,
                            limit,
                            Duration::from_millis(3000),
                        )
                        .await
                    {
                        return ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "action": "references",
                            "backend": "lsp",
                            "count": locs.len(),
                            "references": locs,
                        }));
                    }
                }
            }
            let args = args.clone();
            let cwd = base_cwd.to_path_buf();
            let root = workspace_root.to_path_buf();
            tokio::task::spawn_blocking(move || execute_references(&args, &cwd, &root))
                .await
                .unwrap_or_else(|e| {
                    ToolExecutionOutput::err(format!("symbols references task failed: {e}"))
                })
        }
        "hover" | "doc" => {
            if let (Some(lsp_mgr), Some(raw_path), Some(line), Some(col)) = (
                lsp,
                args.get("path").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()),
                args.get("line").and_then(Value::as_u64).filter(|&n| n >= 1),
                args.get("column").and_then(Value::as_u64).filter(|&n| n >= 1),
            ) {
                let target = resolve_path(raw_path, base_cwd);
                if target.is_file() {
                    if let Some(hover_text) = lsp_mgr
                        .lsp_hover(
                            workspace_root,
                            &target,
                            line as usize,
                            col as usize,
                            Duration::from_millis(2500),
                        )
                        .await
                    {
                        return ToolExecutionOutput::ok_json(json!({
                            "ok": true,
                            "action": "hover",
                            "backend": "lsp",
                            "path": display_rel_path(&target, workspace_root),
                            "line": line,
                            "column": col,
                            "hover": hover_text,
                        }));
                    }
                }
            }
            let args = args.clone();
            let cwd = base_cwd.to_path_buf();
            let root = workspace_root.to_path_buf();
            tokio::task::spawn_blocking(move || execute_hover_ast(&args, &cwd, &root))
                .await
                .unwrap_or_else(|e| {
                    ToolExecutionOutput::err(format!("symbols hover task failed: {e}"))
                })
        }
        "call_graph" | "calls" | "callers" | "callees" => {
            let args = args.clone();
            let cwd = base_cwd.to_path_buf();
            let root = workspace_root.to_path_buf();
            tokio::task::spawn_blocking(move || execute_call_graph(&args, &cwd, &root))
                .await
                .unwrap_or_else(|e| {
                    ToolExecutionOutput::err(format!("symbols call_graph task failed: {e}"))
                })
        }
        "code_actions" | "quickfix" | "fixes" => {
            let Some(raw_path) = args
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return ToolExecutionOutput::err(
                    "`symbols(action=\"code_actions\")` requires parameter `path`",
                );
            };
            let target = resolve_path(raw_path, base_cwd);
            if !target.is_file() {
                return ToolExecutionOutput::err(format!("file not found: {}", target.display()));
            }
            let start_line = args
                .get("line")
                .or_else(|| args.get("start_line"))
                .and_then(Value::as_u64)
                .unwrap_or(1)
                .max(1) as usize;
            let end_line = args
                .get("end_line")
                .and_then(Value::as_u64)
                .map(|n| n.max(start_line as u64) as usize)
                .unwrap_or(start_line);
            if let Some(lsp_mgr) = lsp {
                if let Some(actions) = lsp_mgr
                    .lsp_code_actions(
                        workspace_root,
                        &target,
                        start_line,
                        end_line,
                        Duration::from_millis(2500),
                    )
                    .await
                {
                    return ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "action": "code_actions",
                        "backend": "lsp",
                        "path": display_rel_path(&target, workspace_root),
                        "line": start_line,
                        "end_line": end_line,
                        "count": actions.len(),
                        "actions": actions,
                    }));
                }
            }
            ToolExecutionOutput::ok_json(json!({
                "ok": true,
                "action": "code_actions",
                "backend": "none",
                "path": display_rel_path(&target, workspace_root),
                "count": 0,
                "actions": [],
                "note": "No live language server available for this file type; use `symbols(action=\"diagnostics\")` for compiler/AST diagnostics.",
            }))
        }
        "diagnostics" | "diag" | "check" => {
            execute_diagnostics(args, base_cwd, workspace_root, sandbox, cancel_rx).await
        }
        "" => ToolExecutionOutput::err(
            "missing required parameter: action (`outline`, `definition`, `references`, `hover`, `call_graph`, `code_actions`, or `diagnostics`)",
        ),
        other => ToolExecutionOutput::err(format!(
            "unknown symbols action `{other}` (expected `outline`, `definition`, `references`, `hover`, `call_graph`, `code_actions`, or `diagnostics`)"
        )),
    }
}

fn execute_outline(args: &Value, base_cwd: &Path, workspace_root: &Path) -> ToolExecutionOutput {
    let Some(raw_path) = args
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return ToolExecutionOutput::err("`symbols(action=\"outline\")` requires parameter `path`");
    };

    let path = resolve_path(raw_path, base_cwd);
    if !path.is_file() {
        return ToolExecutionOutput::err(format!("file not found: {}", path.display()));
    }
    let Some(lang) = SourceLang::from_path(&path) else {
        return ToolExecutionOutput::err(format!(
            "unsupported source file extension for outline: {}",
            path.display()
        ));
    };

    let content = match read_utf8_source(&path) {
        Ok(c) => c,
        Err(e) => return ToolExecutionOutput::err(e),
    };
    let total_lines = content.lines().count();
    let kind_filter = args
        .get("kind")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(150)
        .clamp(1, 400) as usize;

    let mut symbols = super::ast_engine::extract_ast_symbols_for_path(&content, &path)
        .unwrap_or_else(|| extract_symbols(&content, lang));
    if let Some(kf) = &kind_filter {
        symbols.retain(|s| s.kind.eq_ignore_ascii_case(kf));
    }
    let total_symbols = symbols.len();
    let truncated = total_symbols > limit;
    symbols.truncate(limit);

    let mut out = ToolExecutionOutput::ok_json(json!({
        "ok": true,
        "action": "outline",
        "path": display_rel_path(&path, workspace_root),
        "language": lang.as_str(),
        "total_lines": total_lines,
        "total_symbols": total_symbols,
        "truncated": truncated,
        "symbols": symbols,
    }));
    out.tool_path = Some(path.canonicalize().unwrap_or(path).display().to_string());
    out
}

fn execute_definition(args: &Value, base_cwd: &Path, workspace_root: &Path) -> ToolExecutionOutput {
    let Some(query) = args
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return ToolExecutionOutput::err(
            "`symbols(action=\"definition\")` requires parameter `query`",
        );
    };
    let search_root = args
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|p| resolve_path(p, base_cwd))
        .unwrap_or_else(|| base_cwd.to_path_buf());
    if !search_root.exists() {
        return ToolExecutionOutput::err(format!("path not found: {}", search_root.display()));
    }

    let kind_filter = args
        .get("kind")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let exact = args.get("exact").and_then(Value::as_bool).unwrap_or(false);
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(30)
        .clamp(1, 100) as usize;

    let query_lower = query.to_ascii_lowercase();
    let files = collect_source_files(&search_root);
    let mut ranked: Vec<(u8, u8, usize, String, Value)> = Vec::new();

    for (path, lang) in files {
        let Ok(content) = read_utf8_source(&path) else {
            continue;
        };
        // Fast lowercase substring pre-filter before running line parser.
        if !content.to_ascii_lowercase().contains(&query_lower) {
            continue;
        }
        let rel = display_rel_path(&path, workspace_root);
        let syms = super::ast_engine::extract_ast_symbols_for_path(&content, &path)
            .unwrap_or_else(|| extract_symbols(&content, lang));
        for sym in syms {
            if let Some(kf) = &kind_filter {
                if !sym.kind.eq_ignore_ascii_case(kf) {
                    continue;
                }
            }
            let name_lower = sym.name.to_ascii_lowercase();
            let rank = if sym.name == query {
                0
            } else if name_lower == query_lower {
                1
            } else if !exact && name_lower.starts_with(&query_lower) {
                2
            } else if !exact && name_lower.contains(&query_lower) {
                3
            } else {
                continue;
            };
            let tier = super::context::repo_path_priority_tier(&rel);
            ranked.push((
                rank,
                tier,
                sym.name.len(),
                rel.clone(),
                json!({
                    "path": rel,
                    "language": lang.as_str(),
                    "kind": sym.kind,
                    "name": sym.name,
                    "line": sym.line,
                    "end_line": sym.end_line,
                    "signature": sym.signature,
                    "parent": sym.parent,
                }),
            ));
        }
    }

    ranked.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then(a.1.cmp(&b.1))
            .then(a.2.cmp(&b.2))
            .then(a.3.cmp(&b.3))
    });
    let total = ranked.len();
    let truncated = total > limit;
    let definitions: Vec<Value> = ranked
        .into_iter()
        .take(limit)
        .map(|(_, _, _, _, v)| v)
        .collect();

    ToolExecutionOutput::ok_json(json!({
        "ok": true,
        "action": "definition",
        "query": query,
        "total": total,
        "count": definitions.len(),
        "truncated": truncated,
        "definitions": definitions,
    }))
}

fn execute_references(args: &Value, base_cwd: &Path, workspace_root: &Path) -> ToolExecutionOutput {
    let Some(query) = args
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return ToolExecutionOutput::err(
            "`symbols(action=\"references\")` requires parameter `query`",
        );
    };
    let search_root = args
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|p| resolve_path(p, base_cwd))
        .unwrap_or_else(|| base_cwd.to_path_buf());
    if !search_root.exists() {
        return ToolExecutionOutput::err(format!("path not found: {}", search_root.display()));
    }
    let include_comments = args
        .get("include_comments")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(60)
        .clamp(1, 200) as usize;

    let files = collect_source_files(&search_root);
    let mut matches: Vec<Value> = Vec::new();
    let mut truncated = false;

    'outer: for (path, lang) in files {
        let Ok(content) = read_utf8_source(&path) else {
            continue;
        };
        if !content.contains(query) {
            continue;
        }
        let rel = display_rel_path(&path, workspace_root);
        if !include_comments {
            let remaining = limit.saturating_sub(matches.len());
            if let Some(ast_refs) =
                super::ast_engine::extract_ast_references(&content, &path, query, remaining + 1)
            {
                for r in ast_refs {
                    if matches.len() >= limit {
                        truncated = true;
                        break 'outer;
                    }
                    matches.push(json!({
                        "path": rel,
                        "line": r.line,
                        "column": r.column,
                        "is_definition": r.is_definition,
                        "enclosing_symbol": r.enclosing_symbol,
                        "snippet": r.snippet,
                    }));
                }
                continue;
            }
        }
        let def_lines: HashSet<usize> = extract_symbols(&content, lang)
            .into_iter()
            .filter(|s| s.name == query)
            .map(|s| s.line)
            .collect();

        let comment_prefix = lang.line_comment_prefix();
        let mut in_block_comment = false;

        for (idx, line) in content.lines().enumerate() {
            let line_no = idx + 1;
            let trimmed = line.trim();
            if !include_comments {
                if in_block_comment {
                    if trimmed.contains("*/") {
                        in_block_comment = false;
                    }
                    continue;
                }
                if lang.uses_braces() && trimmed.starts_with("/*") {
                    if !trimmed.contains("*/") {
                        in_block_comment = true;
                    }
                    continue;
                }
                if !comment_prefix.is_empty() && trimmed.starts_with(comment_prefix) {
                    continue;
                }
            }

            let code_slice = if !include_comments && !comment_prefix.is_empty() {
                strip_trailing_line_comment(line, comment_prefix)
            } else {
                line
            };

            if let Some(col) = find_whole_word(code_slice, query) {
                if matches.len() >= limit {
                    truncated = true;
                    break 'outer;
                }
                matches.push(json!({
                    "path": rel,
                    "line": line_no,
                    "column": col + 1,
                    "is_definition": def_lines.contains(&line_no),
                    "snippet": truncate_chars(trimmed, 180),
                }));
            }
        }
    }

    ToolExecutionOutput::ok_json(json!({
        "ok": true,
        "action": "references",
        "query": query,
        "count": matches.len(),
        "truncated": truncated,
        "references": matches,
    }))
}

fn execute_hover_ast(args: &Value, base_cwd: &Path, workspace_root: &Path) -> ToolExecutionOutput {
    let query = args
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let search_root = args
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|p| resolve_path(p, base_cwd))
        .unwrap_or_else(|| base_cwd.to_path_buf());
    if !search_root.exists() {
        return ToolExecutionOutput::err(format!("path not found: {}", search_root.display()));
    }
    let Some(query) = query else {
        return ToolExecutionOutput::err(
            "`symbols(action=\"hover\")` requires `query` (or `path` + `line` + `column` with an active LSP server)",
        );
    };
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(10)
        .clamp(1, 30) as usize;
    let files = collect_source_files(&search_root);
    let mut hits: Vec<Value> = Vec::new();
    let needle_lower = query
        .rsplit([':', '.'])
        .next()
        .unwrap_or(query)
        .to_ascii_lowercase();
    for (path, _lang) in files {
        if hits.len() >= limit {
            break;
        }
        let Ok(content) = read_utf8_source(&path) else {
            continue;
        };
        if !content.to_ascii_lowercase().contains(&needle_lower) {
            continue;
        }
        let rel = display_rel_path(&path, workspace_root);
        for info in super::ast_engine::extract_hover_info(&content, &path, query) {
            if hits.len() >= limit {
                break;
            }
            hits.push(json!({
                "path": rel,
                "kind": info.kind,
                "name": info.name,
                "parent": info.parent,
                "line": info.line,
                "end_line": info.end_line,
                "signature": info.signature,
                "doc": info.doc,
            }));
        }
    }
    ToolExecutionOutput::ok_json(json!({
        "ok": true,
        "action": "hover",
        "backend": "ast",
        "query": query,
        "count": hits.len(),
        "items": hits,
    }))
}

fn execute_call_graph(args: &Value, base_cwd: &Path, workspace_root: &Path) -> ToolExecutionOutput {
    let Some(query) = args
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return ToolExecutionOutput::err(
            "`symbols(action=\"call_graph\")` requires parameter `query` (function or method name)",
        );
    };
    let search_root = args
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|p| resolve_path(p, base_cwd))
        .unwrap_or_else(|| base_cwd.to_path_buf());
    if !search_root.exists() {
        return ToolExecutionOutput::err(format!("path not found: {}", search_root.display()));
    }
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(40)
        .clamp(1, 150) as usize;
    let target_name = query.rsplit([':', '.']).next().unwrap_or(query).trim();
    let files = collect_source_files(&search_root);

    let mut callers: Vec<Value> = Vec::new();
    let mut callees: Vec<Value> = Vec::new();
    let mut seen_callees: HashSet<(String, String)> = HashSet::new();

    for (path, _lang) in files {
        let Ok(content) = read_utf8_source(&path) else {
            continue;
        };
        if !content.contains(target_name) {
            continue;
        }
        let Some(edges) = super::ast_engine::extract_call_edges(&content, &path) else {
            continue;
        };
        let rel = display_rel_path(&path, workspace_root);
        for edge in edges {
            if edge.callee == target_name && edge.caller != target_name && callers.len() < limit {
                callers.push(json!({
                    "path": rel,
                    "caller": edge.caller,
                    "caller_parent": edge.caller_parent,
                    "caller_line": edge.caller_line,
                    "call_line": edge.call_line,
                    "snippet": edge.snippet,
                }));
            }
            if edge.caller == target_name
                && edge.callee != target_name
                && callees.len() < limit
                && seen_callees.insert((rel.clone(), edge.callee.clone()))
            {
                callees.push(json!({
                    "path": rel,
                    "callee": edge.callee,
                    "call_line": edge.call_line,
                    "snippet": edge.snippet,
                }));
            }
        }
    }

    ToolExecutionOutput::ok_json(json!({
        "ok": true,
        "action": "call_graph",
        "backend": "ast",
        "query": query,
        "caller_count": callers.len(),
        "callee_count": callees.len(),
        "callers": callers,
        "callees": callees,
    }))
}

async fn execute_diagnostics(
    args: &Value,
    base_cwd: &Path,
    workspace_root: &Path,
    sandbox: Option<&SandboxConfig>,
    cancel_rx: &mut watch::Receiver<bool>,
) -> ToolExecutionOutput {
    let target = args
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|p| resolve_path(p, base_cwd))
        .unwrap_or_else(|| base_cwd.to_path_buf());
    let start_dir = if target.is_file() {
        target.parent().unwrap_or(base_cwd).to_path_buf()
    } else {
        target.clone()
    };
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(40)
        .clamp(1, 150) as usize;
    let timeout_secs = args
        .get("timeout")
        .and_then(Value::as_u64)
        .unwrap_or(45)
        .clamp(5, 120);

    let Some((tool, root, program, cmd_args)) =
        detect_diagnostics_toolchain(&start_dir, workspace_root, &target)
    else {
        return ToolExecutionOutput::err(format!(
            "no supported diagnostics toolchain detected near `{}` (supported: Cargo.toml, tsconfig.json, go.mod, Python files)",
            start_dir.display()
        ));
    };

    let prepared_sandbox = sandbox.and_then(prepare_sandbox);
    let command_wrapper = sandbox.and_then(|cfg| prepare_command_wrapper(cfg, false));

    let mut cmd = if let Some(wrapper) = command_wrapper {
        let mut c = Command::new(wrapper.program);
        c.args(wrapper.prefix_args).arg(&program).args(&cmd_args);
        c
    } else {
        let mut c = Command::new(&program);
        c.args(&cmd_args);
        c
    };

    cmd.current_dir(&root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    #[cfg(unix)]
    {
        if let Some(sb) = prepared_sandbox {
            // SAFETY: `PreparedSandbox::apply_in_child` only invokes async-signal-safe
            // OS syscalls (`syscall`, `open`, `close`, `prctl`) with zero heap allocations.
            unsafe {
                cmd.pre_exec(move || sb.apply_in_child());
            }
        }
    }

    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return ToolExecutionOutput::err(format!(
                "failed to launch diagnostics tool `{tool}` (`{program}`): {e}"
            ));
        }
    };
    let _containment = ChildContainmentGuard::attach(child.id());

    let wait_cancel = async {
        loop {
            if *cancel_rx.borrow() {
                break;
            }
            if cancel_rx.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    };

    let output = tokio::select! {
        biased;
        () = wait_cancel => {
            return ToolExecutionOutput::err("diagnostics cancelled");
        }
        res = tokio::time::timeout(Duration::from_secs(timeout_secs), child.wait_with_output()) => {
            match res {
                Ok(Ok(out)) => out,
                Ok(Err(e)) => return ToolExecutionOutput::err(format!("diagnostics wait error: {e}")),
                Err(_) => return ToolExecutionOutput::err(format!("diagnostics `{tool}` timed out after {timeout_secs}s")),
            }
        }
    };

    let exit_code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    let mut diags = match tool {
        "cargo" => parse_cargo_json_diagnostics(&stdout, &root, workspace_root),
        "tsc" => parse_tsc_diagnostics(&stdout, &stderr, &root, workspace_root),
        "go" => parse_colon_diagnostics(&stderr, &stdout, "error", &root, workspace_root),
        "py_compile" => parse_python_compile_diagnostics(&stderr, &root, workspace_root),
        "node_check" => parse_node_check_diagnostics(&stderr, &target, workspace_root),
        _ => Vec::new(),
    };

    let error_count = diags.iter().filter(|d| d.severity == "error").count();
    let warning_count = diags.iter().filter(|d| d.severity == "warning").count();
    let total = diags.len();
    let truncated = total > limit;
    diags.truncate(limit);

    let mut payload = json!({
        "ok": true,
        "action": "diagnostics",
        "tool": tool,
        "root": display_rel_path(&root, workspace_root),
        "exit_code": exit_code,
        "clean": exit_code == 0 && error_count == 0,
        "error_count": error_count,
        "warning_count": warning_count,
        "total": total,
        "truncated": truncated,
        "diagnostics": diags,
    });
    if exit_code != 0 && total == 0 {
        let fallback = if !stderr.trim().is_empty() {
            truncate_chars(stderr.trim(), 1200)
        } else {
            truncate_chars(stdout.trim(), 1200)
        };
        payload["raw_error"] = Value::String(fallback);
    }

    ToolExecutionOutput::ok_json(payload)
}

fn detect_diagnostics_toolchain(
    start_dir: &Path,
    workspace_root: &Path,
    target: &Path,
) -> Option<(&'static str, PathBuf, String, Vec<String>)> {
    if target.is_file() && SourceLang::from_path(target) == Some(SourceLang::Python) {
        return Some((
            "py_compile",
            start_dir.to_path_buf(),
            "python3".to_owned(),
            vec![
                "-m".to_owned(),
                "py_compile".to_owned(),
                target.display().to_string(),
            ],
        ));
    }

    let mut cur = Some(start_dir);
    while let Some(dir) = cur {
        if dir.join("Cargo.toml").is_file() {
            let cargo_bin = super::lsp::find_binary_in_path("cargo")
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "cargo".to_owned());
            return Some((
                "cargo",
                dir.to_path_buf(),
                cargo_bin,
                vec![
                    "check".to_owned(),
                    "--message-format=json".to_owned(),
                    "--quiet".to_owned(),
                ],
            ));
        }
        if dir.join("tsconfig.json").is_file() {
            let edited = if target.is_file() {
                vec![target.to_path_buf()]
            } else {
                Vec::new()
            };
            let effective_tsconfig = super::lsp::resolve_effective_tsconfig(dir, &edited);
            let tsc_root = effective_tsconfig.parent().unwrap_or(dir).to_path_buf();
            let tsconfig_arg = effective_tsconfig.display().to_string();
            if let Some(tsc_bin) =
                super::lsp::find_workspace_local_bin(&tsc_root, workspace_root, "tsc")
                    .or_else(|| super::lsp::find_workspace_local_bin(dir, workspace_root, "tsc"))
                    .or_else(|| super::lsp::find_binary_in_path("tsc"))
            {
                return Some((
                    "tsc",
                    tsc_root,
                    tsc_bin.display().to_string(),
                    vec![
                        "--noEmit".to_owned(),
                        "--pretty".to_owned(),
                        "false".to_owned(),
                        "-p".to_owned(),
                        tsconfig_arg,
                    ],
                ));
            }
            let npx_bin = super::lsp::find_binary_in_path("npx")
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "npx".to_owned());
            return Some((
                "tsc",
                tsc_root,
                npx_bin,
                vec![
                    "--no-install".to_owned(),
                    "tsc".to_owned(),
                    "--noEmit".to_owned(),
                    "--pretty".to_owned(),
                    "false".to_owned(),
                    "-p".to_owned(),
                    tsconfig_arg,
                ],
            ));
        }
        if dir.join("go.mod").is_file() {
            let go_bin = super::lsp::find_binary_in_path("go")
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "go".to_owned());
            return Some((
                "go",
                dir.to_path_buf(),
                go_bin,
                vec!["vet".to_owned(), "./...".to_owned()],
            ));
        }
        if dir == workspace_root {
            break;
        }
        cur = dir.parent();
    }
    if target.is_file() && SourceLang::from_path(target) == Some(SourceLang::JavaScript) {
        if let Some(node_bin) = super::lsp::find_binary_in_path("node") {
            return Some((
                "node_check",
                start_dir.to_path_buf(),
                node_bin.display().to_string(),
                vec!["--check".to_owned(), target.display().to_string()],
            ));
        }
    }
    None
}

pub fn parse_cargo_json_diagnostics(
    stdout: &str,
    project_root: &Path,
    workspace_root: &Path,
) -> Vec<DiagnosticEntry> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for line in stdout.lines() {
        let Ok(val) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if val.get("reason").and_then(Value::as_str) != Some("compiler-message") {
            continue;
        }
        let Some(msg) = val.get("message") else {
            continue;
        };
        let level = msg
            .get("level")
            .and_then(Value::as_str)
            .unwrap_or("warning");
        if !matches!(level, "error" | "warning") {
            continue;
        }
        let text = msg
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if text.is_empty()
            || text.starts_with("aborting due to")
            || text.ends_with("warnings emitted")
        {
            continue;
        }
        let code = msg
            .get("code")
            .and_then(|c| c.get("code"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let spans = msg.get("spans").and_then(Value::as_array);
        let primary = spans.and_then(|arr| {
            arr.iter()
                .find(|s| s.get("is_primary").and_then(Value::as_bool) == Some(true))
                .or_else(|| arr.first())
        });
        let (file, line_no, col_no) = if let Some(sp) = primary {
            let raw_file = sp.get("file_name").and_then(Value::as_str).unwrap_or("");
            let abs = project_root.join(raw_file);
            (
                display_rel_path(&abs, workspace_root),
                sp.get("line_start").and_then(Value::as_u64).unwrap_or(0) as usize,
                sp.get("column_start").and_then(Value::as_u64).unwrap_or(0) as usize,
            )
        } else {
            (display_rel_path(project_root, workspace_root), 0, 0)
        };
        let dedup_key = format!("{level}:{file}:{line_no}:{col_no}:{text}");
        if seen.insert(dedup_key) {
            out.push(DiagnosticEntry {
                severity: level.to_owned(),
                file,
                line: line_no,
                column: col_no,
                code,
                message: truncate_chars(text, 240),
            });
        }
    }
    out
}

pub fn parse_tsc_diagnostics(
    stdout: &str,
    stderr: &str,
    project_root: &Path,
    workspace_root: &Path,
) -> Vec<DiagnosticEntry> {
    let mut out = Vec::new();
    for line in stdout.lines().chain(stderr.lines()) {
        // Format: `src/foo.ts(12,5): error TS2322: Type ...`
        let Some((lhs, rhs)) = line.split_once("): ") else {
            continue;
        };
        let Some((file_raw, coords)) = lhs.rsplit_once('(') else {
            continue;
        };
        let Some((line_s, col_s)) = coords.split_once(',') else {
            continue;
        };
        let (Ok(line_no), Ok(col_no)) = (
            line_s.trim().parse::<usize>(),
            col_s.trim().parse::<usize>(),
        ) else {
            continue;
        };
        let (severity, rest) = if let Some(r) = rhs.strip_prefix("error ") {
            ("error", r)
        } else if let Some(r) = rhs.strip_prefix("warning ") {
            ("warning", r)
        } else {
            continue;
        };
        let (code, message) = match rest.split_once(": ") {
            Some((c, m)) => (Some(c.trim().to_owned()), m.trim()),
            None => (None, rest.trim()),
        };
        out.push(DiagnosticEntry {
            severity: severity.to_owned(),
            file: display_rel_path(&project_root.join(file_raw.trim()), workspace_root),
            line: line_no,
            column: col_no,
            code,
            message: truncate_chars(message, 240),
        });
    }
    out
}

fn parse_colon_diagnostics(
    stderr: &str,
    stdout: &str,
    default_severity: &str,
    project_root: &Path,
    workspace_root: &Path,
) -> Vec<DiagnosticEntry> {
    let mut out = Vec::new();
    for line in stderr.lines().chain(stdout.lines()) {
        let parts: Vec<&str> = line.splitn(4, ':').collect();
        if parts.len() < 4 {
            continue;
        }
        let Ok(line_no) = parts[1].trim().parse::<usize>() else {
            continue;
        };
        let col_no = parts[2].trim().parse::<usize>().unwrap_or(0);
        let msg = if col_no > 0 {
            parts[3].trim()
        } else {
            parts[2].trim()
        };
        out.push(DiagnosticEntry {
            severity: default_severity.to_owned(),
            file: display_rel_path(&project_root.join(parts[0].trim()), workspace_root),
            line: line_no,
            column: col_no,
            code: None,
            message: truncate_chars(msg, 240),
        });
    }
    out
}

fn parse_python_compile_diagnostics(
    stderr: &str,
    project_root: &Path,
    workspace_root: &Path,
) -> Vec<DiagnosticEntry> {
    let trimmed = stderr.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut file = display_rel_path(project_root, workspace_root);
    let mut line_no = 0usize;
    for line in trimmed.lines() {
        if let Some(after) = line.trim().strip_prefix("File \"") {
            if let Some((f, rest)) = after.split_once("\", line ") {
                file = display_rel_path(&project_root.join(f), workspace_root);
                line_no = rest
                    .split(|c: char| !c.is_ascii_digit())
                    .next()
                    .and_then(|d| d.parse().ok())
                    .unwrap_or(0);
            }
        }
    }
    let last_msg = trimmed
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or(trimmed);
    vec![DiagnosticEntry {
        severity: "error".to_owned(),
        file,
        line: line_no,
        column: 0,
        code: None,
        message: truncate_chars(last_msg.trim(), 240),
    }]
}

fn parse_node_check_diagnostics(
    stderr: &str,
    target: &Path,
    workspace_root: &Path,
) -> Vec<DiagnosticEntry> {
    let trimmed = stderr.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let lines: Vec<&str> = trimmed.lines().collect();
    let mut line_no = 1usize;
    let mut col_no = 1usize;
    let mut msg = trimmed.to_owned();
    if let Some(first) = lines.first() {
        if let Some((_, line_str)) = first.rsplit_once(':') {
            if let Ok(n) = line_str.trim().parse::<usize>() {
                line_no = n.max(1);
            }
        }
    }
    for line in lines.iter().skip(1).take(6) {
        if !line.is_empty()
            && line.chars().all(|c| c == ' ' || c == '\t' || c == '^')
            && line.contains('^')
        {
            if let Some(idx) = line.find('^') {
                col_no = idx + 1;
                break;
            }
        }
    }
    for line in &lines {
        let lt = line.trim();
        if let Some(rest) = lt
            .strip_prefix("SyntaxError:")
            .or_else(|| lt.strip_prefix("Error:"))
        {
            let m = rest.trim();
            if !m.is_empty() {
                msg = m.to_owned();
                break;
            }
        }
    }
    vec![DiagnosticEntry {
        severity: "error".to_owned(),
        file: display_rel_path(target, workspace_root),
        line: line_no,
        column: col_no,
        code: None,
        message: truncate_chars(&msg, 240),
    }]
}

// ---------------------------------------------------------------------------
// Pure-Rust Multi-Language Structural Symbol Extractor
// ---------------------------------------------------------------------------

pub fn extract_symbols(source: &str, lang: SourceLang) -> Vec<SymbolEntry> {
    if let Some(ast_lang) = super::ast_engine::AstLang::from_source_lang(lang) {
        if let Some(syms) = super::ast_engine::extract_ast_symbols(source, ast_lang) {
            return syms;
        }
    }
    match lang {
        SourceLang::Python => extract_python_symbols(source),
        SourceLang::Markdown => extract_markdown_symbols(source),
        _ => extract_brace_lang_symbols(source, lang),
    }
}

struct OpenScope {
    sym_idx: Option<usize>,
    parent_label: Option<String>,
    open_depth: i32,
}

fn extract_brace_lang_symbols(source: &str, lang: SourceLang) -> Vec<SymbolEntry> {
    let lines: Vec<&str> = source.lines().collect();
    let mut symbols: Vec<SymbolEntry> = Vec::new();
    let mut scopes: Vec<OpenScope> = Vec::new();
    let mut depth: i32 = 0;
    let mut in_block_comment = false;

    for (idx, raw_line) in lines.iter().enumerate() {
        let line_no = idx + 1;
        let cleaned = strip_comments_and_strings(raw_line, lang, &mut in_block_comment);
        let trimmed = raw_line.trim();
        let cleaned_trim = cleaned.trim();

        let prev_depth = depth;
        let current_parent = scopes.iter().rev().find_map(|s| s.parent_label.clone());

        if !cleaned_trim.is_empty() {
            if let Some((kind, name, is_container, container_label)) =
                parse_brace_declaration(cleaned_trim, trimmed, lang, current_parent.as_deref())
            {
                let sig = clean_signature(trimmed);
                let sym_idx = symbols.len();
                let opens_here = cleaned.contains('{');
                let closes_same_line = opens_here && brace_delta(&cleaned) <= 0;
                let parent = if is_container && kind == "impl" {
                    None
                } else {
                    current_parent
                };
                symbols.push(SymbolEntry {
                    kind: kind.to_owned(),
                    name,
                    line: line_no,
                    end_line: line_no,
                    signature: sig,
                    parent,
                });

                // Track multi-line body spans for brace-delimited symbols.
                let is_statement_only = !opens_here && cleaned_trim.ends_with(';');
                if !is_statement_only && !closes_same_line {
                    scopes.push(OpenScope {
                        sym_idx: Some(sym_idx),
                        parent_label: if is_container { container_label } else { None },
                        open_depth: prev_depth,
                    });
                }
            }
        }

        depth += brace_delta(&cleaned);
        if depth < 0 {
            depth = 0;
        }

        while let Some(top) = scopes.last() {
            // Close scope once brace depth returns to or below the pre-declaration depth,
            // provided at least one brace was opened (or we passed the signature header).
            if depth <= top.open_depth && (cleaned.contains('}') || prev_depth > top.open_depth) {
                let closed = scopes.pop().unwrap();
                if let Some(si) = closed.sym_idx {
                    symbols[si].end_line = line_no;
                }
            } else {
                break;
            }
        }
    }

    let last_line = lines.len().max(1);
    for open in scopes {
        if let Some(si) = open.sym_idx {
            if symbols[si].end_line == symbols[si].line {
                symbols[si].end_line = last_line;
            }
        }
    }
    symbols
}

fn parse_brace_declaration(
    cleaned: &str,
    raw_trimmed: &str,
    lang: SourceLang,
    current_parent: Option<&str>,
) -> Option<(&'static str, String, bool, Option<String>)> {
    match lang {
        SourceLang::Rust => parse_rust_decl(cleaned, current_parent),
        SourceLang::TypeScript | SourceLang::JavaScript => {
            parse_ts_js_decl(cleaned, raw_trimmed, current_parent)
        }
        SourceLang::Go => parse_go_decl(cleaned),
        SourceLang::Kotlin => parse_kotlin_decl(cleaned, current_parent),
        SourceLang::Java => parse_java_decl(cleaned, current_parent),
        SourceLang::CCpp => parse_c_cpp_decl(cleaned, current_parent),
        SourceLang::Shell => parse_shell_decl(cleaned),
        SourceLang::Python | SourceLang::Markdown => None,
    }
}

fn parse_rust_decl(
    cleaned: &str,
    current_parent: Option<&str>,
) -> Option<(&'static str, String, bool, Option<String>)> {
    if cleaned.starts_with("#[") || cleaned.starts_with("use ") || cleaned.starts_with("pub use ") {
        return None;
    }
    let s = strip_rust_vis_and_mods(cleaned);

    if let Some(rest) = s.strip_prefix("fn ") {
        let name = take_ident(rest)?;
        let kind = if current_parent.is_some() {
            "method"
        } else {
            "fn"
        };
        return Some((kind, name, false, None));
    }
    if let Some(rest) = s.strip_prefix("struct ") {
        let name = take_ident(rest)?;
        return Some(("struct", name.clone(), true, Some(format!("struct {name}"))));
    }
    if let Some(rest) = s.strip_prefix("enum ") {
        let name = take_ident(rest)?;
        return Some(("enum", name.clone(), true, Some(format!("enum {name}"))));
    }
    if let Some(rest) = s.strip_prefix("trait ") {
        let name = take_ident(rest)?;
        return Some(("trait", name.clone(), true, Some(format!("trait {name}"))));
    }
    if let Some(rest) = s.strip_prefix("impl") {
        if rest.starts_with(' ') || rest.starts_with('<') {
            let header = rest
                .split('{')
                .next()
                .unwrap_or(rest)
                .split(" where ")
                .next()
                .unwrap_or(rest)
                .trim();
            let target = extract_rust_impl_target(header)?;
            return Some(("impl", target.clone(), true, Some(format!("impl {target}"))));
        }
    }
    if let Some(rest) = s.strip_prefix("type ") {
        let name = take_ident(rest)?;
        return Some(("type", name, false, None));
    }
    if let Some(rest) = s.strip_prefix("const ") {
        let name = take_ident(rest)?;
        if current_parent.is_none() {
            return Some(("const", name, false, None));
        }
    }
    if let Some(rest) = s.strip_prefix("static ") {
        let rest = rest.strip_prefix("mut ").unwrap_or(rest);
        let name = take_ident(rest)?;
        if current_parent.is_none() {
            return Some(("static", name, false, None));
        }
    }
    if let Some(rest) = s.strip_prefix("mod ") {
        let name = take_ident(rest)?;
        return Some(("mod", name.clone(), true, Some(format!("mod {name}"))));
    }
    if let Some(rest) = s.strip_prefix("macro_rules!") {
        let name = take_ident(rest.trim_start())?;
        return Some(("macro", name, false, None));
    }
    None
}

fn strip_rust_vis_and_mods(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        if let Some(rest) = s.strip_prefix("pub(") {
            if let Some((_, after)) = rest.split_once(')') {
                s = after;
                continue;
            }
        }
        let mut matched = false;
        for kw in ["pub ", "async ", "unsafe ", "const ", "extern "] {
            if kw == "const " {
                if let Some(rest) = s.strip_prefix("const ") {
                    let after = rest.trim_start();
                    if after.starts_with("fn ") || after.starts_with("unsafe ") {
                        s = rest;
                        matched = true;
                        break;
                    }
                }
                continue;
            }
            if kw == "extern " {
                if let Some(rest) = s.strip_prefix("extern ") {
                    let rest = rest.trim_start();
                    // Skip optional ABI string `"C"` (already scrubbed to `""` or raw).
                    let rest = if let Some(after_q) = rest.strip_prefix('"') {
                        after_q.split_once('"').map(|(_, r)| r).unwrap_or(rest)
                    } else {
                        rest
                    };
                    s = rest;
                    matched = true;
                    break;
                }
            } else if let Some(rest) = s.strip_prefix(kw) {
                s = rest;
                matched = true;
                break;
            }
        }
        if !matched {
            return s;
        }
    }
}

fn extract_rust_impl_target(header: &str) -> Option<String> {
    // Strip leading generic parameters `<T: Clone, ...>`
    let mut s = header.trim();
    if s.starts_with('<') {
        let mut depth = 0i32;
        let mut cut = None;
        for (i, ch) in s.char_indices() {
            match ch {
                '<' => depth += 1,
                '>' => {
                    depth -= 1;
                    if depth == 0 {
                        cut = Some(i + 1);
                        break;
                    }
                }
                _ => {}
            }
        }
        if let Some(end) = cut {
            s = s[end..].trim();
        }
    }
    let clean = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty() {
        None
    } else {
        Some(truncate_chars(&clean, 64))
    }
}

fn parse_ts_js_decl(
    cleaned: &str,
    _raw_trimmed: &str,
    current_parent: Option<&str>,
) -> Option<(&'static str, String, bool, Option<String>)> {
    if cleaned.starts_with("import ") || cleaned.starts_with("return ") {
        return None;
    }
    let mut s = cleaned.trim_start();
    for kw in ["export ", "default ", "declare ", "abstract ", "async "] {
        while let Some(rest) = s.strip_prefix(kw) {
            s = rest.trim_start();
        }
    }
    if let Some(rest) = s.strip_prefix("function") {
        let rest = rest
            .trim_start()
            .strip_prefix('*')
            .unwrap_or(rest)
            .trim_start();
        let name = take_ident(rest)?;
        return Some(("fn", name, false, None));
    }
    if let Some(rest) = s.strip_prefix("class ") {
        let name = take_ident(rest)?;
        return Some(("class", name.clone(), true, Some(format!("class {name}"))));
    }
    if let Some(rest) = s.strip_prefix("interface ") {
        let name = take_ident(rest)?;
        return Some((
            "interface",
            name.clone(),
            true,
            Some(format!("interface {name}")),
        ));
    }
    if let Some(rest) = s.strip_prefix("type ") {
        let name = take_ident(rest)?;
        if rest.contains('=') {
            return Some(("type", name, false, None));
        }
    }
    if let Some(rest) = s.strip_prefix("enum ") {
        let name = take_ident(rest)?;
        return Some(("enum", name.clone(), true, Some(format!("enum {name}"))));
    }
    if let Some(rest) = s.strip_prefix("const ") {
        if current_parent.is_none() {
            let name = take_ident(rest)?;
            if rest.contains("=>") || rest.contains("function") {
                return Some(("fn", name, false, None));
            }
            if cleaned.starts_with("export ") {
                return Some(("const", name, false, None));
            }
        }
    }
    // Class methods: `[public|private|protected|static|readonly|async|get|set] name(...) {`
    if current_parent.is_some() {
        let mut ms = cleaned.trim_start();
        for kw in [
            "public ",
            "private ",
            "protected ",
            "static ",
            "readonly ",
            "override ",
            "async ",
            "get ",
            "set ",
        ] {
            while let Some(rest) = ms.strip_prefix(kw) {
                ms = rest.trim_start();
            }
        }
        if let Some(name) = take_ident(ms) {
            let after = ms[name.len()..].trim_start();
            if !is_control_keyword(&name)
                && (after.starts_with('(') || after.starts_with('<'))
                && cleaned.contains('{')
            {
                return Some(("method", name, false, None));
            }
        }
    }
    None
}

fn parse_go_decl(cleaned: &str) -> Option<(&'static str, String, bool, Option<String>)> {
    if let Some(rest) = cleaned.strip_prefix("func ") {
        let rest = rest.trim_start();
        if let Some(after_open) = rest.strip_prefix('(') {
            if let Some((recv, after_recv)) = after_open.split_once(')') {
                let name = take_ident(after_recv.trim_start())?;
                let recv_type = recv.split_whitespace().last().unwrap_or(recv).trim();
                return Some(("method", name, false, Some(format!("({recv_type})"))));
            }
        }
        let name = take_ident(rest)?;
        return Some(("fn", name, false, None));
    }
    if let Some(rest) = cleaned.strip_prefix("type ") {
        let name = take_ident(rest)?;
        let after = rest[name.len()..].trim_start();
        let kind = if after.starts_with("struct") {
            "struct"
        } else if after.starts_with("interface") {
            "interface"
        } else {
            "type"
        };
        return Some((
            kind,
            name.clone(),
            matches!(kind, "struct" | "interface"),
            Some(name),
        ));
    }
    None
}

fn parse_kotlin_decl(
    cleaned: &str,
    current_parent: Option<&str>,
) -> Option<(&'static str, String, bool, Option<String>)> {
    if cleaned.starts_with('@') || cleaned.starts_with("import ") || cleaned.starts_with("package ")
    {
        return None;
    }
    let mut s = cleaned.trim_start();
    for kw in [
        "public ",
        "private ",
        "internal ",
        "protected ",
        "override ",
        "open ",
        "abstract ",
        "final ",
        "sealed ",
        "data ",
        "value ",
        "inline ",
        "infix ",
        "operator ",
        "tailrec ",
        "suspend ",
        "companion ",
        "enum ",
        "annotation ",
        "actual ",
        "expect ",
    ] {
        while let Some(rest) = s.strip_prefix(kw) {
            s = rest.trim_start();
        }
    }
    if let Some(rest) = s.strip_prefix("fun ") {
        // Handle generic `fun <T> foo(...)` or extension `fun Foo.bar(...)`.
        let mut r = rest.trim_start();
        if r.starts_with('<') {
            if let Some((_, after)) = r.split_once('>') {
                r = after.trim_start();
            }
        }
        let header = r.split('(').next().unwrap_or(r).trim();
        let raw_name = header.rsplit('.').next().unwrap_or(header).trim();
        let name = take_ident(raw_name)?;
        let kind = if current_parent.is_some() {
            "method"
        } else {
            "fn"
        };
        return Some((kind, name, false, None));
    }
    if let Some(rest) = s.strip_prefix("class ") {
        let name = take_ident(rest)?;
        return Some(("class", name.clone(), true, Some(format!("class {name}"))));
    }
    if let Some(rest) = s.strip_prefix("interface ") {
        let name = take_ident(rest)?;
        return Some((
            "interface",
            name.clone(),
            true,
            Some(format!("interface {name}")),
        ));
    }
    if let Some(rest) = s.strip_prefix("object ") {
        let name = take_ident(rest)?;
        return Some(("object", name.clone(), true, Some(format!("object {name}"))));
    }
    if let Some(rest) = s.strip_prefix("typealias ") {
        let name = take_ident(rest)?;
        return Some(("type", name, false, None));
    }
    None
}

fn parse_java_decl(
    cleaned: &str,
    current_parent: Option<&str>,
) -> Option<(&'static str, String, bool, Option<String>)> {
    if cleaned.starts_with('@') || cleaned.starts_with("import ") || cleaned.starts_with("package ")
    {
        return None;
    }
    let mut s = cleaned.trim_start();
    for kw in [
        "public ",
        "private ",
        "protected ",
        "static ",
        "final ",
        "abstract ",
        "synchronized ",
        "native ",
        "default ",
        "sealed ",
        "non-sealed ",
    ] {
        while let Some(rest) = s.strip_prefix(kw) {
            s = rest.trim_start();
        }
    }
    if let Some(rest) = s.strip_prefix("class ") {
        let name = take_ident(rest)?;
        return Some(("class", name.clone(), true, Some(format!("class {name}"))));
    }
    if let Some(rest) = s.strip_prefix("interface ") {
        let name = take_ident(rest)?;
        return Some((
            "interface",
            name.clone(),
            true,
            Some(format!("interface {name}")),
        ));
    }
    if let Some(rest) = s.strip_prefix("enum ") {
        let name = take_ident(rest)?;
        return Some(("enum", name.clone(), true, Some(format!("enum {name}"))));
    }
    if let Some(rest) = s.strip_prefix("record ") {
        let name = take_ident(rest)?;
        return Some(("record", name.clone(), true, Some(format!("record {name}"))));
    }
    if current_parent.is_some()
        && cleaned.contains('(')
        && (cleaned.contains('{') || cleaned.ends_with(')'))
    {
        if let Some(before_paren) = s.split('(').next() {
            let candidate = before_paren.split_whitespace().last()?;
            let name = take_ident(candidate)?;
            if !is_control_keyword(&name) && !before_paren.contains('=') {
                return Some(("method", name, false, None));
            }
        }
    }
    None
}

fn parse_c_cpp_decl(
    cleaned: &str,
    current_parent: Option<&str>,
) -> Option<(&'static str, String, bool, Option<String>)> {
    if cleaned.starts_with('#') {
        return None;
    }
    if let Some(rest) = cleaned.strip_prefix("struct ") {
        if cleaned.contains('{') {
            let name = take_ident(rest)?;
            return Some(("struct", name.clone(), true, Some(format!("struct {name}"))));
        }
    }
    if let Some(rest) = cleaned.strip_prefix("class ") {
        if cleaned.contains('{') {
            let name = take_ident(rest)?;
            return Some(("class", name.clone(), true, Some(format!("class {name}"))));
        }
    }
    if let Some(rest) = cleaned.strip_prefix("enum ") {
        let rest = rest.strip_prefix("class ").unwrap_or(rest);
        if cleaned.contains('{') {
            let name = take_ident(rest)?;
            return Some(("enum", name.clone(), true, Some(format!("enum {name}"))));
        }
    }
    if let Some(rest) = cleaned.strip_prefix("namespace ") {
        if cleaned.contains('{') {
            let name = take_ident(rest)?;
            return Some((
                "namespace",
                name.clone(),
                true,
                Some(format!("namespace {name}")),
            ));
        }
    }
    if cleaned.contains('(') && cleaned.contains('{') && !cleaned.contains(';') {
        if let Some(before_paren) = cleaned.split('(').next() {
            let raw = before_paren
                .split_whitespace()
                .last()?
                .trim_start_matches('*');
            let raw = raw.rsplit("::").next().unwrap_or(raw);
            let name = take_ident(raw)?;
            if !is_control_keyword(&name) && !before_paren.contains('=') {
                let kind = if current_parent.is_some() {
                    "method"
                } else {
                    "fn"
                };
                return Some((kind, name, false, None));
            }
        }
    }
    None
}

fn parse_shell_decl(cleaned: &str) -> Option<(&'static str, String, bool, Option<String>)> {
    if let Some(rest) = cleaned.strip_prefix("function ") {
        let name = take_ident(rest.trim_start())?;
        return Some(("fn", name, false, None));
    }
    if let Some((lhs, rhs)) = cleaned.split_once("()") {
        let name = lhs.trim();
        if !name.is_empty()
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            && rhs.trim().starts_with('{')
        {
            return Some(("fn", name.to_owned(), false, None));
        }
    }
    None
}

fn extract_python_symbols(source: &str) -> Vec<SymbolEntry> {
    let lines: Vec<&str> = source.lines().collect();
    let mut symbols: Vec<SymbolEntry> = Vec::new();
    // Stack of (sym_idx, indent_cols, optional class parent label)
    let mut stack: Vec<(usize, usize, Option<String>)> = Vec::new();

    for (idx, raw) in lines.iter().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = raw
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .map(|c| if c == '\t' { 4 } else { 1 })
            .sum::<usize>();

        while let Some(&(si, top_indent, _)) = stack.last() {
            if indent <= top_indent {
                stack.pop();
                symbols[si].end_line = last_non_blank_line(&lines, idx);
            } else {
                break;
            }
        }

        let parent = stack.iter().rev().find_map(|(_, _, lbl)| lbl.clone());
        if let Some(rest) = trimmed.strip_prefix("class ") {
            if let Some(name) = take_ident(rest) {
                let si = symbols.len();
                symbols.push(SymbolEntry {
                    kind: "class".to_owned(),
                    name: name.clone(),
                    line: line_no,
                    end_line: line_no,
                    signature: clean_signature(trimmed),
                    parent,
                });
                stack.push((si, indent, Some(format!("class {name}"))));
            }
        } else if let Some(rest) = trimmed
            .strip_prefix("async def ")
            .or_else(|| trimmed.strip_prefix("def "))
        {
            if let Some(name) = take_ident(rest) {
                let si = symbols.len();
                let kind = if parent.is_some() { "method" } else { "fn" };
                symbols.push(SymbolEntry {
                    kind: kind.to_owned(),
                    name,
                    line: line_no,
                    end_line: line_no,
                    signature: clean_signature(trimmed),
                    parent,
                });
                stack.push((si, indent, None));
            }
        }
    }

    let final_line = last_non_blank_line(&lines, lines.len());
    for (si, _, _) in stack {
        symbols[si].end_line = final_line.max(symbols[si].line);
    }
    symbols
}

fn extract_markdown_symbols(source: &str) -> Vec<SymbolEntry> {
    let lines: Vec<&str> = source.lines().collect();
    let mut symbols: Vec<SymbolEntry> = Vec::new();
    let mut stack: Vec<(usize, usize, String)> = Vec::new();
    let mut in_fence = false;

    for (idx, raw) in lines.iter().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let hashes = trimmed.chars().take_while(|&c| c == '#').count();
        if (1..=6).contains(&hashes) && trimmed.as_bytes().get(hashes) == Some(&b' ') {
            let title = trimmed[hashes..].trim().trim_end_matches('#').trim();
            if title.is_empty() {
                continue;
            }
            while let Some(&(si, lvl, _)) = stack.last() {
                if lvl >= hashes {
                    stack.pop();
                    symbols[si].end_line = line_no.saturating_sub(1).max(symbols[si].line);
                } else {
                    break;
                }
            }
            let parent = stack.last().map(|(_, _, p)| p.clone());
            let si = symbols.len();
            symbols.push(SymbolEntry {
                kind: format!("h{hashes}"),
                name: title.to_owned(),
                line: line_no,
                end_line: line_no,
                signature: truncate_chars(trimmed, 120),
                parent,
            });
            stack.push((si, hashes, title.to_owned()));
        }
    }

    let total = lines.len().max(1);
    for (si, _, _) in stack {
        symbols[si].end_line = total.max(symbols[si].line);
    }
    symbols
}

// ---------------------------------------------------------------------------
// Low-Level Lexing & File Helpers
// ---------------------------------------------------------------------------

fn strip_comments_and_strings(line: &str, lang: SourceLang, in_block_comment: &mut bool) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut i = 0usize;
    let mut in_str: Option<char> = None;
    let hash_comments = matches!(lang, SourceLang::Shell | SourceLang::Python);

    while i < chars.len() {
        if *in_block_comment {
            if chars[i] == '*' && i + 1 < chars.len() && chars[i + 1] == '/' {
                *in_block_comment = false;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }

        if let Some(q) = in_str {
            if chars[i] == '\\' && i + 1 < chars.len() {
                i += 2;
                continue;
            }
            if chars[i] == q {
                in_str = None;
            }
            i += 1;
            continue;
        }

        if !hash_comments && chars[i] == '/' && i + 1 < chars.len() {
            if chars[i + 1] == '/' {
                break;
            }
            if chars[i + 1] == '*' {
                *in_block_comment = true;
                i += 2;
                continue;
            }
        }
        if hash_comments && chars[i] == '#' {
            break;
        }

        if matches!(chars[i], '"' | '`') {
            in_str = Some(chars[i]);
            out.push('"');
            out.push('"');
            i += 1;
            continue;
        }
        // Single-quoted strings (skip Rust lifetimes like `'a` or `'static`).
        if chars[i] == '\'' {
            if lang == SourceLang::Rust {
                // Only treat `'x'` or `'\n'` char literals as quoted, not `'static` lifetimes.
                if i + 2 < chars.len() && chars[i + 2] == '\'' {
                    i += 3;
                    continue;
                }
                if i + 3 < chars.len() && chars[i + 1] == '\\' && chars[i + 3] == '\'' {
                    i += 4;
                    continue;
                }
                out.push('\'');
                i += 1;
                continue;
            }
            in_str = Some('\'');
            i += 1;
            continue;
        }

        out.push(chars[i]);
        i += 1;
    }
    out
}

fn brace_delta(cleaned: &str) -> i32 {
    let mut delta = 0i32;
    for ch in cleaned.chars() {
        match ch {
            '{' => delta += 1,
            '}' => delta -= 1,
            _ => {}
        }
    }
    delta
}

fn take_ident(s: &str) -> Option<String> {
    let trimmed = s.trim_start();
    let mut chars = trimmed.chars();
    let first = chars.next()?;
    if !(first.is_ascii_alphabetic() || first == '_' || first == '$') {
        return None;
    }
    let mut ident = String::new();
    ident.push(first);
    for ch in chars {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '$' {
            ident.push(ch);
        } else {
            break;
        }
    }
    Some(ident)
}

fn is_control_keyword(ident: &str) -> bool {
    matches!(
        ident,
        "if" | "else"
            | "for"
            | "while"
            | "switch"
            | "match"
            | "catch"
            | "try"
            | "return"
            | "sizeof"
            | "typeof"
            | "new"
            | "throw"
            | "await"
            | "when"
            | "loop"
    )
}

fn clean_signature(trimmed: &str) -> String {
    let stripped = trimmed.trim_end_matches('{').trim_end_matches(':').trim();
    truncate_chars(stripped, 140)
}

fn last_non_blank_line(lines: &[&str], before_idx: usize) -> usize {
    let mut i = before_idx;
    while i > 0 {
        i -= 1;
        if !lines[i].trim().is_empty() {
            return i + 1;
        }
    }
    1
}

fn strip_trailing_line_comment<'a>(line: &'a str, prefix: &str) -> &'a str {
    let mut in_double = false;
    let mut in_single = false;
    let bytes = line.as_bytes();
    let pref = prefix.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if in_double {
            if bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        if in_single {
            if bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == b'\'' {
                in_single = false;
            }
            i += 1;
            continue;
        }
        if bytes[i] == b'"' {
            in_double = true;
            i += 1;
            continue;
        }
        if bytes[i..].starts_with(pref) {
            return &line[..i];
        }
        i += 1;
    }
    line
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn find_whole_word(haystack: &str, needle: &str) -> Option<usize> {
    let mut offset = 0usize;
    while let Some(pos) = haystack[offset..].find(needle) {
        let abs = offset + pos;
        let end = abs + needle.len();
        let before_ok = abs == 0 || !is_ident_byte(haystack.as_bytes()[abs - 1]);
        let after_ok = end == haystack.len() || !is_ident_byte(haystack.as_bytes()[end]);
        if before_ok && after_ok {
            return Some(abs);
        }
        offset = abs + needle.len().max(1);
    }
    None
}

fn collect_source_files(root: &Path) -> Vec<(PathBuf, SourceLang)> {
    let mut out = Vec::new();
    if root.is_file() {
        if let Some(lang) = SourceLang::from_path(root) {
            out.push((root.to_path_buf(), lang));
        }
        return out;
    }
    let dir_priority = |p: &Path| -> u8 {
        let seg = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if matches!(
            seg,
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
        ) {
            1
        } else if matches!(
            seg,
            "tests" | "testing" | "test" | "__tests__" | "spec" | "specs"
        ) {
            3
        } else if matches!(
            seg,
            "doc"
                | "docs"
                | "changelog"
                | "changelogs"
                | "bench"
                | "benchmarks"
                | "example"
                | "examples"
        ) {
            4
        } else {
            2
        }
    };
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if out.len() >= MAX_WALKED_FILES {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        // LIFO stack pops last-pushed item first: push lower-priority & lexicographically later dirs first
        // so primary source trees (`src/`, `lib/`, ...) are scanned before `testing/` and `docs/`.
        children.sort_by(|a, b| match (a.is_dir(), b.is_dir()) {
            (false, true) => std::cmp::Ordering::Less,
            (true, false) => std::cmp::Ordering::Greater,
            (true, true) => dir_priority(b).cmp(&dir_priority(a)).then_with(|| b.cmp(a)),
            (false, false) => a.cmp(b),
        });
        for path in children {
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if path.is_dir() {
                if !SKIP_DIRS.contains(&name) && !name.starts_with('.') {
                    stack.push(path);
                }
            } else if let Some(lang) = SourceLang::from_path(&path) {
                if let Ok(meta) = std::fs::metadata(&path) {
                    if meta.len() <= MAX_SOURCE_FILE_BYTES {
                        out.push((path, lang));
                        if out.len() >= MAX_WALKED_FILES {
                            break;
                        }
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| {
        let rel_a =
            a.0.strip_prefix(root)
                .unwrap_or(&a.0)
                .to_string_lossy()
                .replace('\\', "/");
        let rel_b =
            b.0.strip_prefix(root)
                .unwrap_or(&b.0)
                .to_string_lossy()
                .replace('\\', "/");
        super::context::repo_path_priority_tier(&rel_a)
            .cmp(&super::context::repo_path_priority_tier(&rel_b))
            .then_with(|| rel_a.cmp(&rel_b))
    });
    out
}

fn read_utf8_source(path: &Path) -> Result<String, String> {
    let meta =
        std::fs::metadata(path).map_err(|e| format!("failed to stat `{}`: {e}", path.display()))?;
    if meta.len() > MAX_SOURCE_FILE_BYTES {
        return Err(format!(
            "file `{}` exceeds 1MB symbol index limit ({} bytes)",
            path.display(),
            meta.len()
        ));
    }
    let bytes =
        std::fs::read(path).map_err(|e| format!("failed to read `{}`: {e}", path.display()))?;
    if bytes.iter().take(4096).any(|&b| b == 0) {
        return Err(format!("binary file skipped: {}", path.display()));
    }
    String::from_utf8(bytes).map_err(|_| format!("non-UTF-8 file skipped: {}", path.display()))
}

fn display_rel_path(path: &Path, workspace_root: &Path) -> String {
    let ws = workspace_root
        .canonicalize()
        .unwrap_or_else(|_| workspace_root.to_path_buf());
    let p = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    p.strip_prefix(&ws).unwrap_or(&p).display().to_string()
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

const IMPACT_BUDGET_MS: u64 = 55;
const IMPACT_MAX_FILES_SCANNED: usize = 350;
const IMPACT_MAX_SYMBOLS: usize = 3;
const IMPACT_MAX_CONSUMERS: usize = 4;
const IMPACT_MAX_TEST_REFS: usize = 3;
const IMPACT_MAX_SIBLINGS: usize = 3;

fn is_impact_test_path(rel_norm: &str) -> bool {
    let low = rel_norm.to_ascii_lowercase();
    let fname = low.rsplit('/').next().unwrap_or(&low);
    low.contains("/tests/")
        || low.contains("/test/")
        || low.contains("/testing/")
        || low.starts_with("tests/")
        || low.starts_with("test/")
        || fname.starts_with("test_")
        || fname.ends_with("_test.rs")
        || fname.ends_with("_test.go")
        || fname.ends_with("_test.py")
        || fname.ends_with(".test.ts")
        || fname.ends_with(".test.js")
        || fname.ends_with(".spec.ts")
        || fname.ends_with(".spec.js")
        || fname == "tests.rs"
}

fn is_generic_symbol_name(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.len() < 4 {
        return true;
    }
    let low = trimmed.to_ascii_lowercase();
    matches!(
        low.as_str(),
        "main"
            | "init"
            | "__init__"
            | "__new__"
            | "__str__"
            | "__repr__"
            | "__eq__"
            | "__hash__"
            | "__len__"
            | "__iter__"
            | "__call__"
            | "__getitem__"
            | "__setitem__"
            | "default"
            | "from"
            | "into"
            | "clone"
            | "drop"
            | "next"
            | "build"
            | "parse"
            | "format"
            | "render"
            | "update"
            | "apply"
            | "handle"
            | "process"
            | "execute"
            | "check"
            | "validate"
            | "helper"
            | "setup"
            | "teardown"
    ) || low.starts_with("test_")
}

fn line_has_word_ident(line: &str, ident: &str) -> bool {
    if ident.is_empty() || line.len() < ident.len() {
        return false;
    }
    let bytes = line.as_bytes();
    let needle = ident.as_bytes();
    let mut pos = 0usize;
    while let Some(rel) = line[pos..].find(ident) {
        let idx = pos + rel;
        let left_ok = idx == 0 || !is_ident_byte(bytes[idx - 1]);
        let right_idx = idx + needle.len();
        let right_ok = right_idx >= bytes.len() || !is_ident_byte(bytes[right_idx]);
        if left_ok && right_ok {
            return true;
        }
        pos = idx + 1;
        while pos < line.len() && !line.is_char_boundary(pos) {
            pos += 1;
        }
    }
    false
}

fn is_comment_only_line(trimmed: &str, lang: SourceLang) -> bool {
    if trimmed.is_empty() {
        return true;
    }
    match lang {
        SourceLang::Python | SourceLang::Shell => trimmed.starts_with('#'),
        _ => trimmed.starts_with("//") || trimmed.starts_with("/*") || trimmed.starts_with('*'),
    }
}

fn changed_line_numbers(before: &str, after: &str) -> Vec<usize> {
    let old_lines: Vec<&str> = before.lines().collect();
    let new_lines: Vec<&str> = after.lines().collect();
    if old_lines == new_lines {
        return Vec::new();
    }
    let mut prefix = 0usize;
    let min_len = old_lines.len().min(new_lines.len());
    while prefix < min_len && old_lines[prefix] == new_lines[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < (min_len - prefix)
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let new_end = new_lines.len().saturating_sub(suffix);
    let mut changed = Vec::new();
    if new_end > prefix {
        for idx in prefix..new_end {
            changed.push(idx + 1);
        }
    } else if !new_lines.is_empty() {
        let anchor = (prefix + 1).min(new_lines.len());
        changed.push(anchor);
    }
    changed
}

/// Deterministic, zero-LSP, bounded (<55ms) cross-file AST symbol impact analyzer attached to
/// successful `edit` / `apply_patch` calls on non-test source files.
///
/// Uses compiled Tree-sitter AST (`extract_symbols`) to identify edited functions/classes/methods
/// and scans up to 350 same-language files in `workspace_root` (works identically on host
/// workspaces and Docker bind-mounted containers) to surface:
/// - `consumers`: cross-file non-test callers/consumers (`path:line`)
/// - `test_refs`: cross-file test references (`path:line`) — catches downstream caller tests
/// - `siblings`: cross-file sibling definitions sharing the symbol/method name (`path:line`)
pub fn compute_edit_symbol_impact(
    file_path: &Path,
    before_content: &str,
    after_content: &str,
    workspace_root: &Path,
) -> Option<Value> {
    let start = std::time::Instant::now();
    let lang = SourceLang::from_path(file_path)?;
    if matches!(lang, SourceLang::Markdown | SourceLang::Shell) {
        return None;
    }
    let rel_edited = display_rel_path(file_path, workspace_root).replace('\\', "/");
    if is_impact_test_path(&rel_edited) {
        return None;
    }

    let changed = changed_line_numbers(before_content, after_content);
    if changed.is_empty() {
        return None;
    }

    let syms = extract_symbols(after_content, lang);
    if syms.is_empty() {
        return None;
    }

    let mut target_names: Vec<String> = Vec::new();
    for &ln in &changed {
        let mut enclosing: Vec<&SymbolEntry> = syms
            .iter()
            .filter(|s| ln >= s.line && ln <= s.end_line.max(s.line))
            .collect();
        enclosing.sort_by_key(|s| s.end_line.saturating_sub(s.line));
        for sym in enclosing {
            for cand in std::iter::once(sym.name.as_str()).chain(sym.parent.as_deref()) {
                if !is_generic_symbol_name(cand)
                    && !target_names.iter().any(|existing| existing == cand)
                    && target_names.len() < IMPACT_MAX_SYMBOLS
                {
                    target_names.push(cand.to_owned());
                }
            }
            if target_names.len() >= IMPACT_MAX_SYMBOLS {
                break;
            }
        }
        if target_names.len() >= IMPACT_MAX_SYMBOLS {
            break;
        }
    }
    if target_names.is_empty() {
        return None;
    }

    let edited_canon = file_path
        .canonicalize()
        .unwrap_or_else(|_| file_path.to_path_buf());
    let all_files = collect_source_files(workspace_root);

    struct ImpactAcc {
        symbol: String,
        consumers: Vec<String>,
        test_refs: Vec<String>,
        siblings: Vec<String>,
    }
    let mut accs: Vec<ImpactAcc> = target_names
        .into_iter()
        .map(|symbol| ImpactAcc {
            symbol,
            consumers: Vec::new(),
            test_refs: Vec::new(),
            siblings: Vec::new(),
        })
        .collect();

    let mut scanned = 0usize;
    for (cand_path, cand_lang) in all_files {
        if cand_lang != lang {
            continue;
        }
        if scanned >= IMPACT_MAX_FILES_SCANNED
            || start.elapsed() > Duration::from_millis(IMPACT_BUDGET_MS)
        {
            break;
        }
        let cand_canon = cand_path
            .canonicalize()
            .unwrap_or_else(|_| cand_path.clone());
        if cand_canon == edited_canon {
            continue;
        }
        let Ok(raw) = read_utf8_source(&cand_path) else {
            continue;
        };
        scanned += 1;

        let matching_indices: Vec<usize> = accs
            .iter()
            .enumerate()
            .filter(|(_, a)| raw.contains(&a.symbol))
            .map(|(i, _)| i)
            .collect();
        if matching_indices.is_empty() {
            continue;
        }

        let rel = display_rel_path(&cand_path, workspace_root).replace('\\', "/");
        let is_test = is_impact_test_path(&rel);
        let mut parsed_syms: Option<Vec<SymbolEntry>> = None;

        for idx in matching_indices {
            let acc = &mut accs[idx];
            let need_more = if is_test {
                acc.test_refs.len() < IMPACT_MAX_TEST_REFS
            } else {
                acc.consumers.len() < IMPACT_MAX_CONSUMERS
                    || acc.siblings.len() < IMPACT_MAX_SIBLINGS
            };
            if !need_more {
                continue;
            }

            if !is_test && acc.siblings.len() < IMPACT_MAX_SIBLINGS {
                let syms_ref = parsed_syms.get_or_insert_with(|| extract_symbols(&raw, cand_lang));
                if let Some(sib) = syms_ref.iter().find(|s| s.name == acc.symbol) {
                    let loc = format!("{rel}:{}", sib.line);
                    if !acc.siblings.contains(&loc) {
                        acc.siblings.push(loc);
                    }
                    continue;
                }
            }

            for (line_idx, line) in raw.lines().enumerate() {
                let trimmed = line.trim();
                if is_comment_only_line(trimmed, cand_lang) {
                    continue;
                }
                if line_has_word_ident(line, &acc.symbol) {
                    let loc = format!("{rel}:{}", line_idx + 1);
                    if is_test {
                        if acc.test_refs.len() < IMPACT_MAX_TEST_REFS && !acc.test_refs.contains(&loc)
                        {
                            acc.test_refs.push(loc);
                        }
                    } else if acc.consumers.len() < IMPACT_MAX_CONSUMERS
                        && !acc.consumers.contains(&loc)
                    {
                        acc.consumers.push(loc);
                    }
                    break;
                }
            }
        }
    }

    let entries: Vec<Value> = accs
        .into_iter()
        .filter(|a| !a.consumers.is_empty() || !a.test_refs.is_empty() || !a.siblings.is_empty())
        .map(|a| {
            let mut obj = serde_json::Map::new();
            obj.insert("symbol".into(), json!(a.symbol));
            if !a.consumers.is_empty() {
                obj.insert("consumers".into(), json!(a.consumers));
            }
            if !a.siblings.is_empty() {
                obj.insert("siblings".into(), json!(a.siblings));
            }
            if !a.test_refs.is_empty() {
                obj.insert("test_refs".into(), json!(a.test_refs));
            }
            Value::Object(obj)
        })
        .collect();

    if entries.is_empty() {
        None
    } else {
        Some(Value::Array(entries))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn extracts_rust_structs_impls_methods_and_exact_line_spans() {
        let src = r#"pub struct Engine {
    pub id: String,
}

impl Engine {
    pub async fn run(&self, name: &str) -> Result<(), String> {
        let brace_in_str = "} not closing {";
        let _ = brace_in_str;
        Ok(())
    }
}

pub enum Status {
    Ok,
    Err,
}
"#;
        let syms = extract_symbols(src, SourceLang::Rust);
        assert_eq!(syms.len(), 4, "{syms:?}");
        assert_eq!(syms[0].kind, "struct");
        assert_eq!(syms[0].name, "Engine");
        assert_eq!((syms[0].line, syms[0].end_line), (1, 3));

        assert_eq!(syms[1].kind, "impl");
        assert_eq!(syms[1].name, "Engine");
        assert_eq!((syms[1].line, syms[1].end_line), (5, 11));

        assert_eq!(syms[2].kind, "method");
        assert_eq!(syms[2].name, "run");
        assert_eq!(syms[2].parent.as_deref(), Some("impl Engine"));
        assert_eq!((syms[2].line, syms[2].end_line), (6, 10));

        assert_eq!(syms[3].kind, "enum");
        assert_eq!(syms[3].name, "Status");
        assert_eq!((syms[3].line, syms[3].end_line), (13, 16));
    }

    #[test]
    fn extracts_python_ts_go_kotlin_and_markdown_symbols() {
        let py =
            "class Worker:\n    def start(self):\n        return 1\n\nasync def top():\n    pass\n";
        let py_syms = extract_symbols(py, SourceLang::Python);
        assert_eq!(py_syms.len(), 3, "{py_syms:?}");
        assert_eq!(py_syms[0].name, "Worker");
        assert_eq!(py_syms[0].end_line, 3);
        assert_eq!(py_syms[1].kind, "method");
        assert_eq!(py_syms[1].parent.as_deref(), Some("class Worker"));
        assert_eq!(py_syms[2].name, "top");

        let ts = "export interface Config {\n  host: string;\n}\nexport class Client {\n  async fetch(url: string) {\n    return url;\n  }\n}\nexport const helper = (x: number) => x + 1;\n";
        let ts_syms = extract_symbols(ts, SourceLang::TypeScript);
        assert!(ts_syms
            .iter()
            .any(|s| s.kind == "interface" && s.name == "Config"));
        assert!(ts_syms
            .iter()
            .any(|s| s.kind == "class" && s.name == "Client"));
        assert!(ts_syms.iter().any(|s| s.kind == "method"
            && s.name == "fetch"
            && s.parent.as_deref() == Some("class Client")));
        assert!(ts_syms.iter().any(|s| s.kind == "fn" && s.name == "helper"));

        let go = "type Server struct {\n\tport int\n}\nfunc (s *Server) Start() error {\n\treturn nil\n}\n";
        let go_syms = extract_symbols(go, SourceLang::Go);
        assert!(go_syms
            .iter()
            .any(|s| s.kind == "struct" && s.name == "Server"));
        assert!(go_syms
            .iter()
            .any(|s| s.kind == "method" && s.name == "Start"));

        let kt = "class Repo {\n  suspend fun load(id: String) {\n  }\n}\n";
        let kt_syms = extract_symbols(kt, SourceLang::Kotlin);
        assert!(kt_syms
            .iter()
            .any(|s| s.kind == "class" && s.name == "Repo"));
        assert!(kt_syms.iter().any(|s| s.kind == "method"
            && s.name == "load"
            && s.parent.as_deref() == Some("class Repo")));

        let md = "# Intro\n```bash\n# not a heading\n```\n## Details\ntext\n";
        let md_syms = extract_symbols(md, SourceLang::Markdown);
        assert_eq!(md_syms.len(), 2, "{md_syms:?}");
        assert_eq!(md_syms[0].name, "Intro");
        assert_eq!(md_syms[1].name, "Details");
        assert_eq!(md_syms[1].parent.as_deref(), Some("Intro"));
    }

    #[tokio::test]
    async fn outline_definition_and_references_work_across_workspace() {
        let tmp = tempdir().unwrap();
        let ws = tmp.path();
        std::fs::create_dir_all(ws.join("src")).unwrap();
        std::fs::write(
            ws.join("src/math.rs"),
            "pub fn compute_score(x: i32) -> i32 {\n    x * 2\n}\n",
        )
        .unwrap();
        std::fs::write(
            ws.join("src/main.rs"),
            "// compute_score in comment should be skipped\nfn main() {\n    let s = compute_score(21);\n    println!(\"{s}\");\n}\n",
        )
        .unwrap();

        let (_tx, mut cancel_rx) = watch::channel(false);

        let def_out = execute_symbols(
            &json!({ "action": "definition", "query": "compute_score" }),
            ws,
            ws,
            None,
            &mut cancel_rx,
        )
        .await;
        assert!(def_out.ok, "{}", def_out.content);
        let def_val: Value = serde_json::from_str(&def_out.content).unwrap();
        assert_eq!(def_val["count"], 1);
        assert_eq!(def_val["definitions"][0]["path"], "src/math.rs");
        assert_eq!(def_val["definitions"][0]["line"], 1);

        let ref_out = execute_symbols(
            &json!({ "action": "references", "query": "compute_score" }),
            ws,
            ws,
            None,
            &mut cancel_rx,
        )
        .await;
        assert!(ref_out.ok, "{}", ref_out.content);
        let ref_val: Value = serde_json::from_str(&ref_out.content).unwrap();
        let refs = ref_val["references"].as_array().unwrap();
        assert_eq!(refs.len(), 2, "{refs:?}");
        assert!(refs
            .iter()
            .any(|r| r["path"] == "src/math.rs" && r["is_definition"] == true));
        assert!(refs
            .iter()
            .any(|r| r["path"] == "src/main.rs" && r["line"] == 3 && r["is_definition"] == false));
    }

    #[test]
    fn parses_cargo_and_tsc_diagnostics_cleanly() {
        let ws = Path::new("/repo");
        let cargo_json = r#"{"reason":"compiler-message","message":{"level":"error","message":"cannot find value `foo`","code":{"code":"E0425"},"spans":[{"file_name":"src/lib.rs","line_start":12,"column_start":9,"is_primary":true}]}}"#;
        let cargo_diags = parse_cargo_json_diagnostics(cargo_json, ws, ws);
        assert_eq!(cargo_diags.len(), 1);
        assert_eq!(cargo_diags[0].code.as_deref(), Some("E0425"));
        assert_eq!(cargo_diags[0].file, "src/lib.rs");
        assert_eq!(cargo_diags[0].line, 12);

        let tsc_out =
            "src/app.tsx(42,10): error TS2322: Type 'number' is not assignable to type 'string'.\n";
        let tsc_diags = parse_tsc_diagnostics(tsc_out, "", ws, ws);
        assert_eq!(tsc_diags.len(), 1);
        assert_eq!(tsc_diags[0].code.as_deref(), Some("TS2322"));
        assert_eq!(tsc_diags[0].line, 42);
        assert_eq!(tsc_diags[0].column, 10);
    }

    #[tokio::test]
    async fn definition_and_references_prioritize_src_over_testing() {
        let tmp = tempdir().unwrap();
        let ws = tmp.path();
        std::fs::create_dir_all(ws.join("testing")).unwrap();
        std::fs::create_dir_all(ws.join("src/pkg")).unwrap();
        std::fs::write(
            ws.join("testing/test_router.py"),
            "class RouterCore:\n    pass\n\ndef check():\n    return RouterCore()\n",
        )
        .unwrap();
        std::fs::write(
            ws.join("src/pkg/router.py"),
            "class RouterCore:\n    def run(self):\n        return 1\n",
        )
        .unwrap();

        let (_tx, mut cancel_rx) = watch::channel(false);
        let def_out = execute_symbols(
            &json!({ "action": "definition", "query": "RouterCore" }),
            ws,
            ws,
            None,
            &mut cancel_rx,
        )
        .await;
        assert!(def_out.ok, "{}", def_out.content);
        let def_val: Value = serde_json::from_str(&def_out.content).unwrap();
        assert_eq!(def_val["definitions"][0]["path"], "src/pkg/router.py");

        let ref_out = execute_symbols(
            &json!({ "action": "references", "query": "RouterCore" }),
            ws,
            ws,
            None,
            &mut cancel_rx,
        )
        .await;
        assert!(ref_out.ok, "{}", ref_out.content);
        let ref_val: Value = serde_json::from_str(&ref_out.content).unwrap();
        assert_eq!(ref_val["references"][0]["path"], "src/pkg/router.py");
    }

    #[test]
    fn compute_edit_symbol_impact_surfaces_cross_file_consumers_siblings_and_tests() {
        let tmp = tempdir().unwrap();
        let ws = tmp.path();
        std::fs::create_dir_all(ws.join("pkg/core")).unwrap();
        std::fs::create_dir_all(ws.join("pkg/solvers/tests")).unwrap();

        let target = ws.join("pkg/core/math_ops.py");
        let before = "def nthroot_mod(a, n, p):\n    return a % p\n";
        let after = "def nthroot_mod(a, n, p):\n    if a % p == 0:\n        return [0]\n    return a % p\n";
        std::fs::write(&target, after).unwrap();
        std::fs::write(
            ws.join("pkg/solvers/solver.py"),
            "from pkg.core.math_ops import nthroot_mod\n\ndef solve_mod(a, n, p):\n    return nthroot_mod(a, n, p)\n",
        )
        .unwrap();
        std::fs::write(
            ws.join("pkg/core/alt_ops.py"),
            "def nthroot_mod(a, n, p):\n    return []\n",
        )
        .unwrap();
        std::fs::write(
            ws.join("pkg/solvers/tests/test_solver.py"),
            "def test_modular():\n    assert nthroot_mod(0, 2, 5) == [0]\n",
        )
        .unwrap();

        let impact = compute_edit_symbol_impact(&target, before, after, ws)
            .expect("expected cross-file impact");
        let arr = impact.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["symbol"], "nthroot_mod");
        let consumers: Vec<&str> = arr[0]["consumers"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(consumers.iter().any(|c| c.starts_with("pkg/solvers/solver.py:")));
        let siblings: Vec<&str> = arr[0]["siblings"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(siblings.iter().any(|s| s.starts_with("pkg/core/alt_ops.py:")));
        let test_refs: Vec<&str> = arr[0]["test_refs"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(test_refs.iter().any(|t| t.starts_with("pkg/solvers/tests/test_solver.py:")));

        // Test files themselves must not emit noisy symbol_impact payloads.
        let test_path = ws.join("pkg/solvers/tests/test_solver.py");
        assert!(compute_edit_symbol_impact(&test_path, "x = 1\n", "x = 2\n", ws).is_none());
    }

    #[test]
    fn collect_source_files_total_order_never_panics_on_mixed_files_and_dirs() {
        let tmp = tempdir().unwrap();
        let ws = tmp.path();
        // Mix of dirs and files with interleaved names (a_dir < b.py < c_dir < d.py < src < testing)
        // previously violated strict weak ordering and panicked in Rust 1.81+ `slice::sort_by`.
        for d in ["a_dir", "c_dir", "m_dir", "src", "testing", "docs", "z_dir"] {
            std::fs::create_dir_all(ws.join(d)).unwrap();
            std::fs::write(ws.join(d).join("mod.py"), "def f():\n    return 1\n").unwrap();
        }
        for f in ["0_init.py", "b_file.py", "d_file.py", "n_file.py", "y_file.py"] {
            std::fs::write(ws.join(f), "def g():\n    return 2\n").unwrap();
        }
        let files = collect_source_files(ws);
        assert!(files.len() >= 12);
    }
}
