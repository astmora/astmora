use std::{collections::BTreeMap, time::Duration};

use serde_json::{json, Value};

use crate::wecom::{
    protocol::DEFAULT_WECOM_WS_URL, UpdateWeComConfigParams, WeComBridge, WeComStatus,
    CREDENTIAL_ID_WECOM, DEFAULT_WELCOME_TEXT,
};

use super::protocol::{
    PluginBadge, PluginBadgeTone, PluginCapability, PluginConfigField, PluginFieldOption,
    PluginFieldType, PluginManifest, PluginRecord, PluginStatusSnapshot, PluginTone,
    UpdatePluginConfigRequest, PLUGIN_PROTOCOL_SCHEMA_VERSION,
};

pub const PLUGIN_ID_WECOM_AIBOT: &str = "wecom-aibot";

const WECOM_AIBOT_SKILL_MD: &str = r#"# 企业微信智能机器人（长连接通道 · `wecom-aibot`）

通过企业微信官方「智能机器人（API 模式 · 长连接）」WebSocket 通道（`wss://openws.work.weixin.qq.com`）接入 Astmora。无需公网 IP、无需备案域名、无需配置回调加解密。

## 1. 在企业微信后台创建机器人

1. 登录企业微信管理后台 → **应用管理 / 智能区 → 智能机器人**。
2. 选择 **API 模式创建**，连接方式勾选 **使用长连接**。
3. 复制生成的 **Bot ID** 与 **Secret** 填入本插件配置表单并保存启用。

## 2. 企业微信聊天内快捷指令

在企业微信单聊或群聊（`@机器人`）中直接发送：

- `/help` — 查看当前绑定的智能体、会话 ID 与指令说明
- `/agents` — 列出 Astmora 当前可用智能体
- `/agent <id>` — 将当前会话切换绑定到指定智能体（例如 `/agent proj-astmora`）
- `/new` — 开启全新会话上下文
- `/stop` — 中止当前正在流式生成的回复

## 3. 多机器人 & 收发文件支持

- **多机器人并行接入**：支持在「设置 → 消息通道 → 企业微信智能机器人」中新增多个独立机器人（独立名称、Bot ID、Vault 加密 Secret、默认路由智能体与独立群聊绑定），例如同时运行「纳贝数据查询专家」与「智能选品报价助手」。
- **收文件/图片**：用户在单聊、群聊或引用消息中发送 Excel / PDF / 图片时，Astmora 自动下载并以 `AES-256-CBC` 解密存入对应智能体工作区 `inbox/`（图片同步注入多模态视觉上下文）。
- **发文件/图片**：智能体在本轮导出的 Excel 报价单、对账报表、PDF 或图片会自动通过企微 `aibot_upload_media_init/chunk/finish` 分片上传并直推回聊天窗口；也支持通过 `POST /api/wecom/bots/{id}/send-file` 主动发送。

## 4. 注意事项

- 企业微信同一 `Bot ID` 同一时刻仅允许 **1 条活跃长连接**，新连接建立会踢掉旧连接。
- 所有机器人凭证均加密保存在 Astmora Vault（`wecom-aibot` / `wecom-aibot-<id>`），状态快照不会回显 `Secret`。
"#;

fn trimmed_str_opt(map: &BTreeMap<String, Value>, key: &str) -> Option<String> {
    map.get(key)
        .and_then(Value::as_str)
        .map(|s| s.trim().to_owned())
}

fn wecom_config_schema(agent_options: Vec<PluginFieldOption>) -> Vec<PluginConfigField> {
    vec![
        PluginConfigField {
            key: "bot_id".to_owned(),
            label: "机器人 Bot ID".to_owned(),
            field_type: PluginFieldType::Text,
            required: true,
            secret: false,
            placeholder: Some("例如 aibxxxxxxxx".to_owned()),
            help: Some("在企业微信管理后台「智能机器人 → API 模式 → 长连接」中获取".to_owned()),
            default_value: None,
            options: Vec::new(),
        },
        PluginConfigField {
            key: "secret".to_owned(),
            label: "机器人 Secret".to_owned(),
            field_type: PluginFieldType::Secret,
            required: true,
            secret: true,
            placeholder: Some("留空保持 Vault 中现有 Secret".to_owned()),
            help: Some("加密存入 Astmora Vault，不会在接口或界面中明文回显".to_owned()),
            default_value: None,
            options: Vec::new(),
        },
        PluginConfigField {
            key: "default_agent_id".to_owned(),
            label: "默认路由智能体".to_owned(),
            field_type: PluginFieldType::Select,
            required: false,
            secret: false,
            placeholder: Some("intelligence-hub".to_owned()),
            help: Some(
                "未单独绑定时的默认智能体，会话中也可通过 `/agent <id>` 动态切换".to_owned(),
            ),
            default_value: Some(json!("intelligence-hub")),
            options: agent_options,
        },
        PluginConfigField {
            key: "welcome_text".to_owned(),
            label: "入群/首次进入欢迎语".to_owned(),
            field_type: PluginFieldType::Text,
            required: false,
            secret: false,
            placeholder: Some(DEFAULT_WELCOME_TEXT.to_owned()),
            help: Some("收到 `enter_chat` 事件时自动回复（留空则不自动发送）".to_owned()),
            default_value: Some(json!(DEFAULT_WELCOME_TEXT)),
            options: Vec::new(),
        },
        PluginConfigField {
            key: "ws_url".to_owned(),
            label: "WebSocket 接入地址".to_owned(),
            field_type: PluginFieldType::Url,
            required: false,
            secret: false,
            placeholder: Some(DEFAULT_WECOM_WS_URL.to_owned()),
            help: Some(
                "公有云默认 `wss://openws.work.weixin.qq.com`，私有化部署请填对应地址".to_owned(),
            ),
            default_value: Some(json!(DEFAULT_WECOM_WS_URL)),
            options: Vec::new(),
        },
    ]
}

#[derive(Clone)]
pub struct BuiltinWeComPluginManager {
    bridge: WeComBridge,
}

impl BuiltinWeComPluginManager {
    pub fn new(bridge: WeComBridge) -> Self {
        Self { bridge }
    }

    pub fn contains(&self, id: &str) -> bool {
        id.trim() == PLUGIN_ID_WECOM_AIBOT
    }

    pub async fn list_records(&self) -> Vec<PluginRecord> {
        let bots = self.bridge.list_bot_statuses().await;
        let st = bots.first().cloned().unwrap_or_default();
        vec![self.record_from_status(&st, &bots, false)]
    }

    pub async fn get_record(&self, id: &str, include_body: bool) -> Result<PluginRecord, String> {
        if !self.contains(id) {
            return Err(format!("未找到内置插件 `{id}`"));
        }
        let bots = self.bridge.list_bot_statuses().await;
        let st = bots.first().cloned().unwrap_or_default();
        Ok(self.record_from_status(&st, &bots, include_body))
    }

    pub async fn update_config(
        &self,
        id: &str,
        req: UpdatePluginConfigRequest,
    ) -> Result<PluginRecord, String> {
        if !self.contains(id) {
            return Err(format!("未找到内置插件 `{id}`"));
        }
        let params = UpdateWeComConfigParams {
            name: None,
            enabled: req.enabled,
            bot_id: trimmed_str_opt(&req.values, "bot_id"),
            secret: trimmed_str_opt(&req.values, "secret"),
            ws_url: trimmed_str_opt(&req.values, "ws_url"),
            default_agent_id: trimmed_str_opt(&req.values, "default_agent_id"),
            welcome_text: trimmed_str_opt(&req.values, "welcome_text"),
        };
        let mut st = self.bridge.save_config(params).await?;

        if st.enabled && st.configured {
            for _ in 0..20 {
                if st.authenticated
                    || matches!(
                        st.state.as_str(),
                        "auth_failed" | "disconnected" | "disconnected_by_peer"
                    )
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
                st = self.bridge.status().await;
            }
        }

        let bots = self.bridge.list_bot_statuses().await;
        Ok(self.record_from_status(&st, &bots, true))
    }

    pub fn remove(&self, id: &str) -> Result<(), String> {
        if !self.contains(id) {
            return Err(format!("未找到内置插件 `{id}`"));
        }
        Err(format!(
            "内置官方插件 `{PLUGIN_ID_WECOM_AIBOT}` 不支持删除，可通过开关停用"
        ))
    }

    fn record_from_status(
        &self,
        st: &WeComStatus,
        all_bots: &[WeComStatus],
        include_body: bool,
    ) -> PluginRecord {
        let mut agent_options: Vec<PluginFieldOption> = self
            .bridge
            .list_agent_options()
            .into_iter()
            .map(|(value, label)| PluginFieldOption { value, label })
            .collect();
        if !st.default_agent_id.is_empty()
            && !agent_options.iter().any(|o| o.value == st.default_agent_id)
        {
            agent_options.push(PluginFieldOption {
                value: st.default_agent_id.clone(),
                label: st.default_agent_id.clone(),
            });
        }
        let manifest = PluginManifest {
            schema_version: PLUGIN_PROTOCOL_SCHEMA_VERSION,
            id: PLUGIN_ID_WECOM_AIBOT.to_owned(),
            name: "企业微信智能机器人".to_owned(),
            version: "2.0.0".to_owned(),
            kind: super::protocol::PluginKind::Extension,
            category: "office".to_owned(),
            icon: "bot".to_owned(),
            icon_url: None,
            description:
                "企业微信智能机器人 WebSocket 长连接通道（支持多机器人并行、免公网 IP、流式回复、收发文件/图片与 /agent 切换）"
                    .to_owned(),
            capabilities: vec![PluginCapability::Channel],
            credential_id: Some(CREDENTIAL_ID_WECOM.to_owned()),
            removable: false,
            config_schema: wecom_config_schema(agent_options),
            origin: "builtin".to_owned(),
            tools: Vec::new(),
            scripts: Vec::new(),
            has_skill_doc: true,
            has_remote_service: false,
            has_native_ui: false,
            has_bundled_ui: false,
            has_managed_runtime: false,
            runtime_location: Default::default(),
            has_rpc: false,
            has_cli: false,
            cli_entry: None,
            cli_command: None,
            declared_mcp_count: 0,
            contributes: Default::default(),
            storage_root: None,
            manifest_file: None,
        };

        let mut config_values = BTreeMap::new();
        if !st.bot_id.is_empty() {
            config_values.insert("bot_id".to_owned(), json!(st.bot_id));
        }
        config_values.insert("ws_url".to_owned(), json!(st.ws_url));
        config_values.insert("default_agent_id".to_owned(), json!(st.default_agent_id));
        config_values.insert("welcome_text".to_owned(), json!(st.welcome_text));

        let mut badges = vec![PluginBadge {
            label: "长连接 · 多机器人 · 文件收发".to_owned(),
            tone: PluginBadgeTone::Info,
        }];
        let total_bots = all_bots.len().max(1);
        let online_bots = all_bots.iter().filter(|b| b.authenticated).count();
        if total_bots > 1 {
            badges.push(PluginBadge {
                label: format!("在线 {online_bots}/{total_bots} 机器人"),
                tone: if online_bots > 0 {
                    PluginBadgeTone::Success
                } else {
                    PluginBadgeTone::Muted
                },
            });
        }

        let (tone, summary, attention_count, connected) = if !st.enabled {
            badges.push(PluginBadge {
                label: if st.configured {
                    "已配置 · 未启用"
                } else {
                    "未启用"
                }
                .to_owned(),
                tone: PluginBadgeTone::Muted,
            });
            let t = if st.configured {
                PluginTone::Detected
            } else {
                PluginTone::Idle
            };
            let msg = if st.configured {
                "已保存 Bot ID 与 Secret（当前已停用，开启即可建连）".to_owned()
            } else {
                "填写企业微信智能机器人 Bot ID 与 Secret 后即可开启长连接".to_owned()
            };
            (t, msg, 0, false)
        } else if !st.configured {
            badges.push(PluginBadge {
                label: "待配置".to_owned(),
                tone: PluginBadgeTone::Warning,
            });
            (
                PluginTone::Warning,
                "已启用，但尚未配置 Bot ID 或 Secret".to_owned(),
                1,
                false,
            )
        } else if st.authenticated {
            badges.push(PluginBadge {
                label: "长连接在线".to_owned(),
                tone: PluginBadgeTone::Success,
            });
            badges.push(PluginBadge {
                label: format!("默认 {}", st.default_agent_id),
                tone: PluginBadgeTone::Muted,
            });
            (
                PluginTone::Online,
                format!(
                    "已连接企业微信长连接 · 收 {} 条 / 回 {} 条 · 收发文件 {}/{} · 绑定 {} 个会话",
                    st.messages_received,
                    st.messages_replied,
                    st.files_received,
                    st.files_sent,
                    st.bindings_count
                ),
                0,
                true,
            )
        } else if st.state == "connecting" || st.state == "authenticating" || st.state == "idle" {
            badges.push(PluginBadge {
                label: "连接中".to_owned(),
                tone: PluginBadgeTone::Info,
            });
            (
                PluginTone::Detected,
                "正在建立企业微信 WebSocket 长连接与订阅认证...".to_owned(),
                0,
                false,
            )
        } else {
            badges.push(PluginBadge {
                label: "连接异常".to_owned(),
                tone: PluginBadgeTone::Warning,
            });
            (
                PluginTone::Warning,
                st.last_error
                    .clone()
                    .unwrap_or_else(|| format!("长连接未就绪（{}）", st.state)),
                1,
                false,
            )
        };

        PluginRecord {
            manifest,
            status: PluginStatusSnapshot {
                enabled: st.enabled,
                configured: st.configured,
                credential_saved: st.credential_saved,
                connected,
                detected: true,
                tone,
                summary,
                subtitle: Some(format!("默认路由智能体：{}", st.default_agent_id)),
                badges,
                attention_count,
                quick_enable_supported: true,
                external_links: Vec::new(),
                nav_entry: None,
                config_values,
                runtime: None,
                error: st.last_error.clone(),
            },
            skill_body: include_body.then(|| WECOM_AIBOT_SKILL_MD.to_owned()),
            html_body: None,
        }
    }
}
