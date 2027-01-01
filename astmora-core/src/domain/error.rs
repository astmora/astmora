use thiserror::Error;

#[derive(Debug, Error)]
pub enum DomainError {
    #[error("invalid identifier: {0}")]
    InvalidId(String),

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("agent not found: {0}")]
    AgentNotFound(String),

    #[error("agent already exists: {0}")]
    AgentAlreadyExists(String),

    #[error("schedule not found: {0}")]
    ScheduleNotFound(String),

    #[error("credential not found: {0}")]
    CredentialNotFound(String),

    #[error("session not found: {agent_id}/{session_id}")]
    SessionNotFound {
        agent_id: String,
        session_id: String,
    },

    #[error("cannot delete protected system agent: {0}")]
    ProtectedHub(String),

    #[error("cannot close main session")]
    ProtectedMainSession,

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("storage error: {0}")]
    Storage(String),
}
