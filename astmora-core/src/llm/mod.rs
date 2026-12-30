pub mod acp;
pub mod client;
pub mod error;
pub mod oauth;
pub mod protocol;
pub mod store;
pub mod transport;
pub mod types;
pub mod vendor;

use std::sync::Arc;

use serde::Serialize;

pub use acp::{
    AcpAgentInfo, AcpAgentSpec, AcpCatalog, AcpEvent, AcpMcpServer, AcpMcpTransport, AcpOptionItem,
    AcpPromptBlock, AcpRuntime, AcpTransport, AcpTurnOutcome, AcpTurnRequest, AcpUsage,
};
pub use client::{
    find_group_of_model, is_auto_model_id, is_failover_eligible_error, parse_auto_model_spec,
    route_supports_request, sanitize_openai_oauth_responses_payload, ApiLlmClient, AutoModelSpec,
    AutoModelTier, EventSink, LlmClient, ProviderScanReport, ProviderTestReport, AUTO_MODEL_ID,
};
pub use error::{
    is_network_connect_text, is_quota_billing_text, is_router_error_text, AcpError, LlmError,
};
pub use oauth::{
    OAuthFlowSnapshot, OAuthFlowStatus, OpenAiOAuthEndpoints, OpenAiOAuthManager,
    ProviderOAuthRecord, PublicOAuthSummary, StartOpenAiOAuthRequest, StartOpenAiOAuthResult,
    OPENAI_API_RESOURCE, OPENAI_DIRECT_USAGE_SCOPE, OPENAI_OAUTH_VENDOR,
};
pub use protocol::{build_upstream_payload, SseDecoder};
pub use store::{LlmFileConfig, LlmLogPruneReport, LlmStore};
pub use types::{
    CallLogEntry, CallLogRow, CompletionRequest, CompletionResponse, FallbackPolicy,
    ImageAttachment, LlmMessage, LlmStreamEvent, MessageRole, ModelConfig, ModelGroupConfig,
    ModelRoute, Protocol, ProviderConfig, ResponseFormat, TokenUsage, ToolCall, ToolChoice,
    ToolDefinition,
};
pub use vendor::Vendor;

#[derive(Clone, Debug, Serialize)]
pub struct LlmCatalogSnapshot {
    pub default_model: String,
    pub api_models: Vec<ModelConfig>,
    pub acp_agents: Vec<AcpAgentInfo>,
    #[serde(default)]
    pub scanning: bool,
}

/// Unified model & external-agent execution hub owning both native API routing (`ApiLlmClient`)
/// and ACP / CLI external agent runtimes (`AcpRuntime`).
#[derive(Clone)]
pub struct LlmHub {
    api: Arc<ApiLlmClient>,
    acp: AcpRuntime,
}

impl LlmHub {
    pub fn new(api: Arc<ApiLlmClient>, acp: AcpRuntime) -> Self {
        Self { api, acp }
    }

    pub fn from_env(store: Option<LlmStore>) -> Result<Self, LlmError> {
        let api = Arc::new(ApiLlmClient::from_env(store)?);
        let acp = AcpRuntime::default();
        Ok(Self { api, acp })
    }

    pub fn api(&self) -> &Arc<ApiLlmClient> {
        &self.api
    }

    pub fn acp(&self) -> &AcpRuntime {
        &self.acp
    }

    pub async fn catalog_snapshot(&self, force_refresh: bool) -> LlmCatalogSnapshot {
        let api_models = self.api.catalog_models_nonblocking(force_refresh).await;
        let scanning = !force_refresh && self.api.is_upstream_scan_in_flight();
        LlmCatalogSnapshot {
            default_model: self.api.default_model(),
            api_models,
            acp_agents: self.acp.list_agents(),
            scanning,
        }
    }

    /// Gracefully shut down pooled ACP subprocesses on server exit.
    pub async fn shutdown(&self) {
        self.acp.close_all().await;
    }
}
