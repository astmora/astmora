#![allow(unused_imports)]
mod routing_and_failover;
mod streaming_and_retry;
mod oauth_and_quota;
mod misc;

use super::*;
use crate::llm::error::is_router_error_text;
use crate::llm::types::ModelGroupConfig;
use crate::llm::types::LlmMessage;
use axum::{
    body::Body,
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::{get, post},
    Json, Router,
};


pub(super) fn group_fixture(
    id: &str,
    members: &[&str],
    policy: FallbackPolicy,
    fallback_group: &str,
    tags: &[&str],
    enabled: bool,
) -> ModelGroupConfig {
    ModelGroupConfig {
        id: id.to_owned(),
        name: id.to_owned(),
        description: String::new(),
        members: members.iter().map(|m| m.to_string()).collect(),
        capability_tags: tags.iter().map(|t| t.to_string()).collect(),
        fallback_policy: policy,
        fallback_group: fallback_group.to_owned(),
        enabled,
    }
}

