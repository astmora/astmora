//! Re-export the shared lightweight `astmora-acp` runtime crate so all existing
//! `astmora_core::llm::acp::*` paths stay 100% source-compatible.
pub use astmora_acp::{
    catalog, error, resolve_codex_acp_bin, types, AcpAgentInfo, AcpAgentSpec, AcpCatalog, AcpEvent,
    AcpMcpServer, AcpMcpTransport, AcpOptionItem, AcpPromptBlock, AcpRuntime, AcpTransport,
    AcpTurnOutcome, AcpTurnRequest, AcpUsage,
};
