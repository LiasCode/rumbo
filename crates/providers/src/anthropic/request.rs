use std::borrow::Cow;

use rumbo_serve::Failure;
use rumbo_serve::wire::{self, Block, Complete, Message, Role};
use serde::Serialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value};

use super::options::{ENABLED, Options};
use crate::config::is_zero;

/// The limit on the length of an answer when the host gives none. An
/// answer that is streamed cannot time out, so it leaves room to think and
/// to write whole files.
const MAX_TOKENS: u32 = 64_000;

/// The type of the block that marks where another model took over an
/// answer.
pub const FALLBACK: &str = "fallback";

/// The names of what the API has in preview, for a request that uses it.
const FALLBACK_PREVIEW: &str = "server-side-fallback-2026-07-01";
const FAST_PREVIEW: &str = "fast-mode-2026-02-01";
const TASK_BUDGET_PREVIEW: &str = "task-budgets-2026-03-13";

/// A request of the Messages API.
#[derive(Serialize)]
pub struct Request<'a> {
    model: &'a str,
    max_tokens: u32,
    #[serde(skip_serializing_if = "str::is_empty")]
    system: &'a str,
    /// The host only adds to a conversation, so keeping it in the cache up
    /// to its last block makes each request read the one before.
    cache_control: Cache<'a>,
    #[serde(skip_serializing_if = "Output::is_empty")]
    output_config: Output<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking: Option<Thinking<'a>>,
    #[serde(skip_serializing_if = "str::is_empty")]
    speed: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    fallbacks: Option<Fallbacks<'a>>,
    #[serde(skip_serializing_if = "str::is_empty")]
    service_tier: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    inference_geo: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<ToolChoice>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<Tool<'a>>,
    messages: Vec<Sent<'a>>,
    stream: bool,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Cache<'a> {
    Ephemeral {
        #[serde(skip_serializing_if = "str::is_empty")]
        ttl: &'a str,
    },
}

#[derive(Serialize)]
struct Output<'a> {
    #[serde(skip_serializing_if = "str::is_empty")]
    effort: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    task_budget: Option<Budget>,
}

impl Output<'_> {
    fn is_empty(&self) -> bool {
        self.effort.is_empty() && self.task_budget.is_none()
    }
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Budget {
    Tokens { total: u32 },
}

#[derive(Serialize)]
struct Thinking<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    #[serde(skip_serializing_if = "is_zero")]
    budget_tokens: u32,
}

/// The models that answer in place of one that declines.
#[derive(Serialize)]
#[serde(untagged)]
enum Fallbacks<'a> {
    /// The ones the API picks.
    Default(&'static str),
    Models(Vec<Fallback<'a>>),
}

#[derive(Serialize)]
struct Fallback<'a> {
    model: &'a str,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum ToolChoice {
    Auto { disable_parallel_tool_use: bool },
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

/// The request that asks for the answer to a conversation, processed in the
/// region `geo` when there is one.
pub fn of<'a>(
    params: &'a Complete,
    options: &'a Options,
    geo: &'a str,
) -> Result<Request<'a>, Failure> {
    let calls_one = !options.parallel_tools && !params.tools.is_empty();

    Ok(Request {
        model: &params.model,
        max_tokens: params.max_tokens.unwrap_or(MAX_TOKENS),
        system: &params.system,
        cache_control: Cache::Ephemeral {
            ttl: &options.cache_ttl,
        },
        output_config: Output {
            effort: &options.effort,
            task_budget: (options.task_budget > 0).then_some(Budget::Tokens {
                total: options.task_budget,
            }),
        },
        thinking: thinking(options)?,
        speed: &options.speed,
        fallbacks: fallbacks(&options.fallback),
        service_tier: &options.service_tier,
        inference_geo: geo,
        tool_choice: calls_one.then_some(ToolChoice::Auto {
            disable_parallel_tool_use: true,
        }),
        tools: params.tools.iter().map(tool).collect(),
        messages: params.messages.iter().map(sent).collect(),
        stream: true,
    })
}

impl Request<'_> {
    /// What the API has in preview that this request uses, as it asks to be
    /// told, when there is any.
    pub fn previews(&self) -> Option<String> {
        // The mark another model left is taken back only with the preview,
        // also when none can take over any more.
        let fell_back = self.messages.iter().any(|message| {
            message
                .content
                .iter()
                .any(|part| matches!(part, Part::Kept(block) if block["type"] == FALLBACK))
        });

        let previews: Vec<&str> = [
            (self.fallbacks.is_some() || fell_back, FALLBACK_PREVIEW),
            (self.speed == "fast", FAST_PREVIEW),
            (
                self.output_config.task_budget.is_some(),
                TASK_BUDGET_PREVIEW,
            ),
        ]
        .into_iter()
        .filter_map(|(is_used, name)| is_used.then_some(name))
        .collect();

        (!previews.is_empty()).then(|| previews.join(","))
    }
}

fn thinking(options: &Options) -> Result<Option<Thinking<'_>>, Failure> {
    let kind = options.thinking.as_str();

    if kind.is_empty() {
        return Ok(None);
    }

    let takes_budget = kind == ENABLED;

    if takes_budget && options.thinking_budget == 0 {
        return Err(Failure::new(
            "thinking is enabled without tokens to think with: set thinking_budget, or choose \
             adaptive on a model that takes it",
        ));
    }

    Ok(Some(Thinking {
        kind,
        budget_tokens: if takes_budget {
            options.thinking_budget
        } else {
            0
        },
    }))
}

fn fallbacks(chosen: &str) -> Option<Fallbacks<'_>> {
    match chosen {
        "" => None,
        "default" => Some(Fallbacks::Default("default")),
        models => Some(Fallbacks::Models(
            models
                .split(',')
                .map(|model| Fallback {
                    model: model.trim(),
                })
                .collect(),
        )),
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

/// What an opaque block holds, as the API gave it: reasoning, or the mark
/// of another model. What another provider left there is not for this one to
/// read.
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

        "redacted_thinking" | FALLBACK => {}
        _ => return None,
    }

    Some(Part::Kept(block))
}
