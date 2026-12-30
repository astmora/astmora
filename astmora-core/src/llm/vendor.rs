use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use super::types::{CompletionRequest, Protocol, ToolChoice};

/// Vendor policy encapsulating provider-specific parameter and protocol quirks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Vendor {
    MiniMax,
    Glm,
    Kimi,
    DeepSeek,
    VolcArk,
    Grok,
    Anthropic,
    #[default]
    OpenAi,
}

impl Vendor {
    /// Resolve vendor from an explicit vendor string or fallback heuristics on provider/url/model.
    ///
    /// NOTE: Intentionally does NOT infer `Vendor::Anthropic` solely from `upstream_model` containing
    /// `"claude"`, so OpenAI-compatible proxy routes serving `claude-*` stay untouched.
    pub fn resolve(vendor: &str, provider_id: &str, base_url: &str, upstream_model: &str) -> Self {
        match vendor.trim().to_ascii_lowercase().as_str() {
            "minimax" => return Self::MiniMax,
            "glm" | "zhipu" => return Self::Glm,
            "kimi" | "moonshot" => return Self::Kimi,
            "deepseek" => return Self::DeepSeek,
            "volcark" | "volcengine" | "ark" | "doubao" => return Self::VolcArk,
            "grok" | "xai" | "x.ai" => return Self::Grok,
            "anthropic" => return Self::Anthropic,
            "openai" => return Self::OpenAi,
            _ => {}
        }

        let provider = provider_id.to_ascii_lowercase();
        let url = base_url.to_ascii_lowercase();
        let model = upstream_model.to_ascii_lowercase();

        if url.contains("minimax")
            || url.contains("minimaxi.com")
            || provider.contains("minimax")
            || model.contains("minimax")
        {
            Self::MiniMax
        } else if url.contains("bigmodel.cn")
            || url.contains("z.ai")
            || provider.contains("glm")
            || provider.contains("zhipu")
            || model.starts_with("glm-")
        {
            Self::Glm
        } else if url.contains("api.kimi.")
            || url.contains("moonshot.")
            || provider.contains("kimi")
            || provider.contains("moonshot")
            || model.starts_with("kimi")
            || model == "k3"
        {
            Self::Kimi
        } else if url.contains("deepseek.com")
            || provider.contains("deepseek")
            || model.starts_with("deepseek")
        {
            Self::DeepSeek
        } else if url.contains("volces.com")
            || url.contains("volcengine")
            || provider.contains("ark")
            || provider.contains("volc")
            || model.starts_with("doubao")
        {
            Self::VolcArk
        } else if url.contains("x.ai")
            || url.contains("grok.com")
            || provider.contains("grok")
            || provider.contains("xai")
            || model.starts_with("grok-")
            || model.starts_with("grok/")
        {
            Self::Grok
        } else if url.contains("api.anthropic.com") || provider.contains("anthropic") {
            Self::Anthropic
        } else {
            Self::OpenAi
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MiniMax => "minimax",
            Self::Glm => "glm",
            Self::Kimi => "kimi",
            Self::DeepSeek => "deepseek",
            Self::VolcArk => "volcark",
            Self::Grok => "grok",
            Self::Anthropic => "anthropic",
            Self::OpenAi => "openai",
        }
    }

    /// MiniMax automatic prefix caching is most reliable on Chat Completions.
    pub fn effective_protocol(self, configured: Protocol) -> Protocol {
        if self == Self::MiniMax && configured == Protocol::OpenAiResponses {
            Protocol::OpenAiChat
        } else {
            configured
        }
    }

    /// Infer a realistic default context window (tokens) when neither DB model config nor
    /// explicit env vars override `context_tokens`. Uses conservative model-family ceilings
    /// so hard-watermark trimming never triggers prematurely on 200K+ models (breaking KV cache).
    pub fn default_context_tokens(self, upstream_model: &str) -> u32 {
        let model = upstream_model.trim().to_ascii_lowercase();
        if model.contains("gemini") {
            return 1_000_000;
        }
        if model.contains("claude") {
            return 200_000;
        }
        match self {
            Self::MiniMax => {
                // MiniMax M2/M3 family supports ~204.8K context; keep 200K for tokenizer margin.
                200_000
            }
            Self::Glm => {
                if model.starts_with("glm-5")
                    || model.starts_with("glm-4.5")
                    || model.starts_with("glm-4.6")
                    || model.starts_with("glm-4.7")
                {
                    200_000
                } else {
                    128_000
                }
            }
            Self::Kimi => {
                if model.contains("k2") || model.contains("k3") || model.contains("kimi") {
                    256_000
                } else {
                    128_000
                }
            }
            Self::VolcArk => {
                if model.contains("seed")
                    || model.contains("doubao-1-5")
                    || model.contains("doubao-1.5")
                {
                    256_000
                } else {
                    128_000
                }
            }
            Self::Grok => {
                if model.starts_with("grok-4") || model.starts_with("grok-build") {
                    256_000
                } else {
                    128_000
                }
            }
            Self::OpenAi => {
                if model.starts_with("gpt-5")
                    || model.starts_with("gpt-6")
                    || model.starts_with("grok-4")
                    || model.starts_with("grok-build")
                    || model.contains("codex")
                    || model.starts_with("o3")
                    || model.starts_with("o4")
                {
                    256_000
                } else if model.starts_with("gpt-4.1") {
                    1_000_000
                } else {
                    128_000
                }
            }
            Self::DeepSeek => 128_000,
            Self::Anthropic => 200_000,
        }
    }

    /// Apply vendor-specific parameter rules to an OpenAI Chat Completions JSON payload.
    pub fn adapt_chat_payload(
        self,
        payload: &mut Map<String, Value>,
        req: &CompletionRequest,
        upstream_model: &str,
    ) {
        let effort = normalize_effort(req.reasoning_effort.as_deref());

        if let Some(temp) = req.temperature {
            let omit_temp = self == Self::OpenAi && is_openai_fixed_temperature_model(upstream_model);
            if !omit_temp {
                payload.insert("temperature".into(), json!(temp));
            }
        }

        match self {
            Self::MiniMax => {
                // MiniMax splits thinking into `delta.reasoning_content` when `reasoning_split` is true.
                // MiniMax does not accept "none"; clamp to "low".
                let eff = match effort {
                    Some("none") | None => "low",
                    Some(other) => other,
                };
                payload.insert("reasoning_effort".into(), json!(eff));
                payload.insert("reasoning_split".into(), json!(true));
                if let Some(max_tokens) = req.max_output_tokens {
                    payload.insert("max_completion_tokens".into(), json!(max_tokens));
                }
            }
            Self::Glm => {
                // GLM-5.x defaults to max reasoning when omitted; honors "none" to disable thinking.
                payload.insert("reasoning_effort".into(), json!(effort.unwrap_or("low")));
                if let Some(max_tokens) = req.max_output_tokens {
                    payload.insert("max_tokens".into(), json!(max_tokens));
                }
            }
            Self::Kimi => {
                // Kimi Chat Completions keeps native thinking on and does not accept `reasoning_effort`.
                if let Some(max_tokens) = req.max_output_tokens {
                    payload.insert("max_completion_tokens".into(), json!(max_tokens));
                }
            }
            Self::DeepSeek => {
                if let Some(max_tokens) = req.max_output_tokens {
                    payload.insert("max_tokens".into(), json!(max_tokens));
                }
            }
            Self::VolcArk => {
                if let Some(effort) = effort {
                    payload.insert("reasoning_effort".into(), json!(effort));
                }
                if let Some(max_tokens) = req.max_output_tokens {
                    payload.insert("max_tokens".into(), json!(max_tokens));
                }
            }
            Self::Grok => {
                // Non-reasoning Grok variants reject `reasoning_effort`; build/reasoning models accept it.
                let is_non_reasoning = upstream_model
                    .to_ascii_lowercase()
                    .contains("non-reasoning");
                if !is_non_reasoning {
                    if let Some(effort) = effort.filter(|e| *e != "none") {
                        payload.insert("reasoning_effort".into(), json!(effort));
                    }
                }
                if let Some(max_tokens) = req.max_output_tokens {
                    payload.insert("max_completion_tokens".into(), json!(max_tokens));
                }
            }
            Self::OpenAi | Self::Anthropic => {
                if let Some(effort) = effort {
                    payload.insert("reasoning_effort".into(), json!(effort));
                }
                if let Some(max_tokens) = req.max_output_tokens {
                    payload.insert("max_completion_tokens".into(), json!(max_tokens));
                }
            }
        }

        if !req.tools.is_empty() {
            if let Some(choice) = self.chat_tool_choice(req.tool_choice.as_ref(), upstream_model) {
                payload.insert("tool_choice".into(), choice);
            }
        }
    }

    /// Apply vendor-specific parameter rules to an OpenAI Responses (`/v1/responses`) JSON payload.
    pub fn adapt_responses_payload(
        self,
        payload: &mut Map<String, Value>,
        req: &CompletionRequest,
        upstream_model: &str,
    ) {
        if let Some(max_tokens) = req.max_output_tokens {
            payload.insert("max_output_tokens".into(), json!(max_tokens));
        }
        if let Some(temp) = req.temperature {
            let omit_temp = self == Self::OpenAi && is_openai_fixed_temperature_model(upstream_model);
            if !omit_temp {
                payload.insert("temperature".into(), json!(temp));
            }
        }

        let effort = normalize_effort(req.reasoning_effort.as_deref());
        match self {
            Self::Kimi => {
                // Kimi highspeed rejects `reasoning.effort`; K3 / K2.8 accept low/medium/high/max.
                let is_highspeed = upstream_model.to_ascii_lowercase().contains("highspeed");
                if !is_highspeed {
                    if let Some(effort) = effort.filter(|e| *e != "none") {
                        payload.insert("reasoning".into(), json!({ "effort": effort }));
                    }
                }
            }
            Self::MiniMax => {
                let eff = match effort {
                    Some("none") | None => "low",
                    Some(other) => other,
                };
                payload.insert("reasoning".into(), json!({ "effort": eff }));
            }
            Self::Glm => {
                let eff = effort.unwrap_or("low");
                if eff == "none" {
                    payload.insert("reasoning".into(), json!({ "effort": "none" }));
                } else {
                    payload.insert(
                        "reasoning".into(),
                        json!({ "effort": eff, "summary": "auto" }),
                    );
                }
            }
            Self::Grok => {
                let is_non_reasoning = upstream_model
                    .to_ascii_lowercase()
                    .contains("non-reasoning");
                if !is_non_reasoning {
                    if let Some(effort) = effort.filter(|e| *e != "none") {
                        payload.insert("reasoning".into(), json!({ "effort": effort }));
                    }
                }
            }
            Self::VolcArk | Self::OpenAi | Self::DeepSeek | Self::Anthropic => {
                if let Some(effort) = effort {
                    payload.insert("reasoning".into(), json!({ "effort": effort }));
                }
            }
        }

        if !req.tools.is_empty() {
            if let Some(choice) = self.responses_tool_choice(req.tool_choice.as_ref()) {
                payload.insert("tool_choice".into(), choice);
            }
        }
    }

    fn chat_tool_choice(&self, choice: Option<&ToolChoice>, upstream_model: &str) -> Option<Value> {
        let choice = choice?;
        if *self == Self::Kimi {
            // Kimi rejects named function tool_choice when thinking is enabled.
            let is_highspeed = upstream_model.to_ascii_lowercase().contains("highspeed");
            return Some(match choice {
                ToolChoice::Auto => json!("auto"),
                ToolChoice::Required | ToolChoice::Named(_) => {
                    if is_highspeed {
                        json!("auto")
                    } else {
                        json!("required")
                    }
                }
            });
        }

        Some(match choice {
            ToolChoice::Auto => json!("auto"),
            ToolChoice::Required => json!("required"),
            ToolChoice::Named(name) => json!({
                "type": "function",
                "function": { "name": name }
            }),
        })
    }

    fn responses_tool_choice(&self, choice: Option<&ToolChoice>) -> Option<Value> {
        let choice = choice?;
        if *self == Self::Kimi {
            // Kimi Responses only accepts `"auto"` when thinking is enabled.
            return Some(json!("auto"));
        }

        Some(match choice {
            ToolChoice::Auto => json!("auto"),
            ToolChoice::Required => json!("required"),
            ToolChoice::Named(name) => json!({
                "type": "function",
                "name": name
            }),
        })
    }
}

fn normalize_effort(raw: Option<&str>) -> Option<&'static str> {
    match raw?.trim().to_ascii_lowercase().as_str() {
        "none" | "off" | "disabled" => Some("none"),
        "minimal" => Some("minimal"),
        "low" => Some("low"),
        "medium" => Some("medium"),
        "high" => Some("high"),
        "max" => Some("max"),
        _ => None,
    }
}

fn is_openai_fixed_temperature_model(model: &str) -> bool {
    let lower = model.trim().to_ascii_lowercase();
    lower.starts_with("gpt-5")
        || lower.starts_with("o1")
        || lower.starts_with("o3")
        || lower.starts_with("o4")
        || lower.contains("codex")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendor_resolution_detects_known_providers() {
        assert_eq!(
            Vendor::resolve(
                "",
                "ark",
                "https://ark.cn-beijing.volces.com/api/v3",
                "ep-1"
            ),
            Vendor::VolcArk
        );
        assert_eq!(
            Vendor::resolve("", "ds", "https://api.deepseek.com/v1", "deepseek-reasoner"),
            Vendor::DeepSeek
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
            Vendor::resolve("", "mm", "https://api.minimaxi.com/v1", "MiniMax-M3"),
            Vendor::MiniMax
        );
    }

    #[test]
    fn default_context_tokens_infers_modern_model_windows() {
        assert_eq!(
            Vendor::MiniMax.default_context_tokens("MiniMax-M3"),
            200_000
        );
        assert_eq!(Vendor::Glm.default_context_tokens("glm-5.3"), 200_000);
        assert_eq!(Vendor::Kimi.default_context_tokens("kimi-k2.5"), 256_000);
        assert_eq!(
            Vendor::OpenAi.default_context_tokens("claude-opus-4-6"),
            200_000
        );
        assert_eq!(Vendor::OpenAi.default_context_tokens("gpt-5.4"), 256_000);
        assert_eq!(
            Vendor::OpenAi.default_context_tokens("gemini-2.5-pro"),
            1_000_000
        );
        assert_eq!(
            Vendor::DeepSeek.default_context_tokens("deepseek-reasoner"),
            128_000
        );
    }

    #[test]
    fn glm_responses_payload_sets_effort_and_summary_auto() {
        let mut payload = Map::new();
        let req = CompletionRequest {
            model: "glm-5.3".into(),
            max_output_tokens: Some(6144),
            ..Default::default()
        };
        Vendor::Glm.adapt_responses_payload(&mut payload, &req, "glm-5.3");
        assert_eq!(payload["max_output_tokens"], json!(6144));
        assert_eq!(
            payload["reasoning"],
            json!({ "effort": "low", "summary": "auto" })
        );
    }

    #[test]
    fn glm_responses_payload_honors_reasoning_effort_none() {
        let mut payload = Map::new();
        let req = CompletionRequest {
            model: "glm-5.3".into(),
            reasoning_effort: Some("none".into()),
            max_output_tokens: Some(1024),
            ..Default::default()
        };
        Vendor::Glm.adapt_responses_payload(&mut payload, &req, "glm-5.3");
        assert_eq!(payload["reasoning"], json!({ "effort": "none" }));
    }

    #[test]
    fn vendor_grok_resolves_256k_context_and_omits_effort_for_non_reasoning() {
        assert_eq!(
            Vendor::resolve("", "astmora-official", "https://hub.astmora.ai/v1", "grok-4.7-build-fast"),
            Vendor::Grok
        );
        assert_eq!(Vendor::Grok.default_context_tokens("grok-4.7-build-fast"), 256_000);
        assert_eq!(Vendor::Grok.default_context_tokens("grok-4.7"), 256_000);

        let mut build_payload = Map::new();
        let req = CompletionRequest {
            model: "grok-4.7-build-fast".into(),
            reasoning_effort: Some("high".into()),
            max_output_tokens: Some(8192),
            ..Default::default()
        };
        Vendor::Grok.adapt_chat_payload(&mut build_payload, &req, "grok-4.7-build-fast");
        assert_eq!(build_payload["reasoning_effort"], json!("high"));
        assert_eq!(build_payload["max_completion_tokens"], json!(8192));

        let mut non_reason_payload = Map::new();
        Vendor::Grok.adapt_chat_payload(&mut non_reason_payload, &req, "grok-4.20-0309-non-reasoning");
        assert!(non_reason_payload.get("reasoning_effort").is_none());
    }
}
