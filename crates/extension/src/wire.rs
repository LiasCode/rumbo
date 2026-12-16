//! What travels between the host and an extension, as
//! `docs/extension-protocol.md` specifies it.

use rumbo_core::{Image, ToolDef};
use rumbo_provider::Function;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;

/// The version of the protocol this host speaks.
pub const VERSION: u32 = 1;

pub(crate) const INITIALIZE: &str = "initialize";
pub(crate) const CALL: &str = "call";
pub(crate) const SECTION: &str = "section";
pub(crate) const INVOKE: &str = "invoke";
pub(crate) const EVENT: &str = "event";
pub(crate) const CANCEL: &str = "cancel";
pub(crate) const SHUTDOWN: &str = "shutdown";
pub(crate) const DELTA: &str = "delta";
pub(crate) const ASK: &str = "ask";
pub(crate) const CHANGED: &str = "changed";

#[derive(Serialize)]
pub(crate) struct Initialize<'a> {
    pub protocol: u32,
    /// What the user registered the extension as.
    pub name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config: Option<&'a Value>,
}

/// What an extension says of itself when it starts. It has what it declares
/// here, and is asked for nothing else.
#[derive(Deserialize)]
pub(crate) struct Initialized {
    pub protocol: u32,
    #[serde(default)]
    pub name: String,
    pub tools: Option<Vec<Declaration>>,
    pub sections: Option<Vec<String>>,
    pub events: Option<Vec<String>>,
    pub functions: Option<Vec<Function>>,
}

/// A tool as an extension declares it, which nothing has checked yet.
#[derive(Deserialize)]
pub(crate) struct Declaration {
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    schema: Value,
}

impl From<Declaration> for ToolDef {
    fn from(declared: Declaration) -> Self {
        Self {
            name: declared.name,
            description: declared.description,
            schema: declared.schema,
        }
    }
}

/// A call of a tool of the extension.
#[derive(Serialize)]
pub(crate) struct Call<'a> {
    pub name: &'a str,
    /// The arguments the model gave, as it wrote them.
    pub args: &'a RawValue,
    pub dir: &'a str,
    pub session: &'a str,
}

/// What a call returned, whoever the tool is of: what an extension answers,
/// and what it is answered when it calls a tool of rumbo's.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Called {
    #[serde(default)]
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<Image>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_error: bool,
}

#[derive(Serialize)]
pub(crate) struct Section<'a> {
    pub name: &'a str,
    pub dir: &'a str,
    pub session: &'a str,
}

#[derive(Deserialize)]
pub(crate) struct Told {
    #[serde(default)]
    pub text: String,
}

#[derive(Serialize)]
pub(crate) struct Invoke<'a> {
    pub name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<&'a RawValue>,
}

/// What the extension says while it works on the request `id` of the
/// host's.
#[derive(Deserialize)]
pub(crate) struct Delta {
    pub id: i64,
    #[serde(default)]
    pub text: String,
}

/// A question for the person, asked in the request `id` of the host's.
#[derive(Deserialize)]
pub(crate) struct Ask {
    pub id: i64,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub secret: bool,
}

#[derive(Serialize)]
pub(crate) struct Answered {
    pub text: String,
}

/// A call of a tool of rumbo's, which the extension makes while it answers
/// the call `id` of the host's.
#[derive(Deserialize)]
pub(crate) struct OwnCall {
    pub id: i64,
    pub name: String,
    pub args: Option<Box<RawValue>>,
}

#[derive(Serialize)]
pub(crate) struct Cancel {
    pub id: i64,
}

#[derive(Serialize)]
pub(crate) struct Empty {}
