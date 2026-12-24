//! What travels between the host and a front end, as
//! `docs/frontend-protocol.md` specifies it.

use std::fmt;
use std::time::Duration;

use rumbo_provider::{Description, Function, Usage};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;

/// The version of the protocol this host speaks.
pub const VERSION: u32 = 3;

pub(crate) const INITIALIZE: &str = "initialize";
pub(crate) const RUN: &str = "run";
pub(crate) const STEER: &str = "steer";
pub(crate) const CANCEL: &str = "cancel";
pub(crate) const EVENT: &str = "event";
pub(crate) const DESCRIBE: &str = "describe";
pub(crate) const INVOKE: &str = "invoke";
pub(crate) const HISTORY: &str = "history";
pub(crate) const RECALL: &str = "recall";
pub(crate) const PROCESSES: &str = "processes";
pub(crate) const ASK: &str = "ask";

/// Whose line a `log` event is: something the host did on its own, or the
/// own output of the provider or of an extension.
pub const SOURCE_HOST: &str = "host";
pub const SOURCE_PROVIDER: &str = "provider";
pub const SOURCE_EXTENSION: &str = "extension";

/// Whose function an `invoke` calls. The provider's is the default.
pub(crate) const TARGET_PROVIDER: &str = "provider";
pub(crate) const TARGET_HOST: &str = "host";
pub(crate) const TARGET_EXTENSION: &str = "extension";

/// What a front end is told it is attached to, when the connection opens.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Attached {
    /// The directory the session works in.
    pub dir: String,
    /// The host's session, which a new one does not have until its first
    /// run makes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// What the session is called.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub provider: String,
    /// Empty when nothing chose one yet.
    pub model: String,
    /// What the user already asked for, which the front end is expected to
    /// run without asking again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub objective: Option<String>,
    /// Whether the user asked to continue the session's unfinished run,
    /// which the front end is expected to do.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub resume: bool,
    /// What the user chose for the front end. Its meaning is the front
    /// end's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config: Option<Value>,
    /// What the host itself can be asked, whatever the provider.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub functions: Vec<Function>,
}

#[derive(Serialize)]
pub(crate) struct Initialize<'a> {
    pub protocol: u32,
    #[serde(flatten)]
    pub attached: &'a Attached,
}

#[derive(Deserialize)]
pub(crate) struct Initialized {
    pub protocol: u32,
    #[serde(default)]
    pub name: String,
    pub config: Option<Value>,
}

/// What a front end asks a run for: an objective, the files the person gave
/// with it, or both; or to continue the session's last run where it
/// stopped.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct RunParams {
    #[serde(default)]
    pub objective: String,
    /// The paths of the files given with the objective. The host reads none
    /// of them: the model is told each path.
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub resume: bool,
    /// The model for this run, when it is not the one in force. Empty
    /// leaves that one.
    #[serde(default)]
    pub model: String,
    /// The values of the provider's options for this run, as an object.
    /// What is left out keeps the value in force.
    pub options: Option<Value>,
}

#[derive(Serialize)]
pub(crate) struct RunResult {
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

/// How a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Done,
    Failed,
    Cancelled,
}

#[derive(Default, Deserialize)]
pub(crate) struct Steer {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub run: i64,
}

/// What a cancel names: a run, by the id of its request, or a request that
/// is answered in the background, by its id. Neither is every run.
#[derive(Default, Deserialize)]
pub(crate) struct Cancel {
    #[serde(default)]
    pub run: i64,
    #[serde(default)]
    pub invoke: i64,
}

#[derive(Default, Deserialize)]
pub(crate) struct Invoke {
    #[serde(default)]
    pub name: String,
    pub params: Option<Box<RawValue>>,
    #[serde(default)]
    pub target: String,
    /// Which extension's, when the target is one.
    #[serde(default)]
    pub extension: String,
}

#[derive(Serialize)]
pub(crate) struct ProcessesResult {
    pub processes: Vec<ProcessUse>,
}

/// A process of the host, and what it uses of the machine.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProcessUse {
    pub pid: u32,
    /// The process that started it.
    pub parent: u32,
    pub role: ProcessRole,
    /// Which provider or extension it is of, when it is of one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The name of its program, without its arguments.
    pub command: String,
    /// What it holds in memory, in bytes.
    pub memory: u64,
    /// The processor time it has used since it started, in seconds.
    pub cpu: f64,
}

/// What a process is to the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessRole {
    Host,
    /// The front end, when the host started it.
    Frontend,
    Provider,
    Extension,
    /// What the model left running.
    Background,
    /// Anything else the host started, such as the command a tool runs.
    Command,
}

impl fmt::Display for ProcessRole {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Host => "host",
            Self::Frontend => "frontend",
            Self::Provider => "provider",
            Self::Extension => "extension",
            Self::Background => "background",
            Self::Command => "command",
        })
    }
}

/// A question for the person, from the function of an `invoke`, or from a
/// tool the model called in a run.
#[derive(Default, Serialize)]
pub(crate) struct Ask<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invoke: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<&'a str>,
    /// The name of the tool.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<&'a str>,
    pub text: &'a str,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub secret: bool,
}

/// What the person typed.
#[derive(Deserialize)]
pub(crate) struct Typed {
    #[serde(default)]
    pub text: String,
}

/// What the session's provider offers and what is in force there, from
/// which a front end builds its choices without knowing the provider.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Described {
    pub provider: String,
    /// The model a run uses unless it says otherwise.
    pub model: String,
    /// The values of the provider's options a run uses unless it says
    /// otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<Value>,
    /// What the provider said can be chosen and asked of it, unchanged.
    pub offers: Description,
    /// The extensions that have functions.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<ExtensionOffer>,
}

/// The functions an extension said a person can call, unchanged.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ExtensionOffer {
    /// The name of the extension, which a call of one of them says.
    pub name: String,
    pub functions: Vec<Function>,
}

/// The answer of a function of the host.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct HostResult {
    /// The outcome in words, for a person.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
    /// What a function that lists something lists.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<Item>,
    /// What the front end is attached to after the call, which the function
    /// may have changed.
    pub state: State,
}

/// One of the values a function lists, with what a person needs to
/// recognize it.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Item {
    pub value: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
}

#[derive(Serialize)]
pub(crate) struct Empty {}

/// What a front end is attached to.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct State {
    pub dir: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub provider: String,
    pub model: String,
}

/// Something that happened in a run. `kind` says which of the other fields
/// it has.
///
/// Outside this layer it is something to pass on as it is written, to who
/// follows what happens besides the front end.
#[derive(Default, Serialize)]
pub struct Event<'a> {
    #[serde(rename = "type")]
    pub(crate) kind: &'static str,
    /// The id of the request of the run it belongs to. What belongs to no
    /// run, such as a provider's diagnostics, has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) run: Option<i64>,
    /// The id of the request that called the function that says it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) invoke: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) session: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) text: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) name: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) args: Option<Box<RawValue>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) result: Option<&'a str>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) failed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) source: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) usage: Option<Usage>,
    /// How many tokens the conversation takes now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) context: Option<u64>,
    /// How many the model holds, when the provider said.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) window: Option<u64>,
    /// The names of the ambient sections sent to the model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) sections: Option<&'a [String]>,
    /// The paths of the files a person gave with what they said.
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    pub(crate) files: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) status: Option<Status>,
    /// How long a run took, in milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) took: Option<u64>,
}

impl Event<'_> {
    /// What kind of event it is, by the name the protocol has for it.
    pub fn kind(&self) -> &'static str {
        self.kind
    }

    /// Whose line it is, for a diagnostic.
    pub fn source(&self) -> Option<&'static str> {
        self.source
    }
}

/// The arguments of a call as the model wrote them. What is not JSON, as
/// those of an answer that was cut, travels as a JSON string.
pub(crate) fn args(written: &str) -> Box<RawValue> {
    RawValue::from_string(written.to_string())
        .unwrap_or_else(|_| serde_json::value::to_raw_value(written).unwrap_or_default())
}

/// What the host's session holds, told in events, oldest first, so a front
/// end can show a session it continues as if it had followed every run.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct History {
    /// The session, which a new one that holds nothing does not have yet.
    pub session: Option<String>,
    pub events: Vec<Past>,
}

/// One thing a session's history tells: what a run told while it worked,
/// and what a front end knows without being told of the runs it follows
/// itself, what each was asked and how each ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Past {
    /// Ambient context was sent to the model, by the names of its sections.
    Context {
        sections: Vec<String>,
    },
    /// The objective a run was given, and the files given with it.
    Objective {
        text: String,
        files: Vec<String>,
    },
    /// What the person told a run while it worked.
    Steer {
        text: String,
        files: Vec<String>,
    },
    /// The model's text, whole rather than in pieces.
    Text(String),
    ToolStarted {
        name: String,
        args: String,
    },
    ToolFinished {
        name: String,
        result: String,
        failed: bool,
    },
    /// One answer of the model. `context` is zero where the conversation
    /// had just been replaced by a summary.
    Turn {
        usage: Usage,
        context: u64,
        window: Option<u64>,
    },
    /// A diagnostic, and whose it is.
    Log {
        text: String,
        source: &'static str,
    },
    /// How a run ended, why when it failed, and how long it took, when the
    /// session knows.
    Ended {
        status: Status,
        text: String,
        took: Option<Duration>,
    },
}

impl Past {
    /// The event that tells it. A history names no run, since the ids of
    /// runs belong to the connection that asked for them.
    pub(crate) fn event<'a>(&'a self, session: Option<&'a str>) -> Event<'a> {
        let event = Event {
            session,
            ..Event::default()
        };

        match self {
            Past::Context { sections } => Event {
                kind: EVENT_CONTEXT,
                sections: Some(sections),
                ..event
            },

            Past::Objective { text, files } => Event {
                kind: EVENT_OBJECTIVE,
                text: Some(text),
                files,
                ..event
            },

            Past::Steer { text, files } => Event {
                kind: EVENT_STEER,
                text: Some(text),
                files,
                ..event
            },

            Past::Text(text) => Event {
                kind: EVENT_TEXT,
                text: Some(text),
                ..event
            },

            Past::ToolStarted {
                name,
                args: written,
            } => Event {
                kind: EVENT_TOOL_STARTED,
                name: Some(name),
                args: Some(args(written)),
                ..event
            },

            Past::ToolFinished {
                name,
                result,
                failed,
            } => Event {
                kind: EVENT_TOOL_FINISHED,
                name: Some(name),
                result: Some(result),
                failed: *failed,
                ..event
            },

            Past::Turn {
                usage,
                context,
                window,
            } => Event {
                kind: EVENT_TURN,
                usage: Some(*usage),
                context: Some(*context).filter(|context| *context > 0),
                window: *window,
                ..event
            },

            Past::Log { text, source } => Event {
                kind: EVENT_LOG,
                text: Some(text),
                source: Some(source),
                ..event
            },

            Past::Ended { status, text, took } => Event {
                kind: EVENT_ENDED,
                status: Some(*status),
                text: Some(text.as_str()).filter(|text| !text.is_empty()),
                took: took.map(|took| took.as_millis() as u64),
                ..event
            },
        }
    }
}

#[derive(Serialize)]
pub(crate) struct HistoryResult<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<&'a str>,
    pub events: Vec<Event<'a>>,
}

#[derive(Serialize)]
pub(crate) struct RecallResult {
    pub asked: Vec<String>,
}

pub(crate) const EVENT_CONTEXT: &str = "context";
pub(crate) const EVENT_OBJECTIVE: &str = "objective";
pub(crate) const EVENT_STEER: &str = "steer";
pub(crate) const EVENT_ENDED: &str = "ended";
pub(crate) const EVENT_TEXT: &str = "text";
pub(crate) const EVENT_THOUGHT: &str = "thought";
pub(crate) const EVENT_TOOL_STARTED: &str = "tool_started";
pub(crate) const EVENT_TOOL_PROGRESS: &str = "tool_progress";
pub(crate) const EVENT_TOOL_FINISHED: &str = "tool_finished";
pub(crate) const EVENT_TURN: &str = "turn";
pub(crate) const EVENT_LOG: &str = "log";
