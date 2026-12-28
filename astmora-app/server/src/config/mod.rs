use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
    sync::{Arc, Mutex},
};

use chrono::Utc;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::{
    domain::{open_shared_in_memory, open_shared_sqlite, DomainError, SharedSqlite},
    runtime::SecurityPolicy,
};

const INTERNAL_SECURITY_POLICY_KEY: &str = "__astmora.security_policy";

/// Protected process-isolation keys managed exclusively by the supervisor/launcher.
const PROTECTED_KEYS: &[&str] = &[
    "ASTMORA_NEXT_SLOT",
    "ASTMORA_NEXT_SHADOW_MODE",
    "ASTMORA_NEXT_STANDBY",
    "ASTMORA_NEXT_DATA_DIR",
    "ASTMORA_NEXT_DB_PATH",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigEffect {
    Immediate,
    RestartRequired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigSource {
    Database,
    EnvOverride,
    EnvOnly,
    Default,
    Unset,
}

#[derive(Clone, Copy, Debug)]
pub struct KnownConfigSpec {
    pub key: &'static str,
    pub category: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub default_value: &'static str,
    pub is_secret: bool,
    pub effect: ConfigEffect,
}

pub const KNOWN_CONFIG_SPECS: &[KnownConfigSpec] = &[
    // LLM fallback & global routing
    KnownConfigSpec {
        key: "ASTMORA_NEXT_LLM_ENDPOINT",
        category: "llm",
        label: "默认 LLM API 地址",
        description: "环境变量兜底渠道的 Base URL（如 https://api.openai.com/v1），未配置数据库渠道时生效",
        default_value: "",
        is_secret: false,
        effect: ConfigEffect::RestartRequired,
    },
    KnownConfigSpec {
        key: "ASTMORA_NEXT_LLM_API_KEY",
        category: "llm",
        label: "默认 LLM API Key",
        description: "环境变量兜底渠道的鉴权密钥，启动时自动注入进程环境",
        default_value: "",
        is_secret: true,
        effect: ConfigEffect::RestartRequired,
    },
    KnownConfigSpec {
        key: "ASTMORA_NEXT_LLM_MODEL",
        category: "llm",
        label: "全局默认模型 ID",
        description: "智能体未单独指定模型时默认选用的模型标识",
        default_value: "",
        is_secret: false,
        effect: ConfigEffect::RestartRequired,
    },
    KnownConfigSpec {
        key: "ASTMORA_NEXT_LLM_PROTOCOL",
        category: "llm",
        label: "默认 LLM 协议",
        description: "兜底渠道协议类型（openai_chat 或 openai_responses）；默认按 URL 推断，未配置时建议显式指定",
        default_value: "openai_chat",
        is_secret: false,
        effect: ConfigEffect::RestartRequired,
    },
    KnownConfigSpec {
        key: "ASTMORA_NEXT_RESPONSES_LLM_ENDPOINT",
        category: "llm",
        label: "Responses 协议 API 地址",
        description: "Responses 协议专用线路的 Base URL，启动时注入并以 /v1/responses 直连",
        default_value: "",
        is_secret: false,
        effect: ConfigEffect::RestartRequired,
    },
    KnownConfigSpec {
        key: "ASTMORA_NEXT_RESPONSES_LLM_MODEL",
        category: "llm",
        label: "Responses 协议默认模型",
        description: "走 Responses 协议的默认模型标识（如 MiniMax-M3）",
        default_value: "",
        is_secret: false,
        effect: ConfigEffect::RestartRequired,
    },
    KnownConfigSpec {
        key: "ASTMORA_NEXT_RESPONSES_LLM_PATH",
        category: "llm",
        label: "Responses 协议请求路径",
        description: "Responses 协议请求路径（通常为 /v1/responses）",
        default_value: "/v1/responses",
        is_secret: false,
        effect: ConfigEffect::RestartRequired,
    },
    KnownConfigSpec {
        key: "ASTMORA_NEXT_RESPONSES_LLM_API_KEY",
        category: "llm",
        label: "Responses 协议 API Key",
        description: "Responses 协议专用线路的鉴权密钥，启动时注入",
        default_value: "",
        is_secret: true,
        effect: ConfigEffect::RestartRequired,
    },
    KnownConfigSpec {
        key: "ASTMORA_ASR_ENDPOINT",
        category: "llm",
        label: "语音识别 (ASR) 服务地址",
        description: "OpenAI 兼容语音转写接口地址（如 http://127.0.0.1:11436/v1/audio/transcriptions），配置后即时生效",
        default_value: "",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_ASR_MODEL",
        category: "llm",
        label: "语音识别 (ASR) 默认模型",
        description: "语音转写默认模型标识（如 qwen3-asr-1.7b）",
        default_value: "qwen3-asr-1.7b",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_ASR_API_KEY",
        category: "llm",
        label: "语音识别 (ASR) API Key",
        description: "可选：远程/云端 ASR 接口所需的 Bearer 鉴权密钥",
        default_value: "",
        is_secret: true,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_TTS_ENDPOINT",
        category: "llm",
        label: "语音合成 (TTS) 服务地址",
        description: "OpenAI 兼容语音合成接口地址（如 http://127.0.0.1:11437/v1/audio/speech），配置后即时生效",
        default_value: "",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_TTS_MODEL",
        category: "llm",
        label: "语音合成 (TTS) 默认模型",
        description: "语音合成默认模型标识（如 qwen3-tts-1.7b）",
        default_value: "qwen3-tts-1.7b",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_TTS_VOICE",
        category: "llm",
        label: "语音合成 (TTS) 默认音色",
        description: "语音合成默认音色名称（如 Vivian / Serena / Dylan / Uncle_Fu 等）",
        default_value: "Vivian",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_ROBOT_PERSONA",
        category: "llm",
        label: "机器人伴侣形象（男/女）",
        description: "三端联动机器人形象：boy（小墨·冰蓝潮酷男款）或 girl（小柠·猫耳暖粉女款），切换时自动同步音色与拟声音高",
        default_value: "boy",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_ROBOT_SFX_ENABLED",
        category: "llm",
        label: "可爱机器人拟声微音效",
        description: "开启后在戳机器人、聆听、思考、AI 实操点击/打字与完成任务时播放轻量可爱电子拟声（true / false）",
        default_value: "true",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_ROBOT_VOICE_STYLE",
        category: "llm",
        label: "机器人语音风格",
        description: "TTS 声音风格：cute_robot（可爱小机器人确定性 DSP 声线，零变调）或 natural（纯自然原声）",
        default_value: "cute_robot",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_TTS_API_KEY",
        category: "llm",
        label: "语音合成 (TTS) API Key",
        description: "可选：远程/云端 TTS 接口所需的 Bearer 鉴权密钥",
        default_value: "",
        is_secret: true,
        effect: ConfigEffect::Immediate,
    },
    // Optional enhanced capabilities & local/BYOK model switches (pure-cloud ready by default)
    KnownConfigSpec {
        key: "ASTMORA_LOCAL_MODELS_MODE",
        category: "capabilities",
        label: "本地模型总控模式",
        description: "控制本地/局域网可选小模型行为：auto（按各项地址自动启用）或 cloud_only（SaaS 纯云端模式，关闭所有本地小模型探活）",
        default_value: "auto",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_VOICE_ENABLED",
        category: "capabilities",
        label: "语音对话功能开关",
        description: "auto（配置了 ASR/TTS 后自动启用）、true（启用）或 false（彻底关闭并隐藏语音入口）",
        default_value: "auto",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_ASR_MODE",
        category: "capabilities",
        label: "语音识别 (ASR) 传输模式",
        description: "auto（云端自动走标准 OpenAI HTTP，自建走流式 WS）、http（强制标准 OpenAI /v1/audio/transcriptions）或 stream_ws（自建流式 Silero VAD）",
        default_value: "auto",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_VOICE_FAST_LANE",
        category: "capabilities",
        label: "语音快通道策略",
        description: "greeting_only（推荐：仅纯打招呼秒回，其余走完整主脑）、off（全部走主脑）或 chat（纯闲聊走快模型）",
        default_value: "greeting_only",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_VOICE_FAST_MODEL",
        category: "capabilities",
        label: "语音快通道模型",
        description: "可选：语音快通道使用的轻量模型 ID（未填时自动回退至 ASTMORA_CHAT_FAST_MODEL）",
        default_value: "",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_VOICE_REASONING_EFFORT",
        category: "capabilities",
        label: "语音主脑思考强度",
        description: "实时语音对话时的推理深度（low 推荐 / medium / inherit 沿用智能体默认 / none 关闭思考）",
        default_value: "low",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_DECISION_ROUTER_ENABLED",
        category: "capabilities",
        label: "前置意图路由开关",
        description: "auto（配置了路由 URL 后自动启用）、true 或 false（关闭后自动回退 0-token 规则）",
        default_value: "auto",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_DECISION_ROUTER_URL",
        category: "capabilities",
        label: "前置意图路由地址",
        description: "可选：SystemOne / Clef-Flash 或兼容云端决策网关地址（如 http://127.0.0.1:8765/v1/systemone）",
        default_value: "",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_DECISION_ROUTER_MODEL",
        category: "capabilities",
        label: "前置意图路由模型",
        description: "可选：云端决策网关所需的模型标识",
        default_value: "",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_DECISION_ROUTER_API_KEY",
        category: "capabilities",
        label: "前置意图路由 API Key",
        description: "可选：托管决策网关的 Bearer 鉴权密钥",
        default_value: "",
        is_secret: true,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_EMBED_ENABLED",
        category: "capabilities",
        label: "向量嵌入 (Embedding) 开关",
        description: "auto（配置了 Embedding 地址后自动启用）、true 或 false（关闭后自动退回内置 SQLite FTS5 检索）",
        default_value: "auto",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_EMBED_ENDPOINT",
        category: "capabilities",
        label: "向量嵌入 (Embedding) 地址",
        description: "可选：OpenAI 兼容 /v1/embeddings 地址（支持 OpenAI / 硅基流动 / 火山或本地自建）",
        default_value: "",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_EMBED_MODEL",
        category: "capabilities",
        label: "向量嵌入 (Embedding) 模型",
        description: "可选：向量嵌入模型名称（如 text-embedding-3-small / qwen3-embedding-4b）",
        default_value: "",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_EMBED_API_KEY",
        category: "capabilities",
        label: "向量嵌入 (Embedding) API Key",
        description: "可选：云端 Embedding 接口所需的 Bearer 鉴权密钥",
        default_value: "",
        is_secret: true,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_RERANK_ENABLED",
        category: "capabilities",
        label: "检索重排 (Reranker) 开关",
        description: "auto（配置了 Rerank 地址后自动启用）、true 或 false（关闭后跳过精排）",
        default_value: "auto",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_RERANK_ENDPOINT",
        category: "capabilities",
        label: "检索重排 (Reranker) 地址",
        description: "可选：标准 /v1/rerank 接口地址（支持 Jina / Cohere / 硅基流动或本地 bge-reranker）",
        default_value: "",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_RERANK_MODEL",
        category: "capabilities",
        label: "检索重排 (Reranker) 模型",
        description: "可选：重排模型名称（如 bge-reranker-v2-m3 / jina-reranker-v2）",
        default_value: "",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_RERANK_API_KEY",
        category: "capabilities",
        label: "检索重排 (Reranker) API Key",
        description: "可选：云端 Rerank 接口所需的 Bearer 鉴权密钥",
        default_value: "",
        is_secret: true,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_SCREEN_VLM_ENABLED",
        category: "capabilities",
        label: "独立视觉看屏/定位 (Screen VLM) 开关",
        description: "auto（配置地址后自动启用）、true 或 false（关闭后自动使用主 LLM 多模态视觉，零本地探活）",
        default_value: "auto",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_SCREEN_VLM_ENDPOINT",
        category: "capabilities",
        label: "独立视觉看屏/定位地址",
        description: "可选：轻量云端 VLM 或本地 Qwen3-VL OpenAI 兼容 /v1 地址",
        default_value: "",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_SCREEN_VLM_MODEL",
        category: "capabilities",
        label: "独立视觉看屏/定位模型",
        description: "可选：视觉定位模型名称（如 Qwen3VL-4B-Instruct）",
        default_value: "",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_SCREEN_VLM_API_KEY",
        category: "capabilities",
        label: "独立视觉看屏/定位 API Key",
        description: "可选：云端 VLM 接口所需的 Bearer 鉴权密钥",
        default_value: "",
        is_secret: true,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_MOTOR_ENABLED",
        category: "capabilities",
        label: "视觉-动作操控小脑 (Visual-Motor) 开关",
        description: "auto（配置地址后启用）、true 或 false（纯云端/SaaS 建议关闭，自动走无障碍树 + 云端规划）",
        default_value: "auto",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_MOTOR_ENDPOINT",
        category: "capabilities",
        label: "视觉-动作操控小脑地址",
        description: "可选：本地 OpenSkydive-9B 等实时视觉动作模型 /v1 地址",
        default_value: "",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_MOTOR_MODEL",
        category: "capabilities",
        label: "视觉-动作操控小脑模型",
        description: "可选：实时视觉动作模型名称（如 OpenSkydive-9B-preview）",
        default_value: "",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_MOTOR_API_KEY",
        category: "capabilities",
        label: "视觉-动作操控小脑 API Key",
        description: "可选：视觉动作接口所需的 Bearer 鉴权密钥",
        default_value: "",
        is_secret: true,
        effect: ConfigEffect::Immediate,
    },
    // Runtime compaction & scheduler
    KnownConfigSpec {
        key: "ASTMORA_NEXT_SOFT_THRESHOLD_TOKENS",
        category: "runtime",
        label: "上下文软压缩阈值",
        description: "单会话 Token 达到该阈值时触发后台自动摘要压缩",
        default_value: "120000",
        is_secret: false,
        effect: ConfigEffect::RestartRequired,
    },
    KnownConfigSpec {
        key: "ASTMORA_NEXT_HARD_THRESHOLD_TOKENS",
        category: "runtime",
        label: "上下文硬压缩阈值",
        description: "单会话 Token 达到该阈值时强制同步压缩以防止超窗",
        default_value: "180000",
        is_secret: false,
        effect: ConfigEffect::RestartRequired,
    },
    KnownConfigSpec {
        key: "ASTMORA_NEXT_SCHEDULER_TICK_SECS",
        category: "runtime",
        label: "调度器心跳周期（秒）",
        description: "后台定时唤醒与任务扫描的轮询周期",
        default_value: "5",
        is_secret: false,
        effect: ConfigEffect::RestartRequired,
    },
    KnownConfigSpec {
        key: "ASTMORA_BOARD_CONTEXT_MODE",
        category: "runtime",
        label: "看板上下文尾注注入策略",
        description: "控制窗口注意力、主会话 DAG 与定时时间线如何以 KV-Cache 安全的增量尾注注入对话（auto=中枢始终+专员有状态时 / hub_only=仅中枢 / off=关闭）",
        default_value: "auto",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_STRICT_ATTENTION",
        category: "runtime",
        label: "内核强制窗口注意力闸门",
        description: "开启后每个窗口干活前必须设置当前焦点（window_attention），切换自动压入 LIFO 挂起栈，结束前必须清空焦点并排空挂起栈（1=开启 / 0=关闭）",
        default_value: "1",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "ASTMORA_NEXT_PROBE_INTERVAL_SECS",
        category: "runtime",
        label: "健康探测间隔（秒）",
        description: "运行时定期探测外部引擎与状态的间隔",
        default_value: "30",
        is_secret: false,
        effect: ConfigEffect::RestartRequired,
    },
    KnownConfigSpec {
        key: "ASTMORA_NEXT_PULSE_INTERVAL_SECS",
        category: "runtime",
        label: "主动脉冲巡检间隔（秒）",
        description: "开启主动脉冲的智能体自动巡检间隔",
        default_value: "60",
        is_secret: false,
        effect: ConfigEffect::RestartRequired,
    },
    KnownConfigSpec {
        key: "ASTMORA_NEXT_MCP_BRIDGE_TOKEN",
        category: "runtime",
        label: "MCP Bridge 鉴权令牌",
        description: "内部 MCP 工具桥接令牌（留空时每次启动自动随机生成）",
        default_value: "",
        is_secret: true,
        effect: ConfigEffect::RestartRequired,
    },
    // Server & distribution
    KnownConfigSpec {
        key: "ASTMORA_NEXT_BIND",
        category: "server",
        label: "服务监听地址",
        description: "服务端对外监听地址（如 127.0.0.1:8000 或 0.0.0.0:8000）",
        default_value: "127.0.0.1:8000",
        is_secret: false,
        effect: ConfigEffect::RestartRequired,
    },
    KnownConfigSpec {
        key: "ASTMORA_ANDROID_APK_DIR",
        category: "server",
        label: "Android OTA 目录",
        description: "存放 astmora.apk 与更新清单的目录路径，保存后立即生效",
        default_value: "",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "RUST_LOG",
        category: "server",
        label: "日志过滤级别",
        description: "tracing 日志过滤规则（如 astmora_server=info,astmora_core=info）",
        default_value: "astmora_server=info,astmora_core=info,tower_http=info",
        is_secret: false,
        effect: ConfigEffect::RestartRequired,
    },
    // Network & proxy
    KnownConfigSpec {
        key: "HTTP_PROXY",
        category: "network",
        label: "HTTP 代理地址",
        description: "供子进程、工具链与外部请求继承的 HTTP 代理（如 http://127.0.0.1:7890）",
        default_value: "",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "HTTPS_PROXY",
        category: "network",
        label: "HTTPS 代理地址",
        description: "供子进程、工具链与外部请求继承的 HTTPS 代理",
        default_value: "",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
    KnownConfigSpec {
        key: "NO_PROXY",
        category: "network",
        label: "代理豁免列表",
        description: "不走代理的主机名或网段，逗号分隔（如 localhost,127.0.0.1）",
        default_value: "",
        is_secret: false,
        effect: ConfigEffect::Immediate,
    },
];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConfigRecord {
    pub key: String,
    pub value: String,
    pub category: String,
    pub description: String,
    pub is_secret: bool,
    pub inject_env: bool,
    pub enabled: bool,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConfigItemView {
    pub key: String,
    pub category: String,
    pub label: String,
    pub description: String,
    pub value: String,
    pub has_value: bool,
    pub default_value: String,
    pub is_secret: bool,
    pub is_builtin: bool,
    pub inject_env: bool,
    pub enabled: bool,
    pub effect: ConfigEffect,
    pub source: ConfigSource,
    pub active_in_env: bool,
    pub restart_pending: bool,
    pub updated_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConfigCategoryMeta {
    pub id: String,
    pub label: String,
    pub description: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConfigSummary {
    pub total: usize,
    pub configured_count: usize,
    pub injected_count: usize,
    pub env_override_count: usize,
    pub secret_count: usize,
    pub custom_count: usize,
    pub restart_pending_count: usize,
}

#[derive(Clone, Debug, Deserialize)]
pub struct UpsertConfigItem {
    pub key: String,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub is_secret: Option<bool>,
    #[serde(default)]
    pub inject_env: Option<bool>,
    #[serde(default)]
    pub enabled: Option<bool>,
    /// When updating a secret item with an empty `value`, keep the previously stored secret.
    #[serde(default = "default_true")]
    pub preserve_secret_if_empty: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BootstrapInjectionReport {
    pub injected_keys: Vec<String>,
    pub skipped_external_overrides: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DotenvImportResult {
    pub imported: usize,
    pub updated_keys: Vec<String>,
    pub skipped: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConfigExport {
    pub dotenv: String,
    pub items: Vec<ConfigItemView>,
    pub include_secrets: bool,
}

#[derive(Default)]
struct EnvInjectionState {
    injected_keys: HashMap<String, String>,
    external_overrides: HashSet<String>,
    restart_pending_keys: HashSet<String>,
}

#[derive(Clone)]
pub struct ConfigStore {
    db: SharedSqlite,
    state: Arc<Mutex<EnvInjectionState>>,
}

impl ConfigStore {
    pub fn from_shared(db: SharedSqlite) -> Result<Self, DomainError> {
        let store = Self {
            db,
            state: Arc::new(Mutex::new(EnvInjectionState::default())),
        };
        store.init_schema()?;
        Ok(store)
    }

    pub fn in_memory() -> Result<Self, DomainError> {
        Self::from_shared(open_shared_in_memory()?)
    }

    /// Convenience helper for early startup before `AppState` exists.
    pub fn load_and_inject_from_path(
        db_path: &Path,
    ) -> Result<BootstrapInjectionReport, DomainError> {
        if let Some(parent) = db_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let shared = open_shared_sqlite(db_path)?;
        let store = Self::from_shared(shared)?;
        store.bootstrap_inject_env()
    }

    /// Read all enabled injectable environment variables directly from a SQLite path.
    pub fn collect_injectable_env_from_path(
        db_path: &Path,
    ) -> Result<BTreeMap<String, String>, DomainError> {
        if !db_path.is_file() {
            return Ok(BTreeMap::new());
        }
        let shared = open_shared_sqlite(db_path)?;
        let store = Self::from_shared(shared)?;
        store.collect_injectable_env()
    }

    fn init_schema(&self) -> Result<(), DomainError> {
        let conn = self.db.lock().expect("config sqlite mutex poisoned");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS system_configs (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL DEFAULT '',
                category TEXT NOT NULL DEFAULT 'custom',
                description TEXT NOT NULL DEFAULT '',
                is_secret INTEGER NOT NULL DEFAULT 0,
                inject_env INTEGER NOT NULL DEFAULT 1,
                enabled INTEGER NOT NULL DEFAULT 1,
                updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_system_configs_category
                ON system_configs(category, key);",
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(())
    }

    /// Load all enabled, env-injectable config items from SQLite and inject them into the
    /// current process environment. Pre-existing non-empty process env vars win on startup
    /// so explicit CLI/container overrides are always respected.
    pub fn bootstrap_inject_env(&self) -> Result<BootstrapInjectionReport, DomainError> {
        let records = self.list_raw_records()?;
        let mut guard = self.state.lock().expect("config env state mutex poisoned");
        let mut report = BootstrapInjectionReport::default();

        for rec in records {
            if is_internal_key(&rec.key) || is_protected_key(&rec.key) {
                continue;
            }
            if !rec.enabled || !rec.inject_env || rec.value.is_empty() {
                continue;
            }
            let existing_env = std::env::var_os(&rec.key)
                .map(|v| !v.is_empty())
                .unwrap_or(false);
            if existing_env && !guard.injected_keys.contains_key(&rec.key) {
                guard.external_overrides.insert(rec.key.clone());
                report.skipped_external_overrides.push(rec.key);
                continue;
            }
            std::env::set_var(&rec.key, &rec.value);
            guard.injected_keys.insert(rec.key.clone(), rec.value);
            report.injected_keys.push(rec.key);
        }

        // Also record external env overrides for known built-in specs that are set in env.
        for spec in KNOWN_CONFIG_SPECS {
            if guard.injected_keys.contains_key(spec.key) {
                continue;
            }
            if std::env::var_os(spec.key)
                .map(|v| !v.is_empty())
                .unwrap_or(false)
            {
                guard.external_overrides.insert(spec.key.to_owned());
            }
        }

        Ok(report)
    }

    /// Returns all enabled `inject_env` key-value pairs persisted in SQLite.
    pub fn collect_injectable_env(&self) -> Result<BTreeMap<String, String>, DomainError> {
        let records = self.list_raw_records()?;
        let mut out = BTreeMap::new();
        for rec in records {
            if is_internal_key(&rec.key) || is_protected_key(&rec.key) {
                continue;
            }
            if rec.enabled && rec.inject_env && !rec.value.is_empty() {
                out.insert(rec.key, rec.value);
            }
        }
        Ok(out)
    }

    /// Returns the raw (unmasked) value for an enabled config key stored in SQLite.
    pub fn get_enabled_value(&self, key: &str) -> Option<String> {
        let rec = self.get_raw_record(key).ok().flatten()?;
        if !rec.enabled {
            return None;
        }
        let trimmed = rec.value.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    }

    pub fn categories() -> Vec<ConfigCategoryMeta> {
        vec![
            ConfigCategoryMeta {
                id: "llm".to_owned(),
                label: "LLM 默认配置".to_owned(),
                description: "兜底 API 渠道与全局默认模型参数".to_owned(),
            },
            ConfigCategoryMeta {
                id: "capabilities".to_owned(),
                label: "增强能力与本地模型".to_owned(),
                description: "可选能力开关（语音 / 意图路由 / 向量检索 / 重排 / 视觉小脑），支持云端 BYOK 或自建本地模型".to_owned(),
            },
            ConfigCategoryMeta {
                id: "runtime".to_owned(),
                label: "运行时与调度".to_owned(),
                description: "上下文压缩阈值、心跳周期与 MCP 令牌".to_owned(),
            },
            ConfigCategoryMeta {
                id: "server".to_owned(),
                label: "服务与端口".to_owned(),
                description: "端口绑定、OTA 目录与日志级别".to_owned(),
            },
            ConfigCategoryMeta {
                id: "network".to_owned(),
                label: "网络与代理".to_owned(),
                description: "HTTP/HTTPS 代理配置，自动透传给子进程与工具".to_owned(),
            },
            ConfigCategoryMeta {
                id: "custom".to_owned(),
                label: "自定义环境变量".to_owned(),
                description: "任意第三方 API Key、工具链与脚本所需的环境变量".to_owned(),
            },
        ]
    }

    pub fn list_views(
        &self,
        category_filter: Option<&str>,
    ) -> Result<(Vec<ConfigItemView>, ConfigSummary), DomainError> {
        let records = self.list_raw_records()?;
        let mut db_map: HashMap<String, ConfigRecord> = HashMap::new();
        for rec in records {
            if !is_internal_key(&rec.key) {
                db_map.insert(rec.key.clone(), rec);
            }
        }

        let guard = self.state.lock().expect("config env state mutex poisoned");
        let mut all_views = Vec::new();
        let mut seen = HashSet::new();

        for spec in KNOWN_CONFIG_SPECS {
            seen.insert(spec.key.to_owned());
            let rec = db_map.get(spec.key);
            all_views.push(build_view(Some(spec), rec, &guard));
        }

        let mut custom_records: Vec<&ConfigRecord> = db_map
            .values()
            .filter(|rec| !seen.contains(&rec.key))
            .collect();
        custom_records.sort_by(|a, b| a.category.cmp(&b.category).then(a.key.cmp(&b.key)));

        for rec in custom_records {
            all_views.push(build_view(None, Some(rec), &guard));
        }

        let summary = ConfigSummary {
            total: all_views.len(),
            configured_count: all_views
                .iter()
                .filter(|v| {
                    matches!(
                        v.source,
                        ConfigSource::Database | ConfigSource::EnvOverride | ConfigSource::EnvOnly
                    )
                })
                .count(),
            injected_count: all_views
                .iter()
                .filter(|v| v.active_in_env && v.source == ConfigSource::Database)
                .count(),
            env_override_count: all_views
                .iter()
                .filter(|v| matches!(v.source, ConfigSource::EnvOverride | ConfigSource::EnvOnly))
                .count(),
            secret_count: all_views
                .iter()
                .filter(|v| v.is_secret && v.has_value)
                .count(),
            custom_count: all_views.iter().filter(|v| !v.is_builtin).count(),
            restart_pending_count: all_views.iter().filter(|v| v.restart_pending).count(),
        };

        let cat_filter = category_filter
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "all");
        let filtered = match cat_filter {
            Some(cat) => all_views
                .into_iter()
                .filter(|v| v.category.eq_ignore_ascii_case(cat))
                .collect(),
            None => all_views,
        };

        Ok((filtered, summary))
    }

    pub fn upsert_item(&self, input: UpsertConfigItem) -> Result<ConfigItemView, DomainError> {
        let key = validate_config_key(&input.key)?;
        if is_protected_key(&key) {
            return Err(DomainError::InvalidInput(format!(
                "configuration key '{key}' is managed by the supervisor and cannot be edited"
            )));
        }

        let spec = find_known_spec(&key);
        let existing = self.get_raw_record(&key)?;

        let is_secret = input
            .is_secret
            .or_else(|| existing.as_ref().map(|r| r.is_secret))
            .or_else(|| spec.map(|s| s.is_secret))
            .unwrap_or_else(|| looks_like_secret_key(&key));

        let final_value = if is_secret && input.value.is_empty() && input.preserve_secret_if_empty {
            existing
                .as_ref()
                .map(|r| r.value.clone())
                .unwrap_or_default()
        } else {
            input.value
        };

        let category = normalize_category(
            input
                .category
                .as_deref()
                .or_else(|| existing.as_ref().map(|r| r.category.as_str()))
                .or_else(|| spec.map(|s| s.category))
                .unwrap_or("custom"),
        );

        let description = input
            .description
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                existing
                    .as_ref()
                    .map(|r| r.description.clone())
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| spec.map(|s| s.description.to_owned()))
            .unwrap_or_default();

        let inject_env = input
            .inject_env
            .or_else(|| existing.as_ref().map(|r| r.inject_env))
            .unwrap_or(true);

        let enabled = input
            .enabled
            .or_else(|| existing.as_ref().map(|r| r.enabled))
            .unwrap_or(true);

        let now = Utc::now().to_rfc3339();
        let record = ConfigRecord {
            key: key.clone(),
            value: final_value,
            category,
            description,
            is_secret,
            inject_env,
            enabled,
            updated_at: now,
        };

        {
            let conn = self.db.lock().expect("config sqlite mutex poisoned");
            conn.execute(
                "INSERT INTO system_configs
                    (key, value, category, description, is_secret, inject_env, enabled, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(key) DO UPDATE SET
                    value = excluded.value,
                    category = excluded.category,
                    description = excluded.description,
                    is_secret = excluded.is_secret,
                    inject_env = excluded.inject_env,
                    enabled = excluded.enabled,
                    updated_at = excluded.updated_at",
                params![
                    record.key,
                    record.value,
                    record.category,
                    record.description,
                    if record.is_secret { 1 } else { 0 },
                    if record.inject_env { 1 } else { 0 },
                    if record.enabled { 1 } else { 0 },
                    record.updated_at,
                ],
            )
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        }

        let mut guard = self.state.lock().expect("config env state mutex poisoned");
        if record.enabled && record.inject_env && !record.value.is_empty() {
            std::env::set_var(&record.key, &record.value);
            guard.external_overrides.remove(&record.key);
            guard
                .injected_keys
                .insert(record.key.clone(), record.value.clone());
        } else if guard.injected_keys.remove(&record.key).is_some() {
            std::env::remove_var(&record.key);
        }

        if spec
            .map(|s| s.effect == ConfigEffect::RestartRequired)
            .unwrap_or(false)
        {
            guard.restart_pending_keys.insert(record.key.clone());
        }

        Ok(build_view(spec, Some(&record), &guard))
    }

    pub fn delete_item(&self, raw_key: &str) -> Result<bool, DomainError> {
        let key = validate_config_key(raw_key)?;
        if is_protected_key(&key) {
            return Err(DomainError::InvalidInput(format!(
                "configuration key '{key}' is managed by the supervisor and cannot be deleted"
            )));
        }

        let deleted = {
            let conn = self.db.lock().expect("config sqlite mutex poisoned");
            conn.execute("DELETE FROM system_configs WHERE key = ?1", params![key])
                .map_err(|e| DomainError::Storage(e.to_string()))?
                > 0
        };

        let mut guard = self.state.lock().expect("config env state mutex poisoned");
        if guard.injected_keys.remove(&key).is_some() {
            std::env::remove_var(&key);
        }
        if deleted
            && find_known_spec(&key)
                .map(|s| s.effect == ConfigEffect::RestartRequired)
                .unwrap_or(false)
        {
            guard.restart_pending_keys.insert(key);
        }

        Ok(deleted)
    }

    pub fn import_dotenv(
        &self,
        raw: &str,
        default_category: Option<&str>,
        overwrite: bool,
    ) -> Result<DotenvImportResult, DomainError> {
        let mut updated_keys = Vec::new();
        let mut skipped = Vec::new();

        for (idx, raw_line) in raw.lines().enumerate() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let stripped = line.strip_prefix("export ").map(str::trim).unwrap_or(line);
            let Some((raw_key, raw_val)) = stripped.split_once('=') else {
                skipped.push(format!("line {}: missing '='", idx + 1));
                continue;
            };
            let key = match validate_config_key(raw_key) {
                Ok(k) => k,
                Err(err) => {
                    skipped.push(format!("line {}: {err}", idx + 1));
                    continue;
                }
            };
            if is_protected_key(&key) {
                skipped.push(format!("{key}: protected supervisor key"));
                continue;
            }
            if !overwrite {
                if let Some(existing) = self.get_raw_record(&key)? {
                    if !existing.value.is_empty() {
                        skipped.push(format!("{key}: already configured"));
                        continue;
                    }
                }
            }
            let value = unquote_dotenv_value(raw_val.trim());
            let spec = find_known_spec(&key);
            let cat = spec
                .map(|s| s.category.to_owned())
                .or_else(|| default_category.map(normalize_category))
                .unwrap_or_else(|| "custom".to_owned());

            self.upsert_item(UpsertConfigItem {
                key: key.clone(),
                value,
                category: Some(cat),
                description: None,
                is_secret: None,
                inject_env: Some(true),
                enabled: Some(true),
                preserve_secret_if_empty: false,
            })?;
            updated_keys.push(key);
        }

        Ok(DotenvImportResult {
            imported: updated_keys.len(),
            updated_keys,
            skipped,
        })
    }

    pub fn export_snapshot(&self, include_secrets: bool) -> Result<ConfigExport, DomainError> {
        let records = self.list_raw_records()?;
        let (views, _) = self.list_views(None)?;
        let raw_map: HashMap<String, String> = records
            .into_iter()
            .filter(|r| !is_internal_key(&r.key) && r.enabled)
            .map(|r| (r.key, r.value))
            .collect();

        let mut dotenv_lines = vec![
            "# Astmora Config Center Export".to_owned(),
            format!("# Generated at {}", Utc::now().to_rfc3339()),
        ];

        for item in &views {
            if !item.enabled || !item.inject_env || !item.has_value {
                continue;
            }
            let raw_val = if item.is_secret && !include_secrets {
                item.value.clone()
            } else if let Some(v) = raw_map.get(&item.key) {
                v.clone()
            } else if let Ok(env_v) = std::env::var(&item.key) {
                env_v
            } else {
                continue;
            };
            dotenv_lines.push(format!("{}={}", item.key, format_dotenv_value(&raw_val)));
        }

        Ok(ConfigExport {
            dotenv: dotenv_lines.join("\n") + "\n",
            items: views,
            include_secrets,
        })
    }

    pub fn load_security_policy(&self) -> Result<Option<SecurityPolicy>, DomainError> {
        let Some(rec) = self.get_raw_record(INTERNAL_SECURITY_POLICY_KEY)? else {
            return Ok(None);
        };
        if rec.value.trim().is_empty() {
            return Ok(None);
        }
        let policy = serde_json::from_str::<SecurityPolicy>(&rec.value)
            .map_err(|e| DomainError::Storage(format!("invalid persisted security policy: {e}")))?;
        Ok(Some(policy))
    }

    pub fn save_security_policy(&self, policy: &SecurityPolicy) -> Result<(), DomainError> {
        let serialized = serde_json::to_string(policy)
            .map_err(|e| DomainError::Storage(format!("serialize security policy: {e}")))?;
        let now = Utc::now().to_rfc3339();
        let conn = self.db.lock().expect("config sqlite mutex poisoned");
        conn.execute(
            "INSERT INTO system_configs
                (key, value, category, description, is_secret, inject_env, enabled, updated_at)
             VALUES (?1, ?2, 'internal', 'Persisted runtime security policy', 0, 0, 1, ?3)
             ON CONFLICT(key) DO UPDATE SET
                value = excluded.value,
                updated_at = excluded.updated_at",
            params![INTERNAL_SECURITY_POLICY_KEY, serialized, now],
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(())
    }

    pub fn load_internal_json<T: serde::de::DeserializeOwned>(
        &self,
        key: &str,
    ) -> Result<Option<T>, DomainError> {
        let Some(rec) = self.get_raw_record(key)? else {
            return Ok(None);
        };
        if rec.value.trim().is_empty() {
            return Ok(None);
        }
        let parsed = serde_json::from_str::<T>(&rec.value).map_err(|e| {
            DomainError::Storage(format!("invalid persisted internal config {key}: {e}"))
        })?;
        Ok(Some(parsed))
    }

    pub fn save_internal_json<T: Serialize>(
        &self,
        key: &str,
        description: &str,
        value: &T,
    ) -> Result<(), DomainError> {
        let serialized = serde_json::to_string(value)
            .map_err(|e| DomainError::Storage(format!("serialize internal config {key}: {e}")))?;
        let now = Utc::now().to_rfc3339();
        let conn = self.db.lock().expect("config sqlite mutex poisoned");
        conn.execute(
            "INSERT INTO system_configs
                (key, value, category, description, is_secret, inject_env, enabled, updated_at)
             VALUES (?1, ?2, 'internal', ?3, 0, 0, 1, ?4)
             ON CONFLICT(key) DO UPDATE SET
                value = excluded.value,
                description = excluded.description,
                updated_at = excluded.updated_at",
            params![key, serialized, description, now],
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(())
    }

    fn list_raw_records(&self) -> Result<Vec<ConfigRecord>, DomainError> {
        let conn = self.db.lock().expect("config sqlite mutex poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT key, value, category, description, is_secret, inject_env, enabled, updated_at
                 FROM system_configs
                 ORDER BY category ASC, key ASC",
            )
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map([], row_to_record)
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| DomainError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    fn get_raw_record(&self, key: &str) -> Result<Option<ConfigRecord>, DomainError> {
        let conn = self.db.lock().expect("config sqlite mutex poisoned");
        conn.query_row(
            "SELECT key, value, category, description, is_secret, inject_env, enabled, updated_at
             FROM system_configs
             WHERE key = ?1",
            params![key],
            row_to_record,
        )
        .optional()
        .map_err(|e| DomainError::Storage(e.to_string()))
    }
}

fn row_to_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<ConfigRecord> {
    Ok(ConfigRecord {
        key: row.get(0)?,
        value: row.get(1)?,
        category: row.get(2)?,
        description: row.get(3)?,
        is_secret: row.get::<_, i64>(4)? != 0,
        inject_env: row.get::<_, i64>(5)? != 0,
        enabled: row.get::<_, i64>(6)? != 0,
        updated_at: row.get(7)?,
    })
}

fn build_view(
    spec: Option<&KnownConfigSpec>,
    rec: Option<&ConfigRecord>,
    state: &EnvInjectionState,
) -> ConfigItemView {
    let key = rec
        .map(|r| r.key.clone())
        .or_else(|| spec.map(|s| s.key.to_owned()))
        .unwrap_or_default();
    let is_builtin = spec.is_some();
    let category = rec
        .map(|r| r.category.clone())
        .or_else(|| spec.map(|s| s.category.to_owned()))
        .unwrap_or_else(|| "custom".to_owned());
    let label = spec
        .map(|s| s.label.to_owned())
        .unwrap_or_else(|| key.clone());
    let description = rec
        .map(|r| r.description.clone())
        .filter(|s| !s.is_empty())
        .or_else(|| spec.map(|s| s.description.to_owned()))
        .unwrap_or_default();
    let default_value = spec.map(|s| s.default_value.to_owned()).unwrap_or_default();
    let is_secret = rec
        .map(|r| r.is_secret)
        .or_else(|| spec.map(|s| s.is_secret))
        .unwrap_or_else(|| looks_like_secret_key(&key));
    let inject_env = rec.map(|r| r.inject_env).unwrap_or(true);
    let enabled = rec.map(|r| r.enabled).unwrap_or(true);
    let effect = spec.map(|s| s.effect).unwrap_or(ConfigEffect::Immediate);

    let env_val = std::env::var(&key).ok().filter(|v| !v.is_empty());
    let active_in_env = env_val.is_some();

    let (source, effective_raw) = if state.external_overrides.contains(&key) && env_val.is_some() {
        (ConfigSource::EnvOverride, env_val.unwrap_or_default())
    } else if let Some(r) = rec.filter(|r| !r.value.is_empty()) {
        (ConfigSource::Database, r.value.clone())
    } else if let Some(ev) = env_val {
        (ConfigSource::EnvOnly, ev)
    } else if !default_value.is_empty() {
        (ConfigSource::Default, default_value.clone())
    } else {
        (ConfigSource::Unset, String::new())
    };

    let has_value = !effective_raw.is_empty() && source != ConfigSource::Default;
    let display_value = if is_secret {
        if has_value {
            mask_secret(&effective_raw)
        } else {
            String::new()
        }
    } else if has_value {
        effective_raw
    } else {
        String::new()
    };

    ConfigItemView {
        key: key.clone(),
        category,
        label,
        description,
        value: display_value,
        has_value,
        default_value,
        is_secret,
        is_builtin,
        inject_env,
        enabled,
        effect,
        source,
        active_in_env,
        restart_pending: state.restart_pending_keys.contains(&key),
        updated_at: rec.map(|r| r.updated_at.clone()).unwrap_or_default(),
    }
}

pub fn find_known_spec(key: &str) -> Option<&'static KnownConfigSpec> {
    KNOWN_CONFIG_SPECS.iter().find(|s| s.key == key)
}

pub fn is_protected_key(key: &str) -> bool {
    PROTECTED_KEYS.contains(&key)
}

fn is_internal_key(key: &str) -> bool {
    key.starts_with("__astmora.")
}

pub fn validate_config_key(raw: &str) -> Result<String, DomainError> {
    let key = raw.trim();
    if key.is_empty() {
        return Err(DomainError::InvalidInput(
            "config key cannot be empty".into(),
        ));
    }
    if key.len() > 128 {
        return Err(DomainError::InvalidInput(
            "config key exceeds 128 characters".into(),
        ));
    }
    if is_internal_key(key) {
        return Err(DomainError::InvalidInput(
            "internal '__astmora.*' config keys cannot be modified directly".into(),
        ));
    }
    let mut chars = key.chars();
    let first = chars.next().unwrap();
    if !(first.is_ascii_alphabetic() || first == '_') {
        return Err(DomainError::InvalidInput(format!(
            "invalid config key '{key}': must start with an ASCII letter or '_'"
        )));
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(DomainError::InvalidInput(format!(
            "invalid config key '{key}': only ASCII letters, digits, and '_' are allowed"
        )));
    }
    Ok(key.to_owned())
}

fn normalize_category(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "llm" => "llm".to_owned(),
        "capabilities" => "capabilities".to_owned(),
        "runtime" => "runtime".to_owned(),
        "server" => "server".to_owned(),
        "network" => "network".to_owned(),
        _ => "custom".to_owned(),
    }
}

pub fn looks_like_secret_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    [
        "KEY",
        "SECRET",
        "TOKEN",
        "PASSWORD",
        "PASSWD",
        "CREDENTIAL",
        "PRIVATE",
        "AUTH",
    ]
    .iter()
    .any(|kw| upper.contains(kw))
}

pub fn mask_secret(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    if chars.is_empty() {
        return String::new();
    }
    if chars.len() <= 8 {
        return "••••••••".to_owned();
    }
    let prefix: String = chars[..3].iter().collect();
    let suffix: String = chars[chars.len() - 4..].iter().collect();
    format!("{prefix}••••{suffix}")
}

fn unquote_dotenv_value(raw: &str) -> String {
    if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
        let inner = &raw[1..raw.len() - 1];
        return inner
            .replace("\\n", "\n")
            .replace("\\r", "\r")
            .replace("\\t", "\t")
            .replace("\\\"", "\"")
            .replace("\\\\", "\\");
    }
    if raw.len() >= 2 && raw.starts_with('\'') && raw.ends_with('\'') {
        return raw[1..raw.len() - 1].to_owned();
    }
    // Strip inline comment only when preceded by whitespace.
    if let Some(pos) = raw.find(" #") {
        return raw[..pos].trim_end().to_owned();
    }
    raw.to_owned()
}

fn format_dotenv_value(val: &str) -> String {
    if val.is_empty() {
        return String::new();
    }
    let needs_quotes = val
        .chars()
        .any(|c| c.is_whitespace() || c == '#' || c == '"' || c == '\'' || c == '\n' || c == '\r');
    if !needs_quotes {
        return val.to_owned();
    }
    let escaped = val
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r");
    format!("\"{escaped}\"")
}
