//! Error type shared across `aether-core`.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),

    #[error("yaml error: {0}")]
    Yaml(#[from] serde_yaml::Error),

    #[error("invalid version id: {0}")]
    InvalidVersionId(String),

    #[error("state pointer is corrupt: {0}")]
    CorruptState(String),

    #[error("stale request: seq {got} <= confirmed seq {confirmed}")]
    StaleSeq { got: u64, confirmed: u64 },

    #[error("invalid kernel state transition: {from} -> {to}")]
    InvalidTransition { from: String, to: String },

    #[error("action '{action}' is not allowed while kernel state is '{state}'")]
    NotAllowed { state: String, action: String },

    #[error("diagnostic self-check failed: {0}")]
    SelfCheckFailed(String),

    #[error("invalid input: {0}")]
    InvalidInput(String),
}

pub type CoreResult<T> = Result<T, CoreError>;
