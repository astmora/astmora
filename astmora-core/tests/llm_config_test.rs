//! LLM 配置 / 路由层的纯函数集成测试。
//!
//! 覆盖范围（全部为不触网、无 IO 的纯函数，断言以 `src/llm/types.rs` 与
//! `src/llm/vendor.rs` 的实际实现为准）：
//! 1. `Protocol::parse` 的别名解析、大小写/空白归一化与非法值拒绝；
//! 2. `Protocol` 的 serde 别名（`open_ai_chat` / `open_ai_responses`）与
//!    `default_path` / `as_str` 的稳定取值；
//! 3. `ModelRoute::url()` 的 URL 拼装：base_url 尾斜杠裁剪、`/v1` 段去重、
//!    endpoint_path 缺失/空白时回落到协议默认路径；
//! 4. `Vendor::resolve` 的显式 vendor 字符串解析与未知场景的启发式兜底；
//! 5. `Vendor::effective_protocol` 与 `ModelRoute::effective_protocol` 的
//!    协议降级及 `strict_protocol` 绕过逻辑。
//!
//! 为什么选这些断言：这几处是「配置文本 -> 实际请求地址 / 实际协议」链路上的
//! 纯函数转换，属于最容易在重构中被无意改坏、又最难靠端到端用例发现的部分
//! （改坏了通常表现为线上 404 或上游协议报错，而不是编译失败）。把它们钉死在
//! 集成测试里，可以不启动任何服务就验证协议别名、路径去重与厂商兜底策略。

use astmora_core::llm::{ModelConfig, ModelRoute, Protocol, ProviderConfig, Vendor};
use serde_json::json;

/// 构造一条最小可用的路由，避免每个用例重复填写无关字段。
fn route(
    vendor: Vendor,
    protocol: Protocol,
    base_url: &str,
    endpoint_path: Option<&str>,
    strict_protocol: bool,
) -> ModelRoute {
    ModelRoute {
        model_id: "test-model".to_owned(),
        provider_id: "test-provider".to_owned(),
        vendor,
        protocol,
        upstream_model: "test-upstream".to_owned(),
        base_url: base_url.to_owned(),
        endpoint_path: endpoint_path.map(str::to_owned),
        api_key: String::new(),
        extra_headers: json!({}),
        context_tokens: 128_000,
        strict_protocol,
    }
}

#[test]
fn protocol_parse_accepts_aliases() {
    assert_eq!(Protocol::parse("chat"), Ok(Protocol::OpenAiChat));
    assert_eq!(
        Protocol::parse("chat_completions"),
        Ok(Protocol::OpenAiChat)
    );
    assert_eq!(Protocol::parse("openai_chat"), Ok(Protocol::OpenAiChat));
    assert_eq!(Protocol::parse("responses"), Ok(Protocol::OpenAiResponses));
    assert_eq!(
        Protocol::parse("openai_responses"),
        Ok(Protocol::OpenAiResponses)
    );
    assert_eq!(
        Protocol::parse("anthropic"),
        Ok(Protocol::AnthropicMessages)
    );
    assert_eq!(
        Protocol::parse("anthropic_messages"),
        Ok(Protocol::AnthropicMessages)
    );
    assert_eq!(
        Protocol::parse("messages"),
        Ok(Protocol::AnthropicMessages)
    );
    // 空串等价于 openai_chat（与 `Protocol` 的 `Default` 一致）。
    assert_eq!(Protocol::parse(""), Ok(Protocol::OpenAiChat));
}

#[test]
fn protocol_parse_normalizes_case_and_whitespace() {
    assert_eq!(Protocol::parse("  CHAT  "), Ok(Protocol::OpenAiChat));
    assert_eq!(
        Protocol::parse(" OpenAI_Responses "),
        Ok(Protocol::OpenAiResponses)
    );
    assert_eq!(
        Protocol::parse("Chat_Completions"),
        Ok(Protocol::OpenAiChat)
    );
    assert_eq!(
        Protocol::parse("  Anthropic_Messages "),
        Ok(Protocol::AnthropicMessages)
    );
}

#[test]
fn protocol_parse_rejects_unknown_values() {
    for raw in ["bedrock", "gpt-4", "open_ai_chat", "open_ai_responses"] {
        let err = Protocol::parse(raw).unwrap_err();
        assert!(
            err.starts_with("unsupported protocol:"),
            "unexpected error for {raw}: {err}"
        );
        assert!(err.contains(raw), "error should mention {raw}: {err}");
    }
}

#[test]
fn protocol_serde_accepts_open_ai_aliases() {
    // `open_ai_chat` / `open_ai_responses` 只在 serde 别名层被接受，
    // `Protocol::parse` 并不认识这两个写法（见上一条用例）。
    let chat: Protocol = serde_json::from_str("\"open_ai_chat\"").unwrap();
    assert_eq!(chat, Protocol::OpenAiChat);
    let responses: Protocol = serde_json::from_str("\"open_ai_responses\"").unwrap();
    assert_eq!(responses, Protocol::OpenAiResponses);

    let chat_alias: Protocol = serde_json::from_str("\"chat\"").unwrap();
    assert_eq!(chat_alias, Protocol::OpenAiChat);
    let responses_alias: Protocol = serde_json::from_str("\"responses\"").unwrap();
    assert_eq!(responses_alias, Protocol::OpenAiResponses);
    let anth_alias: Protocol = serde_json::from_str("\"anthropic\"").unwrap();
    assert_eq!(anth_alias, Protocol::AnthropicMessages);

    assert!(serde_json::from_str::<Protocol>("\"bedrock\"").is_err());
    // 序列化始终回落到规范名。
    assert_eq!(
        serde_json::to_string(&Protocol::OpenAiChat).unwrap(),
        "\"openai_chat\""
    );
    assert_eq!(
        serde_json::to_string(&Protocol::OpenAiResponses).unwrap(),
        "\"openai_responses\""
    );
    assert_eq!(
        serde_json::to_string(&Protocol::AnthropicMessages).unwrap(),
        "\"anthropic_messages\""
    );
}

#[test]
fn protocol_default_path_is_stable() {
    assert_eq!(Protocol::OpenAiChat.default_path(), "/v1/chat/completions");
    assert_eq!(Protocol::OpenAiResponses.default_path(), "/v1/responses");
    assert_eq!(Protocol::AnthropicMessages.default_path(), "/v1/messages");
    assert_eq!(Protocol::OpenAiChat.as_str(), "openai_chat");
    assert_eq!(Protocol::OpenAiResponses.as_str(), "openai_responses");
    assert_eq!(
        Protocol::AnthropicMessages.as_str(),
        "anthropic_messages"
    );
    assert_eq!(Protocol::default(), Protocol::OpenAiChat);
}

#[test]
fn model_route_url_trims_trailing_slash() {
    let r = route(
        Vendor::OpenAi,
        Protocol::OpenAiChat,
        "https://api.example.com/",
        None,
        false,
    );
    assert_eq!(
        r.url(Protocol::OpenAiChat),
        "https://api.example.com/v1/chat/completions"
    );
}

#[test]
fn model_route_url_dedupes_v1_segment() {
    // base_url 自带 /v1，path 也以 /v1/ 开头 -> 去掉重复的 /v1 段。
    let r = route(
        Vendor::OpenAi,
        Protocol::OpenAiChat,
        "https://api.example.com/v1",
        None,
        false,
    );
    assert_eq!(
        r.url(Protocol::OpenAiChat),
        "https://api.example.com/v1/chat/completions"
    );

    // base_url 带尾斜杠时先裁剪，再走同一套去重逻辑。
    let r = route(
        Vendor::OpenAi,
        Protocol::OpenAiChat,
        "https://api.example.com/v1/",
        None,
        false,
    );
    assert_eq!(
        r.url(Protocol::OpenAiChat),
        "https://api.example.com/v1/chat/completions"
    );

    // base_url 不含 /v1 时不做任何裁剪。
    let r = route(
        Vendor::OpenAi,
        Protocol::OpenAiChat,
        "https://api.example.com",
        None,
        false,
    );
    assert_eq!(
        r.url(Protocol::OpenAiChat),
        "https://api.example.com/v1/chat/completions"
    );
}

#[test]
fn model_route_url_uses_default_path_without_endpoint() {
    let r = route(
        Vendor::OpenAi,
        Protocol::OpenAiResponses,
        "https://api.example.com",
        None,
        false,
    );
    assert_eq!(
        r.url(Protocol::OpenAiResponses),
        "https://api.example.com/v1/responses"
    );

    // endpoint_path 为空白串时同样回落到协议默认路径。
    let r = route(
        Vendor::OpenAi,
        Protocol::OpenAiChat,
        "https://api.example.com",
        Some("   "),
        false,
    );
    assert_eq!(
        r.url(Protocol::OpenAiChat),
        "https://api.example.com/v1/chat/completions"
    );
}

#[test]
fn model_route_url_uses_explicit_endpoint_path() {
    let r = route(
        Vendor::OpenAi,
        Protocol::OpenAiResponses,
        "https://api.example.com",
        Some("/v1/responses"),
        false,
    );
    assert_eq!(
        r.url(Protocol::OpenAiResponses),
        "https://api.example.com/v1/responses"
    );

    // 自定义路径同样享受 /v1 去重。
    let r = route(
        Vendor::OpenAi,
        Protocol::OpenAiChat,
        "https://api.example.com/v1",
        Some("/v1/custom/path"),
        false,
    );
    assert_eq!(
        r.url(Protocol::OpenAiChat),
        "https://api.example.com/v1/custom/path"
    );

    // 不以 /v1/ 开头的自定义路径不会被裁剪。
    let r = route(
        Vendor::OpenAi,
        Protocol::OpenAiChat,
        "https://api.example.com",
        Some("/custom/path"),
        false,
    );
    assert_eq!(
        r.url(Protocol::OpenAiChat),
        "https://api.example.com/custom/path"
    );
}

#[test]
fn vendor_resolve_prefers_explicit_vendor_string() {
    assert_eq!(
        Vendor::resolve("minimax", "p", "https://example.com", "m"),
        Vendor::MiniMax
    );
    assert_eq!(
        Vendor::resolve("glm", "p", "https://example.com", "m"),
        Vendor::Glm
    );
    assert_eq!(
        Vendor::resolve("zhipu", "p", "https://example.com", "m"),
        Vendor::Glm
    );
    assert_eq!(
        Vendor::resolve("kimi", "p", "https://example.com", "m"),
        Vendor::Kimi
    );
    assert_eq!(
        Vendor::resolve("moonshot", "p", "https://example.com", "m"),
        Vendor::Kimi
    );
    assert_eq!(
        Vendor::resolve("deepseek", "p", "https://example.com", "m"),
        Vendor::DeepSeek
    );
    assert_eq!(
        Vendor::resolve("volcark", "p", "https://example.com", "m"),
        Vendor::VolcArk
    );
    assert_eq!(
        Vendor::resolve("doubao", "p", "https://example.com", "m"),
        Vendor::VolcArk
    );
    assert_eq!(
        Vendor::resolve("openai", "p", "https://example.com", "m"),
        Vendor::OpenAi
    );
    // 显式 vendor 字符串大小写不敏感且允许前后空白。
    assert_eq!(
        Vendor::resolve("  MiniMax  ", "p", "https://example.com", "m"),
        Vendor::MiniMax
    );
}

#[test]
fn vendor_resolve_falls_back_to_openai() {
    // vendor 为空、且 provider / base_url / model 都无法识别时落到 OpenAi 默认。
    assert_eq!(
        Vendor::resolve("", "custom", "https://example.com/v1", "my-model"),
        Vendor::OpenAi
    );
    assert_eq!(Vendor::resolve("", "", "", ""), Vendor::OpenAi);
    assert_eq!(Vendor::default(), Vendor::OpenAi);
    assert_eq!(Vendor::OpenAi.as_str(), "openai");
}

#[test]
fn vendor_resolve_heuristics_detect_known_endpoints() {
    assert_eq!(
        Vendor::resolve("", "mm", "https://api.minimaxi.com/v1", "MiniMax-M3"),
        Vendor::MiniMax
    );
    assert_eq!(
        Vendor::resolve("", "zhipu", "https://open.bigmodel.cn/api/paas/v4", "glm-5"),
        Vendor::Glm
    );
    assert_eq!(
        Vendor::resolve("", "moonshot", "https://api.kimi.com/coding/v1", "k3"),
        Vendor::Kimi
    );
    assert_eq!(
        Vendor::resolve("", "ds", "https://api.deepseek.com/v1", "deepseek-reasoner"),
        Vendor::DeepSeek
    );
    assert_eq!(
        Vendor::resolve(
            "",
            "ark",
            "https://ark.cn-beijing.volces.com/api/v3",
            "ep-1"
        ),
        Vendor::VolcArk
    );
    // 仅靠模型名也能识别。
    assert_eq!(
        Vendor::resolve("", "p", "https://example.com/v1", "glm-4.6"),
        Vendor::Glm
    );
    assert_eq!(
        Vendor::resolve("", "p", "https://example.com/v1", "doubao-pro"),
        Vendor::VolcArk
    );
}

#[test]
fn vendor_effective_protocol_downgrades_minimax_responses() {
    // MiniMax 的前缀缓存只在 Chat Completions 上可靠，配置 Responses 时降级。
    assert_eq!(
        Vendor::MiniMax.effective_protocol(Protocol::OpenAiResponses),
        Protocol::OpenAiChat
    );
    assert_eq!(
        Vendor::MiniMax.effective_protocol(Protocol::OpenAiChat),
        Protocol::OpenAiChat
    );
    // 其它厂商不做降级。
    for vendor in [
        Vendor::Glm,
        Vendor::Kimi,
        Vendor::DeepSeek,
        Vendor::VolcArk,
        Vendor::OpenAi,
    ] {
        assert_eq!(
            vendor.effective_protocol(Protocol::OpenAiResponses),
            Protocol::OpenAiResponses
        );
        assert_eq!(
            vendor.effective_protocol(Protocol::OpenAiChat),
            Protocol::OpenAiChat
        );
    }
}

#[test]
fn model_route_effective_protocol_respects_strict_flag() {
    // 非 strict：走厂商降级策略。
    let r = route(
        Vendor::MiniMax,
        Protocol::OpenAiResponses,
        "https://api.example.com",
        None,
        false,
    );
    assert_eq!(r.effective_protocol(), Protocol::OpenAiChat);

    // strict：绕过厂商策略，保留配置协议。
    let r = route(
        Vendor::MiniMax,
        Protocol::OpenAiResponses,
        "https://api.example.com",
        None,
        true,
    );
    assert_eq!(r.effective_protocol(), Protocol::OpenAiResponses);

    // 非 MiniMax 厂商在两种模式下都保持原协议。
    let r = route(
        Vendor::OpenAi,
        Protocol::OpenAiResponses,
        "https://api.example.com",
        None,
        false,
    );
    assert_eq!(r.effective_protocol(), Protocol::OpenAiResponses);
}

#[test]
fn provider_config_defaults_are_applied_on_deserialize() {
    let provider: ProviderConfig =
        serde_json::from_str(r#"{"id":"p1","base_url":"https://api.example.com/v1"}"#).unwrap();
    assert_eq!(provider.id, "p1");
    assert_eq!(provider.vendor, "");
    assert_eq!(provider.api_key, "");
    assert_eq!(provider.default_protocol, Protocol::OpenAiChat);
    assert_eq!(provider.extra_headers, json!({}));
    assert!(provider.enabled);
}

#[test]
fn model_config_defaults_are_applied_on_deserialize() {
    let model: ModelConfig =
        serde_json::from_str(r#"{"id":"m1","provider_id":"p1","upstream_model":"gpt-5.4"}"#)
            .unwrap();
    assert_eq!(model.protocol, Protocol::OpenAiChat);
    assert_eq!(model.endpoint_path, None);
    assert_eq!(model.context_tokens, 128_000);
    assert!(model.enabled);
}
