//! Whitelisted System Method Registry & System Built-in Trigger Catalog.
//!
//! Only explicitly registered system methods can be invoked by `action_kind = system_method`.
//! Each entry exposes metadata and a parameter schema so the UI can dynamically render inputs.

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use astmora_core::runtime::Runtime;

use crate::{
    autonomy::{
        companion::CompanionMoment,
        jobs::EnqueueJobInput,
        AutonomyKernel,
    },
    bus::{AttentionBus, AttentionLevel, NewNotice, ServiceNoticeLevel},
    plugins::PluginRegistry,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SystemMethodParamSpec {
    pub name: String,
    pub label: String,
    /// `"string"` | `"boolean"` | `"number"` | `"json"` | `"select"`
    pub kind: String,
    pub required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_value: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SystemMethodSpec {
    pub id: String,
    pub name: String,
    pub category: String,
    pub description: String,
    pub risk: String,
    pub params: Vec<SystemMethodParamSpec>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SystemBuiltinTriggerInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub schedule_hint: String,
    pub category: String,
    pub system_method: String,
    pub default_params: Value,
}

pub fn list_system_methods() -> Vec<SystemMethodSpec> {
    vec![
        SystemMethodSpec {
            id: "runtime.compact_sessions".into(),
            name: "会话上下文压缩巡检".into(),
            category: "runtime".into(),
            description: "检查所有智能体主会话上下文水位，对超阈值会话调度后台压缩任务。".into(),
            risk: "low".into(),
            params: vec![],
        },
        SystemMethodSpec {
            id: "memory.distill_idle".into(),
            name: "空闲记忆蒸馏扫描".into(),
            category: "memory".into(),
            description: "扫描近期空闲的对话窗口，提取结构化长期记忆。".into(),
            risk: "low".into(),
            params: vec![],
        },
        SystemMethodSpec {
            id: "memory.sleep_consolidate".into(),
            name: "睡眠期记忆整理与反思".into(),
            category: "memory".into(),
            description: "合并重复记忆、淘汰过时条目并生成高阶反思洞察。".into(),
            risk: "low".into(),
            params: vec![SystemMethodParamSpec {
                name: "use_llm".into(),
                label: "启用 LLM 深度合并".into(),
                kind: "boolean".into(),
                required: false,
                default_value: Some(json!(true)),
                description: Some("关闭时仅执行 0-Token 规则去重与清理。".into()),
                options: vec![],
            }],
        },
        SystemMethodSpec {
            id: "runtime.endurance_maintenance".into(),
            name: "运行时耐久维护与向量回填".into(),
            category: "runtime".into(),
            description: "清理过期内存态、执行记忆热区维护并回填缺失的语义向量。".into(),
            risk: "low".into(),
            params: vec![],
        },
        SystemMethodSpec {
            id: "autonomy.evolution_patrol".into(),
            name: "后脑进化主动巡检".into(),
            category: "autonomy".into(),
            description: "扫描近期失败摩擦与进化机会，向后脑提交巡检或进化提案。".into(),
            risk: "medium".into(),
            params: vec![
                SystemMethodParamSpec {
                    name: "reason".into(),
                    label: "触发原因".into(),
                    kind: "string".into(),
                    required: false,
                    default_value: Some(json!("trigger_patrol")),
                    description: None,
                    options: vec![],
                },
                SystemMethodParamSpec {
                    name: "force".into(),
                    label: "忽略空闲与频控强制巡检".into(),
                    kind: "boolean".into(),
                    required: false,
                    default_value: Some(json!(false)),
                    description: None,
                    options: vec![],
                },
            ],
        },
        SystemMethodSpec {
            id: "autonomy.evolution_run".into(),
            name: "执行一次后脑进化循环".into(),
            category: "autonomy".into(),
            description: "触发中枢后脑反思近期执行轨迹并尝试生成改进基因。".into(),
            risk: "medium".into(),
            params: vec![SystemMethodParamSpec {
                name: "reason".into(),
                label: "触发原因".into(),
                kind: "string".into(),
                required: false,
                default_value: Some(json!("trigger_evolution")),
                description: None,
                options: vec![],
            }],
        },
        SystemMethodSpec {
            id: "autonomy.companion_outreach".into(),
            name: "触发中枢伴随触达".into(),
            category: "autonomy".into(),
            description: "让中枢智能体结合记忆与当前状态主动发送一条关怀或跟进消息。".into(),
            risk: "low".into(),
            params: vec![
                SystemMethodParamSpec {
                    name: "moment".into(),
                    label: "触发时机".into(),
                    kind: "select".into(),
                    required: false,
                    default_value: Some(json!("gentle_check_in")),
                    description: None,
                    options: vec![
                        "morning_return".into(),
                        "after_sprint".into(),
                        "late_night_care".into(),
                        "gentle_check_in".into(),
                        "manual".into(),
                    ],
                },
                SystemMethodParamSpec {
                    name: "note".into(),
                    label: "补充上下文".into(),
                    kind: "string".into(),
                    required: false,
                    default_value: None,
                    description: Some("可选，支持模板变量（如 {{payload.message}}）。".into()),
                    options: vec![],
                },
            ],
        },
        SystemMethodSpec {
            id: "bus.publish_notice".into(),
            name: "发送系统注意力通知".into(),
            category: "system".into(),
            description: "向 Astmora 通知总线推送一条 L1/L2 提醒卡片（Web / 桌面 / 移动端可见）。".into(),
            risk: "low".into(),
            params: vec![
                SystemMethodParamSpec {
                    name: "title".into(),
                    label: "通知标题".into(),
                    kind: "string".into(),
                    required: true,
                    default_value: Some(json!("触发器提醒")),
                    description: None,
                    options: vec![],
                },
                SystemMethodParamSpec {
                    name: "detail".into(),
                    label: "通知内容".into(),
                    kind: "string".into(),
                    required: true,
                    default_value: Some(json!("{{trigger.name}} 已触发")),
                    description: Some("支持 {{payload.*}} 变量插值。".into()),
                    options: vec![],
                },
                SystemMethodParamSpec {
                    name: "level".into(),
                    label: "级别".into(),
                    kind: "select".into(),
                    required: false,
                    default_value: Some(json!("info")),
                    description: None,
                    options: vec!["info".into(), "warning".into(), "error".into()],
                },
                SystemMethodParamSpec {
                    name: "agent_id".into(),
                    label: "关联智能体（可选）".into(),
                    kind: "string".into(),
                    required: false,
                    default_value: None,
                    description: None,
                    options: vec![],
                },
            ],
        },
        SystemMethodSpec {
            id: "queue.enqueue_job".into(),
            name: "投递后台自治任务队列".into(),
            category: "autonomy".into(),
            description: "向三泳道自治任务队列投递一条持久化后台任务（带重试与验证闭环）。".into(),
            risk: "medium".into(),
            params: vec![
                SystemMethodParamSpec {
                    name: "agent_id".into(),
                    label: "执行智能体 ID".into(),
                    kind: "string".into(),
                    required: true,
                    default_value: Some(json!("intelligence-hub")),
                    description: None,
                    options: vec![],
                },
                SystemMethodParamSpec {
                    name: "title".into(),
                    label: "任务标题".into(),
                    kind: "string".into(),
                    required: true,
                    default_value: None,
                    description: None,
                    options: vec![],
                },
                SystemMethodParamSpec {
                    name: "prompt".into(),
                    label: "任务指令".into(),
                    kind: "string".into(),
                    required: true,
                    default_value: None,
                    description: Some("支持 {{payload.*}} 模板变量。".into()),
                    options: vec![],
                },
                SystemMethodParamSpec {
                    name: "lane".into(),
                    label: "队列泳道".into(),
                    kind: "select".into(),
                    required: false,
                    default_value: Some(json!("immediate")),
                    description: None,
                    options: vec!["immediate".into(), "scheduled".into(), "long_term".into()],
                },
            ],
        },
        SystemMethodSpec {
            id: "plugin.rpc".into(),
            name: "调用插件 RPC 方法".into(),
            category: "plugin".into(),
            description: "调用已安装外部/宿主插件暴露的 JSON-RPC 方法。".into(),
            risk: "medium".into(),
            params: vec![
                SystemMethodParamSpec {
                    name: "plugin_id".into(),
                    label: "插件 ID".into(),
                    kind: "string".into(),
                    required: true,
                    default_value: None,
                    description: None,
                    options: vec![],
                },
                SystemMethodParamSpec {
                    name: "method".into(),
                    label: "RPC 方法名".into(),
                    kind: "string".into(),
                    required: true,
                    default_value: None,
                    description: None,
                    options: vec![],
                },
                SystemMethodParamSpec {
                    name: "params".into(),
                    label: "RPC 参数 (JSON)".into(),
                    kind: "json".into(),
                    required: false,
                    default_value: Some(json!({})),
                    description: None,
                    options: vec![],
                },
            ],
        },
    ]
}

pub fn is_known_system_method(method_id: &str) -> bool {
    let needle = method_id.trim();
    list_system_methods().iter().any(|m| m.id == needle)
}

/// Read-only catalog of Astmora's built-in periodic background mechanisms,
/// each wired to a concrete whitelisted `system_method` so operators can inspect
/// and manually trigger them from the unified Triggers screen.
pub fn list_system_builtin_triggers() -> Vec<SystemBuiltinTriggerInfo> {
    vec![
        SystemBuiltinTriggerInfo {
            id: "sys_compact_patrol".into(),
            name: "会话上下文水位巡检".into(),
            description: "0-Token 周期探测各智能体主会话上下文水位，超软阈值自动调度后台压缩。".into(),
            schedule_hint: "每 60 秒（Runtime Scheduler）".into(),
            category: "runtime".into(),
            system_method: "runtime.compact_sessions".into(),
            default_params: json!({}),
        },
        SystemBuiltinTriggerInfo {
            id: "sys_memory_distill".into(),
            name: "空闲会话记忆蒸馏".into(),
            description: "检测已静默的对话轮次，异步提炼长期事实与偏好写入记忆库。".into(),
            schedule_hint: "每 60 秒（Runtime Scheduler）".into(),
            category: "memory".into(),
            system_method: "memory.distill_idle".into(),
            default_params: json!({}),
        },
        SystemBuiltinTriggerInfo {
            id: "sys_memory_consolidate".into(),
            name: "睡眠期记忆整合与反思".into(),
            description: "全局无活跃回合时自动合并冗余记忆、清理过时片段并生成反思总结。".into(),
            schedule_hint: "每 12 小时（空闲时触发）".into(),
            category: "memory".into(),
            system_method: "memory.sleep_consolidate".into(),
            default_params: json!({ "use_llm": true }),
        },
        SystemBuiltinTriggerInfo {
            id: "sys_endurance_maintenance".into(),
            name: "运行时耐久维护与向量回填".into(),
            description: "定期回收过期内存状态、维护记忆热区预算并回填缺失的语义向量。".into(),
            schedule_hint: "每 5 分钟（Runtime Scheduler）".into(),
            category: "runtime".into(),
            system_method: "runtime.endurance_maintenance".into(),
            default_params: json!({}),
        },
        SystemBuiltinTriggerInfo {
            id: "sys_backbrain_patrol".into(),
            name: "后脑自进化空闲巡检".into(),
            description: "在系统健康空闲时由后脑扫描摩擦日志与改进机会，产出可执行提案。".into(),
            schedule_hint: "空闲满阈值触发（每日配额保护）".into(),
            category: "autonomy".into(),
            system_method: "autonomy.evolution_patrol".into(),
            default_params: json!({ "reason": "manual_builtin_patrol", "force": true }),
        },
    ]
}

pub async fn execute_system_method(
    method_id: &str,
    params: &Value,
    runtime: &Runtime,
    autonomy: &AutonomyKernel,
    bus: &AttentionBus,
    plugins: &PluginRegistry,
) -> Result<(String, Value), String> {
    match method_id.trim() {
        "runtime.compact_sessions" => {
            let tasks = runtime
                .patrol_and_schedule_compacts("trigger_system_method", None)
                .await
                .map_err(|e| e.to_string())?;
            let count = tasks.len();
            let ids: Vec<String> = tasks.into_iter().map(|t| t.id).collect();
            Ok((
                format!("巡检完成，新调度 {count} 个压缩任务"),
                json!({ "scheduled_count": count, "task_ids": ids }),
            ))
        }
        "memory.distill_idle" => {
            let distilled = runtime
                .run_idle_memory_distillation_sweep(Utc::now())
                .await
                .map_err(|e| e.to_string())?;
            Ok((
                format!("空闲记忆蒸馏完成，处理 {distilled} 个会话"),
                json!({ "distilled_sessions": distilled }),
            ))
        }
        "memory.sleep_consolidate" => {
            let use_llm = params
                .get("use_llm")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let rep = runtime
                .run_sleep_time_consolidation(use_llm)
                .await
                .map_err(|e| e.to_string())?;
            let summary = format!(
                "整理完成：规则合并 {}、LLM 合并 {}、淘汰 {}、反思 {}",
                rep.auto_merged, rep.llm_merged, rep.llm_superseded, rep.reflections_created
            );
            Ok((
                summary,
                json!({
                    "auto_merged": rep.auto_merged,
                    "llm_merged": rep.llm_merged,
                    "llm_superseded": rep.llm_superseded,
                    "reflections_created": rep.reflections_created,
                    "fragments_folded": rep.fragments_folded,
                }),
            ))
        }
        "runtime.endurance_maintenance" => {
            let rep = runtime
                .run_endurance_maintenance()
                .await
                .map_err(|e| e.to_string())?;
            Ok((
                format!(
                    "耐久维护完成：回填向量 {} 条",
                    rep.backfilled_embeddings
                ),
                serde_json::to_value(&rep).unwrap_or_else(|_| json!({ "ok": true })),
            ))
        }
        "autonomy.evolution_patrol" => {
            let reason = params
                .get("reason")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("trigger_patrol");
            let force = params.get("force").and_then(Value::as_bool).unwrap_or(false);
            let res = autonomy.trigger_backbrain_patrol(reason, force).await?;
            Ok(("已触发后脑进化巡检".into(), res))
        }
        "autonomy.evolution_run" => {
            let reason = params
                .get("reason")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("trigger_evolution");
            let run = autonomy.run_evolution_cycle(reason).await?;
            Ok((
                format!("进化循环结束：status={}", run.status),
                serde_json::to_value(&run).unwrap_or_else(|_| json!({ "ok": true })),
            ))
        }
        "autonomy.companion_outreach" => {
            let moment = params
                .get("moment")
                .and_then(Value::as_str)
                .map(CompanionMoment::from_str_opt)
                .unwrap_or(CompanionMoment::GentleCheckIn);
            let note = params
                .get("note")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let res = autonomy.trigger_companion_outreach(moment, note).await?;
            Ok((
                format!("已向主会话发送伴随消息（moment={}）", res.moment),
                serde_json::to_value(&res).unwrap_or_else(|_| json!({ "ok": true })),
            ))
        }
        "bus.publish_notice" => {
            let title = params
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "bus.publish_notice requires non-empty `title`".to_owned())?;
            let detail = params
                .get("detail")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(title);
            let level_raw = params
                .get("level")
                .and_then(Value::as_str)
                .unwrap_or("info")
                .trim()
                .to_ascii_lowercase();
            let (level, attn) = match level_raw.as_str() {
                "error" => (ServiceNoticeLevel::Error, AttentionLevel::L2),
                "warning" | "warn" => (ServiceNoticeLevel::Warning, AttentionLevel::L2),
                _ => (ServiceNoticeLevel::Info, AttentionLevel::L1),
            };
            let agent_id = params
                .get("agent_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_owned();
            let agent_name = if agent_id.is_empty() {
                "触发器中心".to_owned()
            } else {
                runtime
                    .agents()
                    .get(&agent_id)
                    .map(|a| a.display_name().to_owned())
                    .unwrap_or_else(|_| agent_id.clone())
            };
            let notice = bus
                .publish_notice(NewNotice {
                    level,
                    attention_level: attn,
                    category: "trigger".into(),
                    title: title.to_owned(),
                    detail: detail.to_owned(),
                    agent_id,
                    agent_name,
                    session_id: String::new(),
                    deduplicate: false,
                })
                .map_err(|e| e.to_string())?;
            Ok((
                format!("已推送系统通知：{title}"),
                json!({ "notice_id": notice.id, "level": level_raw }),
            ))
        }
        "queue.enqueue_job" => {
            let agent_id = params
                .get("agent_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "queue.enqueue_job requires `agent_id`".to_owned())?
                .to_owned();
            let title = params
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "queue.enqueue_job requires `title`".to_owned())?
                .to_owned();
            let prompt = params
                .get("prompt")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "queue.enqueue_job requires `prompt`".to_owned())?
                .to_owned();
            let lane = params
                .get("lane")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let priority = params.get("priority").and_then(Value::as_i64);
            let out = autonomy.jobs().enqueue(EnqueueJobInput {
                agent_id,
                lane,
                kind: None,
                parent_job_id: None,
                title: title.clone(),
                prompt,
                priority,
                concurrency_key: None,
                dedup_key: None,
                work_dir: None,
                run_at: None,
                delay_secs: None,
                cron_expr: None,
                verify_spec: None,
                source: Some("trigger_system_method".into()),
                external_ref: None,
                callback_url: None,
                callback_secret: None,
                model_override: None,
                max_retries: None,
            })?;
            Ok((
                format!("已入队任务 {}（{}）", out.job.id, title),
                json!({ "job_id": out.job.id, "deduplicated": out.deduplicated }),
            ))
        }
        "plugin.rpc" => {
            let plugin_id = params
                .get("plugin_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "plugin.rpc requires `plugin_id`".to_owned())?;
            let rpc_method = params
                .get("method")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "plugin.rpc requires `method`".to_owned())?;
            let rpc_params = params.get("params").cloned().unwrap_or_else(|| json!({}));
            let res = plugins.call_rpc(plugin_id, rpc_method, rpc_params).await?;
            Ok((
                format!("已调用插件 {plugin_id}.{rpc_method}"),
                res,
            ))
        }
        other => Err(format!("unknown or unsupported system method '{other}'")),
    }
}
