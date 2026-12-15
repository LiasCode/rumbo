//! The core of rumbo: the loop that drives a model until it finishes what it
//! was asked, and the four tools the model acts with.
//!
//! This layer knows a conversation, something that answers it, and tools. It
//! knows nothing of where a conversation is kept, of which model answers or
//! how it is reached, or of who follows the work: those are the layers built
//! on it, which reach the loop through [`Model`], [`Observer`],
//! [`Inbox`], [`Asker`], and [`Compactor`].

mod agent_loop;
mod conversation;
mod message;
mod model;
mod prompt;
mod tool;
pub mod tools;

pub use agent_loop::{Asker, Compactor, Event, Inbox, Loop, Observer, RunError};
pub use conversation::{Conversation, INTERRUPTED, Said};
pub use message::{Block, Image, Message, Role, ToolCall, ToolResult};
pub use model::{Model, ModelError, OnText, Request, Response, Stop};
pub use prompt::SYSTEM_PROMPT;
pub use tokio_util::sync::CancellationToken;
pub use tool::{Output, Person, Tool, ToolDef, ToolError, Work};
