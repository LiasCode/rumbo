//! The wording of what a run does.

use std::fmt;

use serde_json::Value;

use crate::wire::{self, Event};

/// The longest a line takes from a text.
const LINE_CHARS: usize = 160;

/// What a tool is called on, by the argument that identifies it: the
/// command, the path, or the action.
pub fn subject(args: Option<&Value>) -> Option<String> {
    let args = args?;

    ["command", "path", "action"]
        .iter()
        .find_map(|key| args.get(key)?.as_str())
        .map(first_line)
}

/// The first line of a text, shortened to fit a line.
pub fn first_line(text: &str) -> String {
    let line = text.trim().lines().next().unwrap_or_default();

    if line.chars().count() > LINE_CHARS {
        let cut: String = line.chars().take(LINE_CHARS).collect();

        return format!("{cut}...");
    }

    line.to_string()
}

/// The tokens of a run, added up.
#[derive(Debug, Default)]
pub struct Tally {
    total: wire::Usage,
    /// The size of the conversation and of the model's context, as of the
    /// last answer that said.
    context: u64,
    window: u64,
}

impl Tally {
    /// Counts one answer of the model, as a `turn` event reports it.
    pub fn turn(&mut self, event: &Event) {
        if let Some(usage) = event.usage {
            self.total.input += usage.input;
            self.total.output += usage.output;
            self.total.cache_read += usage.cache_read;
            self.total.cache_write += usage.cache_write;
        }

        if event.context > 0 {
            self.context = event.context;
        }

        if event.window > 0 {
            self.window = event.window;
        }
    }

    /// Says how full the model's context is: as a share when its size is
    /// known, and as a count of tokens otherwise.
    pub fn context(&self) -> Option<String> {
        match (self.context, self.window) {
            (0, _) => None,
            (context, 0) => Some(format!("context {context} tokens")),

            (context, window) => Some(format!(
                "context {}% of {}k",
                context * 100 / window,
                window / 1000
            )),
        }
    }
}

impl fmt::Display for Tally {
    /// What a provider took as new input is all of a request it did not
    /// read from its cache, whether it wrote that to the cache or not.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} in, {} cached, {} out",
            self.total.input + self.total.cache_write,
            self.total.cache_read,
            self.total.output
        )
    }
}
