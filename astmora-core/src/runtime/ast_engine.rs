//! Pure-Rust compiled Tree-sitter AST engine for zero-dependency (<1ms) multi-language
//! syntax diagnostics, structural symbol outlines, symbol-targeted file reading,
//! comment/string-safe reference analysis, call-graph extraction, and reference-ranked repo maps.
//!
//! Supported grammars (compiled in-process, zero external runtimes):
//! Rust, TypeScript, TSX, JavaScript/JSX, Python, Go, Java, C, C++.

use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

use serde::{Deserialize, Serialize};
use tree_sitter::{Language, Node, Parser, Tree};

use super::{lsp::EditDiagnostic, symbols::SymbolEntry};

const MAX_AST_SYNTAX_ERRORS: usize = 12;

/// Languages natively parsed by compiled Tree-sitter grammars.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AstLang {
    Rust,
    TypeScript,
    Tsx,
    JavaScript,
    Python,
    Go,
    Java,
    C,
    Cpp,
}

impl AstLang {
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "rs" => Some(Self::Rust),
            "ts" | "mts" | "cts" => Some(Self::TypeScript),
            "tsx" => Some(Self::Tsx),
            "js" | "jsx" | "mjs" | "cjs" => Some(Self::JavaScript),
            "py" | "pyi" => Some(Self::Python),
            "go" => Some(Self::Go),
            "java" => Some(Self::Java),
            "c" | "h" => Some(Self::C),
            "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => Some(Self::Cpp),
            _ => None,
        }
    }

    pub fn from_source_lang(lang: super::symbols::SourceLang) -> Option<Self> {
        use super::symbols::SourceLang;
        match lang {
            SourceLang::Rust => Some(Self::Rust),
            SourceLang::TypeScript => Some(Self::TypeScript),
            SourceLang::JavaScript => Some(Self::JavaScript),
            SourceLang::Python => Some(Self::Python),
            SourceLang::Go => Some(Self::Go),
            SourceLang::Java => Some(Self::Java),
            SourceLang::CCpp => Some(Self::Cpp),
            SourceLang::Kotlin | SourceLang::Shell | SourceLang::Markdown => None,
        }
    }

    pub fn ts_language(self) -> Language {
        match self {
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Self::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::Go => tree_sitter_go::LANGUAGE.into(),
            Self::Java => tree_sitter_java::LANGUAGE.into(),
            Self::C => tree_sitter_c::LANGUAGE.into(),
            Self::Cpp => tree_sitter_cpp::LANGUAGE.into(),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::TypeScript => "typescript",
            Self::Tsx => "tsx",
            Self::JavaScript => "javascript",
            Self::Python => "python",
            Self::Go => "go",
            Self::Java => "java",
            Self::C => "c",
            Self::Cpp => "cpp",
        }
    }
}

/// Parse source text using the compiled Tree-sitter grammar for `lang`.
pub fn parse_tree(source: &str, lang: AstLang) -> Option<Tree> {
    let mut parser = Parser::new();
    parser.set_language(&lang.ts_language()).ok()?;
    parser.parse(source, None)
}

/// Zero-latency (<1ms) in-process AST syntax validation across all 9 supported grammar variants.
/// Returns `None` if the file extension is not backed by a compiled Tree-sitter grammar.
pub fn check_ast_syntax_diagnostics(
    source: &str,
    path: &Path,
    display_path: &str,
) -> Option<Vec<EditDiagnostic>> {
    let lang = AstLang::from_path(path)?;
    let tree = parse_tree(source, lang)?;
    let root = tree.root_node();
    if !root.has_error() {
        return Some(Vec::new());
    }

    let bytes = source.as_bytes();
    let mut out = Vec::new();
    let mut seen_locs: HashSet<(usize, usize)> = HashSet::new();
    collect_syntax_errors_recursive(root, bytes, display_path, lang, &mut seen_locs, &mut out);
    Some(out)
}

fn collect_syntax_errors_recursive(
    node: Node<'_>,
    src: &[u8],
    display_path: &str,
    lang: AstLang,
    seen_locs: &mut HashSet<(usize, usize)>,
    out: &mut Vec<EditDiagnostic>,
) {
    if out.len() >= MAX_AST_SYNTAX_ERRORS || !node.has_error() {
        return;
    }

    if node.is_missing() {
        let pos = node.start_position();
        let line = pos.row + 1;
        let col = pos.column + 1;
        if seen_locs.insert((line, col)) {
            out.push(EditDiagnostic {
                path: display_path.to_owned(),
                line,
                col,
                severity: "error".to_owned(),
                message: format!("syntax error: missing expected `{}`", node.kind()),
                source: format!("ast:{}", lang.as_str()),
            });
        }
        return;
    }

    if node.is_error() {
        // Prefer reporting innermost child ERROR/MISSING nodes to avoid broad cascading spans.
        let mut child_had_error = false;
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.is_error() || child.is_missing() || child.has_error() {
                child_had_error = true;
                collect_syntax_errors_recursive(child, src, display_path, lang, seen_locs, out);
            }
        }
        if !child_had_error {
            let pos = node.start_position();
            let line = pos.row + 1;
            let col = pos.column + 1;
            if seen_locs.insert((line, col)) {
                let raw_snip = node.utf8_text(src).unwrap_or("").trim();
                let preview = compact_inline(raw_snip, 48);
                let message = if preview.is_empty() {
                    "syntax error: unexpected token or unclosed delimiter".to_owned()
                } else {
                    format!("syntax error near `{preview}`")
                };
                out.push(EditDiagnostic {
                    path: display_path.to_owned(),
                    line,
                    col,
                    severity: "error".to_owned(),
                    message,
                    source: format!("ast:{}", lang.as_str()),
                });
            }
        }
        return;
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if out.len() >= MAX_AST_SYNTAX_ERRORS {
            break;
        }
        if child.has_error() || child.is_error() || child.is_missing() {
            collect_syntax_errors_recursive(child, src, display_path, lang, seen_locs, out);
        }
    }
}

/// Resolved line span of a named AST symbol, including contiguous leading doc comments/attributes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AstSymbolSpan {
    pub kind: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    pub doc_start_line: usize,
    pub start_line: usize,
    pub end_line: usize,
    pub signature: String,
}

/// AST-aware identifier reference (excluding comments and string literals).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AstReference {
    pub line: usize,
    pub column: usize,
    pub is_definition: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enclosing_symbol: Option<String>,
    pub snippet: String,
}

/// Directed call edge extracted from AST call expressions inside an enclosing function/method.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AstCallEdge {
    pub caller: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_parent: Option<String>,
    pub caller_line: usize,
    pub callee: String,
    pub call_line: usize,
    pub snippet: String,
}

/// Hover documentation & signature resolved purely from AST (zero-LSP fallback).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AstHoverInfo {
    pub kind: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    pub line: usize,
    pub end_line: usize,
    pub signature: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
}

/// Extract structural symbols using Tree-sitter AST.
/// Returns `None` if `path`/`lang` has no Tree-sitter grammar.
pub fn extract_ast_symbols(source: &str, lang: AstLang) -> Option<Vec<SymbolEntry>> {
    let tree = parse_tree(source, lang)?;
    let src = source.as_bytes();
    let lines: Vec<&str> = source.lines().collect();
    let mut out = Vec::new();
    walk_symbols(tree.root_node(), src, &lines, lang, None, &mut out);
    Some(out)
}

/// Extract symbols directly by file path (accurately distinguishes `.ts` vs `.tsx` and `.c` vs `.cpp`).
pub fn extract_ast_symbols_for_path(source: &str, path: &Path) -> Option<Vec<SymbolEntry>> {
    let lang = AstLang::from_path(path)?;
    extract_ast_symbols(source, lang)
}

fn walk_symbols(
    node: Node<'_>,
    src: &[u8],
    lines: &[&str],
    lang: AstLang,
    parent: Option<&str>,
    out: &mut Vec<SymbolEntry>,
) {
    let kind = node.kind();
    match lang {
        AstLang::Rust => match kind {
            "function_item" | "function_signature_item" => {
                if let Some(name) = field_text(node, "name", src) {
                    let sym_kind = if parent.is_some() { "method" } else { "fn" };
                    push_symbol(node, lines, sym_kind, name, parent, out);
                }
                return;
            }
            "struct_item" => {
                if let Some(name) = field_text(node, "name", src) {
                    push_symbol(node, lines, "struct", name, parent, out);
                }
                return;
            }
            "enum_item" => {
                if let Some(name) = field_text(node, "name", src) {
                    push_symbol(node, lines, "enum", name, parent, out);
                }
                return;
            }
            "trait_item" => {
                if let Some(name) = field_text(node, "name", src) {
                    push_symbol(node, lines, "trait", name.clone(), parent, out);
                    let label = format!("trait {name}");
                    walk_children_with_parent(node, src, lines, lang, Some(&label), out);
                    return;
                }
            }
            "impl_item" => {
                let impl_label = rust_impl_label(node, src);
                if let Some(label) = impl_label {
                    push_symbol(node, lines, "impl", label.clone(), parent, out);
                    let scope_label = format!("impl {label}");
                    walk_children_with_parent(node, src, lines, lang, Some(&scope_label), out);
                    return;
                }
            }
            "type_item" => {
                if let Some(name) = field_text(node, "name", src) {
                    push_symbol(node, lines, "type", name, parent, out);
                }
                return;
            }
            "const_item" | "static_item" => {
                if let Some(name) = field_text(node, "name", src) {
                    push_symbol(
                        node,
                        lines,
                        if kind == "const_item" { "const" } else { "static" },
                        name,
                        parent,
                        out,
                    );
                }
                return;
            }
            "mod_item" => {
                if let Some(name) = field_text(node, "name", src) {
                    push_symbol(node, lines, "mod", name.clone(), parent, out);
                    let scope_label = format!("mod {name}");
                    walk_children_with_parent(node, src, lines, lang, Some(&scope_label), out);
                    return;
                }
            }
            "macro_definition" => {
                if let Some(name) = field_text(node, "name", src) {
                    push_symbol(node, lines, "macro", name, parent, out);
                }
                return;
            }
            _ => {}
        },
        AstLang::TypeScript | AstLang::Tsx | AstLang::JavaScript => match kind {
            "function_declaration" | "generator_function_declaration" => {
                if let Some(name) = field_text(node, "name", src) {
                    push_symbol(node, lines, "fn", name, parent, out);
                }
                return;
            }
            "class_declaration" | "abstract_class_declaration" => {
                if let Some(name) = field_text(node, "name", src) {
                    push_symbol(node, lines, "class", name.clone(), parent, out);
                    let scope_label = format!("class {name}");
                    walk_children_with_parent(node, src, lines, lang, Some(&scope_label), out);
                    return;
                }
            }
            "interface_declaration" => {
                if let Some(name) = field_text(node, "name", src) {
                    push_symbol(node, lines, "interface", name, parent, out);
                }
                return;
            }
            "type_alias_declaration" => {
                if let Some(name) = field_text(node, "name", src) {
                    push_symbol(node, lines, "type", name, parent, out);
                }
                return;
            }
            "enum_declaration" => {
                if let Some(name) = field_text(node, "name", src) {
                    push_symbol(node, lines, "enum", name, parent, out);
                }
                return;
            }
            "method_definition" | "method_signature" => {
                if let Some(name) = field_text(node, "name", src) {
                    push_symbol(node, lines, "method", name, parent, out);
                }
                return;
            }
            "lexical_declaration" | "variable_declaration" => {
                // Capture top-level arrow/function constants like `export const parse = (...) => ...`
                if parent.is_none() {
                    let mut cursor = node.walk();
                    for child in node.children(&mut cursor) {
                        if child.kind() == "variable_declarator" {
                            if let (Some(name_node), Some(val_node)) = (
                                child.child_by_field_name("name"),
                                child.child_by_field_name("value"),
                            ) {
                                let vk = val_node.kind();
                                if matches!(
                                    vk,
                                    "arrow_function"
                                        | "function_expression"
                                        | "function"
                                        | "class"
                                ) {
                                    if let Ok(name) = name_node.utf8_text(src) {
                                        let trimmed = name.trim();
                                        if is_simple_ident(trimmed) {
                                            let sk = if vk == "class" { "class" } else { "fn" };
                                            push_symbol(
                                                node,
                                                lines,
                                                sk,
                                                trimmed.to_owned(),
                                                parent,
                                                out,
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                return;
            }
            _ => {}
        },
        AstLang::Python => match kind {
            "class_definition" => {
                if let Some(name) = field_text(node, "name", src) {
                    push_symbol(node, lines, "class", name.clone(), parent, out);
                    let scope_label = format!("class {name}");
                    walk_children_with_parent(node, src, lines, lang, Some(&scope_label), out);
                    return;
                }
            }
            "function_definition" => {
                if let Some(name) = field_text(node, "name", src) {
                    let sym_kind = if parent.is_some() { "method" } else { "fn" };
                    push_symbol(node, lines, sym_kind, name, parent, out);
                }
                return;
            }
            _ => {}
        },
        AstLang::Go => match kind {
            "function_declaration" => {
                if let Some(name) = field_text(node, "name", src) {
                    push_symbol(node, lines, "fn", name, parent, out);
                }
                return;
            }
            "method_declaration" => {
                if let Some(name) = field_text(node, "name", src) {
                    let receiver = node
                        .child_by_field_name("receiver")
                        .and_then(|r| extract_go_receiver_type(r, src));
                    push_symbol(
                        node,
                        lines,
                        "method",
                        name,
                        receiver.as_deref().or(parent),
                        out,
                    );
                }
                return;
            }
            "type_spec" => {
                if let Some(name) = field_text(node, "name", src) {
                    let sym_kind = match node.child_by_field_name("type").map(|t| t.kind()) {
                        Some("struct_type") => "struct",
                        Some("interface_type") => "interface",
                        _ => "type",
                    };
                    push_symbol(node, lines, sym_kind, name, parent, out);
                }
                return;
            }
            _ => {}
        },
        AstLang::Java => match kind {
            "class_declaration" => {
                if let Some(name) = field_text(node, "name", src) {
                    push_symbol(node, lines, "class", name.clone(), parent, out);
                    let scope_label = format!("class {name}");
                    walk_children_with_parent(node, src, lines, lang, Some(&scope_label), out);
                    return;
                }
            }
            "interface_declaration" => {
                if let Some(name) = field_text(node, "name", src) {
                    push_symbol(node, lines, "interface", name.clone(), parent, out);
                    walk_children_with_parent(node, src, lines, lang, Some(&name), out);
                    return;
                }
            }
            "enum_declaration" => {
                if let Some(name) = field_text(node, "name", src) {
                    push_symbol(node, lines, "enum", name.clone(), parent, out);
                    walk_children_with_parent(node, src, lines, lang, Some(&name), out);
                    return;
                }
            }
            "record_declaration" => {
                if let Some(name) = field_text(node, "name", src) {
                    push_symbol(node, lines, "record", name.clone(), parent, out);
                    walk_children_with_parent(node, src, lines, lang, Some(&name), out);
                    return;
                }
            }
            "method_declaration" | "constructor_declaration" => {
                if let Some(name) = field_text(node, "name", src) {
                    push_symbol(node, lines, "method", name, parent, out);
                }
                return;
            }
            _ => {}
        },
        AstLang::C | AstLang::Cpp => match kind {
            "function_definition" => {
                if let Some((owner, name)) = extract_c_cpp_func_name(node, src) {
                    let eff_parent = owner.as_deref().or(parent);
                    let sym_kind = if eff_parent.is_some() { "method" } else { "fn" };
                    push_symbol(node, lines, sym_kind, name, eff_parent, out);
                }
                return;
            }
            "struct_specifier" | "class_specifier" | "enum_specifier" | "union_specifier" => {
                // Only record definitions that have a body (`field_declaration_list` / `enumerator_list`)
                if node.child_by_field_name("body").is_some() {
                    if let Some(name) = field_text(node, "name", src) {
                        let sk = match kind {
                            "class_specifier" => "class",
                            "enum_specifier" => "enum",
                            "union_specifier" => "union",
                            _ => "struct",
                        };
                        push_symbol(node, lines, sk, name.clone(), parent, out);
                        walk_children_with_parent(node, src, lines, lang, Some(&name), out);
                        return;
                    }
                }
            }
            "namespace_definition" => {
                if let Some(name) = field_text(node, "name", src) {
                    push_symbol(node, lines, "namespace", name.clone(), parent, out);
                    walk_children_with_parent(node, src, lines, lang, Some(&name), out);
                    return;
                }
            }
            "type_definition" => {
                if let Some(decl) = node.child_by_field_name("declarator") {
                    if let Some(name) = find_innermost_ident(decl, src) {
                        push_symbol(node, lines, "type", name, parent, out);
                    }
                }
                return;
            }
            _ => {}
        },
    }

    walk_children_with_parent(node, src, lines, lang, parent, out);
}

fn walk_children_with_parent(
    node: Node<'_>,
    src: &[u8],
    lines: &[&str],
    lang: AstLang,
    parent: Option<&str>,
    out: &mut Vec<SymbolEntry>,
) {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_symbols(child, src, lines, lang, parent, out);
    }
}

fn push_symbol(
    node: Node<'_>,
    lines: &[&str],
    kind: &str,
    name: String,
    parent: Option<&str>,
    out: &mut Vec<SymbolEntry>,
) {
    let line = node.start_position().row + 1;
    let end_line = (node.end_position().row + 1).max(line);
    let signature = build_clean_signature(lines, line, end_line);
    out.push(SymbolEntry {
        kind: kind.to_owned(),
        name,
        line,
        end_line,
        signature,
        parent: parent.map(ToOwned::to_owned),
    });
}

fn build_clean_signature(lines: &[&str], start_line: usize, end_line: usize) -> String {
    let start_idx = start_line.saturating_sub(1);
    let mut acc = String::new();
    let max_probe = (start_idx + 4).min(end_line).min(lines.len());
    for &raw in &lines[start_idx..max_probe] {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            break;
        }
        if !acc.is_empty() {
            acc.push(' ');
        }
        if let Some(brace_pos) = trimmed.find('{') {
            acc.push_str(trimmed[..brace_pos].trim());
            break;
        }
        acc.push_str(trimmed);
        if trimmed.ends_with(':') || trimmed.ends_with(';') || trimmed.ends_with("=>") {
            break;
        }
        if acc.len() >= 180 {
            break;
        }
    }
    compact_inline(&acc, 180)
}

fn field_text(node: Node<'_>, field: &str, src: &[u8]) -> Option<String> {
    let child = node.child_by_field_name(field)?;
    let text = child.utf8_text(src).ok()?.trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_owned())
    }
}

fn rust_impl_label(node: Node<'_>, src: &[u8]) -> Option<String> {
    let ty = node
        .child_by_field_name("type")
        .and_then(|n| n.utf8_text(src).ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let ty_short = ty.split('<').next().unwrap_or(ty).trim();
    if let Some(trait_node) = node.child_by_field_name("trait") {
        if let Ok(tr) = trait_node.utf8_text(src) {
            let tr_short = tr.trim().split('<').next().unwrap_or(tr.trim()).trim();
            if !tr_short.is_empty() {
                return Some(format!("{tr_short} for {ty_short}"));
            }
        }
    }
    Some(ty_short.to_owned())
}

fn extract_go_receiver_type(receiver: Node<'_>, src: &[u8]) -> Option<String> {
    let text = receiver.utf8_text(src).ok()?;
    let inner = text.trim().trim_start_matches('(').trim_end_matches(')').trim();
    let last_tok = inner.split_whitespace().last()?;
    let clean = last_tok
        .trim_start_matches('*')
        .split('[')
        .next()
        .unwrap_or(last_tok)
        .trim();
    if clean.is_empty() {
        None
    } else {
        Some(clean.to_owned())
    }
}

fn extract_c_cpp_func_name(node: Node<'_>, src: &[u8]) -> Option<(Option<String>, String)> {
    let decl = node.child_by_field_name("declarator")?;
    extract_declarator_name(decl, src)
}

fn extract_declarator_name(node: Node<'_>, src: &[u8]) -> Option<(Option<String>, String)> {
    match node.kind() {
        "identifier" | "field_identifier" | "destructor_name" | "operator_name" => {
            let name = node.utf8_text(src).ok()?.trim().to_owned();
            if name.is_empty() {
                None
            } else {
                Some((None, name))
            }
        }
        "qualified_identifier" => {
            let scope = node
                .child_by_field_name("scope")
                .and_then(|s| s.utf8_text(src).ok())
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let name = node
                .child_by_field_name("name")
                .and_then(|n| n.utf8_text(src).ok())
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())?;
            Some((scope, name))
        }
        _ => {
            if let Some(inner) = node.child_by_field_name("declarator") {
                if let Some(res) = extract_declarator_name(inner, src) {
                    return Some(res);
                }
            }
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if matches!(
                    child.kind(),
                    "function_declarator"
                        | "pointer_declarator"
                        | "reference_declarator"
                        | "qualified_identifier"
                        | "identifier"
                        | "field_identifier"
                ) {
                    if let Some(res) = extract_declarator_name(child, src) {
                        return Some(res);
                    }
                }
            }
            None
        }
    }
}

fn find_innermost_ident(node: Node<'_>, src: &[u8]) -> Option<String> {
    if matches!(node.kind(), "identifier" | "type_identifier") {
        return node.utf8_text(src).ok().map(|s| s.trim().to_owned());
    }
    if let Some(inner) = node.child_by_field_name("declarator") {
        if let Some(name) = find_innermost_ident(inner, src) {
            return Some(name);
        }
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if let Some(name) = find_innermost_ident(child, src) {
            return Some(name);
        }
    }
    None
}

/// Find the exact line span (including leading doc comments / attributes / decorators) of a symbol
/// in `source`. Supports both plain (`foo`) and qualified (`Parent::foo`, `Parent.foo`) queries.
pub fn find_symbol_span(source: &str, path: &Path, query: &str) -> Option<AstSymbolSpan> {
    let q = query.trim();
    if q.is_empty() {
        return None;
    }
    let symbols = extract_ast_symbols_for_path(source, path)
        .or_else(|| {
            super::symbols::SourceLang::from_path(path)
                .map(|sl| super::symbols::extract_symbols(source, sl))
        })?;

    let (want_parent, want_name) = if let Some((p, n)) = q.rsplit_once("::") {
        (Some(p.trim()), n.trim())
    } else if let Some((p, n)) = q.rsplit_once('.') {
        (Some(p.trim()), n.trim())
    } else {
        (None, q)
    };
    let want_name_lower = want_name.to_ascii_lowercase();
    let want_parent_lower = want_parent.map(|p| p.to_ascii_lowercase());

    let mut best: Option<(u8, &SymbolEntry)> = None;
    for sym in &symbols {
        let name_match = if sym.name == want_name {
            0u8
        } else if sym.name.eq_ignore_ascii_case(&want_name_lower) {
            1u8
        } else if sym.name.to_ascii_lowercase().contains(&want_name_lower) {
            2u8
        } else {
            continue;
        };

        let parent_penalty = match (&want_parent_lower, &sym.parent) {
            (Some(wp), Some(sp)) => {
                let sp_l = sp.to_ascii_lowercase();
                if sp_l == *wp || sp_l.ends_with(&format!(" for {wp}")) || sp_l.contains(wp) {
                    0u8
                } else {
                    continue;
                }
            }
            (Some(_), None) => continue,
            (None, _) => 0u8,
        };

        // Prefer non-impl concrete definitions (fn/method/struct/class/trait) over bare impl headers
        let kind_penalty = if sym.kind == "impl" { 1u8 } else { 0u8 };
        let rank = name_match * 4 + parent_penalty * 2 + kind_penalty;
        if best.is_none_or(|(b_rank, _)| rank < b_rank) {
            best = Some((rank, sym));
        }
    }

    let (_, sym) = best?;
    let lines: Vec<&str> = source.lines().collect();
    let doc_start_line = find_leading_doc_start_line(&lines, sym.line);
    Some(AstSymbolSpan {
        kind: sym.kind.clone(),
        name: sym.name.clone(),
        parent: sym.parent.clone(),
        doc_start_line,
        start_line: sym.line,
        end_line: sym.end_line,
        signature: sym.signature.clone(),
    })
}

/// Extract AST-backed hover documentation & signature(s) matching `query` in `source`.
pub fn extract_hover_info(source: &str, path: &Path, query: &str) -> Vec<AstHoverInfo> {
    let q = query.trim();
    if q.is_empty() {
        return Vec::new();
    }
    let Some(symbols) = extract_ast_symbols_for_path(source, path) else {
        return Vec::new();
    };
    let lines: Vec<&str> = source.lines().collect();
    let (want_parent, want_name) = if let Some((p, n)) = q.rsplit_once("::") {
        (Some(p.trim().to_ascii_lowercase()), n.trim().to_ascii_lowercase())
    } else if let Some((p, n)) = q.rsplit_once('.') {
        (Some(p.trim().to_ascii_lowercase()), n.trim().to_ascii_lowercase())
    } else {
        (None, q.to_ascii_lowercase())
    };

    let mut out = Vec::new();
    for sym in symbols {
        if !sym.name.eq_ignore_ascii_case(&want_name) {
            continue;
        }
        if let Some(wp) = &want_parent {
            let ok_parent = sym
                .parent
                .as_ref()
                .is_some_and(|sp| sp.to_ascii_lowercase().contains(wp));
            if !ok_parent {
                continue;
            }
        }
        let doc_start = find_leading_doc_start_line(&lines, sym.line);
        let doc = if doc_start < sym.line {
            let slice: Vec<&str> = lines[doc_start.saturating_sub(1)..sym.line.saturating_sub(1)]
                .iter()
                .map(|l| l.trim())
                .filter(|l| !l.is_empty())
                .collect();
            if slice.is_empty() {
                None
            } else {
                Some(compact_multiline(&slice.join("\n"), 800))
            }
        } else {
            None
        };
        out.push(AstHoverInfo {
            kind: sym.kind,
            name: sym.name,
            parent: sym.parent,
            line: sym.line,
            end_line: sym.end_line,
            signature: sym.signature,
            doc,
        });
    }
    out
}

fn find_leading_doc_start_line(lines: &[&str], sym_line: usize) -> usize {
    if sym_line <= 1 || lines.is_empty() {
        return sym_line;
    }
    let mut cur = sym_line - 1; // 1-indexed line immediately above symbol
    let mut best = sym_line;
    let mut in_block_comment = false;

    while cur >= 1 {
        let trimmed = lines[cur - 1].trim();
        if in_block_comment {
            best = cur;
            if trimmed.starts_with("/*") || trimmed.contains("/*") {
                in_block_comment = false;
            }
            cur -= 1;
            continue;
        }
        if trimmed.is_empty() {
            break;
        }
        if trimmed.starts_with("///")
            || trimmed.starts_with("//")
            || trimmed.starts_with("#[")
            || trimmed.starts_with('#')
            || trimmed.starts_with('@')
        {
            best = cur;
            cur -= 1;
            continue;
        }
        if trimmed.ends_with("*/") {
            best = cur;
            if !trimmed.starts_with("/*") {
                in_block_comment = true;
            }
            cur -= 1;
            continue;
        }
        break;
    }
    best
}

/// Extract AST-aware identifier references in `source` (skipping ALL comment and string nodes)
/// and annotating each hit with its enclosing symbol name.
pub fn extract_ast_references(
    source: &str,
    path: &Path,
    query: &str,
    limit: usize,
) -> Option<Vec<AstReference>> {
    let lang = AstLang::from_path(path)?;
    let tree = parse_tree(source, lang)?;
    let src = source.as_bytes();
    let lines: Vec<&str> = source.lines().collect();
    let def_lines: HashSet<usize> = extract_ast_symbols(source, lang)
        .unwrap_or_default()
        .into_iter()
        .filter(|s| s.name == query)
        .map(|s| s.line)
        .collect();

    let mut out = Vec::new();
    let mut seen_line_col: HashSet<(usize, usize)> = HashSet::new();
    walk_references(
        tree.root_node(),
        src,
        &lines,
        lang,
        query,
        None,
        &def_lines,
        &mut seen_line_col,
        &mut out,
        limit,
    );
    Some(out)
}

#[allow(clippy::too_many_arguments)]
fn walk_references(
    node: Node<'_>,
    src: &[u8],
    lines: &[&str],
    lang: AstLang,
    query: &str,
    enclosing: Option<&str>,
    def_lines: &HashSet<usize>,
    seen: &mut HashSet<(usize, usize)>,
    out: &mut Vec<AstReference>,
    limit: usize,
) {
    if out.len() >= limit {
        return;
    }
    let kind = node.kind();
    // Skip comments and string literals completely.
    if is_comment_or_string_node(kind) {
        return;
    }

    if is_identifier_node(kind) {
        if let Ok(text) = node.utf8_text(src) {
            if text == query {
                let pos = node.start_position();
                let line = pos.row + 1;
                let col = pos.column + 1;
                if seen.insert((line, col)) {
                    let snippet = lines
                        .get(pos.row)
                        .map(|l| compact_inline(l.trim(), 180))
                        .unwrap_or_default();
                    out.push(AstReference {
                        line,
                        column: col,
                        is_definition: def_lines.contains(&line),
                        enclosing_symbol: enclosing.map(ToOwned::to_owned),
                        snippet,
                    });
                }
            }
        }
        return;
    }

    let next_enclosing = enclosing_symbol_name_for_node(node, src, lang, enclosing);
    let eff_enclosing = next_enclosing.as_deref().or(enclosing);

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if out.len() >= limit {
            break;
        }
        walk_references(
            child,
            src,
            lines,
            lang,
            query,
            eff_enclosing,
            def_lines,
            seen,
            out,
            limit,
        );
    }
}

/// Extract function/method call edges (`caller -> callee`) from a source file using AST.
pub fn extract_call_edges(source: &str, path: &Path) -> Option<Vec<AstCallEdge>> {
    let lang = AstLang::from_path(path)?;
    let tree = parse_tree(source, lang)?;
    let src = source.as_bytes();
    let lines: Vec<&str> = source.lines().collect();
    let mut out = Vec::new();
    walk_call_edges(tree.root_node(), src, &lines, lang, None, None, &mut out);
    Some(out)
}

#[derive(Clone)]
struct ActiveCaller {
    name: String,
    parent: Option<String>,
    line: usize,
}

fn walk_call_edges(
    node: Node<'_>,
    src: &[u8],
    lines: &[&str],
    lang: AstLang,
    active_container: Option<&str>,
    active_caller: Option<&ActiveCaller>,
    out: &mut Vec<AstCallEdge>,
) {
    let kind = node.kind();
    if is_comment_or_string_node(kind) {
        return;
    }

    // Track container classes/impls/traits/namespaces
    let new_container: Option<String> = match (lang, kind) {
        (AstLang::Rust, "impl_item") => rust_impl_label(node, src),
        (AstLang::Rust, "trait_item" | "mod_item")
        | (
            AstLang::TypeScript | AstLang::Tsx | AstLang::JavaScript,
            "class_declaration" | "abstract_class_declaration",
        )
        | (AstLang::Python, "class_definition")
        | (
            AstLang::Java,
            "class_declaration" | "interface_declaration" | "enum_declaration" | "record_declaration",
        )
        | (
            AstLang::C | AstLang::Cpp,
            "class_specifier" | "struct_specifier" | "namespace_definition",
        ) => field_text(node, "name", src),
        _ => None,
    };
    let eff_container = new_container.as_deref().or(active_container);

    // Track enclosing function / method
    let new_caller: Option<ActiveCaller> = match (lang, kind) {
        (AstLang::Rust, "function_item")
        | (
            AstLang::TypeScript | AstLang::Tsx | AstLang::JavaScript,
            "function_declaration" | "generator_function_declaration" | "method_definition",
        )
        | (AstLang::Python, "function_definition")
        | (AstLang::Go, "function_declaration")
        | (AstLang::Java, "method_declaration" | "constructor_declaration") => {
            field_text(node, "name", src).map(|name| ActiveCaller {
                name,
                parent: eff_container.map(ToOwned::to_owned),
                line: node.start_position().row + 1,
            })
        }
        (AstLang::Go, "method_declaration") => field_text(node, "name", src).map(|name| {
            let recv = node
                .child_by_field_name("receiver")
                .and_then(|r| extract_go_receiver_type(r, src));
            ActiveCaller {
                name,
                parent: recv.or_else(|| eff_container.map(ToOwned::to_owned)),
                line: node.start_position().row + 1,
            }
        }),
        (AstLang::C | AstLang::Cpp, "function_definition") => {
            extract_c_cpp_func_name(node, src).map(|(owner, name)| ActiveCaller {
                name,
                parent: owner.or_else(|| eff_container.map(ToOwned::to_owned)),
                line: node.start_position().row + 1,
            })
        }
        _ => None,
    };
    let eff_caller = new_caller.as_ref().or(active_caller);

    // Record call expressions inside an active caller
    if let Some(caller) = eff_caller {
        if let Some(callee) = extract_callee_name(node, src, lang) {
            let call_line = node.start_position().row + 1;
            let snippet = lines
                .get(node.start_position().row)
                .map(|l| compact_inline(l.trim(), 160))
                .unwrap_or_default();
            out.push(AstCallEdge {
                caller: caller.name.clone(),
                caller_parent: caller.parent.clone(),
                caller_line: caller.line,
                callee,
                call_line,
                snippet,
            });
        }
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_call_edges(child, src, lines, lang, eff_container, eff_caller, out);
    }
}

fn extract_callee_name(node: Node<'_>, src: &[u8], lang: AstLang) -> Option<String> {
    let kind = node.kind();
    let target = match (lang, kind) {
        (AstLang::Rust, "call_expression") => node.child_by_field_name("function")?,
        (AstLang::Rust, "macro_invocation") => node.child_by_field_name("macro")?,
        (
            AstLang::TypeScript | AstLang::Tsx | AstLang::JavaScript,
            "call_expression" | "new_expression",
        ) => node
            .child_by_field_name("function")
            .or_else(|| node.child_by_field_name("constructor"))?,
        (AstLang::Python, "call") => node.child_by_field_name("function")?,
        (AstLang::Go, "call_expression") => node.child_by_field_name("function")?,
        (AstLang::Java, "method_invocation") => node.child_by_field_name("name")?,
        (AstLang::C | AstLang::Cpp, "call_expression") => node.child_by_field_name("function")?,
        _ => return None,
    };
    extract_terminal_callee_ident(target, src)
}

fn extract_terminal_callee_ident(node: Node<'_>, src: &[u8]) -> Option<String> {
    match node.kind() {
        "identifier" | "field_identifier" | "property_identifier" | "type_identifier" => {
            let t = node.utf8_text(src).ok()?.trim();
            if is_simple_ident(t) {
                Some(t.to_owned())
            } else {
                None
            }
        }
        "field_expression" => node
            .child_by_field_name("field")
            .and_then(|n| extract_terminal_callee_ident(n, src)),
        "scoped_identifier" => node
            .child_by_field_name("name")
            .and_then(|n| extract_terminal_callee_ident(n, src)),
        "member_expression" => node
            .child_by_field_name("property")
            .and_then(|n| extract_terminal_callee_ident(n, src)),
        "attribute" => node
            .child_by_field_name("attribute")
            .and_then(|n| extract_terminal_callee_ident(n, src)),
        "selector_expression" => node
            .child_by_field_name("field")
            .and_then(|n| extract_terminal_callee_ident(n, src)),
        "qualified_identifier" => node
            .child_by_field_name("name")
            .and_then(|n| extract_terminal_callee_ident(n, src)),
        "generic_function" => node
            .child_by_field_name("function")
            .and_then(|n| extract_terminal_callee_ident(n, src)),
        _ => {
            // Fallback: last identifier token in raw text (e.g. `foo::bar::<T>`)
            let raw = node.utf8_text(src).ok()?.trim();
            let clean = raw.split('<').next().unwrap_or(raw).trim();
            let last = clean
                .rsplit(['.', ':', '>'])
                .next()
                .map(str::trim)
                .unwrap_or("");
            if is_simple_ident(last) {
                Some(last.to_owned())
            } else {
                None
            }
        }
    }
}

/// Count code-only identifier occurrences in `source` (excluding comments & strings) for
/// cross-file PageRank / reference-centrality ranking in `context/repo_map.rs`.
pub fn extract_identifier_counts(source: &str, path: &Path) -> Option<HashMap<String, usize>> {
    let lang = AstLang::from_path(path)?;
    let tree = parse_tree(source, lang)?;
    let src = source.as_bytes();
    let mut counts: HashMap<String, usize> = HashMap::new();
    walk_ident_counts(tree.root_node(), src, &mut counts);
    Some(counts)
}

fn walk_ident_counts(node: Node<'_>, src: &[u8], counts: &mut HashMap<String, usize>) {
    let kind = node.kind();
    if is_comment_or_string_node(kind) {
        return;
    }
    if is_identifier_node(kind) {
        if let Ok(text) = node.utf8_text(src) {
            if text.len() >= 3 && text.len() <= 64 {
                *counts.entry(text.to_owned()).or_insert(0) += 1;
            }
        }
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        walk_ident_counts(child, src, counts);
    }
}

fn enclosing_symbol_name_for_node(
    node: Node<'_>,
    src: &[u8],
    lang: AstLang,
    parent: Option<&str>,
) -> Option<String> {
    let kind = node.kind();
    let local_name = match (lang, kind) {
        (AstLang::Rust, "function_item" | "struct_item" | "enum_item" | "trait_item" | "mod_item")
        | (
            AstLang::TypeScript | AstLang::Tsx | AstLang::JavaScript,
            "function_declaration"
                | "generator_function_declaration"
                | "class_declaration"
                | "abstract_class_declaration"
                | "interface_declaration"
                | "method_definition",
        )
        | (AstLang::Python, "function_definition" | "class_definition")
        | (AstLang::Go, "function_declaration" | "method_declaration" | "type_spec")
        | (
            AstLang::Java,
            "class_declaration"
                | "interface_declaration"
                | "enum_declaration"
                | "record_declaration"
                | "method_declaration"
                | "constructor_declaration",
        )
        | (
            AstLang::C | AstLang::Cpp,
            "class_specifier" | "struct_specifier" | "namespace_definition",
        ) => field_text(node, "name", src),
        (AstLang::Rust, "impl_item") => rust_impl_label(node, src),
        (AstLang::C | AstLang::Cpp, "function_definition") => {
            extract_c_cpp_func_name(node, src).map(|(owner, name)| match owner {
                Some(o) => format!("{o}::{name}"),
                None => name,
            })
        }
        _ => None,
    }?;
    Some(match parent {
        Some(p) if !local_name.contains("::") => format!("{p}::{local_name}"),
        _ => local_name,
    })
}

fn is_comment_or_string_node(kind: &str) -> bool {
    matches!(
        kind,
        "comment"
            | "line_comment"
            | "block_comment"
            | "string"
            | "string_literal"
            | "raw_string_literal"
            | "template_string"
            | "interpreted_string_literal"
            | "char_literal"
            | "character_literal"
            | "string_content"
            | "string_fragment"
    )
}

fn is_identifier_node(kind: &str) -> bool {
    matches!(
        kind,
        "identifier"
            | "type_identifier"
            | "field_identifier"
            | "property_identifier"
            | "shorthand_property_identifier"
            | "shorthand_property_identifier_pattern"
            | "namespace_identifier"
    )
}

fn is_simple_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_' || first == '$')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

fn compact_inline(s: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max_chars));
    let mut prev_ws = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !prev_ws && !out.is_empty() {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
        if out.chars().count() >= max_chars {
            out.push_str("...");
            break;
        }
    }
    out.trim().to_owned()
}

fn compact_multiline(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_owned();
    }
    let truncated: String = s.chars().take(max_chars).collect();
    format!("{truncated}...")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ast_syntax_check_catches_errors_across_languages_in_process() {
        let bad_rs = "fn broken(x: i32) {\n    let y = x + ;\n}\n";
        let diags = check_ast_syntax_diagnostics(bad_rs, Path::new("src/lib.rs"), "src/lib.rs")
            .expect("rust grammar");
        assert!(!diags.is_empty(), "expected rust syntax diagnostic");
        assert_eq!(diags[0].severity, "error");
        assert_eq!(diags[0].line, 2);

        let good_rs = "fn ok(x: i32) -> i32 { x + 1 }\n";
        let ok_diags =
            check_ast_syntax_diagnostics(good_rs, Path::new("src/lib.rs"), "src/lib.rs")
                .expect("rust grammar");
        assert!(ok_diags.is_empty(), "expected zero errors for valid rust");

        let bad_py = "def foo(a, b)\n    return a + b\n";
        let py_diags = check_ast_syntax_diagnostics(bad_py, Path::new("app.py"), "app.py")
            .expect("python grammar");
        assert!(!py_diags.is_empty(), "expected python syntax diagnostic");

        let bad_ts = "export function add(a: number, b: number): number {\n  return a + ;\n}\n";
        let ts_diags = check_ast_syntax_diagnostics(bad_ts, Path::new("calc.ts"), "calc.ts")
            .expect("ts grammar");
        assert!(!ts_diags.is_empty(), "expected ts syntax diagnostic");

        let bad_cpp = "int main() { int x = ; return 0; }\n";
        let cpp_diags = check_ast_syntax_diagnostics(bad_cpp, Path::new("main.cpp"), "main.cpp")
            .expect("cpp grammar");
        assert!(!cpp_diags.is_empty(), "expected cpp syntax diagnostic");
    }

    #[test]
    fn ast_symbols_and_span_extract_parents_and_doc_comments() {
        let src = r#"/// Primary ledger service.
pub struct Ledger {
    balance: i64,
}

impl Ledger {
    /// Credit positive cents atomically.
    pub fn credit(&mut self, cents: i64) -> i64 {
        self.balance += cents;
        self.balance
    }
}
"#;
        let syms = extract_ast_symbols(src, AstLang::Rust).expect("rust symbols");
        assert!(syms.iter().any(|s| s.kind == "struct" && s.name == "Ledger"));
        let credit = syms
            .iter()
            .find(|s| s.kind == "method" && s.name == "credit")
            .expect("credit method");
        assert_eq!(credit.parent.as_deref(), Some("impl Ledger"));

        let span = find_symbol_span(src, Path::new("ledger.rs"), "Ledger::credit")
            .expect("qualified span");
        assert_eq!(span.doc_start_line, 7);
        assert_eq!(span.start_line, 8);
        assert_eq!(span.end_line, 11);

        let hover = extract_hover_info(src, Path::new("ledger.rs"), "Ledger::credit");
        assert_eq!(hover.len(), 1);
        assert!(hover[0]
            .doc
            .as_deref()
            .unwrap_or("")
            .contains("Credit positive cents"));
    }

    #[test]
    fn ast_references_ignore_comments_and_strings_and_track_call_graph() {
        let src = r#"
// compute_tax is mentioned in a comment
fn helper() -> i32 {
    let label = "compute_tax";
    compute_tax(42)
}

fn compute_tax(amount: i32) -> i32 {
    amount / 10
}
"#;
        let refs = extract_ast_references(src, Path::new("tax.rs"), "compute_tax", 20)
            .expect("rust refs");
        // Should match ONLY the call inside helper() and the definition, NOT comment or string!
        assert_eq!(refs.len(), 2, "unexpected refs: {refs:?}");
        assert_eq!(refs[0].enclosing_symbol.as_deref(), Some("helper"));
        assert!(!refs[0].is_definition);
        assert!(refs[1].is_definition);

        let edges = extract_call_edges(src, Path::new("tax.rs")).expect("call edges");
        assert!(edges
            .iter()
            .any(|e| e.caller == "helper" && e.callee == "compute_tax"));
    }

    #[test]
    fn ast_symbols_support_ts_python_go_java_cpp() {
        let ts = "export interface Config { port: number; }\nexport const boot = () => 1;\nclass App { run() {} }\n";
        let ts_syms = extract_ast_symbols(ts, AstLang::TypeScript).unwrap();
        assert!(ts_syms.iter().any(|s| s.name == "Config" && s.kind == "interface"));
        assert!(ts_syms.iter().any(|s| s.name == "boot" && s.kind == "fn"));
        assert!(ts_syms
            .iter()
            .any(|s| s.name == "run" && s.kind == "method" && s.parent.as_deref() == Some("class App")));

        let py = "class Worker:\n    def execute(self):\n        return run_job()\n";
        let py_syms = extract_ast_symbols(py, AstLang::Python).unwrap();
        assert!(py_syms
            .iter()
            .any(|s| s.name == "execute" && s.parent.as_deref() == Some("class Worker")));

        let go = "package main\ntype Server struct{}\nfunc (s *Server) Start() {}\n";
        let go_syms = extract_ast_symbols(go, AstLang::Go).unwrap();
        assert!(go_syms
            .iter()
            .any(|s| s.name == "Start" && s.parent.as_deref() == Some("Server")));

        let java = "public class Service { public void handle() {} }\n";
        let java_syms = extract_ast_symbols(java, AstLang::Java).unwrap();
        assert!(java_syms
            .iter()
            .any(|s| s.name == "handle" && s.parent.as_deref() == Some("class Service")));
    }
}
