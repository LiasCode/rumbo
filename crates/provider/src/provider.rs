use async_trait::async_trait;
use rumbo_core::{Block, Message, Stop, ToolDef};
use serde_json::Value;

use crate::wire::{Complete, Usage};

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

impl CompleteParams<'_> {
    /// What a provider is sent, as it travels.
    pub fn written(&self) -> serde_json::Result<String> {
        serde_json::to_string(&Complete::from(*self))
    }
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

/// How a function of a provider talks with the person while it works, as a
/// login does that says where to sign in and asks for the code it gets back.
#[async_trait]
pub trait Dialog: Send + Sync {
    /// Shows the person something the function says.
    fn say(&self, text: &str);

    /// Asks the person, and waits for what they type, or for why there is no
    /// answer: they declined, or nobody is there. With `secret` the answer,
    /// such as a password, is not shown while it is typed, and is recorded
    /// nowhere. Dropping the future takes the question back.
    async fn ask(&self, question: &str, secret: bool) -> Result<String, String>;
}

/// A piece of what a provider says while it works on a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Piece<'a> {
    /// Of the answer or, from a function, something for the person.
    Text(&'a str),
    /// Of what the model thinks on the way to its answer, or of what is done
    /// for it where it runs, such as a search. It is not in the answer.
    Thought(&'a str),
}

/// What is told the pieces, as they come.
pub type OnPiece<'a> = dyn FnMut(Piece<'_>) + Send + 'a;

/// What turns a conversation into the model's next message. It is the only
/// way the host reaches a model.
#[async_trait]
pub trait Provider: Send + Sync {
    /// Asks for one message. `on_piece` is told what the provider says on
    /// the way, when it does. Dropping the future stops the request.
    async fn complete(
        &self,
        params: CompleteParams<'_>,
        on_piece: &mut OnPiece<'_>,
    ) -> Result<Completion, ProviderError>;
}
