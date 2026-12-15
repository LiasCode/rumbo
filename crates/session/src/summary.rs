//! What a person asks of a session besides its history: what it cost, and
//! where a branch of it can start.

use rumbo_provider::Usage;

use crate::entry::{Entry, Record};

/// What the answers a session holds add up to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Summary {
    /// The requests that were answered: the model's answers, and the
    /// summaries that replaced a conversation.
    pub requests: u64,
    /// What the providers counted for them.
    pub spent: Usage,
}

/// Adds up what the entries of a session cost.
pub fn summarize(entries: &[Entry]) -> Summary {
    let mut summary = Summary::default();

    for entry in entries {
        let usage = match &entry.record {
            Record::Assistant(assistant) => assistant.usage,
            Record::Compaction(compaction) => compaction.usage,
            _ => continue,
        };

        summary.requests += 1;
        summary.spent.input += usage.input;
        summary.spent.output += usage.output;
        summary.spent.cache_read += usage.cache_read;
        summary.spent.cache_write += usage.cache_write;
    }

    summary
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
