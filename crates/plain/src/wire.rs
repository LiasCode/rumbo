//! What a front end reads and writes, of what the protocol has: only what
//! this one uses. A front end ignores the fields it does not know.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The version of the protocol this front end speaks.
pub(crate) const VERSION: u32 = 3;

pub(crate) const INITIALIZE: &str = "initialize";
pub(crate) const RUN: &str = "run";
pub(crate) const CANCEL: &str = "cancel";
pub(crate) const EVENT: &str = "event";

/// What the host says when the connection opens.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct Attached {
    #[serde(default)]
    pub protocol: u32,
    /// What the user already asked for, to run without asking again.
    #[serde(default)]
    pub objective: Option<String>,
    /// Whether the user asked to continue the session's unfinished run.
    #[serde(default)]
    pub resume: bool,
    /// What the user chose for the front end.
    #[serde(default)]
    pub config: Option<Value>,
}

/// What the front end answers.
#[derive(Serialize)]
pub(crate) struct Hello {
    pub protocol: u32,
    pub name: &'static str,
}

/// What a run is asked for: an objective, or to go on with the last run.
#[derive(Debug, Default, Serialize)]
pub(crate) struct RunParams<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub objective: Option<&'a str>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub resume: bool,
}

/// How a run ended.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct RunResult {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub session: Option<String>,
}

pub(crate) const STATUS_DONE: &str = "done";
pub(crate) const STATUS_CANCELLED: &str = "cancelled";

/// Which run a `cancel` stops.
#[derive(Serialize)]
pub(crate) struct Cancel {
    pub run: i64,
}

/// One thing that happened in a run.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct Event {
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub args: Option<Value>,
    #[serde(default)]
    pub result: String,
    #[serde(default)]
    pub failed: bool,
    #[serde(default)]
    pub sections: Vec<String>,
    #[serde(default)]
    pub usage: Option<Usage>,
    /// How many tokens the conversation takes, and how many the model
    /// holds. Zero is not known.
    #[serde(default)]
    pub context: u64,
    #[serde(default)]
    pub window: u64,
}

pub(crate) const EVENT_TEXT: &str = "text";
pub(crate) const EVENT_CONTEXT: &str = "context";
pub(crate) const EVENT_TOOL_STARTED: &str = "tool_started";
pub(crate) const EVENT_TOOL_FINISHED: &str = "tool_finished";
pub(crate) const EVENT_LOG: &str = "log";

/// The tokens of one request, as the provider counted them.
#[derive(Debug, Default, Clone, Copy, Deserialize)]
pub(crate) struct Usage {
    #[serde(default)]
    pub input: u64,
    #[serde(default)]
    pub output: u64,
    #[serde(default)]
    pub cache_read: u64,
    #[serde(default)]
    pub cache_write: u64,
}
