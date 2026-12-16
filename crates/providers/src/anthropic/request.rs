use std::borrow::Cow;

use rumbo_serve::wire::{self, Block, Complete, Message, Role};
use serde::Serialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value};

/// The limit on the length of an answer when the host gives none. An
/// answer that is streamed cannot time out, so it leaves room to think and
/// to write whole files.
const MAX_TOKENS: u32 = 64_000;

/// A request of the Messages API.
#[derive(Serialize)]
pub struct Request<'a> {
    model: &'a str,
    max_tokens: u32,
    #[serde(skip_serializing_if = "str::is_empty")]
    system: &'a str,
    /// The host only adds to a conversation, so keeping it in the cache up
    /// to its last block makes each request read the one before.
    cache_control: Cache,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_config: Option<Output<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<Tool<'a>>,
    messages: Vec<Sent<'a>>,
    stream: bool,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Cache {
    Ephemeral,
}

#[derive(Serialize)]
struct Output<'a> {
    effort: &'a str,
}

#[derive(Serialize)]
struct Tool<'a> {
    name: &'a str,
    description: &'a str,
    input_schema: Map<String, Value>,
    /// Long arguments, such as what a file will hold, come as they are
    /// written. The API does not check them then, and the host does.
    eager_input_streaming: bool,
}

#[derive(Serialize)]
struct Sent<'a> {
    role: Role,
    content: Vec<Part<'a>>,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Part<'a> {
    Text {
        text: &'a str,
    },
    Image {
        source: Source<'a>,
    },
    ToolUse {
        id: &'a str,
        name: &'a str,
        input: Cow<'a, RawValue>,
    },
    ToolResult {
        tool_use_id: &'a str,
        content: Vec<Part<'a>>,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        is_error: bool,
    },
    /// What the API gave to have back.
    #[serde(untagged)]
    Kept(Map<String, Value>),
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Source<'a> {
    Base64 { media_type: &'a str, data: &'a str },
}

/// The request that asks for the answer to a conversation.
pub fn of<'a>(params: &'a Complete, effort: Option<&'a str>) -> Request<'a> {
    Request {
        model: &params.model,
        max_tokens: params.max_tokens.unwrap_or(MAX_TOKENS),
        system: &params.system,
        cache_control: Cache::Ephemeral,
        output_config: effort.map(|effort| Output { effort }),
        tools: params.tools.iter().map(tool).collect(),
        messages: params.messages.iter().map(sent).collect(),
        stream: true,
    }
}

/// A tool as the API takes it. Its schema goes whole, so that what its
/// author wrote besides the arguments reaches the model too, but for the
/// dialect it names, since the API has one of its own.
fn tool(tool: &wire::Tool) -> Tool<'_> {
    let mut schema = tool.schema.as_object().cloned().unwrap_or_default();

    schema.shift_remove("$schema");
    schema.insert("type".to_string(), "object".into());

    Tool {
        name: &tool.name,
        description: &tool.description,
        input_schema: schema,
        eager_input_streaming: true,
    }
}

fn sent(message: &Message) -> Sent<'_> {
    let mut content = Vec::new();

    for block in &message.content {
        match block {
            // The images a person gave go before their words, as the API
            // advises.
            Block::Text { text, images } => {
                content.extend(images.iter().map(image));
                content.extend(words(text));
            }

            Block::ToolCall { id, name, args } => content.push(Part::ToolUse {
                id,
                name,
                input: object(args),
            }),

            Block::ToolResult {
                id,
                text,
                is_error,
                images,
            } => content.push(Part::ToolResult {
                tool_use_id: id,
                content: words(text)
                    .into_iter()
                    .chain(images.iter().map(image))
                    .collect(),
                is_error: *is_error,
            }),

            Block::Opaque { data } => content.extend(kept(data)),
        }
    }

    Sent {
        role: message.role,
        content,
    }
}

/// A text, unless it is empty, which the API does not take.
fn words(text: &str) -> Option<Part<'_>> {
    (!text.is_empty()).then_some(Part::Text { text })
}

fn image(image: &wire::Image) -> Part<'_> {
    Part::Image {
        source: Source::Base64 {
            media_type: &image.media_type,
            data: &image.data,
        },
    }
}

/// The arguments of a call. The API takes an object alone, whatever the
/// model wrote.
fn object(args: &RawValue) -> Cow<'_, RawValue> {
    if args.get().trim_start().starts_with('{') {
        return Cow::Borrowed(args);
    }

    Cow::Owned(RawValue::from_string("{}".to_string()).unwrap_or_default())
}

/// The reasoning in an opaque block, as the API gave it. What another
/// provider left there is not for this one to read.
fn kept(data: &Value) -> Option<Part<'static>> {
    let mut block = data.as_object()?.clone();

    match block.get("type")?.as_str()? {
        // The rumbo written in Go leaves out a thinking that is empty, as
        // it is when the API does not show it, and the API wants it there.
        "thinking" => {
            block
                .entry("thinking")
                .or_insert_with(|| Value::from(String::new()));
        }

        "redacted_thinking" => {}
        _ => return None,
    }

    Some(Part::Kept(block))
}
