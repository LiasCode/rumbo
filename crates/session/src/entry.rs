//! What the entries of a session are. An entry is one line of the session's
//! file, in the form rumbo has always written it.

use std::time::SystemTime;

use rumbo_core::{Image, Said, ToolDef};
use rumbo_provider::{Usage, WireMessage};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;

use crate::clock;

/// One record of a session's history. Entries are only ever appended, and
/// `seq` orders them.
#[derive(Debug, Clone)]
pub struct Entry {
    pub seq: u64,
    pub time: SystemTime,
    pub record: Record,
}

/// What an entry records.
#[derive(Debug, Clone)]
pub enum Record {
    /// The system prompt and the tools in force from here on.
    System(System),
    /// Ambient context that was added or changed.
    Context(Context),
    /// An objective: what a person asked a run for.
    User(Said),
    /// What a person said to a run while it worked.
    Steer(Said),
    /// What the harness told the model.
    Harness(Said),
    /// An answer of the model.
    Assistant(Box<Assistant>),
    /// The result of a tool call.
    ToolResult(Outcome),
    /// Something that happened in a run and is not part of the
    /// conversation. The model is never sent it.
    Note(Note),
    /// A summary that replaces everything the model saw before it.
    Compaction(Box<Compaction>),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct System {
    pub text: String,
    #[serde(default)]
    pub tools: Vec<ToolDef>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Context {
    #[serde(default)]
    pub sections: Vec<Section>,
}

/// One named piece of ambient context. An empty text removes the section.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Section {
    pub name: String,
    #[serde(default)]
    pub text: String,
}

/// An answer of the model, with where it came from and what the request
/// that asked for it was sent with.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Assistant {
    pub message: WireMessage,
    /// Why the answer ended, in the word the provider protocol has for it.
    #[serde(default)]
    pub stop: String,
    #[serde(default)]
    pub usage: Usage,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub model: String,
    /// The values of the provider's options the request was sent with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Value>,
    /// How many tokens the model's context holds, when the provider said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<u64>,
    /// The limit on the answer, when the request set one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    /// How long the provider took to answer.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub duration_ms: u64,
    /// The rumbo that sent the request.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
}

/// The result of one tool call.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub text: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_error: bool,
    /// What the result showed the model, such as a screenshot.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<Image>,
    /// How long the tool took.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub duration_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    #[serde(rename = "type")]
    pub kind: NoteKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
}

/// What a note says. Every run ends with one of done, failed, or cancelled;
/// a run with none of them was killed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteKind {
    Done,
    Failed,
    Cancelled,
    /// A request that failed for a passing reason was sent again.
    Retry,
    /// A note of a kind this rumbo does not write.
    #[serde(other)]
    Other,
}

/// A summary of the conversation before it, and the instruction that
/// produced it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Compaction {
    #[serde(default)]
    pub prompt: String,
    pub text: String,
    /// The pictures the objective came with, shown again with the summary,
    /// which has only words for them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<Image>,
    #[serde(default)]
    pub usage: Usage,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Value>,
    /// The limit on the answer, how long it took, and the rumbo that asked
    /// for it, as an [`Assistant`] has them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
}

fn is_zero(number: &u64) -> bool {
    *number == 0
}

/// A line of a session's file.
#[derive(Serialize, Deserialize)]
struct Line<'a> {
    seq: u64,
    time: String,
    kind: &'a str,
    payload: Box<RawValue>,
}

impl Entry {
    /// The entry as its line of the file, without the end of the line.
    pub(crate) fn encode(&self) -> serde_json::Result<String> {
        let (kind, payload) = self.record.written()?;

        serde_json::to_string(&Line {
            seq: self.seq,
            time: clock::write(self.time),
            kind,
            payload,
        })
    }

    /// The entry a line of the file holds, or why it is not one.
    pub(crate) fn decode(line: &str) -> Result<Self, String> {
        let line: Line = serde_json::from_str(line).map_err(|error| error.to_string())?;

        let time =
            clock::read(&line.time).ok_or_else(|| format!("{:?} is not a time", line.time))?;

        let record = Record::read(line.kind, line.payload.get())?;

        Ok(Self {
            seq: line.seq,
            time,
            record,
        })
    }
}

const SYSTEM: &str = "system";
const CONTEXT: &str = "context";
const USER: &str = "user";
const STEER: &str = "steer";
const HARNESS: &str = "harness";
const ASSISTANT: &str = "assistant";
const TOOL_RESULT: &str = "tool_result";
const NOTE: &str = "note";
const COMPACTION: &str = "compaction";

impl Record {
    /// The kind the file names the record by, and the record as its payload.
    fn written(&self) -> serde_json::Result<(&'static str, Box<RawValue>)> {
        use serde_json::value::to_raw_value as raw;

        Ok(match self {
            Record::System(system) => (SYSTEM, raw(system)?),
            Record::Context(context) => (CONTEXT, raw(context)?),
            Record::User(said) => (USER, raw(said)?),
            Record::Steer(said) => (STEER, raw(said)?),
            Record::Harness(said) => (HARNESS, raw(said)?),
            Record::Assistant(assistant) => (ASSISTANT, raw(assistant)?),
            Record::ToolResult(outcome) => (TOOL_RESULT, raw(outcome)?),
            Record::Note(note) => (NOTE, raw(note)?),
            Record::Compaction(compaction) => (COMPACTION, raw(compaction)?),
        })
    }

    fn read(kind: &str, payload: &str) -> Result<Self, String> {
        fn payload_of<'a, T: Deserialize<'a>>(payload: &'a str) -> Result<T, String> {
            serde_json::from_str(payload).map_err(|error| error.to_string())
        }

        Ok(match kind {
            SYSTEM => Record::System(payload_of(payload)?),
            CONTEXT => Record::Context(payload_of(payload)?),
            USER => Record::User(payload_of(payload)?),
            STEER => Record::Steer(payload_of(payload)?),
            HARNESS => Record::Harness(payload_of(payload)?),
            ASSISTANT => Record::Assistant(payload_of(payload)?),
            TOOL_RESULT => Record::ToolResult(payload_of(payload)?),
            NOTE => Record::Note(payload_of(payload)?),
            COMPACTION => Record::Compaction(payload_of(payload)?),
            _ => return Err(format!("unknown kind {kind:?}")),
        })
    }
}
