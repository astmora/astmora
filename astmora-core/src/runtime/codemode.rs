//! Sandboxed pure-Rust QuickJS `codemode` batch orchestration engine.
//!
//! Lets the agent write concise JavaScript that orchestrates multiple workspace tools (`read`,
//! `glob`, `grep`, `symbols`, `bash`, `write`, `edit`, `apply_patch`, plus parallel `tools.batch`)
//! and filters/aggregates large results inside a locked-down QuickJS sandbox BEFORE returning only
//! the distilled summary to the LLM context.
//!
//! Security & containment guarantees:
//! - Zero direct OS, filesystem, process, or network APIs inside QuickJS.
//! - Hard memory limit (64 MiB), stack limit (2 MiB), max sub-tool calls (64), and wall-clock
//!   interrupt handler (`timeout_ms`, default 30s, max 120s) + session cancel propagation.
//! - Every `tools.*` invocation routes strictly through Astmora's `SecurityPolicy`, OS Landlock/
//!   Seatbelt sandbox, session `allowed_tools`, `CheckpointStore`, and AST/LSP diagnostics.

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use rquickjs::{Context as JsContext, Function, Runtime as JsRuntime};
use serde_json::{json, Value};
use tokio::sync::watch;

use super::tools::ToolExecutionOutput;

const JS_MEMORY_LIMIT_BYTES: usize = 64 * 1024 * 1024;
const JS_STACK_LIMIT_BYTES: usize = 2 * 1024 * 1024;
const DEFAULT_TIMEOUT_MS: u64 = 30_000;
const MAX_TIMEOUT_MS: u64 = 120_000;
const DEFAULT_MAX_OUTPUT_CHARS: usize = 20_000;
const MAX_OUTPUT_CHARS_CAP: usize = 64_000;
const MAX_SUBTOOL_CALLS: usize = 64;
const MAX_STORE_SESSION_BYTES: usize = 512 * 1024;

/// Per-session persistent key-value store backing `store(key, val)` / `load(key)` across
/// multiple `codemode` invocations within the same session.
#[derive(Clone, Default)]
pub struct CodemodeStore {
    sessions: Arc<Mutex<HashMap<String, HashMap<String, Value>>>>,
}

impl CodemodeStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn load(&self, session_key: &str, key: &str) -> Option<Value> {
        let guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        guard.get(session_key)?.get(key).cloned()
    }

    pub fn store(&self, session_key: &str, key: &str, value: Option<Value>) -> Result<(), String> {
        let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let map = guard.entry(session_key.to_owned()).or_default();
        match value {
            None => {
                map.remove(key);
                Ok(())
            }
            Some(v) => {
                let serialized = serde_json::to_string(&v).map_err(|e| e.to_string())?;
                let existing_bytes: usize = map
                    .iter()
                    .filter(|(k, _)| k.as_str() != key)
                    .map(|(k, val)| k.len() + val.to_string().len())
                    .sum();
                if existing_bytes + key.len() + serialized.len() > MAX_STORE_SESSION_BYTES {
                    return Err(format!(
                        "codemode store exceeds {MAX_STORE_SESSION_BYTES} byte session budget"
                    ));
                }
                map.insert(key.to_owned(), v);
                Ok(())
            }
        }
    }
}

/// Callback invoked by the QuickJS sandbox to run a single authorized Astmora sub-tool.
pub type SubtoolExecutor = Arc<dyn Fn(&str, Value) -> ToolExecutionOutput + Send + Sync>;

/// Callback invoked by `tools.batch([...])` to execute multiple read-only calls concurrently.
pub type BatchSubtoolExecutor =
    Arc<dyn Fn(Vec<(String, Value)>) -> Vec<ToolExecutionOutput> + Send + Sync>;

/// Result summary emitted by a `codemode` execution, including touched paths for checkpoints/prune.
pub struct CodemodeOutcome {
    pub output: ToolExecutionOutput,
    pub mutated_paths: Vec<String>,
    pub ran_bash: bool,
    pub saw_diagnostics_error: bool,
}

const JS_BOOTSTRAP_PREAMBLE: &str = r#"
const __outputs = [];
const __console_lines = [];

function __stringify(v) {
  if (typeof v === 'string') return v;
  if (v === undefined) return 'undefined';
  try { return JSON.stringify(v, null, 2); } catch (_) { return String(v); }
}

globalThis.text = function(v) {
  __outputs.push(__stringify(v));
};

globalThis.console = {
  log: (...args) => __console_lines.push(args.map(__stringify).join(' ')),
  info: (...args) => __console_lines.push(args.map(__stringify).join(' ')),
  warn: (...args) => __console_lines.push('[warn] ' + args.map(__stringify).join(' ')),
  error: (...args) => __console_lines.push('[error] ' + args.map(__stringify).join(' ')),
  debug: (...args) => __console_lines.push('[debug] ' + args.map(__stringify).join(' ')),
};

globalThis.store = function(key, val) {
  const payload = val === undefined ? '__UNDEFINED__' : JSON.stringify(val);
  const res = JSON.parse(__astmora_store(String(key), payload));
  if (!res.ok) throw new Error(res.error || 'store failed');
};

globalThis.load = function(key) {
  const raw = __astmora_load(String(key));
  if (raw === '__UNDEFINED__') return undefined;
  return JSON.parse(raw);
};

function __invokeTool(name, args) {
  const raw = __astmora_call_tool(name, JSON.stringify(args || {}));
  let parsed;
  try { parsed = JSON.parse(raw); } catch (_) { return { ok: true, content: raw }; }
  if (parsed && parsed.__codemode_fatal_error) {
    throw new Error(parsed.__codemode_fatal_error);
  }
  return parsed;
}

const __toolNames = ['read', 'glob', 'grep', 'symbols', 'bash', 'write', 'edit', 'apply_patch'];
globalThis.tools = {};
for (const name of __toolNames) {
  globalThis.tools[name] = (args) => __invokeTool(name, args);
}
// Case-insensitive aliases for models trained on other harnesses (e.g. tools.Bash / tools.Read)
globalThis.tools.Read = globalThis.tools.read;
globalThis.tools.Glob = globalThis.tools.glob;
globalThis.tools.Grep = globalThis.tools.grep;
globalThis.tools.Symbols = globalThis.tools.symbols;
globalThis.tools.Bash = globalThis.tools.bash;
globalThis.tools.Write = globalThis.tools.write;
globalThis.tools.Edit = globalThis.tools.edit;
globalThis.tools.ApplyPatch = globalThis.tools.apply_patch;

globalThis.tools.batch = function(calls) {
  if (!Array.isArray(calls)) throw new Error('tools.batch expects an array of {tool, args}');
  const raw = __astmora_batch_tools(JSON.stringify(calls));
  const parsed = JSON.parse(raw);
  if (parsed && parsed.__codemode_fatal_error) {
    throw new Error(parsed.__codemode_fatal_error);
  }
  return parsed;
};
"#;

/// Execute a sandboxed JavaScript `codemode` script synchronously inside a dedicated worker thread.
pub async fn execute_codemode(
    args: &Value,
    session_key: String,
    store: CodemodeStore,
    exec_single: SubtoolExecutor,
    exec_batch: BatchSubtoolExecutor,
    cancel_rx: watch::Receiver<bool>,
) -> CodemodeOutcome {
    let raw_code = args
        .get("code")
        .or_else(|| args.get("script"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if raw_code.trim().is_empty() {
        return CodemodeOutcome {
            output: ToolExecutionOutput::err("missing required parameter: code"),
            mutated_paths: Vec::new(),
            ran_bash: false,
            saw_diagnostics_error: false,
        };
    }

    let (code_body, opt_timeout, opt_max_chars) = parse_options_header(raw_code);
    let timeout_ms = args
        .get("timeout_ms")
        .and_then(Value::as_u64)
        .or(opt_timeout)
        .unwrap_or(DEFAULT_TIMEOUT_MS)
        .clamp(500, MAX_TIMEOUT_MS);
    let max_output_chars = args
        .get("max_output_chars")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .or(opt_max_chars)
        .unwrap_or(DEFAULT_MAX_OUTPUT_CHARS)
        .clamp(1000, MAX_OUTPUT_CHARS_CAP);

    let code_owned = code_body.to_owned();
    tokio::task::spawn_blocking(move || {
        run_codemode_blocking(
            &code_owned,
            &session_key,
            store,
            exec_single,
            exec_batch,
            Duration::from_millis(timeout_ms),
            max_output_chars,
            cancel_rx,
        )
    })
    .await
    .unwrap_or_else(|e| CodemodeOutcome {
        output: ToolExecutionOutput::err(format!("codemode worker panicked: {e}")),
        mutated_paths: Vec::new(),
        ran_bash: false,
        saw_diagnostics_error: false,
    })
}

fn parse_options_header(code: &str) -> (&str, Option<u64>, Option<usize>) {
    let mut lines = code.splitn(2, '\n');
    let first = lines.next().unwrap_or("").trim();
    if let Some(rest_json) = first.strip_prefix("// @options:") {
        if let Ok(val) = serde_json::from_str::<Value>(rest_json.trim()) {
            let timeout = val.get("timeout_ms").and_then(Value::as_u64);
            let max_chars = val
                .get("max_output_chars")
                .and_then(Value::as_u64)
                .map(|n| n as usize)
                .or_else(|| {
                    val.get("max_output_tokens")
                        .and_then(Value::as_u64)
                        .map(|t| (t as usize).saturating_mul(4))
                });
            let body = lines.next().unwrap_or("");
            return (body, timeout, max_chars);
        }
    }
    (code, None, None)
}

#[allow(clippy::too_many_arguments)]
fn run_codemode_blocking(
    code: &str,
    session_key: &str,
    store: CodemodeStore,
    exec_single: SubtoolExecutor,
    exec_batch: BatchSubtoolExecutor,
    timeout: Duration,
    max_output_chars: usize,
    cancel_rx: watch::Receiver<bool>,
) -> CodemodeOutcome {
    let started = Instant::now();
    let deadline = started + timeout;
    let timed_out = Arc::new(AtomicBool::new(false));
    let cancelled = Arc::new(AtomicBool::new(false));
    let call_count = Arc::new(AtomicUsize::new(0));
    let mutated_paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let ran_bash = Arc::new(AtomicBool::new(false));
    let saw_diag_err = Arc::new(AtomicBool::new(false));

    let rt = match JsRuntime::new() {
        Ok(rt) => rt,
        Err(e) => {
            return CodemodeOutcome {
                output: ToolExecutionOutput::err(format!("failed to initialize QuickJS: {e}")),
                mutated_paths: Vec::new(),
                ran_bash: false,
                saw_diagnostics_error: false,
            };
        }
    };
    rt.set_memory_limit(JS_MEMORY_LIMIT_BYTES);
    rt.set_max_stack_size(JS_STACK_LIMIT_BYTES);

    let int_timed_out = Arc::clone(&timed_out);
    let int_cancelled = Arc::clone(&cancelled);
    let int_cancel_rx = cancel_rx.clone();
    rt.set_interrupt_handler(Some(Box::new(move || {
        if *int_cancel_rx.borrow() {
            int_cancelled.store(true, Ordering::Relaxed);
            return true;
        }
        if Instant::now() >= deadline {
            int_timed_out.store(true, Ordering::Relaxed);
            return true;
        }
        false
    })));

    let js_ctx = match JsContext::full(&rt) {
        Ok(c) => c,
        Err(e) => {
            return CodemodeOutcome {
                output: ToolExecutionOutput::err(format!("failed to create QuickJS context: {e}")),
                mutated_paths: Vec::new(),
                ran_bash: false,
                saw_diagnostics_error: false,
            };
        }
    };

    let (ok, output_text, console_text, err_msg) = js_ctx.with(|ctx| {
        let globals = ctx.globals();

        // Register single tool bridge
        let s_exec = Arc::clone(&exec_single);
        let s_calls = Arc::clone(&call_count);
        let s_mutated = Arc::clone(&mutated_paths);
        let s_bash = Arc::clone(&ran_bash);
        let s_diag = Arc::clone(&saw_diag_err);
        let call_fn = Function::new(ctx.clone(), move |name: String, args_json: String| -> String {
            let n = s_calls.fetch_add(1, Ordering::Relaxed) + 1;
            if n > MAX_SUBTOOL_CALLS {
                return json!({
                    "__codemode_fatal_error": format!("exceeded maximum {MAX_SUBTOOL_CALLS} tool calls per codemode script")
                })
                .to_string();
            }
            let args: Value = match serde_json::from_str::<Value>(&args_json) {
                Ok(v) if v.is_object() => v,
                _ => json!({}),
            };
            let out = (s_exec)(&name, args);
            record_subtool_side_effects(&name, &out, &s_mutated, &s_bash, &s_diag);
            tool_output_to_js_json(&out)
        });
        let Ok(call_fn) = call_fn else {
            return (false, String::new(), String::new(), Some("failed registering __astmora_call_tool".to_owned()));
        };
        if globals.set("__astmora_call_tool", call_fn).is_err() {
            return (false, String::new(), String::new(), Some("failed setting __astmora_call_tool".to_owned()));
        }

        // Register parallel batch bridge
        let b_exec = Arc::clone(&exec_batch);
        let b_calls = Arc::clone(&call_count);
        let b_mutated = Arc::clone(&mutated_paths);
        let b_bash = Arc::clone(&ran_bash);
        let b_diag = Arc::clone(&saw_diag_err);
        let batch_fn = Function::new(ctx.clone(), move |calls_json: String| -> String {
            let items: Vec<Value> = match serde_json::from_str(&calls_json) {
                Ok(Value::Array(arr)) => arr,
                _ => {
                    return json!({"__codemode_fatal_error": "tools.batch requires an array of {tool, args}"}).to_string();
                }
            };
            let prev = b_calls.fetch_add(items.len(), Ordering::Relaxed);
            if prev + items.len() > MAX_SUBTOOL_CALLS {
                return json!({
                    "__codemode_fatal_error": format!("exceeded maximum {MAX_SUBTOOL_CALLS} tool calls per codemode script")
                })
                .to_string();
            }
            let parsed_calls: Vec<(String, Value)> = items
                .into_iter()
                .map(|item| {
                    let tool = item
                        .get("tool")
                        .or_else(|| item.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let args = item
                        .get("args")
                        .or_else(|| item.get("arguments"))
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    (tool, args)
                })
                .collect();
            let names: Vec<String> = parsed_calls.iter().map(|(n, _)| n.clone()).collect();
            let outputs = (b_exec)(parsed_calls);
            let mut results = Vec::with_capacity(outputs.len());
            for (name, out) in names.iter().zip(outputs.iter()) {
                record_subtool_side_effects(name, out, &b_mutated, &b_bash, &b_diag);
                let parsed: Value = serde_json::from_str(&tool_output_to_js_json(out))
                    .unwrap_or_else(|_| json!({ "ok": out.ok, "content": out.content }));
                results.push(parsed);
            }
            serde_json::to_string(&results).unwrap_or_else(|_| "[]".to_owned())
        });
        let Ok(batch_fn) = batch_fn else {
            return (false, String::new(), String::new(), Some("failed registering __astmora_batch_tools".to_owned()));
        };
        if globals.set("__astmora_batch_tools", batch_fn).is_err() {
            return (false, String::new(), String::new(), Some("failed setting __astmora_batch_tools".to_owned()));
        }

        // Register session KV store
        let st_store = store.clone();
        let st_key = session_key.to_owned();
        let store_fn = Function::new(ctx.clone(), move |k: String, payload: String| -> String {
            let val_opt = if payload == "__UNDEFINED__" {
                None
            } else {
                match serde_json::from_str::<Value>(&payload) {
                    Ok(v) => Some(v),
                    Err(e) => return json!({ "ok": false, "error": e.to_string() }).to_string(),
                }
            };
            match st_store.store(&st_key, &k, val_opt) {
                Ok(()) => json!({ "ok": true }).to_string(),
                Err(e) => json!({ "ok": false, "error": e }).to_string(),
            }
        });
        if let Ok(f) = store_fn {
            let _ = globals.set("__astmora_store", f);
        }

        let ld_store = store.clone();
        let ld_key = session_key.to_owned();
        let load_fn = Function::new(ctx.clone(), move |k: String| -> String {
            match ld_store.load(&ld_key, &k) {
                Some(v) => serde_json::to_string(&v).unwrap_or_else(|_| "__UNDEFINED__".to_owned()),
                None => "__UNDEFINED__".to_owned(),
            }
        });
        if let Ok(f) = load_fn {
            let _ = globals.set("__astmora_load", f);
        }

        // Load bootstrap globals
        if let Err(e) = ctx.eval::<(), _>(JS_BOOTSTRAP_PREAMBLE) {
            return (false, String::new(), String::new(), Some(format!("bootstrap failed: {e}")));
        }

        // Wrap user code in an async IIFE so both top-level `return` and `await` work naturally.
        let wrapped = format!(
            "globalThis.__cm_done = false;\n\
             globalThis.__cm_err = null;\n\
             (async () => {{\n{code}\n}})().then((v) => {{\n\
               if (v !== undefined) globalThis.text(v);\n\
               globalThis.__cm_done = true;\n\
             }}, (e) => {{\n\
               const m = (e && e.message) ? ((e.name || 'Error') + ': ' + e.message) : String(e); const s = (e && e.stack) ? String(e.stack) : ''; const nl = String.fromCharCode(10); globalThis.__cm_err = s ? (m + nl + s) : m;\n\
               globalThis.__cm_done = true;\n\
             }});"
        );

        let eval_res = ctx.eval::<(), _>(wrapped);
        if let Err(err) = eval_res {
            let msg = format_js_exception(&ctx, err, &timed_out, &cancelled, timeout);
            let (out_s, con_s) = read_captured_js_outputs(&ctx);
            return (false, out_s, con_s, Some(msg));
        }

        // Drain QuickJS promise microtask queue cleanly until resolved or interrupted.
        let mut job_err: Option<String> = None;
        if let Err(err) = ctx.drain_jobs() {
            if !timed_out.load(Ordering::Relaxed) && !cancelled.load(Ordering::Relaxed) {
                job_err = Some(format!("JavaScript job error: {err:?}"));
            }
        }
        if timed_out.load(Ordering::Relaxed) {
            job_err = Some(format!(
                "codemode script timed out after {}ms",
                timeout.as_millis()
            ));
        } else if cancelled.load(Ordering::Relaxed) {
            job_err = Some("codemode script cancelled".to_owned());
        } else if job_err.is_none() {
            if let Ok(Some(err_str)) = ctx.eval::<Option<String>, _>("globalThis.__cm_err") {
                if !err_str.trim().is_empty() {
                    job_err = Some(err_str);
                }
            }
        }

        let (out_s, con_s) = read_captured_js_outputs(&ctx);
        if let Some(err) = job_err {
            (false, out_s, con_s, Some(err))
        } else {
            (true, out_s, con_s, None)
        }
    });

    let wall_ms = started.elapsed().as_millis() as u64;
    let total_calls = call_count.load(Ordering::Relaxed);
    let paths = std::mem::take(&mut *mutated_paths.lock().unwrap_or_else(|e| e.into_inner()));
    let mut spill_path: Option<String> = None;

    let final_output = if output_text.len() > max_output_chars {
        let dir = std::env::temp_dir().join("astmora-exec-logs");
        let _ = std::fs::create_dir_all(&dir);
        let id = &uuid::Uuid::new_v4().simple().to_string()[..8];
        let p = dir.join(format!("codemode-{id}.log"));
        if std::fs::write(&p, &output_text).is_ok() {
            spill_path = Some(p.display().to_string());
        }
        let head_len = max_output_chars / 2;
        let tail_len = max_output_chars - head_len;
        let head = truncate_utf8_prefix(&output_text, head_len);
        let tail = truncate_utf8_suffix(&output_text, tail_len);
        format!(
            "{head}\n\n... [truncated {} chars; full output saved to {}] ...\n\n{tail}",
            output_text.len().saturating_sub(head.len() + tail.len()),
            spill_path.as_deref().unwrap_or("(unavailable)")
        )
    } else {
        output_text
    };

    let mut payload = json!({
        "ok": ok,
        "wall_ms": wall_ms,
        "tool_calls": total_calls,
        "output": final_output,
    });
    if !console_text.is_empty() {
        let con_trunc = if console_text.len() > 4000 {
            format!("{}...[truncated]", truncate_utf8_prefix(&console_text, 4000))
        } else {
            console_text
        };
        payload["console_output"] = json!(con_trunc);
    }
    if let Some(sp) = &spill_path {
        payload["full_output_path"] = json!(sp);
    }
    if let Some(err) = err_msg {
        payload["error"] = json!(err);
    }

    let single_path = if paths.len() == 1 {
        Some(paths[0].clone())
    } else {
        None
    };

    CodemodeOutcome {
        output: ToolExecutionOutput {
            ok,
            content: payload.to_string(),
            images: Vec::new(),
            tool_path: single_path,
            tool_paths: paths.clone(),
            fork_done_summary: None,
            compact_applied: None,
            error_code: None,
            spilled_path: spill_path,
        },
        mutated_paths: paths,
        ran_bash: ran_bash.load(Ordering::Relaxed),
        saw_diagnostics_error: saw_diag_err.load(Ordering::Relaxed),
    }
}

fn read_captured_js_outputs(ctx: &rquickjs::Ctx<'_>) -> (String, String) {
    let out = ctx
        .eval::<String, _>("__outputs.join('\\n')")
        .unwrap_or_default();
    let con = ctx
        .eval::<String, _>("__console_lines.join('\\n')")
        .unwrap_or_default();
    (out, con)
}

fn format_js_exception(
    ctx: &rquickjs::Ctx<'_>,
    err: rquickjs::Error,
    timed_out: &AtomicBool,
    cancelled: &AtomicBool,
    timeout: Duration,
) -> String {
    if timed_out.load(Ordering::Relaxed) {
        return format!("codemode script timed out after {}ms", timeout.as_millis());
    }
    if cancelled.load(Ordering::Relaxed) {
        return "codemode script cancelled".to_owned();
    }
    if let rquickjs::Error::Exception = err {
        let caught = ctx.catch();
        if let Some(exc) = caught.as_exception() {
            // rquickjs Exception exposes only message()/stack(); the error name lives on the
            // caught value itself, so read it there rather than inventing an Exception::name().
            let name = caught
                .as_object()
                .and_then(|o| o.get::<_, Option<String>>("name").ok().flatten())
                .unwrap_or_default();
            let msg = exc.message().unwrap_or_default();
            let stack = exc.stack().unwrap_or_default();
            let head = match (name.trim().is_empty(), msg.trim().is_empty()) {
                (false, false) => format!("{name}: {msg}"),
                (false, true) => name,
                (true, false) => msg,
                (true, true) => String::new(),
            };
            if !stack.trim().is_empty() {
                return if head.is_empty() {
                    format!("JavaScript exception\n{stack}")
                } else {
                    format!("{head}\n{stack}")
                };
            }
            if !head.is_empty() {
                return head;
            }
        }
        return format!("JavaScript exception: {caught:?}");
    }
    err.to_string()
}

fn tool_output_to_js_json(out: &ToolExecutionOutput) -> String {
    if let Ok(mut val) = serde_json::from_str::<Value>(&out.content) {
        if let Some(obj) = val.as_object_mut() {
            obj.entry("ok".to_owned()).or_insert_with(|| json!(out.ok));
            if let Ok(s) = serde_json::to_string(&val) {
                return s;
            }
        }
    }
    json!({
        "ok": out.ok,
        "content": out.content,
    })
    .to_string()
}

fn record_subtool_side_effects(
    name: &str,
    out: &ToolExecutionOutput,
    mutated_paths: &Mutex<Vec<String>>,
    ran_bash: &AtomicBool,
    saw_diag_err: &AtomicBool,
) {
    if name == "bash" {
        ran_bash.store(true, Ordering::Relaxed);
    }
    if out.ok && matches!(name, "write" | "edit" | "apply_patch") {
        let mut guard = mutated_paths.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(p) = &out.tool_path {
            if !guard.contains(p) {
                guard.push(p.clone());
            }
        }
        for p in &out.tool_paths {
            if !guard.contains(p) {
                guard.push(p.clone());
            }
        }
        if let Ok(val) = serde_json::from_str::<Value>(&out.content) {
            if val
                .get("diagnostics")
                .and_then(Value::as_array)
                .is_some_and(|arr| {
                    arr.iter()
                        .any(|d| d.get("severity").and_then(Value::as_str) == Some("error"))
                })
            {
                saw_diag_err.store(true, Ordering::Relaxed);
            }
        }
    }
}

fn truncate_utf8_prefix(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut cut = max_bytes;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    &s[..cut]
}

fn truncate_utf8_suffix(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut start = s.len() - max_bytes;
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn codemode_runs_js_batch_filter_store_and_enforces_timeout() {
        let store = CodemodeStore::new();
        let (_tx, rx) = watch::channel(false);

        let single: SubtoolExecutor = Arc::new(|name, args| match name {
            "read" => ToolExecutionOutput::ok_json(json!({
                "ok": true,
                "path": args["path"],
                "content": "L1: alpha\nL2: target_needle\nL3: omega\n"
            })),
            _ => ToolExecutionOutput::err(format!("unexpected {name}")),
        });
        let batch: BatchSubtoolExecutor = Arc::new(|calls| {
            calls
                .into_iter()
                .map(|(_name, args)| {
                    ToolExecutionOutput::ok_json(json!({
                        "ok": true,
                        "path": args["path"],
                        "content": format!("file={}", args["path"].as_str().unwrap_or(""))
                    }))
                })
                .collect()
        });

        let outcome = execute_codemode(
            &json!({
                "code": r#"
                    const r = await tools.read({ path: "a.rs" });
                    const hits = r.content.split('\n').filter(l => l.includes('needle'));
                    const batchRes = tools.batch([
                      { tool: "read", args: { path: "b.rs" } },
                      { tool: "read", args: { path: "c.rs" } },
                    ]);
                    store("last_count", batchRes.length);
                    return { hits, batchCount: load("last_count"), paths: batchRes.map(x => x.path) };
                "#
            }),
            "sess-1".into(),
            store.clone(),
            Arc::clone(&single),
            Arc::clone(&batch),
            rx.clone(),
        )
        .await;

        assert!(outcome.output.ok, "codemode failed: {}", outcome.output.content);
        let parsed: Value = serde_json::from_str(&outcome.output.content).unwrap();
        assert_eq!(parsed["tool_calls"].as_u64(), Some(3));
        let out_str = parsed["output"].as_str().unwrap();
        assert!(out_str.contains("target_needle"));
        assert!(out_str.contains("b.rs"));
        assert_eq!(store.load("sess-1", "last_count"), Some(json!(2)));

        // Verify infinite loop is cleanly interrupted by QuickJS timeout handler.
        let loop_outcome = execute_codemode(
            &json!({
                "code": "while (true) {}",
                "timeout_ms": 500
            }),
            "sess-1".into(),
            store,
            single,
            batch,
            rx,
        )
        .await;
        assert!(!loop_outcome.output.ok);
        assert!(loop_outcome.output.content.contains("timed out"));
    }

    async fn failing_codemode_content(code: &str) -> String {
        let store = CodemodeStore::new();
        let (_tx, rx) = watch::channel(false);
        let single: SubtoolExecutor = Arc::new(|name, _args| {
            ToolExecutionOutput::err(format!("unexpected {name}"))
        });
        let batch: BatchSubtoolExecutor = Arc::new(|_calls| Vec::new());
        let outcome = execute_codemode(
            &json!({"code": code}),
            "sess-err".into(),
            store,
            single,
            batch,
            rx,
        )
        .await;
        assert!(!outcome.output.ok, "expected failure, got: {}", outcome.output.content);
        outcome.output.content
    }

    /// Runtime rejections must keep `<Name>: <message>` ahead of the stack. QuickJS stacks omit
    /// both, so a stack-only envelope leaves the model with bare frames like `at matchAll (native)`.
    #[tokio::test]
    async fn codemode_runtime_error_envelope_keeps_name_and_message() {
        let content = failing_codemode_content("const x = undefined; x.matchAll('a');").await;
        assert!(
            content.contains("TypeError") && content.contains("matchAll"),
            "runtime error envelope lost name/message: {content:?}"
        );
    }

    /// Compile failures must be readable. A bare stack (`at <input>:1:1 / at parse (native) ...`)
    /// is not distinguishable; require a named error or the explicit exception fallback.
    #[tokio::test]
    async fn codemode_syntax_error_envelope_is_readable() {
        let content = failing_codemode_content("{").await;
        let readable = content.contains("SyntaxError") || content.starts_with("JavaScript exception");
        assert!(
            readable,
            "syntax error envelope is a bare stack: {content:?}"
        );
    }
}
