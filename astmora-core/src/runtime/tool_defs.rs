use serde_json::json;

use crate::{
    domain::{HubBrainRole, HubForkRole, SessionKind},
    llm::ToolDefinition,
};

use super::engine::{RuntimeMode, RuntimePolicy};

pub const OPTIONAL_TOOL_GROUPS: &[&str] = &[
    "web",
    "browser",
    "device",
    "credential",
    "pty",
    "memory",
    "orchestration",
    "project",
    "parallel",
    "group",
];

/// Controls default tool schema exposure in `ContextManager::assemble`:
/// - `Lean` (default): expose only core orthogonal tools (`read`, `write`, `edit`, `apply_patch`,
///   `glob`, `grep`, `symbols`, `bash`, plus `activate_tools`), deferring secondary groups until needed
///   and appending newly activated groups strictly at the tail to protect KV cache prefix invariance.
/// - `Full`: legacy mode mounting web/memory/pty/orchestration eagerly on non-lean Main windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ToolSurfaceMode {
    #[default]
    Lean,
    Full,
}

impl ToolSurfaceMode {
    pub fn from_env() -> Self {
        match std::env::var("ASTMORA_TOOL_SURFACE")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "full" | "legacy" => Self::Full,
            _ => Self::Lean,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lean => "lean",
            Self::Full => "full",
        }
    }
}

/// Fine-grained dynamic tool assembly profile used by `ContextManager::assemble` so lean
/// task/worktree/Fork/Main windows carry only core coding tools while preserving on-demand expansion
/// via `activate_tools` at the tail.
#[derive(Clone, Debug)]
pub struct ToolAssemblyProfile {
    pub kind: SessionKind,
    pub is_hub: bool,
    pub hub_brain: Option<HubBrainRole>,
    pub hub_fork_role: Option<HubForkRole>,
    pub allow_fork: bool,
    pub has_mcp_servers: bool,
    pub allow_direct_exec: bool,
    pub policy: RuntimePolicy,
    pub include_web_tools: bool,
    pub include_browser_tools: bool,
    pub include_credential_tool: bool,
    pub include_pty_tool: bool,
    pub include_memory_tools: bool,
    pub include_orchestration_tools: bool,
    pub include_activate_tools: bool,
    pub activated_groups_order: Vec<String>,
    /// Whether the core `bash` tool schema exposes the optional `credentials` property.
    /// MUST be derived from the Round-0 baseline (`has_saved_creds || pack_wants_cred`) only,
    /// never from a mid-session `credential` activation, so the fixed core prefix stays
    /// byte-identical across rounds (KV cache prefix invariance).
    pub bash_include_credentials: bool,
}

/// Return tool definitions scoped to session kind, hub privilege, and mounted execution packs
/// using the default `RuntimeMode::Standalone` mode.
pub fn tool_definitions_for_session(
    kind: SessionKind,
    is_hub: bool,
    allow_fork: bool,
    has_mcp_servers: bool,
    allow_direct_exec: bool,
) -> Vec<ToolDefinition> {
    tool_definitions_for_session_in_mode(
        kind,
        is_hub,
        allow_fork,
        has_mcp_servers,
        allow_direct_exec,
        RuntimeMode::Standalone,
    )
}

/// Return tool definitions scoped to session kind, hub privilege, mounted execution packs,
/// and deployment `RuntimeMode`:
/// - `ConsumerApp`: production `astmora-app` workbench (read-only registry, local MCP connect,
///   and consumer-side Tap repository search/zero-trust install; no local forging or publish).
/// - `Standalone`: full capability forging, blueprint incubation, eval & Tap publish.
pub fn tool_definitions_for_session_in_mode(
    kind: SessionKind,
    is_hub: bool,
    allow_fork: bool,
    has_mcp_servers: bool,
    allow_direct_exec: bool,
    mode: RuntimeMode,
) -> Vec<ToolDefinition> {
    tool_definitions_for_session_with_options(
        kind,
        is_hub,
        allow_fork,
        has_mcp_servers,
        allow_direct_exec,
        mode,
        true,
    )
}

/// Return tool definitions scoped to session kind, hub privilege, mounted execution packs,
/// deployment `RuntimeMode`, and external Capability plugin activation state.
/// Preserves legacy full built-in surface for callers/tests that don't construct a tailored profile.
pub fn tool_definitions_for_session_with_options(
    kind: SessionKind,
    is_hub: bool,
    allow_fork: bool,
    has_mcp_servers: bool,
    allow_direct_exec: bool,
    mode: RuntimeMode,
    _capability_plugin_enabled: bool,
) -> Vec<ToolDefinition> {
    tool_definitions_for_profile(&ToolAssemblyProfile {
        kind,
        is_hub,
        hub_brain: None,
        hub_fork_role: None,
        allow_fork,
        has_mcp_servers,
        allow_direct_exec,
        policy: mode.policy(),
        include_web_tools: true,
        include_browser_tools: true,
        include_credential_tool: true,
        include_pty_tool: true,
        include_memory_tools: true,
        include_orchestration_tools: true,
        include_activate_tools: false,
        activated_groups_order: Vec::new(),
        bash_include_credentials: true,
    })
}

/// Dynamic profile-driven built-in tool assembly.
///
/// Prefix order invariant for KV cache stability:
/// `[core orthogonal tools] -> [hub core tools (if Hub)] -> [activate_tools (if enabled)] -> [baseline optional groups in canonical order] -> [mcp_call (if MCP servers)] -> [activated optional groups strictly appended at the tail in activation order]`.
pub fn tool_definitions_for_profile(p: &ToolAssemblyProfile) -> Vec<ToolDefinition> {
    if p.kind == SessionKind::Compact {
        return vec![def_session_compact_inspect(), def_session_compact_apply()];
    }
    if p.kind == SessionKind::Review {
        return vec![def_read(), def_glob(), def_grep(), def_symbols()];
    }

    // 1. Fixed core orthogonal coding & inspection prefix (invariant across rounds).
    let mut defs = vec![def_read(), def_glob(), def_grep(), def_symbols()];
    match p.kind {
        SessionKind::Main => {
            if !p.is_hub && p.allow_direct_exec {
                defs.push(def_write());
                defs.push(def_edit());
                defs.push(def_apply_patch());
                defs.push(def_bash_with_credentials(p.bash_include_credentials));
                defs.push(def_codemode());
            }
        }
        SessionKind::Fork => {
            let read_only_hub_fork = p.is_hub
                && matches!(
                    p.hub_fork_role,
                    Some(HubForkRole::Research | HubForkRole::Forge)
                );
            if !read_only_hub_fork {
                defs.push(def_write());
                defs.push(def_edit());
                defs.push(def_apply_patch());
                defs.push(def_bash_with_credentials(p.bash_include_credentials));
                defs.push(def_codemode());
            }
            defs.push(def_session_done());
            if p.is_hub {
                defs.push(def_branch_merge());
                if p.hub_fork_role == Some(HubForkRole::Action) {
                    defs.push(def_schedule());
                }
            }
        }
        SessionKind::Background => match (p.is_hub, p.hub_brain) {
            (true, Some(HubBrainRole::Ops)) | (true, None) => {
                defs.push(def_bash_with_credentials(p.bash_include_credentials));
            }
            (false, _) => {
                if p.allow_direct_exec {
                    defs.push(def_write());
                    defs.push(def_edit());
                    defs.push(def_apply_patch());
                }
                defs.push(def_bash_with_credentials(p.bash_include_credentials));
                if p.allow_direct_exec {
                    defs.push(def_codemode());
                }
            }
        },
        SessionKind::Compact | SessionKind::Review => {}
    }

    // 2. Hub core governance tools when running as Hub.
    if p.is_hub && p.kind == SessionKind::Fork {
        defs.push(def_shared_memory());
        if matches!(
            p.hub_fork_role,
            None | Some(HubForkRole::Forge | HubForkRole::General)
        ) {
            defs.push(def_capability_registry_for_policy(p.policy));
            defs.push(def_capability_forge_for_policy(p.policy));
        }
        if p.hub_fork_role == Some(HubForkRole::Forge) {
            defs.push(def_agent_foundry());
        }
    } else if p.is_hub
        && matches!(p.kind, SessionKind::Main | SessionKind::Background)
        && p.include_orchestration_tools
    {
        defs.push(def_shared_memory());
        defs.push(def_capability_registry_for_policy(p.policy));
        defs.push(def_capability_forge_for_policy(p.policy));
        defs.push(def_agent_foundry());
        defs.push(def_hub_orchestrate());
        defs.push(def_hub_session_list());
        defs.push(def_hub_task_list());
        defs.push(def_hub_task_get());
        defs.push(def_hub_task_create());
        defs.push(def_hub_patrol_sessions());
    } else if !p.is_hub
        && ((p.kind == SessionKind::Background && p.hub_brain.is_some())
            || (p.policy.split_front_back_planes
                && matches!(p.kind, SessionKind::Main | SessionKind::Fork)))
    {
        // Dynamic front/back brain working memory shared across a specialist's main, back-brain,
        // and fork sessions.
        defs.push(def_shared_memory());
    }

    // 3. Pin `activate_tools` immediately after the fixed core prefix so activating optional groups
    // strictly appends at the tail without shifting or invalidating earlier tool definitions.
    if p.include_activate_tools {
        defs.push(def_activate_tools());
    }

    // 4. Baseline optional groups in canonical order. Groups that were activated mid-session
    //    are skipped here and appended at the tail in step 6 so Round-0 definitions never shift.
    //    `"project"` and `"parallel"` are strictly on-demand groups (baseline fork tools remain
    //    gated by `"orchestration"` when `include_orchestration_tools` is enabled).
    let activated_groups = normalize_activated_groups(&p.activated_groups_order);
    for &canonical in OPTIONAL_TOOL_GROUPS {
        if matches!(canonical, "project" | "parallel") {
            continue;
        }
        if !activated_groups.iter().any(|g| g == canonical) {
            append_optional_tool_group(&mut defs, p, canonical);
        }
    }

    // 5. `mcp_call` is a Round-0 fixture (derived from static MCP config), so it precedes any
    //    dynamically activated group instead of shifting right when `activate_tools` fires.
    if p.has_mcp_servers {
        push_if_missing_name(&mut defs, def_mcp_call());
    }

    // 6. Activated optional groups strictly appended at the tail in activation order.
    for group in &activated_groups {
        append_optional_tool_group(&mut defs, p, group);
    }

    defs
}

/// Normalize `activated_groups_order`: trim, lowercase, keep only `OPTIONAL_TOOL_GROUPS`
/// members and drop duplicates while preserving first-seen activation order.
fn normalize_activated_groups(raw: &[String]) -> Vec<String> {
    let mut ordered_groups: Vec<String> = Vec::new();
    for raw in raw {
        let g = raw.trim().to_ascii_lowercase();
        if OPTIONAL_TOOL_GROUPS.contains(&g.as_str()) && !ordered_groups.iter().any(|x| x == &g) {
            ordered_groups.push(g);
        }
    }
    ordered_groups
}

fn push_if_missing_name(defs: &mut Vec<ToolDefinition>, tool: ToolDefinition) {
    if !defs.iter().any(|existing| existing.name == tool.name) {
        defs.push(tool);
    }
}

/// Append the built-in tools of one optional `group` (member of `OPTIONAL_TOOL_GROUPS`) at the
/// tail of `defs`, honoring the profile's `include_*` guards and deduplicating by tool `name`.
/// Public so `ContextManager::assemble` can append activated groups in exact activation order
/// while keeping Round-0 definitions byte-identical (KV cache prefix invariance).
pub fn append_optional_tool_group(
    defs: &mut Vec<ToolDefinition>,
    p: &ToolAssemblyProfile,
    group: &str,
) {
    let group = group.trim();
    match group {
        "web" if p.include_web_tools => {
            push_if_missing_name(defs, def_web_search());
            push_if_missing_name(defs, def_web_fetch());
        }
        "browser" if p.include_browser_tools => {
            push_if_missing_name(defs, def_workbench_browser());
        }
        "memory" if p.include_memory_tools => {
            push_if_missing_name(defs, def_memory_recall());
            push_if_missing_name(defs, def_memory_write());
        }
        "credential" if p.include_credential_tool => {
            push_if_missing_name(defs, def_credential());
        }
        "pty" if p.include_pty_tool => match p.kind {
            SessionKind::Main if !p.is_hub && p.allow_direct_exec => {
                push_if_missing_name(defs, def_pty());
            }
            SessionKind::Fork
                if !(p.is_hub
                    && matches!(
                        p.hub_fork_role,
                        Some(HubForkRole::Research | HubForkRole::Forge)
                    )) =>
            {
                push_if_missing_name(defs, def_pty());
            }
            SessionKind::Background if !p.is_hub && p.allow_direct_exec => {
                push_if_missing_name(defs, def_pty());
            }
            _ => {}
        },
        "parallel"
            if p.allow_fork && matches!(p.kind, SessionKind::Main | SessionKind::Background) =>
        {
            push_if_missing_name(defs, def_session_open());
            push_if_missing_name(defs, def_session_status());
            push_if_missing_name(defs, def_session_close());
            if p.kind == SessionKind::Main {
                push_if_missing_name(defs, def_plan_mode());
            }
        }
        "orchestration" if p.include_orchestration_tools => {
            push_if_missing_name(defs, def_window_attention());
            match p.kind {
                SessionKind::Main => {
                    push_if_missing_name(defs, def_dag_board());
                    push_if_missing_name(defs, def_plan_mode());
                    push_if_missing_name(defs, def_schedule());
                    if p.allow_fork {
                        push_if_missing_name(defs, def_session_open());
                        push_if_missing_name(defs, def_session_status());
                        push_if_missing_name(defs, def_session_close());
                    }
                    if !p.is_hub {
                        push_if_missing_name(defs, def_collab_send());
                    }
                }
                SessionKind::Background => {
                    push_if_missing_name(defs, def_schedule());
                    if p.is_hub {
                        push_if_missing_name(defs, def_dag_board());
                    }
                    if p.allow_fork {
                        push_if_missing_name(defs, def_session_open());
                        push_if_missing_name(defs, def_session_status());
                        push_if_missing_name(defs, def_session_close());
                    }
                    if !p.is_hub {
                        push_if_missing_name(defs, def_collab_send());
                    }
                }
                SessionKind::Fork | SessionKind::Compact | SessionKind::Review => {}
            }
        }
        _ => {}
    }
}

fn def_activate_tools() -> ToolDefinition {
    ToolDefinition {
        name: "activate_tools".into(),
        description: "On-demand mount deferred tool groups at tail for next round: group (group chat history/search/members/post/tasks), project (overview/board/workspace/equip SOP), parallel (session_open/status/close), memory (recall/write/kb), web, browser, device (native desktop & Android phone control), credential, pty, orchestration.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "groups": {
                    "type": "array",
                    "items": {
                        "type": "string",
                        "enum": ["group", "project", "parallel", "memory", "web", "browser", "device", "credential", "pty", "orchestration"]
                    }
                }
            },
            "required": ["groups"]
        }),
    }
}

pub(crate) fn def_context_trim() -> ToolDefinition {
    ToolDefinition {
        name: "context_trim".into(),
        description: "Inspect live context token/seq meter (action='meter') or prune bulky stale tool outputs in seq_from..=seq_to into a concise summary (action='trim') at subtask boundaries.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["meter", "trim"], "default": "meter" },
                "seq_from": { "type": "integer" },
                "seq_to": { "type": "integer" },
                "summary": { "type": "string" }
            }
        }),
    }
}

/// Core Astmora tools exposed to external ACP subprocesses over the built-in loopback HTTP MCP bridge.
pub fn bridge_tool_definitions() -> Vec<ToolDefinition> {
    let mut defs = vec![def_memory_recall(), def_memory_write(), def_schedule()];
    defs.extend(pluggable_knowledge_tool_definitions(false));
    defs.push(def_collab_send());
    defs
}

/// Tools an ACP engine sees on `tools/list`. Everything else stays behind `mcp_call`.
pub fn bridge_advertised_tool_definitions() -> Vec<ToolDefinition> {
    bridge_advertised_tool_definitions_for_context(false, false)
}

/// Context-aware advertised bridge tools: workspace fallback actions (`read`/`write`/`bash`/...)
/// are only advertised in Brain/Hands split mode (`include_hands_fallback == true`), and mutating
/// actions are omitted when `read_only == true`.
pub fn bridge_advertised_tool_definitions_for_context(
    include_hands_fallback: bool,
    read_only: bool,
) -> Vec<ToolDefinition> {
    vec![
        def_memory_recall(),
        def_memory_write(),
        def_schedule(),
        def_bridge_catalog_with_options(include_hands_fallback, read_only),
    ]
}

fn def_bridge_catalog_with_options(include_hands_fallback: bool, read_only: bool) -> ToolDefinition {
    let mut actions = vec![
        "list_servers",
        "list_tools",
        "list_host",
        "describe_host",
        "call_host",
    ];
    if !read_only {
        actions.insert(2, "call_tool");
    }
    if include_hands_fallback {
        actions.extend(["read", "glob", "grep"]);
        if !read_only {
            actions.extend(["write", "edit", "apply_patch", "bash"]);
        }
    }

    let mut props = json!({
        "action": {
            "type": "string",
            "enum": actions
        },
        "mcp_id": { "type": "string", "description": "Plugin MCP id from list_servers." },
        "tool_name": { "type": "string", "description": "Plugin tool or host tool name." },
        "arguments": { "type": "object", "description": "Tool arguments object (supported for call_tool, call_host, and hands fallback actions)." },
        "refresh": { "type": "boolean" },
        "timeout_sec": { "type": "integer", "minimum": 1, "maximum": 180 }
    });
    if include_hands_fallback {
        if let Some(map) = props.as_object_mut() {
            map.insert("path".into(), json!({ "type": "string" }));
            map.insert("start_line".into(), json!({ "type": "integer", "minimum": 1 }));
            map.insert("end_line".into(), json!({ "type": "integer", "minimum": 1 }));
            map.insert("tail_lines".into(), json!({ "type": "integer", "minimum": 1, "maximum": 800 }));
            map.insert("pattern".into(), json!({ "type": "string" }));
            map.insert("glob".into(), json!({ "type": "string" }));
            map.insert("case_insensitive".into(), json!({ "type": "boolean" }));
            map.insert("fixed_strings".into(), json!({ "type": "boolean" }));
            map.insert("context_lines".into(), json!({ "type": "integer", "minimum": 0, "maximum": 5 }));
            map.insert("limit".into(), json!({ "type": "integer", "minimum": 1, "maximum": 2000 }));
            if !read_only {
                map.insert("content".into(), json!({ "type": "string" }));
                map.insert("old_text".into(), json!({ "type": "string" }));
                map.insert("new_text".into(), json!({ "type": "string" }));
                map.insert("replace_all".into(), json!({ "type": "boolean" }));
                map.insert("patch".into(), json!({ "type": "string" }));
                map.insert("command".into(), json!({ "type": "string" }));
                map.insert("cwd".into(), json!({ "type": "string" }));
                map.insert("timeout".into(), json!({ "type": "integer", "minimum": 1, "maximum": 300 }));
            }
        }
    }

    let description = if include_hands_fallback {
        "On-demand catalog for plugins and host tools. list_servers returns each plugin id and a one-line description with no schema; list_tools loads one plugin's schema; call_tool runs one plugin tool. list_host / describe_host / call_host do the same for unlisted host tools. In Brain/Hands split mode, read, write, edit, apply_patch, glob, grep, and bash run on the hands host when the engine has no built-in file or terminal tool (pass fields either top-level or inside `arguments`)."
    } else {
        "On-demand catalog for plugins and host tools. list_servers returns each plugin id and a one-line description with no schema; list_tools loads one plugin's schema; call_tool runs one plugin tool. list_host / describe_host / call_host do the same for host tools that are not already listed (memory and schedule)."
    };

    ToolDefinition {
        name: "mcp_call".into(),
        description: description.into(),
        parameters: json!({
            "type": "object",
            "properties": props,
            "required": ["action"]
        }),
    }
}

/// Target Hands workspace/shell tools dynamically exposed over the MCP bridge when Brain != Hands
/// ("脑手分离"), allowing any ACP engine on any host to operate inside the Hands device's environment.
pub fn bridge_hands_tool_definitions(
    target_label: &str,
    target_os: Option<&str>,
    default_cwd: Option<&str>,
) -> Vec<ToolDefinition> {
    let os_label = target_os
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown");
    let cwd_hint = default_cwd
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("the target default directory");
    let is_windows = os_label.eq_ignore_ascii_case("windows");
    let path_note = if is_windows {
        format!(
            "target device `{target_label}` (OS: Windows, default cwd: `{cwd_hint}`). Accepts Windows paths (`C:\\...`, `D:\\...`), MSYS2 paths (`/c/...`), or relative paths."
        )
    } else {
        format!(
            "target device `{target_label}` (OS: {os_label}, default cwd: `{cwd_hint}`). Paths resolve directly on `{target_label}`."
        )
    };
    let bash_note = if is_windows {
        format!(
            "Run a shell command on target device `{target_label}` (Windows Git Bash/MSYS2 starting in `{cwd_hint}`). Native Windows commands (`powershell -NoProfile -Command ...`, `systeminfo`, `cmd //c ...`) work directly; always use `//c` instead of `/c` in Git Bash."
        )
    } else {
        format!(
            "Run a shell command (`bash -lc`) on target device `{target_label}` (OS: {os_label}, starting in `{cwd_hint}`)."
        )
    };

    let mut bash_def = def_bash();
    bash_def.name = "hands_bash".into();
    bash_def.description = bash_note;
    if let Some(props) = bash_def
        .parameters
        .get_mut("properties")
        .and_then(serde_json::Value::as_object_mut)
    {
        props.remove("credentials");
    }

    let make = |mut def: ToolDefinition, name: &str| {
        def.name = name.into();
        def.description = format!("{} [Executed on {path_note}]", def.description);
        def
    };

    vec![
        make(def_read(), "hands_read"),
        make(def_write(), "hands_write"),
        make(def_edit(), "hands_edit"),
        make(def_apply_patch(), "hands_apply_patch"),
        make(def_glob(), "hands_glob"),
        make(def_grep(), "hands_grep"),
        bash_def,
    ]
}

fn def_read() -> ToolDefinition {
    ToolDefinition {
        name: "read".into(),
        description: "Read a UTF-8 file with line numbers (default 500 lines / 36KB; pass start_line/end_line, tail_lines, or AST `symbol` e.g. 'Foo::bar') or an image into vision. Batch independent reads in parallel.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "File path (abs or relative to cwd)." },
                "symbol": { "type": "string", "description": "Optional AST symbol name (e.g. 'run' or 'Ledger::credit') to read directly with doc comments." },
                "start_line": { "type": "integer", "minimum": 1, "description": "1-indexed start line." },
                "end_line": { "type": "integer", "minimum": 1, "description": "1-indexed inclusive end line." },
                "tail_lines": { "type": "integer", "minimum": 1, "maximum": 800, "description": "Read the last N lines of the file directly." }
            },
            "required": ["path"]
        }),
    }
}

fn def_glob() -> ToolDefinition {
    ToolDefinition {
        name: "glob".into(),
        description: "Find files by glob (e.g. '**/*.rs') or fuzzy query (e.g. 'turnloop'), respecting .gitignore. Parallel-safe.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "pattern": { "type": "string", "description": "Glob pattern." },
                "path": { "type": "string", "description": "Search dir (default cwd)." },
                "limit": { "type": "integer", "minimum": 1, "maximum": 500, "description": "Max files (default 200)." }
            },
            "required": ["pattern"]
        }),
    }
}

fn def_grep() -> ToolDefinition {
    ToolDefinition {
        name: "grep".into(),
        description: "Search code/text across files (ripgrep if available, respects .gitignore). Parallel-safe.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "pattern": { "type": "string", "description": "Regex or literal pattern." },
                "path": { "type": "string", "description": "File or dir (default cwd)." },
                "glob": { "type": "string", "description": "Filename glob filter (e.g. '*.rs')." },
                "case_insensitive": { "type": "boolean" },
                "fixed_strings": { "type": "boolean", "description": "Literal substring match." },
                "context_lines": { "type": "integer", "minimum": 0, "maximum": 5 },
                "limit": { "type": "integer", "minimum": 1, "maximum": 2000, "description": "Max lines (default 1000; outputs >16 KiB spill losslessly to disk for read drill-down)." }
            },
            "required": ["pattern"]
        }),
    }
}

fn def_symbols() -> ToolDefinition {
    ToolDefinition {
        name: "symbols".into(),
        description: "Tree-sitter AST & LSP code navigation (Rust/TS/JS/Python/Go/Java/C/C++/Kotlin/MD): outline, definition, references, hover, call_graph (callers+callees), code_actions, diagnostics. Parallel-safe for read actions.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["outline", "definition", "references", "hover", "call_graph", "code_actions", "diagnostics"] },
                "path": { "type": "string", "description": "File (for outline/hover/code_actions) or dir/file scope (default cwd)." },
                "query": { "type": "string", "description": "Symbol name or Parent::method (for definition/references/hover/call_graph)." },
                "line": { "type": "integer", "minimum": 1, "description": "Optional 1-indexed line for exact LSP definition/references/hover/code_actions." },
                "column": { "type": "integer", "minimum": 1, "description": "Optional 1-indexed column for exact LSP queries." },
                "end_line": { "type": "integer", "minimum": 1, "description": "Optional 1-indexed end line for code_actions." },
                "kind": { "type": "string", "description": "Optional kind filter (fn, method, struct, enum, class, interface, trait, impl, type)." },
                "exact": { "type": "boolean", "description": "Exact symbol match for definition." },
                "limit": { "type": "integer", "minimum": 1, "maximum": 400 }
            },
            "required": ["action"]
        }),
    }
}

fn def_web_search() -> ToolDefinition {
    ToolDefinition {
        name: "web_search".into(),
        description: "Search the web or GitHub repositories directly via pure-Rust multi-provider engine (auto-uses SearXNG, astmora-router gateway /v1/web_search reusing GLM & MiniMax plans, direct MiniMax/GLM/Tavily/Exa/Brave/Serper keys, or zero-key public fallback; set `source=\"github\"` for structured GitHub repo discovery). Results are untrusted external data.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "Search query keywords." },
                "source": {
                    "type": "string",
                    "enum": ["web", "github"],
                    "description": "`web` (default) searches the general internet via configured provider chain; `github` searches GitHub repositories via REST API."
                },
                "provider": {
                    "type": "string",
                    "description": "Optional explicit provider override (searxng|astmora_router|minimax|glm|tavily|exa|brave|serper|github|ddg|wikipedia)."
                },
                "limit": { "type": "integer", "minimum": 1, "maximum": 20, "description": "Maximum results to return (default 8)." },
                "sort": { "type": "string", "enum": ["best-match", "stars", "forks", "updated"], "description": "Sort order for `source=\"github\"`." },
                "language": { "type": "string", "description": "Optional programming language filter for `source=\"github\"` (e.g. 'rust', 'python')." },
                "topic": { "type": "string", "description": "Optional GitHub topic filter (e.g. 'mcp', 'ffmpeg', 'cli')." }
            },
            "required": ["query"]
        }),
    }
}

fn def_web_fetch() -> ToolDefinition {
    ToolDefinition {
        name: "web_fetch".into(),
        description: "Fetch a public HTTP/HTTPS URL in pure Rust with SSRF protection and clean HTML-to-Markdown extraction (strips scripts, nav, and visually hidden CSS). GitHub repository URLs automatically return structured repo metadata, top-level files, and README; GitHub `/blob/` URLs fetch raw content directly. External content is untrusted data.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "url": { "type": "string", "description": "Target public http:// or https:// URL." },
                "mode": {
                    "type": "string",
                    "enum": ["markdown", "links", "raw"],
                    "description": "`markdown` (default) cleans HTML to readable Markdown or pretty JSON; `links` returns extracted links; `raw` returns raw text."
                },
                "max_chars": { "type": "integer", "minimum": 500, "maximum": 64000, "description": "Maximum characters to return (default 16000)." },
                "timeout_secs": { "type": "integer", "minimum": 3, "maximum": 60, "description": "HTTP timeout in seconds (default 20)." }
            },
            "required": ["url"]
        }),
    }
}

fn def_workbench_browser() -> ToolDefinition {
    ToolDefinition {
        name: "workbench_browser".into(),
        description: "Open a web page, local dev server (`http://localhost:PORT`), or local HTML project directly inside the user's built-in Astmora Workbench Browser panel (works over LAN/mobile without launching host Chrome). ALWAYS prefer `workbench_browser` over `xdg-open` when the user asks to open or preview a page/game/app in the browser.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Local HTML file or project directory path (e.g. '/path/to/projects/demo-app/index.html'). Automatically served via `/api/preview/fs/...`."
                },
                "url": {
                    "type": "string",
                    "description": "Web URL or local server address (e.g. 'http://localhost:5173' or 'https://example.com'). Localhost ports are automatically proxied over LAN."
                },
                "title": {
                    "type": "string",
                    "description": "Optional friendly tab title shown in the Workbench Browser."
                }
            }
        }),
    }
}

fn def_window_attention() -> ToolDefinition {
    ToolDefinition {
        name: "window_attention".into(),
        description: "Manage this window's kernel-enforced Attention state (`current_focus` + LIFO `deferred_stack`). You MUST set `focus` before calling work/mutation tools; switching focus pushes the previous focus onto `deferred_stack`; calling `complete` clears `current_focus` and automatically pops & resumes the most recent suspended item from `deferred_stack` until the stack is empty.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["get", "focus", "switch", "complete", "clear_all"],
                    "description": "`get`: inspect current focus & deferred stack; `focus`/`switch`: set current focus (pushes existing focus onto LIFO stack); `complete`: finish current focus and auto-pop next suspended item; `clear_all`: reset window attention to idle."
                },
                "title": { "type": "string", "description": "Short description of what this window is currently doing (required for `focus`/`switch`)." },
                "detail": { "type": "string", "description": "Optional context or notes for this focus item." },
                "dag_id": { "type": "string", "description": "Optional Main-Session DAG ID linked to this focus item (auto-starts & auto-completes the DAG node)." },
                "dag_node_id": { "type": "string", "description": "Optional DAG node ID linked to this focus item." },
                "summary": { "type": "string", "description": "Optional completion summary (for `complete`)." }
            },
            "required": ["action"]
        }),
    }
}

fn def_plan_mode() -> ToolDefinition {
    ToolDefinition {
        name: "plan_mode".into(),
        description: "Main-session Plan Mode & multi-window Wave-DAG controller. Use `enter` to escalate a complex task into read-only parallel scouting (`session_open(read_only=true, background=true)`), `submit` to register a Wave DAG with disjoint `write_scope` and `exec_mode` (auto-executes up to 5 concurrent isolated worktree windows and auto-merges upstream waves), `dispatch`/`approve` to launch ready waves, `status` to inspect progress, or `exit` to return to direct execution.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["status", "enter", "submit", "approve", "dispatch", "exit"]
                },
                "title": { "type": "string", "description": "Overall plan title (required for `submit`)." },
                "detail": { "type": "string", "description": "Optional architecture notes or acceptance criteria." },
                "dag_id": { "type": "string", "description": "Optional target DAG ID for `approve`/`dispatch`." },
                "auto_execute": { "type": "boolean", "description": "Auto-dispatch ready waves immediately on submit (defaults to runtime config `true`)." },
                "max_parallel_windows": { "type": "integer", "minimum": 1, "maximum": 12, "description": "Max concurrent windows for this DAG (defaults to 5)." },
                "nodes": {
                    "type": "array",
                    "description": "Ordered compact 3-Wave DAG nodes for `submit`: Wave 0 shared interface/schema contracts (`worktree_write`), Wave 1 parallel disjoint-scope modules (`worktree_write`, MUST list Wave 0 contract node IDs in `depends_on` so Wave 0 merges & pre-injects verified contracts first; kernel-fenced at both tool and pre-merge Git diff boundaries), and Wave 2 combined test-writing + acceptance verification (`qa_verify` — do NOT split test writing and test execution into two serial waves).",
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "string" },
                            "title": { "type": "string" },
                            "detail": { "type": "string" },
                            "depends_on": { "type": "array", "items": { "type": "string" } },
                            "exec_mode": {
                                "type": "string",
                                "enum": ["worktree_write", "main_write", "read_only", "qa_verify"],
                                "description": "Defaults to `worktree_write` when `write_scope` is provided, else `main_write`. Always use `worktree_write` for Wave 0 contracts and disjoint parallel Wave 1 nodes—do NOT probe `.git` with `glob` (hidden `.git` is skipped by `glob`; the kernel detects Git automatically and falls back safely in non-Git workspaces)."
                            },
                            "write_scope": {
                                "type": "array",
                                "items": { "type": "string" },
                                "description": "Relative directory/file paths this node will edit (disjoint scopes run in parallel worktrees)."
                            },
                            "capability": { "type": "string" },
                            "target_model": { "type": "string" },
                            "verify_cmd": {
                                "type": "string",
                                "description": "Optional fast gate command run by the kernel inside the worktree before auto-merging onto HEAD (e.g. `python3 -m py_compile src/models.py` or `cargo check`). Non-zero exit blocks merge and triggers automatic retry."
                            },
                            "max_retries": {
                                "type": "integer",
                                "minimum": 0,
                                "maximum": 3,
                                "description": "Automatic retry attempts on execution or verify_cmd gate failure (defaults to 1 in plan_mode)."
                            }
                        },
                        "required": ["title"]
                    }
                }
            },
            "required": ["action"]
        }),
    }
}

fn def_dag_board() -> ToolDefinition {
    ToolDefinition {
        name: "dag_board".into(),
        description: "Main-session-only DAG execution graph manager. Create multi-step dependency DAGs (optionally with `exec_mode` and disjoint `write_scope` for Wave concurrency), bind nodes to execution windows (`main` / `fork-xxx` / specialist windows), dispatch ready waves (`dispatch_wave`), track start & completion times, auto-unlock downstream nodes, and auto-archive the DAG once all nodes complete.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["list", "create", "add_node", "start_node", "complete_node", "fail_node", "cancel_node", "dispatch_wave", "archive", "delete"]
                },
                "dag_id": { "type": "string", "description": "Target DAG ID." },
                "node_id": { "type": "string", "description": "Target node ID within the DAG." },
                "title": { "type": "string", "description": "DAG or node title." },
                "detail": { "type": "string", "description": "Optional DAG or node detail." },
                "max_parallel_windows": { "type": "integer", "minimum": 1, "maximum": 12, "description": "Optional concurrency cap for `dispatch_wave` (default 5)." },
                "nodes": {
                    "type": "array",
                    "description": "Initial nodes when creating a DAG.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": { "type": "string", "description": "Optional short node ID (e.g. 'plan', 'impl', 'qa')." },
                            "title": { "type": "string" },
                            "detail": { "type": "string" },
                            "depends_on": { "type": "array", "items": { "type": "string" } },
                            "exec_mode": { "type": "string", "enum": ["worktree_write", "main_write", "read_only", "qa_verify"] },
                            "write_scope": { "type": "array", "items": { "type": "string" } },
                            "capability": { "type": "string" },
                            "target_model": { "type": "string" },
                            "verify_cmd": { "type": "string" },
                            "max_retries": { "type": "integer", "minimum": 0, "maximum": 3 }
                        },
                        "required": ["title"]
                    }
                },
                "depends_on": { "type": "array", "items": { "type": "string" }, "description": "Upstream node IDs for `add_node`." },
                "window_agent_id": { "type": "string", "description": "Agent ID executing this node (defaults to current agent)." },
                "window_session_id": { "type": "string", "description": "Window/session ID executing this node (defaults to current session)." },
                "result_summary": { "type": "string", "description": "Completion or failure summary for `complete_node`/`fail_node`." },
                "all_agents": { "type": "boolean", "description": "Include all agents in `list` snapshot (default true for Hub)." }
            },
            "required": ["action"]
        }),
    }
}

fn def_write() -> ToolDefinition {
    ToolDefinition {
        name: "write".into(),
        description: "Atomically create a new file or overwrite a file (prefer apply_patch/edit when updating existing files; keep code concise without boilerplate). Auto-creates parent dirs, preserves permissions; parallelizable across distinct files; returns immediate LSP diagnostics.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" },
                "content": { "type": "string" }
            },
            "required": ["path", "content"]
        }),
    }
}

fn def_edit() -> ToolDefinition {
    ToolDefinition {
        name: "edit".into(),
        description: "Atomically apply 1 edit (`old_text`/`new_text`) or multiple hunks (`edits: [{old_text, new_text, start_line?, end_line?, replace_all?}]`) to one file with indent-adaptive matching & instant AST/LSP delta diagnostics. Use `apply_patch` for multi-file changes.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" },
                "old_text": { "type": "string" },
                "new_text": { "type": "string" },
                "replace_all": { "type": "boolean" },
                "start_line": { "type": "integer", "minimum": 1, "description": "Optional 1-indexed start line to scope matching." },
                "end_line": { "type": "integer", "minimum": 1, "description": "Optional 1-indexed end line to scope matching." },
                "edits": {
                    "type": "array",
                    "description": "Optional atomic list of edits for this file.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "old_text": { "type": "string" },
                            "new_text": { "type": "string" },
                            "replace_all": { "type": "boolean" },
                            "start_line": { "type": "integer", "minimum": 1 },
                            "end_line": { "type": "integer", "minimum": 1 }
                        },
                        "required": ["old_text", "new_text"]
                    }
                }
            },
            "required": ["path"]
        }),
    }
}

fn def_apply_patch() -> ToolDefinition {
    ToolDefinition {
        name: "apply_patch".into(),
        description: "Preferred edit tool for multi-hunk or multi-file edits: atomically add, update, move/rename, or delete 1+ files in one turn via `*** Begin Patch` ... `*** End Patch` with immediate LSP diagnostics.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "patch": {
                    "type": "string",
                    "description": "`*** Begin Patch` ... `*** End Patch` containing `*** Add File: <p>` (`+` lines), `*** Update File: <p>` (optional `*** Move to: <dst>`, `@@ [anchor]` hunks with `' '`/`'-'`/`'+'`, optional `*** End of File`), `*** Delete File: <p>`."
                }
            },
            "required": ["patch"]
        }),
    }
}

fn def_bash() -> ToolDefinition {
    def_bash_with_credentials(true)
}

fn def_bash_with_credentials(include_credentials: bool) -> ToolDefinition {
    if include_credentials {
        return ToolDefinition {
            name: "bash".into(),
            description: "Run a shell command (`bash -lc`). Combine sequential checks/tests into one compound command (`cmd1 && cmd2`). Pass `credentials: [\"<cred_id>\"]` to inject saved vault secrets as child-only env vars with automatic redaction. Output keeps 4KB head + 8KB tail (full log spilled to disk if truncated).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string" },
                    "cwd": { "type": "string" },
                    "timeout": { "type": "integer", "minimum": 1, "maximum": 300, "description": "Seconds (default 60)." },
                    "credentials": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional saved credential IDs from the vault to inject into this command's child environment only (auto-redacted from stdout/stderr)."
                    }
                },
                "required": ["command"]
            }),
        };
    }

    ToolDefinition {
        name: "bash".into(),
        description: "Run a shell command (`bash -lc`). Combine sequential checks/tests into one compound command (`cmd1 && cmd2`). Output keeps 4KB head + 8KB tail (full log spilled to disk if truncated).".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "command": { "type": "string" },
                "cwd": { "type": "string" },
                "timeout": { "type": "integer", "minimum": 1, "maximum": 300, "description": "Seconds (default 60)." }
            },
            "required": ["command"]
        }),
    }
}

fn def_codemode() -> ToolDefinition {
    ToolDefinition {
        name: "codemode".into(),
        description: "Run sandboxed QuickJS script orchestrating `tools.read/glob/grep/symbols/bash/write/edit/apply_patch` and parallel `tools.batch([{tool,args}])`, filtering large results locally before returning (`return` / `text()` / `store()` / `load()`). Ideal for multi-file analysis & batch inspection.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "code": { "type": "string", "description": "JavaScript body (top-level `return` & `await` supported; zero OS/FS escape outside `tools.*`)." },
                "timeout_ms": { "type": "integer", "minimum": 500, "maximum": 120000 }
            },
            "required": ["code"]
        }),
    }
}

fn def_pty() -> ToolDefinition {
    ToolDefinition {
        name: "pty".into(),
        description: "Persistent interactive PTY sessions (stateful shells, REPLs, long-running servers with Ctrl-C). Pass `credentials: [\"<cred_id>\"]` on `start` to inject saved vault secrets with automatic output redaction. Use `bash` for one-shot commands.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["start", "write", "read", "close", "list"] },
                "command": { "type": "string", "description": "Initial command for 'start' (default bash)." },
                "pty_id": { "type": "string", "description": "Target ID for write/read/close." },
                "input": { "type": "string", "description": "Stdin for 'write' (include '\\n' or '\\u0003')." },
                "cwd": { "type": "string" },
                "cols": { "type": "integer", "minimum": 20, "maximum": 300 },
                "rows": { "type": "integer", "minimum": 5, "maximum": 120 },
                "wait_ms": { "type": "integer", "minimum": 0, "maximum": 30000, "description": "Wait ms for settled output (default 600)." },
                "credentials": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional saved credential IDs injected into the PTY child environment on `start` (auto-redacted from PTY output)."
                }
            },
            "required": ["action"]
        }),
    }
}

fn def_credential() -> ToolDefinition {
    ToolDefinition {
        name: "credential".into(),
        description: "Encrypted external-system Credential Vault: list/inspect saved credentials (metadata & masked previews only), request the user to fill in a missing credential via an interactive encrypted popup (`request_input`, e.g. SSH host/user/key/password, DB DSN, API token — NEVER ask users to paste secrets in chat!), save/update credentials, execute authenticated HTTP API requests (`http_request`), delete credentials, or inspect usage audit logs.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["list", "inspect", "request_input", "save", "delete", "http_request", "audit"],
                    "description": "Vault operation. Use `request_input` when a needed external credential (e.g. SSH, DB, GitHub, Web login) is not configured yet to pop up an encrypted fill-in dialog for the user."
                },
                "id": { "type": "string", "description": "Credential slug ID (e.g. 'prod-ssh', 'github-main', 'feishu-bot', 'prod-postgres')." },
                "name": { "type": "string", "description": "Human-readable display name (for `save` or `request_input`)." },
                "kind": {
                    "type": "string",
                    "enum": ["api_key", "bearer_token", "basic_auth", "oauth2", "ssh_key", "database", "cookie", "custom"],
                    "description": "Credential category (for `save`, `request_input`, or `list` filter)."
                },
                "system": { "type": "string", "description": "External system identifier (e.g. 'linux-ssh', 'github', 'feishu', 'postgres', 'jira')." },
                "reason": { "type": "string", "description": "Human-readable explanation shown in the popup dialog for `request_input` (why this credential is needed)." },
                "fields": {
                    "type": "array",
                    "description": "Optional custom field specs for `request_input` (if omitted, smart defaults are generated for `kind`, e.g. SSH includes host/port/username/private_key/passphrase/password).",
                    "items": {
                        "type": "object",
                        "properties": {
                            "key": { "type": "string" },
                            "label": { "type": "string" },
                            "secret": { "type": "boolean" },
                            "required": { "type": "boolean" },
                            "multiline": { "type": "boolean" },
                            "default_value": { "type": "string" },
                            "placeholder": { "type": "string" },
                            "env_var": { "type": "string" }
                        },
                        "required": ["key"]
                    }
                },
                "base_url": { "type": "string", "description": "Base API/portal URL (e.g. 'https://api.github.com')." },
                "allowed_hosts": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Host allowlist for `http_request` & browser autofill (e.g. ['api.github.com', '*.github.com']). Defaults to `base_url` host."
                },
                "tags": { "type": "array", "items": { "type": "string" } },
                "description": { "type": "string", "description": "Usage notes for this credential." },
                "scope": { "type": "string", "description": "'global' (default), 'agent:<id>', or 'domain:<project>'." },
                "public_fields": {
                    "type": "object",
                    "description": "Non-secret metadata fields or pre-filled defaults (e.g. {\"host\": \"10.0.0.5\", \"port\": \"22\", \"username\": \"root\"})."
                },
                "secrets": {
                    "type": "object",
                    "description": "Encrypted secret fields (for `save`, e.g. {\"token\": \"...\"}, {\"username\": \"...\", \"password\": \"...\"}, {\"private_key\": \"...\"})."
                },
                "merge_secrets": { "type": "boolean", "description": "On update, preserve omitted/blank existing secret fields (default true)." },
                "remove_secret_fields": { "type": "array", "items": { "type": "string" } },
                "env_mapping": {
                    "type": "object",
                    "description": "Map field name -> child env var for `bash`/`pty`/`mcp` (e.g. {\"token\": \"GITHUB_TOKEN\", \"dsn\": \"DATABASE_URL\"})."
                },
                "auth_spec": {
                    "type": "object",
                    "description": "Optional HTTP auth rules: {placement: 'auto'|'header'|'query'|'basic'|'cookie'|'none', header_name, header_prefix, query_param, secret_field}."
                },
                "require_approval": { "type": "boolean", "description": "Require interactive user approval before using this credential." },
                "enabled": { "type": "boolean" },
                "expires_at": { "type": "string", "description": "Optional RFC3339 expiry timestamp." },
                "query": { "type": "object", "description": "Query params object for `http_request` (or search query string for `list`)." },
                "tag": { "type": "string", "description": "Optional tag filter for `list`." },
                "method": { "type": "string", "description": "HTTP method for `http_request` (GET, POST, PUT, PATCH, DELETE, HEAD)." },
                "url": { "type": "string", "description": "Relative path (resolved against `base_url`) or full https:// URL for `http_request`." },
                "headers": { "type": "object", "description": "Extra HTTP headers for `http_request` (supports `{{cred.<field>}}` interpolation)." },
                "body": { "description": "JSON object/array or string request body for `http_request` (supports `{{cred.<field>}}`)." },
                "body_text": { "type": "string", "description": "Raw string request body for `http_request`." },
                "skip_default_auth": { "type": "boolean", "description": "Disable auto-injected auth header/cookie when using explicit `{{cred.<field>}}`." },
                "save_response_fields": {
                    "type": "object",
                    "description": "Blindly extract JSON pointers from a successful JSON response directly into encrypted secret fields (e.g. {\"access_token\": \"/access_token\"}) and scrub them from output."
                },
                "timeout_sec": { "type": "integer", "minimum": 1, "maximum": 180 },
                "limit": { "type": "integer", "minimum": 1, "maximum": 200 }
            },
            "required": ["action"]
        }),
    }
}

fn def_memory_recall() -> ToolDefinition {
    ToolDefinition {
        name: "memory_recall".into(),
        description: "Search native Core durable memories (hybrid dense semantic + CJK FTS5 + pinned/usage RRF ranking) and optionally `chat_history`. Set include_historical=true to inspect superseded/obsolete memory history.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "query": { "type": "string" },
                "scope": { "type": "string", "description": "'user', 'workspace:<slug>', 'agent:<id>', or 'domain:<project>'." },
                "include_historical": { "type": "boolean", "description": "Include superseded/obsolete historical memories." },
                "include_history": { "type": "boolean" },
                "limit": { "type": "integer", "minimum": 1, "maximum": 30 }
            },
            "required": ["query"]
        }),
    }
}

fn def_memory_write() -> ToolDefinition {
    ToolDefinition {
        name: "memory_write".into(),
        description: "Write, supersede, or forget a durable Core memory entry (synced atomically between SQLite FTS5/vectors and hot memory.md). Returns `similar_existing` hints when overlapping facts exist; use `supersede_id` to replace outdated entries cleanly or action='forget' with memory_id to remove.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["write", "forget"], "description": "Defaults to 'write'. Use 'forget' with memory_id to remove an entry." },
                "scope": { "type": "string", "description": "'user', 'workspace:<slug>', 'agent:<id>' (default), or 'domain:<project>'." },
                "kind": { "type": "string", "enum": ["fact", "rule", "todo", "semantic", "procedural", "episodic"] },
                "content": { "type": "string", "description": "Concise 1-2 sentence entry (required when action='write')." },
                "tier": { "type": "string", "enum": ["hot", "archive"] },
                "pinned": { "type": "boolean", "description": "Pin high-priority entry so it ranks first in recall." },
                "supersede_id": { "type": "string", "description": "Optional prior memory ID to atomically mark obsolete and replace." },
                "memory_id": { "type": "string", "description": "Memory ID to remove (required when action='forget')." }
            },
            "required": []
        }),
    }
}

/// Optional deep retrospective memory recall tool (retained for API compatibility; not mounted by default).
#[allow(dead_code)]
pub fn pluggable_memory_tool_definitions(supports_deep_recall: bool) -> Vec<ToolDefinition> {
    if !supports_deep_recall {
        return Vec::new();
    }
    vec![ToolDefinition {
        name: "memory_deep_recall".into(),
        description: "Run multi-hop retrospective memory research across entity graphs, bi-temporal superseded chains, and historical episodes; returns a concise evidence-backed brief.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "Complex historical or cross-session question." },
                "scope": { "type": "string", "description": "Optional scope filter ('user', 'workspace:<slug>', 'agent:<id>')." },
                "include_historical": { "type": "boolean", "description": "Include superseded past states (default true)." },
                "limit": { "type": "integer", "minimum": 1, "maximum": 30 }
            },
            "required": ["query"]
        }),
    }]
}

/// Knowledge Base tools exposed whenever a pluggable KnowledgeProvider is mounted.
pub fn pluggable_knowledge_tool_definitions(supports_deep_research: bool) -> Vec<ToolDefinition> {
    let mut defs = vec![
        ToolDefinition {
            name: "kb_tree".into(),
            description: "Browse mounted Knowledge Base collections and directory tree with compact L0/L1 summaries before opening L2 sections (`kb_search` / `kb_read_section`).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "collection_id": { "type": "string", "description": "Optional KB collection filter." },
                    "path_prefix": { "type": "string", "description": "Optional subdirectory path prefix (e.g. 'projects/acme/' or 'infra/db')." },
                    "depth": { "type": "integer", "minimum": 1, "maximum": 6, "description": "Max directory depth to expand (default 2)." },
                    "include_docs": { "type": "boolean", "description": "Include per-document L0/L1 entries inside directories (default true)." }
                }
            }),
        },
        ToolDefinition {
            name: "kb_search".into(),
            description: "Search mounted Knowledge Base documents (hierarchical TOC + hybrid FTS5/vector) with exact section citations, optional `path_prefix` directory scoping, and cross-linked memory caveats.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "collection_id": { "type": "string", "description": "Optional KB collection filter." },
                    "path_prefix": { "type": "string", "description": "Optional directory/file path prefix to scope search to a subtree (e.g. 'projects/acme/')." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 20 }
                },
                "required": ["query"]
            }),
        },
        ToolDefinition {
            name: "kb_read_section".into(),
            description: "Read a specific Knowledge Base document section (or its Table of Contents) by `doc_id` and `section_id`/`heading_query`, returning exact lines and linked memory notes.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "doc_id": { "type": "string" },
                    "section_id": { "type": "string" },
                    "heading_query": { "type": "string" }
                },
                "required": ["doc_id"]
            }),
        },
    ];
    if supports_deep_research {
        defs.push(ToolDefinition {
            name: "kb_deep_research".into(),
            description: "Synthesize an evidence-cited answer across multiple Knowledge Base documents and cross-check against verified memories.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "collection_id": { "type": "string" },
                    "path_prefix": { "type": "string", "description": "Optional directory/file path prefix filter." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 20 }
                },
                "required": ["query"]
            }),
        });
    }
    defs
}

fn def_schedule() -> ToolDefinition {
    ToolDefinition {
        name: "schedule".into(),
        description: "Add, list, or cancel future host-managed wake-ups (delay, run_at, or 5-field +08:00 cron).".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["add", "list", "cancel"] },
                "content": { "type": "string", "description": "Wake-up instruction (for 'add')." },
                "delay": {
                    "type": "object",
                    "description": "Relative delay (exclusive with run_at/cron).",
                    "properties": {
                        "amount": { "type": "integer", "minimum": 1 },
                        "unit": { "type": "string", "enum": ["second", "minute", "hour", "day"] }
                    },
                    "required": ["amount", "unit"]
                },
                "run_at": { "type": "string", "description": "RFC3339 or 'YYYY-MM-DD HH:MM' (+08:00)." },
                "cron": { "type": "string", "description": "5-field +08:00 cron." },
                "target": { "type": "string", "enum": ["main", "background"] },
                "capability": { "type": "string", "description": "Optional pack for target='background'." },
                "id": { "type": "string", "description": "Schedule ID (for 'cancel')." },
                "include_inactive": { "type": "boolean" }
            },
            "required": ["action"]
        }),
    }
}

pub(crate) fn def_session_open() -> ToolDefinition {
    ToolDefinition {
        name: "session_open".into(),
        description: "Open an isolated Context Fork sub-session (inherits bounded parent context + shared working memory; merges back cleanly via `branch_merge`). Background forks auto-merge/callback on finish.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "role": { "type": "string", "enum": ["research", "action", "forge", "general"], "description": "Optional Hub execution role profile (`research`: read-only 120s; `action`: workspace edit/bash/test 240s; `forge`: capability/MCP forge 180s; `general`: balanced 180s)." },
                "capability": { "type": "string", "description": "Pack or subset (e.g. 'coding[webapp-qa]')." },
                "goal": { "type": "string", "description": "Self-contained task spec with artifact paths." },
                "engine": { "type": "string", "description": "'api' (default; MUST remain 'api' for parallel sub-windows and API error retries — only use 'acp:<agent_id>' when the user explicitly requests that external CLI engine)." },
                "acp_mode": { "type": "string", "description": "ACP mode override." },
                "read_only": { "type": "boolean", "description": "ACP read-only mode." },
                "cwd": { "type": "string" },
                "model": { "type": "string" },
                "background": { "type": "boolean", "description": "Run async in background (default false)." },
                "callback": { "type": "boolean", "description": "Auto-callback / auto-merge parent on finish (default true)." },
                "keep_open": { "type": "boolean" },
                "worktree": { "type": "boolean", "description": "Isolate this Fork inside its own git worktree branch (OS sandbox locked to worktree; auto-cleaned if unchanged)." },
                "inherit_context": { "type": "boolean", "description": "Inherit parent bounded recent conversation turns, summary, and task shared memory facts into the Fork context (default true)." },
                "merge_mode": { "type": "string", "enum": ["silent", "report"], "description": "How branch results merge back on completion: 'silent' folds into parent context + shared memory without interrupting idle chat; 'report' wakes parent only if an idle briefing is needed (default 'silent' for Hub background forks)." },
                "timeout_secs": { "type": "integer", "minimum": 30, "maximum": 600, "description": "Execution budget in seconds before graceful timeout (defaults by role: research=120s, forge/general=180s, action=240s; max 600s)." },
                "dag_id": { "type": "string", "description": "Optional Main-Session DAG ID to bind this execution window to." },
                "dag_node_id": { "type": "string", "description": "Optional DAG node ID inside `dag_id` executed by this window." },
                "reuse_session_id": { "type": "string", "description": "Optional archived/closed Fork `session_id` (discovered via `session_status`) to reopen and continue a recent related subtask. Enforces entry-count & TTL bounds and falls back cleanly to a fresh Fork if ineligible." }
            },
            "required": ["goal"]
        }),
    }
}

pub(crate) fn def_session_status() -> ToolDefinition {
    ToolDefinition {
        name: "session_status".into(),
        description: "Get status/summary of a Fork (`session_id`) or list active and recent reusable archived Forks.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "session_id": { "type": "string" },
                "include_archived": { "type": "boolean", "description": "Include recent reusable archived Fork windows within TTL & size bounds (default true when `session_id` is omitted)." },
                "limit": { "type": "integer", "description": "Max archived reusable windows to list (default 10, max 30)." }
            }
        }),
    }
}

fn def_session_done() -> ToolDefinition {
    ToolDefinition {
        name: "session_done".into(),
        description: "Finish this Fork sub-session and return concise deliverable summary + artifact paths to parent.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "summary": { "type": "string" }
            },
            "required": ["summary"]
        }),
    }
}

fn def_branch_merge() -> ToolDefinition {
    ToolDefinition {
        name: "branch_merge".into(),
        description: "Squash-merge this context Fork back into the parent Hub session with structured summary, artifacts, shared facts, and status (closes the Fork cleanly).".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "summary": { "type": "string", "description": "Concise 2-6 sentence structured takeaway of what was discovered, changed, or verified." },
                "status": { "type": "string", "enum": ["done", "failed", "waiting_decision"], "description": "Branch outcome status (default 'done')." },
                "merge_mode": { "type": "string", "enum": ["silent", "report"], "description": "Optional merge delivery hint: 'report' triggers an idle parent briefing (always enforced on failure/waiting_decision or when the parent opened the fork with merge_mode='report'); 'silent' only folds quietly when the parent opened the fork in silent mode." },
                "artifacts": { "type": "array", "items": { "type": "string" }, "description": "Modified files, verified commands, endpoints, or output artifact paths." },
                "facts": {
                    "type": "array",
                    "description": "Structured key/value facts to merge into Hub shared working memory.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "key": { "type": "string" },
                            "value": { "type": "string" },
                            "task_id": { "type": "string" },
                            "confidence": { "type": "number" },
                            "durable": { "type": "boolean", "description": "Set true for long-lived decisions/pitfalls that should be evaluated for persistent MemoryStore promotion." }
                        },
                        "required": ["key", "value"]
                    }
                },
                "promote_memory": { "type": "boolean", "description": "Hint that one or more durable findings may justify persistent memory evaluation." }
            },
            "required": ["summary"]
        }),
    }
}

fn def_shared_memory() -> ToolDefinition {
    ToolDefinition {
        name: "shared_memory".into(),
        description: "Read or write structured facts in Hub task-scoped shared working memory across `main`, active Forks, and `brain-ops`.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["put", "get", "list", "delete"], "description": "Shared working memory operation." },
                "key": { "type": "string", "description": "Fact key (required for put/get/delete), e.g. 'target_file_range' or 'root_cause'." },
                "value": { "type": "string", "description": "Fact value (required for put)." },
                "task_id": { "type": "string", "description": "Optional task or DAG ID scope (default 'global')." },
                "confidence": { "type": "number", "description": "Confidence in 0.0..=1.0 (default 0.9)." },
                "durable": { "type": "boolean", "description": "Mark as durable architectural fact/lesson retained across ephemeral pruning (default false)." },
                "limit": { "type": "integer", "minimum": 1, "maximum": 100, "description": "Max entries returned by 'list' (default 30)." }
            },
            "required": ["action"]
        }),
    }
}

pub(crate) fn def_session_close() -> ToolDefinition {
    ToolDefinition {
        name: "session_close".into(),
        description: "Cancel and clean up a Fork sub-session, or soft-archive it (`archive: true`) for bounded later reuse.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "session_id": { "type": "string" },
                "archive": { "type": "boolean", "description": "When true, soft-archive the Fork (`SessionStatus::Closed`, preserving warm context for later `session_open(reuse_session_id=...)`) instead of removing the hot file." }
            },
            "required": ["session_id"]
        }),
    }
}

fn def_mcp_call() -> ToolDefinition {
    ToolDefinition {
        name: "mcp_call".into(),
        description: "Call external MCP servers (discover via list_servers/list_tools, execute via call_tool).".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["list_servers", "list_tools", "call_tool"] },
                "mcp_id": { "type": "string" },
                "tool_name": { "type": "string" },
                "arguments": { "type": "object" },
                "refresh": { "type": "boolean" },
                "timeout_sec": { "type": "integer", "minimum": 1, "maximum": 180 }
            },
            "required": ["action"]
        }),
    }
}

fn def_collab_send() -> ToolDefinition {
    ToolDefinition {
        name: "collab_send".into(),
        description: "Escalate to `intelligence-hub` or message authorized peer specialists (`list_peers` to inspect).".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["send", "list_peers"] },
                "to": { "type": "string", "description": "Target agent ID (e.g. 'intelligence-hub')." },
                "message": { "type": "string" },
                "session_mode": { "type": "string", "enum": ["isolated", "main"] },
                "background": { "type": "boolean" },
                "task_id": { "type": "string" },
                "capability": { "type": "string" }
            }
        }),
    }
}

fn def_capability_registry_for_policy(policy: RuntimePolicy) -> ToolDefinition {
    if !policy.allow_local_forge {
        return ToolDefinition {
            name: "capability_registry".into(),
            description: "Hub meta-tool (read-only): search, list, or inspect locally installed plugins, global skills, MCP servers, and expert blueprints.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["search", "list", "inspect"],
                        "description": "Read-only registry discovery (`search` returns compact top-K matches; `list` dumps full inventory; `inspect` reads full detail)."
                    },
                    "query": { "type": "string", "description": "Natural-language task or capability query for `search`." },
                    "kind": { "type": "string", "enum": ["all", "plugin", "skill", "blueprint"], "description": "Optional capability kind filter for `search`." },
                    "category": { "type": "string", "description": "Optional domain category filter for `search` (e.g. media, engineering, operations, office, life)." },
                    "limit": { "type": "integer", "description": "Maximum search hits to return (default 6, max 20)." },
                    "plugin_id": { "type": "string", "description": "Plugin ID to inspect." },
                    "skill_id": { "type": "string", "description": "Global skill ID when inspecting a shared skill." },
                    "blueprint_id": { "type": "string", "description": "Blueprint ID when inspecting a specialist blueprint." }
                },
                "required": ["action"]
            }),
        };
    }
    def_capability_registry()
}

fn def_capability_registry() -> ToolDefinition {
    ToolDefinition {
        name: "capability_registry".into(),
        description: "Hub meta-tool: search, list, or inspect plugins, global skills, MCP servers, and expert blueprints; save reusable agent blueprints.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["search", "list", "inspect", "save_blueprint"],
                    "description": "Registry operation (`search` for targeted top-K discovery, `list` for full inventory, `inspect` for detail, `save_blueprint` to persist)."
                },
                "query": { "type": "string", "description": "Natural-language task or capability query for `search`." },
                "kind": { "type": "string", "enum": ["all", "plugin", "skill", "blueprint"], "description": "Optional capability kind filter for `search`." },
                "limit": { "type": "integer", "description": "Maximum search hits to return (default 6, max 20)." },
                "plugin_id": { "type": "string", "description": "Plugin ID (e.g. 'browser', 'web', 'coding')." },
                "skill_id": { "type": "string", "description": "Global skill ID when inspecting a shared skill." },
                "blueprint_id": { "type": "string", "description": "Blueprint ID when inspecting or saving a specialist blueprint." },
                "name": { "type": "string", "description": "Human-readable name for the blueprint." },
                "version": { "type": "string", "description": "Semantic version (default '1.0.0')." },
                "category": {
                    "type": "string",
                    "enum": ["office", "media", "creative", "data", "engineering", "operations", "life", "meta"],
                    "description": "Canonical domain category (office=办公与文档, media=视频与音画, creative=视觉与写作, data=数据与科研, engineering=研发与工程, operations=运维与自动化, life=生活与跨端, meta=内核与自进化)."
                },
                "description": { "type": "string", "description": "Concise purpose statement." },
                "persona": { "type": "string", "description": "Optional legacy persona hint (prefer concise role guidance in `system_prompt`)." },
                "workflow": { "type": "string", "description": "Optional legacy workflow hint." },
                "plugins": { "type": "array", "items": { "type": "string" }, "description": "Blueprint mounted plugin IDs." },
                "extra_skills": { "type": "array", "items": { "type": "string" }, "description": "Blueprint optional extra skills." },
                "trigger": { "type": "string", "enum": ["event_only", "condition_probe", "proactive_pulse"], "description": "Blueprint trigger mode." },
                "owned_projects": { "type": "array", "items": { "type": "string" }, "description": "Blueprint default owned projects." },
                "model": { "type": "string", "description": "Optional blueprint model override." },
                "reasoning_effort": { "type": "string", "description": "Optional blueprint reasoning effort override." },
                "default_engine": { "type": "string", "description": "Optional blueprint default execution engine ('api' or 'acp:<agent_id>')." },
                "permission_mode": { "type": "string", "enum": ["read_only", "workspace_write"], "description": "Optional downward-only permission ceiling ('read_only' or 'workspace_write'; blueprints may never escalate to danger_full_access)." },
                "system_prompt": { "type": "string", "description": "Optional blueprint role-specific instructions (avoid repeating kernel defaults)." }
            },
            "required": ["action"]
        }),
    }
}

fn def_capability_forge_for_policy(policy: RuntimePolicy) -> ToolDefinition {
    if !policy.allow_local_forge {
        let transport_enum = if policy.allow_stdio_mcp_forge {
            json!(["stdio", "http"])
        } else {
            json!(["http"])
        };
        return ToolDefinition {
            name: "capability_forge".into(),
            description: "Hub meta-tool: connect local/private MCP servers (`connect_mcp`).".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["connect_mcp"],
                        "description": "Register a local/private declarative MCP server bridge."
                    },
                    "mcp_id": { "type": "string", "description": "Unique MCP server ID for `connect_mcp`." },
                    "description": { "type": "string", "description": "One-line description for the MCP server." },
                    "transport": { "type": "string", "enum": transport_enum, "description": "MCP transport for `connect_mcp`." },
                    "command": { "type": "string", "description": "Executable command for stdio MCP server." },
                    "args": { "type": "array", "items": { "type": "string" }, "description": "CLI arguments for stdio MCP server." },
                    "url": { "type": "string", "description": "Endpoint URL for HTTP MCP server." },
                    "env_keys": { "type": "array", "items": { "type": "string" }, "description": "Environment variable names required by the MCP server (names only, never raw secrets)." },
                    "enabled": { "type": "boolean", "description": "Whether the MCP server is enabled (default true)." }
                },
                "required": ["action"]
            }),
        };
    }
    def_capability_forge()
}

fn def_capability_forge() -> ToolDefinition {
    ToolDefinition {
        name: "capability_forge".into(),
        description: "Hub meta-tool: forge standard `SKILL.md` documents, write executable deterministic scripts (`scripts/`), generate sandboxed HTML sidebar UI plugins (`write_ui`), and register declarative MCP server bridges (`connect_mcp`).".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["write_skill", "write_script", "write_ui", "connect_mcp"],
                    "description": "Forge operation."
                },
                "plugin_id": { "type": "string", "description": "Target plugin ID (omit in `write_skill` to write a global shared skill; required for `write_ui`)." },
                "skill_id": { "type": "string", "description": "Target skill ID." },
                "name": { "type": "string", "description": "Display name for `SKILL.md` frontmatter." },
                "title": { "type": "string", "description": "Sidebar & app header display title for `write_ui`." },
                "category": { "type": "string", "description": "Plugin category slug for `write_ui` (e.g. engineering, operations, office, life)." },
                "icon": { "type": "string", "description": "Icon name or emoji for `write_ui` (e.g. folder-kanban, app-window)." },
                "accent_color": { "type": "string", "description": "Hex accent color for `write_ui` (e.g. #20744a)." },
                "show_in_sidebar": { "type": "boolean", "description": "Whether to pin `write_ui` plugin in left sidebar (default true)." },
                "bridge_scopes": { "type": "array", "items": { "type": "string" }, "description": "Granted `window.astmora` bridge scopes for `write_ui` (`storage`, `agents:read`, `queues:read`, `queues:write`, `board:read`, `events:emit`)." },
                "description": { "type": "string", "description": "One-line description for `SKILL.md`, `write_ui`, or MCP server." },
                "tools": { "type": "array", "items": { "type": "string" }, "description": "Tool names referenced by this skill." },
                "body": { "type": "string", "description": "Markdown body for `SKILL.md`." },
                "filename": { "type": "string", "description": "Script filename for `write_script` (e.g. 'probe.py') or UI asset path under `ui/` for `write_ui` (default 'index.html')." },
                "content": { "type": "string", "description": "Full script source code for `write_script` or HTML/CSS/JS source for `write_ui`." },
                "mcp_id": { "type": "string", "description": "Unique MCP server ID for `connect_mcp`." },
                "transport": { "type": "string", "enum": ["stdio", "http"], "description": "MCP transport for `connect_mcp`." },
                "command": { "type": "string", "description": "Executable command for stdio MCP server." },
                "args": { "type": "array", "items": { "type": "string" }, "description": "CLI arguments for stdio MCP server." },
                "url": { "type": "string", "description": "Endpoint URL for HTTP MCP server." },
                "env_keys": { "type": "array", "items": { "type": "string" }, "description": "Environment variable names required by the MCP server (names only, never raw secrets)." },
                "enabled": { "type": "boolean", "description": "Whether the MCP server is enabled (default true)." }
            },
            "required": ["action"]
        }),
    }
}

fn def_agent_foundry() -> ToolDefinition {
    ToolDefinition {
        name: "agent_foundry".into(),
        description: "Hub meta-tool: list/inspect agents, spawn new specialist agents (`create` or `create_from_blueprint`), incrementally sync an existing specialist with an upgraded blueprint (`sync_from_blueprint`), hot-patch plugins/skills without restart (`patch_capabilities`), update config (`update`), or retire derived agents with zero domain asset loss (`retire`).".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["list", "inspect", "create", "create_from_blueprint", "sync_from_blueprint", "patch_capabilities", "update", "retire"],
                    "description": "Foundry operation."
                },
                "agent_id": { "type": "string", "description": "Target specialist agent ID (slug like 'mijia-lead', 'video-producer')." },
                "blueprint_id": { "type": "string", "description": "Blueprint ID for `create_from_blueprint` or optional override for `sync_from_blueprint`." },
                "sync_prompt": { "type": "boolean", "description": "For `sync_from_blueprint`: also refresh the agent's `system_prompt` from the blueprint (default false to preserve custom role tuning)." },
                "name": { "type": "string", "description": "Display name." },
                "description": { "type": "string", "description": "Role summary." },
                "category": {
                    "type": "string",
                    "enum": ["office", "media", "creative", "data", "engineering", "operations", "life", "meta"],
                    "description": "Canonical domain category (office|media|creative|data|engineering|operations|life|meta). Auto-inferred from blueprint or plugins if omitted."
                },
                "persona": { "type": "string", "description": "Axis 1: persona (e.g. 'pragmatic_owner', 'warm_companion', 'skeptic_auditor')." },
                "workflow": { "type": "string", "description": "Axis 2: workflow cadence." },
                "extra_skills": { "type": "array", "items": { "type": "string" }, "description": "Additional fine-grained standalone skills." },
                "plugins": { "type": "array", "items": { "type": "string" }, "description": "Explicitly authorized plugin IDs (e.g. ['browser', 'web', 'product-experience'])." },
                "add_skills": { "type": "array", "items": { "type": "string" }, "description": "Extra skills to hot-add." },
                "remove_skills": { "type": "array", "items": { "type": "string" }, "description": "Extra skills to hot-remove." },
                "set_skills": { "type": "array", "items": { "type": "string" }, "description": "Replace entire `extra_skills` list." },
                "add_plugins": { "type": "array", "items": { "type": "string" }, "description": "Plugins to hot-add in `patch_capabilities` or `create_from_blueprint`." },
                "remove_plugins": { "type": "array", "items": { "type": "string" }, "description": "Plugins to hot-remove in `patch_capabilities`." },
                "set_plugins": { "type": "array", "items": { "type": "string" }, "description": "Replace entire `plugins` list in `patch_capabilities`." },
                "trigger": { "type": "string", "enum": ["event_only", "condition_probe", "proactive_pulse"], "description": "Axis 4: wakeup trigger mode (default 'event_only')." },
                "owned_projects": { "type": "array", "items": { "type": "string" }, "description": "Owned project/domain paths bound to this specialist." },
                "collab_peers": { "type": "array", "items": { "type": "string" }, "description": "Static direct collaboration peer allowlist." },
                "device_id": { "type": "string", "description": "Bound P2P remote device ID for file/shell tools (pass empty string '' to run on local host)." },
                "workspace": { "type": "string", "description": "Soft-default working directory on the bound device (pass empty string '' to clear)." },
                "model": { "type": "string", "description": "Optional model override." },
                "reasoning_effort": { "type": "string", "description": "Optional reasoning effort override." },
                "engine": { "type": "string", "description": "Optional default execution engine for main session: 'api' (default) or 'acp:<agent_id>' (e.g. 'acp:claude', 'acp:codex')." },
                "permission_mode": { "type": "string", "enum": ["read_only", "workspace_write"], "description": "Optional downward-only per-agent permission ceiling ('read_only' or 'workspace_write'; pass empty string in `update` to inherit host policy)." },
                "system_prompt": { "type": "string", "description": "Optional custom instructions." },
                "seed_memory": { "type": "string", "description": "Optional initial fact written to the new agent's hot `memory.md`." }
            },
            "required": ["action"]
        }),
    }
}

fn def_hub_orchestrate() -> ToolDefinition {
    ToolDefinition {
        name: "hub_orchestrate".into(),
        description: "Hub meta-tool: star-topology orchestration across derived specialists — delegate tasks synchronously or asynchronously (`delegate`), and manage task-scoped temporary direct collaboration links (`open_direct_link` / `close_direct_link` / `list_direct_links`).".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["delegate", "open_direct_link", "close_direct_link", "list_direct_links"],
                    "description": "Orchestration operation."
                },
                "target_agent_id": { "type": "string", "description": "Derived specialist agent ID for `delegate`." },
                "task": { "type": "string", "description": "Self-contained delegation objective and context for `delegate`." },
                "session_mode": { "type": "string", "enum": ["main", "back_brain", "isolated"], "description": "Run delegation on target's `back_brain` (`brain-ops`, direct-to-back-brain work execution without blocking front-brain human chat), `main` session (default), or an ephemeral `isolated` background session." },
                "background": { "type": "boolean", "description": "Run delegation asynchronously and route completion callback to `callback_session` (default false)." },
                "callback_session": { "type": "string", "enum": ["main", "brain-ops"], "description": "Target hub session to receive async delegation callback. Defaults to the caller session (`main` or `brain-ops`); specify `brain-ops` for silent ops telemetry." },
                "inherit_context": { "type": "boolean", "description": "Prepend bounded Hub parent context and shared working memory facts to the delegated task (default true when called from Hub main)." },
                "capability": { "type": "string", "description": "Optional single capability mounted when `session_mode='isolated'`." },
                "model": { "type": "string", "description": "Optional model override for the delegated turn." },
                "dag_id": { "type": "string", "description": "Optional Main-Session DAG ID to bind this delegated window to." },
                "dag_node_id": { "type": "string", "description": "Optional DAG node ID inside `dag_id` executed by this delegation." },
                "agent_a": { "type": "string", "description": "First agent ID for `open_direct_link`." },
                "agent_b": { "type": "string", "description": "Second agent ID for `open_direct_link`." },
                "task_id": { "type": "string", "description": "Shared task ID for `delegate`, `open_direct_link`, `close_direct_link`, or `list_direct_links`. When re-using a `del_*` delegation ID that is still running, the dispatcher rejects the twin dispatch unless `force` is set." },
                "force": { "type": "boolean", "default": false, "description": "For `delegate` only: explicitly take over a task_id that already has an active in-flight delegation (relay/merge semantics). Without this, an active delegation with the same task_id is rejected to prevent twin workers double-writing the same file domain." },
                "link_id": { "type": "string", "description": "Direct link ID for `close_direct_link`." },
                "reason": { "type": "string", "description": "Purpose of the direct collaboration link." },
                "ttl_minutes": { "type": "integer", "minimum": 1, "maximum": 43200, "description": "Optional expiry TTL in minutes for `open_direct_link`." },
                "agent_id": { "type": "string", "description": "Optional agent filter for `list_direct_links`." },
                "include_closed": { "type": "boolean", "description": "Include closed direct links in `list_direct_links` (default false)." }
            },
            "required": ["action"]
        }),
    }
}

fn def_hub_session_list() -> ToolDefinition {
    ToolDefinition {
        name: "hub_session_list".into(),
        description: "Inspect sessions across all agents (or a specific agent), returning entry count, estimated tokens, watermark_seq, usage_ratio, inflight compact status, and whether compaction is recommended. Sorted by updated_at (newest first) and paginated by `limit` (default 15, max 100); `total_sessions` carries the full count. `active_only=true` keeps only sessions that need attention (needs_compact or usage_ratio >= 0.5).".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "agent_id": { "type": "string", "description": "Optional agent ID filter; omit to inspect all agents." },
                "limit": { "type": "integer", "minimum": 1, "maximum": 100, "default": 15, "description": "Page size (newest first)." },
                "active_only": { "type": "boolean", "default": false, "description": "Only sessions needing attention (needs_compact or usage_ratio >= 0.5)." }
            }
        }),
    }
}

fn def_hub_task_list() -> ToolDefinition {
    ToolDefinition {
        name: "hub_task_list".into(),
        description: "List Hub background tasks (such as session_compact surgeries) filtered by status, kind, or target agent.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "status": { "type": "string", "enum": ["pending", "running", "completed", "failed"] },
                "kind": { "type": "string", "enum": ["session_compact", "general"] },
                "target_agent_id": { "type": "string" },
                "limit": { "type": "integer", "minimum": 1, "maximum": 100 }
            }
        }),
    }
}

fn def_hub_task_get() -> ToolDefinition {
    ToolDefinition {
        name: "hub_task_get".into(),
        description:
            "Fetch the full status, worker_session_id, and compaction result of a Hub task by ID."
                .into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "task_id": { "type": "string" }
            },
            "required": ["task_id"]
        }),
    }
}

fn def_hub_task_create() -> ToolDefinition {
    ToolDefinition {
        name: "hub_task_create".into(),
        description: "Create a Hub session_compact task for a target agent & session (passing session_id). The host immediately opens a dedicated compact session in intelligence-hub, runs non-blocking compaction, updates task status, and closes the compact session.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "target_agent_id": { "type": "string", "description": "Target agent ID (e.g. 'intelligence-hub')." },
                "target_session_id": { "type": "string", "description": "Target session ID (defaults to 'main')." },
                "keep_recent_entries": { "type": "integer", "minimum": 0, "maximum": 40, "description": "Optional number of most-recent hot entries to keep outside the compaction zone." },
                "reason": { "type": "string", "description": "Why this compaction task is being created." }
            },
            "required": ["target_agent_id"]
        }),
    }
}

fn def_hub_patrol_sessions() -> ToolDefinition {
    ToolDefinition {
        name: "hub_patrol_sessions".into(),
        description: "Patrol all active main sessions across every agent and automatically create & dispatch session_compact tasks for any session exceeding the soft threshold.".into(),
        parameters: json!({
            "type": "object",
            "properties": {}
        }),
    }
}

fn def_session_compact_inspect() -> ToolDefinition {
    ToolDefinition {
        name: "session_compact_inspect".into(),
        description: "Inspect the target session's history slice up to `watermark_seq`, its previous rolling summary, and current hot memory.md files.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "after_seq": { "type": "integer", "minimum": 0, "description": "Optional lower bound (exclusive). Defaults to 0." },
                "upto_seq": { "type": "integer", "minimum": 1, "description": "Optional upper bound (clamped to task watermark_seq)." }
            }
        }),
    }
}

fn def_session_compact_apply() -> ToolDefinition {
    ToolDefinition {
        name: "session_compact_apply".into(),
        description: "Atomically apply the 3-in-1 compaction patch to the target session (`<= watermark_seq` only): evict dead branches, fold valuable entries into a structured continuation summary, and optionally apply memory_ops.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "evict_seqs": {
                    "type": "array",
                    "items": { "type": "integer" },
                    "description": "Seq IDs (<= watermark_seq) to drop completely from hot context without entering the summary."
                },
                "fold_seqs": {
                    "type": "array",
                    "items": { "type": "integer" },
                    "description": "Seq IDs (<= watermark_seq) folded into the continuation summary."
                },
                "summary": {
                    "type": "string",
                    "description": "Structured continuation summary preserving active goals, settled decisions, key file paths, and open todos."
                },
                "memory_ops": {
                    "type": "array",
                    "description": "Optional list of memory updates: {op:'write', scope, kind, tier, content} or {op:'replace_hot', scope, content}.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "op": { "type": "string", "enum": ["write", "replace_hot"] },
                            "scope": { "type": "string" },
                            "kind": { "type": "string", "enum": ["fact", "rule", "todo"] },
                            "tier": { "type": "string", "enum": ["hot", "archive"] },
                            "content": { "type": "string" }
                        },
                        "required": ["op", "scope", "content"]
                    }
                },
                "note": { "type": "string", "description": "One-sentence compaction audit note." }
            },
            "required": ["evict_seqs", "fold_seqs", "summary"]
        }),
    }
}

#[cfg(test)]
mod kv_prefix_invariance_tests {
    use super::*;

    fn profile(include_credential: bool, has_mcp: bool, activated: &[&str]) -> ToolAssemblyProfile {
        ToolAssemblyProfile {
            kind: SessionKind::Main,
            is_hub: false,
            hub_brain: None,
            hub_fork_role: None,
            allow_fork: true,
            has_mcp_servers: has_mcp,
            allow_direct_exec: true,
            policy: RuntimePolicy::standalone(),
            include_web_tools: false,
            include_browser_tools: false,
            include_credential_tool: include_credential,
            include_pty_tool: false,
            include_memory_tools: false,
            include_orchestration_tools: false,
            include_activate_tools: true,
            activated_groups_order: activated.iter().map(|s| s.to_string()).collect(),
            bash_include_credentials: include_credential,
        }
    }

    fn names(defs: &[ToolDefinition]) -> Vec<&str> {
        defs.iter().map(|t| t.name.as_str()).collect()
    }

    /// B1: a baseline `credential` group must keep its Round-0 slot; activating `web` later
    /// appends `web_search`/`web_fetch` strictly AFTER the baseline fixture `mcp_call`.
    #[test]
    fn activated_web_group_appends_after_mcp_call_without_shifting_baseline_prefix() {
        let before = tool_definitions_for_profile(&profile(true, true, &[]));
        let mut after_p = profile(true, true, &["web"]);
        after_p.include_web_tools = true;
        let after = tool_definitions_for_profile(&after_p);
        let n = before.len();
        assert!(
            names(&after).contains(&"web_search"),
            "activated web group must be mounted"
        );
        assert_eq!(
            &after[..n],
            &before[..],
            "activating a group must keep the entire Round-0 tool prefix structurally identical"
        );
        let pos = |n_: &str| after.iter().position(|t| t.name == n_).unwrap();
        assert!(
            pos("mcp_call") < pos("web_search") && pos("mcp_call") < pos("web_fetch"),
            "web tools must land after mcp_call: {:?}",
            names(&after)
        );
        assert!(
            pos("credential") < pos("mcp_call"),
            "baseline credential group must stay before mcp_call"
        );
    }

    /// B2: with an empty vault the `bash` schema (no `credentials` prop) must stay byte-identical
    /// after a mid-session `credential` activation; `credential` itself is appended at the tail.
    #[test]
    fn activating_credential_keeps_bash_schema_byte_identical_when_vault_is_empty() {
        let before = tool_definitions_for_profile(&profile(false, false, &[]));
        let mut after_p = profile(false, false, &["credential"]);
        after_p.include_credential_tool = true; // assemble flips this flag on activation
        let after = tool_definitions_for_profile(&after_p);
        let n = before.len();
        assert_eq!(
            &after[..n],
            &before[..],
            "prefix must stay structurally identical"
        );
        let bash_before = before.iter().find(|t| t.name == "bash").unwrap();
        let bash_after = after.iter().find(|t| t.name == "bash").unwrap();
        assert_eq!(
            serde_json::to_string(&bash_before.parameters).unwrap(),
            serde_json::to_string(&bash_after.parameters).unwrap(),
            "bash schema must be byte-identical after credential activation"
        );
        assert!(
            bash_after.parameters["properties"]
                .get("credentials")
                .is_none(),
            "empty-vault bash must still omit credentials"
        );
        assert_eq!(after.last().unwrap().name, "credential");
    }

    #[test]
    fn hub_background_profile_exposes_strategic_autonomy_tools() {
        let mut p = profile(false, false, &[]);
        p.kind = SessionKind::Background;
        p.is_hub = true;
        p.allow_direct_exec = false;
        p.include_orchestration_tools = true;
        p.include_web_tools = true;
        p.include_memory_tools = true;
        let defs = tool_definitions_for_profile(&p);
        let tool_names = names(&defs);
        for expected in [
            "schedule",
            "dag_board",
            "session_open",
            "hub_orchestrate",
            "capability_forge",
            "agent_foundry",
            "web_search",
            "memory_write",
        ] {
            assert!(
                tool_names.contains(&expected),
                "hub background profile missing `{expected}`: {tool_names:?}"
            );
        }
    }
}
