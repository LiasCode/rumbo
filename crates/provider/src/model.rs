use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use rumbo_core::{Block, Model, ModelError, OnText, Request, Response};
use serde_json::Value;

use crate::provider::{CompleteParams, Piece, Provider, ProviderError};
use crate::wire::Usage;

/// The pauses before each retry of a request that failed for a passing
/// reason. After the last one the request fails.
pub const RETRY_WAITS: [Duration; 4] = [
    Duration::from_secs(2),
    Duration::from_secs(10),
    Duration::from_secs(30),
    Duration::from_secs(60),
];

/// What happens to the requests of a run that the loop does not know of.
#[derive(Debug, Clone, Copy)]
pub enum Report<'a> {
    /// A piece of what the model thinks on the way to its answer, for a
    /// person to follow. It is not in the conversation.
    Thought(&'a str),
    /// A request was answered: what it cost, how large the model's context
    /// is when the provider says, and how long the provider took, without
    /// the attempts that failed.
    Answered {
        usage: Usage,
        context_window: Option<u64>,
        took: Duration,
    },
    /// A request failed for a passing reason, and is sent again after
    /// `wait`.
    Retrying {
        error: &'a ProviderError,
        wait: Duration,
    },
}

impl Report<'_> {
    /// What a person is told of it, when it is something they should know
    /// that no answer says.
    pub fn notice(&self) -> Option<String> {
        match self {
            Report::Thought(_) | Report::Answered { .. } => None,
            Report::Retrying { error, wait } => Some(format!(
                "request failed ({error}); retrying in {} s",
                wait.as_secs()
            )),
        }
    }
}

/// Is told what happens to the requests of a run.
pub trait Listener: Send + Sync {
    fn report(&self, report: Report<'_>);
}

/// A provider with what was chosen for it, which together are what the loop
/// asks for each message. It is where the loop's requests get the model,
/// the options, and the limit the loop knows nothing of, and where a request
/// that failed for a passing reason is sent again.
pub struct ProviderModel {
    pub provider: Arc<dyn Provider>,
    pub model: String,
    /// The values chosen for the provider's options, as an object.
    pub options: Option<Value>,
    /// The limit on the length of an answer. `None` is the provider's own.
    pub max_tokens: Option<u32>,
    /// The pauses before each retry. [`RETRY_WAITS`] are the usual ones.
    pub retry_waits: Vec<Duration>,
    pub listener: Arc<dyn Listener>,
}

#[async_trait]
impl Model for ProviderModel {
    async fn respond(
        &self,
        request: Request<'_>,
        on_text: &mut OnText<'_>,
    ) -> Result<Response, ModelError> {
        let params = CompleteParams {
            model: &self.model,
            system: request.system,
            messages: request.messages,
            tools: request.tools,
            max_tokens: self.max_tokens,
            options: self.options.as_ref(),
        };

        let mut waits = self.retry_waits.iter();
        let mut streamed = false;

        loop {
            let started = Instant::now();

            let mut said = |piece: Piece<'_>| match piece {
                Piece::Text(text) => {
                    streamed = true;
                    on_text(text);
                }

                Piece::Thought(text) => self.listener.report(Report::Thought(text)),
            };

            let error = match self.provider.complete(params, &mut said).await {
                Ok(completion) => {
                    // Telling the text as it is written is optional for a
                    // provider. Without it the text is told here, so it
                    // comes before the report of the answer either way.
                    if !streamed {
                        for block in &completion.content {
                            if let Block::Text { text, .. } = block {
                                on_text(text);
                            }
                        }
                    }

                    self.listener.report(Report::Answered {
                        usage: completion.usage,
                        context_window: completion.context_window,
                        took: started.elapsed(),
                    });

                    return Ok(Response {
                        content: completion.content,
                        stop: completion.stop,
                    });
                }

                Err(error) => error,
            };

            let (ProviderError::Transient(_), Some(wait)) = (&error, waits.next()) else {
                return Err(error.into());
            };

            self.listener.report(Report::Retrying {
                error: &error,
                wait: *wait,
            });

            tokio::time::sleep(*wait).await;
        }
    }
}
