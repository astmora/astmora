//! Astmora Live Phase 4 Evolution & Intelligence:
//! 1. Dual-track Background router (`resolve_background_route`: Accessibility -> Virtual Display)
//! 2. Trajectory recorder & parameterized macro distillation (`LiveTrajectoryRecorder`, `distill_trajectory_to_macro`)
//! 3. Drift self-healing macro replay (`run_macro_with_self_heal`)
//! 4. Deterministic offline Six-Clocks benchmark (`run_offline_live_benchmark`)

use std::{
    collections::{HashMap, VecDeque},
    future::Future,
    sync::{Mutex, OnceLock},
    time::Instant,
};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::devices::{
    live_control::{assess_command_risk, execute_live_input, parse_dsl_line, RiskDecision},
    super_control::{get_macro_record, upsert_macro_record, ControlMacroRecord},
    takeover::{ControlMode, DeviceTakeoverArbiter},
};

const MAX_TRAJECTORY_STEPS: usize = 40;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "route", rename_all = "snake_case")]
pub enum BackgroundRouteDecision {
    UseAccessibility,
    EscalateVirtualDisplay { display_id: i32 },
    RequireDriveMode { reason: String },
}

/// Decides how a Background-mode action executes without hijacking the user's physical cursor:
/// 1) Native semantic accessibility (`desktop.ui_action` / `ui.action`),
/// 2) Isolated virtual display (`display_id > 0`),
/// 3) Explicit Drive-mode escalation prompt when neither exists.
pub fn resolve_background_route(
    has_semantic_mark: bool,
    supports_ui_action: bool,
    active_virtual_display_id: Option<i32>,
    current_display_id: i32,
) -> BackgroundRouteDecision {
    if has_semantic_mark && supports_ui_action {
        return BackgroundRouteDecision::UseAccessibility;
    }
    if current_display_id > 0 {
        return BackgroundRouteDecision::EscalateVirtualDisplay {
            display_id: current_display_id,
        };
    }
    if let Some(vd) = active_virtual_display_id.filter(|&id| id > 0) {
        return BackgroundRouteDecision::EscalateVirtualDisplay { display_id: vd };
    }
    BackgroundRouteDecision::RequireDriveMode {
        reason: "当前控件缺少无障碍语义且未启用虚拟屏；请开启桌面/手机虚拟屏或切换至接管模式（Drive）。".to_owned(),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct LiveTrajectoryStep {
    pub op: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub recorded_at: String,
}

pub struct LiveTrajectoryRecorder {
    traces: Mutex<HashMap<String, VecDeque<LiveTrajectoryStep>>>,
}

impl LiveTrajectoryRecorder {
    pub fn global() -> &'static Self {
        static INSTANCE: OnceLock<LiveTrajectoryRecorder> = OnceLock::new();
        INSTANCE.get_or_init(Self::new)
    }

    pub fn new() -> Self {
        Self {
            traces: Mutex::new(HashMap::new()),
        }
    }

    pub fn record_step(&self, device_id: &str, step: LiveTrajectoryStep) {
        let mut guard = self.traces.lock().unwrap_or_else(|e| e.into_inner());
        let q = guard
            .entry(device_id.trim().to_owned())
            .or_insert_with(|| VecDeque::with_capacity(MAX_TRAJECTORY_STEPS));
        if q.len() >= MAX_TRAJECTORY_STEPS {
            q.pop_front();
        }
        q.push_back(step);
    }

    pub fn list_steps(&self, device_id: &str) -> Vec<LiveTrajectoryStep> {
        let guard = self.traces.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(device_id.trim())
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn clear(&self, device_id: &str) {
        let mut guard = self.traces.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(device_id.trim());
    }
}

impl Default for LiveTrajectoryRecorder {
    fn default() -> Self {
        Self::new()
    }
}

pub fn distill_steps_to_macro_record(
    name: &str,
    description: &str,
    steps: &[LiveTrajectoryStep],
    auto_parameterize: bool,
) -> Result<(ControlMacroRecord, Map<String, Value>), String> {
    let clean_name = name.trim();
    if clean_name.is_empty() {
        return Err("宏名称不能为空".to_owned());
    }
    if steps.is_empty() {
        return Err("当前设备尚无可蒸馏的成功操作轨迹".to_owned());
    }

    let mut extracted_vars = Map::new();
    let mut text_seq = 0usize;
    let mut url_seq = 0usize;
    let mut macro_steps = Vec::with_capacity(steps.len());

    for s in steps {
        let mut obj = Map::new();
        obj.insert("op".to_owned(), json!(s.op));
        if let Some(ref tgt) = s.target {
            if !tgt.trim().is_empty() {
                obj.insert("target".to_owned(), json!(tgt));
            }
        }
        if let Some(x) = s.x {
            obj.insert("x".to_owned(), json!(x));
        }
        if let Some(y) = s.y {
            obj.insert("y".to_owned(), json!(y));
        }
        if let Some(ref k) = s.key {
            if !k.trim().is_empty() {
                obj.insert("key".to_owned(), json!(k));
            }
        }
        if let Some(ref txt) = s.text {
            if !txt.trim().is_empty() {
                if auto_parameterize {
                    text_seq += 1;
                    let var_name = format!("text_{text_seq}");
                    extracted_vars.insert(var_name.clone(), json!(txt));
                    obj.insert("text".to_owned(), json!(format!("{{{{{var_name}}}}}")));
                } else {
                    obj.insert("text".to_owned(), json!(txt));
                }
            }
        }
        if let Some(ref u) = s.url {
            if !u.trim().is_empty() {
                if auto_parameterize {
                    url_seq += 1;
                    let var_name = format!("url_{url_seq}");
                    extracted_vars.insert(var_name.clone(), json!(u));
                    obj.insert("url".to_owned(), json!(format!("{{{{{var_name}}}}}")));
                } else {
                    obj.insert("url".to_owned(), json!(u));
                }
            }
        }
        obj.insert("expect_change".to_owned(), json!(true));
        macro_steps.push(Value::Object(obj));
    }

    let rec = ControlMacroRecord {
        name: clean_name.to_owned(),
        description: description.trim().to_owned(),
        steps: macro_steps,
        updated_at: Utc::now().to_rfc3339(),
    };
    Ok((rec, extracted_vars))
}

/// Distills recent successful steps for `device_id` into a parameterized `ControlMacroRecord`.
pub fn distill_trajectory_to_macro(
    device_id: &str,
    name: &str,
    description: &str,
    auto_parameterize: bool,
) -> Result<Value, String> {
    let steps = LiveTrajectoryRecorder::global().list_steps(device_id);
    let (rec, extracted_vars) =
        distill_steps_to_macro_record(name, description, &steps, auto_parameterize)?;
    upsert_macro_record(rec.clone())?;
    Ok(json!({
        "ok": true,
        "macro": rec,
        "extracted_vars": extracted_vars,
    }))
}

fn substitute_macro_vars(val: &Value, vars: &Map<String, Value>) -> Value {
    match val {
        Value::String(s) => {
            let mut out = s.clone();
            for (k, v) in vars {
                let ph = format!("{{{{{k}}}}}");
                let rep = v
                    .as_str()
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| v.to_string());
                out = out.replace(&ph, &rep);
            }
            Value::String(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(|i| substitute_macro_vars(i, vars)).collect()),
        Value::Object(obj) => Value::Object(
            obj.iter()
                .map(|(k, v)| (k.clone(), substitute_macro_vars(v, vars)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Replays an explicit `ControlMacroRecord` with variable substitution and drift self-healing.
pub async fn replay_macro_record_with_self_heal<F1, Fut1, F2, Fut2>(
    mut rec: ControlMacroRecord,
    vars: &Map<String, Value>,
    mut exec_step: F1,
    mut heal_step: F2,
) -> Result<(ControlMacroRecord, Value), String>
where
    F1: FnMut(usize, Value) -> Fut1,
    Fut1: Future<Output = Result<Value, String>>,
    F2: FnMut(usize, Value, String) -> Fut2,
    Fut2: Future<Output = Result<Option<Value>, String>>,
{
    let macro_name = rec.name.clone();
    let mut updated_steps = rec.steps.clone();
    let mut results = Vec::with_capacity(rec.steps.len());
    let mut healed_count = 0usize;

    for (idx, raw_step) in rec.steps.iter().enumerate() {
        let prepared = substitute_macro_vars(raw_step, vars);
        let expect_change = prepared
            .get("expect_change")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let first_attempt = exec_step(idx, prepared.clone()).await;
        let drift_reason: Option<String> = match &first_attempt {
            Err(err) => Some(err.clone()),
            Ok(val)
                if expect_change && val.get("changed").and_then(Value::as_bool) == Some(false) =>
            {
                Some("画面未发生预期变化（疑似 UI 漂移）".to_owned())
            }
            Ok(val) => {
                results.push(json!({
                    "step": idx,
                    "ok": true,
                    "healed": false,
                    "result": val,
                }));
                None
            }
        };

        if let Some(reason) = drift_reason {
            if let Some(healed_raw) = heal_step(idx, prepared.clone(), reason.clone()).await? {
                let healed_prepared = substitute_macro_vars(&healed_raw, vars);
                let retry_res = exec_step(idx, healed_prepared.clone()).await?;
                healed_count += 1;
                updated_steps[idx] = healed_raw;
                results.push(json!({
                    "step": idx,
                    "ok": true,
                    "healed": true,
                    "heal_reason": reason,
                    "result": retry_res,
                }));
            } else {
                return Err(format!("宏 `{macro_name}` 第 {} 步自愈失败: {reason}", idx + 1));
            }
        }
    }

    if healed_count > 0 {
        rec.steps = updated_steps;
        rec.updated_at = Utc::now().to_rfc3339();
    }

    let report = json!({
        "ok": true,
        "macro_name": macro_name,
        "total_steps": results.len(),
        "healed_steps": healed_count,
        "results": results,
    });
    Ok((rec, report))
}

/// Loads a saved macro by name, replays it with self-healing, and optionally persists healed steps.
pub async fn run_macro_with_self_heal<F1, Fut1, F2, Fut2>(
    macro_name: &str,
    vars: &Map<String, Value>,
    persist_healed: bool,
    exec_step: F1,
    heal_step: F2,
) -> Result<Value, String>
where
    F1: FnMut(usize, Value) -> Fut1,
    Fut1: Future<Output = Result<Value, String>>,
    F2: FnMut(usize, Value, String) -> Fut2,
    Fut2: Future<Output = Result<Option<Value>, String>>,
{
    let rec = get_macro_record(macro_name)
        .ok_or_else(|| format!("未找到已保存的宏 `{macro_name}`"))?;
    let (updated_rec, report) =
        replay_macro_record_with_self_heal(rec, vars, exec_step, heal_step).await?;
    if persist_healed && report["healed_steps"].as_u64().unwrap_or(0) > 0 {
        upsert_macro_record(updated_rec)?;
    }
    Ok(report)
}

fn p50_p95(samples: &[u64]) -> (u64, u64) {
    if samples.is_empty() {
        return (0, 0);
    }
    let mut s = samples.to_vec();
    s.sort_unstable();
    let p50 = s[(s.len() - 1) / 2];
    let p95 = s[(((s.len() - 1) as f64) * 0.95).round() as usize];
    (p50, p95)
}

/// Runs deterministic offline Six-Clocks benchmarks with zero OS or network side effects.
pub async fn run_offline_live_benchmark() -> Value {
    let bench_dev = "offline-bench-device";
    let arbiter = DeviceTakeoverArbiter::global();
    let _ = arbiter.set_control_mode(bench_dev, ControlMode::Drive);
    let _ = arbiter.resume_agent(bench_dev);

    // Suite 1: 0ms Instant Commands
    let mut instant_samples = Vec::with_capacity(20);
    let mut instant_ok = 0usize;
    let instant_inputs = [
        "scroll down 3",
        "下一个标签",
        "向下滚一点",
        "再来一次",
        "Open github.com.",
    ];
    for i in 0..20 {
        let cmd_text = instant_inputs[i % instant_inputs.len()];
        let t0 = Instant::now();
        let res = execute_live_input(
            bench_dev,
            false,
            0,
            cmd_text,
            Some((640.0, 480.0)),
            false,
            |_act, _p| async { Ok(json!({ "ok": true })) },
        )
        .await;
        let us_ms = (t0.elapsed().as_micros() as f64 / 1000.0).ceil() as u64;
        if res.is_ok() {
            instant_ok += 1;
        }
        instant_samples.push(us_ms);
    }
    let (instant_p50_ms, instant_p95_ms) = p50_p95(&instant_samples);

    // Suite 2: DSL Parsing + 4-Mode Safety Gate
    let mut gate_samples = Vec::with_capacity(20);
    let mut gate_ok = 0usize;
    for i in 0..20 {
        let t0 = Instant::now();
        let ok = (|| {
            let click = parse_dsl_line("click 320 240 left").ok()??;
            let point = parse_dsl_line("point 320 240 \"引导\"").ok()??;
            let quit = parse_dsl_line("key ctrl+q").ok()??;
            let g_block = matches!(
                assess_command_risk(ControlMode::Guide, 0, &click, None),
                RiskDecision::Blocked { .. }
            );
            let g_allow = assess_command_risk(ControlMode::Guide, 0, &point, None)
                == RiskDecision::Safe;
            let d_prev = assess_command_risk(ControlMode::DryRun, 0, &click, None)
                == RiskDecision::DryRunPreview;
            let b_block = matches!(
                assess_command_risk(ControlMode::Background, 0, &click, None),
                RiskDecision::Blocked { .. }
            );
            let drv_confirm = matches!(
                assess_command_risk(ControlMode::Drive, 0, &quit, None),
                RiskDecision::ConfirmRequired { .. }
            );
            Some(g_block && g_allow && d_prev && b_block && drv_confirm && i < 20)
        })()
        .unwrap_or(false);
        let ms = (t0.elapsed().as_micros() as f64 / 1000.0).ceil() as u64;
        if ok {
            gate_ok += 1;
        }
        gate_samples.push(ms);
    }
    let (dsl_gate_p50_ms, dsl_gate_p95_ms) = p50_p95(&gate_samples);

    // Suite 3: Dry-run & Guide enforcement through execute_live_input
    let mut enforce_ok = 0usize;
    let mut enforce_samples = Vec::with_capacity(10);
    for i in 0..10 {
        let t0 = Instant::now();
        let ok = if i % 2 == 0 {
            arbiter.set_control_mode(bench_dev, ControlMode::DryRun);
            let r = execute_live_input(
                bench_dev,
                false,
                0,
                "click 100 100",
                None,
                false,
                |_a, _p| async { Err("should not dispatch in dry_run".to_owned()) },
            )
            .await;
            r.is_ok_and(|v| v["steps"][0]["dry_run"] == true)
        } else {
            arbiter.set_control_mode(bench_dev, ControlMode::Guide);
            let r = execute_live_input(
                bench_dev,
                false,
                0,
                "click 100 100",
                None,
                false,
                |_a, _p| async { Err("should not dispatch in guide".to_owned()) },
            )
            .await;
            r.is_err()
        };
        if ok {
            enforce_ok += 1;
        }
        enforce_samples.push((t0.elapsed().as_micros() as f64 / 1000.0).ceil() as u64);
    }
    let (enforce_p50_ms, _) = p50_p95(&enforce_samples);
    arbiter.set_control_mode(bench_dev, ControlMode::Drive);

    let total_runs = 50usize;
    let passed_runs = instant_ok + gate_ok + enforce_ok;
    let pass_rate = (passed_runs as f64) / (total_runs as f64);

    json!({
        "ok": passed_runs == total_runs,
        "suites": [
            {
                "name": "instant_commands",
                "runs": 20,
                "passed": instant_ok,
                "p50_ms": instant_p50_ms,
                "p95_ms": instant_p95_ms,
            },
            {
                "name": "dsl_parse_and_safety_gate",
                "runs": 20,
                "passed": gate_ok,
                "p50_ms": dsl_gate_p50_ms,
                "p95_ms": dsl_gate_p95_ms,
            },
            {
                "name": "mode_hard_enforcement",
                "runs": 10,
                "passed": enforce_ok,
                "p50_ms": enforce_p50_ms,
            },
        ],
        "summary": {
            "instant_p50_ms": instant_p50_ms,
            "instant_p95_ms": instant_p95_ms,
            "dsl_gate_p50_ms": dsl_gate_p50_ms,
            "total_runs": total_runs,
            "passed_runs": passed_runs,
            "pass_rate": pass_rate,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dual_track_background_router_prefers_accessibility_then_virtual_display() {
        assert_eq!(
            resolve_background_route(true, true, None, 0),
            BackgroundRouteDecision::UseAccessibility
        );
        assert_eq!(
            resolve_background_route(false, true, Some(3), 0),
            BackgroundRouteDecision::EscalateVirtualDisplay { display_id: 3 }
        );
        assert_eq!(
            resolve_background_route(false, false, None, 2),
            BackgroundRouteDecision::EscalateVirtualDisplay { display_id: 2 }
        );
        assert!(matches!(
            resolve_background_route(false, false, None, 0),
            BackgroundRouteDecision::RequireDriveMode { .. }
        ));
    }

    #[tokio::test]
    async fn trajectory_distills_to_parameterized_macro_and_self_heals_on_ui_drift() {
        let steps = vec![
            LiveTrajectoryStep {
                op: "open_url".to_owned(),
                target: None,
                x: None,
                y: None,
                text: None,
                key: None,
                url: Some("https://example.com".to_owned()),
                recorded_at: Utc::now().to_rfc3339(),
            },
            LiveTrajectoryStep {
                op: "type".to_owned(),
                target: Some("Search".to_owned()),
                x: Some(200),
                y: Some(100),
                text: Some("hello astmora".to_owned()),
                key: None,
                url: None,
                recorded_at: Utc::now().to_rfc3339(),
            },
        ];
        let (rec, vars) =
            distill_steps_to_macro_record("search_site", "Open & search", &steps, true).unwrap();
        assert_eq!(vars.get("url_1").and_then(Value::as_str), Some("https://example.com"));
        assert_eq!(vars.get("text_1").and_then(Value::as_str), Some("hello astmora"));
        assert_eq!(rec.steps[1]["text"], "{{text_1}}");

        let mut custom_vars = Map::new();
        custom_vars.insert("url_1".to_owned(), json!("https://astmora.ai"));
        custom_vars.insert("text_1".to_owned(), json!("skydive"));

        let (healed_rec, out) = replay_macro_record_with_self_heal(
            rec,
            &custom_vars,
            |_idx, step| async move {
                if step.get("op").and_then(Value::as_str) == Some("type")
                    && step.get("x").and_then(Value::as_i64) == Some(200)
                {
                    Ok(json!({ "ok": true, "changed": false }))
                } else {
                    Ok(json!({ "ok": true, "changed": true, "text": step.get("text").cloned() }))
                }
            },
            |_idx, mut step, _reason| async move {
                step["x"] = json!(260);
                Ok(Some(step))
            },
        )
        .await
        .unwrap();

        assert_eq!(out["ok"], true);
        assert_eq!(out["healed_steps"], 1);
        assert_eq!(out["results"][1]["healed"], true);
        assert_eq!(out["results"][1]["result"]["text"], "skydive");
        assert_eq!(healed_rec.steps[1]["x"], 260);
    }

    #[tokio::test]
    async fn offline_six_clocks_benchmark_passes_all_suites_fast() {
        let report = run_offline_live_benchmark().await;
        assert_eq!(report["ok"], true);
        assert_eq!(report["summary"]["total_runs"], 50);
        assert_eq!(report["summary"]["passed_runs"], 50);
        assert_eq!(report["summary"]["pass_rate"], 1.0);
    }
}
