//! What a session holds, told as its runs told it while they worked, so
//! whoever shows a session can show it as if it had followed every run.

use std::time::{Duration, SystemTime};

use rumbo_core::{Said, ToolCall};
use rumbo_provider::Usage;

use crate::entry::{Entry, NoteKind, Record};
use crate::session::Ending;
use crate::transcript::{Cache, RESUMED};

/// What a history says where the conversation was replaced by a summary.
pub const COMPACTED: &str = "the conversation was summarized to free the model's context";

/// One thing a session's history tells.
#[derive(Debug, Clone, PartialEq)]
pub enum Told {
    /// Ambient context was sent to the model, by the names of its sections.
    Context { sections: Vec<String> },
    /// A run was given an objective.
    Objective(Said),
    /// A person said something to a run while it worked.
    Steer(Said),
    /// The model wrote this, in one answer.
    Text(String),
    /// A tool was called, with the arguments as the model wrote them.
    ToolStarted { name: String, args: String },
    ToolFinished {
        name: String,
        result: String,
        failed: bool,
    },
    /// One answer of the model: what it cost, how many tokens the
    /// conversation took then, and how many the model holds, when the
    /// provider said.
    Turn {
        usage: Usage,
        context: u64,
        window: Option<u64>,
    },
    /// Something the host did on its own.
    Log(String),
    /// A run ended, and how long it took, when the session knows.
    Ended {
        ending: Ending,
        took: Option<Duration>,
    },
}

/// Tells what the entries of a session hold, oldest first. What only the
/// model sees, such as the system prompt and what the harness tells it, is
/// left out, as it is from what a run tells while it works.
pub fn history(entries: &[Entry]) -> Vec<Told> {
    let mut history = History::default();

    for entry in entries {
        history.add(entry);
    }

    history.unanswered();

    history.told
}

#[derive(Default)]
struct History {
    told: Vec<Told>,
    /// The tool calls of the last answer without a result yet, in order.
    /// Each is told when its result is, as a run tells it.
    calls: Vec<ToolCall>,
    /// When the run being told started, to tell how long it took.
    started: Option<SystemTime>,
    /// When the entries a run is prepared with began, the system prompt and
    /// the context, which come before what starts it.
    prepared: Option<SystemTime>,
    /// What the last request left in the provider's cache, to tell those
    /// that missed it as a run does.
    cache: Cache,
}

impl History {
    fn add(&mut self, entry: &Entry) {
        if !matches!(entry.record, Record::ToolResult(_)) {
            self.unanswered();
        }

        self.clock(entry);

        match &entry.record {
            // Instructions to the model, which runs do not show either. A
            // system prompt changes the start the cache held.
            Record::System(_) => self.cache = Cache::default(),
            Record::Harness(_) => {}

            Record::Context(context) => self.told.push(Told::Context {
                sections: context
                    .sections
                    .iter()
                    .map(|section| section.name.clone())
                    .collect(),
            }),

            Record::User(said) => self.told.push(Told::Objective(said.clone())),
            Record::Steer(said) => self.told.push(Told::Steer(said.clone())),

            Record::Assistant(assistant) => {
                let message = assistant.message.clone().into_message();
                let usage = assistant.usage;

                for block in message.content {
                    match block {
                        rumbo_core::Block::Text { text, .. } => self.told.push(Told::Text(text)),
                        rumbo_core::Block::ToolCall(call) => self.calls.push(call),
                        _ => {}
                    }
                }

                self.told.push(Told::Turn {
                    usage,
                    context: usage.input + usage.cache_read + usage.cache_write + usage.output,
                    window: assistant.window,
                });

                self.missed(&assistant.provider, &assistant.model, usage);
                self.cache = Cache::left(&assistant.provider, &assistant.model, usage);
            }

            Record::ToolResult(outcome) => {
                if let Some(index) = self.calls.iter().position(|call| call.id == outcome.id) {
                    let call = self.calls.remove(index);

                    self.told.push(Told::ToolStarted {
                        name: call.name,
                        args: call.args,
                    });
                }

                self.told.push(Told::ToolFinished {
                    name: outcome.name.clone(),
                    result: outcome.text.clone(),
                    failed: outcome.is_error,
                });
            }

            Record::Note(note) => {
                let ending = match note.kind {
                    NoteKind::Done => Ending::Done,
                    NoteKind::Failed => Ending::Failed(note.text.clone()),
                    NoteKind::Cancelled => Ending::Cancelled,

                    NoteKind::Retry => {
                        self.told.push(Told::Log(note.text.clone()));

                        return;
                    }

                    NoteKind::Other => return,
                };

                let took = self
                    .started
                    .take()
                    .map(|started| entry.time.duration_since(started).unwrap_or_default());

                self.told.push(Told::Ended { ending, took });
            }

            Record::Compaction(compaction) => {
                self.told.push(Told::Log(COMPACTED.to_string()));

                self.told.push(Told::Turn {
                    usage: compaction.usage,
                    context: 0,
                    window: None,
                });

                self.missed(&compaction.provider, &compaction.model, compaction.usage);

                // The next request starts over from the summary.
                self.cache = Cache::default();
            }
        }
    }

    /// Tells a request that did not read all its provider's cache held.
    fn missed(&mut self, provider: &str, model: &str, usage: Usage) {
        if let Some(miss) = self.cache.miss(provider, model, usage) {
            self.told.push(Told::Log(miss));
        }
    }

    /// Takes in when a run starts: with its objective, or where it is
    /// resumed, or with the entries it was prepared with just before.
    fn clock(&mut self, entry: &Entry) {
        let starts = match &entry.record {
            Record::System(_) | Record::Context(_) => {
                self.prepared.get_or_insert(entry.time);

                return;
            }

            Record::User(_) => true,
            Record::Harness(said) => said.text == RESUMED,
            _ => false,
        };

        let prepared = self.prepared.take();

        if starts {
            self.started = Some(prepared.unwrap_or(entry.time));
        }
    }

    /// Tells the calls that never got a result, as started: their run
    /// ended, or its process died, before they finished.
    fn unanswered(&mut self) {
        for call in self.calls.drain(..) {
            self.told.push(Told::ToolStarted {
                name: call.name,
                args: call.args,
            });
        }
    }
}
