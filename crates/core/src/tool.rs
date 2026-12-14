use std::path::Path;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

/// Declares a tool to the model. `schema` is a JSON Schema object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub schema: serde_json::Value,
}

/// Why a call failed, in words for the model: it is shown the message as a
/// failed result, so the message should say how to recover.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ToolError(String);

impl ToolError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl From<std::io::Error> for ToolError {
    fn from(error: std::io::Error) -> Self {
        Self(error.to_string())
    }
}

/// One capability offered to the model.
#[async_trait]
pub trait Tool: Send + Sync {
    fn def(&self) -> ToolDef;

    /// Runs a call in `dir` with the arguments the model gave, which are
    /// valid JSON, and returns what the model is shown. When `cancel` is
    /// cancelled the call ends soon, with what it has.
    async fn run(
        &self,
        dir: &Path,
        args: &str,
        cancel: &CancellationToken,
    ) -> Result<String, ToolError>;
}
