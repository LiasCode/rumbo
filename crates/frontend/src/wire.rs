//! What travels between the host and a front end, as
//! `docs/frontend-protocol.md` specifies it.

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

/// Whose line a `log` event is: something the host did on its own, or the
/// provider's own output.
pub const SOURCE_HOST: &str = "host";
pub const SOURCE_PROVIDER: &str = "provider";

/// Whose function an `invoke` calls. The provider's is the default.
pub(crate) const TARGET_HOST: &str = "host";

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
pub(crate) enum Status {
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
    pub params: Option<Value>,
    #[serde(default)]
    pub target: String,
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
#[derive(Default, Serialize)]
pub(crate) struct Event<'a> {
    #[serde(rename = "type")]
    pub kind: &'static str,
    /// The id of the request of the run it belongs to. What belongs to no
    /// run, such as a provider's diagnostics, has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<Box<RawValue>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<&'a str>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub failed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    /// How many tokens the conversation takes now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<u64>,
    /// How many the model holds, when the provider said.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<u64>,
}

pub(crate) const EVENT_TEXT: &str = "text";
pub(crate) const EVENT_TOOL_STARTED: &str = "tool_started";
pub(crate) const EVENT_TOOL_FINISHED: &str = "tool_finished";
pub(crate) const EVENT_TURN: &str = "turn";
pub(crate) const EVENT_LOG: &str = "log";

/// What the model reads of what a person said: the text, and a line that
/// names each file given with it, which the model reads with its tools when
/// it needs to.
pub fn said(text: &str, files: &[String]) -> String {
    let mut said = text.to_string();

    for (index, file) in files.iter().enumerate() {
        if index == 0 && !said.is_empty() {
            said.push('\n');
        }

        if !said.is_empty() {
            said.push('\n');
        }

        said.push_str(&format!("[file given: {file}]"));
    }

    said
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_files_given_are_named_after_what_was_said() {
        let files = ["a.png".to_string(), "/tmp/b.pdf".to_string()];

        assert_eq!(said("look", &[]), "look");
        assert_eq!(
            said("look", &files),
            "look\n\n[file given: a.png]\n[file given: /tmp/b.pdf]"
        );
        assert_eq!(
            said("", &files),
            "[file given: a.png]\n[file given: /tmp/b.pdf]"
        );
    }
}
