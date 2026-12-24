use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use rumbo_core::{Asker, CancellationToken, Event, Inbox, Observer, Said, ToolCall};
use rumbo_jsonrpc as jsonrpc;
use rumbo_provider::{Listener, Report};

use crate::connection::Outbox;
use crate::dialog::Questions;
use crate::teller::Teller;
use crate::wire;

const ENDED: &str = "the run ended before this reached the model; send it as a new task";

/// One run a front end asked for, while it works. It is what the loop
/// reports to and hears from: it sends what the run does as events that
/// name the run, and holds what the front end tells the run until the loop
/// takes it. It is told what the run's requests cost, too.
pub struct Run {
    outbox: Outbox,
    questions: Arc<Questions>,
    /// The id of the run's request, which is how the front end names it.
    id: i64,
    /// What the front end asked the run for.
    asked: Said,
    cancel: CancellationToken,
    state: Mutex<State>,
}

struct State {
    /// The session the run works in, once it is known.
    session: Option<String>,
    /// What the front end told the run and the loop has not taken yet.
    held: VecDeque<Held>,
    /// The requests of what the loop took and has not said it recorded, in
    /// the order it took them.
    taken: VecDeque<i64>,
    /// Whether the run still takes what it is told: from when it is
    /// accepted until it ends.
    listening: bool,
}

/// Something the front end told the run, and the request to answer once the
/// model was told.
struct Held {
    id: i64,
    said: Said,
}

impl Run {
    pub(crate) fn new(outbox: Outbox, questions: Arc<Questions>, id: i64, asked: Said) -> Self {
        Self {
            outbox,
            questions,
            id,
            asked,
            cancel: CancellationToken::new(),
            state: Mutex::new(State {
                session: None,
                held: VecDeque::new(),
                taken: VecDeque::new(),
                listening: true,
            }),
        }
    }

    /// The id of the run's request.
    pub fn id(&self) -> i64 {
        self.id
    }

    /// Is cancelled when the front end cancels the run, or goes away. The
    /// work of the run stops then.
    pub fn cancel(&self) -> &CancellationToken {
        &self.cancel
    }

    /// Names the session the run works in, for the events from then on. A
    /// run that starts a session learns it only once the session is made.
    /// The run starts then, for who follows it besides the front end.
    pub fn attach(&self, session: &str) {
        self.state().session = Some(session.to_string());

        self.outbox.tell(&wire::Event {
            kind: wire::EVENT_OBJECTIVE,
            run: Some(self.id),
            session: Some(session),
            text: Some(&self.asked.text),
            files: &self.asked.files,
            ..wire::Event::default()
        });
    }

    /// Tells what the host does on its own for the run, in `session`.
    pub fn teller(&self, session: &str) -> Teller {
        Teller::new(self.outbox.clone(), Some(self.id), session)
    }

    /// Keeps what the front end told the run until the loop takes it.
    pub(crate) fn hold(&self, id: i64, said: Said) {
        let mut state = self.state();

        if state.listening {
            state.held.push_back(Held { id, said });
        } else {
            self.outbox.failure(id, jsonrpc::INVALID_PARAMS, ENDED);
        }
    }

    /// Stops taking what the run is told, when the run ends. What the model
    /// was not told it never will be, so those requests fail.
    pub(crate) fn deafen(&self) {
        let mut state = self.state();
        let state = &mut *state;

        state.listening = false;

        let held = state.held.drain(..).map(|held| held.id);

        for id in state.taken.drain(..).chain(held) {
            self.outbox.failure(id, jsonrpc::INVALID_PARAMS, ENDED);
        }
    }

    fn send(&self, event: wire::Event<'_>) {
        let state = self.state();

        self.outbox.event(&wire::Event {
            run: Some(self.id),
            session: state.session.as_deref(),
            ..event
        });
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Observer for Run {
    fn event(&self, event: Event<'_>) {
        match event {
            Event::Text(text) => self.send(wire::Event {
                kind: wire::EVENT_TEXT,
                text: Some(text),
                ..wire::Event::default()
            }),

            Event::ToolStarted(call) => self.send(wire::Event {
                kind: wire::EVENT_TOOL_STARTED,
                name: Some(&call.name),
                args: Some(wire::args(&call.args)),
                ..wire::Event::default()
            }),

            Event::ToolProgress { call, text } => self.send(wire::Event {
                kind: wire::EVENT_TOOL_PROGRESS,
                name: Some(&call.name),
                text: Some(text),
                ..wire::Event::default()
            }),

            Event::ToolFinished { call, result, .. } => self.send(wire::Event {
                kind: wire::EVENT_TOOL_FINISHED,
                name: Some(&call.name),
                result: Some(&result.text),
                failed: result.is_error,
                ..wire::Event::default()
            }),

            // The model was told, so the front end is: the loop tells what
            // it took in the order it took it.
            Event::Steered(_) => {
                if let Some(id) = self.state().taken.pop_front() {
                    self.outbox.result(id, &wire::Empty {});
                }
            }

            Event::Notice(text) => self.send(wire::Event {
                kind: wire::EVENT_LOG,
                text: Some(text),
                source: Some(wire::SOURCE_HOST),
                ..wire::Event::default()
            }),

            // The front end has the answer already, in the pieces it came
            // in, and what the harness tells the model is not for a person.
            Event::Answered { .. } | Event::Told(_) => {}
        }
    }
}

impl Inbox for Run {
    fn take(&self) -> Vec<Said> {
        let mut state = self.state();
        let state = &mut *state;

        state
            .held
            .drain(..)
            .map(|held| {
                state.taken.push_back(held.id);

                held.said
            })
            .collect()
    }
}

#[async_trait]
impl Asker for Run {
    /// The question names the run and the tool that asks it. A cancel of the
    /// run takes it back.
    async fn ask(&self, call: &ToolCall, question: &str, secret: bool) -> Result<String, String> {
        let session = self.state().session.clone();

        let asked = wire::Ask {
            run: Some(self.id),
            session: session.as_deref(),
            name: Some(&call.name),
            text: question,
            secret,
            ..wire::Ask::default()
        };

        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => Err("cancelled".to_string()),
            answer = self.questions.ask(&asked) => answer,
        }
    }
}

impl Listener for Run {
    fn report(&self, report: Report<'_>) {
        match report {
            Report::Thought(text) => self.send(wire::Event {
                kind: wire::EVENT_THOUGHT,
                text: Some(text),
                ..wire::Event::default()
            }),

            Report::Answered {
                usage,
                context_window,
                ..
            } => self.send(wire::Event {
                kind: wire::EVENT_TURN,
                usage: Some(usage),
                context: Some(usage.context()),
                window: context_window,
                ..wire::Event::default()
            }),

            Report::Retrying { .. } => self.send(wire::Event {
                kind: wire::EVENT_LOG,
                text: report.notice().as_deref(),
                source: Some(wire::SOURCE_HOST),
                ..wire::Event::default()
            }),
        }
    }
}
