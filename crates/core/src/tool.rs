use std::path::Path;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::message::Image;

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

/// What the model is shown of a call that worked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Output {
    pub text: String,
    /// Pictures, each of which the text says what it is.
    pub images: Vec<Image>,
}

impl<T: Into<String>> From<T> for Output {
    fn from(text: T) -> Self {
        Self {
            text: text.into(),
            images: Vec::new(),
        }
    }
}

/// How a call in progress reaches the person who follows the run.
#[async_trait]
pub trait Person: Send + Sync {
    /// Tells them what the call is doing. The model never reads it, and it
    /// is not kept.
    fn tell(&self, text: &str);

    /// Asks them, and waits for what they type, or for why there is no
    /// answer. With `secret` the answer is not shown while it is typed.
    /// Dropping the future takes the question back.
    async fn ask(&self, question: &str, secret: bool) -> Result<String, String>;
}

/// What a call works with while it runs.
pub struct Work<'a> {
    /// The directory it works in.
    pub dir: &'a Path,
    /// When it is cancelled the call ends soon, with what it has.
    pub cancel: &'a CancellationToken,
    pub person: &'a dyn Person,
}

/// One capability offered to the model.
#[async_trait]
pub trait Tool: Send + Sync {
    fn def(&self) -> ToolDef;

    /// Runs a call with the arguments the model gave, which are valid JSON,
    /// and returns what the model is shown.
    async fn run(&self, work: &Work<'_>, args: &str) -> Result<Output, ToolError>;
}
