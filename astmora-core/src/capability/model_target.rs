use serde::{Deserialize, Serialize};

use crate::llm::Vendor;

/// Canonical normalized runtime target used to match model-specific trained skill variants
/// across API providers, proxy aliases (OpenRouter/LiteLLM/VolcArk), and ACP external engines.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CanonicalModelTarget {
    /// Execution engine: `"api"` or `"acp"`.
    pub engine: String,
    /// Normalized vendor/ecosystem slug (e.g. `"minimax"`, `"anthropic"`, `"openai"`, `"glm"`, `"deepseek"`, `"google"`, `"grok"`, `"qwen"`, `"claude-code"`).
    pub vendor: String,
    /// Normalized model family slug (e.g. `"minimax-m3"`, `"glm-5"`, `"claude-sonnet"`, `"gpt-6"`).
    pub model_family: String,
    /// Exact normalized lowercase model slug (e.g. `"minimax-m3"`, `"glm-5.3"`, `"deepseek-v4.1-flash"`).
    pub exact_model: String,
    /// Capability tier fallback (`"frontier-thinking"` | `"frontier-instruct"` | `"standard"` | `"small-local"`).
    pub tier: String,
    /// Original raw model string before normalization (for telemetry & alias matching).
    #[serde(default)]
    pub raw_model: String,
}

impl CanonicalModelTarget {
    /// Normalize an API model invocation from provider/vendor hints and raw model ID.
    pub fn from_api(vendor_hint: &str, provider_id: &str, base_url: &str, raw_model: &str) -> Self {
        let trimmed = raw_model.trim();
        let stripped = strip_proxy_prefix(trimmed);
        let lower = stripped.to_ascii_lowercase();

        let vendor = infer_canonical_vendor(vendor_hint, provider_id, base_url, &lower);
        let exact_model = normalize_model_slug(&lower);
        let model_family = infer_model_family(&vendor, &exact_model);
        let tier = infer_model_tier(&exact_model);

        Self {
            engine: "api".to_owned(),
            vendor,
            model_family,
            exact_model,
            tier,
            raw_model: trimmed.to_owned(),
        }
    }

    /// Normalize a model ID directly when provider metadata isn't available.
    pub fn from_api_model_id(raw_model: &str) -> Self {
        Self::from_api("", "", "", raw_model)
    }

    /// Normalize an external ACP subprocess engine (e.g. `acp:claude`, `acp:codex`, `acp:mcode`).
    pub fn from_acp(agent_id: &str, model_override: Option<&str>) -> Self {
        let trimmed_agent = agent_id.trim();
        let (raw_agent, inline_submodel) = match model_override {
            Some(_) => (trimmed_agent, None),
            None => match trimmed_agent.split_once('/') {
                Some((head, tail)) if !tail.trim().is_empty() => (head.trim(), Some(tail.trim())),
                _ => (trimmed_agent, None),
            },
        };
        let canonical_agent = match raw_agent.to_ascii_lowercase().as_str() {
            "agy" => "antigravity",
            "claude-code" | "claude_code" | "claudecode" => "claude",
            "codex-acp" | "codex_acp" => "codex",
            "minimax-code" | "minimax_code" | "minimaxcode" => "mcode",
            "grok-build" | "grok_build" | "grokbuild" | "grok-cli" | "grok_cli" => "grok",
            _ => raw_agent,
        };
        let vendor = slugify_segment(canonical_agent);
        let effective_override = model_override.or(inline_submodel);
        let exact = effective_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|m| {
                let unwrapped = unwrap_acp_model_id(m);
                normalize_model_slug(&strip_proxy_prefix(&unwrapped).to_ascii_lowercase())
            })
            .unwrap_or_else(|| "_default".to_owned());
        Self {
            engine: "acp".to_owned(),
            vendor: vendor.clone(),
            model_family: "_default".to_owned(),
            exact_model: exact,
            tier: "frontier-thinking".to_owned(),
            raw_model: format!("acp:{trimmed_agent}"),
        }
    }

    /// Exact filename stem under `trained/`: `<engine>--<vendor>--<exact_model>`.
    pub fn exact_file_stem(&self) -> String {
        format!("{}--{}--{}", self.engine, self.vendor, self.exact_model)
    }

    /// Family fallback filename stem: `<engine>--<vendor>--_family` or `<engine>--<vendor>--<family>`.
    pub fn family_file_stems(&self) -> Vec<String> {
        let mut out = Vec::new();
        if !self.model_family.is_empty() && self.model_family != self.exact_model {
            out.push(format!(
                "{}--{}--{}",
                self.engine, self.vendor, self.model_family
            ));
        }
        out.push(format!("{}--{}--_family", self.engine, self.vendor));
        out.push(format!("{}--{}--_default", self.engine, self.vendor));
        out
    }

    /// Capability-tier fallback filename stem: `<engine>--_tier--<tier>`.
    pub fn tier_file_stem(&self) -> String {
        format!("{}--_tier--{}", self.engine, self.tier)
    }

    /// Canonical display coordinate: `<engine>/<vendor>/<exact_model>`.
    pub fn display_key(&self) -> String {
        format!("{}/{}/{}", self.engine, self.vendor, self.exact_model)
    }
}

/// Extract the underlying model ID from structured ACP config values such as
/// MiniMax Code's `m:<providerId>:<modelId>:u` or `m:<providerId>:<modelId>:v:<variant>`.
fn unwrap_acp_model_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("m:") {
        let parts: Vec<&str> = rest.split(':').collect();
        if (parts.len() == 3 && parts[2] == "u") || (parts.len() == 4 && parts[2] == "v") {
            let decoded = percent_decode_simple(parts[1]);
            if !decoded.trim().is_empty() {
                return decoded;
            }
        }
    }
    trimmed.to_owned()
}

fn percent_decode_simple(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn strip_proxy_prefix(raw: &str) -> &str {
    // Strip known gateway/proxy prefixes (e.g. "openrouter/anthropic/claude-sonnet-4",
    // "litellm/gpt-5", "假流式/gemini-3.8-flash", "无抗截断/gemini-4-argon").
    let mut current = raw.trim();
    for _ in 0..3 {
        if let Some((prefix, rest)) = current.split_once('/') {
            let p_low = prefix.trim().to_ascii_lowercase();
            let is_proxy_or_vendor_prefix = matches!(
                p_low.as_str(),
                "openrouter"
                    | "litellm"
                    | "oneapi"
                    | "newapi"
                    | "gateway"
                    | "lan-gateway"
                    | "proxy"
                    | "ark"
                    | "volcark"
                    | "anthropic"
                    | "openai"
                    | "google"
                    | "minimax"
                    | "deepseek"
                    | "zhipu"
                    | "glm"
                    | "moonshot"
                    | "kimi"
                    | "qwen"
                    | "alibaba"
                    | "xai"
                    | "x-ai"
                    | "mistral"
                    | "mistralai"
            ) || !prefix.is_ascii();
            if is_proxy_or_vendor_prefix && !rest.trim().is_empty() {
                current = rest.trim();
                continue;
            }
        }
        break;
    }
    // Strip trailing ":free" / ":exacto" routing qualifiers.
    if let Some((head, _)) = current.split_once(':') {
        if !head.trim().is_empty() {
            current = head.trim();
        }
    }
    current
}

fn infer_canonical_vendor(
    vendor_hint: &str,
    provider_id: &str,
    base_url: &str,
    lower_model: &str,
) -> String {
    if lower_model.contains("claude") {
        return "anthropic".to_owned();
    }
    if lower_model.contains("gemini") {
        return "google".to_owned();
    }
    if lower_model.starts_with("grok") {
        return "grok".to_owned();
    }
    if lower_model.starts_with("qwen") || lower_model.contains("qwq") {
        return "qwen".to_owned();
    }
    if lower_model.starts_with("mistral") || lower_model.starts_with("codestral") {
        return "mistral".to_owned();
    }
    if lower_model.starts_with("llama") {
        return "meta".to_owned();
    }
    if lower_model.starts_with("gpt-")
        || lower_model.starts_with("o1")
        || lower_model.starts_with("o3")
        || lower_model.starts_with("o4")
        || lower_model.contains("codex")
    {
        return "openai".to_owned();
    }
    if lower_model.contains("minimax") {
        return "minimax".to_owned();
    }
    if lower_model.starts_with("glm") || lower_model.contains("chatglm") {
        return "glm".to_owned();
    }
    if lower_model.starts_with("deepseek") {
        return "deepseek".to_owned();
    }
    if lower_model.starts_with("kimi") || lower_model == "k2" || lower_model == "k3" {
        return "kimi".to_owned();
    }
    if lower_model.starts_with("doubao") || lower_model.starts_with("seed") {
        return "volcark".to_owned();
    }

    let resolved = Vendor::resolve(vendor_hint, provider_id, base_url, lower_model);
    if resolved != Vendor::OpenAi {
        return resolved.as_str().to_owned();
    }
    let hint = vendor_hint.trim().to_ascii_lowercase();
    if !hint.is_empty() && hint != "openai_compatible" && hint != "openai" {
        return slugify_segment(&hint);
    }
    "openai".to_owned()
}

fn normalize_model_slug(lower: &str) -> String {
    // Strip trailing date stamps like `-20251001`, `-20250514`, `-1017` when clearly a snapshot suffix.
    let base = strip_date_suffix(lower);
    let slug = slugify_segment(base);
    if slug.is_empty() {
        "default".to_owned()
    } else {
        slug
    }
}

fn strip_date_suffix(s: &str) -> &str {
    // Remove `-YYYYMMDD` (8 digits) if present at the end.
    if s.len() > 9 {
        let bytes = s.as_bytes();
        let tail_start = s.len() - 9;
        if bytes[tail_start] == b'-' && bytes[tail_start + 1..].iter().all(|b| b.is_ascii_digit()) {
            return &s[..tail_start];
        }
    }
    s
}

fn slugify_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '.' || ch == '_' {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if ch == '-' || ch == ' ' || ch == '/' {
            if !prev_dash && !out.is_empty() {
                out.push('-');
                prev_dash = true;
            }
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

fn infer_model_family(vendor: &str, exact: &str) -> String {
    // Group concrete variants like `minimax-m3.1-flash` -> `minimax-m3`, `glm-5.3-flash` -> `glm-5`,
    // `claude-haiku-4-5` -> `claude-haiku`, `deepseek-v4.1-flash-1017` -> `deepseek-v4`.
    if let Some(rest) = exact.strip_prefix("minimax-m") {
        if let Some(major) = rest.chars().next().filter(|c| c.is_ascii_digit()) {
            return format!("minimax-m{major}");
        }
    }
    if let Some(rest) = exact.strip_prefix("glm-") {
        if let Some(major) = rest.chars().next().filter(|c| c.is_ascii_digit()) {
            return format!("glm-{major}");
        }
    }
    if exact.starts_with("claude-sonnet") {
        return "claude-sonnet".to_owned();
    }
    if exact.starts_with("claude-opus") {
        return "claude-opus".to_owned();
    }
    if exact.starts_with("claude-haiku") {
        return "claude-haiku".to_owned();
    }
    if let Some(rest) = exact.strip_prefix("gpt-") {
        if let Some(major) = rest.chars().next().filter(|c| c.is_ascii_digit()) {
            return format!("gpt-{major}");
        }
    }
    if let Some(rest) = exact.strip_prefix("gemini-") {
        if let Some(major) = rest.chars().next().filter(|c| c.is_ascii_digit()) {
            return format!("gemini-{major}");
        }
    }
    if let Some(rest) = exact.strip_prefix("deepseek-v") {
        if let Some(major) = rest.chars().next().filter(|c| c.is_ascii_digit()) {
            return format!("deepseek-v{major}");
        }
    }
    if let Some(rest) = exact.strip_prefix("grok-") {
        if let Some(major) = rest.chars().next().filter(|c| c.is_ascii_digit()) {
            return format!("grok-{major}");
        }
    }
    format!("{vendor}-default")
}

fn infer_model_tier(exact: &str) -> String {
    if exact.contains("minimax-m3")
        || exact.contains("minimax-m2.7")
        || exact.starts_with("glm-5")
        || exact.contains("reasoning")
        || exact.contains("thinking")
        || exact.contains("-r1")
        || exact.starts_with("o3")
        || exact.starts_with("o4")
        || exact.contains("opus")
        || exact.contains("sonnet")
        || exact.contains("pro")
        || exact.starts_with("gpt-6")
        || exact.starts_with("gpt-5")
    {
        return "frontier-thinking".to_owned();
    }
    if exact.contains("-7b")
        || exact.contains("-8b")
        || exact.contains("-9b")
        || exact.contains("-14b")
        || exact.contains("-mini")
        || exact.contains("-lite")
    {
        return "small-local".to_owned();
    }
    if exact.contains("flash")
        || exact.contains("haiku")
        || exact.contains("air")
        || exact.contains("fast")
    {
        return "standard".to_owned();
    }
    "frontier-instruct".to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_diverse_api_models_and_proxy_aliases() {
        let m1 = CanonicalModelTarget::from_api(
            "openai",
            "lan-gateway-responses",
            "http://gateway.local:8317",
            "MiniMax-M3",
        );
        assert_eq!(m1.engine, "api");
        assert_eq!(m1.vendor, "minimax");
        assert_eq!(m1.exact_model, "minimax-m3");
        assert_eq!(m1.model_family, "minimax-m3");
        assert_eq!(m1.exact_file_stem(), "api--minimax--minimax-m3");

        let m2 = CanonicalModelTarget::from_api(
            "openai_compatible",
            "lan-gateway",
            "http://gateway.local:8317",
            "glm-5.3",
        );
        assert_eq!(m2.vendor, "glm");
        assert_eq!(m2.exact_model, "glm-5.3");
        assert_eq!(m2.model_family, "glm-5");
        assert_eq!(m2.exact_file_stem(), "api--glm--glm-5.3");

        let m3 = CanonicalModelTarget::from_api(
            "",
            "openrouter",
            "https://openrouter.ai/api/v1",
            "openrouter/anthropic/claude-haiku-4-5-20251001",
        );
        assert_eq!(m3.vendor, "anthropic");
        assert_eq!(m3.exact_model, "claude-haiku-4-5");
        assert_eq!(m3.model_family, "claude-haiku");
        assert_eq!(m3.tier, "standard");

        let m4 = CanonicalModelTarget::from_api_model_id("假流式/gemini-3.8-flash");
        assert_eq!(m4.vendor, "google");
        assert_eq!(m4.exact_model, "gemini-3.8-flash");
        assert_eq!(m4.model_family, "gemini-3");

        let m5 = CanonicalModelTarget::from_api_model_id("gui-owl-1.5-8b");
        assert_eq!(m5.tier, "small-local");
    }

    #[test]
    fn normalizes_acp_engine_targets() {
        let acp = CanonicalModelTarget::from_acp("claude", None);
        assert_eq!(acp.engine, "acp");
        assert_eq!(acp.vendor, "claude");
        assert_eq!(acp.exact_file_stem(), "acp--claude--_default");

        let mcode =
            CanonicalModelTarget::from_acp("minimax-code", Some("m:minimax:MiniMax-M3:v:1m"));
        assert_eq!(mcode.engine, "acp");
        assert_eq!(mcode.vendor, "mcode");
        assert_eq!(mcode.exact_model, "minimax-m3");
        assert_eq!(mcode.exact_file_stem(), "acp--mcode--minimax-m3");

        let mcode_inline = CanonicalModelTarget::from_acp(
            "mcode/m:custom_provider%3Awork:MiniMax-M3.1-Flash:u",
            None,
        );
        assert_eq!(mcode_inline.vendor, "mcode");
        assert_eq!(mcode_inline.exact_model, "minimax-m3.1-flash");

        let grok = CanonicalModelTarget::from_acp("grok-build", Some("grok-4.7-build-fast"));
        assert_eq!(grok.engine, "acp");
        assert_eq!(grok.vendor, "grok");
        assert_eq!(grok.exact_model, "grok-4.7-build-fast");
        assert_eq!(grok.exact_file_stem(), "acp--grok--grok-4.7-build-fast");
    }
}
