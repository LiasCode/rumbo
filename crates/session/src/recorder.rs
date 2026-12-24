use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rumbo_core::{CancellationToken, Event, Message, Observer, Stop};
use rumbo_provider::{Listener, Report, Usage, WireMessage};
use serde_json::Value;

use crate::entry::{Assistant, NoteKind, Outcome, Record};
use crate::session::Session;
use crate::store::SessionError;

/// What the answers of a run are recorded with, which the loop does not
/// know: who answered, and what the requests were sent with.
#[derive(Debug, Clone, Default)]
pub struct Stamp {
    pub provider: String,
    pub model: String,
    /// The values of the provider's options.
    pub options: Option<Value>,
    /// The limit on an answer, when the requests set one.
    pub max_tokens: Option<u32>,
}

/// Records a run in its session as it happens. It is told what the loop
/// reports, which is everything added to the conversation, and what the
/// provider layer reports, which is what each answer cost, and appends an
/// entry for each. So a run that is stopped, however it is stopped, leaves
/// in the session all it did.
pub struct Recorder {
    session: Arc<Session>,
    stamp: Stamp,
    /// Cancelled when an entry cannot be appended: a run does not go on
    /// when what it does is not kept.
    stop: CancellationToken,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// What the provider layer reported of the answer the loop has not
    /// reported yet.
    answered: Option<Answered>,
    /// Why the first entry that could not be appended was not.
    failed: Option<SessionError>,
}

struct Answered {
    usage: Usage,
    window: Option<u64>,
    took: Duration,
}

impl Recorder {
    /// A recorder of a run in `session`. It cancels `stop` when it cannot
    /// record, so the run it is given to should stop with it.
    pub fn new(session: Arc<Session>, stamp: Stamp, stop: CancellationToken) -> Self {
        Self {
            session,
            stamp,
            stop,
            state: Mutex::default(),
        }
    }

    /// What a person is told of a request that cost `usage` when it did not
    /// read all that the one before left in the provider's cache. It is
    /// asked before the answer is recorded.
    pub fn missed(&self, usage: Usage) -> Option<String> {
        let state = self.session.state().ok()?;

        state
            .cache
            .miss(&self.stamp.provider, &self.stamp.model, usage)
    }

    /// Why the run could not be recorded, when it could not, once.
    pub fn failed(&self) -> Option<SessionError> {
        self.state().failed.take()
    }

    fn record(&self, record: Record) {
        self.keep(self.session.append(record).map(drop));
    }

    /// Stops the run at the first thing that was not recorded.
    fn keep(&self, recorded: Result<(), SessionError>) {
        if let Err(error) = recorded {
            self.state().failed.get_or_insert(error);
            self.stop.cancel();
        }
    }

    fn answer(&self, message: &Message, stop: Stop) -> Assistant {
        let answered = self.state().answered.take();

        // An answer that calls tools ended whole: the word says that it
        // calls them.
        let stop = match stop {
            Stop::Cut => "max_tokens",
            Stop::Refusal => "refusal",
            Stop::End if message.calls().next().is_some() => "tool_calls",
            Stop::End => "end",
        };

        Assistant {
            message: WireMessage::from(message),
            stop: stop.to_string(),
            usage: answered
                .as_ref()
                .map(|answered| answered.usage)
                .unwrap_or_default(),
            provider: self.stamp.provider.clone(),
            model: self.stamp.model.clone(),
            options: self.stamp.options.clone(),
            window: answered.as_ref().and_then(|answered| answered.window),
            max_tokens: self.stamp.max_tokens,
            duration_ms: answered.map_or(0, |answered| answered.took.as_millis() as u64),
            version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Observer for Recorder {
    fn event(&self, event: Event<'_>) {
        match event {
            Event::Answered { message, stop } => {
                self.record(Record::Assistant(Box::new(self.answer(message, stop))));
            }

            Event::ToolFinished { call, result, took } => {
                self.record(Record::ToolResult(Outcome {
                    id: result.id.clone(),
                    name: call.name.clone(),
                    text: result.text.clone(),
                    is_error: result.is_error,
                    images: result.images.clone(),
                    duration_ms: took.as_millis() as u64,
                }));
            }

            Event::Steered(said) => self.record(Record::Steer(said.clone())),
            Event::Told(text) => self.record(Record::Harness(text.into())),

            // None is added to the conversation: a piece of an answer is
            // in the answer, and a call is recorded with its result.
            Event::Text(_)
            | Event::ToolStarted(_)
            | Event::ToolProgress { .. }
            | Event::Notice(_) => {}
        }
    }
}

impl Listener for Recorder {
    fn report(&self, report: Report<'_>) {
        match report {
            Report::Thought(_) => {}

            Report::Answered {
                usage,
                context_window,
                took,
            } => {
                self.state().answered = Some(Answered {
                    usage,
                    window: context_window,
                    took,
                });
            }

            Report::Retrying { .. } => {
                let text = report.notice().unwrap_or_default();

                self.keep(self.session.note(NoteKind::Retry, &text));
            }
        }
    }
}
