//! What a person asks of a session besides its history: what it cost, how
//! it stands, and where a branch of it can start.

use std::fmt;

use rumbo_provider::Usage;

use crate::entry::{Entry, NoteKind, Record};

/// What the entries of a session add up to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Summary {
    pub state: RunState,
    /// The requests that were answered: the model's answers, and the
    /// summaries that replaced a conversation.
    pub requests: u64,
    /// What the providers counted for them.
    pub spent: Usage,
}

/// How the last run of a session ended.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RunState {
    /// The session had no run yet.
    #[default]
    New,
    Done,
    Failed,
    Cancelled,
    /// It has no ending: its process died, or it works now, and then a
    /// process holds the session.
    Interrupted,
}

impl fmt::Display for RunState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::New => "new",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
        })
    }
}

/// Adds up what the entries of a session cost, and says how it stands.
pub fn summarize(entries: &[Entry]) -> Summary {
    let mut summary = Summary::default();

    for entry in entries {
        summary.add(entry);
    }

    summary
}

impl Summary {
    pub(crate) fn add(&mut self, entry: &Entry) {
        let usage = match &entry.record {
            Record::Assistant(assistant) => assistant.usage,
            Record::Compaction(compaction) => compaction.usage,

            // After an ending, the harness speaks only to resume the run.
            Record::User(_) | Record::Harness(_) => {
                self.state = RunState::Interrupted;

                return;
            }

            Record::Note(note) => {
                self.state = match note.kind {
                    NoteKind::Done => RunState::Done,
                    NoteKind::Failed => RunState::Failed,
                    NoteKind::Cancelled => RunState::Cancelled,
                    NoteKind::Retry | NoteKind::Other => self.state,
                };

                return;
            }

            _ => return,
        };

        self.requests += 1;
        self.spent.input += usage.input;
        self.spent.output += usage.output;
        self.spent.cache_read += usage.cache_read;
        self.spent.cache_write += usage.cache_write;
    }
}

/// A place a branch of a session can start before: something a person asked
/// a run for, in the entry numbered `seq`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Point {
    pub seq: u64,
    pub text: String,
}

/// Where a session can be branched, in order. What was said to a run while
/// it worked is not a place to start before, since the run was in the middle
/// of something.
pub fn points(entries: &[Entry]) -> Vec<Point> {
    entries
        .iter()
        .filter_map(|entry| match &entry.record {
            Record::User(said) => Some(Point {
                seq: entry.seq,
                text: said.words(),
            }),
            _ => None,
        })
        .collect()
}
