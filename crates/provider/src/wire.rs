//! What travels between the host and a provider: JSON-RPC 2.0 objects, one
//! to a line, as `docs/protocol.md` specifies them.

use rumbo_core::{Block, Message, Role, Stop, ToolCall, ToolDef, ToolResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;

/// The version of the protocol this host speaks.
pub const VERSION: u32 = 1;

pub(crate) const INITIALIZE: &str = "initialize";
pub(crate) const COMPLETE: &str = "complete";
pub(crate) const CANCEL: &str = "cancel";
pub(crate) const DELTA: &str = "delta";
pub(crate) const SHUTDOWN: &str = "shutdown";
pub(crate) const ASK: &str = "ask";

/// The error codes a provider chooses: a failure worth sending again, and a
/// request that did not fit in the model's context.
pub(crate) const CODE_TRANSIENT: i64 = 1;
pub(crate) const CODE_OVERFLOW: i64 = 2;
pub(crate) const CODE_INVALID_PARAMS: i64 = -32602;

/// A message the host writes: a request when it has an id and a method, a
/// notification when it has a method alone, and an answer to a request of
/// the provider's when it has an id and an error.
#[derive(Serialize)]
struct Outgoing<'a, P> {
    jsonrpc: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    method: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    params: Option<&'a P>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<Failure>,
}

pub(crate) fn request<P: Serialize>(
    id: i64,
    method: &str,
    params: &P,
) -> serde_json::Result<String> {
    serde_json::to_string(&Outgoing {
        jsonrpc: "2.0",
        id: Some(id),
        method: Some(method),
        params: Some(params),
        error: None,
    })
}

pub(crate) fn notification<P: Serialize>(method: &str, params: &P) -> serde_json::Result<String> {
    serde_json::to_string(&Outgoing {
        jsonrpc: "2.0",
        id: None,
        method: Some(method),
        params: Some(params),
        error: None,
    })
}

/// The answer that declines the request `id` of the provider's.
pub(crate) fn refusal(id: i64, code: i64, message: &str) -> serde_json::Result<String> {
    serde_json::to_string(&Outgoing::<()> {
        jsonrpc: "2.0",
        id: Some(id),
        method: None,
        params: None,
        error: Some(Failure {
            code,
            message: message.to_string(),
        }),
    })
}

/// A message the provider wrote: an answer when it has no method, and a
/// notification or a request of its own when it has one.
#[derive(Deserialize)]
pub(crate) struct Incoming {
    pub id: Option<i64>,
    pub method: Option<String>,
    pub params: Option<Box<RawValue>>,
    pub result: Option<Box<RawValue>>,
    pub error: Option<Failure>,
}

/// A JSON-RPC error.
#[derive(Serialize, Deserialize)]
pub(crate) struct Failure {
    pub code: i64,
    #[serde(default)]
    pub message: String,
}

#[derive(Serialize)]
pub(crate) struct InitializeParams<'a> {
    pub protocol: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config: Option<&'a Value>,
}

#[derive(Deserialize)]
pub(crate) struct InitializeResult {
    pub protocol: u32,
    #[serde(default)]
    pub name: String,
    pub config: Option<Value>,
    #[serde(flatten)]
    pub description: Description,
}

/// How a provider says what can be chosen and asked of it. The host passes
/// it on without knowing what any of it means. All of it is optional.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Description {
    /// How a model is chosen, usually by naming the function that lists
    /// them. It has no name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<Choice>,
    /// What the provider accepts with a request, beyond the model.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<Choice>,
    /// The fields of the provider's configuration, besides its options.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<Choice>,
    /// What the provider can be asked to do.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub functions: Vec<Function>,
}

/// One value that can be chosen: an option of the provider, a field of its
/// configuration, or a parameter of one of its functions.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Choice {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// `string`, `number`, or `boolean`.
    #[serde(rename = "type", default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// The values a string accepts, when they are fixed.
    #[serde(rename = "enum", default, skip_serializing_if = "Vec::is_empty")]
    pub accepted: Vec<String>,
    /// The function that returns the accepted values, when they are not.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub values: String,
    /// The value in force when none is chosen, for a person to see.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    /// Whether a parameter of a function may be left out.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub optional: bool,
}

/// One operation a provider can be asked for.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Function {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<Choice>,
    /// What the function does, when it cannot be undone, for a person to
    /// agree to before it is called.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub confirm: String,
    /// Whether the function is there to list the values another takes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lists: bool,
}

/// The tokens of one request, as the provider counted them: `cache_read`
/// came from its cache, `cache_write` went into it, and `input` is the rest
/// of what was sent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Serialize)]
pub(crate) struct Complete<'a> {
    pub model: &'a str,
    pub system: &'a str,
    pub messages: Vec<WireMessage>,
    #[serde(skip_serializing_if = "<[ToolDef]>::is_empty")]
    pub tools: &'a [ToolDef],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<&'a Value>,
}

#[derive(Deserialize)]
pub(crate) struct Completed {
    pub message: WireMessage,
    #[serde(default)]
    pub stop: String,
    #[serde(default)]
    pub usage: Usage,
    pub context_window: Option<u64>,
}

#[derive(Deserialize)]
pub(crate) struct Delta {
    pub id: i64,
    #[serde(default)]
    pub text: String,
}

#[derive(Serialize)]
pub(crate) struct Cancel {
    pub id: i64,
}

#[derive(Serialize)]
pub(crate) struct Empty {}

/// A message as it travels. It differs from the core's in its tool calls,
/// whose arguments travel as the JSON the model wrote and not as text.
#[derive(Serialize, Deserialize)]
pub(crate) struct WireMessage {
    pub role: Role,
    pub content: Vec<WireBlock>,
}

/// A block as it travels: which of its fields it has depends on its type.
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct WireBlock {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    args: Option<Box<RawValue>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    is_error: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    data: Option<Box<RawValue>>,
}

const TEXT: &str = "text";
const TOOL_CALL: &str = "tool_call";
const TOOL_RESULT: &str = "tool_result";
const OPAQUE: &str = "opaque";

impl From<&Message> for WireMessage {
    fn from(message: &Message) -> Self {
        Self {
            role: message.role,
            content: message.content.iter().map(WireBlock::from).collect(),
        }
    }
}

impl From<&Block> for WireBlock {
    fn from(block: &Block) -> Self {
        match block {
            Block::Text { text } => Self {
                kind: TEXT.to_string(),
                text: Some(text.clone()),
                ..Self::default()
            },

            Block::ToolCall(call) => Self {
                kind: TOOL_CALL.to_string(),
                id: Some(call.id.clone()),
                name: Some(call.name.clone()),
                args: Some(travelling(&call.args)),
                ..Self::default()
            },

            Block::ToolResult(result) => Self {
                kind: TOOL_RESULT.to_string(),
                id: Some(result.id.clone()),
                text: Some(result.text.clone()),
                is_error: result.is_error,
                ..Self::default()
            },

            Block::Opaque { data } => Self {
                kind: OPAQUE.to_string(),
                data: serde_json::value::to_raw_value(data).ok(),
                ..Self::default()
            },
        }
    }
}

/// The arguments of a call as they travel: as they are when they are JSON,
/// and otherwise as a JSON string, which a provider sends back the same way.
fn travelling(args: &str) -> Box<RawValue> {
    RawValue::from_string(args.to_string()).unwrap_or_else(|_| {
        // A string always becomes JSON.
        serde_json::value::to_raw_value(args).unwrap_or_default()
    })
}

impl WireBlock {
    /// The block as the core knows it, or nothing for one of a type it does
    /// not have.
    pub fn into_block(self) -> Option<Block> {
        match self.kind.as_str() {
            TEXT => Some(Block::Text {
                text: self.text.unwrap_or_default(),
            }),

            // The arguments stay as the model wrote them: the loop checks
            // them, and tells the model when they are not what a tool takes.
            TOOL_CALL => Some(Block::ToolCall(ToolCall {
                id: self.id.unwrap_or_default(),
                name: self.name.unwrap_or_default(),
                args: self
                    .args
                    .map(|args| args.get().to_string())
                    .unwrap_or_default(),
            })),

            TOOL_RESULT => Some(Block::ToolResult(ToolResult {
                id: self.id.unwrap_or_default(),
                text: self.text.unwrap_or_default(),
                is_error: self.is_error,
            })),

            OPAQUE => Some(Block::Opaque {
                data: self
                    .data
                    .and_then(|data| serde_json::from_str(data.get()).ok())
                    .unwrap_or(Value::Null),
            }),

            _ => None,
        }
    }
}

/// Why an answer ended, from the word the protocol has for it. An answer
/// that calls tools ended whole: that it calls them is in its content.
pub(crate) fn stop(word: &str) -> Stop {
    match word {
        "max_tokens" => Stop::Cut,
        "refusal" => Stop::Refusal,
        _ => Stop::End,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn call(args: &str) -> Block {
        Block::ToolCall(ToolCall {
            id: "1".to_string(),
            name: "read".to_string(),
            args: args.to_string(),
        })
    }

    #[test]
    fn a_message_travels_as_the_protocol_says() {
        let message = Message {
            role: Role::Assistant,
            content: vec![
                Block::Text {
                    text: "Reading.".to_string(),
                },
                call("{\"path\": \"a.txt\"}"),
                Block::Opaque {
                    data: json!({"signature": "abc"}),
                },
            ],
        };

        let sent = serde_json::to_value(WireMessage::from(&message)).unwrap();

        assert_eq!(
            sent,
            json!({"role": "assistant", "content": [
                {"type": "text", "text": "Reading."},
                {"type": "tool_call", "id": "1", "name": "read", "args": {"path": "a.txt"}},
                {"type": "opaque", "data": {"signature": "abc"}},
            ]})
        );

        let user = Message {
            role: Role::User,
            content: vec![Block::ToolResult(ToolResult {
                id: "1".to_string(),
                text: "no such file".to_string(),
                is_error: true,
            })],
        };

        assert_eq!(
            serde_json::to_value(WireMessage::from(&user)).unwrap(),
            json!({"role": "user", "content": [
                {"type": "tool_result", "id": "1", "text": "no such file", "is_error": true},
            ]})
        );
    }

    // What a provider is sent back of a call is what it sent, to the byte,
    // so the start of a request stays what the provider has seen.
    #[test]
    fn the_arguments_of_a_call_come_back_as_they_went() {
        let written = r#"{"type":"tool_call","id":"1","name":"read","args":{"b": 1.0,  "a": 1e2}}"#;
        let received: WireBlock = serde_json::from_str(written).unwrap();
        let block = received.into_block().unwrap();

        assert_eq!(block, call(r#"{"b": 1.0,  "a": 1e2}"#));
        assert_eq!(
            serde_json::to_string(&WireBlock::from(&block)).unwrap(),
            written
        );
    }

    // What the model wrote that is not JSON travels as a string, and the
    // loop tells the model when it reaches a tool.
    #[test]
    fn arguments_that_are_not_json_travel_as_a_string() {
        let sent = serde_json::to_value(WireBlock::from(&call("{\"path\": "))).unwrap();

        assert_eq!(sent["args"], json!("{\"path\": "));

        let received: WireBlock = serde_json::from_value(sent).unwrap();

        assert_eq!(received.into_block().unwrap(), call(r#""{\"path\": ""#));
    }

    #[test]
    fn what_the_core_does_not_have_is_left_out() {
        let received: Completed = serde_json::from_value(json!({
            "message": {"role": "assistant", "content": [
                {"type": "text", "text": "Look.", "images": [{"media_type": "image/png", "data": "AA=="}]},
                {"type": "hologram", "depth": 3},
            ]},
            "stop": "tool_calls",
            "usage": {"input": 12, "output": 3},
        }))
        .unwrap();

        let content: Vec<Block> = received
            .message
            .content
            .into_iter()
            .filter_map(WireBlock::into_block)
            .collect();

        assert_eq!(
            content,
            [Block::Text {
                text: "Look.".to_string()
            }]
        );
        assert_eq!(stop(&received.stop), Stop::End);
        assert_eq!(stop("max_tokens"), Stop::Cut);
        assert_eq!(stop("refusal"), Stop::Refusal);
        assert_eq!(received.usage.input, 12);
        assert_eq!(received.usage.cache_read, 0);
    }
}
