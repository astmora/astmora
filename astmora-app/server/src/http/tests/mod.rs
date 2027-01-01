mod agents_and_hub;
mod bootstrap;
mod single_brain;

use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Request};
use tempfile::tempdir;
use tokio::sync::watch;
use tokio_stream::StreamExt;
use tower::util::ServiceExt;

use crate::{
    capability::CapabilityRegistry,
    domain::{AgentStore, ArchiveStore, DataPaths, HubTaskStore, SessionStore, HUB_AGENT_ID},
    llm::{
        AcpRuntime, ApiLlmClient, CompletionRequest, CompletionResponse, EventSink, LlmClient,
        LlmError, LlmHub, LlmStreamEvent,
    },
    memory::MemoryStore,
    runtime::CompactPolicy,
};

use super::system::merge_mesh_client_into_clients;
use super::*;

pub(super) struct EchoLlm;

#[async_trait]
impl LlmClient for EchoLlm {
    async fn complete(
        &self,
        req: CompletionRequest,
        events: Option<EventSink>,
        _cancel: Option<&mut watch::Receiver<bool>>,
    ) -> Result<CompletionResponse, LlmError> {
        let reply = format!("Hub received {} messages", req.messages.len());
        if let Some(tx) = events {
            let _ = tx.send(LlmStreamEvent::ContentDelta(reply.clone()));
        }
        Ok(CompletionResponse {
            id: "echo".into(),
            model: req.model,
            provider_id: "mock".into(),
            content: reply,
            ..Default::default()
        })
    }
}

pub(super) async fn oneshot_json(app: &Router, req: Request<Body>) -> Value {
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}
