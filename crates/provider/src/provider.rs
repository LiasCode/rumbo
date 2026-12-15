use async_trait::async_trait;
use rumbo_core::{Block, Message, OnText, Stop, ToolDef};
use serde_json::Value;

use crate::wire::Usage;

/// What a provider is asked for one message of the model. The messages are
/// the whole conversation, every time.
#[derive(Debug, Clone, Copy)]
pub struct CompleteParams<'a> {
    pub model: &'a str,
    pub system: &'a str,
    pub messages: &'a [Message],
    pub tools: &'a [ToolDef],
    /// The limit on the length of the answer. `None` is the provider's own.
    pub max_tokens: Option<u32>,
    /// The values chosen for the options the provider described, as an
    /// object. Their meaning is the provider's.
    pub options: Option<&'a Value>,
}

/// The model's message, and what the provider says of the request.
#[derive(Debug, Clone, PartialEq)]
pub struct Completion {
    pub content: Vec<Block>,
    pub stop: Stop,
    pub usage: Usage,
    /// How many tokens the model's context holds, when the provider knows.
    pub context_window: Option<u64>,
}

/// Why a provider did not answer, in words for the person.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    /// A failure that can succeed unchanged later: a rate limit, an
    /// overloaded server, a dropped connection, a process that died.
    #[error("{0}")]
    Transient(String),
    /// The request did not fit in the model's context.
    #[error("{0}")]
    Overflow(String),
    #[error("{0}")]
    Failed(String),
}

/// What turns a conversation into the model's next message. It is the only
/// way the host reaches a model.
#[async_trait]
pub trait Provider: Send + Sync {
    /// Asks for one message. `on_text` is told the text of the answer as it
    /// is written, when the provider says it. Dropping the future stops the
    /// request.
    async fn complete(
        &self,
        params: CompleteParams<'_>,
        on_text: &mut OnText<'_>,
    ) -> Result<Completion, ProviderError>;
}
