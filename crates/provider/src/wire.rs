//! What travels between the host and a provider: JSON-RPC 2.0 objects, one
//! to a line, as `docs/protocol.md` specifies them.

use rumbo_core::{Block, Image, Message, Role, Stop, ToolCall, ToolDef, ToolResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;

use crate::provider::CompleteParams;

/// The version of the protocol this host speaks.
pub const VERSION: u32 = 1;

pub(crate) const INITIALIZE: &str = "initialize";
pub(crate) const COMPLETE: &str = "complete";
pub(crate) const INVOKE: &str = "invoke";
pub(crate) const CANCEL: &str = "cancel";
pub(crate) const DELTA: &str = "delta";
pub(crate) const THOUGHT: &str = "thought";
pub(crate) const SHUTDOWN: &str = "shutdown";
pub(crate) const ASK: &str = "ask";

/// The error codes a provider chooses: a failure worth sending again, and a
/// request that did not fit in the model's context.
pub(crate) const CODE_TRANSIENT: i64 = 1;
pub(crate) const CODE_OVERFLOW: i64 = 2;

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
    /// What a function of the host acts on, so a front end can list them
    /// apart. A provider's functions are all the provider's, and leave it
    /// empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group: String,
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
    /// How many tokens the conversation takes with the answer, when it is
    /// not all of these: a request for which the model was asked several
    /// times, as one that searches where the model runs, costs each of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<u64>,
}

impl Usage {
    /// How many tokens the conversation takes with the answer.
    pub fn context(&self) -> u64 {
        self.context
            .unwrap_or(self.input + self.cache_read + self.cache_write + self.output)
    }
}

/// What a function that lists the values of something answers with.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub(crate) struct Listed {
    #[serde(default)]
    pub values: Vec<Listing>,
}

/// One of the values a function lists, with what a person needs to
/// recognize it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Listing {
    pub value: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Serialize)]
pub(crate) struct Invoke<'a> {
    pub name: &'a str,
    /// The arguments, as whoever calls the function wrote them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<&'a RawValue>,
}

/// A question for the person, from the function of the `invoke` `id`.
#[derive(Deserialize)]
pub(crate) struct Ask {
    pub id: i64,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub secret: bool,
}

#[derive(Serialize)]
pub(crate) struct Answered<'a> {
    pub text: &'a str,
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

impl<'a> From<CompleteParams<'a>> for Complete<'a> {
    fn from(params: CompleteParams<'a>) -> Self {
        Self {
            model: params.model,
            system: params.system,
            messages: params.messages.iter().map(WireMessage::from).collect(),
            tools: params.tools,
            max_tokens: params.max_tokens,
            options: params.options,
        }
    }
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

/// A piece of what the provider says of a request: of its answer, or of
/// what the model thinks on the way there.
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

/// A message as it travels, and as it is written wherever one is kept. It
/// differs from the core's in its tool calls, whose arguments travel as the
/// JSON the model wrote and not as text.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireMessage {
    pub(crate) role: Role,
    pub(crate) content: Vec<WireBlock>,
}

impl WireMessage {
    /// The message as the core knows it, without the blocks of a type the
    /// core does not have.
    pub fn into_message(self) -> Message {
        Message {
            role: self.role,
            content: self
                .content
                .into_iter()
                .filter_map(WireBlock::into_block)
                .collect(),
        }
    }
}

/// A block as it travels: which of its fields it has depends on its type.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WireBlock {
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    images: Vec<Image>,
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
            Block::Text { text, images } => Self {
                kind: TEXT.to_string(),
                text: Some(text.clone()),
                images: images.clone(),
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
                images: result.images.clone(),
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
    pub(crate) fn into_block(self) -> Option<Block> {
        match self.kind.as_str() {
            TEXT => Some(Block::Text {
                text: self.text.unwrap_or_default(),
                images: self.images,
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
                images: self.images,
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
                Block::text("Reading."),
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
                ..ToolResult::default()
            })],
        };

        assert_eq!(
            serde_json::to_value(WireMessage::from(&user)).unwrap(),
            json!({"role": "user", "content": [
                {"type": "tool_result", "id": "1", "text": "no such file", "is_error": true},
            ]})
        );
    }

    #[test]
    fn pictures_travel_with_what_they_were_given_with() {
        let images = vec![Image {
            media_type: "image/png".to_string(),
            data: "AA==".to_string(),
        }];

        let message = Message {
            role: Role::User,
            content: vec![
                Block::ToolResult(ToolResult {
                    id: "1".to_string(),
                    text: "[a screenshot]".to_string(),
                    images: images.clone(),
                    ..ToolResult::default()
                }),
                Block::Text {
                    text: "and this".to_string(),
                    images,
                },
            ],
        };

        let sent = serde_json::to_value(WireMessage::from(&message)).unwrap();
        let picture = json!([{"media_type": "image/png", "data": "AA=="}]);

        assert_eq!(
            sent["content"],
            json!([
                {"type": "tool_result", "id": "1", "text": "[a screenshot]", "images": picture},
                {"type": "text", "text": "and this", "images": picture},
            ])
        );

        let received: WireMessage = serde_json::from_value(sent).unwrap();

        assert_eq!(received.into_message(), message);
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
                {"type": "text", "text": "Look."},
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

        assert_eq!(content, [Block::text("Look.")]);
        assert_eq!(stop(&received.stop), Stop::End);
        assert_eq!(stop("max_tokens"), Stop::Cut);
        assert_eq!(stop("refusal"), Stop::Refusal);
        assert_eq!(received.usage.input, 12);
        assert_eq!(received.usage.cache_read, 0);
    }
}
