//! What travels between a program and its host, as `docs/protocol.md`
//! specifies it for a provider and `docs/extension-protocol.md` for an
//! extension, from the program's end.

use std::borrow::Cow;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;

use crate::provider::Hello;

/// The version of either protocol a program served by this crate speaks.
pub const VERSION: u32 = 1;

pub(crate) const INITIALIZE: &str = "initialize";
pub(crate) const COMPLETE: &str = "complete";
pub(crate) const INVOKE: &str = "invoke";
pub(crate) const CANCEL: &str = "cancel";
pub(crate) const DELTA: &str = "delta";
pub(crate) const THOUGHT: &str = "thought";
pub(crate) const SHUTDOWN: &str = "shutdown";
pub(crate) const ASK: &str = "ask";
pub(crate) const CALL: &str = "call";
pub(crate) const CHANGED: &str = "changed";

#[derive(Deserialize)]
pub(crate) struct Initialize {
    /// What the user registered an extension as. A provider is not told.
    #[serde(default)]
    pub name: String,
    pub config: Option<Value>,
}

#[derive(Serialize)]
pub(crate) struct Initialized {
    protocol: u32,
    name: &'static str,
    config: Value,
    #[serde(flatten)]
    description: Description,
}

impl From<Hello> for Initialized {
    fn from(hello: Hello) -> Self {
        Self {
            protocol: VERSION,
            name: hello.name,
            config: hello.config,
            description: hello.description,
        }
    }
}

/// What an extension has for the model and for the person.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Declared {
    pub name: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<Tool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub functions: Vec<Function>,
}

#[derive(Serialize)]
pub(crate) struct Extended {
    protocol: u32,
    #[serde(flatten)]
    declared: Declared,
}

impl From<Declared> for Extended {
    fn from(declared: Declared) -> Self {
        Self {
            protocol: VERSION,
            declared,
        }
    }
}

/// A call of a tool an extension declares.
#[derive(Debug, Clone, Deserialize)]
pub struct Call {
    pub name: String,
    /// The arguments, as the model wrote them.
    pub args: Option<Box<RawValue>>,
}

/// What a tool gives the model.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Called {
    pub text: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<Image>,
    /// Whether it failed, and the text says how to recover.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_error: bool,
}

/// What a provider says can be chosen and asked of it, for a front end to
/// offer.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Description {
    /// How a model is chosen. It has no name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<Choice>,
    /// What it accepts with a request, beyond the model.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<Choice>,
    /// The fields of its configuration, besides its options.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<Choice>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub functions: Vec<Function>,
}

/// One value that can be chosen.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Choice {
    #[serde(skip_serializing_if = "str::is_empty")]
    pub name: &'static str,
    #[serde(rename = "type")]
    pub kind: Kind,
    #[serde(skip_serializing_if = "str::is_empty")]
    pub description: &'static str,
    /// The values it accepts, when they are fixed.
    #[serde(rename = "enum", skip_serializing_if = "<[&str]>::is_empty")]
    pub accepted: &'static [&'static str],
    /// The function that lists the values it accepts, when they are not.
    #[serde(skip_serializing_if = "str::is_empty")]
    pub values: &'static str,
    /// What applies when nothing is chosen, for a person to see.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    String,
    Number,
    Boolean,
}

/// One thing a program can be asked to do for the person.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Function {
    pub name: &'static str,
    pub description: Cow<'static, str>,
    /// What it does, when it cannot be undone, for the person to agree to.
    #[serde(skip_serializing_if = "str::is_empty")]
    pub confirm: &'static str,
    /// Whether it is there to list the values something takes.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub lists: bool,
}

/// What a function that lists the values of something answers.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Listed {
    pub values: Vec<Listing>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Listing {
    pub value: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
}

#[derive(Deserialize)]
pub(crate) struct Invoke {
    pub name: String,
    pub params: Option<Value>,
}

#[derive(Deserialize)]
pub(crate) struct Cancel {
    pub id: i64,
}

#[derive(Serialize)]
pub(crate) struct Delta<'a> {
    pub id: i64,
    pub text: &'a str,
}

#[derive(Serialize)]
pub(crate) struct Ask<'a> {
    pub id: i64,
    pub text: &'a str,
    pub secret: bool,
}

#[derive(Deserialize)]
pub(crate) struct Answered {
    #[serde(default)]
    pub text: String,
}

#[derive(Serialize)]
pub(crate) struct Empty {}

/// A conversation to answer.
#[derive(Debug, Clone, Deserialize)]
pub struct Complete {
    pub model: String,
    #[serde(default)]
    pub system: String,
    pub messages: Vec<Message>,
    #[serde(default)]
    pub tools: Vec<Tool>,
    /// The limit on the length of the answer, unless it is the provider's
    /// to choose.
    #[serde(default, deserialize_with = "above_zero")]
    pub max_tokens: Option<u32>,
    /// The values chosen for the options the provider describes.
    #[serde(default)]
    pub options: Option<Value>,
}

/// A limit of 0 is none.
fn above_zero<'de, D: Deserializer<'de>>(given: D) -> Result<Option<u32>, D::Error> {
    let limit = Option::<u32>::deserialize(given)?;

    Ok(limit.filter(|limit| *limit > 0))
}

/// A tool the model can call.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tool {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// The JSON Schema of its arguments.
    pub schema: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(from = "WireMessage", into = "WireMessage")]
pub struct Message {
    pub role: Role,
    pub content: Vec<Block>,
}

#[derive(Debug, Clone)]
pub enum Block {
    Text {
        text: String,
        /// What a person gave with the text.
        images: Vec<Image>,
    },
    ToolCall {
        id: String,
        name: String,
        args: Box<RawValue>,
    },
    ToolResult {
        id: String,
        text: String,
        is_error: bool,
        /// What the result shows.
        images: Vec<Image>,
    },
    /// What a provider needs back, as it gave it. One that is not this
    /// provider's is skipped.
    Opaque { data: Value },
}

impl Block {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text {
            text: text.into(),
            images: Vec::new(),
        }
    }

    /// A call of the model's, with its arguments as it wrote them. Those
    /// that are not JSON travel as a JSON string, so the host can reject
    /// them and tell the model, and none at all is an empty object.
    pub fn call(id: impl Into<String>, name: impl Into<String>, written: &str) -> Self {
        let written = if written.trim().is_empty() {
            "{}"
        } else {
            written
        };

        let args = RawValue::from_string(written.to_string()).unwrap_or_else(|_| {
            // A string always becomes JSON.
            serde_json::value::to_raw_value(written).unwrap_or_default()
        });

        Self::ToolCall {
            id: id.into(),
            name: name.into(),
            args,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Image {
    pub media_type: String,
    /// The bytes, in base64.
    pub data: String,
}

impl Image {
    /// The image as an address that holds it.
    pub fn data_url(&self) -> String {
        format!("data:{};base64,{}", self.media_type, self.data)
    }
}

#[derive(Serialize, Deserialize)]
struct WireMessage {
    role: Role,
    content: Vec<WireBlock>,
}

/// A block as it travels: which of its fields it has depends on its type.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct WireBlock {
    #[serde(rename = "type")]
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    args: Option<Box<RawValue>>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    is_error: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    images: Vec<Image>,
}

const TEXT: &str = "text";
const TOOL_CALL: &str = "tool_call";
const TOOL_RESULT: &str = "tool_result";
const OPAQUE: &str = "opaque";

impl From<WireMessage> for Message {
    fn from(message: WireMessage) -> Self {
        Self {
            role: message.role,
            content: message
                .content
                .into_iter()
                .filter_map(WireBlock::block)
                .collect(),
        }
    }
}

impl From<Message> for WireMessage {
    fn from(message: Message) -> Self {
        Self {
            role: message.role,
            content: message.content.into_iter().map(WireBlock::from).collect(),
        }
    }
}

impl WireBlock {
    /// The block it is, or nothing for one of a type this version of the
    /// protocol does not have.
    fn block(self) -> Option<Block> {
        match self.kind.as_str() {
            TEXT => Some(Block::Text {
                text: self.text.unwrap_or_default(),
                images: self.images,
            }),

            TOOL_CALL => Some(Block::ToolCall {
                id: self.id.unwrap_or_default(),
                name: self.name.unwrap_or_default(),
                args: self.args.unwrap_or_default(),
            }),

            TOOL_RESULT => Some(Block::ToolResult {
                id: self.id.unwrap_or_default(),
                text: self.text.unwrap_or_default(),
                is_error: self.is_error,
                images: self.images,
            }),

            OPAQUE => Some(Block::Opaque {
                data: self.data.unwrap_or_default(),
            }),

            _ => None,
        }
    }
}

impl From<Block> for WireBlock {
    fn from(block: Block) -> Self {
        match block {
            Block::Text { text, images } => Self {
                kind: TEXT.to_string(),
                text: Some(text),
                images,
                ..Self::default()
            },

            Block::ToolCall { id, name, args } => Self {
                kind: TOOL_CALL.to_string(),
                id: Some(id),
                name: Some(name),
                args: Some(args),
                ..Self::default()
            },

            Block::ToolResult {
                id,
                text,
                is_error,
                images,
            } => Self {
                kind: TOOL_RESULT.to_string(),
                id: Some(id),
                text: Some(text),
                is_error,
                images,
                ..Self::default()
            },

            Block::Opaque { data } => Self {
                kind: OPAQUE.to_string(),
                data: Some(data),
                ..Self::default()
            },
        }
    }
}

/// The answer to a conversation.
#[derive(Debug, Clone, Serialize)]
pub struct Completed {
    pub message: Message,
    pub stop: Stop,
    pub usage: Usage,
    /// How many tokens the model's context holds, when it is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
}

/// Why an answer ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stop {
    /// The model finished it.
    #[default]
    End,
    /// It has calls for the host to run.
    ToolCalls,
    /// The limit on its length cut it.
    MaxTokens,
    /// The model declined.
    Refusal,
}

/// The tokens of a request: `cache_read` came from the cache, `cache_write`
/// went into it, and `input` is the rest of what was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    /// How many tokens the conversation takes with the answer, when it is
    /// not all of these: a request for which the model was asked several
    /// times costs each of them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<u64>,
}
