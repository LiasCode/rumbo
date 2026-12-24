//! What travels between a front end and its host, of what the protocol has:
//! only what the front ends rumbo comes with use. A front end ignores the
//! fields it does not know.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The version of the protocol these front ends speak.
pub const VERSION: u32 = 3;

pub const INITIALIZE: &str = "initialize";
pub const RUN: &str = "run";
pub const STEER: &str = "steer";
pub const CANCEL: &str = "cancel";
pub const EVENT: &str = "event";
pub const DESCRIBE: &str = "describe";
pub const INVOKE: &str = "invoke";
pub const HISTORY: &str = "history";
pub const RECALL: &str = "recall";
pub const ASK: &str = "ask";

/// What the host says when the connection opens.
#[derive(Debug, Default, Deserialize)]
pub struct Attached {
    #[serde(default)]
    pub protocol: u32,
    /// The directory the session works in.
    #[serde(default)]
    pub dir: String,
    /// The session, unless it is a new one.
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub provider: String,
    /// Empty when none is chosen yet.
    #[serde(default)]
    pub model: String,
    /// What the user already asked for, to run without asking again.
    #[serde(default)]
    pub objective: Option<String>,
    /// Whether the user asked to continue the session's unfinished run.
    #[serde(default)]
    pub resume: bool,
    /// What the user chose for the front end.
    #[serde(default)]
    pub config: Option<Value>,
    /// What the host itself can be asked.
    #[serde(default)]
    pub functions: Vec<Function>,
}

/// What the front end answers.
#[derive(Serialize)]
pub(crate) struct Hello {
    pub protocol: u32,
    pub name: &'static str,
}

/// Something the host, the provider, or an extension can be asked to do.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Function {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub params: Vec<Choice>,
    /// What it does, when it cannot be undone, for the person to agree to.
    #[serde(default)]
    pub confirm: String,
    /// What a function of the host acts on.
    #[serde(default)]
    pub group: String,
    /// Whether it is there to list the values a parameter of another takes.
    #[serde(default)]
    pub lists: bool,
}

/// The group of the functions that change the extensions, and with them the
/// functions those offer.
pub const GROUP_EXTENSION: &str = "extension";

/// A parameter of a function.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Choice {
    #[serde(default)]
    pub name: String,
    /// `string`, `number`, or `boolean`.
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub description: String,
    /// The values it takes, when they are fixed.
    #[serde(rename = "enum", default)]
    pub accepted: Vec<String>,
    /// The function that lists them, when they are not.
    #[serde(default)]
    pub values: String,
    #[serde(default)]
    pub optional: bool,
}

/// What a run is asked for: an objective, or to go on with the last run.
#[derive(Debug, Default, Serialize)]
pub struct RunParams<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub objective: Option<&'a str>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub resume: bool,
}

/// How a run ended.
#[derive(Debug, Default, Deserialize)]
pub struct RunResult {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub session: Option<String>,
}

pub const STATUS_DONE: &str = "done";
pub const STATUS_CANCELLED: &str = "cancelled";

/// What a person tells a run while it works.
#[derive(Serialize)]
pub struct Steer<'a> {
    pub run: i64,
    pub text: &'a str,
}

/// What a `cancel` stops: a run or a function, by the id of its request.
#[derive(Debug, Default, Serialize)]
pub struct Cancel {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invoke: Option<i64>,
}

/// The function an `invoke` calls.
#[derive(Debug, Serialize)]
pub struct Invoke<'a> {
    pub target: &'static str,
    /// Which extension's it is, when it is one's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extension: Option<&'a str>,
    pub name: &'a str,
    pub params: &'a Value,
}

pub const TARGET_HOST: &str = "host";
pub const TARGET_PROVIDER: &str = "provider";
pub const TARGET_EXTENSION: &str = "extension";

/// What a function of the host answers, and the part of it those of a
/// provider share when they list something.
#[derive(Debug, Default, Deserialize)]
pub struct Answer {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub values: Vec<Item>,
    #[serde(default)]
    pub state: Option<State>,
}

/// One of the values something takes.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Item {
    pub value: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub description: String,
}

/// What the front end is attached to after a function of the host.
#[derive(Debug, Default, Deserialize)]
pub struct State {
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub model: String,
}

/// What the provider and the extensions offer.
#[derive(Debug, Default, Deserialize)]
pub struct Described {
    #[serde(default)]
    pub offers: Offers,
    #[serde(default)]
    pub extensions: Vec<Extension>,
}

#[derive(Debug, Default, Deserialize)]
pub struct Offers {
    #[serde(default)]
    pub functions: Vec<Function>,
}

#[derive(Debug, Default, Deserialize)]
pub struct Extension {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub functions: Vec<Function>,
}

/// What a session holds, in the events its runs sent.
#[derive(Debug, Default, Deserialize)]
pub struct History {
    #[serde(default)]
    pub events: Vec<Event>,
}

/// What the person asked in the sessions of the directory, the most recent
/// first.
#[derive(Debug, Default, Deserialize)]
pub struct Recalled {
    #[serde(default)]
    pub asked: Vec<String>,
}

/// A question for the person, from a function or from a tool of a run.
#[derive(Debug, Default, Deserialize)]
pub struct Ask {
    #[serde(default)]
    pub invoke: Option<i64>,
    #[serde(default)]
    pub run: Option<i64>,
    /// The tool that asks, when it is one.
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub text: String,
    /// Whether the answer is not to be shown.
    #[serde(default)]
    pub secret: bool,
}

/// What the person answered.
#[derive(Serialize)]
pub struct Asked<'a> {
    pub text: &'a str,
}

/// One thing that happened in a run.
#[derive(Debug, Default, Deserialize)]
pub struct Event {
    #[serde(rename = "type", default)]
    pub kind: String,
    /// The session it happened in.
    #[serde(default)]
    pub session: Option<String>,
    /// The function that says it, when it is not of a run.
    #[serde(default)]
    pub invoke: Option<i64>,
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
    /// The files given with what the person said.
    #[serde(default)]
    pub files: Vec<String>,
    /// How a run of the past ended.
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub usage: Option<Usage>,
    /// How many tokens the conversation takes, and how many the model
    /// holds. Zero is not known.
    #[serde(default)]
    pub context: u64,
    #[serde(default)]
    pub window: u64,
}

pub const EVENT_TEXT: &str = "text";
pub const EVENT_THOUGHT: &str = "thought";
pub const EVENT_CONTEXT: &str = "context";
pub const EVENT_TOOL_STARTED: &str = "tool_started";
pub const EVENT_TOOL_PROGRESS: &str = "tool_progress";
pub const EVENT_TOOL_FINISHED: &str = "tool_finished";
pub const EVENT_TURN: &str = "turn";
pub const EVENT_LOG: &str = "log";
pub const EVENT_OBJECTIVE: &str = "objective";
pub const EVENT_STEER: &str = "steer";
pub const EVENT_ENDED: &str = "ended";

/// The tokens of one request, as the provider counted them.
#[derive(Debug, Default, Clone, Copy, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub input: u64,
    #[serde(default)]
    pub output: u64,
    #[serde(default)]
    pub cache_read: u64,
    #[serde(default)]
    pub cache_write: u64,
}
