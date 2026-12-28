//! Credits pricing model and in-process Hub billing ledger hook for the embedded AI gateway.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::gateway::state::GatewayState;

pub const DEFAULT_INPUT_CREDITS_PER_1K: f64 = 1.0;
pub const DEFAULT_OUTPUT_CREDITS_PER_1K: f64 = 2.0;
pub const DEFAULT_CACHE_READ_MULTIPLIER: f64 = 0.25;
pub const DEFAULT_WEB_SEARCH_CREDITS: i64 = 100;

/// Per-model Credits conversion rule (glob pattern matched in order).
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct ModelPricingRule {
    /// Glob pattern matching the requested public model ID (e.g. `deepseek-*`, `gpt-5*`, `*`).
    pub model: String,
    /// Credits charged per 1,000 non-cached input tokens.
    #[serde(default = "default_input_credits_per_1k")]
    pub input_credits_per_1k: f64,
    /// Credits charged per 1,000 output tokens.
    #[serde(default = "default_output_credits_per_1k")]
    pub output_credits_per_1k: f64,
    /// Optional Credits per 1,000 cached-read input tokens (defaults to `0.25 * input_credits_per_1k`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_credits_per_1k: Option<f64>,
}

fn default_input_credits_per_1k() -> f64 {
    DEFAULT_INPUT_CREDITS_PER_1K
}

fn default_output_credits_per_1k() -> f64 {
    DEFAULT_OUTPUT_CREDITS_PER_1K
}

fn default_web_search_credits() -> i64 {
    DEFAULT_WEB_SEARCH_CREDITS
}

/// Atomic settlement event emitted after each metered LLM or `web_search` call.
#[derive(Debug, Clone)]
pub struct CreditSettleEvent {
    pub account_id: String,
    pub ref_id: String,
    pub model: String,
    pub input_tokens: u64,
    pub cached_input_tokens: u64,
    pub cache_creation_tokens: u64,
    pub output_tokens: u64,
    pub credits: i64,
}

/// Direct in-process billing ledger hook implemented by `astmora-hub`.
/// Checks balance pre-flight and settles Credits atomically in Hub's `billing_credit_ledger`.
#[async_trait]
pub trait BillingLedgerHook: Send + Sync {
    /// Pre-flight check: returns `Ok(true)` if the account is allowed to run a metered request,
    /// or `Ok(false)` to reject immediately with `HTTP 402 Payment Required`.
    async fn check_account_credits_allowed(&self, account_id: &str) -> Result<bool, String>;

    /// Atomically & idempotently settles `event.credits` against the account's ledger.
    /// Returns `Ok(depleted)` where `depleted == true` indicates zero/negative balance under enforcement.
    async fn settle_account_credits(&self, event: CreditSettleEvent) -> Result<bool, String>;
}

/// Credits pricing configuration stored inside [`crate::gateway::config::GatewayEngineConfig`].
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct CreditsPricing {
    #[serde(default = "default_input_credits_per_1k")]
    pub default_input_credits_per_1k: f64,
    #[serde(default = "default_output_credits_per_1k")]
    pub default_output_credits_per_1k: f64,
    #[serde(default = "default_web_search_credits")]
    pub web_search_credits: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub model_pricing: Vec<ModelPricingRule>,
}

impl Default for CreditsPricing {
    fn default() -> Self {
        Self {
            default_input_credits_per_1k: DEFAULT_INPUT_CREDITS_PER_1K,
            default_output_credits_per_1k: DEFAULT_OUTPUT_CREDITS_PER_1K,
            web_search_credits: DEFAULT_WEB_SEARCH_CREDITS,
            model_pricing: Vec::new(),
        }
    }
}

impl CreditsPricing {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Resolve `(input_per_1k, cache_read_per_1k, output_per_1k)` Credits rates for `model`.
    pub fn rates_for_model(&self, model: &str) -> (f64, f64, f64) {
        let model_l = model.trim().to_ascii_lowercase();
        for rule in &self.model_pricing {
            let pat = rule.model.trim().to_ascii_lowercase();
            if !pat.is_empty() && glob_match(&pat, &model_l) {
                let in_rate = rule.input_credits_per_1k.max(0.0);
                let cache_rate = rule
                    .cache_read_credits_per_1k
                    .unwrap_or(in_rate * DEFAULT_CACHE_READ_MULTIPLIER)
                    .max(0.0);
                return (in_rate, cache_rate, rule.output_credits_per_1k.max(0.0));
            }
        }
        let in_rate = self.default_input_credits_per_1k.max(0.0);
        let cache_rate = in_rate * DEFAULT_CACHE_READ_MULTIPLIER;
        (in_rate, cache_rate, self.default_output_credits_per_1k.max(0.0))
    }

    /// Compute Credits cost including separate discounted pricing for prompt-cache hits
    /// and standard input pricing (`1.25x` for Anthropic cache creation tokens).
    pub fn compute_credits_detailed(
        &self,
        model: &str,
        billable_input_tokens: u64,
        cached_input_tokens: u64,
        cache_creation_tokens: u64,
        output_tokens: u64,
    ) -> i64 {
        let total_tokens = billable_input_tokens
            .saturating_add(cached_input_tokens)
            .saturating_add(cache_creation_tokens)
            .saturating_add(output_tokens);
        if total_tokens == 0 {
            return 0;
        }
        let (in_rate, cache_read_rate, out_rate) = self.rates_for_model(model);
        let raw = (billable_input_tokens as f64 / 1000.0) * in_rate
            + (cached_input_tokens as f64 / 1000.0) * cache_read_rate
            + (cache_creation_tokens as f64 / 1000.0) * (in_rate * 1.25)
            + (output_tokens as f64 / 1000.0) * out_rate;
        if raw <= 0.0 {
            0
        } else {
            (raw.ceil() as i64).max(1)
        }
    }

    /// Compute Credits cost from aggregate input + output tokens (rounds up, min 1 when total > 0).
    pub fn compute_credits(&self, model: &str, input_tokens: u64, output_tokens: u64) -> i64 {
        self.compute_credits_detailed(model, input_tokens, 0, 0, output_tokens)
    }
}

fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti: usize = 0;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Settle Credits directly in-process via Hub's [`BillingLedgerHook`].
pub fn spawn_settle_consumption(app: GatewayState, event: CreditSettleEvent) {
    if event.credits <= 0 || event.account_id.trim().is_empty() {
        return;
    }
    let Some(hook) = app.billing_hook.clone() else {
        return;
    };
    tokio::spawn(async move {
        match hook.settle_account_credits(event.clone()).await {
            Ok(depleted) => {
                let _ = app
                    .store
                    .set_account_key_depleted(&event.account_id, depleted);
            }
            Err(err) => {
                tracing::warn!(
                    account_id = %event.account_id,
                    ref_id = %event.ref_id,
                    credits = event.credits,
                    error = %err,
                    "in-process hub billing ledger settlement failed"
                );
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pricing_glob_cache_and_default_rates() {
        let cfg = CreditsPricing {
            default_input_credits_per_1k: 1.0,
            default_output_credits_per_1k: 2.0,
            model_pricing: vec![
                ModelPricingRule {
                    model: "claude-*".into(),
                    input_credits_per_1k: 4.0,
                    output_credits_per_1k: 16.0,
                    cache_read_credits_per_1k: Some(0.5),
                },
                ModelPricingRule {
                    model: "deepseek-*".into(),
                    input_credits_per_1k: 0.5,
                    output_credits_per_1k: 1.5,
                    cache_read_credits_per_1k: None,
                },
            ],
            ..Default::default()
        };
        assert_eq!(cfg.compute_credits("claude-sonnet-4", 1000, 1000), 20);
        // 1000 non-cached input (4) + 2000 cached read (1.0) + 1000 cache create (5.0) + 500 output (8.0) = 18
        assert_eq!(
            cfg.compute_credits_detailed("claude-sonnet-4", 1000, 2000, 1000, 500),
            18
        );
        assert_eq!(cfg.compute_credits("deepseek-chat", 2000, 1000), 3);
        assert_eq!(cfg.compute_credits("gpt-5", 1000, 500), 2);
        assert_eq!(cfg.compute_credits("gpt-5", 0, 0), 0);
        assert_eq!(cfg.compute_credits("deepseek-chat", 10, 5), 1);
    }
}
