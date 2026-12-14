use async_trait::async_trait;

use crate::message::{Block, Message};
use crate::tool::ToolDef;

/// Why a request was not answered. The loop does not read it: it ends the
/// run with it.
pub type ModelError = Box<dyn std::error::Error + Send + Sync>;

/// What is told the text of an answer as it is written.
pub type OnText<'a> = dyn FnMut(&str) + Send + 'a;

/// Everything whoever answers is given: the loop adds nothing on the way.
#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    pub system: &'a str,
    pub messages: &'a [Message],
    pub tools: &'a [ToolDef],
}

/// The message that answers a request.
#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    pub content: Vec<Block>,
    pub stop: Stop,
}

/// Why an answer ended where it did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// The answer is whole. Whether it calls tools is in its content.
    End,
    /// The answer was cut off by a limit on its length, so its last block
    /// may be incomplete.
    Cut,
    /// The request was refused.
    Refusal,
}

/// What answers a conversation with its next message. It is all the loop
/// knows of a model: which one it is, how it is reached, and what an answer
/// costs belong to whoever implements this.
#[async_trait]
pub trait Model: Send + Sync {
    /// Answers the request. `on_text` is told the text of the answer as it is
    /// written, when it is known before the answer is whole. The future is
    /// dropped when the run is cancelled, so dropping it must stop the work.
    async fn respond(
        &self,
        request: Request<'_>,
        on_text: &mut OnText<'_>,
    ) -> Result<Response, ModelError>;
}
