use std::borrow::Cow;

use rumbo_serve::Failure;
use rumbo_serve::wire::{self, Block, Complete, Message, Role};
use serde::Serialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value};

use super::options::{ADAPTIVE, ENABLED, Options, TITLES, UPDATES};
use crate::config::is_zero;
use crate::web::{Domains, Location};

/// The limit on the length of an answer when the host gives none. An
/// answer that is streamed cannot time out, so it leaves room to think and
/// to write whole files.
const MAX_TOKENS: u32 = 64_000;

/// The type of the block that marks where another model took over an
/// answer.
pub const FALLBACK: &str = "fallback";

/// The type of the opaque data that holds a text with what it cites, as the
/// API gave it. The text after it is the same one, for whoever reads it.
pub const CITED: &str = "anthropic.cited";

/// The type of the block that calls a tool the API runs itself, and those
/// of what each tool found.
pub const SERVED: &str = "server_tool_use";
pub const SEARCHED: &str = "web_search_tool_result";
pub const FETCHED: &str = "web_fetch_tool_result";

/// The names of the tools the API runs.
pub const WEB_SEARCH: &str = "web_search";
pub const WEB_FETCH: &str = "web_fetch";

/// The names of what the API has in preview, for a request that uses it.
const FALLBACK_PREVIEW: &str = "server-side-fallback-2026-07-01";
const FAST_PREVIEW: &str = "fast-mode-2026-02-01";
const TASK_BUDGET_PREVIEW: &str = "task-budgets-2026-03-13";
const UPDATES_PREVIEW: &str = "thinking-display-updates-2026-08-18";
const TITLES_PREVIEW: &str = "thinking-display-titles-2026-12-01";
const BINDING_PREVIEW: &str = "thinking-binding-controls-2026-08-01";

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
    #[serde(skip_serializing_if = "str::is_empty")]
    display: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    block_binding: Option<Binding>,
}

impl Thinking<'_> {
    /// Whether it says what to do with the thinking that is not taken.
    fn is_bound(&self) -> bool {
        self.block_binding.is_some()
    }
}

/// What the API does with a thinking of before when what came before it
/// changed since.
#[derive(Serialize)]
struct Binding {
    prefix_mismatch_behavior: &'static str,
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
#[serde(untagged)]
enum Tool<'a> {
    /// One the host runs.
    Own(OwnTool<'a>),
    /// One the API runs.
    Served(ServedTool<'a>),
}

#[derive(Serialize)]
struct OwnTool<'a> {
    name: &'a str,
    description: &'a str,
    input_schema: Map<String, Value>,
    /// Long arguments, such as what a file will hold, come as they are
    /// written. The API does not check them then, and the host does.
    eager_input_streaming: bool,
}

#[derive(Serialize)]
struct ServedTool<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    name: &'static str,
    #[serde(skip_serializing_if = "is_zero")]
    max_uses: u32,
    #[serde(skip_serializing_if = "is_zero")]
    max_content_tokens: u32,
    #[serde(flatten)]
    domains: Domains<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_location: Option<Location<'a>>,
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
/// region `geo` when there is one. When it `forgets`, the thinking of before
/// that the API does not take any more is left out.
pub fn of<'a>(
    params: &'a Complete,
    options: &'a Options,
    geo: &'a str,
    forgets: bool,
) -> Result<Request<'a>, Failure> {
    let tools: Vec<Tool> = params
        .tools
        .iter()
        .map(|tool| Tool::Own(own(tool)))
        .chain(served(options).map(Tool::Served))
        .collect();

    let calls_one = !options.parallel_tools && !tools.is_empty();
    let thinking = thinking(options, forgets)?;
    let mut messages = messages(&params.messages, options);

    // The API leaves out what it does not take, but only when the thinking
    // is adaptive. Otherwise all of it is left out here.
    if forgets && !thinking.as_ref().is_some_and(Thinking::is_bound) {
        for message in &mut messages {
            message.content.retain(|part| !part.is_thinking());
        }
    }

    messages.retain(|message| !message.content.is_empty());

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
        thinking,
        speed: &options.speed,
        fallbacks: fallbacks(&options.fallback),
        service_tier: &options.service_tier,
        inference_geo: geo,
        tool_choice: calls_one.then_some(ToolChoice::Auto {
            disable_parallel_tool_use: true,
        }),
        tools,
        messages,
        stream: true,
    })
}

impl Request<'_> {
    /// What the API has in preview that this request uses, as it asks to be
    /// told, when there is any.
    pub fn previews(&self) -> Option<String> {
        // The mark another model left is taken back only with the preview,
        // also when none can take over any more.
        let fell_back = self
            .messages
            .iter()
            .flat_map(|message| &message.content)
            .any(|part| part.is_kept_as(&[FALLBACK]));

        let thinking = self.thinking.as_ref();
        let display = thinking.map_or("", |thinking| thinking.display);

        let previews: Vec<&str> = [
            (self.fallbacks.is_some() || fell_back, FALLBACK_PREVIEW),
            (self.speed == "fast", FAST_PREVIEW),
            (
                self.output_config.task_budget.is_some(),
                TASK_BUDGET_PREVIEW,
            ),
            (display == UPDATES, UPDATES_PREVIEW),
            (display == TITLES, TITLES_PREVIEW),
            (thinking.is_some_and(Thinking::is_bound), BINDING_PREVIEW),
        ]
        .into_iter()
        .filter_map(|(is_used, name)| is_used.then_some(name))
        .collect();

        (!previews.is_empty()).then(|| previews.join(","))
    }
}

impl Part<'_> {
    /// Whether it is what the API gave to have back, of one of the types
    /// `kinds`.
    fn is_kept_as(&self, kinds: &[&str]) -> bool {
        let Self::Kept(block) = self else {
            return false;
        };

        block
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|kind| kinds.contains(&kind))
    }

    fn is_thinking(&self) -> bool {
        self.is_kept_as(&["thinking", "redacted_thinking"])
    }
}

fn thinking(options: &Options, forgets: bool) -> Result<Option<Thinking<'_>>, Failure> {
    let display = options.thinking_display.as_str();

    let kind = match options.thinking.as_str() {
        "" if display.is_empty() && !forgets => return Ok(None),
        "" => ADAPTIVE,
        chosen => chosen,
    };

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
        // The other kinds have nothing to show.
        display: if kind == ADAPTIVE || takes_budget {
            display
        } else {
            ""
        },
        block_binding: (forgets && kind == ADAPTIVE).then_some(Binding {
            prefix_mismatch_behavior: "drop_block",
        }),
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

/// The tools the API runs that were chosen. They are of the versions that
/// bring what they find as it is: the later ones run code of the model's to
/// sift it, in a container that each request would have to name.
fn served(options: &Options) -> impl Iterator<Item = ServedTool<'_>> {
    let tool = |kind, name| ServedTool {
        kind,
        name,
        max_uses: options.web_max_uses,
        max_content_tokens: 0,
        domains: options.reach.domains(),
        user_location: None,
    };

    let search = options.web_search.then(|| ServedTool {
        user_location: (!options.reach.web_country.is_empty()).then(|| options.reach.location()),
        ..tool("web_search_20250305", WEB_SEARCH)
    });

    let fetch = options.web_fetch.then(|| ServedTool {
        max_content_tokens: options.web_fetch_tokens,
        ..tool("web_fetch_20250910", WEB_FETCH)
    });

    search.into_iter().chain(fetch)
}

/// A tool as the API takes it. Its schema goes whole, so that what its
/// author wrote besides the arguments reaches the model too, but for the
/// dialect it names, since the API has one of its own.
fn own(tool: &wire::Tool) -> OwnTool<'_> {
    let mut schema = tool.schema.as_object().cloned().unwrap_or_default();

    schema.shift_remove("$schema");
    schema.insert("type".to_string(), "object".into());

    OwnTool {
        name: &tool.name,
        description: &tool.description,
        input_schema: schema,
        eager_input_streaming: true,
    }
}

fn messages<'a>(messages: &'a [Message], options: &Options) -> Vec<Sent<'a>> {
    let sent = |(index, message)| sent(message, &messages[index + 1..], options);

    messages.iter().enumerate().map(sent).collect()
}

/// A message as the API takes it, given those `later` than it.
fn sent<'a>(message: &'a Message, later: &[Message], options: &Options) -> Sent<'a> {
    let mut content = Vec::new();
    let mut blocks = message.content.iter().peekable();

    while let Some(block) = blocks.next() {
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

            Block::Opaque { data } if data["type"] == CITED => {
                let cited = data["blocks"].as_array().into_iter().flatten();

                content.extend(cited.filter_map(Value::as_object).cloned().map(Part::Kept));

                // The same text, as it is read.
                blocks.next_if(|block| matches!(block, Block::Text { .. }));
            }

            Block::Opaque { data } if data["type"] == SERVED => {
                if goes_back(data, message, later, options) {
                    content.extend(kept(data));
                }
            }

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

/// Whether the `call` of a tool the API runs goes back to it. One in
/// `message` that has its result does. The API runs one that has none as it
/// goes on with the answer, once it has the results of the calls the model
/// made along with it. It refuses the request when the person said something
/// by then, or the tool is not there any more, and the call is left out.
fn goes_back(call: &Value, message: &Message, later: &[Message], options: &Options) -> bool {
    let is_result = |block: &Block| matches!(block, Block::Opaque { data } if data["tool_use_id"] == call["id"]);

    let has_result = [message]
        .into_iter()
        .chain(later)
        .flat_map(|message| &message.content)
        .any(is_result);

    let is_next = match later {
        [] => true,
        [results] => results
            .content
            .iter()
            .all(|block| matches!(block, Block::ToolResult { .. })),
        _ => false,
    };

    let is_offered = (call["name"] == WEB_SEARCH && options.web_search)
        || (call["name"] == WEB_FETCH && options.web_fetch);

    has_result || (is_next && is_offered)
}

/// What an opaque block holds, as the API gave it: reasoning, the mark of
/// another model, or a tool the API ran and what it found. What another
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

        "redacted_thinking" | FALLBACK | SERVED | SEARCHED | FETCHED => {}
        _ => return None,
    }

    Some(Part::Kept(block))
}
