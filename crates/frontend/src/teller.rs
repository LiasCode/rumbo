use rumbo_provider::Usage;

use crate::connection::Outbox;
use crate::wire;

/// Tells the front end what the host does on its own in a session, such as
/// summarizing the conversation: for a run, which the events then name, or
/// for a function of the host, whose events name the session alone.
#[derive(Clone)]
pub struct Teller {
    outbox: Outbox,
    run: Option<i64>,
    session: String,
}

impl Teller {
    pub(crate) fn new(outbox: Outbox, run: Option<i64>, session: &str) -> Self {
        Self {
            outbox,
            run,
            session: session.to_string(),
        }
    }

    /// Tells what the person should know that the model did not say.
    pub fn notice(&self, text: &str) {
        self.send(wire::Event {
            kind: wire::EVENT_LOG,
            text: Some(text),
            source: Some(wire::SOURCE_HOST),
            ..wire::Event::default()
        });
    }

    /// Tells that the model was sent ambient context, by the names of its
    /// sections.
    pub fn context(&self, sections: Vec<String>) {
        self.send(wire::Event {
            kind: wire::EVENT_CONTEXT,
            sections: Some(&sections),
            ..wire::Event::default()
        });
    }

    /// Tells what a summary of the conversation cost. How much the
    /// conversation takes after it is known with the next answer.
    pub fn summarized(&self, usage: Usage, window: Option<u64>) {
        self.send(wire::Event {
            kind: wire::EVENT_TURN,
            usage: Some(usage),
            window,
            ..wire::Event::default()
        });
    }

    fn send(&self, event: wire::Event<'_>) {
        self.outbox.event(&wire::Event {
            run: self.run,
            session: Some(&self.session),
            ..event
        });
    }
}
