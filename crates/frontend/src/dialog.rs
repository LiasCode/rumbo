use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use rumbo_jsonrpc::{self as jsonrpc, Incoming};
use rumbo_provider::Dialog;
use tokio::sync::oneshot;

use crate::connection::Outbox;
use crate::wire;

/// What the host asked the front end for the person, and waits for. Neither
/// the questions nor the answers are recorded.
pub(crate) struct Questions {
    outbox: Outbox,
    state: Mutex<State>,
}

struct State {
    /// The id of the last request of the host.
    last: i64,
    /// Where the answer to each question goes, by the id of its request.
    open: HashMap<i64, oneshot::Sender<Result<String, String>>>,
}

impl Questions {
    /// The questions of a connection whose last request had the id `last`.
    pub fn new(outbox: Outbox, last: i64) -> Self {
        Self {
            outbox,
            state: Mutex::new(State {
                last,
                open: HashMap::new(),
            }),
        }
    }

    /// Asks the front end, and waits for what the person typed, or for why
    /// there is no answer. Dropping the future takes the question back: an
    /// answer that comes later is to nothing.
    pub async fn ask(&self, question: &wire::Ask<'_>) -> Result<String, String> {
        let (answer, answered) = oneshot::channel();

        let open = {
            let mut state = self.state();

            state.last += 1;

            let id = state.last;

            state.open.insert(id, answer);

            Open {
                questions: self,
                id,
            }
        };

        self.outbox
            .line(jsonrpc::request(open.id, wire::ASK, question));

        answered
            .await
            .unwrap_or_else(|_| Err("the front end is gone".to_string()))
    }

    /// Takes the answer of the front end to the question it belongs to.
    pub fn answered(&self, message: Incoming) {
        let Some(answer) = message.id.and_then(|id| self.state().open.remove(&id)) else {
            return;
        };

        let typed = match (message.error, message.result) {
            (Some(declined), _) => Err(declined.message),

            (None, result) => result
                .and_then(|result| serde_json::from_str::<wire::Typed>(result.get()).ok())
                .map(|typed| typed.text)
                .ok_or_else(|| "the answer of the front end could not be read".to_string()),
        };

        let _ = answer.send(typed);
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A question that waits for its answer, forgotten when it is dropped.
struct Open<'a> {
    questions: &'a Questions,
    id: i64,
}

impl Drop for Open<'_> {
    fn drop(&mut self) {
        self.questions.state().open.remove(&self.id);
    }
}

/// How a function the front end called talks with the person: what it says
/// and what it asks name the request that called it.
pub(crate) struct Talk {
    outbox: Outbox,
    questions: Arc<Questions>,
    invoke: i64,
}

impl Talk {
    pub fn new(outbox: Outbox, questions: Arc<Questions>, invoke: i64) -> Self {
        Self {
            outbox,
            questions,
            invoke,
        }
    }
}

#[async_trait]
impl Dialog for Talk {
    fn say(&self, text: &str) {
        self.outbox.event(&wire::Event {
            kind: wire::EVENT_TEXT,
            invoke: Some(self.invoke),
            text: Some(text),
            ..wire::Event::default()
        });
    }

    async fn ask(&self, question: &str, secret: bool) -> Result<String, String> {
        self.questions
            .ask(&wire::Ask {
                invoke: Some(self.invoke),
                text: question,
                secret,
                ..wire::Ask::default()
            })
            .await
    }
}
